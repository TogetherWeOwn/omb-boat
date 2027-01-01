use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Operator, WorkerKey, binary, health_check, http, runtime_switch};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Wake {
    woke_at: u64,
    received_at: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Worker {
    #[serde(skip_serializing)]
    boat_machine_id: String,
    paused: bool,
    generation: u64,
    resume_requests: u64,
    resume_accepted: u64,
    stop_requests: u64,
    last_home_wake: Option<Wake>,
    last_external_wake: Option<u64>,
}

impl Operator {
    pub fn worker_key_days(&self) -> Result<i64> {
        let machine = self.machine();
        let WorkerKey::Issued { key, .. } = &machine.worker_key else {
            anyhow::bail!("no Worker key")
        };
        self.boat.key_days(machine.id()?, &machine.key_name(), key)
    }

    pub fn trusted_vault(&self, path: &Path) -> Result<PathBuf> {
        let program = binary(path)?;
        let recorded = self
            .machine()
            .binaries
            .as_ref()
            .context("missing binary receipt")?;
        ensure!(
            runtime_switch::executable_digest(&program)? == recorded.vault_sha256,
            "Vault mismatch"
        );
        Ok(program)
    }
}

pub fn run(dir: PathBuf, boat: Option<PathBuf>, vault: Option<&Path>, threshold: u64) -> Value {
    let (operator, _lock) = match health_check::open(dir, boat) {
        Ok(open) => open,
        Err(status) => return json!({"v":1,"ok":false,"errors":[status],"warnings":[]}),
    };
    let machine = operator.machine();
    if operator.state.settings.validate().is_err()
        || !http::credential(&operator.state.home.export_key)
        || machine.id().is_err()
    {
        return json!({"v":1,"ok":false,"errors":["invalid_state"],"warnings":[]});
    }
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut report = json!({"v":1,"home":{"status":"unavailable"}});
    let worker = operator.edge().status::<Worker>();
    let bound = match &worker {
        Ok(status) => {
            let matches = Some(&status.boat_machine_id) == machine.id.as_ref();
            report["worker"] = json!(status);
            report["worker"]["reachable"] = json!(true);
            report["worker"]["machineMatches"] = json!(matches);
            if !matches {
                errors.push("worker_mismatch");
            }
            if status.paused {
                warnings.push("worker_paused");
            }
            matches
        }
        Err(_) => {
            report["worker"] = json!({"reachable":false});
            errors.push("worker_unavailable");
            false
        }
    };
    if let Ok(sandbox) = operator.observed() {
        let network = operator.boat.require_network(&sandbox.id).is_ok();
        let state = match sandbox.state.as_str() {
            state @ ("idle" | "ready" | "running" | "stopped" | "archived" | "starting"
            | "stopping" | "error") => state,
            _ => "unknown",
        };
        report["boat"] = json!({"state":state,"networkVerified":network});
        if !network {
            errors.push("boat_network");
        }
        if !machine
            .host
            .as_ref()
            .is_some_and(|host| sandbox.matches_runtime_origin(&host.origin))
        {
            errors.push("origin_mismatch");
        } else if matches!(state, "archived" | "stopped") {
            report["home"] = json!({"status":"asleep"});
        } else if !sandbox.running() {
            errors.push("boat_unavailable");
        } else if network && bound && worker.as_ref().is_ok_and(|w| !w.paused) {
            match health_check::inspect(&operator, false, None) {
                Ok(reports) => {
                    report["home"] = reports.monitor();
                    if !reports.healthy(true) {
                        errors.push("home_health_or_isolation");
                    }
                }
                Err(status) => {
                    report["home"] = json!({"status":status});
                    errors.push("home_unavailable");
                }
            }
        }
    } else {
        report["boat"] = json!({"state":"unavailable"});
        errors.push("boat_lookup");
    }
    if !matches!(
        operator.state.maintenance,
        crate::Maintenance::Unrequested | crate::Maintenance::Resumed(_)
    ) || machine.phase != crate::Phase::Ready
        || machine.activation == crate::Activation::Pending
        || (machine.restore.is_some()
            && machine.activation != crate::Activation::Confirmed
            && !matches!(operator.state.maintenance, crate::Maintenance::Resumed(_)))
        || machine.renewal.is_some()
        || machine.resume_pending
        || machine.transfer.is_some()
    {
        warnings.push("maintenance");
    }
    report["key"] = match operator.worker_key_days() {
        Ok(days) => {
            let status = if days <= 0 {
                errors.push("expired");
                "expired"
            } else if days as u64 <= threshold {
                warnings.push("expiring_soon");
                "expiring_soon"
            } else {
                "ok"
            };
            json!({"daysRemaining":days,"status":status})
        }
        Err(_) => {
            errors.push("key_unavailable");
            json!({"status":"unavailable"})
        }
    };
    if let Some(path) = vault {
        report["backup"] = match operator.trusted_vault(path).and_then(|program| {
            ensure!(bound, "unexpected Worker");
            operator.vault(&program).audit(&operator.edge())
        }) {
            Ok((pin, current)) if worker.is_ok_and(|w| w.generation == pin.generation) => {
                if !current {
                    warnings.push("pin_behind");
                }
                json!({"status":"verified","generation":pin.generation,"localPin":if current {"current"}else{"behind"}})
            }
            _ => {
                errors.push("backup_verification");
                json!({"status":"failed"})
            }
        };
    }
    report["ok"] = json!(warnings.is_empty() && errors.is_empty());
    report["errors"] = json!(errors);
    report["warnings"] = json!(warnings);
    report
}
