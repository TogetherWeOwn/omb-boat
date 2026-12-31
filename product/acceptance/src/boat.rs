use crate::{Result, app::Http, local::Config};
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const MAX_JSON: usize = 512 * 1024;
const MIN_INCLUDED_SECONDS: u32 = 35 * 60;
const MIN_INCLUDED_STARTS: u64 = 3;
const MAX_QUOTE_AGE: Duration = Duration::from_secs(10);
const MAX_METER_LEAD_MS: u64 = 250;

#[derive(Debug, Eq, PartialEq)]
pub enum Machine {
    Off(Stopped),
    Ready,
    Transition,
}

#[derive(Clone, Copy)]
pub enum BudgetStage {
    ColdStart,
    ReadySession,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Stopped {
    pub id: String,
    pub at: u64,
}

pub struct Boat<'a> {
    pub config: &'a Config,
    pub http: &'a Http,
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
        let reply: Value =
            serde_json::from_slice(&bytes).map_err(|_| "unrecognized Boat CLI JSON")?;
        if reply.get("ok").is_some_and(|ok| ok != true) {
            return Err("official Boat read-only command was refused");
        }
        Ok(reply)
    }

    pub fn guard(&self) -> Result<()> {
        self.check_hold()?;
        let project = format!("project={}", self.config.boat_project_label);
        let task = format!("task={}", self.config.boat_task_label);
        let incarnation = format!("omb-incarnation={}", self.config.boat_incarnation_label);
        let reply = self.command(&[
            "list",
            "--all",
            "--label",
            &project,
            "--label",
            &task,
            "--label",
            &incarnation,
        ])?;
        let rows = reply
            .as_array()
            .or_else(|| reply["sandboxes"].as_array())
            .ok_or("unrecognized labeled Boat sandbox list")?;
        let [sandbox] = rows.as_slice() else {
            return Err("the labels did not resolve to exactly one dedicated Boat incarnation");
        };
        confirm_target(sandbox, self.config)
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
        confirm_target(sandbox, self.config)?;
        Ok(sandbox.clone())
    }

    pub fn machine(&self) -> Result<Machine> {
        classify_machine(&self.info()?)
    }

    pub fn budget(&self, stage: BudgetStage, seconds: u32) -> Result<()> {
        let info = self.info()?;
        if !matches!(
            (stage, classify_machine(&info)?),
            (BudgetStage::ColdStart, Machine::Off(_)) | (BudgetStage::ReadySession, Machine::Ready)
        ) {
            return Err("Boat state did not match the admission stage");
        }
        let multiplier = info["billingMultiplier"]
            .as_f64()
            .filter(|n| *n > 0.0)
            .ok_or("Boat did not report the machine time multiplier")?;
        let requested = Instant::now();
        let limits = self.command(&["limits", "--all"])?;
        if !included_quote(
            &limits,
            OffsetDateTime::now_utc(),
            requested.elapsed(),
            stage,
            seconds,
            multiplier,
        ) {
            return Err(
                "Boat cannot confirm a fresh included personal capacity with three starts per rolling window and enough current-period runtime",
            );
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
        ledger.observed(&self.config.boat_machine_id, since, through)
    }

    pub fn stop_receipt(&self, id: &str) -> Result<StopReceipt> {
        self.check_hold()?;
        if !valid_stop_id(id) {
            return Err("invalid Boat stop identity");
        }
        let path = format!(
            "/api/v1/sandboxes/{}/stops/{id}",
            self.config.boat_machine_id
        );
        let reply = self.provider_get(&path)?;
        let stop: StopReply = reply.json(200, "independent Boat stop receipt unavailable")?;
        stop.verify(&self.config.boat_machine_id, id)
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

fn included_quote(
    limits: &Value,
    now: OffsetDateTime,
    quote_age: Duration,
    stage: BudgetStage,
    seconds: u32,
    multiplier: f64,
) -> bool {
    let seconds = seconds.max(MIN_INCLUDED_SECONDS);
    let plan = &limits["planIncluded"];
    let allowance = plan["vmHours"].as_f64();
    let period_end = plan["periodEnd"]
        .as_str()
        .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok());
    let slots = limits["activeSandboxes"]
        .as_u64()
        .zip(limits["maxActiveSandboxes"].as_u64());
    let ready_at_capacity = matches!(stage, BudgetStage::ReadySession)
        && slots.is_some_and(|(active, maximum)| active > 0 && active == maximum);
    let admitted = if ready_at_capacity {
        limits["canStart"].is_boolean()
    } else {
        limits["canStart"] == true
            && slots.is_some_and(|(active, maximum)| {
                active < maximum && (matches!(stage, BudgetStage::ColdStart) || active > 0)
            })
    };
    let next_price = limits.get("nextStartDollars");
    let unpaid = next_price.and_then(Value::as_f64) == Some(0.0)
        || (ready_at_capacity && limits["canStart"] == false && next_price == Some(&Value::Null));
    let mut defaults = limits["machineTypes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|machine| machine["type"] == "default");
    let available = defaults
        .next()
        .is_some_and(|machine| machine["available"] == true && machine["reason"].is_null())
        && defaults.next().is_none();

    quote_age <= MAX_QUOTE_AGE
        && admitted
        && ["teamId", "teamRole", "team", "nextSeat", "startWindowFull"]
            .iter()
            .all(|field| limits[*field].is_null())
        && (limits["linearSeats"].is_null() || limits["linearSeats"].as_u64() == Some(0))
        && unpaid
        && limits["keepGoing"]["enabled"] == false
        && matches!(
            limits["keepGoing"]["mode"].as_str(),
            Some("fail" | "wallet")
        )
        && limits["wallet"]["balanceDollars"]
            .as_f64()
            .is_some_and(|balance| balance >= 0.0)
        && plan["vmHoursRemaining"].as_f64().is_some_and(|remaining| {
            remaining * 3600.0 >= f64::from(seconds) * multiplier
                && allowance.is_some_and(|total| remaining <= total)
        })
        && limits["subscriptionRemainingSeconds"]
            .as_u64()
            .is_some_and(|remaining| remaining >= u64::from(seconds))
        && period_end.is_some_and(|end| end > now + time::Duration::seconds(i64::from(seconds)))
        && limits["starts"]["unlimited"] == false
        && ["minute", "hour", "day"]
            .iter()
            .all(|window| included_window(&limits["starts"][window]))
        && available
}

fn included_window(window: &Value) -> bool {
    let (Some(limit), Some(used), Some(remaining)) = (
        window["limit"].as_u64(),
        window["used"].as_u64(),
        window["remaining"].as_u64(),
    ) else {
        return false;
    };
    remaining >= MIN_INCLUDED_STARTS && limit.checked_sub(used) == Some(remaining)
}

fn confirm_target(sandbox: &Value, config: &Config) -> Result<()> {
    if sandbox["id"] != config.boat_machine_id
        || sandbox["access"] != "owner"
        || sandbox.get("team") != Some(&Value::Null)
        || ["teamId", "teamRole", "visibility"]
            .iter()
            .any(|field| !sandbox[*field].is_null())
        || sandbox["labels"]["project"] != config.boat_project_label
        || sandbox["labels"]["task"] != config.boat_task_label
        || sandbox["labels"]["omb-incarnation"] != config.boat_incarnation_label
    {
        return Err("Boat did not confirm the exact owned personal sandbox and incarnation labels");
    }
    Ok(())
}

fn classify_machine(info: &serde_json::Value) -> Result<Machine> {
    let stop = &info["stop"];
    match info["state"].as_str() {
        Some("stopped" | "archived") => {
            let at = info["stoppedAt"].as_str().and_then(|at| timestamp(at).ok());
            let id = stop["id"].as_str().filter(|id| valid_stop_id(id));
            if info["snapshotAvailable"] == true
                && info.get("archiveAfter") == Some(&Value::Null)
                && stop["status"] == "completed"
                && (stop["forced"].is_null() || stop["forced"] == false)
                && let (Some(at), Some(id)) = (at, id)
            {
                return Ok(Machine::Off(Stopped { id: id.into(), at }));
            }
            Err("Boat stopped state did not confirm a completed normal stop with a snapshot")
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
#[serde(rename_all = "camelCase")]
struct StopStatus {
    id: String,
    status: String,
    forced: bool,
    requested_at: String,
    ended_at: String,
}

#[derive(Debug, Serialize)]
pub struct StopReceipt {
    pub id: String,
    pub requested_at: u64,
    pub ended_at: u64,
}

impl StopReply {
    fn verify(self, machine: &str, stop: &str) -> Result<StopReceipt> {
        if !self.ok
            || self.kind != "stop.status"
            || self.id != machine
            || self.stop.id != stop
            || self.stop.status != "completed"
            || self.stop.forced
        {
            return Err("Boat did not confirm a completed normal stop of the exact machine");
        }
        let requested_at = timestamp(&self.stop.requested_at)?;
        let ended_at = timestamp(&self.stop.ended_at)?;
        if ended_at < requested_at {
            return Err("Boat stop receipt ended before its request");
        }
        Ok(StopReceipt {
            id: self.stop.id,
            requested_at,
            ended_at,
        })
    }
}

#[derive(Serialize)]
pub struct StopObservation {
    pub receipt: StopReceipt,
    stopped_at: u64,
    pub off_observed_at: u64,
}

impl StopObservation {
    pub fn capture(
        stopped: Stopped,
        receipt: StopReceipt,
        write_acknowledged: u64,
        dispatch_floor: u64,
        off_observed_at: u64,
    ) -> Result<Self> {
        if stopped.id != receipt.id
            || receipt.requested_at <= write_acknowledged
            || receipt.requested_at < dispatch_floor
            || receipt.ended_at < receipt.requested_at
            || receipt.ended_at > off_observed_at
            || stopped.at <= write_acknowledged
            || stopped.at > off_observed_at
        {
            return Err("Boat stop receipt was stale or outside the observed shutdown window");
        }
        Ok(Self {
            receipt,
            stopped_at: stopped.at,
            off_observed_at,
        })
    }

    pub fn verify_period(&self, period: &Period) -> Result<()> {
        let end = period
            .end
            .ok_or("Boat did not record the closed wake period")?;
        if self.receipt.requested_at < period.start
            || self.receipt.requested_at.saturating_sub(end) > MAX_METER_LEAD_MS
            || end > self.receipt.ended_at
            || end > self.stopped_at
            || period.stop.as_ref().is_some_and(|stop| {
                stop.id != self.receipt.id || stop.requested_at != self.receipt.requested_at
            })
        {
            return Err("Boat wake period and independently confirmed stop disagree");
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct PeriodStop {
    pub id: String,
    pub requested_at: u64,
}

#[derive(Debug)]
pub struct Period {
    pub start: u64,
    pub end: Option<u64>,
    pub first: bool,
    pub stop: Option<PeriodStop>,
}

fn valid_stop_id(value: &str) -> bool {
    value.strip_prefix("stop_").is_some_and(|id| {
        matches!(id.len(), 16 | 32)
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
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
            let stop = if let Some(stop) = wake.stop {
                let requested_at = timestamp(&stop.requested_at)?;
                if !valid_stop_id(&stop.id)
                    || requested_at < start
                    || !end.is_some_and(|end| requested_at.saturating_sub(end) <= MAX_METER_LEAD_MS)
                {
                    return Err("inconsistent Boat stop record");
                }
                Some(PeriodStop {
                    id: stop.id,
                    requested_at,
                })
            } else {
                None
            };
            periods.push(Period {
                start,
                end,
                first: wake.first,
                stop,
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
    const SHORT_STOP: &str = "stop_0123456789abcdef";
    const LONG_STOP: &str = "stop_0123456789abcdef0123456789abcdef";

    fn start() -> serde_json::Value {
        json!({
            "ok":true,"type":"sandbox.periods","sandboxId":MACHINE,"hasMore":false,
            "since":"2025-12-31T23:59:59Z","until":"2026-01-01T00:02:00Z",
            "periods":[
                {"start":"2026-01-01T00:01:00Z","end":null,"first":false,"stop":null},
                {"start":"2026-01-01T00:00:00Z","end":"2026-01-01T00:00:20Z",
                 "first":false,"stop":{"id":LONG_STOP,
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
            "stop": {"id": SHORT_STOP, "status": "completed"},
            "snapshotAvailable": true,
            "stoppedAt": "2026-01-01T00:00:20Z",
            "team": null,
            "access": "owner",
            "archiveAfter": null
        })
    }

    #[test]
    fn quote_expires_and_must_cover_the_full_current_period_headroom() {
        let limits = crate::tests::personal_limits();
        let now = OffsetDateTime::parse("2099-12-31T22:59:58Z", &Rfc3339).unwrap();
        assert!(included_quote(
            &limits,
            now,
            Duration::from_secs(10),
            BudgetStage::ColdStart,
            3600,
            1.0
        ));
        assert!(!included_quote(
            &limits,
            now,
            Duration::from_secs(11),
            BudgetStage::ColdStart,
            3600,
            1.0
        ));
        let one_hour_left = now + time::Duration::seconds(1);
        assert!(!included_quote(
            &limits,
            one_hour_left,
            Duration::ZERO,
            BudgetStage::ColdStart,
            3600,
            1.0
        ));
        let under_35_minutes = now + time::Duration::minutes(26);
        assert!(!included_quote(
            &limits,
            under_35_minutes,
            Duration::ZERO,
            BudgetStage::ColdStart,
            900,
            1.0
        ));
    }

    #[test]
    fn recognizes_a_completed_stop_from_official_cli_1_0_210() {
        let mut info = completed_stop();
        for state in ["stopped", "archived"] {
            info["state"] = json!(state);
            assert_eq!(
                classify_machine(&info),
                Ok(Machine::Off(Stopped {
                    id: SHORT_STOP.into(),
                    at: START + 20_000
                })),
            );
        }
    }

    #[test]
    fn rejects_off_labels_that_disagree_with_stop_evidence() {
        for (path, value) in [
            ("/snapshotAvailable", json!(false)),
            ("/stoppedAt", json!(null)),
            ("/stoppedAt", json!("not a timestamp")),
            ("/stop/id", json!(null)),
            ("/stop/id", json!("stop_invalid")),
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
        assert!(periods[0].stop.is_some());
        assert!(periods[1].stop.is_none());
    }

    #[test]
    fn ledger_preserves_both_observed_stop_id_lengths() {
        for id in [LONG_STOP, SHORT_STOP] {
            let mut raw = start();
            raw["periods"][1]["stop"]["id"] = json!(id);
            let periods = observed(raw).unwrap_or_else(|error| panic!("{id}: {error}"));
            assert_eq!(
                periods[0].stop.as_ref().map(|stop| stop.id.as_str()),
                Some(id)
            );
        }
    }

    #[test]
    fn ledger_refuses_malformed_stop_ids() {
        for id in [
            "stop_",
            "stop_0123456789abcde",
            "stop_0123456789abcdef0",
            "stop_0123456789abcdef0123456789abcde",
            "stop_0123456789abcdef0123456789abcdef0",
            "stop_0123456789abcdeF",
            "stop_0123456789abcdef0123456789abcdeg",
            "wake_0123456789abcdef",
            "stop_0123456789abc/ef",
        ] {
            let mut raw = start();
            raw["periods"][1]["stop"]["id"] = json!(id);
            assert!(observed(raw).is_err(), "{id}");
        }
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
        for (id, other) in [(SHORT_STOP, LONG_STOP), (LONG_STOP, SHORT_STOP)] {
            let receipt = json!({
                "ok":true,"type":"stop.status","id":MACHINE,
                "stop":{"id":id,"status":"completed","forced":false,
                        "requestedAt":"2026-01-01T00:00:20.121Z",
                        "endedAt":"2026-01-01T00:00:29Z"}
            });
            let verify = |value| {
                serde_json::from_value::<StopReply>(value)
                    .map_err(|_| "invalid Boat stop receipt")?
                    .verify(MACHINE, id)
            };
            let proof = verify(receipt.clone()).unwrap();
            assert_eq!(proof.id, id);
            assert_eq!(proof.requested_at, START + 20_121);
            assert_eq!(proof.ended_at, START + 29_000);
            for (path, value) in [
                ("/id", json!("bx_abcdefgh")),
                ("/stop/id", json!(other)),
                ("/stop/status", json!("superseded")),
                ("/stop/forced", json!(true)),
                ("/stop/forced", Value::Null),
                ("/stop/requestedAt", Value::Null),
                ("/stop/endedAt", json!("2026-01-01T00:00:20Z")),
            ] {
                let mut rejected = receipt.clone();
                *rejected.pointer_mut(path).unwrap() = value;
                assert!(verify(rejected).is_err(), "{id} {path}");
            }
        }
    }
    #[test]
    fn joins_stop_receipts_when_the_meter_closed_just_before_the_request() {
        for lead in [35, 121, MAX_METER_LEAD_MS] {
            let end = START + 20_000;
            let receipt = StopReceipt {
                id: SHORT_STOP.into(),
                requested_at: end + lead,
                ended_at: end + 9_000,
            };
            let proof = StopObservation::capture(
                Stopped {
                    id: SHORT_STOP.into(),
                    at: end + 9_000,
                },
                receipt,
                START + 1_000,
                end,
                end + 10_000,
            )
            .unwrap();

            let mut raw = start();
            raw["periods"][1]["stop"] = Value::Null;
            let periods = observed(raw).unwrap();
            assert_eq!(proof.verify_period(&periods[0]), Ok(()));

            let hint = PeriodStop {
                id: SHORT_STOP.into(),
                requested_at: end + lead,
            };
            let mut period = Period {
                start: START,
                end: Some(end),
                first: false,
                stop: Some(hint),
            };
            assert_eq!(proof.verify_period(&period), Ok(()));

            period.stop.as_mut().unwrap().requested_at += 1;
            assert!(proof.verify_period(&period).is_err());
            period.stop = None;
            period.end = Some(end - (MAX_METER_LEAD_MS + 1 - lead));
            assert!(proof.verify_period(&period).is_err());
            period.end = Some(end + 9_001);
            assert!(proof.verify_period(&period).is_err());
        }
    }

    #[test]
    fn stop_request_must_follow_the_ack_and_the_last_pre_dispatch_sample() {
        for (request, ack, floor) in [(1_000, 1_000, 900), (1_000, 900, 1_001)] {
            let receipt = StopReceipt {
                id: SHORT_STOP.into(),
                requested_at: START + request,
                ended_at: START + 2_000,
            };
            assert!(
                StopObservation::capture(
                    Stopped {
                        id: SHORT_STOP.into(),
                        at: START + 2_000
                    },
                    receipt,
                    START + ack,
                    START + floor,
                    START + 3_000,
                )
                .is_err()
            );
        }
    }
}
