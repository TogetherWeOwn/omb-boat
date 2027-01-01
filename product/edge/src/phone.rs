//! Native admission is an extra check before a potential Boat start. Only Home
//! issues, redeems and authorizes credentials. Never persist the credentials.
use crate::transport::{Io, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use wasm_bindgen::prelude::*;

const KEY: &str = "phone/v1";
const MINUTE: i64 = 60_000;
const DAY: i64 = MINUTE * 1440;

pub fn bearer(header: &str) -> Option<&str> {
    let token = header.strip_prefix("Bearer omb_sess_")?;
    crate::auth::key_shape(token).then_some(token)
}

pub(crate) fn session_cookies(cookies: &str) -> impl Iterator<Item = &str> {
    cookies
        .split(';')
        .map(str::trim)
        .filter(|v| v.starts_with("omb_session_"))
}

/// Only one stock cookie may select a desktop grant. The full name and
/// value are bound together. Unrelated cookies are never sent on this route.
pub fn desktop_cookie(cookies: &str) -> Option<&str> {
    let mut found = session_cookies(cookies);
    let pair = found.next()?;
    let (name, token) = pair.split_once('=')?;
    (found.next().is_none()
        && name.len() <= 32
        && identifier(name)
        && crate::auth::key_shape(token.strip_prefix("omb_sess_")?))
    .then_some(pair)
}

#[wasm_bindgen]
pub fn desktop_session(io: &Io, cookies: &str, revoke: bool) -> Result<Option<String>> {
    let Some(pair) = desktop_cookie(cookies) else {
        return Ok(None);
    };
    let mut r = Registry::read(io)?;
    let Some(id) = find(&r.devices, &tag(io, "desktop", pair)) else {
        return Ok(None);
    };
    if revoke {
        let id = id.to_owned();
        r.remove(&id);
        r.save(io)?;
    }
    Ok(Some(pair.to_owned()))
}

fn invitation(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(key) = value.strip_prefix("omb_pair_") {
        return crate::auth::key_shape(key).then(|| value.to_owned());
    }
    // Stock normalizes separators in typed codes only. The original JSON
    // still goes to Home, including the exact case of opaque credentials.
    let mut code = value.to_uppercase();
    code.retain(|c| c.is_ascii_alphanumeric());
    (code.len() == 12
        && code
            .bytes()
            .all(|c| b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(&c)))
    .then_some(code)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairRequest {
    code: Option<String>,
    credential: Option<String>,
    pair_request_id: Option<String>,
    attempt_id: Option<String>,
    #[serde(default)]
    browser: bool,
    #[serde(default)]
    cookie: bool,
}

impl PairRequest {
    fn parse(io: &Io, path: &str, body: &str, desktop: bool) -> Option<(String, Option<String>)> {
        let input: Self = serde_json::from_str(body).ok()?;
        if input.browser || input.cookie != desktop || (desktop && path != "/api/auth/pair") {
            return None;
        }
        let (secret, retry) = match path {
            "/api/pair" => (input.credential.or(input.code)?, input.pair_request_id),
            "/api/auth/pair" => (input.code?, input.attempt_id),
            _ => return None,
        };
        let secret = if secret.contains("://") {
            io.pairing_link(secret.trim())?
        } else {
            secret
        };
        Some((
            invitation(&secret)?,
            retry.filter(|s| (8..=64).contains(&s.len()) && identifier(s)),
        ))
    }
}

fn identifier(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offer {
    id: String,
    code: String,
    credential: String,
    expires_at: i64,
}
#[derive(Deserialize)]
struct Paired {
    token: Option<String>,
    session: Option<Session>,
    device: Option<Session>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    id: String,
    expires_at: Option<i64>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ticket {
    ticket: String,
    expires_at: i64,
}

#[derive(Serialize, Deserialize)]
struct Grant {
    id: String,
    digest: String,
    until: i64,
    // Legacy device fingerprints cannot distinguish cookie from bearer grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    desktop: Option<bool>,
}

#[derive(Default, Serialize, Deserialize)]
struct Registry {
    scope: String,
    invites: Vec<Grant>,
    devices: Vec<Grant>,
    retries: Vec<Grant>,
    tickets: Vec<Grant>,
    discovery: Option<Discovery>,
    #[serde(default)]
    browsers: Vec<Grant>,
    #[serde(default)]
    browser_revision: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Discovery {
    environment_id: String,
    version: String,
    capabilities: Capabilities,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    remote_sessions: bool,
    jobs: bool,
    cloud_home: bool,
    self_update: String,
}

#[wasm_bindgen]
pub fn phone_discovery(io: &Io) -> Result<Option<String>> {
    let registry = Registry::read(io)?;
    if (registry.invites.is_empty() && registry.devices.is_empty())
        || io.read("paused")?.is_some_and(|s| s != "no")
    {
        return Ok(None);
    }
    let Some(discovery) = registry.discovery else {
        return Ok(None);
    };
    let mut reply = serde_json::to_value(discovery).map_err(|_| JsValue::NULL)?;
    reply["label"] =
        serde_json::json!(io.setting("BOOKMARK_ORIGIN").trim_start_matches("https://"));
    Ok(Some(reply.to_string()))
}

fn find<'a>(list: &'a [Grant], key: &str) -> Option<&'a str> {
    list.iter().find(|g| g.digest == key).map(|g| g.id.as_str())
}

fn add(list: &mut Vec<Grant>, limit: usize, id: &str, digest: String, until: i64) {
    list.push(Grant {
        id: id.into(),
        digest,
        until,
        desktop: None,
    });
    if list.len() > limit {
        list.remove(0);
    }
}

impl Registry {
    fn read(io: &Io) -> Result<Self> {
        let mut r: Self = match io.read(KEY)? {
            Some(data) => serde_json::from_str(&data).map_err(|_| JsValue::NULL)?,
            None => Self::default(),
        };
        let scope = tag(io, "scope", "v1");
        if r.scope != scope {
            return Ok(Self {
                scope,
                ..Self::default()
            });
        }
        let now = io.ms();
        for list in [
            &mut r.invites,
            &mut r.devices,
            &mut r.retries,
            &mut r.tickets,
            &mut r.browsers,
        ] {
            list.retain(|g| g.until > now);
        }
        Ok(r)
    }
    fn save(&self, io: &Io) -> Result<()> {
        io.write(
            KEY,
            &serde_json::to_string(self).map_err(|_| JsValue::NULL)?,
        )
    }
    fn remove(&mut self, id: &str) {
        for list in [&mut self.devices, &mut self.retries, &mut self.tickets] {
            list.retain(|g| g.id != id);
        }
    }
}

pub fn active_counts(io: &Io) -> Result<serde_json::Value> {
    let r = Registry::read(io)?;
    let count = |kind| r.devices.iter().filter(|g| g.desktop == kind).count();
    Ok(serde_json::json!({
        "browsers": r.browsers.len(), "phones": count(Some(false)),
        "desktops": count(Some(true)), "unclassified": count(None),
        "botLinks": crate::bot_link::active_count(io)?,
    }))
}

pub fn browser_revision(io: &Io) -> Result<u64> {
    Ok(Registry::read(io)?.browser_revision)
}

fn browser_tag(io: &Io, site: &str, cookie: &str) -> String {
    tag(io, "browser", &format!("{site}\n{cookie}"))
}

pub fn browser_grant(io: &Io, site: &str, cookie: &str) -> Result<bool> {
    Ok(find(
        &Registry::read(io)?.browsers,
        &browser_tag(io, site, cookie),
    )
    .is_some())
}

pub fn remember_browser(
    io: &Io,
    site: &str,
    cookie: &str,
    session: &omb_home::BrowserSession,
    revision: u64,
) -> Result<()> {
    let mut registry = Registry::read(io)?;
    if registry.browser_revision != revision || !identifier(session.id()) {
        return Ok(());
    }
    let digest = browser_tag(io, site, cookie);
    let until = i64::try_from(session.expires_at()).map_err(|_| JsValue::NULL)?;
    if registry
        .browsers
        .iter()
        .any(|grant| grant.digest == digest && grant.id == session.id() && grant.until == until)
    {
        return Ok(());
    }
    registry.browsers.retain(|grant| grant.digest != digest);
    add(
        &mut registry.browsers,
        BROWSER_LIMIT,
        session.id(),
        digest,
        until,
    );
    registry.save(io)
}

const BROWSER_LIMIT: usize = 32;

#[wasm_bindgen]
pub fn browser_reload_hint() -> String {
    format!(
        "Reload Home to register this browser again. Home remembers up to {BROWSER_LIMIT} browser sessions for background reads."
    )
}

#[wasm_bindgen]
pub fn revoke_browser(io: &Io, site: &str, cookies: &str) -> Result<()> {
    let Some(cookie) = desktop_cookie(cookies) else {
        return Ok(());
    };
    let mut registry = Registry::read(io)?;
    let digest = browser_tag(io, site, cookie);
    registry.browsers.retain(|grant| grant.digest != digest);
    registry.browser_revision += 1;
    registry.save(io)
}

pub fn lending_device(io: &Io, cookie: &str) -> Result<Option<(String, String, String)>> {
    let r = Registry::read(io)?;
    let Some(id) = find(&r.devices, &tag(io, "desktop", cookie)) else {
        return Ok(None);
    };
    Ok(r.discovery
        .map(|d| (id.to_owned(), d.environment_id, d.version)))
}

fn tag(io: &Io, purpose: &str, value: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(io.setting("OWNER_KEY").as_bytes()).unwrap();
    for field in [
        "omb-phone-v1",
        &io.setting("BOOKMARK_ORIGIN"),
        &io.setting("BOAT_MACHINE_ID"),
        purpose,
        value,
    ] {
        mac.update(field.as_bytes());
        mac.update(&[0]);
    }
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

// Only successful stock responses to authenticated browser requests create
// invitations. Both representations refer to the same single-use window.
#[wasm_bindgen]
pub fn phone_offer(io: &Io, response: &str, descriptor: &str) -> Result<()> {
    let offer: Offer = serde_json::from_str(response).map_err(|_| JsValue::NULL)?;
    if !identifier(&offer.id) || offer.expires_at <= io.ms() {
        return Err(JsValue::NULL);
    }
    let mut r = Registry::read(io)?;
    // The unsigned stock descriptor contains extra optional fields. Never
    // send its server name, operating system or extension settings.
    if let Some(discovery) = serde_json::from_str::<Discovery>(descriptor)
        .ok()
        .filter(|d| {
            identifier(&d.environment_id)
                && d.version.len() <= 100
                && d.capabilities.remote_sessions
                && d.capabilities.cloud_home
                && d.capabilities.self_update == "operator"
        })
    {
        r.discovery = Some(discovery);
    }
    let until = offer.expires_at.min(io.ms() + DAY);
    for value in [offer.code, offer.credential] {
        let code = invitation(&value).ok_or(JsValue::NULL)?;
        add(
            &mut r.invites,
            32,
            &offer.id,
            tag(io, "offer", &code),
            until,
        );
    }
    r.save(io)
}

// On the response path re-read the registry after the network await. A
// concurrent cancellation, expiry or revocation must still win.
#[wasm_bindgen]
pub fn phone_pair(
    io: &Io,
    path: &str,
    body: &str,
    response: Option<String>,
    cookie: Option<String>,
) -> Result<bool> {
    let desktop = cookie.is_some();
    let Some((code, attempt)) = PairRequest::parse(io, path, body, desktop) else {
        return Ok(false);
    };
    let mut r = Registry::read(io)?;
    let invite = tag(io, "offer", &code);
    let purpose = if desktop { "desktop-retry" } else { "retry" };
    let retry = attempt.map(|v| tag(io, purpose, &format!("{path}\n{code}\n{v}")));
    let original = find(&r.invites, &invite).map(str::to_owned);
    let replay = retry.as_ref().and_then(|v| find(&r.retries, v));
    if original.is_none() && replay.is_none() {
        return Ok(false);
    }
    let Some(reply) = response else {
        return Ok(true);
    };
    let pair: Paired = serde_json::from_str(&reply).map_err(|_| JsValue::NULL)?;
    let device = match path {
        "/api/pair" => pair.device,
        "/api/auth/pair" => pair.session,
        _ => None,
    }
    .ok_or(JsValue::NULL)?;
    let digest = match (cookie, pair.token) {
        (Some(header), None) if device.expires_at.is_some() => {
            let verified = omb_home::SessionCookie::parse(&header).map_err(|_| JsValue::NULL)?;
            let pair = desktop_cookie(verified.request_cookie()).ok_or(JsValue::NULL)?;
            tag(io, "desktop", pair)
        }
        (None, Some(token)) => {
            let secret = token
                .strip_prefix("omb_sess_")
                .filter(|s| crate::auth::key_shape(s))
                .ok_or(JsValue::NULL)?;
            tag(io, "device", secret)
        }
        _ => return Ok(false),
    };
    let until = device
        .expires_at
        .unwrap_or(io.ms() + 30 * DAY)
        .min(io.ms() + 30 * DAY);
    if !identifier(&device.id) || until <= io.ms() {
        return Ok(false);
    }
    if let Some(id) = original {
        r.invites.retain(|g| g.id != id);
        add(&mut r.devices, 32, &device.id, digest, until);
        if let Some(grant) = r.devices.last_mut() {
            grant.desktop = Some(desktop);
        }
        if let Some(key) = retry {
            add(&mut r.retries, 32, &device.id, key, io.ms() + MINUTE);
        }
        r.save(io)?;
        return Ok(true);
    }
    Ok(replay == Some(device.id.as_str()) && find(&r.devices, &digest) == replay)
}

#[wasm_bindgen]
pub fn phone_device(io: &Io, auth: &str, ticket: Option<String>) -> Result<bool> {
    let mut r = Registry::read(io)?;
    if let Some(secret) = bearer(auth) {
        return Ok(ticket.is_none() && find(&r.devices, &tag(io, "device", secret)).is_some());
    }
    let Some(ticket) = ticket else {
        return Ok(false);
    };
    if !auth.is_empty() || ticket.len() != 41 || !ticket.starts_with("omb_tick_") {
        return Ok(false);
    }
    let key = tag(io, "ticket", &ticket);
    let Some(id) = find(&r.tickets, &key) else {
        return Ok(false);
    };
    if !r.devices.iter().any(|g| g.id == id) {
        return Ok(false);
    }
    r.tickets.retain(|g| g.digest != key);
    r.save(io)?;
    Ok(true)
}

#[wasm_bindgen]
pub fn phone_ticket(io: &Io, auth: &str, response: &str) -> Result<()> {
    let mut r = Registry::read(io)?;
    let token = bearer(auth).ok_or(JsValue::NULL)?;
    let id = find(&r.devices, &tag(io, "device", token)).ok_or(JsValue::NULL)?;
    let ticket: Ticket = serde_json::from_str(response).map_err(|_| JsValue::NULL)?;
    add(
        &mut r.tickets,
        64,
        id,
        tag(io, "ticket", &ticket.ticket),
        ticket.expires_at.min(io.ms() + 5 * MINUTE),
    );
    r.save(io)
}

#[wasm_bindgen]
pub fn phone_revoke(io: &Io, path: &str, auth: &str) -> Result<()> {
    let mut r = Registry::read(io)?;
    if let Some(id) = path.strip_prefix("/api/auth/pairing/") {
        r.invites.retain(|g| g.id != id);
    } else if let Some(id) = path.strip_prefix("/api/auth/sessions/") {
        r.remove(id);
        r.browsers.retain(|grant| grant.id != id);
        r.browser_revision += 1;
    } else if let Some(secret) = bearer(auth)
        && let Some(id) = find(&r.devices, &tag(io, "device", secret)).map(str::to_owned)
    {
        r.remove(&id)
    }
    r.save(io)
}
