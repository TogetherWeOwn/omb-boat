use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use anyhow::{Context, Result, anyhow, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

pub fn directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).context("open private directory")?;
    ensure!(
        metadata.is_dir() && owned_and_private(&metadata)?,
        "expected an owner-only directory"
    );
    Ok(())
}

pub fn create_directory(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => sync(path.parent().context("missing parent directory")?)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error).context("create private directory"),
    }
    directory(path)
}

fn owned_and_private(metadata: &fs::Metadata) -> Result<bool> {
    Ok(metadata.uid() == fs::metadata("/proc/self")?.uid() && metadata.mode() & 0o077 == 0)
}

pub fn file(path: &Path) -> Result<File> {
    let metadata = fs::symlink_metadata(path).context("open private file")?;
    ensure!(
        metadata.is_file() && owned_and_private(&metadata)?,
        "expected an owner-only regular file"
    );
    Ok(File::open(path)?)
}

pub fn lock(path: &Path) -> Result<File> {
    let path = path.join("operator.lock");
    if !path.try_exists()? {
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error).context("create operator lock"),
        }
    }
    let file = file(&path)?;
    file.try_lock()
        .map_err(|_| anyhow!("operator directory is locked"))?;
    Ok(file)
}

pub fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let mut bytes = Vec::new();
    file(path)?.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024 * 1024, "private record is too large");
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid private JSON record"))
}

pub fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("missing private file parent")?;
    let mut temporary = NamedTempFile::new_in(parent)?;
    serde_json::to_writer(temporary.as_file_mut(), value)?;
    temporary.write_all(b"\n")?;
    publish(temporary, path, true)
}

pub fn publish(temporary: NamedTempFile, path: &Path, replace: bool) -> Result<()> {
    temporary.as_file().sync_all()?;
    if replace {
        temporary.persist(path).map_err(|e| e.error)?;
    } else {
        temporary.persist_noclobber(path).map_err(|e| e.error)?;
    }
    sync(path.parent().context("missing private file parent")?)
}

pub fn sync(path: &Path) -> Result<()> {
    File::open(path)?
        .sync_all()
        .context("sync private directory")
}

pub fn digest(mut input: File) -> Result<(u64, String)> {
    let mut sha = Sha256::new();
    let bytes = std::io::copy(&mut input, &mut sha)?;
    Ok((bytes, format!("{:x}", sha.finalize())))
}

pub fn hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
