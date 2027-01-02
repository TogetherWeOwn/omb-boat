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

pub fn bookmark_origin(value: &str) -> bool {
    let Some(host) = value.strip_prefix("https://") else {
        return false;
    };
    let Some((_, tld)) = host.rsplit_once('.') else {
        return false;
    };
    host.len() <= 253
        && tld.starts_with(|c: char| c.is_ascii_lowercase())
        && !matches!(
            tld,
            "alt"
                | "arpa"
                | "example"
                | "internal"
                | "invalid"
                | "local"
                | "localhost"
                | "onion"
                | "test"
        )
        && !["boat.dev", "workers.dev"].iter().any(|suffix| {
            host == *suffix
                || host
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

pub fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let digits = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = b.get(r)?;
        if !s.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(s).ok()?.parse().ok()
    };
    let year = digits(0..4)?;
    let month = digits(5..7)?;
    let day = digits(8..10)?;
    let hour = digits(11..13)?;
    let min = digits(14..16)?;
    let sec = digits(17..19)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=max_day).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let mut i = 19;
    let mut nanos: i128 = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let len = i - start;
        if !(1..=9).contains(&len) {
            return None;
        }
        let frac = digits(start..i)? as i128;
        nanos = frac * 10i128.pow((9 - len) as u32);
    }
    let offset_sec: i64 = match b.get(i) {
        Some(b'Z' | b'z') if i + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if i + 6 == b.len() && b[i + 3] == b':' => {
            let oh = digits(i + 1..i + 3)?;
            let om = digits(i + 4..i + 6)?;
            if oh > 23 || om > 59 {
                return None;
            }
            let total = oh * 3600 + om * 60;
            if *sign == b'+' { total } else { -total }
        }
        _ => return None,
    };
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = i128::from(days) * 86_400 + i128::from(hour * 3600 + min * 60 + sec - offset_sec);
    i64::try_from((secs * 1_000_000_000 + nanos) / 1_000_000).ok()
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
        match self {
            Self::InvalidBootstrapSecret => f.write_str("invalid bootstrap secret"),
            Self::InvalidTimestamp => f.write_str("invalid signature timestamp"),
            Self::InvalidNonce => f.write_str("invalid signature nonce"),
            Self::InvalidIdleMinutes => f.write_str("idle minutes must be in 1..=1440"),
            Self::InvalidOwner => f.write_str("invalid browser owner address"),
            Self::ExpiredPairing => f.write_str("browser pairing has expired"),
            Self::UnexpectedStatus(status) => write!(f, "unexpected Home HTTP status {status}"),
            Self::InvalidResponse => f.write_str("invalid Home response"),
            Self::InvalidSessionCookie => f.write_str("invalid Home session cookie"),
        }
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
        let mut request = Self::empty("POST", target);
        request
            .headers
            .push(("content-type", "application/json".into()));
        request.body = value.to_string().into_bytes();
        request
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
        if !(43..=128).contains(&bootstrap_secret.len()) || !is_base64url(bootstrap_secret) {
            return Err(Error::InvalidBootstrapSecret);
        }
        Ok(Self { bootstrap_secret })
    }

    fn signed(&self, mut request: Request, signature: Signing<'_>) -> Request {
        let timestamp = signature.unix_seconds.to_string();
        let body_hash = URL_SAFE_NO_PAD.encode(Sha256::digest(request.body()));
        let canonical = format!(
            "v1\n{timestamp}\n{}\n{}\n{}\n{body_hash}",
            signature.nonce,
            request.method(),
            request.target()
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(self.bootstrap_secret.as_bytes())
            .expect("HMAC accepts keys of any length");
        mac.update(canonical.as_bytes());
        let hash = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        request.headers.extend([
            ("x-omb-cloud-timestamp", timestamp),
            ("x-omb-cloud-nonce", signature.nonce.into()),
            ("x-omb-cloud-signature", format!("v1={hash}")),
        ]);
        request
    }
}

pub struct Signing<'a> {
    unix_seconds: u64,
    nonce: &'a str,
}

impl<'a> Signing<'a> {
    /// Use a fresh cryptographically random nonce for every request, including retries.
    pub fn new(unix_seconds: u64, nonce: &'a str) -> Result<Self, Error> {
        if unix_seconds > 999_999_999_999 {
            return Err(Error::InvalidTimestamp);
        }
        if !(16..=128).contains(&nonce.len()) || !is_base64url(nonce) {
            return Err(Error::InvalidNonce);
        }
        Ok(Self {
            unix_seconds,
            nonce,
        })
    }
}

/// The public application health check, which can run without a Home session.
pub fn readiness() -> Request {
    Request::empty("GET", "/api/health")
}

pub fn parse_readiness(status: u16, body: &[u8]) -> Result<(), Error> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Health {
        app: String,
    }

    let health: Health = read_ok(status, body)?;
    if health.app != "openmausbot" {
        return Err(Error::InvalidResponse);
    }
    Ok(())
}

fn is_base64url(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn read_ok<T: DeserializeOwned>(status: u16, body: &[u8]) -> Result<T, Error> {
    if status != 200 {
        return Err(Error::UnexpectedStatus(status));
    }
    read_object(body)
}

fn read_object<T: DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    read_bounded_object(body, 64 * 1024)
}

fn read_bounded_object<T: DeserializeOwned>(body: &[u8], max_bytes: usize) -> Result<T, Error> {
    if body.len() > max_bytes
        || body
            .iter()
            .find(|byte| !byte.is_ascii_whitespace())
            .copied()
            != Some(b'{')
    {
        return Err(Error::InvalidResponse);
    }
    serde_json::from_slice(body).map_err(|_| Error::InvalidResponse)
}
