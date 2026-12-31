mod config;
mod container;
mod maintenance;
mod proxy;

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use tokio::net::TcpListener;

use config::Config;
use container::Container;
use maintenance::{Journal, Maintenance};
use proxy::Proxy;

const LISTEN: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 8787);
const HOME: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 8080);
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
    ensure!(args.next().is_none(), USAGE);
    match action.as_deref().and_then(|action| action.to_str()) {
        Some("--help" | "-h") => println!("{USAGE}"),
        Some("start") => start(&config)?,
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

fn start(path: &Path) -> Result<()> {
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
    BufReader::new(child.stdout.take().context("missing startup pipe")?)
        .read_line(&mut ready)
        .context("could not read runtime startup receipt")?;
    if ready.as_bytes() != READY {
        let _ = child.wait();
        bail!("supervisor startup failed; check the protected runtime.log");
    }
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
    let lock = private_open(&config.paths.state_dir.join("runtime.lock"), false)?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => return ready(listen),
        Err(error) => return Err(error).context("could not take supervisor lock"),
    }
    let listener = TcpListener::bind(listen)
        .await
        .context("could not bind private runtime port")?;
    let recovery = Journal::load(&config.paths.state_dir)?;
    let container = Container::start(&config.paths, docker, recovery.is_some()).await?;
    let config = Arc::new(config);
    let maintenance = Arc::new(Maintenance::new(config.clone(), container, recovery)?);
    ready(listener.local_addr()?)?;
    let proxy = Arc::new(Proxy::new(config, maintenance.clone(), home));
    tokio::select! {
        result = proxy.serve(listener) => result.context("runtime listener failed"),
        () = maintenance.watch() => bail!("lease watchdog stopped"),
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
