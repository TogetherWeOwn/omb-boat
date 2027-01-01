//! Signed report reads and a projection of the stock v1 responses.

use serde::{Deserialize, Serialize};

use crate::{Error, Request, Signer, Signing, read_bounded_object};

pub const MAX_REPORT_BYTES: usize = 128 * 1024;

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

// OpenMausBot 0.1.227, shared/bot-sandbox.ts. A truncated, inconsistent or
// repeated list cannot establish how many of the failed checks only warn.
fn warning_count(failed: &[String], expected: u32) -> Option<usize> {
    let distinct = failed.iter().collect::<std::collections::BTreeSet<_>>();
    if failed.len() != expected as usize || failed.len() != distinct.len() {
        return None;
    }
    Some(
        failed
            .iter()
            .filter(|name| {
                matches!(
                    name.as_str(),
                    "keyring-denied"
                        | "hostname-private"
                        | "cpu-list-readable"
                        | "fly-api-hidden"
                        | "egress-public-allowed"
                        | "nested-userns-blocked"
                )
            })
            .count(),
    )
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

fn report<T: serde::de::DeserializeOwned>(status: u16, body: &[u8]) -> Result<T, Error> {
    if status != 200 {
        return Err(Error::UnexpectedStatus(status));
    }
    read_bounded_object(body, MAX_REPORT_BYTES)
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

    let body: Body = report(status, body)?;
    if body.v != 1
        || body.booted_at == 0
        || body.at == 0
        || body
            .system
            .disk
            .as_ref()
            .is_some_and(|disk| disk.free_bytes > disk.total_bytes)
        || body.clock.as_ref().is_some_and(|clock| {
            clock.v != 1 || clock.error_ms.is_some() != clock.measured_at.is_some()
        })
    {
        return Err(Error::InvalidResponse);
    }
    // The wall clock can move back after boot, so at need not be >= bootedAt.
    Ok(Health {
        disk: body.system.disk,
        clock: body.clock.map(|clock| Clock {
            error_ms: clock.error_ms,
        }),
        booted_at: body.booted_at,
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

    let body: Body = report(status, body)?;
    if body.v != 1 || body.at == 0 {
        return Err(Error::InvalidResponse);
    }
    let checks = body
        .checks
        .map(|counts| {
            let (passed, total) = counts.split_once('/').ok_or(Error::InvalidResponse)?;
            let count = |value: &str| {
                if !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(Error::InvalidResponse);
                }
                value.parse().map_err(|_| Error::InvalidResponse)
            };
            let passed = count(passed)?;
            let total = count(total)?;
            if passed > total {
                return Err(Error::InvalidResponse);
            }
            Ok(Checks {
                passed,
                total,
                warnings: warning_count(&body.failed, total - passed),
            })
        })
        .transpose()?;
    Ok(Isolation {
        kind: body.kind,
        reason: body.reason,
        checks,
        hardening: body.hardening,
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

    let body: Body = report(status, body)?;
    if body.v != 1
        || body.booted_at == 0
        || body.at == 0
        || body.memory.available_bytes > body.memory.total_bytes
        || (!body.incomplete && body.disk.detail.is_none())
    {
        return Err(Error::InvalidResponse);
    }
    Ok(Diagnose {
        booted_at: body.booted_at,
        incomplete: body.incomplete,
        reused: body.reused,
        took_ms: body.took_ms,
        available_memory_bytes: body.memory.available_bytes,
        walk: body.disk.detail,
    })
}
