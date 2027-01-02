use crate::{Error, MAX_JSON, Request, Signer, Signing, read_json, read_ok};
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Copy)]
pub struct IdleMinutes(u16);

impl IdleMinutes {
    pub fn new(minutes: u16) -> Result<Self, Error> {
        (1..=1440)
            .contains(&minutes)
            .then_some(Self(minutes))
            .ok_or(Error::InvalidIdleMinutes)
    }
}

impl Signer<'_> {
    pub fn power(&self, idle: Option<IdleMinutes>, signing: Signing<'_>) -> Request {
        let target = match idle {
            Some(m) => format!("/api/cloud/power?idleMinutes={}", m.0),
            None => "/api/cloud/power".into(),
        };
        self.signed(Request::empty("GET", target), signing)
    }

    pub fn sleep(&self, idle: Option<IdleMinutes>, signing: Signing<'_>) -> Request {
        let body = idle.map_or_else(|| json!({}), |m| json!({ "idleMinutes": m.0 }));
        self.signed(Request::json("/api/cloud/power/sleep", body), signing)
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PowerReport {
    #[serde(rename = "v")]
    version: u8,
    pub at: u64,
    pub booted_at: u64,
    pub woke_at: u64,
    pub idle: bool,
    pub busy: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub last_activity_at: Option<u64>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub last_work_at: Option<u64>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub next_due_at: Option<u64>,
    pub sleeping: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    pub woke_by: Option<WakeSource>,
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
pub struct WakeSource {
    pub by: String,
    pub background: bool,
}

pub fn parse_power(status: u16, body: &[u8]) -> Result<PowerReport, Error> {
    let r: PowerReport = read_ok(status, body, MAX_JSON)?;
    let bad_time = [r.at, r.booted_at, r.woke_at]
        .into_iter()
        .chain(
            [r.last_activity_at, r.last_work_at, r.next_due_at]
                .into_iter()
                .flatten(),
        )
        .any(|t| !valid_ms(t));
    if r.version != 1 || r.idle != r.busy.is_empty() || bad_time {
        return Err(Error::InvalidResponse);
    }
    Ok(r)
}

#[derive(Debug, Eq, PartialEq)]
pub enum SleepDecision {
    Consent { next_due_at: Option<u64> },
    Refused { busy: Vec<String> },
}

pub fn parse_sleep(status: u16, body: &[u8]) -> Result<SleepDecision, Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Consent {
        ok: bool,
        #[serde(deserialize_with = "Option::deserialize")]
        next_due_at: Option<u64>,
    }
    #[derive(Deserialize)]
    struct Refusal {
        ok: bool,
        busy: Vec<String>,
    }

    match status {
        200 => {
            let c: Consent = read_json(body, MAX_JSON)?;
            if !c.ok || c.next_due_at.is_some_and(|t| !valid_ms(t)) {
                return Err(Error::InvalidResponse);
            }
            Ok(SleepDecision::Consent {
                next_due_at: c.next_due_at,
            })
        }
        409 => {
            let r: Refusal = read_json(body, MAX_JSON)?;
            if r.ok || r.busy.is_empty() {
                return Err(Error::InvalidResponse);
            }
            Ok(SleepDecision::Refused { busy: r.busy })
        }
        _ => Err(Error::UnexpectedStatus(status)),
    }
}

pub(crate) fn valid_ms(value: u64) -> bool {
    (1..=9_007_199_254_740_991).contains(&value)
}
