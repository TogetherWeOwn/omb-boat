use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};

use crate::Ensure;

fn check(path: &Path, is_dir: bool, ctx: &'static str) -> Result<()> {
    let m = fs::symlink_metadata(path).context(ctx)?;
    let kind = if is_dir { m.is_dir() } else { m.is_file() };
    let ok = kind && m.uid() == fs::metadata("/proc/self")?.uid() && m.mode() & 0o077 == 0;
    ok.or_bail("expected owner-only private path")
}

pub fn is_missing(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

pub fn directory(path: &Path) -> Result<()> {
    check(path, true, "open private directory")
}

pub fn create_directory(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => sync(path.parent().context("missing parent dir")?)?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e).context("create private directory"),
    }
    directory(path)
}

pub fn tempdir(parent: Option<&Path>) -> Result<TempDir> {
    let mut b = tempfile::Builder::new();
    b.permissions(fs::Permissions::from_mode(0o700));
    Ok(parent.map_or_else(|| b.tempdir(), |d| b.tempdir_in(d))?)
}

pub fn file(path: &Path) -> Result<File> {
    check(path, false, "open private file")?;
    Ok(File::open(path)?)
}

pub fn lock(path: &Path) -> Result<File> {
    let p = path.join("operator.lock");
    if !p.try_exists()? {
        let mut o = OpenOptions::new();
        o.create_new(true).write(true).mode(0o600);
        if let Err(e) = o.open(&p)
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err(e).context("create lock");
        }
    }
    let f = file(&p)?;
    f.try_lock().map_err(|_| anyhow!("operator dir locked"))?;
    Ok(f)
}

pub fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let mut buf = Vec::new();
    file(path)?.take(1024 * 1024 + 1).read_to_end(&mut buf)?;
    (buf.len() <= 1024 * 1024).or_bail("private record too large")?;
    serde_json::from_slice(&buf).map_err(|_| anyhow!("invalid private JSON record"))
}

pub fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    serde_json::to_writer(tmp.as_file_mut(), value)?;
    tmp.write_all(b"\n")?;
    publish(tmp, path, true)
}

pub fn publish(tmp: NamedTempFile, path: &Path, replace: bool) -> Result<()> {
    tmp.as_file().sync_all()?;
    match replace {
        true => tmp.persist(path),
        false => tmp.persist_noclobber(path),
    }
    .map_err(|e| e.error)?;
    sync(path.parent().context("missing parent")?)
}

pub fn sync(path: &Path) -> Result<()> {
    File::open(path)?.sync_all().context("sync private dir")
}

pub fn digest(mut input: File) -> Result<(u64, String)> {
    let mut sha = Sha256::new();
    let n = std::io::copy(&mut input, &mut sha)?;
    Ok((n, format!("{:x}", sha.finalize())))
}

pub fn is_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn hex_digest(s: &str) -> bool {
    s.len() == 64 && is_hex(s)
}
