use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Activation, ActivationRequest, ActivationStatus, Operator, Pin, RUNTIME, health_check, private,
};

const STOCK: &str = "ghcr.io/milind-soni/openmausbot-cloud-home";

fn pinned(image: &str) -> bool {
    image
        .strip_prefix(STOCK)
        .and_then(|s| s.strip_prefix("@sha256:"))
        .is_some_and(private::hex_digest)
}

fn valid(image: &str) -> bool {
    pinned(image)
        || image
            .strip_prefix(STOCK)
            .and_then(|s| s.strip_prefix(':'))
            .is_some_and(|tag| {
                (1..=128).contains(&tag.len())
                    && !tag.starts_with(['-', '.'])
                    && tag
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            })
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

pub fn run(dir: PathBuf, boat: Option<PathBuf>, image: &str, vault: &Path, confirm: bool) -> Value {
    let mut report =
        json!({"v":1,"ok":false,"stage":"validate","rollback":"not_attempted","paused":null});
    if !valid(image) {
        return report;
    }
    if !confirm {
        return json!({"v":1,"ok":true,"dryRun":true,"steps":["preflight","pull_and_pin","pause","export","capture_and_verify","switch","verify_or_rollback","activate_and_reconcile"]});
    }
    report["stage"] = json!("preflight");
    let Ok((mut operator, _lock)) = health_check::open(dir, boat) else {
        return report;
    };
    operator.boat = operator.boat.with_timeout(Duration::from_secs(450));
    if operator.state.settings.validate().is_err()
        || !crate::http::credential(&operator.state.home.export_key)
    {
        return report;
    }
    let result = operator.upgrade(image, vault, &mut report);
    if let Ok(status) = operator.edge().status::<Value>() {
        report["paused"] = json!(status["paused"].as_bool());
        report["machineMatches"] = json!(
            operator
                .machine()
                .id()
                .is_ok_and(|id| status["boatMachineId"] == id)
        );
        report["pauseMatches"] = json!(
            operator
                .state
                .maintenance
                .pause_id()
                .is_ok_and(|pause| status["pauseId"] == json!(pause))
        );
    }
    report["ok"] =
        json!(result.is_ok() && report["paused"] == false && report["machineMatches"] == true);
    report
}

impl Operator {
    fn docker(&self, id: &str, args: &[&str]) -> Result<String> {
        let mut argv = vec![
            "docker",
            "--config",
            "/home/user/omb/runtime-state/docker-cli",
            "--host",
            "unix:///var/run/docker.sock",
        ];
        argv.extend_from_slice(args);
        self.boat.exec_text(id, &argv)
    }

    fn image_info(&self, id: &str) -> Result<Image> {
        let current: Image =
            serde_json::from_str(&self.boat.exec_text(id, &[RUNTIME, "image-info"])?)?;
        ensure!(pinned(&current.image), "unrecognized image");
        let live = self.docker(
            id,
            &[
                "container",
                "inspect",
                "--format",
                "{{.Config.Image}} {{.State.Running}} {{.State.Paused}}",
                "omb-boat-runtime-home",
            ],
        )?;
        ensure!(
            live.trim() == format!("{} true false", current.image),
            "unexpected running image"
        );
        Ok(current)
    }

    fn require_upgrade_target(&self, id: &str, pin: Option<&Pin>) -> Result<()> {
        self.check_fences()?;
        let sandbox = self.observed()?;
        ensure!(
            sandbox.running()
                && self
                    .machine()
                    .host
                    .as_ref()
                    .is_some_and(|host| sandbox.matches_runtime_origin(&host.origin)),
            "Home changed"
        );
        self.boat.require_network(id)?;
        self.require_live_binaries(
            id,
            self.machine()
                .binaries
                .as_ref()
                .context("missing receipt")?,
        )?;
        if let Some(pin) = pin {
            self.edge()
                .require_paused_head(id, self.state.maintenance.pause_id()?, pin)
        } else {
            self.edge().require_active_machine(id)
        }
    }

    fn upgrade(&mut self, reference: &str, vault: &Path, report: &mut Value) -> Result<()> {
        let program = self.trusted_vault(vault)?;
        let machine = self.machine();
        ensure!(
            machine.phase == crate::Phase::Ready
                && !machine.resume_pending
                && machine.transfer.is_none()
                && machine.renewal.is_none()
                && machine.activation != Activation::Pending
                && machine.fence_keys.is_none()
                && machine.fence_stop.is_none(),
            "pending maintenance"
        );
        let id = self.active_target()?;
        self.require_upgrade_target(&id, None)?;
        ensure!(self.worker_key_days()? > 0, "expired key");
        let old = self.image_info(&id)?;
        ensure!(
            machine
                .image
                .as_ref()
                .is_none_or(|image| *image == old.image),
            "unexpected image"
        );
        ensure!(
            health_check::inspect(self, false, None).is_ok_and(|r| r.healthy(old.sandbox)),
            "Home unhealthy"
        );
        self.health(20)?;
        // Generation zero cannot be reactivated. Establish and verify the fallback before pausing.
        self.vault(&program).export(&self.edge())?;
        self.docker(
            &id,
            &["image", "inspect", "--format", "{{.Id}}", &old.image],
        )?;
        report["stage"] = json!("pull");
        self.docker(&id, &["pull", "--quiet", reference])?;
        let image = self
            .docker(
                &id,
                &[
                    "image",
                    "inspect",
                    "--format",
                    "{{index .RepoDigests 0}}",
                    reference,
                ],
            )?
            .trim()
            .to_owned();
        ensure!(
            pinned(&image) && (!pinned(reference) || image == reference),
            "invalid digest"
        );
        self.docker(&id, &["image", "inspect", "--format", "{{.Id}}", &image])?;
        self.require_upgrade_target(&id, None)?;
        ensure!(self.image_info(&id)? == old, "Home changed during pull");
        if image == old.image {
            report["stage"] = json!("already_current");
            return Ok(());
        }
        let new = Image { image, ..old };
        report["stage"] = json!("pause");
        self.pause(true)?;
        report["stage"] = json!("export");
        let pin = self.vault(&program).export(&self.edge())?;
        self.require_upgrade_target(&id, Some(&pin))?;
        report["workerGeneration"] = json!(pin.generation);
        report["stage"] = json!("capture");
        report["backupGeneration"] = json!(self.capture_upgrade(&program, &pin)?);
        self.require_upgrade_target(&id, Some(&pin))?;
        ensure!(self.image_info(&id)? == old, "Home changed before switch");
        report["stage"] = json!("switch");
        if self
            .switch_image(&id, &pin, &old, &new, false, report)
            .is_err()
        {
            let failed = report["stage"].clone();
            report["rollback"] = json!("unconfirmed");
            self.switch_image(&id, &pin, &old, &new, true, report)?;
            report["rollback"] = json!("verified");
            report["stage"] = json!("rollback_activation");
            self.reactivate(&id, &pin)?;
            report["stage"] = failed;
            anyhow::bail!("image upgrade rolled back")
        }
        report["stage"] = json!("activate");
        self.reactivate(&id, &pin)?;
        report["stage"] = json!("complete");
        Ok(())
    }

    fn switch_image(
        &mut self,
        id: &str,
        pin: &Pin,
        old: &Image,
        new: &Image,
        rollback: bool,
        report: &mut Value,
    ) -> Result<()> {
        self.require_upgrade_target(id, Some(pin))?;
        let (command, expected) = if rollback {
            ("rollback-image", old)
        } else {
            ("switch-image", new)
        };
        self.boat
            .exec(id, &[RUNTIME, command, &old.image, &new.image])?;
        self.require_upgrade_target(id, Some(pin))?;
        self.boat.start_runtime(id, RUNTIME)?;
        if !rollback {
            report["stage"] = json!("verify");
        }
        self.await_health()?;
        ensure!(self.image_info(id)? == *expected, "image readback failed");
        if expected.files_mount {
            self.boat
                .exec(id, &["sudo", "-n", "/usr/local/libexec/omb-files-check"])?;
        }
        if expected.data_mount {
            self.boat
                .exec(id, &["sudo", "-n", "/usr/local/libexec/omb-data-check"])?;
        }
        ensure!(
            health_check::inspect(self, false, Some(pin))
                .is_ok_and(|r| r.healthy(expected.sandbox)),
            "Home verification failed"
        );
        self.state.machine.image = Some(expected.image.clone());
        self.save()
    }

    fn reactivate(&mut self, id: &str, pin: &Pin) -> Result<()> {
        self.require_upgrade_target(id, Some(pin))?;
        let request = ActivationRequest {
            generation: pin.generation,
            sha256: pin.sha256.clone(),
            boat_machine_id: id.to_owned(),
            pause_id: self.state.maintenance.pause_id()?.clone(),
        };
        // A lost HTTP reply does not authorize another switch or a new pause.
        let _ = self.edge().activate(&request);
        ensure!(
            matches!(
                self.edge().activation_status(&request)?,
                ActivationStatus::Committed
            ),
            "activation unconfirmed"
        );
        self.reconcile_pause()
    }
}
