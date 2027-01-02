use std::fs::{File, TryLockError};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use omb_home::health::{self, Diagnose, Health, Isolation};
use omb_home::{Error, Request, Signer, Signing};
use serde::Serialize;
use serde_json::{Value, json};

use crate::boat::{Boat, Hosting};
use crate::{
    Activation, Ensure, Maintenance, Operator, Phase, Pin, http, load_state, private, token,
};

fn unavail<E>(_: E) -> Status {
    Status::Unavailable
}

fn need(ok: bool, err: Status) -> Inspection<()> {
    ok.then_some(()).ok_or(err)
}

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
pub(crate) struct Reports {
    health: Reading<Health>,
    isolation: Reading<Isolation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnose: Option<Reading<Diagnose>>,
}

impl Reports {
    fn status(&self) -> Status {
        let h = self.health.report().is_some();
        let i = self.isolation.report().is_some();
        let d = self.diagnose.as_ref().and_then(Reading::report);
        let d_ok = self.diagnose.is_none() || d.is_some_and(|r| !r.incomplete);
        let busy = matches!(self.health, Reading::Busy)
            || matches!(self.isolation, Reading::Busy)
            || matches!(self.diagnose, Some(Reading::Busy));
        match (h && i && d_ok, h || i || d.is_some(), busy) {
            (true, _, _) => Status::Ok,
            (_, true, _) => Status::Partial,
            (_, _, true) => Status::Busy,
            _ => Status::Unavailable,
        }
    }

    pub fn healthy(&self, sandbox: bool) -> bool {
        let ok = |r: &Isolation| {
            let b = matches!(r.kind, health::BoxKind::Bwrap);
            b && matches!(r.hardening.seccomp, health::Seccomp::On)
        };
        let iso = !sandbox || self.isolation.report().is_some_and(ok);
        matches!(self.status(), Status::Ok) && iso
    }

    pub fn monitor(&self) -> Value {
        let d = self.health.report().and_then(|h| h.disk.as_ref());
        let pct = d
            .filter(|d| d.total_bytes > 0)
            .map(|d| 100.0 * d.free_bytes as f64 / d.total_bytes as f64);
        json!({"status":self.status(),"health":self.health,"diskFreePercent":pct,"isolation":self.isolation})
    }
}

type Inspection<T> = std::result::Result<T, Status>;

pub fn run(dir: PathBuf, boat: Option<PathBuf>, diagnose: bool) -> Result<()> {
    let reps = open(dir, boat, 15).and_then(|(op, _)| inspect(&op, diagnose, None));
    let status = reps.as_ref().map_or_else(|s| *s, Reports::status);
    let mut out = json!({"v": 1, "status": status});
    if let Ok(r) = reps {
        let val = serde_json::to_value(r)?;
        let map = out.as_object_mut().unwrap();
        map.extend(val.as_object().unwrap().clone());
    }
    writeln!(io::stdout().lock(), "{out}").map_err(|_| anyhow!("could not write health summary"))
}

pub(crate) fn open(dir: PathBuf, boat: Option<PathBuf>, secs: u64) -> Inspection<(Operator, File)> {
    need(dir.is_absolute(), Status::Unavailable)?;
    private::directory(&dir).map_err(unavail)?;
    let lock = private::file(&dir.join("operator.lock")).map_err(unavail)?;
    lock.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => Status::Busy,
        TryLockError::Error(_) => Status::Unavailable,
    })?;
    let st = load_state(&dir.join("state.json")).map_err(unavail)?;
    let state = st.ok_or(Status::Unavailable)?;
    let boat = Boat::open(boat).map_err(unavail)?;
    let boat = boat.with_timeout(Duration::from_secs(secs));
    Ok((Operator { state, dir, boat }, lock))
}

pub(crate) fn inspect(op: &Operator, diag: bool, paused: Option<&Pin>) -> Inspection<Reports> {
    let t = Target::new(op, paused)?;
    let read_health = || t.read(10, Signer::health, health::parse_health);
    t.check_current(true)?;
    let health = read_health()?;
    t.check_current(false)?;
    let isolation = t.read(10, Signer::box_report, health::parse_box)?;
    let (mut diagnose, mut verified) = (None, false);
    if diag {
        t.check_current(false)?;
        let mut rep = t.read(20, Signer::diagnose, health::parse_diagnose)?;
        let pair = health.report().zip(rep.report());
        let boot = pair.map(|(h, d)| d.from_same_boot(h));
        verified = boot == Some(true);
        if boot == Some(false) {
            need(isolation.report().is_none(), Status::Changed)?;
            rep = Reading::Changed;
        }
        diagnose = Some(rep);
    }
    t.check_current(true)?;
    if !verified && let (Some(h), Some(_)) = (health.report(), isolation.report()) {
        let after = read_health()?;
        t.check_current(true)?;
        let a = after.report().ok_or(Status::Unavailable)?;
        need(a.from_same_boot(h), Status::Changed)?;
    }
    Ok(Reports {
        health,
        isolation,
        diagnose,
    })
}

struct Target<'a>(&'a Operator, &'a Hosting, Signer<'a>, Option<&'a Pin>);

impl<'a> Target<'a> {
    fn new(op: &'a Operator, paused: Option<&'a Pin>) -> Inspection<Self> {
        let (m, maint) = (op.m(), &op.state.maintenance);
        let id = m.id().map_err(unavail)?;
        let gone = matches!(m.phase, Phase::Fencing | Phase::Fenced)
            || op.state.fenced.iter().any(|r| r.id == id);
        need(!gone, Status::Changed)?;
        let p_err = paused.is_some() && op.pause_id().is_err();
        let p_act =
            paused.is_none() && matches!(maint, Maintenance::Paused(_) | Maintenance::Requesting);
        need(!(p_err || p_act), Status::Paused)?;
        need(!(m.resume_pending || m.transfer.is_some()), Status::Busy)?;
        let r1 =
            m.phase == Phase::Ready && m.issued().is_ok() && m.activation != Activation::Pending;
        let ready = r1 && (paused.is_some() || !m.unactivated_restore(maint));
        let host = m.host.as_ref().filter(|_| ready);
        let host = host.ok_or(Status::Unavailable)?;
        let (home, pub_o) = (&op.state.home, &op.state.settings.public_origin);
        let creds = http::cookie_value(&host.port_auth)
            && http::credential(&m.runtime_token)
            && http::credential(&home.export_key);
        let origs = http::https_origin(&host.origin).is_ok()
            && http::https_origin(pub_o).is_ok()
            && &host.origin != pub_o;
        need(creds && origs, Status::Unavailable)?;
        let signer = Signer::new(&home.bootstrap).map_err(unavail)?;
        Ok(Self(op, host, signer, paused))
    }

    fn check_current(&self, check_net: bool) -> Inspection<()> {
        let (op, host) = (self.0, self.1);
        let id = op.m().id().map_err(unavail)?;
        let sb = op.boat.lookup(crate::TASK_LABEL, &op.m().incarnation);
        let sb = sb.map_err(unavail)?.ok_or(Status::Unavailable)?;
        let same = sb.id == id && sb.matches_runtime_origin(&host.origin);
        need(same, Status::Changed)?;
        if check_net && sb.running() {
            op.boat.require_network(id).map_err(unavail)?;
        }
        if let Some(pin) = self.3 {
            need(sb.running(), Status::Offline)?;
            let pid = op.pause_id().map_err(|_| Status::Changed)?;
            let res = op.edge().require_paused_head(id, pid, pin);
            return res.map_err(|_| Status::Changed);
        }
        let s = op.edge().status().map_err(unavail)?;
        let mid = s.boat_machine_id.as_deref().ok_or(Status::Unavailable)?;
        need(mid == id, Status::Changed)?;
        need(!s.paused, Status::Paused)?;
        let off = match sb.state.as_str() {
            "stopped" | "archived" => Status::Offline,
            "starting" | "stopping" => Status::Busy,
            _ => Status::Unavailable,
        };
        need(sb.running(), off)
    }

    fn read<T>(
        &self,
        timeout: u32,
        build: impl FnOnce(&Signer<'a>, Signing<'_>) -> Request,
        parse: fn(u16, &[u8]) -> Result<T, Error>,
    ) -> Inspection<Reading<T>> {
        let nonce = token().map_err(unavail)?;
        let ts = SystemTime::now().duration_since(UNIX_EPOCH);
        let ts = ts.map_err(unavail)?.as_secs();
        let sig = Signing::new(ts, &nonce).map_err(unavail)?;
        let req = build(&self.2, sig);
        let (cookie, tok) = (self.1.cookie(), self.0.m().runtime_token.as_str());
        let mut hdrs = vec![("Cookie", cookie.as_str()), ("X-Omb-Runtime", tok)];
        for (n, v) in req.headers() {
            if !n.eq_ignore_ascii_case("content-type") {
                hdrs.push((n, v));
            }
        }
        let body = (req.method() == "POST")
            .then(|| std::str::from_utf8(req.body()).map_err(unavail))
            .transpose()?;
        let t = http::Request(&self.1.origin, req.target(), &hdrs, body);
        let resp = t.response_bytes(health::MAX_REPORT_BYTES as u64, timeout);
        Ok(match resp {
            Ok((200, b)) => {
                parse(200, &b).map_or(Reading::InvalidResponse, |report| Reading::Ok { report })
            }
            Ok((s, b)) => refusal(s, &b),
            Err(_) => Reading::Unavailable,
        })
    }
}

pub(crate) fn consent(op: &Operator, pin: &Pin) -> Result<()> {
    let err = |_| anyhow!("Home did not consent");
    let t = Target::new(op, Some(pin)).map_err(err)?;
    t.check_current(true).map_err(err)?;
    let dec = t.read(15, |s, g| s.sleep(None, g), omb_home::parse_sleep);
    let ok = matches!(
        dec.map_err(err)?.report(),
        Some(omb_home::SleepDecision::Consent { .. })
    );
    ok.or_bail("Home did not consent")
}

fn refusal<T>(status: u16, body: &[u8]) -> Reading<T> {
    let b = body.trim_ascii_start();
    let obj = b
        .starts_with(b"{")
        .then(|| serde_json::from_slice::<Value>(b).ok());
    let obj = obj.flatten();
    let err = obj.as_ref().and_then(|v| v["error"].as_str());
    let skew = obj.as_ref().and_then(|v| match v.get("clockErrorMs") {
        None | Some(Value::Null) => Some(None),
        Some(n) => n.as_i64().map(Some),
    });
    match (status, err, skew) {
        (503, Some("busy"), _) | (429, _, _) => Reading::Busy,
        (401, Some("stale_request"), Some(error_ms)) => Reading::ClockSkew { error_ms },
        (401 | 403, _, _) => Reading::Refused,
        (404 | 405 | 501, _, _) => Reading::Unsupported,
        (500..=599, _, _) => Reading::Unavailable,
        _ => Reading::InvalidResponse,
    }
}
