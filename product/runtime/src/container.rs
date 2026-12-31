use std::io;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::config::Settings;

const NAME: &str = "omb-boat-runtime-home";
const LABEL: &str = "org.togetherweown.omb-runtime=home-v1";
const IMAGE: &str = "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767";
const INSPECT: &str = concat!(
    r#"{"id":{{json .Id}},"image":{{json .Config.Image}},"label":{{json (index .Config.Labels "org.togetherweown.omb-runtime")}},"#,
    r#""state":{{json .State}},"mounts":{{json .Mounts}},"ports":{{json .HostConfig.PortBindings}},"network":{{json .HostConfig.NetworkMode}},"env":{{json .Config.Env}}}"#
);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(8);

pub fn command(program: impl AsRef<Path>) -> Command {
    let mut command = Command::new(program.as_ref());
    command
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    let parent = rustix::process::getpid();
    // Only the two process syscalls run between fork and exec.
    unsafe {
        command.as_std_mut().pre_exec(move || {
            use rustix::process::{Signal, getppid, set_parent_process_death_signal};
            set_parent_process_death_signal(Some(Signal::KILL))?;
            if getppid() != Some(parent) {
                return Err(io::Error::from_raw_os_error(1));
            }
            Ok(())
        });
    }
    command
}

pub async fn capture(command: &mut Command, timeout: impl Future<Output = ()>) -> Result<Vec<u8>> {
    let mut child = command.spawn().context("could not launch command")?;
    let mut stdout = child
        .stdout
        .take()
        .context("missing command stdout")?
        .take(65_537);
    let mut output = Vec::new();
    tokio::select! {
        result = async {
            stdout.read_to_end(&mut output).await?;
            ensure!(output.len() <= 65_536, "command response exceeded limit");
            Ok::<_, anyhow::Error>(child.wait().await?)
        } => {
            ensure!(result?.success(), "command failed");
            Ok(output)
        }
        () = timeout => {
            child.kill().await.context("could not terminate command")?;
            bail!("command timed out")
        }
    }
}

#[derive(Deserialize)]
struct Inspect {
    id: String,
    image: String,
    label: String,
    state: State,
    mounts: Vec<Mount>,
    ports: serde_json::Value,
    network: String,
    env: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    #[serde(rename = "Type")]
    kind: String,
    source: std::path::PathBuf,
    destination: String,
    #[serde(rename = "RW")]
    writable: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct State {
    running: bool,
    paused: bool,
    pid: u32,
    started_at: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PauseStamp {
    pid: u32,
    started_at: String,
}

pub struct Container {
    docker: PathBuf,
    docker_config: PathBuf,
    id: String,
}

impl Container {
    pub async fn start(settings: &Settings, docker: &Path, preserve_pause: bool) -> Result<Self> {
        let docker_config = settings.state_dir.join("docker-cli");
        match private_dir(&docker_config) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error).context("could not initialize Docker CLI directory"),
        }
        ensure!(
            std::fs::symlink_metadata(&docker_config)?.is_dir()
                && std::fs::read_dir(&docker_config)?.next().is_none(),
            "Docker CLI directory must be empty"
        );

        let listing = capture(
            docker_command(docker, &docker_config).args([
                "container",
                "ls",
                "--all",
                "--no-trunc",
                "--filter",
                "name=^/omb-boat-runtime-home$",
                "--format",
                "{{.ID}}",
            ]),
            tokio::time::sleep(COMMAND_TIMEOUT),
        )
        .await
        .context("could not list the managed Home container")?;
        let listing = std::str::from_utf8(&listing)?.trim();
        let id = if listing.is_empty() {
            let mount = format!(
                "type=bind,source={},target=/data",
                settings
                    .data_dir
                    .to_str()
                    .context("data directory must be UTF-8")?
            );
            ensure!(
                !settings.data_dir.to_string_lossy().contains(','),
                "data path contains comma"
            );
            let id = capture(
                docker_command(docker, &docker_config)
                    .args([
                        "container",
                        "create",
                        "--name",
                        NAME,
                        "--label",
                        LABEL,
                        "--network",
                        "bridge",
                        "--publish",
                        "127.0.0.1:8080:8080",
                        "--mount",
                        &mount,
                        "--env-file",
                    ])
                    .arg(&settings.home_env_file)
                    .args(["--restart", "unless-stopped", IMAGE]),
                tokio::time::sleep(Duration::from_secs(300)),
            )
            .await
            .context("could not create the pinned Home container")?;
            std::str::from_utf8(&id)?.trim().to_owned()
        } else {
            listing.to_owned()
        };
        ensure!(
            id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()),
            "unexpected container identifier"
        );
        let container = Self {
            docker: docker.to_owned(),
            docker_config,
            id,
        };
        let observed = container.inspect().await?;
        ensure!(
            observed.id == container.id
                && observed.image == IMAGE
                && observed.label == "home-v1"
                && observed.network == "bridge"
                && observed.ports
                    == serde_json::json!({
                        "8080/tcp": [{"HostIp": "127.0.0.1", "HostPort": "8080"}]
                    }),
            "managed container does not match the pinned Home configuration"
        );
        ensure!(
            observed.mounts.iter().any(|mount| {
                mount.kind == "bind"
                    && mount.source == settings.data_dir
                    && mount.destination == "/data"
                    && mount.writable
            }) && observed
                .mounts
                .iter()
                .filter(|mount| mount.kind == "bind")
                .count()
                == 1,
            "managed container does not have the requested Home data mount"
        );
        let bootstrap = std::fs::read_to_string(&settings.home_env_file)
            .context("could not read stock Home bootstrap file")?;
        ensure!(
            bootstrap
                .lines()
                .all(|setting| observed.env.iter().any(|value| value == setting)),
            "managed container does not match the stock Home bootstrap configuration"
        );
        if preserve_pause {
            return Ok(container);
        }
        if observed.state.paused {
            container.thaw().await?;
        }
        if !observed.state.running {
            container.effect("start").await?;
        }
        let state = container.inspect().await?.state;
        ensure!(
            state.running && !state.paused,
            "Home container did not start"
        );
        Ok(container)
    }

    async fn inspect(&self) -> Result<Inspect> {
        let output = capture(
            docker_command(&self.docker, &self.docker_config).args([
                "container",
                "inspect",
                "--format",
                INSPECT,
                &self.id,
            ]),
            tokio::time::sleep(COMMAND_TIMEOUT),
        )
        .await
        .context("could not inspect the managed Home container")?;
        serde_json::from_slice(&output).context("invalid managed container status")
    }

    async fn effect(&self, action: &str) -> Result<()> {
        capture(
            docker_command(&self.docker, &self.docker_config).args(["container", action, &self.id]),
            tokio::time::sleep(COMMAND_TIMEOUT),
        )
        .await
        .with_context(|| format!("could not {action} the managed Home container"))?;
        Ok(())
    }

    pub async fn pause(&self) -> Result<PauseStamp> {
        let state = self.inspect().await?.state;
        ensure!(
            state.running && !state.paused,
            "Home was not running before pause"
        );
        let before = PauseStamp {
            pid: state.pid,
            started_at: state.started_at,
        };
        self.effect("pause").await?;
        let after = self.paused().await?;
        ensure!(before == after, "Home changed process during pause");
        Ok(after)
    }

    pub async fn paused(&self) -> Result<PauseStamp> {
        let state = self.inspect().await?.state;
        ensure!(
            state.running && state.paused && state.pid != 0,
            "Home writers are not confirmed paused"
        );
        Ok(PauseStamp {
            pid: state.pid,
            started_at: state.started_at,
        })
    }

    pub async fn thaw(&self) -> Result<()> {
        if self.inspect().await?.state.paused {
            self.effect("unpause").await?;
        }
        let state = self.inspect().await?.state;
        ensure!(!state.paused, "Home is still paused");
        if !state.running {
            self.effect("start").await?;
        }
        Ok(())
    }
}

fn docker_command(docker: &Path, config: &Path) -> Command {
    let mut command = command(docker);
    command
        .arg("--config")
        .arg(config)
        .args(["--host", "unix:///var/run/docker.sock"]);
    command
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}
