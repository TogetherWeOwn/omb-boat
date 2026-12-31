use crate::{Result, app::Http, local::Config};
use rustix::fs::OFlags;
use serde::Deserialize;
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    process::{Command, Stdio},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const MAX_JSON: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Machine {
    Off,
    Ready,
    Transition,
}

pub struct Boat<'a> {
    pub config: &'a Config,
    pub http: &'a Http,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sandbox {
    id: String,
    access: Option<String>,
    labels: std::collections::BTreeMap<String, String>,
}

impl Boat<'_> {
    fn command(&self, arguments: &[&str]) -> Result<serde_json::Value> {
        let mut process = Command::new("/usr/bin/timeout")
            .args(["--kill-after=2s", "12s"])
            .arg(&self.config.boat_cli)
            .args(["--no-update", "--api-url", "https://boat.dev", "--json"])
            .args(arguments)
            .env_remove("BOAT_API_URL")
            .env_remove("BOAT_NO_UPDATE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "could not launch official Boat CLI")?;
        let mut bytes = Vec::new();
        let reply = process
            .stdout
            .take()
            .ok_or("could not read Boat CLI output")?
            .take((MAX_JSON + 1) as u64)
            .read_to_end(&mut bytes);
        if reply.is_err() || bytes.len() > MAX_JSON {
            let _ = process.kill();
        }
        let status = process.wait().map_err(|_| "could not reap Boat CLI")?;
        if !status.success() || reply.is_err() || bytes.len() > MAX_JSON {
            return Err("official Boat read-only command failed or exceeded its limit");
        }
        serde_json::from_slice(&bytes).map_err(|_| "unrecognized Boat CLI JSON")
    }

    pub fn guard(&self) -> Result<()> {
        self.check_hold()?;
        let project = format!("project={}", self.config.boat_project_label);
        let task = format!("task={}", self.config.boat_task_label);
        let value = self.command(&["list", "--all", "--label", &project, "--label", &task])?;
        let sandboxes: Vec<Sandbox> = serde_json::from_value(if value.is_array() {
            value
        } else {
            value["sandboxes"].clone()
        })
        .map_err(|_| "unrecognized labeled Boat sandbox list")?;
        let [sandbox] = sandboxes.as_slice() else {
            return Err("the labels did not resolve to exactly one dedicated Boat sandbox");
        };
        if sandbox.id != self.config.boat_machine_id
            || sandbox
                .access
                .as_deref()
                .is_some_and(|access| access != "owner")
            || sandbox.labels.get("project") != Some(&self.config.boat_project_label)
            || sandbox.labels.get("task") != Some(&self.config.boat_task_label)
        {
            return Err("the labeled Boat sandbox does not match the owned synthetic target");
        }
        Ok(())
    }

    fn check_hold(&self) -> Result<()> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(&self.config.boat_hold_file)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err("could not read the Boat hold list"),
        };
        let mut content = String::new();
        if !file.metadata().is_ok_and(|metadata| metadata.is_file())
            || file
                .take((MAX_JSON + 1) as u64)
                .read_to_string(&mut content)
                .is_err()
            || content.len() > MAX_JSON
        {
            return Err("could not read the Boat hold list");
        }
        if content
            .split_whitespace()
            .any(|entry| entry == self.config.boat_machine_id)
        {
            return Err("a Boat hold covers the dedicated sandbox");
        }
        Ok(())
    }

    fn info(&self) -> Result<serde_json::Value> {
        self.check_hold()?;
        let value = self.command(&["info", &self.config.boat_machine_id])?;
        let sandbox = if value.get("sandbox").is_some() {
            &value["sandbox"]
        } else {
            &value
        };
        if sandbox["id"] != self.config.boat_machine_id
            || sandbox["access"] != "owner"
            || sandbox["labels"]["project"] != self.config.boat_project_label
            || sandbox["labels"]["task"] != self.config.boat_task_label
        {
            return Err("Boat info did not confirm owned machine identity and labels");
        }
        Ok(sandbox.clone())
    }

    pub fn machine(&self) -> Result<Machine> {
        classify_machine(&self.info()?)
    }

    pub fn budget(&self, starts: u64, hours: f64) -> Result<()> {
        let info = self.info()?;
        let multiplier = info["billingMultiplier"]
            .as_f64()
            .filter(|n| *n > 0.0)
            .ok_or("Boat did not report the machine time multiplier")?;
        let limits = self.command(&["limits", "--all"])?;
        if limits["canStart"] != true
            || limits["nextStartDollars"].as_f64() != Some(0.0)
            || !limits["planIncluded"]["vmHoursRemaining"]
                .as_f64()
                .is_some_and(|remaining| remaining >= hours * multiplier)
            || !["minute", "hour", "day"].iter().all(|window| {
                limits["starts"][window]["remaining"]
                    .as_u64()
                    .is_some_and(|left| left >= starts)
            })
        {
            return Err("Boat cannot confirm enough included time and free starts");
        }
        Ok(())
    }

    pub fn periods(&self, since: u64, through: u64) -> Result<Vec<Period>> {
        self.check_hold()?;
        let path = format!(
            "/api/v1/sandboxes/{}/periods?since={}&limit=100",
            self.config.boat_machine_id,
            since.saturating_sub(1000) / 1000
        );
        let reply = self.provider_get(&path)?;
        let ledger: Ledger = reply.json(200, "independent Boat wake ledger unavailable")?;
        let periods = ledger.observed(&self.config.boat_machine_id, since, through)?;
        for period in &periods {
            if let Some(id) = &period.stop_id {
                let path = format!(
                    "/api/v1/sandboxes/{}/stops/{id}",
                    self.config.boat_machine_id
                );
                let reply = self.provider_get(&path)?;
                let stop: StopReply =
                    reply.json(200, "independent Boat stop receipt unavailable")?;
                stop.verify(&self.config.boat_machine_id, id)?;
            }
        }
        Ok(periods)
    }

    fn provider_get(&self, path: &str) -> Result<crate::app::Reply> {
        let authorization = format!("Bearer {}", self.config.boat_read_key);
        self.http.send(
            "https://boat.dev",
            path,
            &[("authorization", &authorization)],
            None,
        )
    }
}

fn classify_machine(info: &serde_json::Value) -> Result<Machine> {
    let stop = &info["stop"];
    match info["state"].as_str() {
        Some("stopped" | "archived") => {
            if info["snapshotAvailable"] != true
                || info.get("archiveAfter") != Some(&serde_json::Value::Null)
                || !info["stoppedAt"]
                    .as_str()
                    .is_some_and(|at| timestamp(at).is_ok())
                || stop["status"] != "completed"
                || (!stop["forced"].is_null() && stop["forced"] != false)
            {
                return Err(
                    "Boat stopped state did not confirm a completed normal stop with a snapshot",
                );
            }
            Ok(Machine::Off)
        }
        Some("ready" | "running" | "idle") => {
            if !info["stoppedAt"].is_null()
                || !info["error"].is_null()
                || (!info["health"].is_null() && info["health"] != "ok")
            {
                return Err("Boat readiness disagrees with the machine's stop or health fields");
            }
            match stop["status"].as_str() {
                Some("pending" | "failing") => Ok(Machine::Transition),
                Some("completed" | "failed" | "superseded") => Ok(Machine::Ready),
                None if stop.is_null() => Ok(Machine::Ready),
                _ => Err("Boat returned an unknown stop operation status"),
            }
        }
        Some(
            "init" | "provisioning" | "provisioned" | "starting" | "cloning" | "archiving"
            | "stopping",
        ) => Ok(Machine::Transition),
        _ => Err("Boat returned an unavailable or unknown machine state"),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    ok: bool,
    #[serde(rename = "type")]
    kind: String,
    sandbox_id: String,
    since: String,
    until: String,
    has_more: bool,
    periods: Vec<Wake>,
}

#[derive(Deserialize)]
struct Wake {
    start: String,
    end: Option<String>,
    first: bool,
    stop: Option<Stop>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stop {
    id: String,
    requested_at: String,
}

#[derive(Deserialize)]
struct StopReply {
    ok: bool,
    #[serde(rename = "type")]
    kind: String,
    id: String,
    stop: StopStatus,
}

#[derive(Deserialize)]
struct StopStatus {
    id: String,
    status: String,
    #[serde(default)]
    forced: bool,
}

impl StopReply {
    fn verify(&self, machine: &str, stop: &str) -> Result<()> {
        if !self.ok
            || self.kind != "stop.status"
            || self.id != machine
            || self.stop.id != stop
            || self.stop.status != "completed"
            || self.stop.forced
        {
            return Err("Boat did not confirm a completed normal stop of the exact machine");
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Period {
    pub start: u64,
    pub end: Option<u64>,
    pub first: bool,
    pub stop_id: Option<String>,
}

fn timestamp(value: &str) -> Result<u64> {
    let time =
        OffsetDateTime::parse(value, &Rfc3339).map_err(|_| "invalid Boat wake ledger timestamp")?;
    (time.unix_timestamp_nanos() / 1_000_000)
        .try_into()
        .map_err(|_| "invalid Boat wake ledger timestamp")
}

impl Ledger {
    fn observed(self, machine: &str, since: u64, through: u64) -> Result<Vec<Period>> {
        let until = timestamp(&self.until)?;
        if !self.ok
            || self.kind != "sandbox.periods"
            || self.sandbox_id != machine
            || self.has_more
            || timestamp(&self.since)? > since
            || until < through
        {
            return Err("Boat wake ledger did not cover the exact machine and interval");
        }
        let mut periods = Vec::new();
        for wake in self.periods {
            let start = timestamp(&wake.start)?;
            let end = wake.end.as_deref().map(timestamp).transpose()?;
            if start > until || end.is_some_and(|end| end <= start) {
                return Err("inconsistent Boat wake period");
            }
            if start < since {
                continue;
            }
            let stop_id = if let Some(stop) = wake.stop {
                let at = timestamp(&stop.requested_at)?;
                if !stop.id.strip_prefix("stop_").is_some_and(|id| {
                    id.len() == 32
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                }) || at < start
                    || !end.is_some_and(|end| at <= end)
                {
                    return Err("inconsistent Boat stop record");
                }
                Some(stop.id)
            } else {
                None
            };
            periods.push(Period {
                start,
                end,
                first: wake.first,
                stop_id,
            });
        }
        periods.sort_unstable_by_key(|period| period.start);
        if periods
            .windows(2)
            .any(|pair| !pair[0].end.is_some_and(|end| end < pair[1].start))
        {
            return Err("Boat wake ledger contains duplicate or overlapping periods");
        }
        Ok(periods)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MACHINE: &str = "bx_23456789";
    const START: u64 = 1_767_225_600_000;

    fn start() -> serde_json::Value {
        json!({
            "ok":true,"type":"sandbox.periods","sandboxId":MACHINE,"hasMore":false,
            "since":"2025-12-31T23:59:59Z","until":"2026-01-01T00:02:00Z",
            "periods":[
                {"start":"2026-01-01T00:01:00Z","end":null,"first":false,"stop":null},
                {"start":"2026-01-01T00:00:00Z","end":"2026-01-01T00:00:20Z",
                 "first":false,"stop":{"id":"stop_0123456789abcdef0123456789abcdef",
                 "requestedAt":"2026-01-01T00:00:10Z"}},
                {"start":"2025-12-31T23:50:00Z","end":"2025-12-31T23:59:59Z",
                 "first":true,"stop":null}
            ],
        })
    }

    fn observed(raw: serde_json::Value) -> Result<Vec<Period>> {
        serde_json::from_value::<Ledger>(raw)
            .unwrap()
            .observed(MACHINE, START, START + 90_000)
    }

    fn completed_stop() -> serde_json::Value {
        json!({
            "state": "stopped",
            "stop": {"status": "completed"},
            "snapshotAvailable": true,
            "stoppedAt": "2026-01-01T00:00:20Z",
            "team": null,
            "access": "owner",
            "archiveAfter": null
        })
    }

    #[test]
    fn recognizes_a_completed_stop_from_official_cli_1_0_210() {
        let mut info = completed_stop();
        for state in ["stopped", "archived"] {
            info["state"] = json!(state);
            assert_eq!(classify_machine(&info), Ok(Machine::Off));
        }
    }

    #[test]
    fn rejects_off_labels_that_disagree_with_stop_evidence() {
        for (path, value) in [
            ("/snapshotAvailable", json!(false)),
            ("/stoppedAt", json!(null)),
            ("/stoppedAt", json!("not a timestamp")),
            ("/stop/status", json!("pending")),
            ("/stop/status", json!("failing")),
            ("/stop/status", json!("failed")),
            ("/stop/status", json!("superseded")),
            ("/stop", json!(null)),
            ("/archiveAfter", json!("2026-01-01T00:01:00Z")),
        ] {
            let mut info = completed_stop();
            *info.pointer_mut(path).unwrap() = value;
            assert!(classify_machine(&info).is_err(), "{path}");
        }
        let mut info = completed_stop();
        info["stop"]["forced"] = json!(true);
        assert!(classify_machine(&info).is_err());
    }

    #[test]
    fn waits_for_cli_and_api_transitions_and_refuses_unknown_states() {
        for state in [
            "init",
            "provisioning",
            "provisioned",
            "starting",
            "cloning",
            "archiving",
            "stopping",
        ] {
            assert_eq!(
                classify_machine(&json!({"state": state})),
                Ok(Machine::Transition)
            );
        }
        for state in ["error", "cancelled", "unknown"] {
            assert!(classify_machine(&json!({"state": state})).is_err());
        }
    }

    #[test]
    fn readiness_requires_a_usable_state_with_no_current_stop_or_health_conflict() {
        let mut info = json!({
            "state": "ready", "stoppedAt": null, "health": "ok",
            "snapshotAvailable": false, "hydrated": false,
            "stop": null, "error": null
        });
        for state in ["ready", "running", "idle"] {
            info["state"] = json!(state);
            assert_eq!(classify_machine(&info), Ok(Machine::Ready));
        }
        for status in ["completed", "superseded", "failed"] {
            info["stop"] = json!({"status": status});
            assert_eq!(classify_machine(&info), Ok(Machine::Ready));
        }
        for status in ["pending", "failing"] {
            info["stop"] = json!({"status": status});
            assert_eq!(classify_machine(&info), Ok(Machine::Transition));
        }
        for (field, value) in [
            ("stoppedAt", json!("2026-01-01T00:00:20Z")),
            ("health", json!("degraded")),
            ("error", json!("unavailable")),
            ("stop", json!({"status": "unknown"})),
        ] {
            let mut contradictory = info.clone();
            contradictory[field] = value;
            assert!(classify_machine(&contradictory).is_err(), "{field}");
        }
    }

    #[test]
    fn exact_machine_wake_ledger_excludes_the_original_creation() {
        let periods = observed(start()).unwrap();
        assert_eq!(periods.len(), 2);
        assert_eq!(periods[0].start, START);
        assert_eq!(periods[0].end, Some(START + 20_000));
        assert_eq!(periods[1].start, START + 60_000);
        assert!(periods[0].stop_id.is_some());
        assert!(periods[1].stop_id.is_none());
    }

    #[test]
    fn refuses_incomplete_mislabeled_or_contradictory_boat_observations() {
        for (path, value) in [
            ("/sandboxId", json!("bx_abcdefgh")),
            ("/hasMore", json!(true)),
            ("/until", json!("2026-01-01T00:01:00Z")),
            ("/periods/1/end", json!("2026-01-01T00:01:10Z")),
            ("/periods/1/stop/requestedAt", json!("2026-01-01T00:00:42Z")),
            ("/periods/1/stop/id", json!("../wrong")),
        ] {
            let mut raw = start();
            *raw.pointer_mut(path).unwrap() = value;
            assert!(observed(raw).is_err());
        }
    }

    #[test]
    fn normal_stop_requires_matched_completed_provider_receipt() {
        let receipt = json!({
            "ok":true,"type":"stop.status","id":MACHINE,
            "stop":{"id":"stop_fixture","status":"completed","forced":false}
        });
        let verify = |value| {
            serde_json::from_value::<StopReply>(value)
                .unwrap()
                .verify(MACHINE, "stop_fixture")
        };
        assert_eq!(verify(receipt.clone()), Ok(()));
        for (path, value) in [
            ("/stop/id", json!("stop_other")),
            ("/stop/status", json!("superseded")),
            ("/stop/forced", json!(true)),
        ] {
            let mut rejected = receipt.clone();
            *rejected.pointer_mut(path).unwrap() = value;
            assert!(verify(rejected).is_err());
        }
    }
}
