use std::io;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use omb_runtime::{DATA_DEST, DESTINATION, DataMount, DataStatus, FILES, FilesMount, FilesStatus};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::config::Settings;
use crate::sandbox::{self, SandboxInspect};

const NAME: &str = "omb-boat-runtime-home";
const LABEL: &str = "org.togetherweown.omb-runtime=home-v1";
pub(crate) const IMAGE: &str = "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767";
const INSPECT: &str = concat!(
    r#"{"id":{{json .Id}},"image":{{json .Config.Image}},"label":{{json (index .Config.Labels "org.togetherweown.omb-runtime")}},"#,
    r#""restart":{{json .HostConfig.RestartPolicy.Name}},"state":{{json .State}},"mounts":{{json .Mounts}},"ports":{{json .HostConfig.PortBindings}},"network":{{json .HostConfig.NetworkMode}},"env":{{json .Config.Env}},"#,
    r#""sandbox":{"apparmor":{{json .AppArmorProfile}},"options":{{json .HostConfig.SecurityOpt}},"masked":{{json .HostConfig.MaskedPaths}},"readonly":{{json .HostConfig.ReadonlyPaths}},"#,
    r#""privileged":{{json .HostConfig.Privileged}},"init":{{json .HostConfig.Init}},"shm":{{json .HostConfig.ShmSize}},"cap_add":{{json .HostConfig.CapAdd}},"cap_drop":{{json .HostConfig.CapDrop}}}}"#
);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(8);
const STARTUP_RETRY: Duration = Duration::from_secs(1);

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
    #[serde(default)]
    restart: String,
    ports: serde_json::Value,
    network: String,
    env: Vec<String>,
    sandbox: Option<SandboxInspect>,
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

#[derive(Deserialize, PartialEq)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files: Option<FilesMount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<DataMount>,
}

pub struct Container {
    docker: PathBuf,
    docker_config: PathBuf,
    data_dir: PathBuf,
    files: Option<FilesMount>,
    data: Option<DataMount>,
    sandbox: bool,
    id: String,
}

impl Mount {
    fn bind(&self, source: &Path, destination: &str) -> bool {
        self.kind == "bind"
            && self.source == source
            && self.destination == destination
            && self.writable
    }
}

async fn host_files(
    settings: &Settings,
    docker: &Path,
    deadline: Instant,
) -> Result<Option<FilesMount>> {
    if !settings.files_mount {
        return Ok(None);
    }
    Ok(Some(files_status(docker, None, deadline).await?.mounts))
}

fn host_mounts(_docker: &Path) -> Result<FilesMount> {
    #[cfg(test)]
    return FilesMount::parse(&std::fs::read_to_string(
        _docker.with_file_name("mountinfo"),
    )?);
    #[cfg(not(test))]
    FilesMount::host()
}

async fn files_status(docker: &Path, pid: Option<u32>, deadline: Instant) -> Result<FilesStatus> {
    #[cfg(not(test))]
    let mut sudo = command("/usr/bin/sudo");
    #[cfg(test)]
    let mut sudo = command(docker.with_file_name("sudo"));
    sudo.args(["-n", "/usr/local/libexec/omb-files-check"]);
    if let Some(pid) = pid {
        ensure!(pid != 0, "missing Home PID");
        sudo.arg(pid.to_string());
    }
    let deadline = deadline.min(Instant::now() + Duration::from_millis(2500));
    ensure!(Instant::now() < deadline, "files check deadline elapsed");
    let bytes = tokio::time::timeout_at(deadline, capture(&mut sudo, std::future::pending()))
        .await
        .context("files check timed out")??;
    let status: FilesStatus = serde_json::from_slice(&bytes).context("invalid files check")?;
    ensure!(
        host_mounts(docker)? == status.mounts,
        "Home files mount changed"
    );
    Ok(status)
}

async fn host_data(
    settings: &Settings,
    docker: &Path,
    deadline: Instant,
) -> Result<Option<DataMount>> {
    if !settings.data_mount {
        return Ok(None);
    }
    let mounts = data_status(docker, None, false, deadline).await?.mounts;
    crate::config::validate_directory(&settings.data_dir)?;
    Ok(Some(mounts))
}

fn host_data_mounts(_docker: &Path) -> Result<DataMount> {
    #[cfg(test)]
    return DataMount::parse(&std::fs::read_to_string(
        _docker.with_file_name("data-mountinfo"),
    )?);
    #[cfg(not(test))]
    DataMount::host()
}

async fn data_status(
    docker: &Path,
    pid: Option<u32>,
    sync: bool,
    deadline: Instant,
) -> Result<DataStatus> {
    #[cfg(not(test))]
    let mut check = {
        let mut sudo = command("/usr/bin/sudo");
        sudo.args(["-n", "/usr/local/libexec/omb-data-check"]);
        sudo
    };
    #[cfg(test)]
    let mut check = command(docker.with_file_name("omb-data-check"));
    if sync {
        check.arg("--sync");
    }
    if let Some(pid) = pid {
        ensure!(pid != 0, "missing Home PID");
        check.arg(pid.to_string());
    }
    let deadline = deadline.min(Instant::now() + Duration::from_millis(2500));
    let bytes = capture_until(&mut check, deadline)
        .await
        .context("data check failed")?;
    let status: DataStatus = serde_json::from_slice(&bytes).context("invalid data check")?;
    ensure!(
        host_data_mounts(docker)? == status.mounts,
        "Home data mount changed"
    );
    Ok(status)
}

async fn require_sandbox(docker: &Path, config: &Path, deadline: Instant) -> Result<()> {
    let deadline = deadline.min(Instant::now() + COMMAND_TIMEOUT);
    let options = capture_until(
        docker_command(docker, config).args(["info", "--format", "{{json .SecurityOptions}}"]),
        deadline,
    )
    .await
    .context("could not check local Docker sandbox support")?;
    let options: Vec<String> = serde_json::from_slice(&options)?;
    for required in ["name=apparmor", "name=seccomp"] {
        ensure!(
            options
                .iter()
                .any(|option| option.split(',').next() == Some(required)),
            "local Docker lacks sandbox support: {required}"
        );
    }

    #[cfg(not(test))]
    let mut sudo = command("/usr/bin/sudo");
    #[cfg(test)]
    let mut sudo = command(docker.with_file_name("sudo"));
    capture_until(
        sudo.args(["-n", "/usr/local/libexec/omb-sandbox-check"]),
        deadline,
    )
    .await
    .context("could not verify the pinned profiles and load the Home AppArmor policy")?;
    Ok(())
}

fn validate_docker_config(docker_config: &Path) -> Result<()> {
    ensure!(
        std::fs::symlink_metadata(docker_config)?.is_dir()
            && std::fs::read_dir(docker_config)?.next().is_none(),
        "Docker CLI directory must be empty"
    );

    Ok(())
}

impl Container {
    pub async fn start(
        settings: &Settings,
        docker: &Path,
        preserve_pause: bool,
        deadline: Instant,
    ) -> Result<(Self, Option<PauseStamp>)> {
        let docker_config = settings.state_dir.join("docker-cli");
        match private_dir(&docker_config) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error).context("could not initialize Docker CLI directory"),
        }
        validate_docker_config(&docker_config)?;

        let (id, files, data) = retry_startup(deadline, || async {
            if let Some(id) = find_managed(docker, &docker_config, deadline).await? {
                if settings.sandbox {
                    require_sandbox(docker, &docker_config, deadline).await?;
                }
                return Ok((
                    id,
                    host_files(settings, docker, deadline).await?,
                    host_data(settings, docker, deadline).await?,
                ));
            }
            ensure_image(docker, &docker_config, settings.image(), deadline).await?;
            let files = host_files(settings, docker, deadline).await?;
            let data = host_data(settings, docker, deadline).await?;
            let created = create_managed(settings, docker, &docker_config, deadline).await;
            if let Some(id) = find_managed(docker, &docker_config, deadline).await? {
                return Ok((id, files, data));
            }
            created?;
            bail!("managed Home container was not visible after creation");
        })
        .await?;
        let container = Self {
            docker: docker.to_owned(),
            docker_config,
            data_dir: settings.data_dir.clone(),
            files,
            data,
            sandbox: settings.sandbox,
            id,
        };
        let observed = retry_startup(deadline, || container.inspect_until(deadline)).await?;
        container.validate_home(&observed, settings)?;
        if !preserve_pause && (!observed.state.running || observed.state.paused) {
            retry_startup(deadline, || container.ensure_running(deadline)).await?;
        }
        let pause = if container.managed_restart() {
            retry_startup(deadline, || {
                container.verify_state(deadline, preserve_pause)
            })
            .await?
        } else {
            None
        };
        Ok((container, pause))
    }

    fn validate_home(&self, observed: &Inspect, settings: &Settings) -> Result<()> {
        ensure!(
            observed.id == self.id
                && observed.image == settings.image()
                && observed.label == "home-v1"
                && observed.network == "bridge"
                && observed.ports
                    == serde_json::json!({
                        "8080/tcp": [{"HostIp": "127.0.0.1", "HostPort": "8080"}]
                    }),
            "managed container does not match the pinned Home configuration"
        );
        if self.files.is_none() {
            ensure!(
                observed
                    .mounts
                    .iter()
                    .any(|m| m.bind(&settings.data_dir, "/data"))
                    && observed.mounts.iter().filter(|m| m.kind == "bind").count() == 1,
                "managed container does not have the requested Home data mount"
            );
        }
        let bootstrap = std::fs::read_to_string(&settings.home_env_file)
            .context("could not read stock Home bootstrap file")?;
        ensure!(
            bootstrap
                .lines()
                .all(|setting| observed.env.iter().any(|value| value == setting)),
            "managed container does not match the stock Home bootstrap configuration"
        );
        Ok(())
    }

    // Recheck the host prerequisites before relying on an old readiness receipt.
    pub async fn check_existing(
        settings: &Settings,
        docker: &Path,
        preserve_pause: bool,
        deadline: Instant,
    ) -> Result<()> {
        if settings.managed_restart() || settings.image.is_some() {
            let container = Self::existing(settings, docker, deadline)
                .await?
                .context("Home absent")?;
            let observed = container.inspect_until(deadline).await?;
            container.validate_home(&observed, settings)?;
            if container.sandbox {
                require_sandbox(docker, &container.docker_config, deadline).await?;
            }
            container.verify_state(deadline, preserve_pause).await?;
        }
        Ok(())
    }

    async fn existing(
        settings: &Settings,
        docker: &Path,
        deadline: Instant,
    ) -> Result<Option<Self>> {
        let docker_config = settings.state_dir.join("docker-cli");
        validate_docker_config(&docker_config)?;
        let Some(id) = find_managed(docker, &docker_config, deadline).await? else {
            return Ok(None);
        };
        Ok(Some(Self {
            files: host_files(settings, docker, deadline).await?,
            data: host_data(settings, docker, deadline).await?,
            data_dir: settings.data_dir.clone(),
            docker: docker.to_owned(),
            docker_config,
            sandbox: settings.sandbox,
            id,
        }))
    }

    pub async fn remove_for_switch(
        settings: &Settings,
        docker: &Path,
        rollback: bool,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(90);
        let Some(container) = Self::existing(settings, docker, deadline).await? else {
            ensure!(rollback, "Home absent before switch");
            return Ok(());
        };
        let observed = container.inspect_until(deadline).await?;
        container.validate_home(&observed, settings)?;
        ensure!(!observed.state.paused, "Home is frozen");
        if observed.state.running {
            container
                .check_files(&observed.state, true, deadline)
                .await?;
            container
                .check_data(&observed.state, true, true, deadline)
                .await?;
            capture_until(
                docker_command(docker, &container.docker_config).args([
                    "container",
                    "stop",
                    "--time",
                    "60",
                    &container.id,
                ]),
                deadline,
            )
            .await?;
        }
        let stopped = container.inspect_until(deadline).await?;
        container.validate_home(&stopped, settings)?;
        ensure!(
            !stopped.state.running && !stopped.state.paused,
            "Home did not stop"
        );
        container
            .check_data(&stopped.state, true, true, deadline)
            .await?;
        container.effect_until("rm", deadline).await?;
        ensure!(
            find_managed(docker, &container.docker_config, deadline)
                .await?
                .is_none(),
            "Home still present"
        );
        Ok(())
    }

    async fn verify_state(
        &self,
        deadline: Instant,
        preserve_pause: bool,
    ) -> Result<Option<PauseStamp>> {
        let state = self.inspect_until(deadline).await?.state;
        // A cold boot with restart=no has no process to inspect yet. Only a
        // live freeze journal can hold admission closed while we serve thaw.
        ensure!(
            (state.running && (preserve_pause || !state.paused))
                || (preserve_pause && !state.running && !state.paused && state.pid == 0),
            "unexpected Home state"
        );
        self.check_files(&state, false, deadline).await?;
        self.check_data(&state, false, false, deadline).await?;
        Ok(state.paused.then(|| self.pause_stamp(state)))
    }

    async fn check_files(&self, state: &State, sleep: bool, deadline: Instant) -> Result<()> {
        if let Some(expected) = self.files {
            let pid = (state.running || state.paused).then_some(state.pid);
            let status = files_status(&self.docker, pid, deadline).await?;
            ensure!(
                status.mounts == expected && (!sleep || status.clean),
                "Home files not ready"
            );
            ensure!(
                self.inspect_until(deadline).await?.state == *state,
                "Home changed during files check"
            );
        }
        Ok(())
    }

    async fn check_data(
        &self,
        state: &State,
        sync: bool,
        require_clean: bool,
        deadline: Instant,
    ) -> Result<bool> {
        let Some(expected) = self.data else {
            return Ok(true);
        };
        let pid = (state.running || state.paused).then_some(state.pid);
        let status = data_status(&self.docker, pid, sync, deadline).await?;
        ensure!(
            status.mounts == expected && (!require_clean || status.clean),
            "Home data not ready"
        );
        ensure!(
            self.inspect_until(deadline).await?.state == *state,
            "Home changed during data check"
        );
        Ok(status.clean)
    }

    #[cfg(test)]
    pub fn snapshot_fixture(&self) -> Command {
        command(self.docker.with_file_name("omb-data-snapshot"))
    }

    pub async fn wait_data_clean(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if self.data.is_none() {
            return Ok(());
        }
        let interval = Duration::from_millis(if cfg!(test) { 25 } else { 200 });
        tokio::select! {
            biased;
            () = cancel.cancelled() => bail!("data flush cancelled"),
            () = sleep_until(deadline) => bail!("data flush expired"),
            result = async {
                let state = self.inspect_until(deadline).await?.state;
                ensure!(state.running && state.paused, "Home not frozen");
                while !self.check_data(&state, true, false, deadline).await? {
                    tokio::time::sleep(interval).await;
                }
                ensure!(Instant::now() < deadline && !cancel.is_cancelled(), "data flush expired");
                Ok(())
            } => result,
        }
    }

    pub fn check_host_mounts(&self) -> Result<()> {
        if let Some(expected) = self.data {
            ensure!(
                host_data_mounts(&self.docker)? == expected,
                "Home data mount changed"
            );
        }
        if let Some(expected) = self.files {
            ensure!(
                host_mounts(&self.docker)? == expected,
                "Home files mount changed"
            );
        }
        Ok(())
    }

    pub fn managed_restart(&self) -> bool {
        self.sandbox || self.files.is_some() || self.data.is_some()
    }

    pub async fn needs_recovery(&self) -> Result<bool> {
        if !self.managed_restart() {
            return Ok(false);
        }
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        let state = self.inspect_until(deadline).await?.state;
        if self.data.is_some() && state.running && !state.paused {
            return Ok(self
                .check_data(&state, false, false, deadline)
                .await
                .is_err());
        }
        Ok(!state.running && !state.paused)
    }

    pub async fn recover_stopped(&self) -> Result<()> {
        let deadline = Instant::now() + COMMAND_TIMEOUT * 2;
        self.ensure_running(deadline).await?;
        self.verify_state(deadline, false).await?;
        Ok(())
    }

    pub async fn sleep_ready(&self) -> Result<()> {
        if self.files.is_some() || self.data.is_some() {
            self.before_pause().await?;
        }
        Ok(())
    }

    async fn ensure_running(&self, deadline: Instant) -> Result<()> {
        let state = self.inspect_until(deadline).await?.state;
        let action = if state.paused {
            "unpause"
        } else if !state.running {
            "start"
        } else {
            return Ok(());
        };
        self.check_files(&state, false, deadline).await?;
        self.check_data(&state, false, false, deadline).await?;
        if self.sandbox && action == "start" {
            require_sandbox(&self.docker, &self.docker_config, deadline).await?;
        }
        let effect = self.effect_until(action, deadline).await;
        let state = self.inspect_until(deadline).await?.state;
        if state.running && !state.paused {
            return Ok(());
        }
        effect?;
        bail!("managed Home container is not running yet");
    }

    async fn inspect(&self) -> Result<Inspect> {
        self.inspect_until(Instant::now() + COMMAND_TIMEOUT).await
    }

    async fn inspect_until(&self, deadline: Instant) -> Result<Inspect> {
        let output = capture_until(
            docker_command(&self.docker, &self.docker_config).args([
                "container",
                "inspect",
                "--format",
                INSPECT,
                &self.id,
            ]),
            deadline.min(Instant::now() + COMMAND_TIMEOUT),
        )
        .await
        .context("could not inspect the managed Home container")?;
        let observed: Inspect =
            serde_json::from_slice(&output).context("invalid managed container status")?;
        if self.sandbox {
            ensure!(
                observed.id == self.id && observed.restart == "no",
                "sandboxed Home must be started by the runtime"
            );
            observed
                .sandbox
                .as_ref()
                .context("missing managed Home sandbox configuration")?
                .validate()?;
        }
        if self.files.is_some() || self.data.is_some() {
            ensure!(
                observed.id == self.id
                    && observed.restart == "no"
                    && observed.mounts.len() == 1 + usize::from(self.files.is_some())
                    && observed
                        .mounts
                        .iter()
                        .any(|m| m.bind(&self.data_dir, DATA_DEST))
                    && (self.files.is_none()
                        || observed
                            .mounts
                            .iter()
                            .any(|m| m.bind(Path::new(FILES), DESTINATION))),
                "unexpected mounted Home configuration"
            );
        }
        Ok(observed)
    }

    async fn effect(&self, action: &str) -> Result<()> {
        self.effect_until(action, Instant::now() + COMMAND_TIMEOUT)
            .await
    }

    async fn effect_until(&self, action: &str, deadline: Instant) -> Result<()> {
        capture_until(
            docker_command(&self.docker, &self.docker_config).args(["container", action, &self.id]),
            deadline.min(Instant::now() + COMMAND_TIMEOUT),
        )
        .await
        .with_context(|| format!("could not {action} the managed Home container"))?;
        Ok(())
    }

    pub async fn before_pause(&self) -> Result<PauseStamp> {
        self.stamp(false, false).await
    }

    pub async fn pause(&self, before: PauseStamp) -> Result<PauseStamp> {
        self.effect("pause").await?;
        // Dirty writeback is allowed until the writer has been frozen.
        let after = self.stamp(true, false).await?;
        ensure!(before == after, "Home changed process during pause");
        Ok(after)
    }

    pub async fn paused(&self) -> Result<PauseStamp> {
        self.stamp(true, true).await
    }

    async fn stamp(&self, paused: bool, require_clean: bool) -> Result<PauseStamp> {
        let state = self.inspect().await?.state;
        ensure!(
            state.running && state.paused == paused && state.pid != 0,
            "Home writer state is unconfirmed"
        );
        self.check_files(&state, true, Instant::now() + COMMAND_TIMEOUT)
            .await?;
        self.check_data(
            &state,
            false,
            require_clean,
            Instant::now() + COMMAND_TIMEOUT,
        )
        .await?;
        Ok(self.pause_stamp(state))
    }

    fn pause_stamp(&self, state: State) -> PauseStamp {
        PauseStamp {
            pid: state.pid,
            started_at: state.started_at,
            files: self.files,
            data: self.data,
        }
    }

    async fn thaw_checked(&self, deadline: Instant) -> Result<()> {
        self.ensure_running(deadline).await?;
        self.verify_state(deadline, false).await?;
        Ok(())
    }

    pub async fn resume_after_expiry(&self, deadline: Instant) -> Result<()> {
        retry_startup(deadline, || self.thaw_checked(deadline)).await
    }

    pub async fn thaw(&self) -> Result<()> {
        if self.managed_restart() {
            return self.thaw_checked(Instant::now() + COMMAND_TIMEOUT).await;
        }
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

async fn retry_startup<T, F: Future<Output = Result<T>>>(
    deadline: Instant,
    mut attempt: impl FnMut() -> F,
) -> Result<T> {
    let mut delay = STARTUP_RETRY;
    loop {
        let error = match attempt().await {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let next = Instant::now() + delay;
        if next >= deadline {
            return Err(error).context("Docker startup budget exhausted");
        }
        if delay == STARTUP_RETRY {
            eprintln!("Home startup pending: {error:#}; retrying");
        }
        sleep_until(next).await;
        delay = (delay * 2).min(COMMAND_TIMEOUT);
    }
}

async fn capture_until(command: &mut Command, deadline: Instant) -> Result<Vec<u8>> {
    ensure!(Instant::now() < deadline, "command deadline elapsed");
    capture(command, sleep_until(deadline)).await
}

async fn find_managed(docker: &Path, config: &Path, deadline: Instant) -> Result<Option<String>> {
    let listing = capture_until(
        docker_command(docker, config).args([
            "container",
            "ls",
            "--all",
            "--no-trunc",
            "--filter",
            "name=^/omb-boat-runtime-home$",
            "--format",
            "{{.ID}}",
        ]),
        deadline.min(Instant::now() + COMMAND_TIMEOUT),
    )
    .await
    .context("could not list the managed Home container on local Docker")?;
    let id = std::str::from_utf8(&listing)?.trim();
    if id.is_empty() {
        return Ok(None);
    }
    ensure!(
        id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()),
        "unexpected managed Home container identifier"
    );
    Ok(Some(id.to_owned()))
}

async fn ensure_image(docker: &Path, config: &Path, image: &str, deadline: Instant) -> Result<()> {
    let inspect = || async {
        capture_until(
            docker_command(docker, config).args(["image", "inspect", "--format", "{{.Id}}", image]),
            deadline.min(Instant::now() + COMMAND_TIMEOUT),
        )
        .await
    };
    if inspect().await.is_ok() {
        return Ok(());
    }

    eprintln!("Home startup: pulling the pinned stock image");
    let pulled = capture_until(
        docker_command(docker, config).args(["image", "pull", "--quiet", image]),
        deadline,
    )
    .await;
    let observed = inspect().await;
    if observed.is_ok() {
        return Ok(());
    }
    pulled.context("could not pull the pinned Home image")?;
    observed.context("could not confirm the pinned Home image is available")?;
    Ok(())
}

async fn create_managed(
    settings: &Settings,
    docker: &Path,
    config: &Path,
    deadline: Instant,
) -> Result<()> {
    let data = settings
        .data_dir
        .to_str()
        .context("data directory must be UTF-8")?;
    ensure!(!data.contains(','), "data path contains comma");
    let mount = format!("type=bind,source={data},target=/data");
    let mut create = docker_command(docker, config);
    create
        .args([
            "container",
            "create",
            "--pull",
            "never",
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
        .arg(&settings.home_env_file);
    if settings.files_mount {
        create.args([
            "--mount",
            &format!("type=bind,source={FILES},target={DESTINATION}"),
        ]);
    }
    if settings.sandbox {
        require_sandbox(docker, config, deadline).await?;
        sandbox::configure(&mut create);
    }
    let restart = if settings.managed_restart() {
        "no"
    } else {
        "unless-stopped"
    };
    create.args(["--restart", restart]);
    capture_until(
        create.arg(settings.image()),
        deadline.min(Instant::now() + COMMAND_TIMEOUT),
    )
    .await
    .context("could not create the pinned Home container")?;
    Ok(())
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
