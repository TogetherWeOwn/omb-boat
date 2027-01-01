//! Read through the existing background admission without starting or extending Home.
use crate::{
    boat::Machine,
    lifecycle::Controller,
    transport::{Io, Result},
};
use omb_home::health::{parse_box, parse_health};
use serde_json::json;
use wasm_bindgen::JsValue;

pub(crate) const ACTIVE_WORK: &[&str] = &[
    "turn",
    "run",
    "handoff",
    "live-call",
    "computer",
    "due-soon",
];
const OTHER_REASONS: &[&str] = &["maintenance", "recent-activity", "recent-work", "just-woke"];

fn reasons(busy: &[String]) -> Vec<&'static str> {
    // Emit only constants, once each, even if Home repeats or mixes in private text.
    ACTIVE_WORK
        .iter()
        .chain(OTHER_REASONS)
        .copied()
        .filter(|code| busy.iter().any(|value| value == code))
        .collect()
}

impl Io {
    pub async fn live_reports(&self, controller: &Controller) -> Result<String> {
        let until = self.ms() + 4000;
        let check = || {
            if self.ms() >= until || !controller.link_available(self)? {
                return Err(JsValue::NULL);
            }
            Ok(())
        };
        // A persisted Awake can outlive a provider auto-stop.
        if !matches!(self.machine(until).await?, Machine::Ready { expires } if expires > self.ms())
        {
            return Ok(json!({"status":"asleep"}).to_string());
        }
        check()?;
        let power = self.power(until).await?;
        if power.sleeping {
            return Ok(json!({"status":"asleep"}).to_string());
        }
        check()?;
        let r = self.app(self.signed(|s, at| s.health(at))?, until).await?;
        let health = parse_health(r.status, &r.body).map_err(|_| JsValue::NULL)?;
        check()?;
        let r = self
            .app(self.signed(|s, at| s.box_report(at))?, until)
            .await?;
        let isolation = parse_box(r.status, &r.body).map_err(|_| JsValue::NULL)?;
        check()?;
        // Never forward free-form busy reasons, failed check names or diagnostics.
        Ok(json!({
            "status":"awake", "disk":health.disk, "clock":health.clock,
            "box":isolation.kind, "checks":isolation.checks, "seccomp":isolation.hardening.seccomp,
            "power":{"idle":power.idle,"busy":power.busy.len(),
                "reasons":reasons(&power.busy),"nextDueAt":power.next_due_at}
        })
        .to_string())
    }
}
