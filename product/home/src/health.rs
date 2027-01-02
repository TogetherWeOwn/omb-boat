//! Signed report reads and a projection of the stock v1 responses.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{Error, Request, Signer, Signing, read_ok};

pub const MAX_REPORT_BYTES: usize = 128 * 1024;

const WARN_CHECKS: &str = "keyring-denied hostname-private cpu-list-readable \
    fly-api-hidden egress-public-allowed nested-userns-blocked";

impl Signer<'_> {
    pub fn health(&self, signing: Signing<'_>) -> Request {
        self.signed(Request::empty("GET", "/api/cloud/health"), signing)
    }
    pub fn box_report(&self, signing: Signing<'_>) -> Request {
        self.signed(Request::empty("GET", "/api/cloud/box"), signing)
    }
    pub fn diagnose(&self, signing: Signing<'_>) -> Request {
        self.signed(Request::empty("GET", "/api/cloud/diagnose"), signing)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disk {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Clock {
    pub error_ms: Option<i64>,
}

#[derive(Serialize)]
pub struct Health {
    pub disk: Option<Disk>,
    pub clock: Option<Clock>,
    #[serde(skip)]
    booted_at: u64,
}

impl Health {
    pub fn from_same_boot(&self, other: &Health) -> bool {
        self.booted_at == other.booted_at
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxKind {
    Bwrap,
    Gvisor,
    User,
    Off,
}

// Project only upstream's fixed detection codes. Never echo arbitrary report text.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoxReason {
    SwitchedOff,
    NotLinux,
    NoBwrap,
    UsernsRefused,
    NotCloud,
    StartFailed,
    Podman,
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Seccomp {
    On,
    Off,
    Unsupported,
}

#[derive(Deserialize, Serialize)]
pub struct Hardening {
    pub seccomp: Seccomp,
    pub hidepid: bool,
}

#[derive(Serialize)]
pub struct Checks {
    pub passed: u32,
    pub total: u32,
    pub warnings: Option<usize>,
}

#[derive(Serialize)]
pub struct Isolation {
    #[serde(rename = "box")]
    pub kind: BoxKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<BoxReason>,
    pub checks: Option<Checks>,
    pub hardening: Hardening,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Walk {
    pub entries: u64,
    pub too_deep: u64,
    pub unreadable: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnose {
    #[serde(skip)]
    booted_at: u64,
    pub incomplete: bool,
    pub reused: bool,
    pub took_ms: u64,
    pub available_memory_bytes: u64,
    pub walk: Option<Walk>,
}

impl Diagnose {
    pub fn from_same_boot(&self, health: &Health) -> bool {
        self.booted_at == health.booted_at
    }
}

fn report_boot(b: &Value) -> Result<u64, Error> {
    let booted = b.get("bootedAt").and_then(Value::as_u64).unwrap_or(0);
    let ok = b.get("v").and_then(Value::as_u64) == Some(1)
        && b.get("version").and_then(Value::as_str).is_some()
        && b.get("at").and_then(Value::as_u64).unwrap_or(0) != 0
        && booted != 0;
    ok.then_some(booted).ok_or(Error::InvalidResponse)
}

fn req_opt<T: DeserializeOwned>(parent: &Value, key: &str) -> Result<Option<T>, Error> {
    let val = parent
        .as_object()
        .and_then(|o| o.get(key))
        .ok_or(Error::InvalidResponse)?;
    serde_json::from_value(val.clone()).map_err(|_| Error::InvalidResponse)
}

pub fn parse_health(status: u16, body: &[u8]) -> Result<Health, Error> {
    let b: Value = read_ok(status, body, MAX_REPORT_BYTES)?;
    let booted_at = report_boot(&b)?;
    let disk: Option<Disk> = req_opt(&b["system"], "disk")?;
    if disk.as_ref().is_some_and(|d| d.free_bytes > d.total_bytes) {
        return Err(Error::InvalidResponse);
    }
    let clock = b
        .get("clock")
        .filter(|v| !v.is_null())
        .map(|c| {
            let (err, meas) = (
                req_opt::<i64>(c, "errorMs")?,
                req_opt::<u64>(c, "measuredAt")?,
            );
            (c.get("v").and_then(Value::as_u64) == Some(1) && err.is_some() == meas.is_some())
                .then_some(Clock { error_ms: err })
                .ok_or(Error::InvalidResponse)
        })
        .transpose()?;
    Ok(Health {
        disk,
        clock,
        booted_at,
    })
}

pub fn parse_box(status: u16, body: &[u8]) -> Result<Isolation, Error> {
    #[derive(Deserialize)]
    struct Body {
        v: u8,
        at: u64,
        #[serde(rename = "box")]
        kind: BoxKind,
        reason: Option<BoxReason>,
        #[serde(default)]
        failed: Vec<String>,
        #[serde(deserialize_with = "Option::deserialize")]
        checks: Option<String>,
        hardening: Hardening,
    }

    let b: Body = read_ok(status, body, MAX_REPORT_BYTES)?;
    if b.v != 1 || b.at == 0 {
        return Err(Error::InvalidResponse);
    }
    let num = |s: &str| {
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
            .ok_or(Error::InvalidResponse)
    };
    let checks = b
        .checks
        .map(|counts| {
            let (p, t) = counts.split_once('/').ok_or(Error::InvalidResponse)?;
            let (passed, total) = (num(p)?, num(t)?);
            if passed > total {
                return Err(Error::InvalidResponse);
            }
            let f = &b.failed;
            let distinct = f.iter().collect::<BTreeSet<_>>().len();
            let warnings =
                (f.len() == (total - passed) as usize && f.len() == distinct).then(|| {
                    f.iter()
                        .filter(|n| WARN_CHECKS.split(' ').any(|w| w == *n))
                        .count()
                });
            Ok(Checks {
                passed,
                total,
                warnings,
            })
        })
        .transpose()?;
    Ok(Isolation {
        kind: b.kind,
        reason: b.reason,
        checks,
        hardening: b.hardening,
    })
}

pub fn parse_diagnose(status: u16, body: &[u8]) -> Result<Diagnose, Error> {
    let b: Value = read_ok(status, body, MAX_REPORT_BYTES)?;
    let booted_at = report_boot(&b)?;
    let num = |v: &Value, k| {
        v.get(k)
            .and_then(Value::as_u64)
            .ok_or(Error::InvalidResponse)
    };
    let flag = |k| {
        b.get(k)
            .and_then(Value::as_bool)
            .ok_or(Error::InvalidResponse)
    };
    let (incomplete, reused, took_ms) = (flag("incomplete")?, flag("reused")?, num(&b, "tookMs")?);
    let (available_memory_bytes, total) = (
        num(&b["memory"], "availableBytes")?,
        num(&b["memory"], "totalBytes")?,
    );
    let walk: Option<Walk> = req_opt(&b["disk"], "detail")?;
    if available_memory_bytes > total || (!incomplete && walk.is_none()) {
        return Err(Error::InvalidResponse);
    }
    Ok(Diagnose {
        booted_at,
        incomplete,
        reused,
        took_ms,
        available_memory_bytes,
        walk,
    })
}
