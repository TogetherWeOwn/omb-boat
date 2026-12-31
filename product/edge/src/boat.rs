use serde::Deserialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub const TTL_SECONDS: i64 = 900;
const REQUIRED_SECONDS: i64 = TTL_SECONDS + 300;
const REQUIRED_STARTS: u32 = 3;

#[derive(Debug, PartialEq)]
pub enum Machine {
    Off { stopped_at: i64 },
    Starting,
    Stopping,
    Ready { expires: i64 },
}

fn millis(text: &str) -> Option<i64> {
    let t = OffsetDateTime::parse(text, &Rfc3339).ok()?;
    i64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

#[derive(Deserialize)]
struct Info {
    ok: bool,
    sandbox: Sandbox,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sandbox {
    id: String,
    team: serde_json::Value,
    team_id: Option<String>,
    team_role: Option<String>,
    access: Option<String>,
    visibility: Option<String>,
    subdomain: String,
    state: String,
    billing_multiplier: f64,
    #[serde(rename = "type")]
    size: String,
    archive_after: Option<String>,
    stopped_at: Option<String>,
    stop: Option<Stop>,
    snapshot_available: bool,
    data_expired_at: Option<String>,
}

#[derive(Deserialize)]
struct Stop {
    status: String,
}

pub fn inspect(body: &[u8], id: &str, origin: &str) -> Option<Machine> {
    let info: Info = serde_json::from_slice(body).ok()?;
    let s = info.sandbox;
    if !info.ok
        || s.id != id
        || !s.team.is_null()
        || s.team_id.is_some()
        || s.team_role.is_some()
        || s.access.as_deref().is_some_and(|access| access != "owner")
        || s.visibility.is_some()
        || origin != format!("https://{}-8787.on.boat.dev", s.subdomain)
        || !matches!(s.size.as_str(), "small" | "default")
        || !(0.0..=1.0).contains(&s.billing_multiplier)
        || s.billing_multiplier == 0.0
        || s.data_expired_at.is_some()
    {
        return None;
    }
    let stop = s.stop.as_ref().map(|op| op.status.as_str());
    match stop {
        Some("pending" | "failing") => return Some(Machine::Stopping),
        Some("completed" | "failed" | "superseded") | None => (),
        _ => return None,
    }
    let completed = s.state == "stopped"
        && stop == Some("completed")
        && s.access.as_deref() == Some("owner")
        && s.archive_after.is_none();
    if s.snapshot_available && (s.state == "archived" || completed) {
        return Some(Machine::Off {
            stopped_at: millis(s.stopped_at.as_deref()?)?,
        });
    }
    match s.state.as_str() {
        "archiving" => Some(Machine::Stopping),
        "provisioning" | "provisioned" | "init" | "cloning" => Some(Machine::Starting),
        "ready" | "idle" | "running" => Some(Machine::Ready {
            expires: millis(s.archive_after.as_deref()?)?,
        }),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    ok: bool,
    can_start: bool,
    active_sandboxes: u32,
    max_active_sandboxes: u32,
    team_id: Option<String>,
    team_role: Option<String>,
    team: Option<serde_json::Value>,
    linear_seats: Option<u32>,
    next_seat: Option<serde_json::Value>,
    keep_going: KeepGoing,
    subscription_remaining_seconds: Option<i64>,
    plan_included: Plan,
    next_start_dollars: Option<f64>,
    starts: Starts,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeepGoing {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plan {
    vm_hours_remaining: f64,
    period_end: String,
}

#[derive(Deserialize)]
struct Starts {
    minute: Window,
    hour: Window,
    day: Window,
}

#[derive(Deserialize)]
struct Window {
    remaining: u32,
}

pub fn included(body: &[u8], now: i64, resume: bool) -> bool {
    let Ok(l) = serde_json::from_slice::<Limits>(body) else {
        return false;
    };
    let plan = l.plan_included;
    l.ok && l.team_id.is_none()
        && l.team.is_none()
        && l.team_role.is_none()
        && l.linear_seats.unwrap_or(0) == 0
        && l.next_seat.is_none()
        && !l.keep_going.enabled
        && l.subscription_remaining_seconds
            .is_none_or(|s| s >= REQUIRED_SECONDS)
        && plan.vm_hours_remaining * 3600.0 >= REQUIRED_SECONDS as f64
        && millis(&plan.period_end)
            .is_some_and(|end| end > now.saturating_add(REQUIRED_SECONDS * 1000))
        && (!resume
            || (l.can_start
                && l.active_sandboxes < l.max_active_sandboxes
                && l.next_start_dollars == Some(0.0)
                && [l.starts.minute, l.starts.hour, l.starts.day]
                    .iter()
                    .all(|w| w.remaining >= REQUIRED_STARTS)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn refuses_paid_or_unknown_capacity() {
        let limits = json!({"ok":true,"canStart":true,"activeSandboxes":1,"maxActiveSandboxes":2,
        "planIncluded":{"vmHoursRemaining":2,"periodEnd":"2027-01-01T00:00:00Z"},
        "keepGoing":{"enabled":false,"mode":"wallet"},"wallet":{"balanceDollars":42},
        "nextStartDollars":0,"starts":{"minute":{"remaining":3},"hour":{"remaining":3},"day":{"remaining":3}}});
        let allowed = |v: &serde_json::Value| included(v.to_string().as_bytes(), 0, true);
        assert!(allowed(&limits));
        for has_seat_plan in [true, false] {
            let mut personal = limits.clone();
            personal["hasSeatPlan"] = json!(has_seat_plan);
            for resume in [true, false] {
                assert!(included(personal.to_string().as_bytes(), 0, resume));
                personal["teamRole"] = json!("owner");
                assert!(!included(personal.to_string().as_bytes(), 0, resume));
                personal.as_object_mut().unwrap().remove("teamRole");
            }
        }
        let mut renewal = limits.clone();
        renewal["starts"]["minute"]["remaining"] = json!(0);
        renewal["canStart"] = json!(false);
        assert!(included(renewal.to_string().as_bytes(), 0, false));
        let mut paid = limits.clone();
        paid["keepGoing"] = json!({"enabled":true});
        assert!(!allowed(&paid));
        assert!(!included(paid.to_string().as_bytes(), 0, false));
        for (path, value) in [
            ("/keepGoing", json!(null)),
            ("/keepGoing", json!({})),
            ("/canStart", json!(false)),
            ("/activeSandboxes", json!(2)),
            ("/nextStartDollars", json!(0.01)),
            ("/nextStartDollars", json!(null)),
            ("/starts/day/remaining", json!(0)),
            ("/starts/hour/remaining", json!(0)),
            ("/starts/minute/remaining", json!(0)),
            ("/planIncluded/vmHoursRemaining", json!(0.2)),
            ("/planIncluded/periodEnd", json!("1970-01-01T00:01:00Z")),
        ] {
            let mut denied = limits.clone();
            *denied.pointer_mut(path).unwrap() = value;
            assert!(!allowed(&denied), "{path}");
        }
    }

    #[test]
    fn missing_or_contradictory_sandbox_ownership_is_not_personal() {
        let mut info = json!({"ok":true,"sandbox":{
            "id":"fixture","subdomain":"test","type":"small","billingMultiplier":0.5,
            "state":"running","archiveAfter":"1970-01-01T00:10:00Z","snapshotAvailable":true
        }});
        let observe = |v: &serde_json::Value| {
            inspect(
                v.to_string().as_bytes(),
                "fixture",
                "https://test-8787.on.boat.dev",
            )
        };
        assert_eq!(observe(&info), None);
        for team in [
            json!({"id":"team","name":"Example"}),
            json!({}),
            json!(false),
            json!(""),
        ] {
            info["sandbox"]["team"] = team;
            assert_eq!(observe(&info), None);
        }
        info["sandbox"]["team"] = json!(null);
        assert_eq!(observe(&info), Some(Machine::Ready { expires: 600000 }));
        for (field, value) in [
            ("teamId", "team"),
            ("teamRole", "owner"),
            ("access", "view"),
            ("visibility", "private"),
        ] {
            let mut denied = info.clone();
            denied["sandbox"][field] = json!(value);
            assert_eq!(observe(&denied), None);
        }
    }

    #[test]
    fn stopped_requires_a_completed_personal_snapshot() {
        let info = json!({"ok":true,"sandbox":{"id":"fixture","team":null,"access":"owner",
            "subdomain":"test","type":"default","billingMultiplier":1,"state":"stopped",
            "snapshotAvailable":true,"stoppedAt":"1970-01-01T00:01:00Z","archiveAfter":null,
            "stop":{"status":"completed"}}});
        let observe = |v: &serde_json::Value| {
            inspect(
                v.to_string().as_bytes(),
                "fixture",
                "https://test-8787.on.boat.dev",
            )
        };
        assert_eq!(observe(&info), Some(Machine::Off { stopped_at: 60000 }));
        for (field, value) in [
            ("state", json!("unknown")),
            ("stop", json!(null)),
            ("stop", json!({"status":"failed"})),
            ("stop", json!({"status":"superseded"})),
            ("snapshotAvailable", json!(false)),
            ("stoppedAt", json!(null)),
            ("archiveAfter", json!("1970-01-01T00:01:00Z")),
            ("access", json!(null)),
            ("team", json!({"id":"team"})),
            ("dataExpiredAt", json!("1970-01-01T00:01:00Z")),
        ] {
            let mut invalid = info.clone();
            invalid["sandbox"][field] = value;
            assert_eq!(observe(&invalid), None, "{field}");
        }
    }

    #[test]
    fn only_a_known_archived_snapshot_can_resume() {
        let origin = "https://test-8787.on.boat.dev";
        let mut info = json!({"ok":true,"sandbox":{"id":"fixture","team":null,"subdomain":"test","type":"small","billingMultiplier":0.5,
        "state":"archived","stoppedAt":"1970-01-01T00:01:00Z","snapshotAvailable":true}});
        let observe = |v: &serde_json::Value| inspect(v.to_string().as_bytes(), "fixture", origin);
        assert_eq!(observe(&info), Some(Machine::Off { stopped_at: 60000 }));
        assert_eq!(inspect(info.to_string().as_bytes(), "other", origin), None);
        assert_eq!(
            inspect(
                info.to_string().as_bytes(),
                "fixture",
                "https://other-8787.on.boat.dev"
            ),
            None
        );
        info["sandbox"]["snapshotAvailable"] = json!(false);
        assert_eq!(observe(&info), None);
        info["sandbox"]["state"] = json!("running");
        assert_eq!(observe(&info), None);
        info["sandbox"]["archiveAfter"] = json!("1970-01-01T00:10:00Z");
        assert_eq!(observe(&info), Some(Machine::Ready { expires: 600000 }));
        info["sandbox"]["stop"] = json!({"status":"failing"});
        assert_eq!(observe(&info), Some(Machine::Stopping));
    }
}
