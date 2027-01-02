use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{ActivationRequest, Ensure, Operator, Pin, RUNTIME, health_check, private};

const STOCK: &str = "ghcr.io/milind-soni/openmausbot-cloud-home";
const DOCKER: &str =
    "docker --config /home/user/omb/runtime-state/docker-cli --host unix:///var/run/docker.sock";

#[derive(Args)]
pub struct UpgradeArgs {
    #[arg(long, allow_hyphen_values = true)]
    image: String,
    #[arg(long)]
    vault: PathBuf,
    #[arg(long)]
    confirm_upgrade: bool,
}

fn pinned(img: &str) -> bool {
    img.strip_prefix(STOCK)
        .and_then(|s| s.strip_prefix("@sha256:"))
        .is_some_and(private::hex_digest)
}

fn valid(img: &str) -> bool {
    let ch = |c: u8| c.is_ascii_alphanumeric() || b"_.-".contains(&c);
    let ok =
        |t: &str| (1..=128).contains(&t.len()) && !t.starts_with(['-', '.']) && t.bytes().all(ch);
    let tag = img.strip_prefix(STOCK).and_then(|s| s.strip_prefix(':'));
    pinned(img) || tag.is_some_and(ok)
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Image {
    image: String,
    sandbox: bool,
    files_mount: bool,
    #[serde(default)]
    data_mount: bool,
}

pub fn run(dir: PathBuf, boat: Option<PathBuf>, a: UpgradeArgs) -> Value {
    let mut r =
        json!({"v":1,"ok":false,"stage":"validate","rollback":"not_attempted","paused":null});
    if !valid(&a.image) {
        return r;
    }
    if !a.confirm_upgrade {
        return json!({"v":1,"ok":true,"dryRun":true,"steps":["preflight","pull_and_pin","pause","export","capture_and_verify","switch","verify_or_rollback","activate_and_reconcile"]});
    }
    r["stage"] = json!("preflight");
    let Some((mut op, _lock)) = health_check::open(dir, boat, 450)
        .ok()
        .filter(|(o, _)| o.valid_config())
    else {
        return r;
    };
    let result = op.upgrade(&a.image, &a.vault, &mut r);
    if let Ok(s) = op.edge().status() {
        let m_ok = op.m().id().is_ok_and(|id| s.matches_machine(id));
        let pid = op.pause_id().ok();
        r["paused"] = json!(s.paused);
        r["machineMatches"] = json!(m_ok);
        r["pauseMatches"] = json!(pid.is_some_and(|p| s.matches_pause(p)));
    }
    r["ok"] = json!(result.is_ok() && r["paused"] == false && r["machineMatches"] == true);
    r
}

impl Operator {
    fn docker(&self, id: &str, args: &[&str]) -> Result<String> {
        let mut a: Vec<_> = DOCKER.split(' ').collect();
        a.extend_from_slice(args);
        self.boat.exec_text(id, &a)
    }

    fn docker_fmt(&self, id: &str, kind: &str, fmt: &str, target: &str) -> Result<String> {
        self.docker(id, &[kind, "inspect", "--format", fmt, target])
    }

    fn image_info(&self, id: &str) -> Result<Image> {
        let raw = self.boat.exec_text(id, &[RUNTIME, "image-info"])?;
        let cur: Image = serde_json::from_str(&raw)?;
        pinned(&cur.image).or_bail("unrecognized image")?;
        let fmt = "{{.Config.Image}} {{.State.Running}} {{.State.Paused}}";
        let live = self.docker_fmt(id, "container", fmt, "omb-boat-runtime-home")?;
        (live.trim() == format!("{} true false", cur.image)).or_bail("unexpected image")?;
        Ok(cur)
    }

    fn check_upgrade(&self, id: &str, pin: Option<&Pin>) -> Result<()> {
        self.require_running_sandbox(true, "Home changed")?;
        self.require_live_binaries(id, self.bins()?)?;
        match pin {
            Some(p) => self.edge().require_paused_head(id, self.pause_id()?, p),
            None => self.edge().require_active_machine(id),
        }
    }

    fn upgrade(&mut self, reference: &str, vault: &Path, r: &mut Value) -> Result<()> {
        let prog = self.trusted_vault(vault)?;
        (self.m().phase == crate::Phase::Ready && !self.m().has_pending_ops())
            .or_bail("pending")?;
        let id = self.active_target()?;
        self.check_upgrade(&id, None)?;
        (self.worker_key_days()? > 0).or_bail("expired key")?;
        let old = self.image_info(&id)?;
        (self.m().image.as_ref().is_none_or(|i| *i == old.image)).or_bail("unexpected image")?;
        let ok = health_check::inspect(self, false, None).is_ok_and(|x| x.healthy(old.sandbox));
        ok.or_bail("Home unhealthy")?;
        self.health(20)?;
        self.vault(&prog).export(&self.edge())?;
        self.docker_fmt(&id, "image", "{{.Id}}", &old.image)?;
        r["stage"] = json!("pull");
        self.docker(&id, &["pull", "--quiet", reference])?;
        let raw = self.docker_fmt(&id, "image", "{{index .RepoDigests 0}}", reference)?;
        let image = raw.trim().to_owned();
        (pinned(&image) && (!pinned(reference) || image == reference)).or_bail("invalid digest")?;
        self.docker_fmt(&id, "image", "{{.Id}}", &image)?;
        self.check_upgrade(&id, None)?;
        (self.image_info(&id)? == old).or_bail("Home changed during pull")?;
        if image == old.image {
            r["stage"] = json!("already_current");
            return Ok(());
        }
        let new = Image { image, ..old };
        r["stage"] = json!("pause");
        self.pause(true)?;
        r["stage"] = json!("export");
        let pin = self.vault(&prog).export(&self.edge())?;
        self.check_upgrade(&id, Some(&pin))?;
        r["workerGeneration"] = json!(pin.generation);
        r["stage"] = json!("capture");
        r["backupGeneration"] = json!(self.capture_upgrade(&prog, &pin)?);
        self.check_upgrade(&id, Some(&pin))?;
        (self.image_info(&id)? == old).or_bail("Home changed before switch")?;
        r["stage"] = json!("switch");
        if self.switch(&id, &pin, [&old, &new], Some(r)).is_err() {
            let failed = r["stage"].clone();
            r["rollback"] = json!("unconfirmed");
            self.switch(&id, &pin, [&old, &new], None)?;
            r["rollback"] = json!("verified");
            r["stage"] = json!("rollback_activation");
            self.reactivate(&id, &pin)?;
            r["stage"] = failed;
            bail!("image upgrade rolled back");
        }
        r["stage"] = json!("activate");
        self.reactivate(&id, &pin)?;
        r["stage"] = json!("complete");
        Ok(())
    }

    fn switch(
        &mut self,
        id: &str,
        pin: &Pin,
        [old, new]: [&Image; 2],
        r: Option<&mut Value>,
    ) -> Result<()> {
        self.check_upgrade(id, Some(pin))?;
        let (cmd, exp) = if r.is_some() {
            ("switch-image", new)
        } else {
            ("rollback-image", old)
        };
        self.boat
            .exec(id, &[RUNTIME, cmd, &old.image, &new.image])?;
        self.check_upgrade(id, Some(pin))?;
        self.boat.start_runtime(id, RUNTIME)?;
        if let Some(r) = r {
            r["stage"] = json!("verify");
        }
        self.await_health()?;
        (self.image_info(id)? == *exp).or_bail("image readback failed")?;
        for (on, kind) in [(exp.files_mount, "files"), (exp.data_mount, "data")] {
            if on {
                self.sudo(id, &format!("/usr/local/libexec/omb-{kind}-check"))?;
            }
        }
        let ok =
            health_check::inspect(self, false, Some(pin)).is_ok_and(|x| x.healthy(exp.sandbox));
        ok.or_bail("Home verification failed")?;
        self.commit(|s| s.machine.image = Some(exp.image.clone()))
    }

    fn reactivate(&mut self, id: &str, pin: &Pin) -> Result<()> {
        self.check_upgrade(id, Some(pin))?;
        let req = ActivationRequest::new(id, self.pause_id()?.clone(), pin);
        let _ = self.edge().activate(&req);
        let ok = self.edge().status()?.active_receipt().as_ref() == Some(&req);
        ok.or_bail("unconfirmed")?;
        self.reconcile_pause()
    }
}
