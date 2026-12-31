use crate::{Result, local::Config};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::time::Duration;
use ureq::{Agent, config::Config as HttpConfig, http};

const LIMIT: u64 = 512 * 1024;
const ROUTINES: &str = "/api/routines";

#[derive(Default)]
pub struct Reply {
    pub status: u16,
    pub headers: http::HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json<T: DeserializeOwned>(&self, expected: u16, error: &'static str) -> Result<T> {
        if self.status != expected {
            return Err(error);
        }
        serde_json::from_slice(&self.body).map_err(|_| error)
    }
}

pub struct Http(Agent);

impl Http {
    pub fn new() -> Self {
        Self(Agent::new_with_config(
            HttpConfig::builder()
                .https_only(true)
                .max_redirects(0)
                .http_status_as_error(false)
                .proxy(None)
                .timeout_global(Some(Duration::from_secs(12)))
                .build(),
        ))
    }

    pub fn send(
        &self,
        origin: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> Result<Reply> {
        let mut request = http::Request::builder()
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(format!("{origin}{path}"))
            .header("cache-control", "no-store");
        for (key, value) in headers {
            request = request.header(*key, *value);
        }
        let mut response = match body {
            Some(data) => self
                .0
                .run(request.body(data).map_err(|_| "invalid HTTPS request")?),
            None => self
                .0
                .run(request.body(()).map_err(|_| "invalid HTTPS request")?),
        }
        .map_err(|_| "HTTPS exchange failed")?;
        Ok(Reply {
            status: response.status().as_u16(),
            headers: response.headers().clone(),
            body: response
                .body_mut()
                .with_config()
                .limit(LIMIT)
                .read_to_vec()
                .map_err(|_| "could not read bounded HTTPS response")?,
        })
    }
}

pub trait Web: Sync {
    fn request(&self, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Result<Reply>;
}

pub struct Bookmark<'a, W> {
    pub config: &'a Config,
    pub web: &'a W,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    boat_machine_id: String,
    pub resume_requests: u64,
    pub resume_accepted: u64,
    pub stop_requests: u64,
    pub paused: bool,
    #[serde(deserialize_with = "present_alarm")]
    pub wake_at: Option<u64>,
    pub generation: u64,
}

fn present_alarm<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u64>, D::Error> {
    Option::deserialize(deserializer)
}

impl Status {
    pub fn verify_resumes(&self, before: &Self, count: u64) -> Result<()> {
        if self.resume_requests.checked_sub(before.resume_requests) != Some(count)
            || self.resume_accepted.checked_sub(before.resume_accepted) != Some(count)
        {
            return Err("edge resume requests and acceptances disagree with the drill");
        }
        Ok(())
    }
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
pub struct Pin {
    pub generation: u64,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionReply {
    kind: String,
    via: String,
    cloud_home: bool,
    #[serde(default)]
    cloud_guest: bool,
    id: String,
    owner: String,
    scopes: Vec<String>,
    expires_at: u64,
}

pub struct Session {
    cookies: String,
    pub id: String,
}

impl<W: Web> Bookmark<'_, W> {
    fn export(&self, path: &str) -> Result<Reply> {
        let authorization = format!("Bearer {}", self.config.export_key);
        self.web
            .request(path, &[("authorization", &authorization)], None)
    }

    pub fn status(&self) -> Result<Status> {
        let reply = self.export("/_omb/status")?;
        let status: Status = reply.json(200, "read-only edge status unavailable or invalid")?;
        if status.boat_machine_id != self.config.boat_machine_id {
            return Err("edge status did not bind the exact dedicated Boat sandbox");
        }
        if status.paused
            || status.resume_accepted > status.resume_requests
            || status.wake_at == Some(0)
        {
            return Err("edge is paused or returned inconsistent status");
        }
        Ok(status)
    }

    pub fn pin(&self) -> Result<Pin> {
        let pin: Pin = self
            .export("/_omb/export/head")?
            .json(200, "archive head unavailable")?;
        if pin.generation == 0
            || pin.bytes == 0
            || pin.sha256.len() != 64
            || !pin
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid committed archive pin");
        }
        Ok(pin)
    }

    pub fn verify_anonymous(&self) -> Result<()> {
        let reply = self.web.request("/", &[("accept", "text/html")], None)?;
        if reply.status != 401
            || reply.headers.contains_key("set-cookie")
            || reply.headers.contains_key("location")
        {
            return Err("anonymous bookmark did not show the owner gate");
        }
        Ok(())
    }

    pub fn edge_login(&self) -> Result<String> {
        let reply = self.web.request(
            "/_omb/login",
            &[
                ("origin", &self.config.public_origin),
                ("content-type", "application/x-www-form-urlencoded"),
            ],
            Some(&format!("key={}", self.config.owner_key)),
        )?;
        if reply.status != 303 || !self.local_root(&reply) {
            return Err("owner login did not redirect to the same bookmark");
        }
        secure_cookie(&reply, CookieKind::Edge)?
            .ok_or("owner login did not grant a secure edge cookie")
    }

    fn local_root(&self, reply: &Reply) -> bool {
        let mut locations = reply.headers.get_all("location").iter();
        let location = locations.next().and_then(|value| value.to_str().ok());
        locations.next().is_none()
            && (location == Some("/")
                || location == Some(&format!("{}/", self.config.public_origin)))
    }

    pub fn visit(&self, edge: &str, now: u64) -> Result<Option<Session>> {
        let headers = [("cookie", edge), ("accept", "text/html")];
        let reply = self.web.request("/", &headers, None)?;
        if reply.status == 503 && !reply.headers.contains_key("location") {
            return Ok(None);
        }
        let app_cookie = secure_cookie(&reply, CookieKind::App)?
            .ok_or("bookmark did not grant a secure stock Home cookie")?;
        if reply.status == 303 && self.local_root(&reply) {
            let cookies = format!("{edge}; {app_cookie}");
            let landing =
                self.web
                    .request("/", &[("cookie", &cookies), ("accept", "text/html")], None)?;
            Self::check_landing(&landing)?;
        } else {
            Self::check_landing(&reply)?;
        }
        let cookies = format!("{edge}; {app_cookie}");
        let session: SessionReply = self
            .web
            .request(
                "/api/auth/session",
                &[("cookie", &cookies), ("accept", "application/json")],
                None,
            )?
            .json(200, "stock Home session readback failed")?;
        if session.kind != "session"
            || session.via != "cookie"
            || !session.cloud_home
            || session.cloud_guest
            || session.id.is_empty()
            || session.owner != self.config.owner_email
            || session.expires_at <= now
            || !["admin", "client"]
                .iter()
                .all(|scope| session.scopes.iter().any(|s| s == scope))
        {
            return Err("stock Home did not return a current owner session");
        }
        Ok(Some(Session {
            cookies,
            id: session.id,
        }))
    }

    fn check_landing(reply: &Reply) -> Result<()> {
        let html = reply
            .headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            == Some("text/html");
        if reply.status != 200
            || reply.body.is_empty()
            || !html
            || reply.headers.contains_key("location")
        {
            return Err("stock Home bookmark did not load");
        }
        Ok(())
    }

    fn api(&self, session: &Session, path: &str, body: Option<&str>) -> Result<Reply> {
        let mut headers = vec![
            ("cookie", session.cookies.as_str()),
            ("accept", "application/json"),
        ];
        if body.is_some() {
            headers.push(("origin", &self.config.public_origin));
            headers.push(("content-type", "application/json"));
        }
        self.web.request(path, &headers, body)
    }

    pub fn default_bot(&self, session: &Session) -> Result<String> {
        let reply: Value = self
            .api(session, "/api/bots?messages=0", None)?
            .json(200, "could not read stock Home bots")?;
        if let Some([bot]) = reply["bots"].as_array().map(Vec::as_slice) {
            return text(&bot["id"], "missing stock bot identity").map(str::to_owned);
        }
        Err("the synthetic Home must have exactly one stock bot")
    }

    pub fn routines(&self, session: &Session) -> Result<Vec<Value>> {
        #[derive(Deserialize)]
        struct Routines {
            routines: Vec<Value>,
        }
        let result: Routines = self
            .api(session, ROUTINES, None)?
            .json(200, "could not read stock Home routines")?;
        Ok(result.routines)
    }

    pub fn create(&self, session: &Session, spec: &Routine) -> Result<String> {
        let reply: Value = self
            .api(session, ROUTINES, Some(&spec.body().to_string()))?
            .json(
                201,
                "routine write unconfirmed; reconcile without repeating the POST",
            )?;
        spec.check_pending(&reply["routine"])?;
        text(
            &reply["routine"]["id"],
            "routine acknowledgement has no identity",
        )
        .map(str::to_owned)
    }
}

// Pinned stock definition: server/host/default-watch.ts and server/host/proactive.ts.
pub const STOCK_STARTER_PROMPT: &str = concat!(
    "Keep an eye on my day for me.\n",
    "- Email: pick what I must not miss: mail that needs my reply, mail from someone I meet today, and anything with a deadline. Leave out newsletters, receipts and notifications.\n",
    "- Meetings: before a meeting with other people, prepare me in a few lines: who they are, why we are meeting, what is still open, and one next step.",
);

pub fn stock_starter<'a>(
    routines: &'a [Value],
    bot_id: &str,
    known_ids: &[&str],
) -> Result<Option<&'a str>> {
    let mismatch = "unexpected or modified stock Home routines";
    let mut remaining = routines
        .iter()
        .filter(|routine| !known_ids.iter().any(|id| routine["id"] == *id));
    let starter = remaining.next();
    if remaining.next().is_some()
        || routines.len() != known_ids.len() + usize::from(starter.is_some())
    {
        return Err(mismatch);
    }
    let Some(starter) = starter else {
        return Ok(None);
    };
    let id = text(&starter["id"], mismatch)?;
    let created_at = starter["createdAt"]
        .as_u64()
        .filter(|at| *at > 0)
        .ok_or(mismatch)?;
    let anchor = created_at.checked_add(900_000).ok_or(mismatch)?;
    if starter["nextRunAt"].as_u64().is_none_or(|at| at == 0)
        || starter
            .get("checkedAt")
            .is_some_and(|at| at.as_u64().is_none_or(|at| at == 0))
    {
        return Err(mismatch);
    }

    let mut fields = starter.as_object().ok_or(mismatch)?.clone();
    for runtime in [
        "nextRunAt",
        "checkedAt",
        "checkTrouble",
        "checkTroubleCode",
        "wakeAt",
        "failureStreak",
        "noStartStreak",
        "lastSkippedAt",
        "skippedRuns",
        "weekRuns",
        "warning",
        "checkRunTimes",
    ] {
        fields.remove(runtime);
    }
    if Value::Object(fields)
        != json!({
            "id": id, "name": "Keep an eye on my day", "prompt": STOCK_STARTER_PROMPT,
            "botId": bot_id, "enabled": true, "target": "bot", "runOn": "maus",
            "deliver": "brief", "access": "read-and-draft",
            "durationMinutes": 30, "timeoutMinutes": 15, "attachments": [],
            "checks": ["calendar", "mail", "runs"],
            "schedule": {"type": "interval", "everyMinutes": 15, "anchorAt": anchor},
            "createdAt": created_at, "updatedAt": created_at
        })
    {
        return Err(mismatch);
    }
    Ok(Some(id))
}

pub fn text<'a>(value: &'a Value, error: &'static str) -> Result<&'a str> {
    value.as_str().filter(|s| !s.is_empty()).ok_or(error)
}

#[derive(Clone, Copy)]
enum CookieKind {
    Edge,
    App,
}

fn secure_cookie(reply: &Reply, kind: CookieKind) -> Result<Option<String>> {
    let mut matched = None;
    for header in reply.headers.get_all("set-cookie").iter() {
        let header = header.to_str().map_err(|_| "invalid bookmark cookie")?;
        let mut parts = header.split(';').map(str::trim);
        let pair = parts.next().ok_or("invalid bookmark cookie")?;
        let (name, value) = pair.split_once('=').ok_or("invalid bookmark cookie")?;
        let (name_ok, site) = match kind {
            CookieKind::Edge => (name == "__Host-omb-edge", "SameSite=Strict"),
            CookieKind::App => (
                name.strip_prefix("omb_session_")
                    .and_then(|name| name.split_once('_'))
                    .is_some_and(|(port, id)| {
                        port.parse::<u16>().is_ok_and(|n| n > 0)
                            && !id.is_empty()
                            && id.len() <= 12
                            && id.bytes().all(|b| b.is_ascii_alphanumeric())
                    }),
                "SameSite=Lax",
            ),
        };
        if !name_ok {
            continue;
        }
        let valid_value = !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            && (matches!(kind, CookieKind::Edge) || value.starts_with("omb_sess_"));
        let attrs: Vec<_> = parts.collect();
        let required = ["Secure", "HttpOnly", "Path=/", site];
        let valid_attrs = required.iter().all(|key| {
            attrs
                .iter()
                .filter(|part| part.eq_ignore_ascii_case(key))
                .count()
                == 1
        }) && attrs.len() == 5
            && attrs.iter().any(|attr| {
                attr.to_ascii_lowercase()
                    .strip_prefix("max-age=")
                    .and_then(|age| age.parse::<u64>().ok())
                    .is_some_and(|age| age > 0)
            });
        if !valid_value || !valid_attrs || matched.replace(pair.to_owned()).is_some() {
            return Err("invalid or duplicate secure bookmark cookie");
        }
    }
    Ok(matched)
}

#[derive(Deserialize, Serialize)]
pub struct Routine {
    pub name: String,
    pub bot_id: String,
    pub marker: String,
    pub due: u64,
    pub enabled: bool,
}

impl Routine {
    fn code(&self) -> String {
        format!("return {{ state: {} }};", json!(self.marker))
    }

    fn body(&self) -> Value {
        json!({
            "name": self.name, "botId": self.bot_id,
            "prompt": "Record the synthetic acceptance receipt.",
            "enabled": self.enabled, "runOnStartup": false,
            "schedule": { "type": "once", "at": self.due },
            "script": { "code": self.code() }
        })
    }

    pub fn find<'a>(&self, routines: &'a [Value]) -> Result<Option<&'a Value>> {
        let mut matches = routines
            .iter()
            .filter(|routine| routine["name"] == self.name);
        let found = matches.next();
        if matches.next().is_some() {
            return Err("duplicate synthetic routines");
        }
        Ok(found)
    }

    fn identity_matches(&self, routine: &Value) -> bool {
        routine["name"] == self.name
            && routine["botId"] == self.bot_id
            && routine
                .get("runOnStartup")
                .is_none_or(|value| value == false)
            && routine["schedule"] == json!({ "type": "once", "at": self.due })
            && routine["script"]["code"] == self.code()
    }

    pub fn check_pending(&self, routine: &Value) -> Result<()> {
        if !self.identity_matches(routine)
            || routine["enabled"] != self.enabled
            || !routine["scriptRun"].is_null()
            || if self.enabled {
                routine["nextRunAt"] != self.due
            } else {
                routine.get("nextRunAt") != Some(&Value::Null)
            }
        {
            return Err("stock routine acknowledgement or readback does not match the write");
        }
        Ok(())
    }

    pub fn effect(&self, routine: &Value, id: &str, before: u64) -> Result<u64> {
        let run = &routine["scriptRun"];
        let at = run["at"].as_u64().ok_or("missing durable routine effect")?;
        if !self.identity_matches(routine)
            || routine["id"] != id
            || routine["enabled"] != false
            || routine.get("nextRunAt") != Some(&Value::Null)
            || run["state"] != self.marker
            || run["outcome"] != "quiet"
            || run["runs"] != 1
            || at < self.due
            || at >= before
        {
            return Err("routine did not persist exactly one quiet effect before the app visit");
        }
        Ok(at)
    }
}
