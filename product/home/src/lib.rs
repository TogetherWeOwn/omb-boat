mod browser;
pub mod health;
mod power;

pub use browser::{
    BrowserOwner, BrowserPairing, BrowserRedemption, BrowserSession, SessionCookie,
    browser_session, parse_browser_pairing, parse_browser_redemption, parse_browser_session,
    redeem_browser,
};
pub use power::{IdleMinutes, PowerReport, SleepDecision, WakeSource, parse_power, parse_sleep};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::fmt;

pub const UPSTREAM_REVISION: &str = "4e0eaa556301a05f2711eba6f79ff804c23f114c";
pub const CLOUD_HOME_IMAGE: &str = "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767";
const MAX_JSON: usize = 64 * 1024;

pub fn bookmark_origin(value: &str) -> bool {
    const RESERVED: &str = "alt arpa example internal invalid local localhost onion test";
    let Some((host, tld)) = value
        .strip_prefix("https://")
        .and_then(|h| h.rsplit_once('.').map(|(_, t)| (h, t)))
    else {
        return false;
    };
    host.len() <= 253
        && tld.starts_with(|c: char| c.is_ascii_lowercase())
        && !RESERVED.split(' ').any(|r| r == tld)
        && !["boat.dev", "workers.dev"]
            .iter()
            .any(|s| host == *s || host.strip_suffix(s).is_some_and(|p| p.ends_with('.')))
        && host.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

pub fn parse_rfc3339_ns(text: &str) -> Option<i128> {
    let b = text.as_bytes();
    if b.len() < 20 || [b[4], b[7], b[13], b[16]] != *b"--::" || !matches!(b[10], b'T' | b't') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        std::str::from_utf8(b.get(r).filter(|s| s.iter().all(u8::is_ascii_digit))?)
            .ok()?
            .parse()
            .ok()
    };
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, min, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let leap = i64::from(year % 4 == 0 && (year % 100 != 0 || year % 400 == 0));
    let max_day = [0, 31, 28 + leap, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
        .get(usize::try_from(month).ok()?)
        .copied()?;
    if max_day == 0 || !(1..=max_day).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let (mut i, mut nanos) = (19, 0i128);
    if b.get(i) == Some(&b'.') {
        let len = b[20..].iter().take_while(|c| c.is_ascii_digit()).count();
        (1..=9).contains(&len).then_some(())?;
        nanos = num(20..20 + len)? as i128 * 10i128.pow((9 - len) as u32);
        i = 20 + len;
    }
    let offset_sec = match b.get(i) {
        Some(b'Z' | b'z') if i + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if i + 6 == b.len() && b[i + 3] == b':' => {
            let (oh, om) = (num(i + 1..i + 3)?, num(i + 4..i + 6)?);
            (oh <= 23 && om <= 59)
                .then_some((oh * 3600 + om * 60) * if *sign == b'+' { 1 } else { -1 })?
        }
        _ => return None,
    };
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let secs = i128::from(days) * 86_400 + i128::from(hour * 3600 + min * 60 + sec - offset_sec);
    secs.checked_mul(1_000_000_000)?.checked_add(nanos)
}

pub fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    i64::try_from(parse_rfc3339_ns(text)?.div_euclid(1_000_000)).ok()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidBootstrapSecret,
    InvalidTimestamp,
    InvalidNonce,
    InvalidIdleMinutes,
    InvalidOwner,
    ExpiredPairing,
    UnexpectedStatus(u16),
    InvalidResponse,
    InvalidSessionCookie,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidBootstrapSecret => "invalid bootstrap secret",
            Self::InvalidTimestamp => "invalid signature timestamp",
            Self::InvalidNonce => "invalid signature nonce",
            Self::InvalidIdleMinutes => "idle minutes must be in 1..=1440",
            Self::InvalidOwner => "invalid browser owner address",
            Self::ExpiredPairing => "browser pairing has expired",
            Self::UnexpectedStatus(s) => return write!(f, "unexpected Home HTTP status {s}"),
            Self::InvalidResponse => "invalid Home response",
            Self::InvalidSessionCookie => "invalid Home session cookie",
        })
    }
}

impl std::error::Error for Error {}

pub struct Request {
    method: &'static str,
    target: String,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Request {
    fn empty(method: &'static str, target: impl Into<String>) -> Self {
        Self {
            method,
            target: target.into(),
            headers: vec![("accept", "application/json".into())],
            body: Vec::new(),
        }
    }

    fn json(target: &'static str, value: serde_json::Value) -> Self {
        let mut req = Self::empty("POST", target);
        req.headers
            .push(("content-type", "application/json".into()));
        req.body = value.to_string().into_bytes();
        req
    }

    pub fn method(&self) -> &'static str {
        self.method
    }
    pub fn target(&self) -> &str {
        &self.target
    }
    pub fn headers(&self) -> &[(&'static str, String)] {
        &self.headers
    }
    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

pub struct Signer<'a> {
    bootstrap_secret: &'a str,
}

impl<'a> Signer<'a> {
    pub fn new(bootstrap_secret: &'a str) -> Result<Self, Error> {
        ((43..=128).contains(&bootstrap_secret.len()) && is_base64url(bootstrap_secret))
            .then_some(Self { bootstrap_secret })
            .ok_or(Error::InvalidBootstrapSecret)
    }

    fn signed(&self, mut req: Request, sig: Signing<'_>) -> Request {
        let ts = sig.unix_seconds.to_string();
        let body_hash = URL_SAFE_NO_PAD.encode(Sha256::digest(&req.body));
        let canonical = format!(
            "v1\n{ts}\n{}\n{}\n{}\n{body_hash}",
            sig.nonce, req.method, req.target
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(self.bootstrap_secret.as_bytes())
            .expect("HMAC accepts keys of any length");
        mac.update(canonical.as_bytes());
        let hash = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        req.headers.extend([
            ("x-omb-cloud-timestamp", ts),
            ("x-omb-cloud-nonce", sig.nonce.into()),
            ("x-omb-cloud-signature", format!("v1={hash}")),
        ]);
        req
    }
}

pub struct Signing<'a> {
    unix_seconds: u64,
    nonce: &'a str,
}

impl<'a> Signing<'a> {
    pub fn new(unix_seconds: u64, nonce: &'a str) -> Result<Self, Error> {
        if unix_seconds > 999_999_999_999 {
            return Err(Error::InvalidTimestamp);
        }
        ((16..=128).contains(&nonce.len()) && is_base64url(nonce))
            .then_some(Self {
                unix_seconds,
                nonce,
            })
            .ok_or(Error::InvalidNonce)
    }
}

pub fn readiness() -> Request {
    Request::empty("GET", "/api/health")
}

pub fn parse_readiness(status: u16, body: &[u8]) -> Result<(), Error> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Health {
        app: String,
    }
    let h: Health = read_ok(status, body, MAX_JSON)?;
    (h.app == "openmausbot")
        .then_some(())
        .ok_or(Error::InvalidResponse)
}

fn is_base64url(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn read_ok<T: DeserializeOwned>(status: u16, body: &[u8], max_bytes: usize) -> Result<T, Error> {
    if status != 200 {
        return Err(Error::UnexpectedStatus(status));
    }
    read_json(body, max_bytes)
}

fn read_json<T: DeserializeOwned>(body: &[u8], max_bytes: usize) -> Result<T, Error> {
    if body.len() > max_bytes || body.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(Error::InvalidResponse);
    }
    serde_json::from_slice(body).map_err(|_| Error::InvalidResponse)
}
