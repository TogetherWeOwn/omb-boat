use crate::{Error, Request, Signer, Signing, is_base64url, power::valid_ms, read_ok};
use serde::Deserialize;
use serde_json::json;

const PAIRING_PATH: &str = "/api/cloud/pairing";
const REDEEM_PATH: &str = "/api/auth/pair";
const SESSION_PATH: &str = "/api/auth/session";

pub struct BrowserOwner<'a>(&'a str);

impl<'a> BrowserOwner<'a> {
    pub fn new(address: &'a str) -> Result<Self, Error> {
        fn email_piece(part: &str, max_len: usize) -> bool {
            (1..=max_len).contains(&part.len())
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'<' | b'>' | b'@'))
        }

        let (local, domain) = address.split_once('@').ok_or(Error::InvalidOwner)?;
        if !email_piece(local, 64) || !email_piece(domain, 189) {
            return Err(Error::InvalidOwner);
        }
        Ok(Self(address))
    }
}

impl Signer<'_> {
    pub fn browser_pairing(&self, owner: &BrowserOwner<'_>, signing: Signing<'_>) -> Request {
        let body = json!({ "owner": owner.0, "purpose": "browser" });
        self.signed(Request::json(PAIRING_PATH, body), signing)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPairing {
    purpose: String,
    credential: String,
    expires_at: u64,
}

impl BrowserPairing {
    /// Unix time in milliseconds as reported by Home.
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
}

pub fn parse_browser_pairing(status: u16, body: &[u8]) -> Result<BrowserPairing, Error> {
    let pairing: BrowserPairing = read_ok(status, body)?;
    if pairing.purpose != "browser"
        || !valid_ms(pairing.expires_at)
        || !valid_token(&pairing.credential, "omb_pair_")
    {
        return Err(Error::InvalidResponse);
    }
    Ok(pairing)
}

pub fn redeem_browser(pairing: &BrowserPairing, now_ms: u64) -> Result<Request, Error> {
    if now_ms >= pairing.expires_at {
        return Err(Error::ExpiredPairing);
    }
    Ok(Request::json(
        REDEEM_PATH,
        json!({ "code": pairing.credential, "browser": true, "cookie": true }),
    ))
}

pub struct SessionCookie {
    set_cookie: String,
    cookie: String,
}

impl SessionCookie {
    /// Validate one stock session Set-Cookie without granting owner access.
    pub fn parse(header: &str) -> Result<Self, Error> {
        parse_session_cookie(header)
    }

    /// Validate the shape of one request cookie without authenticating it.
    pub fn valid_request_cookie(cookie: &str) -> bool {
        let Some((name, token)) = cookie.split_once('=') else {
            return false;
        };
        let Some((port, id)) = name
            .strip_prefix("omb_session_")
            .and_then(|name| name.split_once('_'))
        else {
            return false;
        };
        !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|number| number != 0)
            && (1..=12).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_alphanumeric())
            && valid_token(token, "omb_sess_")
    }

    pub fn request_cookie(&self) -> &str {
        &self.cookie
    }

    /// Forward this header to the browser on the authorized HTTPS origin.
    pub fn set_cookie(&self) -> &str {
        &self.set_cookie
    }
}

pub struct BrowserRedemption {
    pub session: BrowserSession,
    pub cookie: SessionCookie,
}

pub fn parse_browser_redemption<'a>(
    status: u16,
    body: &[u8],
    set_cookies: impl IntoIterator<Item = &'a str>,
    owner: &BrowserOwner<'_>,
) -> Result<BrowserRedemption, Error> {
    #[derive(Deserialize)]
    struct Redemption {
        session: BrowserSession,
    }

    let response: Redemption = read_ok(status, body)?;
    response.session.check_owner(owner)?;

    let mut set_cookies = set_cookies.into_iter();
    let value = set_cookies.next().ok_or(Error::InvalidSessionCookie)?;
    if set_cookies.next().is_some() {
        return Err(Error::InvalidSessionCookie);
    }
    Ok(BrowserRedemption {
        session: response.session,
        cookie: parse_session_cookie(value)?,
    })
}

pub fn browser_session(cookie: &SessionCookie) -> Request {
    let mut request = Request::empty("GET", SESSION_PATH);
    request.headers.push(("cookie", cookie.cookie.clone()));
    request
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSession {
    id: String,
    owner: String,
    scopes: Vec<String>,
    expires_at: u64,
}

impl BrowserSession {
    fn check_owner(&self, owner: &BrowserOwner<'_>) -> Result<(), Error> {
        if self.owner != owner.0
            || self.id.is_empty()
            || !self.scopes.iter().any(|scope| scope == "admin")
            || !self.scopes.iter().any(|scope| scope == "client")
            || !valid_ms(self.expires_at)
        {
            return Err(Error::InvalidResponse);
        }
        Ok(())
    }

    pub fn same_session(&self, other: &Self) -> bool {
        self.id == other.id && self.owner == other.owner
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Unix time in milliseconds as reported by Home.
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
}

pub fn parse_browser_session(
    status: u16,
    body: &[u8],
    owner: &BrowserOwner<'_>,
) -> Result<BrowserSession, Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SessionResponse {
        kind: String,
        via: String,
        cloud_home: bool,
        #[serde(default)]
        cloud_guest: bool,
        #[serde(flatten)]
        session: BrowserSession,
    }

    let response: SessionResponse = read_ok(status, body)?;
    if response.kind != "session"
        || response.via != "cookie"
        || !response.cloud_home
        || response.cloud_guest
    {
        return Err(Error::InvalidResponse);
    }
    response.session.check_owner(owner)?;
    Ok(response.session)
}

fn parse_session_cookie(value: &str) -> Result<SessionCookie, Error> {
    if !value.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        return Err(Error::InvalidSessionCookie);
    }

    let mut parts = value.split(';').map(str::trim);
    let cookie = parts.next().ok_or(Error::InvalidSessionCookie)?;
    if !SessionCookie::valid_request_cookie(cookie) {
        return Err(Error::InvalidSessionCookie);
    }

    let mut secure = false;
    let mut http_only = false;
    let mut same_site = false;
    let mut root_path = false;
    let mut max_age = false;
    for part in parts {
        let flag = match part {
            part if part.eq_ignore_ascii_case("Secure") => &mut secure,
            part if part.eq_ignore_ascii_case("HttpOnly") => &mut http_only,
            part if part.eq_ignore_ascii_case("SameSite=Lax") => &mut same_site,
            part if part.eq_ignore_ascii_case("Path=/") => &mut root_path,
            part if positive_max_age(part) => &mut max_age,
            _ => return Err(Error::InvalidSessionCookie),
        };
        if *flag {
            return Err(Error::InvalidSessionCookie);
        }
        *flag = true;
    }
    if !(secure && http_only && same_site && root_path && max_age) {
        return Err(Error::InvalidSessionCookie);
    }
    Ok(SessionCookie {
        set_cookie: value.into(),
        cookie: cookie.into(),
    })
}

fn positive_max_age(part: &str) -> bool {
    part.split_once('=').is_some_and(|(key, value)| {
        key.eq_ignore_ascii_case("Max-Age")
            && value.bytes().all(|b| b.is_ascii_digit())
            && value.parse::<u64>().is_ok_and(|seconds| seconds > 0)
    })
}

fn valid_token(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|value| value.len() == 43 && is_base64url(value))
}
