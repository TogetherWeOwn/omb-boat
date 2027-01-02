use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use clap::Args;
use serde_json::{Value, json};

use crate::{Ensure, Operator, binary, health_check, runtime_switch};

#[derive(Args)]
pub struct CheckArgs {
    #[arg(long, requires = "vault")]
    verify_backup: bool,
    #[arg(long, requires = "verify_backup")]
    vault: Option<PathBuf>,
    #[arg(long, default_value_t = 7)]
    warn_key_days: u64,
}

impl Operator {
    pub fn worker_key_days(&self) -> Result<i64> {
        let m = self.m();
        let key = m.issued_key().map_err(|_| anyhow!("no Worker key"))?;
        self.boat.key_days(m.id()?, &m.key_name(), key)
    }

    pub fn trusted_vault(&self, path: &Path) -> Result<PathBuf> {
        let prog = binary(path)?;
        let sha = runtime_switch::executable_digest(&prog)?;
        (sha == self.bins()?.vault_sha256).or_bail("Vault mismatch")?;
        Ok(prog)
    }
}

fn flag(list: &mut Vec<&'static str>, on: bool, code: &'static str) {
    if on {
        list.push(code);
    }
}

pub fn run(dir: PathBuf, boat: Option<PathBuf>, a: CheckArgs) -> Value {
    let fail = |e: Value| json!({"v":1,"ok":false,"errors":[e],"warnings":[]});
    let (op, _lock) = match health_check::open(dir, boat, 15) {
        Ok(open) => open,
        Err(status) => return fail(json!(status)),
    };
    let m = op.m();
    if !(op.valid_config() && m.id().is_ok()) {
        return fail(json!("invalid_state"));
    }
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    let mut home = json!({"status":"unavailable"});
    let status = op.edge().status().ok();
    let worker = status.filter(|s| s.has_monitor_fields());
    let (bound, w_json) = match &worker {
        Some(s) => {
            let ok = m.id.as_deref().is_some_and(|id| s.matches_machine(id));
            let mut w = json!(s);
            w["reachable"] = json!(true);
            w["machineMatches"] = json!(ok);
            flag(&mut errors, !ok, "worker_mismatch");
            flag(&mut warnings, s.paused, "worker_paused");
            (ok, w)
        }
        None => {
            errors.push("worker_unavailable");
            (false, json!({"reachable":false}))
        }
    };
    let boat_json = if let Ok(sb) = op.observed() {
        let net = op.boat.require_network(&sb.id).is_ok();
        let mut ks = "idle ready running stopped archived starting stopping error".split(' ');
        let st = ks.find(|&s| s == sb.state).unwrap_or("unknown");
        flag(&mut errors, !net, "boat_network");
        let host = m.host.as_ref();
        if !host.is_some_and(|h| sb.matches_runtime_origin(&h.origin)) {
            errors.push("origin_mismatch");
        } else if matches!(st, "archived" | "stopped") {
            home = json!({"status":"asleep"});
        } else if !sb.running() {
            errors.push("boat_unavailable");
        } else if net && bound && worker.as_ref().is_some_and(|w| !w.paused) {
            match health_check::inspect(&op, false, None) {
                Ok(h) => {
                    home = h.monitor();
                    flag(&mut errors, !h.healthy(true), "home_health_or_isolation");
                }
                Err(s) => {
                    home = json!({"status":s});
                    errors.push("home_unavailable");
                }
            }
        }
        json!({"state":st,"networkVerified":net})
    } else {
        errors.push("boat_lookup");
        json!({"state":"unavailable"})
    };
    flag(&mut warnings, op.in_maintenance(), "maintenance");
    let key = match op.worker_key_days() {
        Ok(d) => {
            let s = match d {
                ..=0 => "expired",
                d if d as u64 <= a.warn_key_days => "expiring_soon",
                _ => "ok",
            };
            flag(&mut errors, s == "expired", "expired");
            flag(&mut warnings, s == "expiring_soon", "expiring_soon");
            json!({"daysRemaining":d,"status":s})
        }
        Err(_) => {
            errors.push("key_unavailable");
            json!({"status":"unavailable"})
        }
    };
    let backup = a.vault.as_deref().map(|path| {
        let audit = op.trusted_vault(path).and_then(|p| {
            bound.or_bail("unexpected Worker")?;
            op.vault(&p).audit(&op.edge())
        });
        match audit {
            Ok((pin, cur)) if worker.is_some_and(|w| w.generation == Some(pin.generation)) => {
                flag(&mut warnings, !cur, "pin_behind");
                let local = if cur { "current" } else { "behind" };
                json!({"status":"verified","generation":pin.generation,"localPin":local})
            }
            _ => {
                errors.push("backup_verification");
                json!({"status":"failed"})
            }
        }
    });
    let ok = warnings.is_empty() && errors.is_empty();
    let mut r = json!({"v":1,"ok":ok,"worker":w_json,"boat":boat_json,"home":home,"key":key,"errors":errors,"warnings":warnings});
    if let Some(b) = backup {
        r["backup"] = b;
    }
    r
}
