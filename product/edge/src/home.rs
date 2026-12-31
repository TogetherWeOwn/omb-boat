use crate::transport::{Io, Reply, Result};
use omb_home::{self as home, BrowserOwner, PowerReport, Signer, Signing};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

fn valid<T>(value: std::result::Result<T, home::Error>) -> Result<T> {
    value.map_err(|_| JsValue::NULL)
}

impl Io {
    async fn app(&self, request: home::Request, until: i64) -> Result<Reply> {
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

    fn signed(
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

    pub async fn sleep(&self, until: i64) -> Result<home::SleepDecision> {
        let req = self.signed(|signer, s| signer.sleep(None, s))?;
        let r = self.app(req, until).await?;
        valid(home::parse_sleep(r.status, &r.body))
    }

    pub async fn power(&self, until: i64) -> Result<PowerReport> {
        let req = self.signed(|signer, s| signer.power(None, s))?;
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
    path: &str,
    cookies: &str,
    upgrade: bool,
    bookmark_cookie_visit: bool,
) -> Result<Option<String>> {
    if method != "GET" || path != "/" || upgrade {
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
            let existing = valid(home::parse_browser_session(r.status, &r.body, &owner))?;
            if existing.expires_at() > io.ms() as u64 {
                return Ok(None);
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
    Ok(Some(redemption.cookie.set_cookie().to_owned()))
}
