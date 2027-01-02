use crate::{Error, MAX_JSON, Request, Signer, Signing, is_base64url, power::valid_ms, read_ok};
use serde::Deserialize;
use serde_json::json;

pub struct BrowserOwner<'a>(&'a str);

impl<'a> BrowserOwner<'a> {
    pub fn new(address: &'a str) -> Result<Self, Error> {
        let ok = |s: &str, max| {
            (1..=max).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'@'))
        };
        address
            .split_once('@')
            .filter(|(l, d)| ok(l, 64) && ok(d, 189))
            .map(|_| Self(address))
            .ok_or(Error::InvalidOwner)
    }
}

impl Signer<'_> {
    pub fn browser_pairing(&self, owner: &BrowserOwner<'_>, signing: Signing<'_>) -> Request {
        let body = json!({ "owner": owner.0, "purpose": "browser" });
        self.signed(Request::json("/api/cloud/pairing", body), signing)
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
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
}

pub fn parse_browser_pairing(status: u16, body: &[u8]) -> Result<BrowserPairing, Error> {
    let p: BrowserPairing = read_ok(status, body, MAX_JSON)?;
    (p.purpose == "browser" && valid_ms(p.expires_at) && valid_token(&p.credential, "omb_pair_"))
        .then_some(p)
        .ok_or(Error::InvalidResponse)
}

pub fn redeem_browser(pairing: &BrowserPairing, now_ms: u64) -> Result<Request, Error> {
    if now_ms >= pairing.expires_at {
        return Err(Error::ExpiredPairing);
    }
    let body = json!({ "code": pairing.credential, "browser": true, "cookie": true });
    Ok(Request::json("/api/auth/pair", body))
}

pub struct SessionCookie {
    set_cookie: String,
    cookie: String,
}

impl SessionCookie {
    pub fn parse(value: &str) -> Result<Self, Error> {
        let mut parts = value.split(';').map(str::trim);
        let cookie = parts.next().ok_or(Error::InvalidSessionCookie)?;
        if !value.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
            || !Self::valid_request_cookie(cookie)
        {
            return Err(Error::InvalidSessionCookie);
        }
        let mut seen = [false; 5];
        for part in parts {
            let idx = ["Secure", "HttpOnly", "SameSite=Lax", "Path=/"]
                .iter()
                .position(|a| part.eq_ignore_ascii_case(a))
                .or_else(|| {
                    part.split_once('=')
                        .filter(|(k, v)| {
                            k.eq_ignore_ascii_case("Max-Age")
                                && v.bytes().all(|b| b.is_ascii_digit())
                                && v.parse::<u64>().is_ok_and(|s| s > 0)
                        })
                        .map(|_| 4)
                })
                .ok_or(Error::InvalidSessionCookie)?;
            if std::mem::replace(&mut seen[idx], true) {
                return Err(Error::InvalidSessionCookie);
            }
        }
        seen.iter()
            .all(|&f| f)
            .then(|| Self {
                set_cookie: value.into(),
                cookie: cookie.into(),
            })
            .ok_or(Error::InvalidSessionCookie)
    }

    pub fn valid_request_cookie(cookie: &str) -> bool {
        let Some(((port, id), token)) = cookie.split_once('=').and_then(|(n, t)| {
            n.strip_prefix("omb_session_")?
                .split_once('_')
                .map(|p| (p, t))
        }) else {
            return false;
        };
        !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|n| n != 0)
            && (1..=12).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_alphanumeric())
            && valid_token(token, "omb_sess_")
    }

    pub fn request_cookie(&self) -> &str {
        &self.cookie
    }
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
    let session = read_ok::<Redemption>(status, body, MAX_JSON)?.session;
    session.check_owner(owner)?;
    let mut cookies = set_cookies.into_iter();
    let (Some(value), None) = (cookies.next(), cookies.next()) else {
        return Err(Error::InvalidSessionCookie);
    };
    Ok(BrowserRedemption {
        session,
        cookie: SessionCookie::parse(value)?,
    })
}

pub fn browser_session(cookie: &SessionCookie) -> Request {
    let mut req = Request::empty("GET", "/api/auth/session");
    req.headers.push(("cookie", cookie.cookie.clone()));
    req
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
        let ok = self.owner == owner.0
            && !self.id.is_empty()
            && self.scopes.iter().any(|s| s == "admin")
            && self.scopes.iter().any(|s| s == "client")
            && valid_ms(self.expires_at);
        ok.then_some(()).ok_or(Error::InvalidResponse)
    }

    pub fn same_session(&self, other: &Self) -> bool {
        self.id == other.id && self.owner == other.owner
    }
    pub fn id(&self) -> &str {
        &self.id
    }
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
    let r: SessionResponse = read_ok(status, body, MAX_JSON)?;
    if r.kind != "session" || r.via != "cookie" || !r.cloud_home || r.cloud_guest {
        return Err(Error::InvalidResponse);
    }
    r.session.check_owner(owner)?;
    Ok(r.session)
}

fn valid_token(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|s| s.len() == 43 && is_base64url(s))
}
