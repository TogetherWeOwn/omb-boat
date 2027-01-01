mod backup;
mod boat;
mod check;
mod health_check;
mod http;
mod private;
mod renewal;
mod runtime_switch;
mod sandbox;
mod upgrade;

use std::fs::{self, File};
use std::io::Write;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use backup::{ActivationRequest, ActivationStatus, Edge, PauseId, PauseReply, Pin, Vault, binary};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use boat::{ACTIONS, Boat, Hosting, Key, Sandbox, StartReply};
use clap::{Parser, Subcommand};
use renewal::{Renewal, RenewalAction, RenewalId, RenewalPhase};
use runtime_switch::RuntimeSwitch;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

const TASK_LABEL: &str = "personal-home";
const RESTORE_ROOT: &str = "/home/user/omb/restore-stage";
const RESTORE_CHAIN: &str = "/home/user/omb/restore-stage/chain";
const RESTORE_DATA: &str = "/home/user/omb/restore-stage/data";
const RESTORE_KEY: &str = "/home/user/omb/restore-stage/vault.key";
const RESTORE_VAULT: &str = "/home/user/omb/restore-stage/omb-vault";
const ROOT: &str = "/home/user/omb";
const DATA: &str = "/home/user/omb/data";
const STATE: &str = "/home/user/omb/runtime-state";
const CHAIN: &str = "/home/user/omb/runtime-state/chain";
const VAULT: &str = "/home/user/omb/bin/omb-vault";
const VAULT_KEY: &str = "/home/user/omb/vault.key";
const RUNTIME: &str = "/home/user/omb/bin/omb-runtime";
const BINARIES_MANIFEST: &str = "/home/user/omb/binaries.sha256";
const RUNTIME_TOKEN: &str = "/home/user/omb/runtime.token";
const HOME_ENV: &str = "/home/user/omb/home.env";

#[derive(Parser)]
#[command(
    version,
    about = "Provision and recover one independent personal Home on Boat"
)]
struct Cli {
    #[arg(long)]
    state_dir: PathBuf,
    #[arg(long, global = true)]
    boat: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Initialize private operator state and generate a new Home identity and Vault key.
    Init {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        vault: PathBuf,
    },
    /// Provision a dedicated machine, install the runtime and leave Home cold.
    Install {
        #[arg(long)]
        runtime: PathBuf,
        #[arg(long)]
        vault: PathBuf,
        /// Permit SCP from one explicit control-host IPv4 during installation.
        #[arg(long)]
        transfer_source_ipv4: Option<Ipv4Addr>,
    },
    /// Record a manually switched runtime after verifying the current Home pause.
    ConfirmRuntime {
        /// Trusted copy of the previously recorded runtime executable.
        #[arg(long)]
        previous: PathBuf,
        /// Trusted copy of the replacement runtime executable.
        #[arg(long)]
        runtime: PathBuf,
        /// Trusted copy of the previously recorded Vault executable when also upgrading Vault.
        #[arg(long)]
        previous_vault: Option<PathBuf>,
        /// Trusted copy of the active or replacement Vault executable.
        #[arg(long)]
        vault: PathBuf,
        /// Confirm the separately approved manual switch.
        #[arg(long, required = true)]
        confirm_switch: bool,
    },
    /// Cold start the installed Home and verify app health through the private origin.
    Start,
    /// Read signed health and isolation reports from the active Home.
    Health {
        /// Include stock Home's bounded diagnostic scan.
        #[arg(long)]
        diagnose: bool,
    },
    /// Monitor the Worker, Boat and awake Home without waking or changing anything.
    Check {
        #[arg(long, requires = "vault")]
        verify_backup: bool,
        #[arg(long, requires = "verify_backup")]
        vault: Option<PathBuf>,
        #[arg(long, default_value_t = 7)]
        warn_key_days: u64,
    },
    /// Plan or perform a backed-up stock Home image change on the active Boat.
    UpgradeImage {
        #[arg(long, allow_hyphen_values = true)]
        image: String,
        #[arg(long)]
        vault: PathBuf,
        #[arg(long)]
        confirm_upgrade: bool,
    },
    /// Save a scoped Boat key and the Worker bindings to a private file.
    Bindings {
        #[arg(long)]
        approved_private_deployment: bool,
        /// Import the owner-only JSON response from Boat API key creation.
        #[arg(long, conflicts_with = "issue_key")]
        key_file: Option<PathBuf>,
        /// Ask the installed Boat CLI to issue the scoped key with the owner's sign-in.
        #[arg(long)]
        issue_key: bool,
    },
    /// Renew the Worker credential in place on the current Home.
    RenewKey {
        #[command(subcommand)]
        action: RenewalAction,
    },
    /// Pause Worker lifecycle operations or reconcile a same-machine rollback.
    Pause {
        /// Deliberately begin a new pause instead of resuming the recorded request.
        #[arg(long)]
        refresh: bool,
        /// Read back a rollback of the recorded pause to the same sandbox.
        #[arg(long, conflicts_with = "refresh")]
        reconcile: bool,
    },
    /// Download and independently verify the Worker backup chain and advance the local pin.
    Export {
        #[arg(long)]
        vault: PathBuf,
    },
    /// Verify the final pin, retire the old key and confirm the old writer is offline.
    Fence {
        #[arg(long)]
        loss_proof: Option<PathBuf>,
        #[arg(long)]
        vault: PathBuf,
    },
    /// Verify the local pin, provision a clean replacement and restore before startup.
    Recover {
        #[arg(long)]
        runtime: PathBuf,
        #[arg(long)]
        vault: PathBuf,
        /// Adopt one exact HTTPS bookmark origin when planning a fenced replacement.
        #[arg(long)]
        app_origin: Option<String>,
        /// Permit SCP from one explicit control-host IPv4 during installation.
        #[arg(long)]
        transfer_source_ipv4: Option<Ipv4Addr>,
    },
    /// Activate the restored Home after approved private deployment of its bindings.
    Activate {
        #[arg(long)]
        vault: PathBuf,
    },
    /// Report the local phase without disclosing credentials or endpoints.
    Status,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    public_origin: String,
    #[serde(
        default,
        deserialize_with = "deserialize_app_origin",
        skip_serializing_if = "Option::is_none"
    )]
    app_origin: Option<String>,
    cloud_admin_url: String,
    owner_email: String,
}

fn deserialize_app_origin<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

impl Settings {
    fn validate(&self) -> Result<()> {
        http::https_origin(&self.public_origin)?;
        http::https_origin(&self.cloud_admin_url)?;
        if let Some(app_origin) = &self.app_origin {
            self.validate_app_origin(app_origin)?;
        }
        let (user, host) = self
            .owner_email
            .split_once('@')
            .context("invalid owner email")?;
        ensure!(
            !user.is_empty()
                && host.contains('.')
                && !host.contains('@')
                && self.owner_email.len() <= 254
                && self.owner_email.bytes().all(|b| b.is_ascii_graphic()),
            "invalid owner email"
        );
        Ok(())
    }

    fn validate_app_origin(&self, origin: &str) -> Result<()> {
        ensure!(
            http::bookmark_origin(origin) && origin != self.public_origin,
            "invalid appOrigin: expected a distinct exact HTTPS bookmark origin"
        );
        http::https_origin(origin).context("invalid appOrigin")?;
        Ok(())
    }

    fn effective_app_origin(&self) -> &str {
        self.app_origin.as_deref().unwrap_or(&self.public_origin)
    }
}

#[derive(Deserialize, Serialize)]
struct Home {
    id: String,
    bootstrap: String,
    owner_key: String,
    export_key: String,
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| anyhow!("secure random generation failed"))?;
    Ok(bytes)
}

fn token() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes::<32>()?))
}

fn uuid() -> Result<String> {
    let mut bytes = random_bytes::<16>()?;
    bytes[6] = (bytes[6] & 15) | 0x40;
    bytes[8] = (bytes[8] & 63) | 0x80;
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = bytes;
    Ok(format!(
        "{a:02x}{b:02x}{c:02x}{d:02x}-{e:02x}{f:02x}-{g:02x}{h:02x}-{i:02x}{j:02x}-{k:02x}{l:02x}{m:02x}{n:02x}{o:02x}{p:02x}"
    ))
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    Planned,
    Creating,
    Created,
    Installed,
    Ready,
    Fencing,
    Fenced,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum WorkerKey {
    Unissued,
    Issuing,
    Issued {
        key: Key,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        renewal_id: Option<RenewalId>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LossProof {
    machine_id: String,
    provider_reference: String,
    writer_permanently_unavailable: bool,
}

#[derive(Clone, Deserialize, Serialize)]
struct Fence {
    id: String,
    incarnation: String,
    key_id: String,
    pin: Pin,
    loss_reference: Option<String>,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
struct Binaries {
    runtime_sha256: String,
    vault_sha256: String,
}

impl Binaries {
    fn manifest(&self) -> String {
        format!(
            "{}  {RUNTIME}\n{}  {VAULT}\n",
            self.runtime_sha256, self.vault_sha256
        )
    }
}

#[derive(Copy, Clone, Deserialize, Eq, PartialEq, Serialize)]
struct TreeIdentity {
    device: u64,
    inode: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Activation {
    #[default]
    Unrequested,
    Pending,
    Confirmed,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum FenceKeys {
    InventoryConfirmed,
    Retired,
}

#[derive(Deserialize, Serialize)]
struct Machine {
    incarnation: String,
    runtime_token: String,
    phase: Phase,
    id: Option<String>,
    host: Option<Hosting>,
    binaries: Option<Binaries>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_switch: Option<RuntimeSwitch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image: Option<String>,
    restore: Option<Pin>,
    restore_parent: Option<TreeIdentity>,
    restored_tree: Option<TreeIdentity>,
    #[serde(default)]
    activation: Activation,
    activation_request: Option<ActivationRequest>,
    resume_pending: bool,
    transfer: Option<Ipv4Addr>,
    worker_key: WorkerKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    renewal: Option<Renewal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fence_keys: Option<FenceKeys>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fence_stop: Option<boat::FenceStop>,
}

impl Machine {
    fn new(restore: Option<Pin>) -> Result<Self> {
        Ok(Self {
            incarnation: uuid()?,
            runtime_token: token()?,
            phase: Phase::Planned,
            id: None,
            host: None,
            binaries: None,
            runtime_switch: None,
            image: None,
            restore,
            restore_parent: None,
            restored_tree: None,
            activation: Activation::Unrequested,
            activation_request: None,
            resume_pending: false,
            transfer: None,
            worker_key: WorkerKey::Unissued,
            renewal: None,
            fence_keys: None,
            fence_stop: None,
        })
    }

    fn id(&self) -> Result<&str> {
        self.id
            .as_deref()
            .context("machine has no reconciled Boat ID")
    }

    fn key_name(&self) -> String {
        if let WorkerKey::Issued {
            renewal_id: Some(id),
            ..
        } = &self.worker_key
        {
            return id.key_name(&self.incarnation);
        }
        key_name(&self.incarnation)
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(tag = "state", content = "pauseId", rename_all = "kebab-case")]
enum Maintenance {
    #[default]
    Unrequested,
    Requesting,
    Paused(PauseId),
    Resumed(PauseId),
}

impl Maintenance {
    fn pause_id(&self) -> Result<&PauseId> {
        match self {
            Self::Paused(id) => Ok(id),
            _ => Err(anyhow!(
                "record a Worker pause with its acknowledged pause ID first"
            )),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct State {
    version: u8,
    settings: Settings,
    home: Home,
    machine: Machine,
    #[serde(default)]
    maintenance: Maintenance,
    fenced: Vec<Fence>,
}

struct Operator {
    dir: PathBuf,
    boat: Boat,
    state: State,
}

impl Operator {
    fn save(&self) -> Result<()> {
        private::write(&self.dir.join("state.json"), &self.state)
    }

    fn machine(&self) -> &Machine {
        &self.state.machine
    }

    fn edge(&self) -> Edge<'_> {
        Edge {
            origin: &self.state.settings.public_origin,
            export_key: &self.state.home.export_key,
        }
    }

    fn vault<'a>(&'a self, path: &'a Path) -> Vault<'a> {
        Vault {
            program: path,
            root: &self.dir,
        }
    }

    fn lookup(&self, incarnation: &str, id: Option<&str>) -> Result<Option<Sandbox>> {
        let sandbox = self.boat.lookup(TASK_LABEL, incarnation)?;
        if let Some(sandbox) = &sandbox {
            ensure!(
                id.is_none_or(|id| id == sandbox.id),
                "Boat changed the bound sandbox ID"
            );
        }
        Ok(sandbox)
    }

    fn observed(&self) -> Result<Sandbox> {
        self.lookup(&self.machine().incarnation, Some(self.machine().id()?))?
            .context("bound Boat sandbox is absent; reconcile its status")
    }

    fn retired_is_fenced(&self, retired: &Fence) -> Result<()> {
        // The committed fence carries the retirement proof. A later inventory
        // can expose a reappearing key even when no known live witness remains.
        ensure!(
            !self.boat.key_inventory(&retired.id)?.has_worker_key(
                &key_name(&retired.incarnation),
                Some(&retired.key_id),
                &[],
            ),
            "old Worker key reappeared"
        );
        if self.machine().phase == Phase::Fenced
            && self.machine().id()? == retired.id
            && let WorkerKey::Issued { key, .. } = &self.machine().worker_key
        {
            self.boat.verify_key_retired(&retired.id, key, true)?;
        }
        let sandbox = self.lookup(&retired.incarnation, Some(&retired.id))?;
        let offline = match sandbox {
            Some(sandbox) => {
                sandbox.stopped()
                    || (retired.loss_reference.is_some() && sandbox.permits_loss_attestation())
            }
            None => retired.loss_reference.is_some(),
        };
        ensure!(
            offline,
            "old writer fence is unconfirmed or no longer holds"
        );
        Ok(())
    }

    fn check_fences(&self) -> Result<()> {
        for fence in &self.state.fenced {
            self.retired_is_fenced(fence)?;
        }
        Ok(())
    }

    fn provision(&mut self) -> Result<()> {
        if self.machine().phase == Phase::Planned {
            let incarnation = self.machine().incarnation.clone();
            ensure!(
                self.lookup(&incarnation, None)?.is_none(),
                "preflight labels already match a Boat sandbox"
            );
            self.boat.require_retention()?;
            self.state.machine.phase = Phase::Creating;
            self.save()?;
            let quote = match self.boat.require_included_start() {
                Ok(quote) => quote,
                Err(error) => {
                    self.state.machine.phase = Phase::Planned;
                    self.save()?;
                    return Err(error);
                }
            };
            let reply = self.boat.create(TASK_LABEL, &incarnation, quote);
            if matches!(reply, Ok(StartReply::NoReadyMachine)) {
                ensure!(
                    self.lookup(&incarnation, None)?.is_none(),
                    "Boat's fail-fast refusal contradicts the labeled sandbox; reconcile before retrying"
                );
                self.state.machine.phase = Phase::Planned;
                self.save()?;
                return Err(anyhow!(
                    "Boat refused this start because no machine was ready; retry explicitly"
                ));
            }
        }

        if self.machine().phase == Phase::Creating {
            let sandbox = self
                .lookup(&self.machine().incarnation, None)?
                .context("Boat create outcome is unresolved; no second create was issued")?;
            ensure!(
                self.state.fenced.iter().all(|old| old.id != sandbox.id),
                "Boat returned a retired writer for a new incarnation"
            );
            self.state.machine.id = Some(sandbox.id);
            self.state.machine.phase = Phase::Created;
            self.save()?;
        }
        Ok(())
    }

    fn running(&mut self) -> Result<Sandbox> {
        let mut sandbox = self.observed()?;
        if sandbox.stopped() {
            ensure!(
                !self.machine().resume_pending,
                "Boat resume outcome is unresolved; no second resume was issued"
            );
            ensure!(
                matches!(self.machine().worker_key, WorkerKey::Unissued),
                "Worker owns resume after key issuance"
            );
            self.state.machine.resume_pending = true;
            self.save()?;
            let quote = match self.boat.require_included_start() {
                Ok(quote) => quote,
                Err(error) => {
                    self.state.machine.resume_pending = false;
                    self.save()?;
                    return Err(error);
                }
            };
            let reply = self.boat.resume(&sandbox.id, quote);
            sandbox = self.observed()?;
            if matches!(reply, Ok(StartReply::NoReadyMachine)) && sandbox.stopped() {
                self.state.machine.resume_pending = false;
                self.save()?;
                return Err(anyhow!(
                    "Boat refused this resume because no machine was ready; retry explicitly"
                ));
            }
        }
        ensure!(
            sandbox.running(),
            "Boat sandbox is not ready; reconcile before running commands"
        );
        if self.machine().resume_pending {
            self.state.machine.resume_pending = false;
            self.save()?;
        }
        Ok(sandbox)
    }

    fn upload_text(&self, id: &str, remote: &str, bytes: &[u8]) -> Result<()> {
        let mut local = NamedTempFile::new_in(&self.dir)?;
        local.write_all(bytes)?;
        self.upload_private(id, local.path(), remote)
    }

    fn upload_private(&self, id: &str, local: &Path, remote: &str) -> Result<()> {
        if self.machine().transfer.is_some() {
            self.boat.scp(id, local, remote)?;
        } else {
            self.boat.put(id, local, remote).context(
                "if file upload is blocked, use the approved single-host transfer option",
            )?;
        }
        self.boat.exec(id, &["chmod", "600", remote])
    }

    fn install(&mut self, runtime: &Path, vault: &Path, source: Option<Ipv4Addr>) -> Result<()> {
        if let Some(ip) = source {
            ensure!(
                !(ip.is_unspecified()
                    || ip.is_loopback()
                    || ip.is_multicast()
                    || ip.is_broadcast()
                    || ip.is_link_local()),
                "transfer requires a single routable control-host IPv4"
            );
        }
        ensure!(
            !matches!(self.machine().phase, Phase::Fencing | Phase::Fenced),
            "old machine is retired or fencing; use recovery"
        );
        self.check_fences()?;
        let vault_key = self.vault(vault).key();
        private::file(&vault_key)?;
        let binaries = Binaries {
            runtime_sha256: private::digest(File::open(runtime)?)?.1,
            vault_sha256: private::digest(File::open(vault)?)?.1,
        };
        if let Some(recorded) = &self.machine().binaries {
            ensure!(
                recorded == &binaries,
                "trusted binaries changed within an installation"
            );
        } else {
            self.state.machine.binaries = Some(binaries);
            self.save()?;
        }
        if matches!(self.machine().phase, Phase::Installed | Phase::Ready) {
            return Ok(());
        }
        if let Some(pin) = &self.machine().restore {
            let local = self.vault(vault);
            ensure!(
                local.pin()?.as_ref() == Some(pin),
                "recovery pin changed during installation"
            );
            local.verify(pin)?;
        }
        self.provision()?;
        if let Some(pending) = self.machine().transfer {
            let sandbox = self.observed()?;
            ensure!(
                sandbox.running() || sandbox.stopped(),
                "reconcile the sandbox before clearing its transfer exception"
            );
            self.boat
                .close_transfer(&sandbox.id, pending, sandbox.running())?;
            self.state.machine.transfer = None;
            self.save()?;
        }
        let sandbox = self.running()?;
        let id = &sandbox.id;
        self.boat.require_network(id)?;

        self.boat.exec(id, &["mkdir", "-p", "-m", "700", ROOT])?;
        self.boat.exec(id, &["chmod", "700", ROOT])?;
        self.boat.exec(
            id,
            &[
                "mkdir",
                "-p",
                "-m",
                "700",
                "/home/user/omb/bin",
                STATE,
                CHAIN,
            ],
        )?;
        self.boat
            .exec(id, &["chmod", "700", "/home/user/omb/bin", STATE, CHAIN])?;
        let hosting = self.boat.host(&sandbox, &self.dir)?;
        if let Some(source) = source {
            self.state.machine.transfer = Some(source);
            self.save()?;
            let transfer = self
                .boat
                .open_transfer(id, source)
                .and_then(|()| self.stage_files(id, runtime, vault, &hosting));
            self.boat.close_transfer(id, source, true)?;
            self.state.machine.transfer = None;
            self.save()?;
            transfer?;
        } else {
            self.stage_files(id, runtime, vault, &hosting)?;
        }
        self.boat.require_network(id)?;
        self.boat
            .exec(id, &["sha256sum", "--check", "--strict", BINARIES_MANIFEST])?;
        self.install_sandbox(id)?;
        self.boat.exec(id, &["chmod", "700", RUNTIME, VAULT])?;
        self.boat.exec(
            id,
            &["sudo", "-n", "setcap", "cap_dac_read_search=ep", VAULT],
        )?;
        if let Some(pin) = self.machine().restore.clone() {
            self.restore(id, &pin)?;
        } else {
            self.boat.exec(id, &["mkdir", "-p", "-m", "700", DATA])?;
            self.boat.exec(id, &["chmod", "700", DATA])?;
        }
        self.state.machine.host = Some(hosting);
        self.state.machine.phase = Phase::Installed;
        self.save()
    }

    fn stage_files(&self, id: &str, runtime: &Path, vault: &Path, hosting: &Hosting) -> Result<()> {
        self.upload_private(id, runtime, RUNTIME)?;
        self.upload_private(id, vault, VAULT)?;
        let binaries = self
            .machine()
            .binaries
            .as_ref()
            .context("missing binary receipt")?;
        self.upload_text(id, BINARIES_MANIFEST, binaries.manifest().as_bytes())?;
        self.stage_sandbox(id)?;
        let local = self.vault(vault);
        self.upload_private(id, &local.key(), VAULT_KEY)?;
        let home = &self.state.home;
        let settings = &self.state.settings;
        let app_origin = settings.effective_app_origin();
        let config = json!({
            "publicOrigin": app_origin,
            "boatOrigin": hosting.origin,
            "dataDir": DATA,
            "sandbox": true,
            "stateDir": STATE,
            "runtimeTokenFile": RUNTIME_TOKEN,
            "homeEnvFile": HOME_ENV,
            "vaultKeyFile": VAULT_KEY,
            "vaultBin": VAULT,
        });
        self.upload_text(
            id,
            "/home/user/omb/runtime.json",
            &serde_json::to_vec(&config)?,
        )?;
        self.upload_text(id, RUNTIME_TOKEN, self.machine().runtime_token.as_bytes())?;
        let env = format!(
            "OMB_CLOUD_ROLE=home\nOMB_CLOUD_MACHINE_ID={}\nOMB_CLOUD_ADMIN_URL={}\nOMB_CLOUD_BOOTSTRAP_SECRET={}\nOMB_PUBLIC_URL={app_origin}\n",
            home.id, settings.cloud_admin_url, home.bootstrap,
        );
        self.upload_text(id, HOME_ENV, env.as_bytes())?;
        if let Some(pin) = &self.machine().restore {
            for generation in 1..=pin.generation {
                let remote = format!("{CHAIN}/{generation}.ombv");
                self.upload_private(id, &local.archive(generation), &remote)?;
            }
        }
        Ok(())
    }

    fn tree_identity(&self, id: &str, path: &str) -> Result<TreeIdentity> {
        let metadata = self
            .boat
            .exec_text(id, &["sudo", "-n", "stat", "--format=%d:%i", "--", path])?;
        let (device, inode) = metadata
            .trim()
            .split_once(':')
            .context("Boat did not return the restored tree identity")?;
        Ok(TreeIdentity {
            device: device.parse()?,
            inode: inode.parse()?,
        })
    }

    fn require_absent(&self, id: &str, path: &str) -> Result<()> {
        self.boat
            .exec(id, &["sudo", "-n", "test", "!", "-e", path])?;
        self.boat.exec(id, &["sudo", "-n", "test", "!", "-L", path])
    }

    fn staged_tree(&self, id: &str) -> Result<Option<TreeIdentity>> {
        match self.tree_identity(id, RESTORE_DATA) {
            Ok(tree) => {
                self.boat
                    .exec(id, &["sudo", "-n", "test", "-d", RESTORE_DATA])?;
                self.boat
                    .exec(id, &["sudo", "-n", "test", "!", "-L", RESTORE_DATA])?;
                Ok(Some(tree))
            }
            Err(_) => {
                self.require_absent(id, RESTORE_DATA)
                    .context("could not reconcile the root-owned restore staging path")?;
                Ok(None)
            }
        }
    }

    fn restore(&mut self, id: &str, pin: &Pin) -> Result<()> {
        if self.machine().restored_tree.is_none() {
            if self.machine().restore_parent.is_none() {
                self.boat.exec(
                    id,
                    &[
                        "sudo",
                        "-n",
                        "install",
                        "-d",
                        "-m",
                        "700",
                        "-o",
                        "0",
                        "-g",
                        "0",
                        RESTORE_ROOT,
                        RESTORE_CHAIN,
                    ],
                )?;
                self.require_absent(id, DATA)?;
                self.require_absent(id, RESTORE_DATA).context(
                    "restore staging was populated before this operator recorded its intent",
                )?;
                self.copy_root_file(id, VAULT, RESTORE_VAULT, "700")?;
                let observed = self
                    .boat
                    .exec_text(id, &["sudo", "-n", "sha256sum", "--", RESTORE_VAULT])?;
                let binaries = self
                    .machine()
                    .binaries
                    .as_ref()
                    .context("missing Vault binary receipt")?;
                ensure!(
                    observed.trim() == format!("{}  {RESTORE_VAULT}", binaries.vault_sha256),
                    "root-owned Vault executable does not match the trusted build"
                );
                self.copy_root_file(id, VAULT_KEY, RESTORE_KEY, "600")?;
                for generation in 1..=pin.generation {
                    self.copy_root_file(
                        id,
                        &format!("{CHAIN}/{generation}.ombv"),
                        &format!("{RESTORE_CHAIN}/{generation}.ombv"),
                        "600",
                    )?;
                }
                self.state.machine.restore_parent = Some(self.tree_identity(id, RESTORE_ROOT)?);
                self.save()?;
            }
            self.require_absent(id, DATA)?;
            self.boat
                .exec(id, &["sudo", "-n", "test", "!", "-L", RESTORE_ROOT])?;
            ensure!(
                Some(self.tree_identity(id, RESTORE_ROOT)?) == self.machine().restore_parent,
                "root-owned restore staging directory changed since the pinned restore intent"
            );

            let tree = match self.staged_tree(id)? {
                Some(tree) => tree,
                None => {
                    let result = self.boat.exec(
                        id,
                        &[
                            "sudo",
                            "-n",
                            RESTORE_VAULT,
                            "restore",
                            "--vault",
                            RESTORE_CHAIN,
                            "--key",
                            RESTORE_KEY,
                            "--generation",
                            &pin.generation.to_string(),
                            "--sha256",
                            &pin.sha256,
                            "--destination",
                            RESTORE_DATA,
                        ],
                    );
                    match self.staged_tree(id)? {
                        Some(tree) => tree,
                        None => {
                            result.context("restore did not publish its verified staging tree")?;
                            return Err(anyhow!(
                                "restore returned without its verified staging tree"
                            ));
                        }
                    }
                }
            };
            self.boat
                .exec(id, &["sudo", "-n", "sync", "-f", "--", RESTORE_ROOT])?;
            self.state.machine.restored_tree = Some(tree);
            self.save()?;
        }

        let restored = self
            .machine()
            .restored_tree
            .context("missing verified restore receipt")?;
        if self.tree_identity(id, DATA).ok() != Some(restored) {
            ensure!(
                self.tree_identity(id, RESTORE_DATA)? == restored,
                "staged data identity differs from the verified restore"
            );
            let _ = self.boat.exec(
                id,
                &[
                    "sudo",
                    "-n",
                    "mv",
                    "--no-copy",
                    "--no-clobber",
                    "-T",
                    "--",
                    RESTORE_DATA,
                    DATA,
                ],
            );
            ensure!(
                self.tree_identity(id, DATA).ok() == Some(restored),
                "restore publication is unresolved; expected the verified tree at the absent data path"
            );
        }
        self.boat
            .exec(id, &["sudo", "-n", "sync", "-f", "--", ROOT])
    }

    fn copy_root_file(&self, id: &str, source: &str, target: &str, mode: &str) -> Result<()> {
        self.boat.exec(
            id,
            &[
                "sudo", "-n", "install", "-m", mode, "-o", "0", "-g", "0", source, target,
            ],
        )
    }

    fn start(&mut self) -> Result<()> {
        ensure!(
            matches!(self.machine().phase, Phase::Installed | Phase::Ready),
            "Home installation or restore is incomplete"
        );
        self.check_fences()?;
        let sandbox = self.running()?;
        self.boat.require_network(&sandbox.id)?;
        if matches!(self.machine().worker_key, WorkerKey::Unissued) {
            self.boat.start_runtime(&sandbox.id, RUNTIME)?;
        }
        self.await_health()?;
        self.state.machine.phase = Phase::Ready;
        self.save()
    }

    fn await_health(&self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now()).as_secs();
            ensure!(
                remaining > 0,
                "Home did not pass authenticated app readiness before the deadline"
            );
            let result = self.health(remaining.min(20) as u32);
            if result.is_ok() && Instant::now() < deadline {
                break;
            }
            if remaining <= 1 {
                result.context("Home did not pass authenticated app readiness")?;
                return Err(anyhow!(
                    "Home health reply arrived after the readiness deadline"
                ));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }

    fn health(&self, timeout_seconds: u32) -> Result<()> {
        let host = self
            .machine()
            .host
            .as_ref()
            .context("private runtime port is missing")?;
        let cookie = format!("_port_auth={}", host.port_auth);
        let request = http::Request {
            origin: &host.origin,
            path: "/api/health",
            headers: &[
                ("Cookie", &cookie),
                ("X-Omb-Runtime", &self.machine().runtime_token),
            ],
            body: None,
        };
        let reply: Value = request.json_with_timeout(timeout_seconds)?;
        ensure!(
            reply["app"] == "openmausbot",
            "Home health reply did not confirm readiness"
        );
        Ok(())
    }

    fn bindings(&mut self, key_file: Option<&Path>, issue_key: bool) -> Result<bool> {
        ensure!(
            self.machine().phase == Phase::Ready,
            "verify Home readiness before issuing Worker bindings"
        );
        ensure!(
            self.machine()
                .renewal
                .as_ref()
                .is_none_or(|renewal| renewal.phase != RenewalPhase::Committed),
            "finish the confirmed Worker key renewal before exporting current bindings"
        );
        self.check_fences()?;
        self.health(20)?;
        let machine = self.observed()?;
        ensure!(machine.running(), "Boat machine is no longer ready");
        self.boat.require_network(&machine.id)?;
        let name = self.machine().key_name();
        if let Some(file) = key_file {
            ensure!(
                !matches!(self.machine().worker_key, WorkerKey::Issued { .. }),
                "Worker key is already installed for this machine"
            );
            let key = self
                .boat
                .import_key(&machine.id, &name, &private::read(file)?)?;
            self.state.machine.worker_key = WorkerKey::Issued {
                key,
                renewal_id: None,
            };
            self.save()?;
        } else if issue_key {
            ensure!(
                matches!(self.machine().worker_key, WorkerKey::Unissued),
                "a key was already issued or attempted; reconcile or import the owner-created response"
            );
            // Before the first issue there is no known key to confirm inventory
            // visibility. A visible collision blocks creating a duplicate and
            // Boat must still authorize creation and list the exact new key.
            ensure!(
                self.boat.key_id(&machine.id, &name, None)?.is_none(),
                "Worker key name already exists"
            );
            self.state.machine.worker_key = WorkerKey::Issuing;
            self.save()?;
            let key = self.boat.create_key(&machine.id, &name)
                .context("key creation requires a Boat owner sign-in; use the protected request and import the owner's response")?;
            self.state.machine.worker_key = WorkerKey::Issued {
                key,
                renewal_id: None,
            };
            self.save()?;
        }
        if !matches!(self.machine().worker_key, WorkerKey::Issued { .. }) {
            private::write(
                &self.dir.join("key-request.json"),
                &json!({
                    "name": name,
                    "sandboxId": machine.id,
                    "actions": ACTIONS,
                    "ttl": "30d",
                }),
            )?;
            return Ok(false);
        }
        let WorkerKey::Issued { key, renewal_id } = &self.machine().worker_key else {
            return Err(anyhow!(
                "Boat key issuance is unresolved; preserve the private journal"
            ));
        };
        ensure!(
            self.boat
                .key_id(&machine.id, &name, Some(&key.id))?
                .is_some(),
            "Boat did not confirm the stored Worker key"
        );
        private::write(
            &self.bindings_path(renewal_id.as_ref()),
            &self.worker_bindings(key)?,
        )?;
        Ok(true)
    }

    fn bindings_path(&self, renewal_id: Option<&RenewalId>) -> PathBuf {
        let incarnation = &self.machine().incarnation;
        let suffix = renewal_id.map_or_else(String::new, |id| format!("-{}", id.as_str()));
        self.dir
            .join(format!("bindings-{incarnation}{suffix}.json"))
    }

    fn worker_bindings(&self, key: &Key) -> Result<Value> {
        let home = &self.state.home;
        let settings = &self.state.settings;
        let host = self
            .machine()
            .host
            .as_ref()
            .context("private runtime port is missing")?;
        let mut bindings = json!({
            "PUBLIC_ORIGIN": settings.public_origin,
            "BOAT_ORIGIN": host.origin,
            "BOAT_MACHINE_ID": self.machine().id()?,
            "BOAT_API_KEY": key.secret,
            "BOAT_PORT_AUTH": host.port_auth,
            "RUNTIME_TOKEN": self.machine().runtime_token,
            "OWNER_KEY": home.owner_key,
            "EXPORT_KEY": home.export_key,
            "OMB_CLOUD_MACHINE_ID": home.id,
            "OMB_CLOUD_BOOTSTRAP_SECRET": home.bootstrap,
            "OWNER_EMAIL": settings.owner_email,
        });
        if let Some(app_origin) = &settings.app_origin {
            bindings["BOOKMARK_ORIGIN"] = json!(app_origin);
        }
        Ok(bindings)
    }

    fn pause(&mut self, refresh: bool) -> Result<()> {
        if refresh {
            self.state.machine.activation = Activation::Unrequested;
            self.state.machine.activation_request = None;
            self.state.maintenance = Maintenance::Requesting;
            self.save()?;
        } else {
            match self.machine().activation {
                Activation::Pending => {
                    return Err(anyhow!(
                        "activation is unresolved; replay it or deliberately start a new pause with --refresh"
                    ));
                }
                Activation::Confirmed => {
                    return Err(anyhow!(
                        "Worker already confirmed activation; start a new pause deliberately with --refresh"
                    ));
                }
                Activation::Unrequested => (),
            }
            match self.state.maintenance {
                Maintenance::Paused(_) => {
                    ensure!(
                        self.edge().paused()?,
                        "Worker is active despite the recorded pause; start a new pause deliberately with --refresh"
                    );
                    return Ok(());
                }
                Maintenance::Requesting => {
                    ensure!(
                        self.edge().paused()?,
                        "pause outcome is unresolved while the Worker is active; use --refresh to deliberately start another pause"
                    );
                }
                Maintenance::Unrequested | Maintenance::Resumed(_) => {
                    self.state.maintenance = Maintenance::Requesting;
                    self.save()?;
                }
            }
        }
        match self.edge().pause()? {
            PauseReply::Draining => {
                self.state.maintenance = Maintenance::Unrequested;
                self.save()?;
                Err(anyhow!(
                    "Worker is still draining (HTTP 409); retry the pause"
                ))
            }
            PauseReply::Paused(pause_id) => {
                self.state.maintenance = Maintenance::Paused(pause_id);
                self.save()
            }
        }
    }

    fn reconcile_pause(&mut self) -> Result<()> {
        ensure!(
            self.machine().phase == Phase::Ready
                && self.machine().activation == Activation::Unrequested,
            "same-machine rollback requires a ready Home before fencing or replacement activation"
        );
        let pause_id = match &self.state.maintenance {
            Maintenance::Paused(id) | Maintenance::Resumed(id) => id,
            _ => {
                return Err(anyhow!(
                    "same-machine rollback requires an acknowledged pause ID"
                ));
            }
        };
        self.check_fences()?;
        let sandbox = self.observed()?;
        self.edge()
            .require_same_machine_rollback(&sandbox.id, pause_id)?;
        if matches!(self.state.maintenance, Maintenance::Paused(_)) {
            self.state.maintenance = Maintenance::Resumed(pause_id.clone());
            self.state.version = 2;
            self.save()?;
        }
        Ok(())
    }

    fn fence(&mut self, vault: &Path, proof: Option<LossProof>) -> Result<()> {
        if self.machine().phase == Phase::Fenced {
            let retired = self
                .state
                .fenced
                .last()
                .context("missing old writer fence")?;
            return self.retired_is_fenced(retired);
        }
        ensure!(
            matches!(self.machine().phase, Phase::Ready | Phase::Fencing),
            "initial Home has no ready writer to retire"
        );
        let retired_id = self.machine().id()?.to_owned();
        let incarnation = self.machine().incarnation.clone();
        let WorkerKey::Issued { key, .. } = &self.machine().worker_key else {
            return Err(anyhow!("no issued Worker control key is recorded"));
        };
        let key_id = key.id.clone();
        let pin = self
            .vault(vault)
            .pin()?
            .context("export and verify the final Worker backup first")?;
        self.vault(vault).verify(&pin)?;
        self.pause(false)?;
        ensure!(
            self.edge().head()? == pin,
            "export the paused Worker's final head before fencing"
        );

        let observed = self.lookup(&incarnation, Some(&retired_id))?;
        let loss_reference = if let Some(proof) = proof {
            ensure!(
                proof.machine_id == retired_id
                    && proof.writer_permanently_unavailable
                    && !proof.provider_reference.trim().is_empty()
                    && observed
                        .as_ref()
                        .is_none_or(Sandbox::permits_loss_attestation),
                "provider loss evidence does not establish an offline old writer"
            );
            Some(proof.provider_reference)
        } else {
            ensure!(
                observed.is_some(),
                "missing sandbox is insufficient proof of permanent loss"
            );
            None
        };
        if observed.as_ref().is_some_and(Sandbox::running) {
            self.boat.require_retention()?;
        }
        let fence_keys =
            self.check_fencing_key_inventory(observed.as_ref().is_some_and(|sandbox| {
                sandbox.stopped_with_receipt() || sandbox.next_fence_stop(None).is_some()
            }))?;
        if self.machine().renewal.is_some() {
            self.retire_candidate(None)?;
            self.state.machine.renewal = None;
            self.save()?;
        }
        let current_name = self.machine().key_name();
        let WorkerKey::Issued { key, .. } = &self.machine().worker_key else {
            unreachable!()
        };
        if fence_keys == FenceKeys::Retired {
            self.boat.verify_key_retired(&retired_id, key, true)?;
        } else {
            let inventory = self.boat.key_inventory(&retired_id)?;
            ensure!(
                !inventory.has_worker_key(&key_name(&incarnation), None, &[&current_name]),
                "another Worker key remains; reconcile with the Boat owner before fencing"
            );
            self.retire_key(&inventory, &current_name, key, true)?;
            self.state.machine.fence_keys = Some(FenceKeys::Retired);
            self.save()?;
        }
        ensure!(
            !self.boat.key_inventory(&retired_id)?.has_worker_key(
                &key_name(&incarnation),
                Some(&key_id),
                &[],
            ),
            "another Worker key remains; reconcile with the Boat owner before fencing"
        );
        if loss_reference.is_none()
            && let Some(stop) = self
                .lookup(&incarnation, Some(&retired_id))?
                .and_then(|sandbox| sandbox.next_fence_stop(self.machine().fence_stop.as_ref()))
        {
            self.boat.require_retention()?;
            self.state.machine.fence_keys = Some(FenceKeys::Retired);
            self.state.machine.fence_stop = Some(stop);
            self.save()?;
            let _ = self.boat.stop(&retired_id);
        }
        let retired = Fence {
            id: retired_id,
            incarnation,
            key_id,
            pin,
            loss_reference,
        };
        self.retired_is_fenced(&retired).context(
            "old writer stop or completed Boat snapshot is unconfirmed; reconcile before recovery",
        )?;
        self.state.fenced.push(retired);
        self.state.machine.phase = Phase::Fenced;
        self.state.machine.fence_keys = Some(FenceKeys::Retired);
        self.state.machine.fence_stop = None;
        self.save()
    }

    fn recover(
        &mut self,
        runtime: &Path,
        vault: &Path,
        source: Option<Ipv4Addr>,
        app_origin: Option<String>,
    ) -> Result<()> {
        self.check_fences()?;
        let replacing = self.machine().phase == Phase::Fenced;
        ensure!(
            replacing || self.machine().restore.is_some(),
            "fence the old writer before provisioning a replacement"
        );
        if let Some(origin) = app_origin.as_deref() {
            self.state.settings.validate_app_origin(origin)?;
            match self.state.settings.app_origin.as_deref() {
                Some(saved) => ensure!(
                    origin == saved,
                    "--app-origin does not match the journaled appOrigin"
                ),
                None => ensure!(
                    replacing,
                    "select --app-origin before a replacement is planned"
                ),
            }
        }
        if !matches!(self.machine().phase, Phase::Installed | Phase::Ready) {
            self.state.maintenance.pause_id()?;
        }
        if replacing {
            let retired = self
                .state
                .fenced
                .last()
                .context("missing old writer fence")?;
            let local = self.vault(vault);
            ensure!(
                local.pin()?.as_ref() == Some(&retired.pin),
                "local pin no longer matches the fenced writer"
            );
            local.verify(&retired.pin)?;
            self.state.machine = Machine::new(Some(retired.pin.clone()))?;
            if self.state.settings.app_origin.is_none() {
                self.state.settings.app_origin = app_origin;
            }
            self.save()?;
        }
        self.install(runtime, vault, source)
    }

    fn activate(&mut self, vault: &Path) -> Result<()> {
        let pin = self
            .machine()
            .restore
            .clone()
            .context("activation requires a restored replacement")?;
        ensure!(
            self.machine().phase == Phase::Ready,
            "replacement has not passed readiness"
        );
        self.check_fences()?;
        let id = self.machine().id()?.to_owned();
        let phase = self.machine().activation;
        if phase != Activation::Unrequested {
            ensure!(
                self.machine().activation_request.is_some(),
                "legacy activation has no pause ID; use pause --refresh before activating"
            );
        }
        if phase == Activation::Unrequested {
            let pause_id = self.state.maintenance.pause_id()?.clone();
            let WorkerKey::Issued { key, .. } = &self.machine().worker_key else {
                return Err(anyhow!(
                    "export and deploy the replacement's private bindings first"
                ));
            };
            ensure!(
                self.boat
                    .key_id(&id, &self.machine().key_name(), Some(&key.id))?
                    .is_some(),
                "replacement Worker key is unavailable"
            );
            ensure!(
                self.observed()?.running(),
                "replacement Boat machine is not ready"
            );
            self.boat.require_network(&id)?;
            self.health(20)?;
            let local = self.vault(vault);
            ensure!(
                local.pin()?.as_ref() == Some(&pin),
                "local pin no longer matches the replacement"
            );
            local.verify(&pin)?;
            self.state.machine.activation_request = Some(ActivationRequest {
                generation: pin.generation,
                sha256: pin.sha256.clone(),
                boat_machine_id: id.clone(),
                pause_id,
            });
            self.state.machine.activation = Activation::Pending;
            self.save()?;
        }

        let request = self
            .machine()
            .activation_request
            .as_ref()
            .context("missing saved activation request")?;
        ensure!(
            request.boat_machine_id == id
                && request.generation == pin.generation
                && request.sha256 == pin.sha256,
            "saved activation does not match the recorded restore pin and machine"
        );
        if phase != Activation::Confirmed {
            ensure!(
                &request.pause_id == self.state.maintenance.pause_id()?,
                "saved activation does not match the recorded pause"
            );
        }
        if phase == Activation::Unrequested {
            self.edge().activate(request)?;
        } else {
            match self.edge().activation_status(request)? {
                ActivationStatus::Committed => (),
                ActivationStatus::Paused if phase == Activation::Pending => {
                    self.edge().activate(request)?
                }
                _ => {
                    return Err(anyhow!(
                        "Worker status did not confirm the saved activation"
                    ));
                }
            }
        }
        if phase == Activation::Confirmed {
            return Ok(());
        }
        self.state.machine.activation = Activation::Confirmed;
        self.state.maintenance = Maintenance::Unrequested;
        self.save()
    }
}

fn key_name(incarnation: &str) -> String {
    format!("omb-home-worker-{incarnation}")
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    if let Action::Check {
        vault,
        warn_key_days,
        ..
    } = cli.action
    {
        return summary(check::run(
            cli.state_dir,
            cli.boat,
            vault.as_deref(),
            warn_key_days,
        ));
    }
    if let Action::UpgradeImage {
        image,
        vault,
        confirm_upgrade,
    } = cli.action
    {
        return summary(upgrade::run(
            cli.state_dir,
            cli.boat,
            &image,
            &vault,
            confirm_upgrade,
        ));
    }
    match run(cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("omb-operator: {error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn summary(report: Value) -> std::process::ExitCode {
    println!("{report}");
    if report["ok"] == true {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

fn load_state(path: &Path) -> Result<Option<State>> {
    if path.try_exists()? {
        let state: State = private::read(path)?;
        ensure!(
            matches!(state.version, 1 | 2),
            "unsupported operator journal version"
        );
        state.machine.validate_renewal(state.version)?;
        ensure!(
            state.machine.fence_keys.is_none()
                || (matches!(state.machine.phase, Phase::Fencing | Phase::Fenced)
                    && matches!(state.machine.worker_key, WorkerKey::Issued { .. })
                    && (state.machine.fence_keys != Some(FenceKeys::Retired)
                        || state.machine.renewal.is_none())),
            "inconsistent Worker key fencing journal"
        );
        ensure!(
            state.machine.fence_stop.is_none()
                || (state.machine.phase == Phase::Fencing
                    && state.machine.fence_keys == Some(FenceKeys::Retired)),
            "inconsistent Worker stop journal"
        );
        Ok(Some(state))
    } else {
        Ok(None)
    }
}

fn run(cli: Cli) -> Result<()> {
    if let Action::Health { diagnose } = cli.action {
        return health_check::run(cli.state_dir, cli.boat, diagnose);
    }
    ensure!(
        cli.state_dir.is_absolute(),
        "operator directory must be absolute"
    );
    private::directory(&cli.state_dir)?;
    let _lock = private::lock(&cli.state_dir)?;
    let path = cli.state_dir.join("state.json");
    let mut state = load_state(&path)?;
    if let Action::Init { config, vault } = &cli.action {
        let settings: Settings = private::read(config)?;
        settings.validate()?;
        let program = binary(vault)?;
        if let Some(state) = state {
            ensure!(
                state.settings == settings
                    && state.machine.phase == Phase::Planned
                    && state.fenced.is_empty(),
                "operator directory already belongs to a configured Home"
            );
        } else {
            ensure!(
                fs::read_dir(&cli.state_dir)?
                    .all(|entry| entry.is_ok_and(|e| e.file_name() == "operator.lock")),
                "initialize in an empty private operator directory"
            );
            state = Some(State {
                version: 1,
                settings,
                home: Home {
                    id: uuid()?,
                    bootstrap: token()?,
                    owner_key: token()?,
                    export_key: token()?,
                },
                machine: Machine::new(None)?,
                maintenance: Maintenance::Unrequested,
                fenced: Vec::new(),
            });
            private::write(&path, &state)?;
        }
        Vault {
            root: &cli.state_dir,
            program: &program,
        }
        .init()?;
        println!("Private operator state initialized.");
        return Ok(());
    }

    let state = state.context("initialize the operator directory first")?;
    state.settings.validate()?;
    let mut operator = Operator {
        dir: cli.state_dir,
        boat: Boat::open(cli.boat)?,
        state,
    };
    let message = match cli.action {
        Action::Init { .. } => unreachable!(),
        Action::Install {
            runtime,
            vault,
            transfer_source_ipv4,
        } => {
            ensure!(
                operator.machine().restore.is_none(),
                "use recover for a replacement installation"
            );
            operator.install(&binary(&runtime)?, &binary(&vault)?, transfer_source_ipv4)?;
            "Home installed. Run start to verify private app readiness."
        }
        Action::ConfirmRuntime {
            previous,
            runtime,
            previous_vault,
            vault,
            confirm_switch,
        } => {
            ensure!(confirm_switch, "runtime switch requires --confirm-switch");
            operator.confirm_runtime(&previous, &runtime, previous_vault.as_deref(), &vault)?;
            "Runtime switch verified and recorded for the paused Home."
        }
        Action::Start => {
            operator.start()?;
            "Private Home readiness verified."
        }
        Action::Health { .. } | Action::Check { .. } | Action::UpgradeImage { .. } => {
            unreachable!()
        }
        Action::Bindings {
            approved_private_deployment,
            key_file,
            issue_key,
        } => {
            ensure!(
                approved_private_deployment,
                "bindings require approved private deployment"
            );
            if operator.bindings(key_file.as_deref(), issue_key)? {
                "Worker bindings saved to an owner-only file in the operator directory."
            } else {
                "Protected key request saved. Import the response from a Boat owner."
            }
        }
        Action::Pause { refresh, reconcile } => {
            if reconcile {
                operator.reconcile_pause()?;
                "Worker confirmed rollback of the recorded pause on the same sandbox."
            } else {
                operator.pause(refresh)?;
                "Worker confirmed its control loop is paused."
            }
        }
        Action::RenewKey { action } => operator.renew_key(action)?,
        Action::Export { vault } => {
            let pin = operator.vault(&binary(&vault)?).export(&operator.edge())?;
            println!(
                "Independent backup generation {} verified and pinned.",
                pin.generation
            );
            return Ok(());
        }
        Action::Fence { loss_proof, vault } => {
            let proof = loss_proof.as_deref().map(private::read).transpose()?;
            operator.fence(&binary(&vault)?, proof)?;
            "Old scoped control revoked and old writer fence confirmed."
        }
        Action::Recover {
            runtime,
            vault,
            app_origin,
            transfer_source_ipv4,
        } => {
            operator.recover(
                &binary(&runtime)?,
                &binary(&vault)?,
                transfer_source_ipv4,
                app_origin,
            )?;
            "Pinned backup restored and verified on a clean replacement. Run start to check readiness."
        }
        Action::Activate { vault } => {
            operator.activate(&binary(&vault)?)?;
            "Worker confirmed activation of the restored Home."
        }
        Action::Status => {
            println!(
                "{}",
                json!({
                    "phase": operator.machine().phase,
                    "replacement": operator.machine().restore.is_some(),
                    "retiredWriters": operator.state.fenced.len(),
                    "keyRenewal": operator.machine().renewal.as_ref().map(|renewal| renewal.phase),
                })
            );
            return Ok(());
        }
    };
    println!("{message}");
    Ok(())
}
