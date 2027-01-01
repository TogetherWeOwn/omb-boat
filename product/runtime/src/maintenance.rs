use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use hyper::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, watch};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::container::{Container, PauseStamp, capture, command, private_dir};

pub type Refusal = StatusCode;
pub const UNAVAILABLE: Refusal = StatusCode::SERVICE_UNAVAILABLE;
const CONFLICT: Refusal = StatusCode::CONFLICT;
const BAD_REQUEST: Refusal = StatusCode::BAD_REQUEST;
#[cfg(not(test))]
const CONTAINER_POLL: Duration = Duration::from_secs(5);
#[cfg(test)]
const CONTAINER_POLL: Duration = Duration::from_millis(250);
#[cfg(not(test))]
const RECOVERY_RETRY: Duration = Duration::from_secs(2);
#[cfg(test)]
const RECOVERY_RETRY: Duration = Duration::from_millis(200);
#[cfg(not(test))]
const RECOVERY_COOLDOWN: Duration = Duration::from_secs(1);
#[cfg(test)]
const RECOVERY_COOLDOWN: Duration = Duration::from_millis(100);

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |duration| duration.as_millis() as u64)
}

#[derive(Clone, Copy)]
pub struct Deadline {
    wall: u64,
    monotonic: Instant,
}

impl Deadline {
    pub fn after(duration: Duration) -> Self {
        Self {
            wall: unix_millis().saturating_add(duration.as_millis() as u64),
            monotonic: Instant::now() + duration,
        }
    }

    fn from_expiry(wall: u64, limit: Self) -> Option<Self> {
        let millis = wall.checked_sub(unix_millis())?;
        if millis == 0 || millis > 90_000 || wall > limit.wall {
            return None;
        }
        let monotonic = Instant::now() + Duration::from_millis(millis);
        (monotonic <= limit.monotonic).then_some(Self { wall, monotonic })
    }

    fn expired(self) -> bool {
        unix_millis() >= self.wall || Instant::now() >= self.monotonic
    }

    async fn wait(self) {
        while !self.expired() {
            tokio::time::sleep_until(
                self.monotonic
                    .min(Instant::now() + Duration::from_millis(200)),
            )
            .await;
        }
    }
}

struct Consent {
    prepare_by: Deadline,
    finish_by: Deadline,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Prepare {
    lease: String,
    generation: u64,
    parent_sha256: Option<String>,
    expires_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thaw {
    pub lease: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    lease: String,
    generation: u64,
    sha256: String,
    pub bytes: u64,
    expires_at: u64,
}

#[derive(Deserialize, Serialize)]
struct Artifact {
    receipt: Receipt,
    stamp: PauseStamp,
}

pub struct Download {
    pub file: tokio::fs::File,
    pub bytes: u64,
    pub cancel: CancellationToken,
}

#[derive(Deserialize, Serialize)]
pub struct Journal {
    request: Prepare,
    artifact: Option<Box<Artifact>>,
}

impl Journal {
    pub fn load(state: &Path) -> Result<Option<Self>> {
        let bytes = match fs::read(state.join("freeze.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("could not read freeze journal"),
        };
        let journal: Self = serde_json::from_slice(&bytes).context("invalid freeze journal")?;
        ensure!(
            valid_lease(&journal.request.lease),
            "invalid lease in freeze journal"
        );
        Ok((!journal.expired()).then_some(journal))
    }

    pub fn expired(&self) -> bool {
        self.request.expires_at <= unix_millis()
    }

    // Retain the lease gate across a crash, but never resurrect a receipt once
    // we have lost its pause or begun thawing it. Retry a failed journal write.
    pub fn retain_matching_artifact(
        &mut self,
        state: &Path,
        pause: Option<&PauseStamp>,
    ) -> Result<()> {
        if let Some(artifact) = &self.artifact
            && Some(&artifact.stamp) != pause
        {
            let invalidated = Self {
                request: self.request.clone(),
                artifact: None,
            };
            invalidated.save(state)?;
            *self = invalidated;
        }
        Ok(())
    }

    fn save(&self, state: &Path) -> Result<()> {
        let temporary = state.join("freeze.tmp");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        fs::rename(temporary, state.join("freeze.json"))?;
        fs::File::open(state)?.sync_all()?;
        Ok(())
    }

    fn clear(state: &Path) -> Result<()> {
        match fs::remove_file(state.join("freeze.json")) {
            Ok(()) => fs::File::open(state)?.sync_all()?,
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error).context("could not clear freeze journal"),
        }
        Ok(())
    }
}

struct Lease {
    journal: Journal,
    expires: Deadline,
    cancel: CancellationToken,
}

enum Stage {
    Consented(Consent),
    Leased(Lease),
}

struct Held {
    _gate: OwnedRwLockWriteGuard<()>,
    stage: Stage,
}

fn cleanup_snapshots(state: &Path) -> Result<()> {
    let parent = state.join("meta-snapshots");
    match private_dir(&parent) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(&parent)?;
    ensure!(
        metadata.is_dir()
            && metadata.mode() & 0o7777 == 0o700
            && metadata.uid() == rustix::process::geteuid().as_raw(),
        "unsafe metadata snapshot directory"
    );
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(valid_lease) && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

pub struct Maintenance {
    config: Arc<Config>,
    container: Container,
    gate: Arc<RwLock<()>>,
    held: Mutex<Option<Held>>,
    active: watch::Sender<Option<(String, CancellationToken)>>,
    recover: Notify,
    recovery_pending: AtomicBool,
}

impl Maintenance {
    pub fn new(
        config: Arc<Config>,
        container: Container,
        recovery: Option<Journal>,
    ) -> Result<Self> {
        for child in ["chain", "leases", "candidates"] {
            let path = config.paths.state_dir.join(child);
            match private_dir(&path) {
                Ok(()) => (),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    let metadata = fs::symlink_metadata(&path)?;
                    ensure!(
                        metadata.is_dir()
                            && metadata.mode() & 0o077 == 0
                            && metadata.uid() == rustix::process::geteuid().as_raw(),
                        "runtime state subdirectories must be owner-only"
                    );
                }
                Err(error) => return Err(error).context("could not initialize runtime state"),
            }
        }
        if config.paths.data_mount {
            cleanup_snapshots(&config.paths.state_dir)?;
        }
        let gate = Arc::new(RwLock::new(()));
        let held = if let Some(journal) = recovery {
            let time_left = journal
                .request
                .expires_at
                .saturating_sub(unix_millis())
                .min(90_000);
            Some(Held {
                _gate: gate.clone().try_write_owned()?,
                stage: Stage::Leased(Lease {
                    expires: Deadline {
                        wall: journal.request.expires_at,
                        monotonic: Instant::now() + Duration::from_millis(time_left),
                    },
                    journal,
                    cancel: CancellationToken::new(),
                }),
            })
        } else {
            Journal::clear(&config.paths.state_dir)?;
            None
        };
        let active = held.as_ref().and_then(|current| match &current.stage {
            Stage::Leased(lease) => {
                Some((lease.journal.request.lease.clone(), lease.cancel.clone()))
            }
            Stage::Consented(_) => None,
        });
        let (active, _) = watch::channel(active);
        Ok(Self {
            config,
            container,
            gate,
            held: Mutex::new(held),
            active,
            recover: Notify::new(),
            recovery_pending: AtomicBool::new(false),
        })
    }

    pub fn note_upstream_failure(&self) {
        self.recover.notify_one();
    }

    fn check_host_mounts(&self) -> Result<(), Refusal> {
        self.container.check_host_mounts().map_err(|_| {
            if self.config.paths.data_mount {
                self.recovery_pending.store(true, Ordering::Release);
                self.recover.notify_one();
            }
            UNAVAILABLE
        })
    }

    pub fn admit(&self) -> Result<OwnedRwLockReadGuard<()>, Refusal> {
        self.check_host_mounts()?;
        let guard = self
            .gate
            .clone()
            .try_read_owned()
            .map_err(|_| UNAVAILABLE)?;
        if self.recovery_pending.load(Ordering::Acquire) {
            return Err(UNAVAILABLE);
        }
        Ok(guard)
    }

    pub fn negotiate(&self) -> Result<OwnedRwLockWriteGuard<()>, Refusal> {
        self.check_host_mounts()?;
        let guard = self.gate.clone().try_write_owned().map_err(|_| CONFLICT)?;
        if self.recovery_pending.load(Ordering::Acquire) {
            return Err(CONFLICT);
        }
        Ok(guard)
    }

    pub async fn consent(
        &self,
        gate: OwnedRwLockWriteGuard<()>,
        finish_by: Deadline,
    ) -> Result<(), Refusal> {
        self.container
            .sleep_ready()
            .await
            .map_err(|_| UNAVAILABLE)?;
        *self.held.lock().await = Some(Held {
            _gate: gate,
            stage: Stage::Consented(Consent {
                prepare_by: Deadline::after(Duration::from_secs(10)),
                finish_by,
            }),
        });
        Ok(())
    }

    pub async fn prepare(&self, request: Prepare) -> Result<Receipt, Refusal> {
        if !valid_lease(&request.lease)
            || request.generation == 0
            || match &request.parent_sha256 {
                Some(parent) => request.generation < 2 || !valid_hex(parent, 64),
                None => request.generation != 1,
            }
        {
            return Err(BAD_REQUEST);
        }

        let mut held = self.held.lock().await;
        let current = held.as_mut().ok_or(CONFLICT)?;
        let expires = match &current.stage {
            Stage::Consented(consent) if !consent.prepare_by.expired() => {
                Deadline::from_expiry(request.expires_at, consent.finish_by).ok_or(CONFLICT)?
            }
            Stage::Leased(lease)
                if lease.journal.request == request && !lease.expires.expired() =>
            {
                if let Some(artifact) = &lease.journal.artifact
                    && !lease.cancel.is_cancelled()
                    && self.container.paused().await.ok().as_ref() == Some(&artifact.stamp)
                    && !lease.expires.expired()
                    && !lease.cancel.is_cancelled()
                {
                    return Ok(artifact.receipt.clone());
                }
                return Err(UNAVAILABLE);
            }
            _ => return Err(CONFLICT),
        };
        let request_copy = request.clone();
        let journal = Journal {
            request,
            artifact: None,
        };
        journal
            .save(&self.config.paths.state_dir)
            .map_err(|_| UNAVAILABLE)?;
        let cancel = CancellationToken::new();
        self.active
            .send_replace(Some((request_copy.lease.clone(), cancel.clone())));
        current.stage = Stage::Leased(Lease {
            journal,
            expires,
            cancel: cancel.clone(),
        });

        let result = self.capture(&request_copy, expires, &cancel).await;
        if let Ok(artifact) = result
            && !expires.expired()
            && !cancel.is_cancelled()
            && let Stage::Leased(lease) = &mut current.stage
        {
            let receipt = artifact.receipt.clone();
            lease.journal.artifact = Some(Box::new(artifact));
            if lease.journal.save(&self.config.paths.state_dir).is_ok()
                && !expires.expired()
                && !cancel.is_cancelled()
            {
                return Ok(receipt);
            }
        }
        eprintln!("backup prepare failed or expired");
        let _ = self.release(&mut held, true).await;
        Err(UNAVAILABLE)
    }

    async fn snapshot_metadata(
        &self,
        lease: &str,
        deadline: Deadline,
        cancel: &CancellationToken,
    ) -> Result<tempfile::TempDir> {
        let dir = tempfile::Builder::new()
            .prefix(lease)
            .rand_bytes(0)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(self.config.paths.state_dir.join("meta-snapshots"))?;
        #[cfg(not(test))]
        let mut dump = {
            let mut sudo = command("/usr/bin/sudo");
            sudo.args(["-n", "/usr/local/libexec/omb-data-snapshot", lease]);
            sudo
        };
        #[cfg(test)]
        let mut dump = {
            let mut fixture = self.container.snapshot_fixture();
            fixture.arg(lease).arg(dir.path());
            fixture
        };
        capture(&mut dump, async {
            tokio::select! {
                () = deadline.wait() => (),
                () = cancel.cancelled() => (),
            }
        })
        .await
        .context("metadata dump failed")?;
        let uid = rustix::process::geteuid().as_raw();
        let check_dir = |name: &str, file_name: &str, max_len: Option<u64>| -> Result<()> {
            let sub = dir.path().join(name);
            let sub_meta = fs::symlink_metadata(&sub)?;
            ensure!(
                sub_meta.is_dir()
                    && sub_meta.uid() == uid
                    && sub_meta.mode() & 0o7777 == 0o700
                    && fs::read_dir(&sub)?.count() == 1,
                "invalid metadata snapshot directory"
            );
            let file = fs::symlink_metadata(sub.join(file_name))?;
            ensure!(
                file.is_file()
                    && file.len() > 0
                    && max_len.is_none_or(|limit| file.len() <= limit)
                    && file.nlink() == 1
                    && file.uid() == uid
                    && file.mode() & 0o7777 == 0o600,
                "invalid metadata snapshot"
            );
            Ok(())
        };
        ensure!(
            fs::read_dir(dir.path())?.count() == 2,
            "unexpected metadata snapshot entries"
        );
        check_dir("dump", "meta.json.gz", None)?;
        check_dir("marker", ".omb-cloud-home.json", Some(4096))?;
        Ok(dir)
    }

    async fn capture(
        &self,
        request: &Prepare,
        deadline: Deadline,
        cancel: &CancellationToken,
    ) -> Result<Artifact> {
        let state = &self.config.paths.state_dir;
        let vault_dir = state.join("leases").join(&request.lease);
        private_dir(&vault_dir).context("could not create a fresh lease directory")?;
        let chain = state.join("chain");
        if let Some(parent) = &request.parent_sha256 {
            let pinned = chain.join(format!("{}.ombv", request.generation - 1));
            if !pinned.try_exists()? {
                link_once(&state.join("candidates").join(parent), &pinned)
                    .context("could not stage committed parent")?;
            }
        }
        ensure!(
            !deadline.expired() && !cancel.is_cancelled(),
            "lease ended before pause"
        );
        // Only interrupt the read-only preflight. Once Docker receives pause,
        // reconcile its result before attempting to thaw.
        let before = tokio::select! {
            biased;
            () = deadline.wait() => bail!("lease expired before pause"),
            () = cancel.cancelled() => bail!("lease cancelled before pause"),
            stamp = self.container.before_pause() => stamp?,
        };
        let stamp = self.container.pause(before).await?;
        ensure!(
            !deadline.expired() && !cancel.is_cancelled(),
            "lease ended during pause"
        );

        let snapshot = if self.config.paths.data_mount {
            tokio::select! {
                biased;
                () = deadline.wait() => bail!("lease expired during data flush"),
                result = self.container.wait_data_clean(deadline.monotonic, cancel) => result?,
            }
            Some(
                self.snapshot_metadata(&request.lease, deadline, cancel)
                    .await?,
            )
        } else {
            None
        };
        let source = snapshot.as_ref().map_or_else(
            || self.config.paths.data_dir.clone(),
            |dir| dir.path().join("dump"),
        );
        ensure!(
            !deadline.expired() && !cancel.is_cancelled(),
            "lease ended before Vault"
        );
        let mut vault = command(&self.config.paths.vault_bin);
        vault
            .args(["snapshot", "--source"])
            .arg(&source)
            .args(["--quiesced", "--vault"])
            .arg(&vault_dir)
            .arg("--key")
            .arg(&self.config.paths.vault_key_file)
            .arg("--generation")
            .arg(request.generation.to_string());
        if let Some(dir) = &snapshot {
            vault.arg("--juicefs-data").arg(dir.path().join("marker"));
        }
        if let Some(parent) = &request.parent_sha256 {
            vault
                .arg("--parent-sha256")
                .arg(parent)
                .arg("--parent-vault")
                .arg(&chain);
        }
        let until = async {
            tokio::select! {
                () = deadline.wait() => (),
                () = cancel.cancelled() => (),
            }
        };
        let output = capture(&mut vault, until)
            .await
            .context("Vault snapshot failed")?;
        if let Some(dir) = snapshot {
            dir.close()?;
        }
        let stamp_after = self.container.paused().await?;
        ensure!(
            stamp == stamp_after && !deadline.expired(),
            "freeze expired or changed"
        );
        #[derive(Deserialize)]
        struct VaultReceipt {
            generation: u64,
            sha256: String,
            artifact: String,
        }
        let result: VaultReceipt =
            serde_json::from_slice(&output).context("invalid Vault receipt")?;
        ensure!(
            result.generation == request.generation
                && valid_hex(&result.sha256, 64)
                && result.artifact == format!("{}.ombv", request.generation),
            "Vault receipt does not match the requested generation"
        );
        let path = vault_dir.join(result.artifact);
        let file = fs::symlink_metadata(&path)?;
        ensure!(file.is_file() && file.len() > 0, "missing Vault artifact");
        link_once(&path, &state.join("candidates").join(&result.sha256))?;
        Ok(Artifact {
            receipt: Receipt {
                lease: request.lease.clone(),
                generation: request.generation,
                sha256: result.sha256,
                bytes: file.len(),
                expires_at: request.expires_at,
            },
            stamp,
        })
    }

    pub async fn archive(&self, token: &str) -> Result<Download, Refusal> {
        if !valid_lease(token) {
            return Err(BAD_REQUEST);
        }
        let held = self.held.lock().await;
        let Some(Held {
            stage: Stage::Leased(lease),
            ..
        }) = &*held
        else {
            return Err(CONFLICT);
        };
        let artifact = lease.journal.artifact.as_ref().ok_or(CONFLICT)?;
        if lease.journal.request.lease != token
            || lease.expires.expired()
            || lease.cancel.is_cancelled()
        {
            return Err(CONFLICT);
        }
        if self.container.paused().await.ok().as_ref() != Some(&artifact.stamp)
            || lease.expires.expired()
        {
            return Err(UNAVAILABLE);
        }
        let path = self
            .config
            .paths
            .state_dir
            .join("leases")
            .join(&lease.journal.request.lease)
            .join(format!("{}.ombv", lease.journal.request.generation));
        let file = tokio::fs::File::open(path).await.map_err(|_| UNAVAILABLE)?;
        if lease.expires.expired() || lease.cancel.is_cancelled() {
            return Err(CONFLICT);
        }
        Ok(Download {
            file,
            bytes: artifact.receipt.bytes,
            cancel: lease.cancel.clone(),
        })
    }

    pub async fn thaw(&self, token: &str) -> Result<(), Refusal> {
        if !valid_lease(token) {
            return Err(BAD_REQUEST);
        }
        let mut active = self.active.subscribe();
        let mut lock = std::pin::pin!(self.held.lock());
        let mut held = loop {
            let matching = active
                .borrow_and_update()
                .as_ref()
                .filter(|(lease, _)| lease == token)
                .map(|(_, cancel)| cancel.clone());
            if let Some(cancel) = matching {
                cancel.cancel();
                break lock.await;
            }
            tokio::select! {
                held = &mut lock => break held,
                _ = active.changed() => (),
            }
        };
        if let Some(Held {
            stage: Stage::Leased(lease),
            ..
        }) = &*held
            && lease.journal.request.lease != token
        {
            return Err(CONFLICT);
        }
        self.release(&mut held, true).await
    }

    pub async fn watch(&self) {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut next_check = Instant::now() + CONTAINER_POLL;
        let mut min_next_check = Instant::now();
        let mut next_release_retry = Instant::now();
        let mut release_failed = false;
        let mut recovery_failed = false;
        loop {
            let notified = tokio::select! {
                _ = tick.tick() => false,
                () = self.recover.notified() => true,
            };
            let Ok(mut held) = self.held.try_lock() else {
                continue;
            };
            let expired = match held.as_ref().map(|current| &current.stage) {
                Some(Stage::Consented(consent)) => consent.prepare_by.expired(),
                Some(Stage::Leased(lease)) => {
                    lease.expires.expired() || lease.cancel.is_cancelled()
                }
                None => false,
            };
            if expired {
                let now = Instant::now();
                if now >= next_release_retry {
                    if self.release(&mut held, !release_failed).await.is_ok() {
                        release_failed = false;
                        next_release_retry = Instant::now();
                    } else {
                        release_failed = true;
                        next_release_retry = Instant::now() + RECOVERY_RETRY;
                    }
                }
                continue;
            }
            if held.is_some() {
                release_failed = false;
                continue;
            }
            if !self.container.managed_restart() {
                continue;
            }
            let now = Instant::now();
            if now < min_next_check || (!notified && now < next_check) {
                continue;
            }
            let mut recovering = self.recovery_pending.load(Ordering::Acquire);
            if !recovering {
                let Ok(_admit) = self.gate.clone().try_read_owned() else {
                    continue;
                };
                match self.container.needs_recovery().await {
                    Ok(true) => {
                        self.recovery_pending.store(true, Ordering::Release);
                        recovering = true;
                    }
                    Ok(false) => {
                        recovery_failed = false;
                        let finished = Instant::now();
                        min_next_check = finished + RECOVERY_COOLDOWN;
                        next_check = finished + CONTAINER_POLL;
                        continue;
                    }
                    Err(error) => {
                        if self.config.paths.data_mount {
                            self.recovery_pending.store(true, Ordering::Release);
                        }
                        if !recovery_failed {
                            eprintln!("Home container check pending: {error:#}; retrying");
                            recovery_failed = true;
                        }
                        let finished = Instant::now();
                        min_next_check = finished + RECOVERY_COOLDOWN;
                        next_check = finished + RECOVERY_RETRY;
                        continue;
                    }
                }
            }
            if recovering {
                // Keep admission closed exclusively until restart and post-start
                // verification both complete. Retry quickly if an old request is
                // still draining its gate guard.
                let Ok(_exclusive) = self.gate.clone().try_write_owned() else {
                    let finished = Instant::now();
                    min_next_check = finished + RECOVERY_COOLDOWN;
                    next_check = finished + RECOVERY_COOLDOWN;
                    continue;
                };
                let ok = match self.container.recover_stopped().await {
                    Ok(()) => {
                        self.recovery_pending.store(false, Ordering::Release);
                        recovery_failed = false;
                        eprintln!("managed Home recovery verified");
                        true
                    }
                    Err(error) => {
                        if !recovery_failed {
                            eprintln!("Home container recovery pending: {error:#}; retrying");
                            recovery_failed = true;
                        }
                        false
                    }
                };
                let finished = Instant::now();
                min_next_check = finished + RECOVERY_COOLDOWN;
                next_check = finished + if ok { CONTAINER_POLL } else { RECOVERY_RETRY };
            }
        }
    }

    async fn release(&self, held: &mut Option<Held>, log_failure: bool) -> Result<(), Refusal> {
        if let Some(Held {
            stage: Stage::Leased(lease),
            ..
        }) = held
        {
            lease.cancel.cancel();
            if self.config.paths.managed_restart() {
                lease
                    .journal
                    .retain_matching_artifact(&self.config.paths.state_dir, None)
                    .map_err(|_| UNAVAILABLE)?;
            } else {
                lease.journal.artifact = None;
            }
            if self.container.thaw().await.is_err()
                || Journal::clear(&self.config.paths.state_dir).is_err()
            {
                if log_failure {
                    eprintln!("Home thaw is unconfirmed; retrying");
                }
                return Err(UNAVAILABLE);
            }
        }
        if self.config.paths.data_mount {
            cleanup_snapshots(&self.config.paths.state_dir).map_err(|_| UNAVAILABLE)?;
        }
        *held = None;
        self.active.send_replace(None);
        Ok(())
    }
}

pub fn valid_lease(token: &str) -> bool {
    valid_hex(token, 32)
}

fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn link_once(source: &Path, target: &Path) -> std::io::Result<()> {
    match fs::hard_link(source, target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}
