//! Signed report reads and a projection of the stock v1 responses.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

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

pub fn parse_health(status: u16, body: &[u8]) -> Result<Health, Error> {
    #[derive(Deserialize)]
    struct System {
        #[serde(deserialize_with = "Option::deserialize")]
        disk: Option<Disk>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ClockReport {
        v: u8,
        #[serde(deserialize_with = "Option::deserialize")]
        error_ms: Option<i64>,
        #[serde(deserialize_with = "Option::deserialize")]
        measured_at: Option<u64>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Body {
        v: u8,
        #[serde(rename = "version")]
        _version: String,
        at: u64,
        booted_at: u64,
        system: System,
        clock: Option<ClockReport>,
    }

    let b: Body = read_ok(status, body, MAX_REPORT_BYTES)?;
    if b.v != 1
        || b.booted_at == 0
        || b.at == 0
        || b.system
            .disk
            .as_ref()
            .is_some_and(|d| d.free_bytes > d.total_bytes)
        || b.clock
            .as_ref()
            .is_some_and(|c| c.v != 1 || c.error_ms.is_some() != c.measured_at.is_some())
    {
        return Err(Error::InvalidResponse);
    }
    Ok(Health {
        disk: b.system.disk,
        clock: b.clock.map(|c| Clock {
            error_ms: c.error_ms,
        }),
        booted_at: b.booted_at,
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
    #[derive(Deserialize)]
    struct DiagnoseDisk {
        #[serde(deserialize_with = "Option::deserialize")]
        detail: Option<Walk>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Memory {
        available_bytes: u64,
        total_bytes: u64,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Body {
        v: u8,
        #[serde(rename = "version")]
        _version: String,
        at: u64,
        booted_at: u64,
        incomplete: bool,
        reused: bool,
        took_ms: u64,
        disk: DiagnoseDisk,
        memory: Memory,
    }

    let b: Body = read_ok(status, body, MAX_REPORT_BYTES)?;
    if b.v != 1
        || b.booted_at == 0
        || b.at == 0
        || b.memory.available_bytes > b.memory.total_bytes
        || (!b.incomplete && b.disk.detail.is_none())
    {
        return Err(Error::InvalidResponse);
    }
    Ok(Diagnose {
        booted_at: b.booted_at,
        incomplete: b.incomplete,
        reused: b.reused,
        took_ms: b.took_ms,
        available_memory_bytes: b.memory.available_bytes,
        walk: b.disk.detail,
    })
}
