//! Local maintenance only. Never expose a container switch through the proxy.
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, ensure};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::time::{sleep, timeout};

use crate::config::{Config, pinned, protected_file};
use crate::{Container, FileLock, Journal, Maintenance, private_open};

const SOCKET: &str = "maintenance.sock";

pub fn listen(state: &Path) -> Result<UnixListener> {
    // Use a short directory handle even for long, valid state paths.
    let directory = File::open(state)?;
    let path = format!("/proc/self/fd/{}/{SOCKET}", directory.as_raw_fd());
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        ensure!(
            metadata.file_type().is_socket(),
            "unexpected maintenance socket path"
        );
        fs::remove_file(&path)?;
    }
    Ok(UnixListener::bind(path)?)
}

// Only the owner can reach the socket in the private supervisor state directory.
// Leave the listener running if a freeze, proxied connection or recovery is active.
pub async fn shutdown(listener: UnixListener, maintenance: &Maintenance) -> Result<()> {
    loop {
        let (mut client, _) = listener.accept().await?;
        if matches!(
            timeout(Duration::from_secs(2), client.read_u8()).await,
            Ok(Ok(b'S'))
        ) && let Ok(_exclusive) = maintenance.negotiate()
            && client.write_all(b"stopping").await.is_ok()
        {
            return Ok(());
        }
    }
}

async fn quiesce(state: &Path) -> Result<FileLock> {
    let lock = private_open(&state.join("runtime.lock"), false)?;
    match lock.try_lock() {
        Ok(()) => return Ok(FileLock(lock)),
        Err(TryLockError::WouldBlock) => (),
        Err(e) => return Err(e.into()),
    }
    let directory = File::open(state)?;
    let mut client =
        UnixStream::connect(format!("/proc/self/fd/{}/{SOCKET}", directory.as_raw_fd())).await?;
    client.write_all(b"S").await?;
    let mut reply = [0; 8];
    client.read_exact(&mut reply).await?;
    ensure!(&reply == b"stopping", "supervisor refused maintenance");
    while let Err(e) = lock.try_lock() {
        if let TryLockError::Error(e) = e {
            return Err(e.into());
        }
        sleep(Duration::from_millis(50)).await;
    }
    Ok(FileLock(lock))
}

fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().expect("absolute config");
    let mut temporary = NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|e| e.error)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

pub fn info(path: &Path) -> Result<()> {
    let settings = Config::load(path)?.paths;
    ensure!(
        fs::symlink_metadata(settings.state_dir.join(SOCKET))?
            .file_type()
            .is_socket(),
        "supervisor requires an update"
    );
    println!(
        "{}",
        json!({"image":settings.image(), "sandbox":settings.sandbox,
        "filesMount":settings.files_mount, "dataMount":settings.data_mount})
    );
    Ok(())
}

pub async fn change(
    path: &Path,
    docker: &Path,
    old: &str,
    new: &str,
    rollback: bool,
) -> Result<()> {
    ensure!(
        pinned(old) && pinned(new) && old != new,
        "invalid image switch"
    );
    let settings = Config::load(path)?.paths;
    let state = &settings.state_dir;
    let startup = private_open(&state.join("startup.lock"), false)?;
    startup.try_lock()?;
    let _startup = FileLock(startup);
    let current = protected_file(path)?;
    ensure!(
        serde_json::from_slice::<crate::config::Settings>(&current)? == settings,
        "configuration changed before switch"
    );
    let saved = path.with_extension("json.pre-upgrade");
    // A lost stop or save response can leave the old config with no supervisor
    // or container. The operator always starts and verifies after this command.
    if rollback && settings.image() == old {
        return Ok(());
    }
    ensure!(
        settings.image() == if rollback { new } else { old },
        "unexpected current image"
    );
    let mut next: Value = serde_json::from_slice(&current)?;
    next["image"] = json!(new);
    let bytes = if rollback {
        let previous = protected_file(&saved)?;
        ensure!(
            Config::load(&saved)?.paths.image() == old,
            "unexpected rollback image"
        );
        let mut original: Value = serde_json::from_slice(&previous)?;
        original["image"] = json!(new);
        ensure!(original == next, "other runtime settings changed");
        previous
    } else {
        let bytes = serde_json::to_vec(&next)?;
        ensure!(bytes.len() <= 16_384, "updated config too large");
        publish(&saved, &current)?;
        bytes
    };
    ensure!(Journal::load(state)?.is_none(), "active freeze");
    let _lock = timeout(Duration::from_secs(10), quiesce(state)).await??;
    ensure!(
        Journal::load(state)?.is_none() && protected_file(path)? == current,
        "runtime changed"
    );
    Container::remove_for_switch(&settings, docker, rollback).await?;
    publish(path, &bytes)
}
