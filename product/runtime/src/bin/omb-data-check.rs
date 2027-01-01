//! Fixed sudo entry point. Emit only the non-sensitive proof, even on failure.
use std::ffi::{CStr, OsString};
use std::fs::File;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use omb_runtime::{DATA_CACHE, DATA_MOUNT, DataMount, DataStatus, open_mount};
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};

fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|_| {}));
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(2400));
        std::process::exit(1);
    });
    let Ok(json) = run().and_then(|status| Ok(serde_json::to_string(&status)?)) else {
        return ExitCode::FAILURE;
    };
    println!("{json}");
    ExitCode::SUCCESS
}

fn arguments(args: impl Iterator<Item = OsString>) -> Result<(bool, Option<u32>)> {
    let mut args = args.peekable();
    let sync = args.next_if(|arg| arg == "--sync").is_some();
    let Some(arg) = args.next() else {
        return Ok((sync, None));
    };
    let s = arg.to_str().context("invalid PID")?;
    let pid: u32 = s.parse()?;
    ensure!(
        args.next().is_none() && pid > 0 && pid <= i32::MAX as u32 && pid.to_string() == s,
        "invalid arguments"
    );
    Ok((sync, Some(pid)))
}

fn run() -> Result<DataStatus> {
    let (sync, pid) = arguments(std::env::args_os().skip(1))?;
    let mounts = DataMount::host()?;
    let data = open_mount(DATA_MOUNT, mounts.fuse)?;
    let cache = open_mount(DATA_CACHE, mounts.cache)?;
    fs::fstatfs(&data)?;
    if sync {
        fs::syncfs(&data)?;
    }
    let idle = metrics()?;
    let empty = staging_empty(&cache)?;
    let clean = idle && empty && (!sync || metrics()?);
    ensure!(mounts == DataMount::host()?, "mount changed");
    if let Some(pid) = pid {
        let bytes = std::fs::read(format!("/proc/{pid}/mountinfo"))?;
        mounts.verify_bind(&String::from_utf8_lossy(&bytes))?;
    }
    Ok(DataStatus { mounts, clean })
}

fn metrics() -> Result<bool> {
    fetch_metrics("http://127.0.0.1:9567/metrics")
}

fn fetch_metrics(url: &str) -> Result<bool> {
    let output = Command::new("/usr/bin/curl")
        .env_clear()
        .args([
            "-qfs",
            "--max-time",
            "2",
            "--max-filesize",
            "262144",
            "--write-out",
            "\n%{http_code}",
            url,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    ensure!(
        output.status.success() && output.stdout.len() <= 262148,
        "metrics failed"
    );
    let body = output
        .stdout
        .strip_suffix(b"\n200")
        .context("unexpected HTTP status")?;
    metrics_clean(std::str::from_utf8(body)?)
}

fn metrics_clean(body: &str) -> Result<bool> {
    let mut blocks = false;
    let mut staging = [false; 3];
    let mut clean = true;
    for line in body.lines().map(str::trim) {
        let name = line.split(['{', ' ', '\t']).next().unwrap_or_default();
        match name {
            "juicefs_blockcache_stage_blocks" => blocks = true,
            "juicefs_blockcache_stage_bytes" => (),
            // Community Edition 1.4.2 exports this complete set instead.
            "juicefs_staging_blocks" => staging[0] = true,
            "juicefs_staging_block_bytes" => staging[1] = true,
            "juicefs_staging_writing_blocks" => staging[2] = true,
            _ => continue,
        }
        let mut sample = &line[name.len()..];
        if sample.starts_with('{') {
            sample = sample.split_once('}').context("invalid labels")?.1;
        }
        ensure!(sample.starts_with([' ', '\t']), "missing metric value");
        let value: f64 = sample.trim().parse()?;
        ensure!(value.is_finite() && value >= 0.0, "invalid gauge");
        clean &= value == 0.0;
    }
    ensure!(blocks || staging == [true; 3], "missing staging gauges");
    Ok(clean)
}

fn directory(parent: &File, name: &CStr) -> rustix::io::Result<File> {
    fs::openat2(
        parent,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOATIME,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
    )
    .map(File::from)
}

fn staging_empty(cache: &File) -> Result<bool> {
    // Check both the direct layout and JuiceFS's <volume UUID>/rawstaging.
    // Avoid walking the potentially very large clean block cache.
    let mut empty = volume_empty(cache)?;
    for entry in Dir::read_from(cache)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b".." | b"rawstaging") {
            continue;
        }
        match entry.file_type() {
            FileType::Directory => empty &= volume_empty(&directory(cache, name)?)?,
            FileType::RegularFile => (),
            _ => bail!("unexpected cache entry"),
        }
    }
    Ok(empty)
}

fn volume_empty(dir: &File) -> Result<bool> {
    match directory(dir, c"rawstaging") {
        Ok(staging) => walk(&staging, 0),
        Err(rustix::io::Errno::NOENT) => Ok(true),
        Err(e) => Err(e.into()),
    }
}

fn walk(dir: &File, depth: usize) -> Result<bool> {
    ensure!(depth <= 128, "cache nesting too deep");
    let mut empty = true;
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        match entry.file_type() {
            FileType::Directory => empty &= walk(&directory(dir, name)?, depth + 1)?,
            FileType::RegularFile => empty = false,
            _ => bail!("unexpected staging entry"),
        }
    }
    Ok(empty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};
    use std::os::unix::{fs::symlink, net::UnixListener};

    #[test]
    fn only_sync_then_optional_canonical_pid() {
        let parse = |args: &[&str]| arguments(args.iter().map(OsString::from));
        assert_eq!(parse(&[]).unwrap(), (false, None));
        assert_eq!(parse(&["--sync"]).unwrap(), (true, None));
        assert_eq!(parse(&["42"]).unwrap(), (false, Some(42)));
        assert_eq!(parse(&["--sync", "42"]).unwrap(), (true, Some(42)));
        for bad in [
            "",
            "+1",
            "-1",
            "001",
            "0",
            "1 ",
            "1/2",
            "2147483648",
            "--help",
        ] {
            assert!(parse(&[bad]).is_err());
            assert!(parse(&["--sync", bad]).is_err());
        }
        for args in [["--sync", "--sync"], ["42", "--sync"], ["42", "43"]] {
            assert!(parse(&args).is_err());
        }
    }

    #[test]
    fn all_staging_gauges_must_be_finite_and_idle() {
        let blocks = "juicefs_blockcache_stage_blocks";
        let bytes = "juicefs_blockcache_stage_bytes";
        let body = format!("# HELP {blocks} ignored\nother 1\n{blocks}{{mp=\"a b\"}} 0.0");
        assert!(metrics_clean(&body).unwrap());
        assert!(metrics_clean(&format!("{body}\n{bytes} 0e0")).unwrap());
        for dirty in [
            format!("{blocks} 1"),
            format!("{body}\n{blocks}{{mp=\"b\"}} 2"),
            format!("{body}\n{bytes} 3"),
        ] {
            assert!(!metrics_clean(&dirty).unwrap());
        }
        for bad in [
            "",
            "# juicefs_blockcache_stage_blocks 0",
            "juicefs_blockcache_stage_bytes 0",
            "juicefs_blockcache_stage_blocks_total 0",
            "juicefs_staging_blocks 0",
        ] {
            assert!(metrics_clean(bad).is_err());
        }
        for bad in ["NaN", "inf", "-1", "0 1", "", "abc", "1e999"] {
            assert!(metrics_clean(&format!("{blocks} {bad}")).is_err());
            assert!(metrics_clean(&format!("{body}\n{bytes} {bad}")).is_err());
        }
        let ce = "juicefs_staging_blocks 0\njuicefs_staging_block_bytes 0\njuicefs_staging_writing_blocks 0";
        assert!(metrics_clean(ce).unwrap());
        assert!(!metrics_clean(&ce.replace("writing_blocks 0", "writing_blocks 2")).unwrap());
    }

    #[test]
    fn metrics_require_http_success_and_bounded_body() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/metrics", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (status, extra) in [(200, 0), (302, 0), (500, 0), (200, 262144)] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&socket).lines();
                assert_eq!(lines.next().unwrap().unwrap(), "GET /metrics HTTP/1.1");
                assert!(lines.any(|l| l.unwrap().is_empty()));
                let body = format!("juicefs_blockcache_stage_blocks 0\n#{}", "a".repeat(extra));
                let _ = write!(
                    socket,
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        assert!(fetch_metrics(&url).unwrap());
        for _ in 0..3 {
            assert!(fetch_metrics(&url).is_err());
        }
        server.join().unwrap();
    }

    #[test]
    fn staging_walk_checks_every_volume_without_following_links() {
        for relative in ["rawstaging", "uuid/rawstaging"] {
            let tmp = tempfile::tempdir().unwrap();
            let cache = File::open(tmp.path()).unwrap();
            assert!(staging_empty(&cache).unwrap());
            let path = tmp.path().join(relative).join("chunks/0");
            create_dir_all(&path).unwrap();
            assert!(staging_empty(&cache).unwrap());
            write(path.join("pending"), b"").unwrap();
            assert!(!staging_empty(&cache).unwrap());
            let socket = UnixListener::bind(path.join("socket")).unwrap();
            assert!(staging_empty(&cache).is_err());
            drop(socket);
            std::fs::remove_file(path.join("socket")).unwrap();
            symlink(tmp.path(), path.join("link")).unwrap();
            assert!(staging_empty(&cache).is_err());
        }
        let tmp = tempfile::tempdir().unwrap();
        symlink(tmp.path(), tmp.path().join("rawstaging")).unwrap();
        assert!(staging_empty(&File::open(tmp.path()).unwrap()).is_err());
    }
}
