mod artifact;
mod crypto;
mod tree;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use artifact::{Manifest, Pin};
use clap::{Parser, Subcommand};
use crypto::Digest;
use orion::aead::SecretKey;
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, open, renameat_with};
use rustix::process::geteuid;
use serde::Serialize;
use tempfile::{NamedTempFile, TempDir};
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(
    version,
    about = "Capture and restore a quiesced stock Cloud Home volume"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a new owner-only key file.
    Keygen {
        #[arg(long)]
        key: PathBuf,
    },
    /// Publish or reconcile an immutable generation.
    Snapshot {
        #[arg(long)]
        source: PathBuf,
        /// Capture a JuiceFS metadata dump and bind it to this live Home directory.
        #[arg(long)]
        juicefs_data: Option<PathBuf>,
        #[arg(long, required = true, action = clap::ArgAction::SetTrue)]
        quiesced: bool,
        #[arg(long)]
        vault: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        generation: NonZeroU64,
        #[arg(long)]
        parent_sha256: Option<Digest>,
        #[arg(long, requires = "parent_sha256")]
        parent_vault: Option<PathBuf>,
    },
    /// Verify a pinned generation and its complete chain.
    Verify {
        #[arg(long)]
        vault: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        generation: NonZeroU64,
        #[arg(long)]
        sha256: Digest,
    },
    /// Verify a pinned generation and publish it at an absent path.
    Restore {
        #[arg(long)]
        vault: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        generation: NonZeroU64,
        #[arg(long)]
        sha256: Digest,
        #[arg(long)]
        destination: PathBuf,
        /// Restore a metadata dump for JuiceFS load, never a stock data tree.
        #[arg(long)]
        juicefs: bool,
    },
}

#[derive(Serialize)]
struct Receipt {
    generation: NonZeroU64,
    sha256: Digest,
    artifact: String,
}

fn main() -> Result<()> {
    let output = match Cli::parse().command {
        Command::Keygen { key } => {
            generate_key(&key)?;
            serde_json::json!({"created": true})
        }
        Command::Snapshot {
            source,
            juicefs_data,
            quiesced,
            vault,
            key,
            generation,
            parent_sha256,
            parent_vault,
        } => {
            ensure!(quiesced, "assert external quiescence with --quiesced");
            let vault = protected_dir(&vault)?;
            ensure!(
                fs::symlink_metadata(&source)?.is_dir(),
                "expected a real source directory"
            );
            let source = fs::canonicalize(source)?;
            let key = entry_path(&key)?;
            disjoint(&source, &vault)?;
            ensure!(!key.starts_with(&source), "key must be outside the source");
            let key = load_key(&key)?;
            let parent_vault = parent_vault.as_deref().map(protected_dir).transpose()?;
            let chain = parent_vault.as_deref().unwrap_or(&vault);
            disjoint(&source, chain)?;
            serde_json::to_value(snapshot(
                &source,
                juicefs_data.as_deref(),
                &vault,
                chain,
                &key,
                generation,
                parent_sha256,
            )?)?
        }
        Command::Verify {
            vault,
            key,
            generation,
            sha256,
        } => {
            let vault = protected_dir(&vault)?;
            let key = load_key(&entry_path(&key)?)?;
            let pin = Pin { generation, sha256 };
            let work = TempDir::new_in(&vault)?;
            let blobs = tree::Blobs::new(work.path().join("blobs"))?;
            let manifest = artifact::replay(&vault, &key, pin, None, &blobs)?;
            manifest.verify(&blobs)?;
            serde_json::to_value(pin.receipt())?
        }
        Command::Restore {
            vault,
            key,
            generation,
            sha256,
            destination,
            juicefs,
        } => {
            let vault = protected_dir(&vault)?;
            let key = load_key(&entry_path(&key)?)?;
            let destination = entry_path(&destination)?;
            disjoint(&vault, &destination)?;
            let parent = protected_dir(destination.parent().context("missing restore parent")?)?;
            require_absent(&destination)?;
            let pin = Pin { generation, sha256 };
            let work = TempDir::new_in(&parent)?;
            let blobs = tree::Blobs::new(work.path().join("blobs"))?;
            let manifest = artifact::replay(&vault, &key, pin, None, &blobs)?;
            manifest.verify(&blobs)?;
            ensure!(
                manifest.is_juicefs() == juicefs,
                "restore mode does not match the pinned generation"
            );
            let staged = work.path().join("data");
            tree::install(&manifest.tree, &blobs, &staged)?;
            renameat_with(CWD, staged, CWD, destination, RenameFlags::NOREPLACE)
                .context("publish restore at absent destination")?;
            sync_dir(work.path())?;
            sync_dir(&parent)?;
            serde_json::to_value(pin.receipt())?
        }
    };
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &output)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

fn snapshot(
    source: &Path,
    juicefs_data: Option<&Path>,
    vault: &Path,
    chain: &Path,
    key: &SecretKey,
    generation: NonZeroU64,
    parent_sha256: Option<Digest>,
) -> Result<Receipt> {
    let parent_pin = Pin::parent(generation, parent_sha256)?;
    let work = TempDir::new_in(vault)?;
    let blobs = tree::Blobs::new(work.path().join("capture"))?;
    let marker = juicefs_data.map(tree::live_marker).transpose()?;
    let capture = tree::capture(source, &blobs, marker.is_some())?;
    let parent = parent_pin
        .map(|pin| artifact::read_manifest(&pin.path(chain), key, pin.generation))
        .transpose()?;
    let manifest = Manifest::build(
        generation,
        parent_sha256,
        capture.tree,
        marker,
        parent.as_ref(),
    )?;

    let target = vault.join(artifact::name(generation));
    let candidate = match fs::symlink_metadata(&target) {
        Ok(_) => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut pending = NamedTempFile::new_in(vault)?;
            artifact::write(pending.as_file_mut(), key, &manifest, &blobs)?;
            pending.as_file().sync_all()?;
            Some(pending)
        }
        Err(error) => return Err(error.into()),
    };
    let path = candidate
        .as_ref()
        .map_or(target.as_path(), |file| file.path());
    let sha256 = crypto::checksum(private_file(path)?)?;
    let pin = Pin { generation, sha256 };
    let verified = tree::Blobs::new(work.path().join("verify"))?;
    let found = artifact::replay(chain, key, pin, Some(path), &verified)?;
    ensure!(
        found == manifest,
        "published generation differs from this capture"
    );
    found.verify(&verified)?;
    ensure!(
        marker == juicefs_data.map(tree::live_marker).transpose()?,
        "live Home changed during capture"
    );
    capture.stamps.recheck(source)?;

    if let Some(pending) = candidate {
        pending
            .persist_noclobber(target)
            .context("publish immutable generation")?;
    } else {
        private_file(&target)?.sync_all()?;
    }
    sync_dir(vault)?;
    Ok(pin.receipt())
}

fn disjoint(left: &Path, right: &Path) -> Result<()> {
    ensure!(
        !left.starts_with(right) && !right.starts_with(left),
        "source, vault, and restore paths must be disjoint"
    );
    Ok(())
}

fn entry_path(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .context("expected a file or directory name")?;
    let parent = path.parent().context("missing parent directory")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    Ok(fs::canonicalize(parent)?.join(name))
}

fn protected_dir(path: &Path) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(path)?;
    use std::os::unix::fs::MetadataExt;
    ensure!(
        meta.is_dir() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o077 == 0,
        "expected an owner-only directory owned by the current user"
    );
    Ok(fs::canonicalize(path)?)
}

fn require_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => anyhow::bail!("restore destination already exists"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn private_file(path: &Path) -> Result<File> {
    use std::os::unix::fs::MetadataExt;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = File::from(open(path, flags, Mode::empty())?);
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o077 == 0,
        "expected an owner-only regular file owned by the current user"
    );
    Ok(file)
}

fn generate_key(path: &Path) -> Result<()> {
    let path = entry_path(path)?;
    let parent = protected_dir(path.parent().context("missing key parent")?)?;
    let key = SecretKey::generate()?;
    let mut pending = NamedTempFile::new_in(&parent)?;
    pending.write_all(key.unprotected_as_ref())?;
    pending.as_file().sync_all()?;
    pending.persist_noclobber(path).context("create new key")?;
    sync_dir(&parent)
}

fn load_key(path: &Path) -> Result<SecretKey> {
    use std::os::unix::fs::MetadataExt;
    protected_dir(path.parent().context("missing key parent")?)?;
    let mut file = private_file(path)?;
    let meta = file.metadata()?;
    ensure!(meta.len() == 32 && meta.nlink() == 1, "invalid key file");
    let mut bytes = Zeroizing::new([0u8; 32]);
    file.read_exact(bytes.as_mut())?;
    ensure!(file.read(&mut [0])? == 0, "invalid key file length");
    Ok(SecretKey::try_from(&*bytes)?)
}

fn sync_dir(path: &Path) -> Result<()> {
    Ok(File::open(path)?.sync_all()?)
}
