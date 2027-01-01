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
