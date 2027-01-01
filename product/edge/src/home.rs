use crate::prefs::PowerPrefs;
use crate::transport::{Io, Reply, Result};
use omb_home::{self as home, BrowserOwner, PowerReport, Signer, Signing};
use serde::Deserialize;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

fn valid<T>(value: std::result::Result<T, home::Error>) -> Result<T> {
    value.map_err(|_| JsValue::NULL)
}

/// A stock invitation cookie session from personal Cloud Home has no `owner`
/// email field. When its edge registry grant expired, was revoked, or was
/// evicted while Home still accepts the cookie, an authenticated bookmark
/// owner visiting `/` falls through to mint a verified browser owner session
/// instead of failing with 503.
fn paired_cookie_session(status: u16, body: &[u8]) -> bool {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PairedSession<'a> {
        kind: &'a str,
        via: &'a str,
        id: &'a str,
        #[serde(default)]
        owner: Option<&'a str>,
        #[serde(default)]
        email: Option<&'a str>,
        #[serde(default)]
        team: Option<Value>,
        #[serde(default)]
        hosted: bool,
        cloud_home: bool,
        #[serde(default)]
        cloud_guest: bool,
        scopes: Vec<&'a str>,
    }

    status == 200
        && serde_json::from_slice::<PairedSession>(body).is_ok_and(|s| {
            s.kind == "session"
                && s.via == "cookie"
                && !s.id.is_empty()
                && s.owner.is_none()
                && s.email.is_none()
                && s.team.is_none()
                && !s.hosted
                && s.cloud_home
                && !s.cloud_guest
                && s.scopes.contains(&"admin")
                && s.scopes.contains(&"client")
        })
}

impl Io {
    pub(crate) async fn app(&self, request: home::Request, until: i64) -> Result<Reply> {
        let mut headers = json!({"x-omb-runtime":self.setting("RUNTIME_TOKEN")});
        let mut cookies = format!("_port_auth={}", self.setting("BOAT_PORT_AUTH"));
        for (name, value) in request.headers() {
            if *name == "cookie" {
                cookies.push_str(&format!("; {value}"));
            } else {
                headers[*name] = Value::String(value.clone());
            }
        }
        headers["cookie"] = Value::String(cookies);
        let mut options = json!({"method":request.method(),"headers":headers});
        if !request.body().is_empty() {
            options["body"] = Value::String(
                std::str::from_utf8(request.body())
                    .map_err(|_| JsValue::NULL)?
                    .into(),
            );
        }
        self.call(
            &format!("{}{}", self.setting("BOAT_ORIGIN"), request.target()),
            options,
            until.min(self.ms() + 3000),
            65536,
        )
        .await
    }

    pub async fn healthy(&self, until: i64) -> bool {
        self.app(home::readiness(), until)
            .await
            .is_ok_and(|r| home::parse_readiness(r.status, &r.body).is_ok() && self.ms() < until)
    }

    pub(crate) fn signed(
        &self,
        build: impl FnOnce(&Signer<'_>, Signing<'_>) -> home::Request,
    ) -> Result<home::Request> {
        let secret = self.setting("OMB_CLOUD_BOOTSTRAP_SECRET");
        let nonce = self.nonce();
        Ok(build(
            &valid(Signer::new(&secret))?,
            valid(Signing::new(self.ms() as u64 / 1000, &nonce))?,
        ))
    }

    pub async fn sleep(&self, until: i64) -> Result<Option<home::SleepDecision>> {
        let idle = PowerPrefs::load(self)?.idle()?;
        let req = self.signed(|signer, s| signer.sleep(Some(idle), s))?;
        let r = self.app(req, until).await?;
        // The runtime's proxy can refuse before Home sees the signed
        // request. Stock Home's own conflict carries a JSON busy report.
        if r.status == 409 && r.body.is_empty() {
            return Ok(None);
        }
        valid(home::parse_sleep(r.status, &r.body)).map(Some)
    }

    pub async fn power(&self, until: i64) -> Result<PowerReport> {
        self.power_with(PowerPrefs::load(self)?, until).await
    }

    pub(crate) async fn power_with(&self, prefs: PowerPrefs, until: i64) -> Result<PowerReport> {
        let idle = prefs.idle()?;
        let req = self.signed(|signer, s| signer.power(Some(idle), s))?;
        let r = self.app(req, until).await?;
        let report = valid(home::parse_power(r.status, &r.body))?;
        if report.at.abs_diff(self.ms() as u64) > 30_000 || self.ms() >= until {
            return Err(JsValue::NULL);
        }
        Ok(report)
    }
}

#[wasm_bindgen]
pub async fn session(
    io: Io,
    method: &str,
    app_document: bool,
    cookies: &str,
    upgrade: bool,
    site: &str,
    bookmark_cookie_visit: bool,
) -> Result<Option<String>> {
    if method != "GET" || !app_document || upgrade {
        return Ok(None);
    }
    // The paired app's cookie already authenticates to Home. Its session
    // has a different identity from the signed browser owner session.
    if bookmark_cookie_visit && crate::phone::desktop_session(&io, cookies, false)?.is_some() {
        return Ok(None);
    }
    let until = io.ms() + 10_000;
    let email = io.setting("OWNER_EMAIL");
    let owner = valid(BrowserOwner::new(&email))?;
    let session_cookies = cookies
        .split(';')
        .map(str::trim)
        .filter(|v| v.starts_with("omb_session_"))
        .collect::<Vec<_>>()
        .join("; ");
    let revision = crate::phone::browser_revision(&io)?;
    if !session_cookies.is_empty() {
        let url = format!("{}/api/auth/session", io.setting("BOAT_ORIGIN"));
        let r = io
            .call(
                &url,
                json!({"method":"GET","headers":{
            "x-omb-runtime":io.setting("RUNTIME_TOKEN"),
            "cookie":format!("_port_auth={}; {session_cookies}",io.setting("BOAT_PORT_AUTH"))}}),
                io.ms() + 2500,
                65536,
            )
            .await?;
        if !matches!(r.status, 401 | 403) {
            match home::parse_browser_session(r.status, &r.body, &owner) {
                Ok(existing) => {
                    if existing.expires_at() > io.ms() as u64 {
                        if let Some(cookie) = crate::phone::desktop_cookie(cookies)
                            && personal_browser(&r.body)
                        {
                            crate::phone::remember_browser(&io, site, cookie, &existing, revision)?;
                        }
                        return Ok(None);
                    }
                }
                Err(_) if bookmark_cookie_visit && paired_cookie_session(r.status, &r.body) => {}
                Err(_) => return Err(JsValue::NULL),
            }
        }
    }
    let req = io.signed(|signer, s| signer.browser_pairing(&owner, s))?;
    let r = io.app(req, until).await?;
    let pairing = valid(home::parse_browser_pairing(r.status, &r.body))?;
    let req = valid(home::redeem_browser(&pairing, io.ms() as u64))?;
    let r = io.app(req, until).await?;
    let redemption = valid(home::parse_browser_redemption(
        r.status,
        &r.body,
        r.cookies.iter().map(String::as_str),
        &owner,
    ))?;
    let r = io
        .app(home::browser_session(&redemption.cookie), until)
        .await?;
    let active = valid(home::parse_browser_session(r.status, &r.body, &owner))?;
    if !active.same_session(&redemption.session)
        || active.expires_at() <= io.ms() as u64
        || io.ms() >= until
    {
        return Err(JsValue::NULL);
    }
    if personal_browser(&r.body) {
        crate::phone::remember_browser(
            &io,
            site,
            redemption.cookie.request_cookie(),
            &active,
            revision,
        )?;
    }
    Ok(Some(redemption.cookie.set_cookie().to_owned()))
}

fn personal_browser(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|session| {
        session["team"].is_null()
            && session["email"].is_null()
            && matches!(session["hosted"], Value::Null | Value::Bool(false))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_cookie_session_matches_only_personal_invitation_sessions() {
        let valid_body = br#"{"kind":"session","via":"cookie","id":"sess-1","scopes":["admin","client"],"cloudHome":true,"expiresAt":1800000000000}"#;
        assert!(paired_cookie_session(200, valid_body));
        assert!(!paired_cookie_session(500, valid_body));
        for rejected in [
            br#"{"kind":"session","via":"cookie","id":"sess-1","owner":"other@example.test","scopes":["admin","client"],"cloudHome":true}"#.as_slice(),
            br#"{"kind":"session","via":"cookie","id":"sess-1","email":"other@example.test","scopes":["admin","client"],"cloudHome":true}"#.as_slice(),
            br#"{"kind":"session","via":"cookie","id":"sess-1","team":{"name":"T"},"scopes":["admin","client"],"cloudHome":true}"#.as_slice(),
            br#"{"kind":"session","via":"cookie","id":"sess-1","hosted":true,"scopes":["admin","client"],"cloudHome":true}"#.as_slice(),
            br#"{"kind":"session","via":"cookie","id":"sess-1","cloudGuest":true,"scopes":["admin","client"],"cloudHome":true}"#.as_slice(),
            br#"{"kind":"session","via":"cookie","id":"sess-1","scopes":["client"],"cloudHome":true}"#.as_slice(),
            br#"{"kind":"session","via":"bearer","id":"sess-1","scopes":["admin","client"],"cloudHome":true}"#.as_slice(),
            br#"{"kind":"session","via":"cookie","id":"sess-1","scopes":["admin","client"],"cloudHome":false}"#.as_slice(),
            b"not-json".as_slice(),
        ] {
            assert!(
                !paired_cookie_session(200, rejected),
                "{}",
                String::from_utf8_lossy(rejected)
            );
        }
    }
}
