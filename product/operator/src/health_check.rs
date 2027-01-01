use std::fs::TryLockError;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use omb_home::health::{self, Diagnose, Health, Isolation};
use omb_home::{Request, Signer, Signing};
use serde::{Deserialize, Serialize};

use crate::boat::{Boat, Hosting};
use crate::{
    Activation, Maintenance, Operator, Phase, WorkerKey, http, load_state, private, token,
};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Ok,
    Partial,
    Offline,
    Busy,
    Paused,
    Changed,
    Unavailable,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Reading<T> {
    Ok {
        #[serde(flatten)]
        report: T,
    },
    Busy,
    Unavailable,
    Unsupported,
    Refused,
    ClockSkew {
        #[serde(rename = "errorMs")]
        error_ms: Option<i64>,
    },
    InvalidResponse,
    Changed,
}

impl<T> Reading<T> {
    fn report(&self) -> Option<&T> {
        match self {
            Self::Ok { report } => Some(report),
            _ => None,
        }
    }
}

#[derive(Serialize)]
struct Summary {
    v: u8,
    status: Status,
    #[serde(flatten)]
    reports: Option<Reports>,
}

#[derive(Serialize)]
pub(crate) struct Reports {
    health: Reading<Health>,
    isolation: Reading<Isolation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnose: Option<Reading<Diagnose>>,
}

impl Reports {
    fn status(&self) -> Status {
        if self.health.report().is_some()
            && self.isolation.report().is_some()
            && self
                .diagnose
                .as_ref()
                .is_none_or(|reading| reading.report().is_some_and(|report| !report.incomplete))
        {
            Status::Ok
        } else if self.health.report().is_some()
            || self.isolation.report().is_some()
            || self.diagnose.as_ref().and_then(Reading::report).is_some()
        {
            Status::Partial
        } else if matches!(self.health, Reading::Busy)
            || matches!(self.isolation, Reading::Busy)
            || matches!(self.diagnose, Some(Reading::Busy))
        {
            Status::Busy
        } else {
            Status::Unavailable
        }
    }
}

type Inspection<T> = std::result::Result<T, Status>;

pub fn run(dir: PathBuf, boat: Option<PathBuf>, diagnose: bool) -> Result<()> {
    let reports = open(dir, boat).and_then(|(operator, _lock)| inspect(&operator, diagnose, None));
    let summary = Summary {
        v: 1,
        status: match &reports {
            Ok(reports) => reports.status(),
            Err(status) => *status,
        },
        reports: reports.ok(),
    };
    writeln!(io::stdout().lock(), "{}", serde_json::to_string(&summary)?)
        .map_err(|_| anyhow!("could not write health summary"))
}

pub(crate) fn open(dir: PathBuf, boat: Option<PathBuf>) -> Inspection<(Operator, std::fs::File)> {
    let unavailable = |_| Status::Unavailable;
    if !dir.is_absolute() {
        return Err(Status::Unavailable);
    }
    private::directory(&dir).map_err(unavailable)?;
    // Share the existing operator lock with lifecycle commands without ever creating it.
    let lock = private::file(&dir.join("operator.lock")).map_err(unavailable)?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(TryLockError::WouldBlock) => return Err(Status::Busy),
        Err(TryLockError::Error(_)) => return Err(Status::Unavailable),
    }
    let state = load_state(&dir.join("state.json"))
        .map_err(unavailable)?
        .ok_or(Status::Unavailable)?;
    let operator = Operator {
        state,
        dir,
        boat: Boat::open(boat)
            .map_err(unavailable)?
            .with_timeout(Duration::from_secs(15)),
    };
    Ok((operator, lock))
}

impl Reports {
    pub fn healthy(&self, sandbox: bool) -> bool {
        matches!(self.status(), Status::Ok)
            && (!sandbox
                || self.isolation.report().is_some_and(|report| {
                    matches!(report.kind, health::BoxKind::Bwrap)
                        && matches!(report.hardening.seccomp, health::Seccomp::On)
                }))
    }

    pub fn monitor(&self) -> serde_json::Value {
        let disk_free = self
            .health
            .report()
            .and_then(|health| health.disk.as_ref())
            .filter(|disk| disk.total_bytes > 0)
            .map(|disk| 100.0 * disk.free_bytes as f64 / disk.total_bytes as f64);
        serde_json::json!({"status":self.status(), "health":self.health, "diskFreePercent":disk_free, "isolation":self.isolation})
    }
}

pub(crate) fn inspect(
    operator: &Operator,
    diagnose: bool,
    paused: Option<&crate::Pin>,
) -> Inspection<Reports> {
    let target = Target::new(operator, paused)?;
    target.check_current(true)?;
    let health = target.read(10, Signer::health, health::parse_health)?;
    target.check_current(false)?;
    let isolation = target.read(10, Signer::box_report, health::parse_box)?;
    let diagnose = if diagnose {
        target.check_current(false)?;
        let report = target.read(20, Signer::diagnose, health::parse_diagnose)?;
        Some(match (health.report(), report.report()) {
            (Some(health), Some(diagnose)) if !diagnose.from_same_boot(health) => {
                if isolation.report().is_some() {
                    return Err(Status::Changed);
                }
                Reading::Changed
            }
            _ => report,
        })
    } else {
        None
    };
    // A reply in flight can outlast an external pause, stop, inbound change or replacement.
    target.check_current(true)?;
    // Confirm health and isolation came from the same Home boot when diagnose did not prove it.
    if let (Some(initial), Some(_)) = (health.report(), isolation.report())
        && diagnose
            .as_ref()
            .and_then(Reading::report)
            .is_none_or(|report| !report.from_same_boot(initial))
    {
        let after = target.read(10, Signer::health, health::parse_health)?;
        target.check_current(true)?;
        match after.report() {
            Some(after) if after.from_same_boot(initial) => (),
            Some(_) => return Err(Status::Changed),
            None => return Err(Status::Unavailable),
        }
    }
    Ok(Reports {
        health,
        isolation,
        diagnose,
    })
}

struct Target<'a> {
    operator: &'a Operator,
    id: &'a str,
    host: &'a Hosting,
    signer: Signer<'a>,
    paused: Option<&'a crate::Pin>,
}

impl<'a> Target<'a> {
    fn new(operator: &'a Operator, paused: Option<&'a crate::Pin>) -> Inspection<Self> {
        let machine = operator.machine();
        let id = machine.id().map_err(|_| Status::Unavailable)?;
        if matches!(machine.phase, Phase::Fencing | Phase::Fenced)
            || operator.state.fenced.iter().any(|retired| retired.id == id)
        {
            return Err(Status::Changed);
        }
        let maintenance = &operator.state.maintenance;
        if paused.is_some() && maintenance.pause_id().is_err()
            || paused.is_none()
                && matches!(
                    maintenance,
                    Maintenance::Paused(_) | Maintenance::Requesting
                )
        {
            return Err(Status::Paused);
        }
        if machine.resume_pending || machine.transfer.is_some() {
            return Err(Status::Busy);
        }
        if machine.phase != Phase::Ready
            || !matches!(machine.worker_key, WorkerKey::Issued { .. })
            || machine.activation == Activation::Pending
            || (machine.restore.is_some()
                && machine.activation != Activation::Confirmed
                && paused.is_none()
                && !matches!(maintenance, Maintenance::Resumed(_)))
        {
            return Err(Status::Unavailable);
        }
        let host = machine.host.as_ref().ok_or(Status::Unavailable)?;
        let home = &operator.state.home;
        if !http::cookie_value(&host.port_auth)
            || !http::credential(&machine.runtime_token)
            || !http::credential(&home.export_key)
            || http::https_origin(&host.origin).is_err()
            || http::https_origin(&operator.state.settings.public_origin).is_err()
            || host.origin == operator.state.settings.public_origin
        {
            return Err(Status::Unavailable);
        }
        Ok(Self {
            operator,
            id,
            host,
            paused,
            signer: Signer::new(&home.bootstrap).map_err(|_| Status::Unavailable)?,
        })
    }

    fn check_current(&self, check_network: bool) -> Inspection<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Binding {
            paused: bool,
            boat_machine_id: String,
        }

        let sandbox = self
            .operator
            .boat
            .lookup(crate::TASK_LABEL, &self.operator.machine().incarnation)
            .map_err(|_| Status::Unavailable)?
            .ok_or(Status::Unavailable)?;
        if sandbox.id != self.id || !sandbox.matches_runtime_origin(&self.host.origin) {
            return Err(Status::Changed);
        }
        if check_network && sandbox.running() {
            self.operator
                .boat
                .require_network(self.id)
                .map_err(|_| Status::Unavailable)?;
        }
        if let Some(pin) = self.paused {
            if !sandbox.running() {
                return Err(Status::Offline);
            }
            let pause = self
                .operator
                .state
                .maintenance
                .pause_id()
                .map_err(|_| Status::Changed)?;
            return self
                .operator
                .edge()
                .require_paused_head(self.id, pause, pin)
                .map_err(|_| Status::Changed);
        }
        let binding: Binding = self
            .operator
            .edge()
            .status()
            .map_err(|_| Status::Unavailable)?;
        if binding.boat_machine_id != self.id {
            return Err(Status::Changed);
        }
        if binding.paused {
            return Err(Status::Paused);
        }
        if !sandbox.running() {
            return Err(match sandbox.state.as_str() {
                "stopped" | "archived" => Status::Offline,
                "starting" | "stopping" => Status::Busy,
                _ => Status::Unavailable,
            });
        }
        Ok(())
    }

    fn read<T>(
        &self,
        timeout: u32,
        build: impl FnOnce(&Signer<'a>, Signing<'_>) -> Request,
        parse: fn(u16, &[u8]) -> Result<T, omb_home::Error>,
    ) -> Inspection<Reading<T>> {
        let nonce = token().map_err(|_| Status::Unavailable)?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Status::Unavailable)?
            .as_secs();
        let signing = Signing::new(timestamp, &nonce).map_err(|_| Status::Unavailable)?;
        let request = build(&self.signer, signing);
        let cookie = format!("_port_auth={}", self.host.port_auth);
        let mut headers: Vec<_> = request
            .headers()
            .iter()
            // The HTTPS transport supplies JSON content type for a POST.
            .filter(|(name, _)| !name.eq_ignore_ascii_case("content-type"))
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        headers.extend([
            ("Cookie", cookie.as_str()),
            ("X-Omb-Runtime", &self.operator.machine().runtime_token),
        ]);
        let transport = http::Request {
            origin: &self.host.origin,
            path: request.target(),
            headers: &headers,
            body: if request.method() == "POST" {
                Some(std::str::from_utf8(request.body()).map_err(|_| Status::Unavailable)?)
            } else {
                None
            },
        };
        Ok(
            match transport.response_bytes(health::MAX_REPORT_BYTES as u64, timeout) {
                Ok((200, body)) => match parse(200, &body) {
                    Ok(report) => Reading::Ok { report },
                    Err(_) => Reading::InvalidResponse,
                },
                Ok((status, body)) => refusal(status, &body),
                Err(_) => Reading::Unavailable,
            },
        )
    }
}

pub(crate) fn consent(operator: &Operator, pin: &crate::Pin) -> Result<()> {
    let target = Target::new(operator, Some(pin)).map_err(|_| anyhow!("invalid target"))?;
    target
        .check_current(true)
        .map_err(|_| anyhow!("changed target"))?;
    let decision = target
        .read(
            15,
            |signer, signing| signer.sleep(None, signing),
            omb_home::parse_sleep,
        )
        .map_err(|_| anyhow!("consent unavailable"))?;
    anyhow::ensure!(
        matches!(
            decision.report(),
            Some(omb_home::SleepDecision::Consent { .. })
        ),
        "Home did not consent"
    );
    Ok(())
}

fn refusal<T>(status: u16, body: &[u8]) -> Reading<T> {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Code {
        Busy,
        StaleRequest,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Refusal {
        error: Code,
        clock_error_ms: Option<i64>,
    }

    let refusal = body
        .iter()
        .find(|byte| !byte.is_ascii_whitespace())
        .filter(|&&byte| byte == b'{')
        .and_then(|_| serde_json::from_slice::<Refusal>(body).ok());
    match (status, refusal) {
        (
            503,
            Some(Refusal {
                error: Code::Busy, ..
            }),
        )
        | (429, _) => Reading::Busy,
        (
            401,
            Some(Refusal {
                error: Code::StaleRequest,
                clock_error_ms,
            }),
        ) => Reading::ClockSkew {
            error_ms: clock_error_ms,
        },
        (401 | 403, _) => Reading::Refused,
        (404 | 405 | 501, _) => Reading::Unsupported,
        (500..=599, _) => Reading::Unavailable,
        _ => Reading::InvalidResponse,
    }
}
