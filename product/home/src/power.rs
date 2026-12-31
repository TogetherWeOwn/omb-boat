use crate::{Error, Request, Signer, Signing, read_object, read_ok};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::json;

const POWER_PATH: &str = "/api/cloud/power";
const SLEEP_PATH: &str = "/api/cloud/power/sleep";

#[derive(Clone, Copy)]
pub struct IdleMinutes(u16);

impl IdleMinutes {
    pub fn new(minutes: u16) -> Result<Self, Error> {
        if !(1..=1440).contains(&minutes) {
            return Err(Error::InvalidIdleMinutes);
        }
        Ok(Self(minutes))
    }
}

impl Signer<'_> {
    pub fn power(&self, idle: Option<IdleMinutes>, signing: Signing<'_>) -> Request {
        let target = match idle {
            Some(idle) => format!("{POWER_PATH}?idleMinutes={}", idle.0),
            None => POWER_PATH.into(),
        };
        self.signed(Request::empty("GET", target), signing)
    }

    pub fn sleep(&self, idle: Option<IdleMinutes>, signing: Signing<'_>) -> Request {
        let body = match idle {
            Some(idle) => json!({ "idleMinutes": idle.0 }),
            None => json!({}),
        };
        self.signed(Request::json(SLEEP_PATH, body), signing)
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
    #[serde(deserialize_with = "required_nullable")]
    pub last_activity_at: Option<u64>,
    #[serde(deserialize_with = "required_nullable")]
    pub last_work_at: Option<u64>,
    #[serde(deserialize_with = "required_nullable")]
    pub next_due_at: Option<u64>,
    pub sleeping: bool,
    #[serde(deserialize_with = "required_nullable")]
    pub woke_by: Option<WakeSource>,
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
pub struct WakeSource {
    pub by: String,
    pub background: bool,
}

pub fn parse_power(status: u16, body: &[u8]) -> Result<PowerReport, Error> {
    let report: PowerReport = read_ok(status, body)?;
    if report.version != 1
        || report.idle != report.busy.is_empty()
        || !valid_ms(report.at)
        || !valid_ms(report.booted_at)
        || !valid_ms(report.woke_at)
        || [
            report.last_activity_at,
            report.last_work_at,
            report.next_due_at,
        ]
        .into_iter()
        .flatten()
        .any(|time| !valid_ms(time))
    {
        return Err(Error::InvalidResponse);
    }
    Ok(report)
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
        #[serde(deserialize_with = "required_nullable")]
        next_due_at: Option<u64>,
    }

    #[derive(Deserialize)]
    struct Refusal {
        ok: bool,
        busy: Vec<String>,
    }

    match status {
        200 => {
            let consent: Consent = read_object(body)?;
            if !consent.ok || consent.next_due_at.is_some_and(|time| !valid_ms(time)) {
                return Err(Error::InvalidResponse);
            }
            Ok(SleepDecision::Consent {
                next_due_at: consent.next_due_at,
            })
        }
        409 => {
            let refusal: Refusal = read_object(body)?;
            if refusal.ok || refusal.busy.is_empty() {
                return Err(Error::InvalidResponse);
            }
            Ok(SleepDecision::Refused { busy: refusal.busy })
        }
        _ => Err(Error::UnexpectedStatus(status)),
    }
}

fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Option::deserialize(deserializer)
}

pub(crate) fn valid_ms(value: u64) -> bool {
    (1..=9_007_199_254_740_991).contains(&value)
}
