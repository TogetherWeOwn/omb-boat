mod pages;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hmac::{Hmac, Mac};
use omb_home::{self as home, BrowserOwner, IdleMinutes, Signer, Signing, SleepDecision};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use wasm_bindgen::prelude::*;

const TTL_SECONDS: i64 = 900;
const REQUIRED_SECONDS: i64 = TTL_SECONDS + 300;
const REQUIRED_STARTS: u32 = 3;

#[wasm_bindgen]
pub fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

#[wasm_bindgen]
pub fn key_shape(value: &str) -> bool {
    value.len() == 43 && B64.decode(value).is_ok_and(|v| v.len() == 32)
}

#[wasm_bindgen]
pub fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

#[wasm_bindgen]
pub fn sha256_b64url(data: &[u8]) -> String {
    B64.encode(Sha256::digest(data))
}

#[wasm_bindgen]
pub fn hmac_b64url(key: &str, message: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("hmac key");
    mac.update(message.as_bytes());
    B64.encode(mac.finalize().into_bytes())
}

#[wasm_bindgen]
pub fn hmac_verify_b64url(key: &str, message: &str, tag: &str) -> bool {
    let Some(decoded) = (tag.len() == 43)
        .then(|| B64.decode(tag).ok())
        .flatten()
        .filter(|v| v.len() == 32)
    else {
        return false;
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("hmac key");
    mac.update(message.as_bytes());
    bool::from(mac.finalize().into_bytes().as_slice().ct_eq(&decoded))
}

#[wasm_bindgen]
pub struct Hasher(Sha256);

#[wasm_bindgen]
impl Hasher {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self(Sha256::new())
    }

    pub fn update(&mut self, chunk: &[u8]) {
        self.0.update(chunk);
    }

    pub fn finish(self) -> String {
        format!("{:x}", self.0.finalize())
    }
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
pub fn bookmark_origin(value: &str) -> bool {
    home::bookmark_origin(value)
}

#[wasm_bindgen]
pub fn valid_owner_email(value: &str) -> bool {
    BrowserOwner::new(value).is_ok()
}

#[wasm_bindgen]
pub fn valid_bootstrap_secret(value: &str) -> bool {
    Signer::new(value).is_ok()
}

#[wasm_bindgen]
pub fn valid_signing(unix_seconds: f64, nonce: &str) -> bool {
    unix_seconds >= 0.0
        && unix_seconds.fract() == 0.0
        && Signing::new(unix_seconds as u64, nonce).is_ok()
}

fn serialize_request(req: home::Request) -> Option<String> {
    let body = if req.body().is_empty() {
        None
    } else {
        Some(std::str::from_utf8(req.body()).ok()?.to_owned())
    };
    Some(
        json!({
            "method": req.method(),
            "target": req.target(),
            "headers": req.headers(),
            "body": body,
        })
        .to_string(),
    )
}

#[wasm_bindgen]
pub fn home_sign(
    secret: &str,
    ts: f64,
    nonce: &str,
    kind: &str,
    param: Option<String>,
) -> Option<String> {
    let signer = Signer::new(secret).ok()?;
    let signing = Signing::new(ts as u64, nonce).ok()?;
    let parse_idle = |p: Option<String>| -> Option<Option<IdleMinutes>> {
        match p {
            Some(v) => Some(Some(IdleMinutes::new(v.parse().ok()?).ok()?)),
            None => Some(None),
        }
    };
    let req = match kind {
        "power" => signer.power(parse_idle(param)?, signing),
        "sleep" => signer.sleep(parse_idle(param)?, signing),
        "health" => signer.health(signing),
        "box" => signer.box_report(signing),
        "pairing" => {
            let owner = BrowserOwner::new(param.as_deref()?).ok()?;
            signer.browser_pairing(&owner, signing)
        }
        _ => return None,
    };
    serialize_request(req)
}

#[wasm_bindgen]
pub fn home_parse_readiness(status: u16, body: &[u8]) -> bool {
    home::parse_readiness(status, body).is_ok()
}

#[wasm_bindgen]
pub fn home_parse_power(status: u16, body: &[u8]) -> Option<String> {
    let r = home::parse_power(status, body).ok()?;
    Some(
        json!({
            "at": r.at, "idle": r.idle, "busy": r.busy,
            "nextDueAt": r.next_due_at, "sleeping": r.sleeping,
        })
        .to_string(),
    )
}

#[wasm_bindgen]
pub fn home_parse_sleep(status: u16, body: &[u8]) -> Option<String> {
    match home::parse_sleep(status, body).ok()? {
        SleepDecision::Consent { next_due_at } => {
            Some(json!({"consent": true, "nextDueAt": next_due_at}).to_string())
        }
        SleepDecision::Refused { .. } => Some(json!({"consent": false}).to_string()),
    }
}

#[wasm_bindgen]
pub fn home_parse_health(status: u16, body: &[u8]) -> Option<String> {
    let h = home::health::parse_health(status, body).ok()?;
    Some(json!({"disk": h.disk, "clock": h.clock}).to_string())
}

#[wasm_bindgen]
pub fn home_parse_box(status: u16, body: &[u8]) -> Option<String> {
    let b = home::health::parse_box(status, body).ok()?;
    Some(json!({"box": b.kind, "checks": b.checks, "seccomp": b.hardening.seccomp}).to_string())
}

#[wasm_bindgen]
pub fn home_redeem_pairing(status: u16, body: &[u8], now_ms: f64) -> Option<String> {
    let pairing = home::parse_browser_pairing(status, body).ok()?;
    serialize_request(home::redeem_browser(&pairing, now_ms as u64).ok()?)
}

#[wasm_bindgen]
pub fn home_parse_redemption(
    status: u16,
    body: &[u8],
    set_cookies_json: &str,
    owner: &str,
) -> Option<String> {
    let owner = BrowserOwner::new(owner).ok()?;
    let cookies: Vec<String> = serde_json::from_str(set_cookies_json).ok()?;
    let r =
        home::parse_browser_redemption(status, body, cookies.iter().map(String::as_str), &owner)
            .ok()?;
    Some(
        json!({
            "id": r.session.id(),
            "requestCookie": r.cookie.request_cookie(),
            "setCookie": r.cookie.set_cookie(),
        })
        .to_string(),
    )
}

#[wasm_bindgen]
pub fn home_parse_session(status: u16, body: &[u8], owner: &str) -> Option<String> {
    let owner = BrowserOwner::new(owner).ok()?;
    let s = home::parse_browser_session(status, body, &owner).ok()?;
    Some(json!({"id": s.id(), "expiresAt": s.expires_at()}).to_string())
}

#[wasm_bindgen]
pub fn home_valid_session_cookie(cookie: &str) -> bool {
    home::SessionCookie::valid_request_cookie(cookie)
}

#[wasm_bindgen]
pub fn home_parse_session_cookie(header: &str) -> Option<String> {
    Some(
        home::SessionCookie::parse(header)
            .ok()?
            .request_cookie()
            .to_owned(),
    )
}

#[derive(Deserialize)]
struct BoatInfo {
    ok: bool,
    sandbox: BoatSandbox,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoatSandbox {
    id: String,
    team: Value,
    team_id: Option<String>,
    team_role: Option<String>,
    access: Option<String>,
    visibility: Option<String>,
    subdomain: String,
    state: String,
    billing_multiplier: f64,
    #[serde(rename = "type")]
    size: String,
    archive_after: Option<String>,
    stopped_at: Option<String>,
    stop: Option<BoatStop>,
    snapshot_available: bool,
    data_expired_at: Option<String>,
}

#[derive(Deserialize)]
struct BoatStop {
    status: String,
}

#[wasm_bindgen]
pub fn boat_inspect(body: &[u8], id: &str, origin: &str) -> Option<String> {
    let info: BoatInfo = serde_json::from_slice(body).ok()?;
    let s = info.sandbox;
    if !info.ok
        || s.id != id
        || !s.team.is_null()
        || s.team_id.is_some()
        || s.team_role.is_some()
        || s.access.as_deref().is_some_and(|a| a != "owner")
        || s.visibility.is_some()
        || origin != format!("https://{}-8787.on.boat.dev", s.subdomain)
        || !matches!(s.size.as_str(), "small" | "default")
        || !(0.0..=1.0).contains(&s.billing_multiplier)
        || s.billing_multiplier == 0.0
        || s.data_expired_at.is_some()
    {
        return None;
    }
    let stop = s.stop.as_ref().map(|op| op.status.as_str());
    match stop {
        Some("pending" | "failing") => return Some(json!({"kind": "stopping"}).to_string()),
        Some("completed" | "failed" | "superseded") | None => (),
        _ => return None,
    }
    let completed = s.state == "stopped"
        && stop == Some("completed")
        && s.access.as_deref() == Some("owner")
        && s.archive_after.is_none();
    if s.snapshot_available && (s.state == "archived" || completed) {
        let stopped_at = home::parse_rfc3339_ms(s.stopped_at.as_deref()?)?;
        return Some(json!({"kind": "off", "stoppedAt": stopped_at}).to_string());
    }
    match s.state.as_str() {
        "archiving" => Some(json!({"kind": "stopping"}).to_string()),
        "provisioning" | "provisioned" | "init" | "cloning" => {
            Some(json!({"kind": "starting"}).to_string())
        }
        "ready" | "idle" | "running" => {
            let expires = home::parse_rfc3339_ms(s.archive_after.as_deref()?)?;
            Some(json!({"kind": "ready", "expires": expires}).to_string())
        }
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoatLimits {
    ok: bool,
    can_start: bool,
    active_sandboxes: u32,
    max_active_sandboxes: u32,
    team_id: Option<String>,
    team_role: Option<String>,
    team: Option<Value>,
    linear_seats: Option<u32>,
    next_seat: Option<Value>,
    keep_going: BoatKeepGoing,
    subscription_remaining_seconds: Option<i64>,
    plan_included: BoatPlan,
    next_start_dollars: Option<f64>,
    starts: BoatStarts,
}

#[derive(Deserialize)]
struct BoatKeepGoing {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoatPlan {
    vm_hours_remaining: f64,
    period_end: String,
}

#[derive(Deserialize)]
struct BoatStarts {
    minute: BoatWindow,
    hour: BoatWindow,
    day: BoatWindow,
}

#[derive(Deserialize)]
struct BoatWindow {
    remaining: u32,
}

#[wasm_bindgen]
pub fn boat_included(body: &[u8], now: f64, resume: bool) -> bool {
    let Ok(l) = serde_json::from_slice::<BoatLimits>(body) else {
        return false;
    };
    let now = now as i64;
    let plan = l.plan_included;
    l.ok && l.team_id.is_none()
        && l.team.is_none()
        && l.team_role.is_none()
        && l.linear_seats.unwrap_or(0) == 0
        && l.next_seat.is_none()
        && !l.keep_going.enabled
        && l.subscription_remaining_seconds
            .is_none_or(|s| s >= REQUIRED_SECONDS)
        && plan.vm_hours_remaining * 3600.0 >= REQUIRED_SECONDS as f64
        && home::parse_rfc3339_ms(&plan.period_end)
            .is_some_and(|end| end > now.saturating_add(REQUIRED_SECONDS * 1000))
        && (!resume
            || (l.can_start
                && l.active_sandboxes < l.max_active_sandboxes
                && l.next_start_dollars == Some(0.0)
                && [l.starts.minute, l.starts.hour, l.starts.day]
                    .iter()
                    .all(|w| w.remaining >= REQUIRED_STARTS)))
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (value, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(value)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn string(&mut self, major: u8) -> Option<&'a [u8]> {
        let tag = self.byte()?;
        if tag >> 5 != major {
            return None;
        }
        let n = match tag & 31 {
            n @ 0..=23 => n as usize,
            24 => self.byte()? as usize,
            25 => u16::from_be_bytes(self.take(2)?.try_into().ok()?) as usize,
            _ => return None,
        };
        self.take(n)
    }

    fn coordinate(&mut self) -> Option<String> {
        let value = self.string(2)?;
        (value.len() == 32).then(|| B64.encode(value))
    }
}

fn authenticator<'a>(data: &'a [u8], site: &str, register: bool) -> Option<(u32, &'a [u8])> {
    let (head, rest) = data.split_at_checked(37)?;
    let flags = head[32];
    if head[..32] != Sha256::digest(site.strip_prefix("https://")?)[..]
        || flags & 0x05 != 0x05
        || (flags & 0x40 != 0) != register
        || (!register && flags & 0x80 != 0)
        || flags & 0x18 == 0x10
    {
        return None;
    }
    Some((u32::from_be_bytes(head[33..].try_into().ok()?), rest))
}

fn p1363(der: &[u8]) -> Option<[u8; 64]> {
    let mut input = Bytes(der);
    if !(8..=72).contains(&der.len())
        || input.byte()? != 0x30
        || input.byte()? as usize != der.len() - 2
    {
        return None;
    }
    let mut out = [0; 64];
    for half in out.as_chunks_mut::<32>().0 {
        if input.byte()? != 2 {
            return None;
        }
        let n = input.byte()? as usize;
        let integer = input.take(n)?;
        let magnitude = match integer {
            [0, high, ..] if *high >= 128 => &integer[1..],
            [1..=127, ..] => integer,
            _ => return None,
        };
        half.get_mut(32usize.checked_sub(magnitude.len())?..)?
            .copy_from_slice(magnitude);
    }
    input.0.is_empty().then_some(out)
}

#[wasm_bindgen]
pub fn passkey_parse_registration(attestation_b64: &str, site: &str, id: &str) -> Option<String> {
    let object = B64.decode(attestation_b64).ok()?;
    let mut bytes = Bytes(&object);
    if bytes.byte()? != 0xa3 {
        return None;
    }
    let (mut fmt, mut stmt, mut data) = (false, false, None);
    for _ in 0..3 {
        match bytes.string(3)? {
            b"fmt" if !fmt && bytes.string(3)? == b"none" => fmt = true,
            b"attStmt" if !stmt && bytes.byte()? == 0xa0 => stmt = true,
            b"authData" if data.is_none() => data = Some(bytes.string(2)?),
            _ => return None,
        }
    }
    if !bytes.0.is_empty() {
        return None;
    }
    let data = data?;
    let (count, rest) = authenticator(data, site, true)?;
    let mut key = Bytes(rest);
    key.take(16)?;
    let size = u16::from_be_bytes(key.take(2)?.try_into().ok()?) as usize;
    if !(1..=256).contains(&size) || B64.encode(key.take(size)?) != id || key.byte()? != 0xa5 {
        return None;
    }
    let (mut kty, mut alg, mut curve, mut x, mut y) = (false, false, false, None, None);
    for _ in 0..5 {
        match key.byte()? {
            1 if !kty && key.byte()? == 2 => kty = true,
            3 if !alg && key.byte()? == 0x26 => alg = true,
            0x20 if !curve && key.byte()? == 1 => curve = true,
            0x21 if x.is_none() => x = Some(key.coordinate()?),
            0x22 if y.is_none() => y = Some(key.coordinate()?),
            _ => return None,
        }
    }
    if data[32] & 0x80 != 0 {
        let mut protection = false;
        let mut secret = false;
        let fields = key.byte()?.checked_sub(0xa0)?;
        if !(1..=2).contains(&fields) {
            return None;
        }
        for _ in 0..fields {
            match key.string(3)? {
                b"credProtect" if !protection && matches!(key.byte()?, 1..=3) => protection = true,
                b"hmac-secret" if !secret && matches!(key.byte()?, 0xf4 | 0xf5) => secret = true,
                _ => return None,
            }
        }
    }
    if !key.0.is_empty() {
        return None;
    }
    Some(json!({"x": x?, "y": y?, "count": count}).to_string())
}

#[wasm_bindgen]
pub fn passkey_parse_assertion(
    auth_data_b64: &str,
    sig_b64: &str,
    client_raw: &[u8],
    site: &str,
) -> Option<String> {
    let mut message = B64.decode(auth_data_b64).ok()?;
    let (count, rest) = authenticator(&message, site, false)?;
    if !rest.is_empty() {
        return None;
    }
    let sig = p1363(&B64.decode(sig_b64).ok()?)?;
    message.extend_from_slice(&Sha256::digest(client_raw));
    Some(
        json!({
            "count": count,
            "sig": B64.encode(sig),
            "msg": B64.encode(message),
        })
        .to_string(),
    )
}

#[wasm_bindgen]
pub fn valid_passkey_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 342 && B64.decode(id).is_ok_and(|v| v.len() <= 256)
}

#[wasm_bindgen]
pub fn b64url_decode(value: &str) -> Option<Vec<u8>> {
    B64.decode(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boat_limits_and_sandbox_ownership() {
        let limits = json!({"ok":true,"canStart":true,"activeSandboxes":1,"maxActiveSandboxes":2,
            "planIncluded":{"vmHoursRemaining":2,"periodEnd":"2027-01-01T00:00:00Z"},
            "keepGoing":{"enabled":false,"mode":"wallet"},"wallet":{"balanceDollars":42},
            "nextStartDollars":0,"starts":{"minute":{"remaining":3},"hour":{"remaining":3},"day":{"remaining":3}}});
        assert!(boat_included(limits.to_string().as_bytes(), 0.0, true));
        let mut paid = limits.clone();
        paid["keepGoing"] = json!({"enabled": true});
        assert!(!boat_included(paid.to_string().as_bytes(), 0.0, true));
        assert!(!boat_included(paid.to_string().as_bytes(), 0.0, false));
        let info = json!({"ok":true,"sandbox":{"id":"fixture","team":null,"access":"owner",
            "subdomain":"test","type":"default","billingMultiplier":1,"state":"stopped",
            "snapshotAvailable":true,"stoppedAt":"1970-01-01T00:01:00Z","archiveAfter":null,
            "stop":{"status":"completed"}}});
        assert_eq!(
            boat_inspect(
                info.to_string().as_bytes(),
                "fixture",
                "https://test-8787.on.boat.dev"
            )
            .as_deref(),
            Some(r#"{"kind":"off","stoppedAt":60000}"#)
        );
    }

    #[test]
    fn webauthn_cbor_and_der_parsers_are_strict() {
        const SITE: &str = "https://home.example.com";
        let header = |flags: u8| {
            let mut data = Sha256::digest("home.example.com").to_vec();
            data.extend([flags, 0, 1, 2, 3]);
            data
        };
        assert_eq!(
            authenticator(&header(0x1d), SITE, false).unwrap().0,
            0x010203
        );
        assert!(authenticator(&header(5), "https://example.com", false).is_none());
        assert!(authenticator(&header(5)[..36], SITE, false).is_none());
        for flags in [0, 1, 4, 0x15, 0x45, 0x85] {
            assert!(authenticator(&header(flags), SITE, false).is_none());
        }

        let mut data = header(0x45);
        data.extend([0; 16]);
        data.extend([0, 2, 7, 9, 0xa5, 1, 2, 3, 0x26, 0x20, 1, 0x21, 0x58, 32]);
        data.extend([3; 32]);
        data.extend([0x22, 0x58, 32]);
        data.extend([4; 32]);
        let mut object = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58".to_vec();
        object.push(data.len() as u8);
        let offset = object.len();
        object.extend(data);
        let id = B64.encode([7, 9]);
        let parse = |raw: &[u8], site: &str, cid: &str| {
            passkey_parse_registration(&B64.encode(raw), site, cid)
        };
        assert_eq!(
            parse(&object, SITE, &id).as_deref(),
            Some(
                json!({"x": B64.encode([3; 32]), "y": B64.encode([4; 32]), "count": 0x010203})
                    .to_string()
                    .as_str()
            )
        );
        assert!(parse(&object, SITE, "AA").is_none());
        assert!(parse(&object, "https://other.example.com", &id).is_none());
        for n in 0..object.len() {
            assert!(parse(&object[..n], SITE, &id).is_none());
        }
        for (i, bad) in [
            (32, 5),
            (32, 0x41),
            (32, 0x44),
            (53, 1),
            (57, 0xa4),
            (59, 1),
            (61, 0x27),
            (63, 2),
            (66, 31),
            (99, 0x21),
            (101, 33),
        ] {
            let mut altered = object.clone();
            altered[offset + i] = bad;
            assert!(parse(&altered, SITE, &id).is_none(), "{i}");
        }
        let mut extended = object.clone();
        let extension = b"\xa1\x6bcredProtect\x02";
        extended[offset + 32] |= 0x80;
        extended[offset - 1] += extension.len() as u8;
        extended.extend(extension);
        assert!(parse(&extended, SITE, &id).is_some());
        extended.pop();
        assert!(parse(&extended, SITE, &id).is_none());
        object.push(0);
        assert!(parse(&object, SITE, &id).is_none());

        let mut valid = vec![0x30, 38, 2, 33, 0];
        valid.extend([0x80; 32]);
        valid.extend([2, 1, 1]);
        let raw = p1363(&valid).unwrap();
        assert_eq!(raw[..32], [0x80; 32]);
        assert_eq!(raw[32..63], [0; 31]);
        assert_eq!(raw[63], 1);
        for n in 0..valid.len() {
            assert!(p1363(&valid[..n]).is_none());
        }
        valid[4] = 1;
        assert!(p1363(&valid).is_none());
        for bad in [
            vec![0x30, 6, 2, 1, 0, 2, 1, 1],
            vec![0x30, 6, 2, 1, 1, 2, 1, 0],
            vec![0x30, 6, 2, 1, 128, 2, 1, 1],
            vec![0x30, 7, 2, 2, 0, 1, 2, 1, 1],
            vec![0x30, 7, 2, 1, 1, 2, 1, 1, 0],
            vec![0x30, 6, 2, 1, 1, 2, 1, 1, 0],
            vec![0x30, 0x81, 6, 2, 1, 1, 2, 1, 1],
            vec![0x30, 7, 2, 0x81, 1, 1, 2, 1, 1],
            vec![0x30, 6, 2, 0, 2, 2, 1, 1],
            vec![0x31, 6, 2, 1, 1, 2, 1, 1],
        ] {
            assert!(p1363(&bad).is_none(), "{bad:?}");
        }
        assert!(bookmark_origin("https://bookmark.example.com"));
        assert!(!bookmark_origin("https://fixture.example.workers.dev"));
        assert!(!bookmark_origin("https://home.local"));
    }
}
