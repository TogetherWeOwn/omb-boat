//! Fixed, read-only sudo entry point. Never print paths, names, errors or RC data.
use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use omb_runtime::{CACHE, FILES, FilesMount, FilesStatus, Mount};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, StatxFlags};
use serde::Deserialize;

const SOCKET: &str = "/run/omb-files/rc.sock";

fn main() -> ExitCode {
    // Bound even a blocked FUSE syscall independently of sudo and of the caller.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(2400));
        std::process::exit(1);
    });
    let Ok(result) = run() else {
        return ExitCode::FAILURE;
    };
    println!("{}", serde_json::to_string(&result).unwrap());
    ExitCode::SUCCESS
}

fn arguments(mut args: impl Iterator<Item = OsString>) -> Result<Option<u32>> {
    let Some(arg) = args.next() else {
        return Ok(None);
    };
    let s = arg.to_str().context("invalid PID")?;
    ensure!(
        args.next().is_none() && s.bytes().all(|c| c.is_ascii_digit()),
        "invalid arguments"
    );
    let pid: u32 = s.parse()?;
    ensure!(
        pid > 0 && pid <= i32::MAX as u32 && pid.to_string() == s,
        "invalid PID"
    );
    Ok(Some(pid))
}

fn run() -> Result<FilesStatus> {
    let pid = arguments(std::env::args_os().skip(1))?;
    let mounts = FilesMount::host()?;
    let files = open_mount(FILES, mounts.fuse)?;
    let cache = open_mount(CACHE, mounts.cache)?;
    // A disconnected FUSE mount can still have a perfectly valid mountinfo row.
    fs::fstatfs(&files)?;
    let socket = socket_id()?;
    let initial = stats(SOCKET)?;
    let clean = initial.clean(&cache)?;
    if clean {
        ensure!(initial == stats(SOCKET)?, "RC changed during scan");
    }
    ensure!(
        socket == socket_id()? && mounts == FilesMount::host()?,
        "mount changed"
    );
    if let Some(pid) = pid {
        let bytes = std::fs::read(format!("/proc/{pid}/mountinfo"))?;
        mounts.verify_bind(&String::from_utf8_lossy(&bytes))?;
    }
    Ok(FilesStatus { mounts, clean })
}

fn open_mount(path: &str, mount: Mount) -> Result<File> {
    let file = File::from(fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    let status = fs::statx(&file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
    ensure!(
        status.stx_mnt_id == mount.id
            && (status.stx_dev_major, status.stx_dev_minor) == mount.device,
        "mount changed"
    );
    Ok(file)
}

fn socket_id() -> Result<(u64, u64)> {
    let dir = std::fs::symlink_metadata("/run/omb-files")?;
    let socket = std::fs::symlink_metadata(SOCKET)?;
    ensure!(
        dir.is_dir()
            && dir.mode() & 0o002 == 0
            && socket.file_type().is_socket()
            && (dir.mode() & 0o001 == 0 || socket.mode() & 0o002 == 0),
        "invalid RC socket"
    );
    Ok((socket.dev(), socket.ino()))
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Stats {
    fs: String,
    in_use: u64,
    disk_cache: DiskCache,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct DiskCache {
    path: String,
    path_meta: String,
    files: u64,
    uploads_in_progress: u64,
    uploads_queued: u64,
    errored_files: u64,
    out_of_space: bool,
}

fn stats(socket: &str) -> Result<Stats> {
    let output = Command::new("/usr/bin/curl")
        .env_clear()
        .args([
            "-qfsS",
            "--max-time",
            "2",
            "--unix-socket",
            socket,
            "-X",
            "POST",
            "--max-filesize",
            "65536",
            "--write-out",
            "\n%{http_code}",
            "http://localhost/vfs/stats",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    ensure!(
        output.status.success() && output.stdout.len() <= 65540,
        "RC failed"
    );
    let body = output
        .stdout
        .strip_suffix(b"\n200")
        .context("unexpected RC status")?;
    Ok(serde_json::from_slice(body)?)
}

impl Stats {
    fn clean(&self, cache: &File) -> Result<bool> {
        let disk = &self.disk_cache;
        let hash = self
            .fs
            .strip_prefix("files{")
            .and_then(|s| s.strip_suffix("}:omb-boat-files"))
            .context("wrong remote")?;
        ensure!(
            !hash.is_empty()
                && hash
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
            "bad remote suffix"
        );
        let active = format!("files{{{hash}}}/omb-boat-files");
        ensure!(
            self.in_use > 0
                && disk.path == format!("{CACHE}/vfs/{active}")
                && disk.path_meta == format!("{CACHE}/vfsMeta/{active}"),
            "wrong cache"
        );
        ensure!(
            disk.errored_files == 0 && !disk.out_of_space,
            "unhealthy cache"
        );
        if disk.uploads_in_progress != 0 || disk.uploads_queued != 0 {
            return Ok(false);
        }
        let meta = child(cache, Path::new("vfsMeta"), true)?;
        let data = child(cache, Path::new("vfs"), true)?;
        // A queue can be empty while a writer still holds a dirty file. Include
        // old remote hashes, and require a metadata counterpart for each file.
        let mut clean = true;
        walk(&meta, Path::new(""), &mut |dir, name, _| {
            #[derive(Deserialize)]
            struct Metadata {
                #[serde(rename = "Dirty")]
                dirty: bool,
            }
            let mut bytes = Vec::new();
            child(dir, name, false)?
                .take(1_048_577)
                .read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 1_048_576, "oversized metadata");
            clean &= !serde_json::from_slice::<Metadata>(&bytes)?.dirty;
            Ok(())
        })?;
        let mut count = 0;
        walk(&data, Path::new(""), &mut |_, _, path| {
            child(&meta, path, false)?;
            if path.starts_with(&active) {
                count += 1;
            }
            Ok(())
        })?;
        ensure!(count == disk.files, "incomplete cache");
        Ok(clean)
    }
}

fn child(dir: &File, name: &Path, directory: bool) -> Result<File> {
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOATIME;
    if directory {
        flags |= OFlags::DIRECTORY;
    }
    let file = File::from(fs::openat2(
        dir,
        name,
        flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
    )?);
    let stat = file.metadata()?;
    ensure!(
        if directory {
            stat.is_dir()
        } else {
            stat.is_file() && stat.nlink() == 1
        },
        "invalid cache entry"
    );
    Ok(file)
}

fn walk(
    dir: &File,
    prefix: &Path,
    visit: &mut impl FnMut(&File, &Path, &Path) -> Result<()>,
) -> Result<()> {
    ensure!(
        prefix.as_os_str().len() <= 4096 && prefix.components().count() <= 128,
        "cache nesting too deep"
    );
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = Path::new(std::ffi::OsStr::from_bytes(entry.file_name().to_bytes()));
        if name == Path::new(".") || name == Path::new("..") {
            continue;
        }
        let path = prefix.join(name);
        match entry.file_type() {
            FileType::Directory => walk(&child(dir, name, true)?, &path, visit)?,
            FileType::RegularFile => visit(dir, name, &path)?,
            _ => anyhow::bail!("unexpected cache entry"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs::{create_dir_all, write};
    use std::os::unix::fs::symlink;

    #[test]
    fn accepts_only_no_arguments_or_one_canonical_positive_pid() {
        let parse = |args: &[&str]| arguments(args.iter().map(OsString::from));
        assert_eq!(parse(&[]).unwrap(), None);
        assert_eq!(parse(&["42"]).unwrap(), Some(42));
        for arg in [
            "",
            "+1",
            "-1",
            "001",
            "0",
            "1 ",
            "1/2",
            "4294967296",
            "--help",
        ] {
            assert!(parse(&[arg]).is_err());
        }
        assert!(parse(&["42", "43"]).is_err());
    }

    fn healthy() -> Value {
        json!({
            "fs":"files{Ab_12}:omb-boat-files", "inUse":1,
            "diskCache":{
                "path":"/var/cache/ombfiles/vfs/files{Ab_12}/omb-boat-files",
                "pathMeta":"/var/cache/ombfiles/vfsMeta/files{Ab_12}/omb-boat-files",
                "files":0, "bytesUsed":0, "erroredFiles":0, "outOfSpace":false,
                "uploadsInProgress":0, "uploadsQueued":0
            }
        })
    }

    fn check(stats: Value, root: &Path) -> Result<bool> {
        serde_json::from_value::<Stats>(stats)?.clean(&File::open(root)?)
    }

    #[test]
    fn rc_uses_local_post_and_rejects_missing_invalid_or_unsuccessful_responses() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("rc.sock");
        let socket = path.to_str().unwrap();
        assert!(stats(socket).is_err());
        let listener = UnixListener::bind(socket).unwrap();
        let server = std::thread::spawn(move || {
            for (status, body) in [
                (200, healthy().to_string()),
                (200, "{".to_owned()),
                (302, healthy().to_string()),
                (500, healthy().to_string()),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines();
                assert_eq!(lines.next().unwrap().unwrap(), "POST /vfs/stats HTTP/1.1");
                assert!(lines.any(|l| l.unwrap().is_empty()));
                write!(stream, "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        assert!(stats(socket).is_ok());
        for _ in 0..3 {
            assert!(stats(socket).is_err());
        }
        server.join().unwrap();
    }

    #[test]
    fn requires_live_matching_rc_and_does_not_confuse_pending_with_clean() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(check(healthy(), root).is_err());
        create_dir_all(root.join("vfsMeta")).unwrap();
        create_dir_all(root.join("vfs")).unwrap();
        assert!(check(healthy(), root).unwrap());
        for key in ["uploadsQueued", "uploadsInProgress"] {
            let mut stats = healthy();
            stats["diskCache"][key] = json!(1);
            assert!(!check(stats, root).unwrap());
        }
        for (field, bad) in [
            ("/inUse", json!(0)),
            ("/fs", json!("files{../}:omb-boat-files")),
            ("/fs", json!("files{Ab_12}:other")),
            ("/diskCache/path", json!("/var/cache/ombfiles/vfs")),
            (
                "/diskCache/pathMeta",
                json!("/var/cache/ombfiles/vfsMeta/files{old}/omb-boat-files"),
            ),
            ("/diskCache/outOfSpace", json!(true)),
            ("/diskCache/erroredFiles", json!(1)),
            ("/diskCache/files", json!(1)),
            ("/diskCache/uploadsQueued", json!(-1)),
            ("/diskCache/uploadsInProgress", json!(null)),
        ] {
            let mut stats = healthy();
            *stats.pointer_mut(field).unwrap() = bad;
            assert!(check(stats, root).is_err(), "{field}");
        }
        let mut stats = healthy();
        stats["diskCache"]
            .as_object_mut()
            .unwrap()
            .remove("uploadsQueued");
        assert!(check(stats, root).is_err());
    }

    #[test]
    fn open_writer_and_orphan_metadata_block_even_when_both_rc_counters_are_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let data = root.join("vfs/files{Ab_12}/omb-boat-files");
        let meta = root.join("vfsMeta/files{Ab_12}/omb-boat-files");
        let old = root.join("vfsMeta/files{old}/omb-boat-files/sub");
        for dir in [&data, &meta, &old] {
            create_dir_all(dir).unwrap();
        }
        let mut stats = healthy();
        stats["diskCache"]["files"] = json!(1);
        let check = || check(stats.clone(), root);
        write(data.join("file"), b"content").unwrap();
        assert!(check().is_err());
        for invalid in [
            "",
            "{}",
            "{",
            r#"{"Dirty":null}"#,
            r#"{"Dirty":"false"}"#,
            r#"{"Dirty":true,"Dirty":false}"#,
        ] {
            write(meta.join("file"), invalid).unwrap();
            assert!(check().is_err());
        }
        write(meta.join("file"), r#"{"Dirty":true}"#).unwrap();
        assert!(!check().unwrap());
        write(meta.join("file"), r#"{"Dirty":false,"Size":7}"#).unwrap();
        assert!(check().unwrap());
        write(old.join("other"), r#"{"Dirty":true}"#).unwrap();
        assert!(!check().unwrap());
        write(old.join("other"), r#"{"Dirty":false}"#).unwrap();
        assert!(check().unwrap());
        symlink(meta.join("file"), old.join("link")).unwrap();
        assert!(check().is_err());
    }

    #[test]
    fn rejects_symlink_roots_and_subdirectories() {
        for name in ["vfs", "vfsMeta", "vfs/nested", "vfsMeta/nested"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            for dir in ["vfs", "vfsMeta", "outside"] {
                if name != dir {
                    create_dir_all(root.join(dir)).unwrap();
                }
            }
            symlink(root.join("outside"), root.join(name)).unwrap();
            assert!(check(healthy(), root).is_err());
        }
    }
}
