mod config;
mod container;
mod image;
mod maintenance;
mod proxy;
mod sandbox;

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::time::{Instant, sleep_until, timeout};

use config::Config;
use container::Container;
use maintenance::{Journal, Maintenance};
use proxy::Proxy;

const LISTEN: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 8787);
const HOME: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 8080);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(300);
const READY: &[u8] = b"runtime ready\n";
const USAGE: &str = "Usage: omb-runtime [--config FILE] start|serve";

fn main() {
    if let Err(error) = run() {
        eprintln!("omb-runtime: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut config = PathBuf::from(config::DEFAULT_PATH);
    let mut action = args.next();
    if action.as_deref().is_some_and(|arg| arg == "--config") {
        config = args.next().context(USAGE)?.into();
        action = args.next();
    }
    if matches!(
        action.as_deref().and_then(|a| a.to_str()),
        Some("switch-image" | "rollback-image")
    ) {
        let old = args.next().context(USAGE)?;
        let new = args.next().context(USAGE)?;
        ensure!(
            args.next().is_none() && config == Path::new(config::DEFAULT_PATH),
            USAGE
        );
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(image::change(
                &config,
                Path::new("docker"),
                old.to_str().context(USAGE)?,
                new.to_str().context(USAGE)?,
                action.as_deref() == Some("rollback-image".as_ref()),
            ));
    }
    ensure!(args.next().is_none(), USAGE);
    match action.as_deref().and_then(|action| action.to_str()) {
        Some("--help" | "-h") => println!("{USAGE}"),
        Some("image-info") => image::info(&config)?,
        Some("start") => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(start(&config))?,
        Some("serve") => {
            let config = Config::load(&config)?;
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?
                .block_on(serve(config, LISTEN, HOME, Path::new("docker"), |_| {
                    announce_ready(io::stdout())
                }))?;
        }
        _ => bail!(USAGE),
    }
    Ok(())
}

async fn start(path: &Path) -> Result<()> {
    let config = Config::load(path)?;
    let log = private_open(&config.paths.state_dir.join("runtime.log"), true)?;
    let mut child = Command::new("setsid")
        .arg(std::env::current_exe()?)
        .arg("--config")
        .arg(path)
        .arg("serve")
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .spawn()
        .context("could not launch detached supervisor")?;
    let mut ready = String::new();
    let mut receipt = BufReader::new(child.stdout.take().context("missing startup pipe")?);
    timeout(
        STARTUP_TIMEOUT + Duration::from_secs(5),
        receipt.read_line(&mut ready),
    )
    .await
    .context("Home startup receipt timed out; check the protected runtime.log")?
    .context("could not read runtime startup receipt")?;
    ensure!(
        ready.as_bytes() == READY,
        "Home startup did not complete; check the protected runtime.log"
    );
    announce_ready(io::stdout())
}

fn announce_ready(mut output: impl Write) -> Result<()> {
    match output.write_all(READY).and_then(|()| output.flush()) {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.context("could not write runtime startup receipt"),
    }
}

async fn serve(
    config: Config,
    listen: SocketAddr,
    home: SocketAddr,
    docker: &Path,
    ready: impl FnOnce(SocketAddr) -> Result<()>,
) -> Result<()> {
    serve_until(
        config,
        listen,
        home,
        docker,
        Instant::now() + STARTUP_TIMEOUT,
        ready,
    )
    .await
}

async fn serve_until(
    config: Config,
    listen: SocketAddr,
    home: SocketAddr,
    docker: &Path,
    deadline: Instant,
    ready: impl FnOnce(SocketAddr) -> Result<()>,
) -> Result<()> {
    let startup = private_open(&config.paths.state_dir.join("startup.lock"), false)?;
    loop {
        match startup.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                ensure!(
                    Instant::now() < deadline,
                    "another Home startup is still pending"
                );
                sleep_until(deadline.min(Instant::now() + Duration::from_millis(100))).await;
            }
            Err(error) => return Err(error).context("could not take startup lock"),
        }
    }
    let startup = FileLock(startup);
    // A caller can load the old configuration and queue behind an image change.
    ensure!(
        Config::load(&config.source)?.paths == config.paths,
        "configuration changed during startup"
    );
    let lock = private_open(&config.paths.state_dir.join("runtime.lock"), false)?;
    let _lock = match lock.try_lock() {
        Ok(()) => FileLock(lock),
        Err(std::fs::TryLockError::WouldBlock) => {
            let preserve_pause = (config.paths.files_mount || config.paths.sandbox)
                && Journal::load(&config.paths.state_dir)?.is_some();
            Container::check_existing(&config.paths, docker, preserve_pause, deadline).await?;
            return ready(listen);
        }
        Err(error) => return Err(error).context("could not take supervisor lock"),
    };
    let listener = TcpListener::bind(listen)
        .await
        .context("could not bind private runtime port")?;
    let mut recovery = Journal::load(&config.paths.state_dir)?;
    let (container, pause) =
        Container::start(&config.paths, docker, recovery.is_some(), deadline).await?;
    if (config.paths.files_mount || config.paths.sandbox)
        && let Some(journal) = &mut recovery
    {
        journal.retain_matching_artifact(&config.paths.state_dir, pause.as_ref())?;
        // Docker discovery and mount checks can outlast the original lease.
        // An expired lease cannot justify announcing a stopped Home as ready.
        if journal.expired() {
            container.resume_after_expiry(deadline).await?;
            recovery = None;
        }
    }
    let config = Arc::new(config);
    let maintenance = Arc::new(Maintenance::new(config.clone(), container, recovery)?);
    let control = image::listen(&config.paths.state_dir)?;
    ready(listener.local_addr()?)?;
    drop(startup);
    let proxy = Arc::new(Proxy::new(config, maintenance.clone(), home));
    tokio::select! {
        result = proxy.serve(listener) => result.context("runtime listener failed"),
        result = image::shutdown(control, &maintenance) => result,
        () = maintenance.watch() => bail!("lease watchdog stopped"),
    }
}

pub(crate) struct FileLock(pub(crate) File);

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn private_open(path: &Path, append: bool) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .append(append)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
}

#[cfg(test)]
mod tests;
