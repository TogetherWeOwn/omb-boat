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
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use backup::{ActivationRequest, Edge, PauseId, Pin, Vault, binary};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use boat::{ACTIONS, Boat, Hosting, Key, Sandbox};
use check::CheckArgs;
use clap::{Args, Parser, Subcommand};
use renewal::{Renewal, RenewalAction, RenewalId, RenewalPhase};
use runtime_switch::{ConfirmArgs, RuntimeSwitch};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use upgrade::UpgradeArgs;

const TASK_LABEL: &str = "personal-home";
const ROOT: &str = "/home/user/omb";
const DATA: &str = "/home/user/omb/data";
const VAULT: &str = "/home/user/omb/bin/omb-vault";
const RUNTIME: &str = "/home/user/omb/bin/omb-runtime";
const BINARIES_MANIFEST: &str = "/home/user/omb/binaries.sha256";
const RESTORE_ROOT: &str = "/home/user/omb/restore-stage";
const RESTORE_DATA: &str = "/home/user/omb/restore-stage/data";

pub(crate) trait Ensure {
    fn or_bail(self, msg: &str) -> Result<()>;
}

impl Ensure for bool {
    fn or_bail(self, msg: &str) -> Result<()> {
        self.then_some(()).ok_or_else(|| anyhow!("{msg}"))
    }
}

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

#[derive(Args)]
struct InstallArgs {
    #[arg(long)]
    runtime: PathBuf,
    #[arg(long)]
    vault: PathBuf,
    #[arg(long)]
    transfer_source_ipv4: Option<Ipv4Addr>,
}

#[derive(Args)]
struct BindingsArgs {
    #[arg(long)]
    approved_private_deployment: bool,
    #[arg(long, conflicts_with = "issue_key")]
    key_file: Option<PathBuf>,
    #[arg(long)]
    issue_key: bool,
}

#[derive(Args)]
struct VaultArg {
    #[arg(long)]
    vault: PathBuf,
}

#[derive(Subcommand)]
enum Action {
    Init {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        vault: PathBuf,
    },
    Install(InstallArgs),
    ConfirmRuntime(ConfirmArgs),
    Start,
    Health {
        #[arg(long)]
        diagnose: bool,
    },
    Check(CheckArgs),
    UpgradeImage(UpgradeArgs),
    Bindings(BindingsArgs),
    RenewKey {
        #[command(subcommand)]
        action: RenewalAction,
    },
    Pause {
        #[arg(long)]
        refresh: bool,
        #[arg(long, conflicts_with = "refresh")]
        reconcile: bool,
    },
    Export(VaultArg),
    Fence {
        #[arg(long)]
        loss_proof: Option<PathBuf>,
        #[arg(long)]
        vault: PathBuf,
    },
    Recover {
        #[command(flatten)]
        install: InstallArgs,
        #[arg(long)]
        app_origin: Option<String>,
    },
    Activate(VaultArg),
    Status,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    public_origin: String,
    #[serde(
        default,
        deserialize_with = "de_str",
        skip_serializing_if = "Option::is_none"
    )]
    app_origin: Option<String>,
    cloud_admin_url: String,
    owner_email: String,
}

fn de_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

impl Settings {
    fn validate(&self) -> Result<()> {
        http::https_origin(&self.public_origin)?;
        http::https_origin(&self.cloud_admin_url)?;
        if let Some(o) = &self.app_origin {
            self.validate_app_origin(o)?;
        }
        let e = &self.owner_email;
        let (u, h) = e.split_once('@').context("invalid owner email")?;
        let ok = !u.is_empty() && h.contains('.') && !h.contains('@') && e.len() <= 254;
        (ok && e.bytes().all(|b| b.is_ascii_graphic())).or_bail("invalid owner email")
    }

    fn validate_app_origin(&self, origin: &str) -> Result<()> {
        let ok = omb_home::bookmark_origin(origin) && origin != self.public_origin;
        ok.or_bail("invalid appOrigin: need distinct bookmark origin")?;
        http::https_origin(origin).context("invalid appOrigin")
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
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|_| anyhow!("secure random generation failed"))?;
    Ok(b)
}

fn token() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes::<32>()?))
}

fn uuid() -> Result<String> {
    let mut b = random_bytes::<16>()?;
    b[6] = (b[6] & 15) | 0x40;
    b[8] = (b[8] & 63) | 0x80;
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = b;
    Ok(format!(
        "{a:02x}{b:02x}{c:02x}{d:02x}-{e:02x}{f:02x}-{g:02x}{h:02x}-{i:02x}{j:02x}-{k:02x}{l:02x}{m:02x}{n:02x}{o:02x}{p:02x}"
    ))
}

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    #[default]
    Planned,
    Creating,
    Created,
    Installed,
    Ready,
    Fencing,
    Fenced,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum WorkerKey {
    #[default]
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
        let (r, v) = (&self.runtime_sha256, &self.vault_sha256);
        format!("{r}  {RUNTIME}\n{v}  {VAULT}\n")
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

#[derive(Default, Deserialize, Serialize)]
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
            restore,
            ..Self::default()
        })
    }

    fn id(&self) -> Result<&str> {
        self.id.as_deref().context("machine has no Boat ID")
    }

    fn issued(&self) -> Result<(&Key, Option<&RenewalId>)> {
        match &self.worker_key {
            WorkerKey::Issued { key, renewal_id } => Ok((key, renewal_id.as_ref())),
            _ => bail!("no issued Worker control key is recorded"),
        }
    }

    fn issued_key(&self) -> Result<&Key> {
        self.issued().map(|(k, _)| k)
    }

    fn key_name(&self) -> String {
        match &self.worker_key {
            WorkerKey::Issued {
                renewal_id: Some(id),
                ..
            } => id.key_name(&self.incarnation),
            _ => key_name(&self.incarnation),
        }
    }

    fn has_pending_ops(&self) -> bool {
        let a = self.resume_pending || self.transfer.is_some() || self.renewal.is_some();
        let b = self.fence_keys.is_some() || self.fence_stop.is_some();
        a || b || self.activation == Activation::Pending
    }

    fn unactivated_restore(&self, maint: &Maintenance) -> bool {
        let ok =
            self.activation == Activation::Confirmed || matches!(maint, Maintenance::Resumed(_));
        self.restore.is_some() && !ok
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
    fn m(&self) -> &Machine {
        &self.state.machine
    }

    fn bins(&self) -> Result<&Binaries> {
        self.m().binaries.as_ref().context("missing binary receipt")
    }

    fn host(&self) -> Result<&Hosting> {
        self.m()
            .host
            .as_ref()
            .context("private runtime port is missing")
    }

    fn pause_id(&self) -> Result<&PauseId> {
        match &self.state.maintenance {
            Maintenance::Paused(id) => Ok(id),
            _ => bail!("record a Worker pause with its pause ID first"),
        }
    }

    fn save(&self) -> Result<()> {
        private::write(&self.dir.join("state.json"), &self.state)
    }

    fn commit(&mut self, update: impl FnOnce(&mut State)) -> Result<()> {
        update(&mut self.state);
        self.save()
    }

    fn set_worker_key(&mut self, key: Key, renewal_id: Option<RenewalId>) -> Result<()> {
        self.commit(|s| s.machine.worker_key = WorkerKey::Issued { key, renewal_id })
    }

    fn valid_config(&self) -> bool {
        self.state.settings.validate().is_ok() && http::credential(&self.state.home.export_key)
    }

    fn in_maintenance(&self) -> bool {
        let (m, mt) = (self.m(), &self.state.maintenance);
        let active = !matches!(mt, Maintenance::Unrequested | Maintenance::Resumed(_));
        active || m.phase != Phase::Ready || m.has_pending_ops() || m.unactivated_restore(mt)
    }

    fn edge(&self) -> Edge<'_> {
        let s = &self.state;
        Edge(&s.settings.public_origin, &s.home.export_key)
    }

    fn vault<'a>(&'a self, program: &'a Path) -> Vault<'a> {
        Vault(program, &self.dir)
    }

    fn words(&self, id: &str, cmd: &str) -> Result<()> {
        self.boat.exec(id, &cmd.split(' ').collect::<Vec<_>>())
    }

    fn sudo(&self, id: &str, cmd: &str) -> Result<()> {
        self.words(id, &format!("sudo -n {cmd}"))
    }

    fn sudo_text(&self, id: &str, cmd: &str) -> Result<String> {
        self.boat
            .exec_text(id, &format!("sudo -n {cmd}").split(' ').collect::<Vec<_>>())
    }

    fn copy_root_file(&self, id: &str, src: &str, dst: &str, mode: &str) -> Result<()> {
        self.sudo(id, &format!("install -m {mode} -o 0 -g 0 {src} {dst}"))
    }

    fn mkdir_private(&self, id: &str, dirs: &str) -> Result<()> {
        self.words(id, &format!("mkdir -p -m 700 {dirs}"))?;
        self.words(id, &format!("chmod 700 {dirs}"))
    }

    fn verify_pin(&self, vault: &Path, pin: &Pin, msg: &str) -> Result<()> {
        let local = self.vault(vault);
        (local.pin()?.as_ref() == Some(pin)).or_bail(msg)?;
        local.verify(pin)
    }

    fn lookup(&self, inc: &str, id: Option<&str>) -> Result<Option<Sandbox>> {
        let sb = self.boat.lookup(TASK_LABEL, inc)?;
        let ok = sb.as_ref().is_none_or(|s| id.is_none_or(|id| id == s.id));
        ok.or_bail("Boat changed the bound sandbox ID")?;
        Ok(sb)
    }

    fn observed(&self) -> Result<Sandbox> {
        let m = self.m();
        let sb = self.lookup(&m.incarnation, Some(m.id()?))?;
        sb.context("bound Boat sandbox is absent")
    }

    fn require_running_sandbox(&self, check_origin: bool, err: &str) -> Result<Sandbox> {
        self.check_fences()?;
        let sb = self.observed()?;
        let host = self.m().host.as_ref();
        let orig = !check_origin || host.is_some_and(|h| sb.matches_runtime_origin(&h.origin));
        (sb.running() && orig).or_bail(err)?;
        self.boat.require_network(&sb.id)?;
        Ok(sb)
    }

    fn retired_is_fenced(&self, r: &Fence) -> Result<()> {
        let inv = self.boat.key_inventory(&r.id)?;
        let gone = !inv.has_worker_key(&key_name(&r.incarnation), Some(&r.key_id), &[]);
        gone.or_bail("old Worker key reappeared")?;
        let m = self.m();
        if m.phase == Phase::Fenced && m.id()? == r.id {
            m.issued_key()
                .map_or(Ok(()), |k| self.boat.verify_key_retired(&r.id, k, true))?;
        }
        let offline = match self.lookup(&r.incarnation, Some(&r.id))? {
            Some(s) => s.stopped() || (r.loss_reference.is_some() && s.permits_loss_attestation()),
            None => r.loss_reference.is_some(),
        };
        offline.or_bail("old writer fence is unconfirmed or broken")
    }

    fn check_fences(&self) -> Result<()> {
        self.state
            .fenced
            .iter()
            .try_for_each(|f| self.retired_is_fenced(f))
    }

    fn acquire_quote(&mut self, revert: impl FnOnce(&mut State)) -> Result<boat::StartQuote> {
        let q = self.boat.require_included_start();
        if q.is_err() {
            self.commit(revert)?;
        }
        q
    }

    fn provision(&mut self) -> Result<()> {
        if self.m().phase == Phase::Planned {
            let inc = self.m().incarnation.clone();
            (self.lookup(&inc, None)?.is_none()).or_bail("labels match sandbox")?;
            self.boat.require_retention()?;
            self.commit(|s| s.machine.phase = Phase::Creating)?;
            let quote = self.acquire_quote(|s| s.machine.phase = Phase::Planned)?;
            if self.boat.create(TASK_LABEL, &inc, quote).unwrap_or(false) {
                (self.lookup(&inc, None)?.is_none()).or_bail("refusal contradicts")?;
                self.commit(|s| s.machine.phase = Phase::Planned)?;
                bail!("Boat refused this start because no machine was ready");
            }
        }
        if self.m().phase == Phase::Creating {
            let ctx = "Boat create outcome is unresolved; no second create was issued";
            let sb = self.lookup(&self.m().incarnation, None)?.context(ctx)?;
            let fresh = self.state.fenced.iter().all(|old| old.id != sb.id);
            fresh.or_bail("Boat returned retired writer for new incarnation")?;
            self.state.machine.id = Some(sb.id);
            self.state.machine.phase = Phase::Created;
            self.save()?;
        }
        Ok(())
    }

    fn running(&mut self) -> Result<Sandbox> {
        let mut sb = self.observed()?;
        if sb.stopped() {
            (!self.m().resume_pending).or_bail("Boat resume outcome is unresolved")?;
            let free = matches!(self.m().worker_key, WorkerKey::Unissued);
            free.or_bail("Worker owns resume after key issuance")?;
            self.commit(|s| s.machine.resume_pending = true)?;
            let quote = self.acquire_quote(|s| s.machine.resume_pending = false)?;
            let refused = self.boat.resume(&sb.id, quote).unwrap_or(false);
            sb = self.observed()?;
            if refused && sb.stopped() {
                self.commit(|s| s.machine.resume_pending = false)?;
                bail!("Boat refused this resume because no machine was ready");
            }
        }
        (sb.running()).or_bail("Boat sandbox is not ready; reconcile")?;
        if self.m().resume_pending {
            self.commit(|s| s.machine.resume_pending = false)?;
        }
        Ok(sb)
    }

    fn upload_text(&self, id: &str, remote: &str, bytes: &[u8]) -> Result<()> {
        let mut local = NamedTempFile::new_in(&self.dir)?;
        local.write_all(bytes)?;
        self.upload_private(id, local.path(), remote)
    }

    fn upload_private(&self, id: &str, local: &Path, remote: &str) -> Result<()> {
        self.boat
            .upload(id, local, remote, self.m().transfer.is_some())?;
        self.boat.exec(id, &["chmod", "600", remote])
    }

    fn install(&mut self, runtime: &Path, vault: &Path, source: Option<Ipv4Addr>) -> Result<()> {
        let local_ip = |p: Ipv4Addr| p.is_unspecified() || p.is_loopback() || p.is_link_local();
        let ip_ok = source.is_none_or(|p| !local_ip(p) && !p.is_multicast() && !p.is_broadcast());
        ip_ok.or_bail("transfer requires a routable IPv4")?;
        let active = !matches!(self.m().phase, Phase::Fencing | Phase::Fenced);
        active.or_bail("old machine is retired or fencing; use recovery")?;
        self.check_fences()?;
        private::file(&self.vault(vault).key())?;
        let bins = Binaries {
            runtime_sha256: private::digest(File::open(runtime)?)?.1,
            vault_sha256: private::digest(File::open(vault)?)?.1,
        };
        if let Some(rec) = &self.m().binaries {
            (rec == &bins).or_bail("trusted binaries changed within an installation")?;
        } else {
            self.commit(|s| s.machine.binaries = Some(bins))?;
        }
        if matches!(self.m().phase, Phase::Installed | Phase::Ready) {
            return Ok(());
        }
        if let Some(pin) = &self.m().restore {
            self.verify_pin(vault, pin, "recovery pin changed during installation")?;
        }
        self.provision()?;
        if let Some(pending) = self.m().transfer {
            let sb = self.observed()?;
            (sb.running() || sb.stopped()).or_bail("reconcile sandbox before clearing transfer")?;
            self.boat.close_transfer(&sb.id, pending, sb.running())?;
            self.commit(|s| s.machine.transfer = None)?;
        }
        let sb = self.running()?;
        let id = &sb.id;
        self.boat.require_network(id)?;
        let dirs = format!("{ROOT} {ROOT}/bin {ROOT}/runtime-state {ROOT}/runtime-state/chain");
        self.mkdir_private(id, &dirs)?;
        let hosting = self.boat.host(&sb, &self.dir)?;
        if let Some(src) = source {
            self.commit(|s| s.machine.transfer = Some(src))?;
            let open = self.boat.open_transfer(id, src);
            let res = open.and_then(|()| self.stage_files(id, runtime, vault, &hosting));
            self.boat.close_transfer(id, src, true)?;
            self.commit(|s| s.machine.transfer = None)?;
            res?;
        } else {
            self.stage_files(id, runtime, vault, &hosting)?;
        }
        self.boat.require_network(id)?;
        let chk = format!("sha256sum --check --strict {BINARIES_MANIFEST}");
        self.words(id, &chk)?;
        self.install_sandbox(id)?;
        self.words(id, &format!("chmod 700 {RUNTIME} {VAULT}"))?;
        self.sudo(id, &format!("setcap cap_dac_read_search=ep {VAULT}"))?;
        match self.m().restore.clone() {
            Some(pin) => self.restore(id, &pin)?,
            None => self.mkdir_private(id, DATA)?,
        }
        self.state.machine.host = Some(hosting);
        self.state.machine.phase = Phase::Installed;
        self.save()
    }

    fn stage_files(&self, id: &str, runtime: &Path, vault: &Path, hosting: &Hosting) -> Result<()> {
        let p = |s: &str| format!("{ROOT}/{s}");
        let m = self.m();
        self.upload_private(id, runtime, RUNTIME)?;
        self.upload_private(id, vault, VAULT)?;
        self.upload_text(id, BINARIES_MANIFEST, self.bins()?.manifest().as_bytes())?;
        self.stage_sandbox(id)?;
        let local = self.vault(vault);
        self.upload_private(id, &local.key(), &p("vault.key"))?;
        let (home, s) = (&self.state.home, &self.state.settings);
        let app_origin = s.app_origin.as_deref().unwrap_or(&s.public_origin);
        let cfg = json!({
            "publicOrigin": app_origin, "boatOrigin": hosting.origin, "dataDir": DATA, "sandbox": true,
            "stateDir": p("runtime-state"), "runtimeTokenFile": p("runtime.token"),
            "homeEnvFile": p("home.env"), "vaultKeyFile": p("vault.key"), "vaultBin": VAULT,
        });
        self.upload_text(id, &p("runtime.json"), &serde_json::to_vec(&cfg)?)?;
        self.upload_text(id, &p("runtime.token"), m.runtime_token.as_bytes())?;
        let (hid, adm, boot) = (&home.id, &s.cloud_admin_url, &home.bootstrap);
        let env = format!(
            "OMB_CLOUD_ROLE=home\nOMB_CLOUD_MACHINE_ID={hid}\nOMB_CLOUD_ADMIN_URL={adm}\nOMB_CLOUD_BOOTSTRAP_SECRET={boot}\nOMB_PUBLIC_URL={app_origin}\n"
        );
        self.upload_text(id, &p("home.env"), env.as_bytes())?;
        for g in 1..=m.restore.as_ref().map_or(0, |p| p.generation) {
            let dst = p(&format!("runtime-state/chain/{g}.ombv"));
            self.upload_private(id, &local.archive(g), &dst)?;
        }
        Ok(())
    }

    fn tree_identity(&self, id: &str, path: &str) -> Result<TreeIdentity> {
        let meta = self.sudo_text(id, &format!("stat --format=%d:%i -- {path}"))?;
        let (dev, ino) = meta.trim().split_once(':').context("missing tree id")?;
        Ok(TreeIdentity {
            device: dev.parse()?,
            inode: ino.parse()?,
        })
    }

    fn require_absent(&self, id: &str, path: &str) -> Result<()> {
        self.sudo(id, &format!("test ! -e {path}"))?;
        self.sudo(id, &format!("test ! -L {path}"))
    }

    fn staged_tree(&self, id: &str) -> Result<Option<TreeIdentity>> {
        if let Ok(tree) = self.tree_identity(id, RESTORE_DATA) {
            self.sudo(id, &format!("test -d {RESTORE_DATA}"))?;
            self.sudo(id, &format!("test ! -L {RESTORE_DATA}"))?;
            return Ok(Some(tree));
        }
        let ctx = "could not reconcile the root-owned restore staging path";
        self.require_absent(id, RESTORE_DATA).context(ctx)?;
        Ok(None)
    }

    fn restore(&mut self, id: &str, pin: &Pin) -> Result<()> {
        let p = |s| format!("{RESTORE_ROOT}/{s}");
        let (rc, rk, rv) = (p("chain"), p("vault.key"), p("omb-vault"));
        if self.m().restored_tree.is_none() {
            if self.m().restore_parent.is_none() {
                let mk = format!("install -d -m 700 -o 0 -g 0 {RESTORE_ROOT} {rc}");
                self.sudo(id, &mk)?;
                self.require_absent(id, DATA)?;
                let early = "staging populated early";
                self.require_absent(id, RESTORE_DATA).context(early)?;
                self.copy_root_file(id, VAULT, &rv, "700")?;
                let obs = self.sudo_text(id, &format!("sha256sum -- {rv}"))?;
                let ok = obs.trim() == format!("{}  {rv}", self.bins()?.vault_sha256);
                ok.or_bail("root-owned Vault executable does not match")?;
                self.copy_root_file(id, &format!("{ROOT}/vault.key"), &rk, "600")?;
                for g in 1..=pin.generation {
                    let src = format!("{ROOT}/runtime-state/chain/{g}.ombv");
                    self.copy_root_file(id, &src, &format!("{rc}/{g}.ombv"), "600")?;
                }
                let parent = self.tree_identity(id, RESTORE_ROOT)?;
                self.commit(|s| s.machine.restore_parent = Some(parent))?;
            }
            self.require_absent(id, DATA)?;
            self.sudo(id, &format!("test ! -L {RESTORE_ROOT}"))?;
            let ok = Some(self.tree_identity(id, RESTORE_ROOT)?) == self.m().restore_parent;
            ok.or_bail("staging directory changed since the pinned restore intent")?;
            let tree = match self.staged_tree(id)? {
                Some(t) => t,
                None => {
                    let (g, sha) = (pin.generation, &pin.sha256);
                    let cmd = format!(
                        "{rv} restore --vault {rc} --key {rk} --generation {g} --sha256 {sha} --destination {RESTORE_DATA}"
                    );
                    let err = self.sudo(id, &cmd).err();
                    let msg = "restore did not publish staging tree";
                    let fail = || err.map_or_else(|| anyhow!("{msg}"), |e| e.context(msg));
                    self.staged_tree(id)?.ok_or_else(fail)?
                }
            };
            self.sudo(id, &format!("sync -f -- {RESTORE_ROOT}"))?;
            self.commit(|s| s.machine.restored_tree = Some(tree))?;
        }
        let restored = self.m().restored_tree.context("missing restore receipt")?;
        if self.tree_identity(id, DATA).ok() != Some(restored) {
            let same = self.tree_identity(id, RESTORE_DATA)? == restored;
            same.or_bail("staged data identity differs from the verified restore")?;
            let mv = format!("mv --no-copy --no-clobber -T -- {RESTORE_DATA} {DATA}");
            let _ = self.sudo(id, &mv);
            let ok = self.tree_identity(id, DATA).ok() == Some(restored);
            ok.or_bail("restore publication is unresolved")?;
        }
        self.sudo(id, &format!("sync -f -- {ROOT}"))
    }

    fn start(&mut self) -> Result<&'static str> {
        let ok = matches!(self.m().phase, Phase::Installed | Phase::Ready);
        ok.or_bail("Home installation or restore is incomplete")?;
        self.check_fences()?;
        let sb = self.running()?;
        self.boat.require_network(&sb.id)?;
        if matches!(self.m().worker_key, WorkerKey::Unissued) {
            self.boat.start_runtime(&sb.id, RUNTIME)?;
        }
        self.await_health()?;
        self.commit(|s| s.machine.phase = Phase::Ready)?;
        Ok("Private Home readiness verified.")
    }

    fn await_health(&self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let rem = deadline.saturating_duration_since(Instant::now()).as_secs();
            (rem > 0).or_bail("Home did not pass readiness before deadline")?;
            let res = self.health(rem.min(20) as u32);
            if res.is_ok() && Instant::now() < deadline {
                return Ok(());
            }
            if rem <= 1 {
                res.context("Home did not pass app readiness")?;
                bail!("Home health reply arrived after deadline");
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn health(&self, timeout: u32) -> Result<()> {
        let host = self.host()?;
        let (cookie, tok) = (host.cookie(), self.m().runtime_token.as_str());
        let hdrs = [("Cookie", cookie.as_str()), ("X-Omb-Runtime", tok)];
        let reply: Value = http::Request(&host.origin, "/api/health", &hdrs, None).json(timeout)?;
        (reply["app"] == "openmausbot").or_bail("Home health not ready")
    }

    fn bindings(&mut self, a: BindingsArgs) -> Result<&'static str> {
        let m = self.m();
        (a.approved_private_deployment).or_bail("bindings require approved private deployment")?;
        (m.phase == Phase::Ready).or_bail("verify Home readiness first")?;
        let ren = m.renewal.as_ref();
        let ren_ok = ren.is_none_or(|r| r.phase != RenewalPhase::Committed);
        ren_ok.or_bail("finish key renewal before exporting bindings")?;
        let sb = self.require_running_sandbox(false, "Boat machine is no longer ready")?;
        self.health(20)?;
        let name = self.m().key_name();
        if let Some(file) = a.key_file.as_deref() {
            (self.m().issued().is_err()).or_bail("key already installed")?;
            let key = self.boat.import_key(&sb.id, &name, &private::read(file)?)?;
            self.set_worker_key(key, None)?;
        } else if a.issue_key {
            let free = matches!(self.m().worker_key, WorkerKey::Unissued);
            free.or_bail("key already issued; reconcile or import response")?;
            (!self.boat.has_key(&sb.id, &name, None)?).or_bail("Worker key name already exists")?;
            self.commit(|s| s.machine.worker_key = WorkerKey::Issuing)?;
            let ctx = "key creation requires a Boat owner sign-in";
            let key = self.boat.create_key(&sb.id, &name).context(ctx)?;
            self.set_worker_key(key, None)?;
        }
        let Ok((key, rid)) = self.m().issued() else {
            let req = json!({"name": name, "sandboxId": sb.id, "actions": ACTIONS, "ttl": "30d"});
            private::write(&self.dir.join("key-request.json"), &req)?;
            return Ok("Protected key request saved. Import the response from a Boat owner.");
        };
        let live = self.boat.has_key(&sb.id, &name, Some(&key.id))?;
        live.or_bail("Boat did not confirm the stored Worker key")?;
        let dst = self.dir.join(self.bindings_file(rid));
        private::write(&dst, &self.worker_bindings(key)?)?;
        Ok("Worker bindings saved to an owner-only file in the operator directory.")
    }

    fn bindings_file(&self, rid: Option<&RenewalId>) -> String {
        let sfx = rid.map_or_else(String::new, |id| format!("-{}", id.as_str()));
        format!("bindings-{}{sfx}.json", self.m().incarnation)
    }

    fn worker_bindings(&self, key: &Key) -> Result<Value> {
        let (m, home, s, host) = (
            self.m(),
            &self.state.home,
            &self.state.settings,
            self.host()?,
        );
        let mut b = json!({
            "PUBLIC_ORIGIN": s.public_origin, "BOAT_ORIGIN": host.origin,
            "BOAT_MACHINE_ID": m.id()?, "BOAT_API_KEY": key.secret,
            "BOAT_PORT_AUTH": host.port_auth, "RUNTIME_TOKEN": m.runtime_token,
            "OWNER_KEY": home.owner_key, "EXPORT_KEY": home.export_key,
            "OMB_CLOUD_MACHINE_ID": home.id, "OMB_CLOUD_BOOTSTRAP_SECRET": home.bootstrap,
            "OWNER_EMAIL": s.owner_email,
        });
        if let Some(o) = &s.app_origin {
            b["BOOKMARK_ORIGIN"] = json!(o);
        }
        Ok(b)
    }

    fn pause(&mut self, refresh: bool) -> Result<()> {
        if refresh {
            self.state.machine.activation = Activation::Unrequested;
            self.state.machine.activation_request = None;
            self.state.maintenance = Maintenance::Requesting;
            self.save()?;
        } else {
            match (self.m().activation, &self.state.maintenance) {
                (Activation::Pending, _) => bail!("activation is unresolved; replay or --refresh"),
                (Activation::Confirmed, _) => {
                    bail!("Worker already confirmed activation; use --refresh")
                }
                (_, Maintenance::Paused(_)) => {
                    let ok = self.edge().status()?.paused;
                    return ok.or_bail("Worker is active despite pause; use --refresh");
                }
                (_, Maintenance::Requesting) => {
                    let ok = self.edge().status()?.paused;
                    ok.or_bail("pause outcome is unresolved while the Worker is active")?;
                }
                _ => self.commit(|s| s.maintenance = Maintenance::Requesting)?,
            }
        }
        let Some(id) = self.edge().pause()? else {
            self.commit(|s| s.maintenance = Maintenance::Unrequested)?;
            bail!("Worker is still draining (HTTP 409); retry");
        };
        self.commit(|s| s.maintenance = Maintenance::Paused(id))
    }

    fn reconcile_pause(&mut self) -> Result<()> {
        let m = self.m();
        let ok = m.phase == Phase::Ready && m.activation == Activation::Unrequested;
        ok.or_bail("same-machine rollback requires a ready Home")?;
        let pid = match &self.state.maintenance {
            Maintenance::Paused(id) | Maintenance::Resumed(id) => id.clone(),
            _ => bail!("same-machine rollback requires a pause ID"),
        };
        self.check_fences()?;
        let sb = self.observed()?;
        self.edge().require_same_machine_rollback(&sb.id, &pid)?;
        if matches!(self.state.maintenance, Maintenance::Paused(_)) {
            self.state.maintenance = Maintenance::Resumed(pid);
            self.state.version = 2;
            self.save()?;
        }
        Ok(())
    }

    fn fence(&mut self, vault: &Path, proof: Option<LossProof>) -> Result<&'static str> {
        let done = "Old scoped control revoked and old writer fence confirmed.";
        let m = self.m();
        if m.phase == Phase::Fenced {
            let last = self.state.fenced.last().context("missing fence")?;
            return self.retired_is_fenced(last).map(|()| done);
        }
        let ok = matches!(m.phase, Phase::Ready | Phase::Fencing);
        ok.or_bail("initial Home has no ready writer to retire")?;
        let (retired_id, inc) = (m.id()?.to_owned(), m.incarnation.clone());
        let key_id = m.issued_key()?.id.clone();
        let local = self.vault(vault);
        let pin = local.pin()?.context("export final backup first")?;
        local.verify(&pin)?;
        self.pause(false)?;
        (self.edge().head()? == pin).or_bail("export paused Worker's final head before fencing")?;
        let obs = self.lookup(&inc, Some(&retired_id))?;
        let loss_reference = if let Some(p) = proof {
            let ok = p.machine_id == retired_id
                && p.writer_permanently_unavailable
                && !p.provider_reference.trim().is_empty();
            let perm = obs.as_ref().is_none_or(Sandbox::permits_loss_attestation);
            (ok && perm).or_bail("loss proof does not establish offline writer")?;
            Some(p.provider_reference)
        } else {
            (obs.is_some()).or_bail("missing sandbox is insufficient loss proof")?;
            None
        };
        if obs.as_ref().is_some_and(Sandbox::running) {
            self.boat.require_retention()?;
        }
        let leg = obs.as_ref().is_some_and(Sandbox::legacy_fencing);
        let fence_keys = self.check_fencing_key_inventory(leg)?;
        self.retire_candidate(None)?;
        let (cur_name, key) = (self.m().key_name(), self.m().issued_key()?);
        if fence_keys == FenceKeys::Retired {
            self.boat.verify_key_retired(&retired_id, key, true)?;
        } else {
            let inv = self.boat.key_inventory(&retired_id)?;
            inv.check_clean(&inc, None, &[&cur_name])?;
            self.retire_key(&inv, &cur_name, key, true)?;
            self.commit(|s| s.machine.fence_keys = Some(FenceKeys::Retired))?;
        }
        let inv = self.boat.key_inventory(&retired_id)?;
        inv.check_clean(&inc, Some(&key_id), &[])?;
        if loss_reference.is_none() {
            let req = self.m().fence_stop.as_ref();
            let sb = self.lookup(&inc, Some(&retired_id))?;
            if let Some(stop) = sb.and_then(|s| s.next_fence_stop(req)) {
                self.boat.require_retention()?;
                self.state.machine.fence_keys = Some(FenceKeys::Retired);
                self.state.machine.fence_stop = Some(stop);
                self.save()?;
                let _ = self.boat.stop(&retired_id);
            }
        }
        let retired = Fence {
            id: retired_id,
            incarnation: inc,
            key_id,
            pin,
            loss_reference,
        };
        let ctx = "old writer stop or completed Boat snapshot is unconfirmed";
        self.retired_is_fenced(&retired).context(ctx)?;
        self.state.fenced.push(retired);
        self.state.machine.phase = Phase::Fenced;
        self.state.machine.fence_keys = Some(FenceKeys::Retired);
        self.state.machine.fence_stop = None;
        self.save()?;
        Ok(done)
    }

    fn recover(&mut self, args: InstallArgs, app_origin: Option<String>) -> Result<&'static str> {
        self.check_fences()?;
        let replacing = self.m().phase == Phase::Fenced;
        let ok = replacing || self.m().restore.is_some();
        ok.or_bail("fence the old writer before replacement")?;
        if let Some(origin) = app_origin.as_deref() {
            self.state.settings.validate_app_origin(origin)?;
            let saved = self.state.settings.app_origin.as_deref();
            (saved.is_none_or(|s| s == origin))
                .or_bail("--app-origin does not match the journaled appOrigin")?;
            (saved.is_some() || replacing)
                .or_bail("select --app-origin before a replacement is planned")?;
        }
        if !matches!(self.m().phase, Phase::Installed | Phase::Ready) {
            self.pause_id()?;
        }
        let (rt, v) = (binary(&args.runtime)?, binary(&args.vault)?);
        if replacing {
            let pin = self
                .state
                .fenced
                .last()
                .context("missing fence")?
                .pin
                .clone();
            self.verify_pin(&v, &pin, "local pin no longer matches fenced writer")?;
            self.state.machine = Machine::new(Some(pin))?;
            if self.state.settings.app_origin.is_none() {
                self.state.settings.app_origin = app_origin;
            }
            self.save()?;
        }
        self.install(&rt, &v, args.transfer_source_ipv4)?;
        Ok(
            "Pinned backup restored and verified on a clean replacement. Run start to check readiness.",
        )
    }

    fn activate(&mut self, vault: &Path) -> Result<&'static str> {
        let m = self.m();
        let pin = m.restore.clone();
        let pin = pin.context("activation requires replacement")?;
        (m.phase == Phase::Ready).or_bail("replacement has not passed readiness")?;
        let (id, phase) = (m.id()?.to_owned(), m.activation);
        if phase == Activation::Unrequested {
            let pid = self.pause_id()?.clone();
            let key = m
                .issued_key()
                .map_err(|_| anyhow!("export bindings first"))?;
            self.require_running_sandbox(false, "replacement machine not ready")?;
            let name = self.m().key_name();
            let live = self.boat.has_key(&id, &name, Some(&key.id))?;
            live.or_bail("replacement Worker key is unavailable")?;
            self.health(20)?;
            self.verify_pin(vault, &pin, "local pin no longer matches replacement")?;
            self.state.machine.activation_request = Some(ActivationRequest::new(&id, pid, &pin));
            self.state.machine.activation = Activation::Pending;
            self.save()?;
        } else {
            self.check_fences()?;
            let ok = m.activation_request.is_some();
            ok.or_bail("legacy activation has no pause ID; pause --refresh")?;
        }
        let req = self.m().activation_request.as_ref();
        let req = req.context("missing request")?;
        let same = req.boat_machine_id == id
            && req.generation == pin.generation
            && req.sha256 == pin.sha256;
        same.or_bail("saved activation does not match restore pin")?;
        if phase != Activation::Confirmed {
            let ok = &req.pause_id == self.pause_id()?;
            ok.or_bail("saved activation does not match the recorded pause")?;
        }
        match phase {
            Activation::Unrequested => self.edge().activate(req)?,
            Activation::Pending | Activation::Confirmed => {
                let s = self.edge().status()?;
                if s.paused && phase == Activation::Pending {
                    self.edge().activate(req)?;
                } else if s.active_receipt().as_ref() != Some(req) {
                    bail!("Worker status did not confirm the saved activation");
                }
            }
        }
        if phase != Activation::Confirmed {
            self.state.machine.activation = Activation::Confirmed;
            self.state.maintenance = Maintenance::Unrequested;
            self.save()?;
        }
        Ok("Worker confirmed activation of the restored Home.")
    }
}

fn key_name(incarnation: &str) -> String {
    format!("omb-home-worker-{incarnation}")
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let res = match cli.action {
        Action::Check(a) => return print_report(check::run(cli.state_dir, cli.boat, a)),
        Action::UpgradeImage(a) => return print_report(upgrade::run(cli.state_dir, cli.boat, a)),
        Action::Health { diagnose } => health_check::run(cli.state_dir, cli.boat, diagnose),
        _ => run(cli),
    };
    if let Err(error) = res {
        eprintln!("omb-operator: {error:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn print_report(r: Value) -> ExitCode {
    println!("{r}");
    ExitCode::from(u8::from(r["ok"] != true))
}

fn load_state(path: &Path) -> Result<Option<State>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let state: State = private::read(path)?;
    matches!(state.version, 1 | 2).or_bail("unsupported journal version")?;
    state.machine.validate_renewal(state.version)?;
    let m = &state.machine;
    let fencing = matches!(m.phase, Phase::Fencing | Phase::Fenced);
    let ret = m.fence_keys == Some(FenceKeys::Retired);
    let fk =
        m.fence_keys.is_none() || (fencing && m.issued().is_ok() && (!ret || m.renewal.is_none()));
    fk.or_bail("inconsistent Worker key fencing journal")?;
    let fs = m.fence_stop.is_none() || (m.phase == Phase::Fencing && ret);
    fs.or_bail("inconsistent Worker stop journal")?;
    Ok(Some(state))
}

fn run(cli: Cli) -> Result<()> {
    (cli.state_dir.is_absolute()).or_bail("operator dir must be absolute")?;
    private::directory(&cli.state_dir)?;
    let _lock = private::lock(&cli.state_dir)?;
    let path = cli.state_dir.join("state.json");
    let state = load_state(&path)?;
    if let Action::Init { config, vault } = &cli.action {
        let settings: Settings = private::read(config)?;
        settings.validate()?;
        let program = binary(vault)?;
        if let Some(s) = state {
            let ok =
                s.settings == settings && s.machine.phase == Phase::Planned && s.fenced.is_empty();
            ok.or_bail("directory already belongs to a configured Home")?;
        } else {
            let mut entries = fs::read_dir(&cli.state_dir)?;
            let empty = entries.all(|e| e.is_ok_and(|e| e.file_name() == "operator.lock"));
            empty.or_bail("initialize in an empty operator directory")?;
            let home = Home {
                id: uuid()?,
                bootstrap: token()?,
                owner_key: token()?,
                export_key: token()?,
            };
            let s = State {
                version: 1,
                settings,
                home,
                machine: Machine::new(None)?,
                maintenance: Maintenance::Unrequested,
                fenced: Vec::new(),
            };
            private::write(&path, &s)?;
        }
        Vault(&program, &cli.state_dir).init()?;
        println!("Private operator state initialized.");
        return Ok(());
    }

    let state = state.context("initialize the operator directory first")?;
    state.settings.validate()?;
    let mut op = Operator {
        dir: cli.state_dir,
        boat: Boat::open(cli.boat)?,
        state,
    };
    let msg: String = match cli.action {
        Action::Install(a) => {
            (op.m().restore.is_none()).or_bail("use recover for a replacement installation")?;
            op.install(&binary(&a.runtime)?, &binary(&a.vault)?, a.transfer_source_ipv4)?;
            "Home installed. Run start to verify private app readiness.".into()
        }
        Action::ConfirmRuntime(a) => op.confirm_runtime(a)?.into(),
        Action::Start => op.start()?.into(),
        Action::Bindings(a) => op.bindings(a)?.into(),
        Action::Pause { refresh, reconcile } => {
            if reconcile {
                op.reconcile_pause()?;
                "Worker confirmed rollback of the recorded pause on the same sandbox.".into()
            } else {
                op.pause(refresh)?;
                "Worker confirmed its control loop is paused.".into()
            }
        }
        Action::RenewKey { action } => op.renew_key(action)?.into(),
        Action::Export(VaultArg { vault }) => {
            let g = op.vault(&binary(&vault)?).export(&op.edge())?.generation;
            format!("Independent backup generation {g} verified and pinned.")
        }
        Action::Fence { loss_proof, vault } => {
            let proof = loss_proof.as_deref().map(private::read).transpose()?;
            op.fence(&binary(&vault)?, proof)?.into()
        }
        Action::Recover { install: i, app_origin: o } => op.recover(i, o)?.into(),
        Action::Activate(VaultArg { vault }) => op.activate(&binary(&vault)?)?.into(),
        Action::Status => json!({"phase": op.m().phase, "replacement": op.m().restore.is_some(), "retiredWriters": op.state.fenced.len(), "keyRenewal": op.m().renewal.as_ref().map(|r| r.phase)}).to_string(),
        _ => unreachable!(),
    };
    println!("{msg}");
    Ok(())
}
