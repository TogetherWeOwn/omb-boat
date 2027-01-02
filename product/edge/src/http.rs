use crate::{
    auth, bot_link, external_wake, pages, phone,
    transport::{Io, Result},
    wake,
};
use serde::Deserialize;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
#[derive(PartialEq, Debug, Clone, Copy)]
pub enum Route {
    Deny,
    Prompt,
    Login,
    Logout,
    PasskeyOptions,
    PasskeyVerify,
    PasskeyRemove,
    Manage,
    ManageData,
    ManageWake,
    ManageSettings,
    Ready,
    Visit,
    Android,
    PairPage,
    DesktopPair,
    Desktop,
    DesktopBackground,
    DesktopStatus,
    QuietRead,
    Identity,
    Discovery,
    Pair,
    Device,
    Status,
    Export,
    Pause,
    Activate,
    Wake,
    ExternalWake,
    PageGrant,
    PageFile,
    LinkOwner,
    LinkInvite,
    LinkSync,
    LinkFile,
    LinkDiscovery,
    McpClientMetadata,
    McpOAuthCallback,
}

const MCP_OAUTH_CALLBACK: &str = "/mcp-oauth/callback";
const MCP_OAUTH_METADATA: &str = "/mcp-oauth/client-metadata.json";

fn mcp_oauth_state(value: &str) -> bool {
    (16..=256).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
}

#[wasm_bindgen]
pub fn mcp_client_metadata(origin: &str) -> Option<String> {
    if !bookmark_origin(origin) {
        return None;
    }
    Some(
        serde_json::json!({
            "client_id": format!("{origin}{MCP_OAUTH_METADATA}"),
            "client_name": "OpenMausBot",
            "token_endpoint_auth_method": "none",
            "response_types": ["code"],
            "grant_types": ["authorization_code", "refresh_token"],
            "redirect_uris": [
                format!("{origin}{MCP_OAUTH_CALLBACK}"),
                format!("http://127.0.0.1{MCP_OAUTH_CALLBACK}"),
                format!("http://[::1]{MCP_OAUTH_CALLBACK}"),
            ],
        })
        .to_string(),
    )
}

fn domain(value: &str, suffix: &str) -> bool {
    value
        .strip_prefix("https://")
        .and_then(|v| v.strip_suffix(suffix))
        .is_some_and(|host| {
            host.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
        })
}

pub(crate) fn bookmark_origin(value: &str) -> bool {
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

pub fn configured(env: &Io) -> bool {
    let port = env.setting("BOAT_PORT_AUTH");
    let id = env.setting("BOAT_MACHINE_ID");
    let owner = env.setting("OWNER_KEY");
    let runtime = env.setting("RUNTIME_TOKEN");
    let export = env.setting("EXPORT_KEY");
    domain(&env.setting("PUBLIC_ORIGIN"), ".workers.dev")
        && domain(&env.setting("BOAT_ORIGIN"), "-8787.on.boat.dev")
        && id.strip_prefix("bx_").is_some_and(|v| {
            v.len() == 8
                && v.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
        && [&owner, &runtime, &export]
            .iter()
            .all(|v| auth::key_shape(v))
        && owner != runtime
        && runtime != export
        && owner != export
        && !port.is_empty()
        && port
            .bytes()
            .all(|c| c.is_ascii_graphic() && !matches!(c, b';' | b','))
        && !env.setting("BOAT_API_KEY").is_empty()
        && !env.setting("OMB_CLOUD_MACHINE_ID").is_empty()
        && omb_home::BrowserOwner::new(&env.setting("OWNER_EMAIL")).is_ok()
        && omb_home::Signer::new(&env.setting("OMB_CLOUD_BOOTSTRAP_SECRET")).is_ok()
}

#[derive(Deserialize)]
struct Request {
    site: String,
    path: String,
    raw_path: String,
    query: bool,
    search: String,
    token: bool,
    page_codes: Vec<String>,
    #[serde(default)]
    mcp_oauth_states: Vec<String>,
    method: String,
    origin: Option<String>,
    cross_site: bool,
    upgrade: bool,
    content_type: String,
    html: bool,
    cookies: String,
    has_cookie: bool,
    has_authorization: bool,
    authorization: String,
    canonical: bool,
    canonical_path: bool,
    fetch_site: Option<String>,
    fetch_mode: Option<String>,
    fetch_dest: Option<String>,
    background: Option<String>,
    computer_secret: Option<String>,
    content_encoding: bool,
}

impl Request {
    fn quiet_read(&self) -> bool {
        self.method == "GET"
            && self.background.as_deref() == Some("1")
            && self.canonical_path
            && !self.upgrade
            && !self.content_encoding
            && self.computer_secret.is_none()
            && self
                .origin
                .as_ref()
                .is_none_or(|origin| origin == &self.site)
            && matches!(
                self.fetch_site.as_deref(),
                None | Some("none" | "same-origin")
            )
            && crate::quiet::read_path(&self.path, &self.search)
    }

    fn route(&self, primary: bool, owner: &str, export: &str, now: f64) -> Route {
        if self.token || (!self.page_codes.is_empty() && self.method != "GET") {
            return Route::Deny;
        }
        if self.path.eq_ignore_ascii_case(MCP_OAUTH_METADATA) {
            return if !primary
                && self.method == "GET"
                && self.path == MCP_OAUTH_METADATA
                && self.canonical
                && !self.query
                && !self.upgrade
                && !self.content_encoding
                && self.origin.is_none()
                && self.page_codes.is_empty()
                && (!self.cross_site
                    || (self.fetch_mode.as_deref() == Some("navigate")
                        && self.fetch_dest.as_deref() == Some("document")))
            {
                Route::McpClientMetadata
            } else {
                Route::Deny
            };
        }
        if self.path.eq_ignore_ascii_case(MCP_OAUTH_CALLBACK) {
            let navigation = if self.cross_site {
                self.fetch_mode.as_deref() == Some("navigate")
                    && self.fetch_dest.as_deref() == Some("document")
            } else {
                matches!(self.fetch_mode.as_deref(), None | Some("navigate"))
                    && matches!(self.fetch_dest.as_deref(), None | Some("document"))
            };
            return if !primary
                && self.method == "GET"
                && self.path == MCP_OAUTH_CALLBACK
                && self.canonical_path
                && self.query
                && self.search.len() <= 4096
                && !self.upgrade
                && !self.content_encoding
                && self.origin.is_none()
                && self.page_codes.is_empty()
                && navigation
                && matches!(self.mcp_oauth_states.as_slice(), [state] if mcp_oauth_state(state))
            {
                Route::McpOAuthCallback
            } else {
                Route::Deny
            };
        }
        let page_read = matches!(self.method.as_str(), "GET" | "HEAD") && !self.upgrade;
        if self.path.starts_with(pages::FILES) {
            return if page_read
                && pages::file_path(&self.raw_path, &self.path)
                && self.page_codes.is_empty()
                && self
                    .origin
                    .as_ref()
                    .is_none_or(|origin| origin == "null" || *origin == self.site)
            {
                Route::PageFile
            } else {
                Route::Deny
            };
        }
        let page_grant = page_read
            && pages::page_path(&self.raw_path, &self.path)
            && self.authorization.is_empty()
            && self
                .origin
                .as_ref()
                .is_none_or(|origin| *origin == self.site)
            && match self.page_codes.as_slice() {
                [] => pages::page_cookie(&self.cookies).is_some(),
                [code] => self.method == "GET" && auth::key_shape(code),
                _ => false,
            };
        if self.cross_site {
            // The operator dashboard links to Android pairing on the bookmark.
            // Only the public login document can be opened across these sites.
            if !primary
                && self.path == "/_omb/login"
                && self.canonical_path
                && self.search == "?next=/_omb/android"
                && self.method == "GET"
                && !self.upgrade
                && self.origin.is_none()
                && !self.has_authorization
                && self.fetch_mode.as_deref() == Some("navigate")
                && self.fetch_dest.as_deref() == Some("document")
            {
                return Route::Prompt;
            }
            return if page_grant
                && self.origin.is_none()
                && self.fetch_mode.as_deref() == Some("navigate")
                && self.fetch_dest.as_deref() == Some("document")
            {
                Route::PageGrant
            } else {
                Route::Deny
            };
        }
        if self.path.eq_ignore_ascii_case(external_wake::PATH) {
            return if primary
                && self.method == "POST"
                && self.canonical
                && self.path == external_wake::PATH
                && !self.query
                && !self.upgrade
                && !self.content_encoding
                && self.origin.is_none()
                && !self.has_cookie
                && !self.has_authorization
                && !self.fetch_site.as_deref().is_some_and(|site| {
                    site.split(',')
                        .any(|value| value.trim().eq_ignore_ascii_case("cross-site"))
                })
                && !self.content_type.contains(',')
                && self
                    .content_type
                    .split(';')
                    .next()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
            {
                Route::ExternalWake
            } else {
                Route::Deny
            };
        }
        let owner_session = auth::authorize(owner, &self.site, &self.cookies, now);
        if page_grant && !owner_session {
            return Route::PageGrant;
        }
        let path = self.path.to_ascii_lowercase();
        if path == wake::PATH {
            return if self.path == wake::PATH
                && self.canonical
                && !self.query
                && !self.upgrade
                && self.method == "POST"
                && self.origin.is_none()
                && self.cookies.is_empty()
                && self.authorization.is_empty()
                && self.content_type == "application/json"
                && !self.content_encoding
            {
                Route::Wake
            } else {
                Route::Deny
            };
        }
        if let Some(route) = self.bot_link_route(&path, primary, owner_session) {
            return route;
        }
        if !primary && !self.query && !self.upgrade && self.authorization.is_empty() {
            if self.path == "/pair" && self.method == "GET" && self.origin.is_none() {
                return Route::PairPage;
            }
            if self.path == "/api/auth/pair"
                && self.method == "POST"
                && self.origin.as_ref() == Some(&self.site)
                && self
                    .content_type
                    .split(';')
                    .next()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
            {
                return Route::DesktopPair;
            }
        }
        if (!primary || (!self.query && !self.upgrade && self.origin.is_none()))
            && auth::export_allowed(export, &self.authorization)
        {
            if !primary {
                return Route::Deny;
            }
            return match (self.method.as_str(), path.as_str()) {
                ("GET", "/_omb/status") => Route::Status,
                ("GET", path) if path.starts_with("/_omb/export/") => Route::Export,
                ("POST", "/_omb/pause") => Route::Pause,
                ("POST", "/_omb/activate") => Route::Activate,
                _ => Route::Deny,
            };
        }
        // Native clients never need a browser sign-in or an operator grant.
        // These are candidates only. The object checks the invitation or
        // device against its private registry before it records a visit.
        if !primary && self.origin.is_none() && self.cookies.is_empty() && !self.upgrade {
            if self.method == "GET"
                && !self.query
                && self.path == "/.well-known/openmausbot/environment"
            {
                if self.authorization.is_empty() {
                    return Route::Discovery;
                }
                if crate::phone::bearer(&self.authorization).is_some() {
                    return Route::Device;
                }
            }
            if self.authorization.is_empty() && !self.query {
                if self.method == "GET" && self.path == "/api/health" {
                    return Route::Identity;
                }
                if self.method == "POST"
                    && matches!(self.path.as_str(), "/api/pair" | "/api/auth/pair")
                    && self
                        .content_type
                        .split(';')
                        .next()
                        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
                {
                    return Route::Pair;
                }
            }
            if self.path.starts_with("/api/")
                && !path.contains(['%', '\\'])
                && !path.contains("//")
                && !path.split('/').any(|p| matches!(p, "." | ".."))
                && !path.starts_with("/api/cloud")
                && !path.starts_with("/api/pair")
                && !path.starts_with("/api/auth/pair")
                && matches!(
                    self.method.as_str(),
                    "GET" | "HEAD" | "POST" | "PATCH" | "PUT" | "DELETE"
                )
                && (crate::phone::bearer(&self.authorization).is_some()
                    || (self.path == "/api/events"
                        && self.method == "GET"
                        && self.authorization.is_empty()
                        && self.query))
            {
                return Route::Device;
            }
        }
        let read = matches!(self.method.as_str(), "GET" | "HEAD" | "OPTIONS") && !self.upgrade;
        if self
            .origin
            .as_ref()
            .map_or(!read, |origin| *origin != self.site)
        {
            return Route::Deny;
        }
        // The origin check above requires an exact Origin on every POST.
        if !self.upgrade && !self.has_authorization && !self.content_encoding {
            if self.path == "/_omb/login" && self.canonical_path {
                return match self.method.as_str() {
                    "GET" => Route::Prompt,
                    "POST"
                        if self.content_type.split(';').next()
                            == Some("application/x-www-form-urlencoded") =>
                    {
                        Route::Login
                    }
                    _ => Route::Deny,
                };
            }
            if self.canonical && self.path.starts_with("/_omb/passkeys/") {
                if self.origin.as_ref() != Some(&self.site)
                    || !matches!(self.fetch_site.as_deref(), None | Some("same-origin"))
                {
                    return Route::Deny;
                }
                let json = !self.content_type.contains(',')
                    && self
                        .content_type
                        .split(';')
                        .next()
                        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"));
                return match (self.method.as_str(), &self.path["/_omb/passkeys/".len()..]) {
                    ("POST", "login/options") => Route::PasskeyOptions,
                    ("POST", "login/verify") if json => Route::PasskeyVerify,
                    ("POST", "register/options") if owner_session => Route::PasskeyOptions,
                    ("POST", "register/verify") if owner_session && json => Route::PasskeyVerify,
                    ("DELETE", id) if owner_session && crate::passkeys::valid_id(id) => {
                        Route::PasskeyRemove
                    }
                    _ => Route::Deny,
                };
            }
            if self.canonical {
                match (self.method.as_str(), self.path.as_str()) {
                    ("GET", "/_omb/manage") if !owner_session => return Route::Prompt,
                    ("GET", "/_omb/manage") => return Route::Manage,
                    ("GET", "/_omb/ready") if owner_session => return Route::Ready,
                    ("POST", "/_omb/manage/settings")
                        if owner_session
                            && !self.content_type.contains(',')
                            && self.content_type.split(';').next().is_some_and(|s| {
                                s.trim().eq_ignore_ascii_case("application/json")
                            }) =>
                    {
                        return Route::ManageSettings;
                    }
                    ("GET", "/_omb/manage/data") if owner_session => return Route::ManageData,
                    ("POST", "/_omb/manage/wake") if owner_session => return Route::ManageWake,
                    ("POST", "/_omb/logout") if owner_session => return Route::Logout,
                    _ => {}
                }
            }
        }
        if !primary
            && self.path == "/_omb/android"
            && !self.query
            && !self.upgrade
            && self.authorization.is_empty()
            && (self.method == "GET"
                || (self.method == "POST"
                    && self.content_type.split(';').next()
                        == Some("application/x-www-form-urlencoded")))
            && auth::authorize(owner, &self.site, &self.cookies, now)
        {
            return Route::Android;
        }
        if path.contains(['%', '\\'])
            || path.contains("//")
            || path.split('/').any(|p| matches!(p, "." | ".."))
            || ["/_omb", "/api/cloud", "/api/auth/pair"]
                .iter()
                .any(|prefix| {
                    path.strip_prefix(prefix)
                        .is_some_and(|s| s.is_empty() || s.starts_with('/'))
                })
        {
            return Route::Deny;
        }
        // An edge owner cookie cannot relay a stock bearer. Those
        // credentials need the admission for their own purpose above.
        if owner_session && !self.authorization.contains("omb_sess_") {
            Route::Visit
        } else if !primary
            && self.authorization.is_empty()
            && !path.starts_with("/api/pair")
            && phone::desktop_cookie(&self.cookies).is_some()
        {
            // Only a candidate. The object checks the exact stock session
            // before a wake. This never grants signed owner bootstrap.
            self.desktop_background_route().unwrap_or(Route::Desktop)
        } else if !self.upgrade
            && self.method == "GET"
            && ((path == "/" && !self.query)
                || (self.html
                    && !self.has_authorization
                    && !path.starts_with("/api/")
                    && self.page_codes.is_empty()
                    && (self.fetch_mode.as_deref() == Some("navigate")
                        || !self.cookies.contains(crate::auth::COOKIE))))
        {
            Route::Prompt
        } else {
            Route::Deny
        }
    }

    fn bot_link_route(&self, lower_path: &str, primary: bool, owner: bool) -> Option<Route> {
        let background = self.background.as_deref();
        if self.path == crate::lending::DISCOVERY
            && self.method == "GET"
            && self.canonical
            && !self.upgrade
            && !self.content_encoding
            && self.origin.is_none()
            && self.cookies.is_empty()
            && self.authorization.is_empty()
            && self.computer_secret.is_none()
            && background == Some("1")
        {
            return Some(Route::LinkDiscovery);
        }
        if lower_path != "/api/bot-link" && !lower_path.starts_with("/api/bot-link/") {
            return None;
        }
        let same_origin = self.origin.as_ref() == Some(&self.site);
        let read = self.method == "GET";
        if self.path != lower_path
            || !self.canonical_path
            || self.upgrade
            || self.content_encoding
            || !self.page_codes.is_empty()
            || self.computer_secret.is_some()
            || (self.origin.is_some() && !same_origin)
            || (!read && !same_origin)
            || !matches!(
                self.fetch_site.as_deref(),
                None | Some("none" | "same-origin")
            )
            || !matches!(background, None | Some("1"))
        {
            return Some(Route::Deny);
        }
        let json = self
            .content_type
            .split(';')
            .next()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"));
        if !self.authorization.is_empty() {
            if phone::bearer(&self.authorization).is_none() || !self.cookies.is_empty() {
                return Some(Route::Deny);
            }
            return Some(match bot_link::bearer_route(&self.path, &self.method) {
                Some(route @ (Route::LinkInvite | Route::LinkSync)) if self.canonical && json => {
                    route
                }
                Some(Route::LinkFile)
                    if read || self.content_type == "application/octet-stream" =>
                {
                    Route::LinkFile
                }
                _ => Route::Deny,
            });
        }
        match self.path.as_str() {
            bot_link::PAIR
                if (owner || !primary)
                    && phone::desktop_cookie(&self.cookies).is_some()
                    && ((self.method == "POST" && self.canonical && json)
                        || self.method == "DELETE") =>
            {
                Some(Route::LinkOwner)
            }
            bot_link::PAIR | bot_link::FILE | bot_link::SYNC => Some(Route::Deny),
            // Stock owns the cookie-authenticated controls, including /commands.
            _ => None,
        }
    }

    fn desktop_background_route(&self) -> Option<Route> {
        if !self.canonical || self.query || self.upgrade {
            return None;
        }
        if !matches!(
            self.fetch_site.as_deref(),
            None | Some("none" | "same-origin")
        ) {
            return None;
        }
        let exact_origin = self.origin.as_ref() == Some(&self.site);
        if self.method == "GET" && self.computer_secret.is_none() {
            return match (self.path.as_str(), self.background.as_deref()) {
                (crate::lending::SESSION | crate::lending::DISCOVERY, Some("1"))
                    if exact_origin =>
                {
                    Some(Route::DesktopBackground)
                }
                // Electron's saved-server status poller (server-status.mjs) sends
                // unmarked GET /api/auth/session every 60s; Chromium/Electron strips
                // the Origin header on same-origin GETs, leaving origin=None and
                // sec-fetch-site=same-origin. Keep DesktopBackground (lending view)
                // gated on exact Origin while keeping plain DesktopStatus quiet.
                (crate::lending::SESSION | crate::lending::DISCOVERY, None)
                    if exact_origin || self.origin.is_none() =>
                {
                    Some(Route::DesktopStatus)
                }
                _ => None,
            };
        }
        if !exact_origin {
            return None;
        }
        if self.method == "POST"
            && self.background.as_deref() == Some("1")
            && crate::lending::computer_path(&self.path)
        {
            return Some(
                if self.content_type == "application/json"
                    && !self.content_encoding
                    && self
                        .computer_secret
                        .as_deref()
                        .is_some_and(crate::lending::computer_secret)
                {
                    Route::DesktopBackground
                } else {
                    Route::Deny
                },
            );
        }
        None
    }
}

#[wasm_bindgen]
pub fn ingress(env: &Io, metadata: &str, check_registry: bool) -> Result<Route> {
    let Ok(req) = serde_json::from_str::<Request>(metadata) else {
        return Ok(Route::Deny);
    };
    if !configured(env) {
        return Ok(Route::Deny);
    }
    let primary = req.site == env.setting("PUBLIC_ORIGIN");
    if !primary && (req.site != env.setting("BOOKMARK_ORIGIN") || !bookmark_origin(&req.site)) {
        return Ok(Route::Deny);
    }
    let route = req.route(
        primary,
        &env.setting("OWNER_KEY"),
        &env.setting("EXPORT_KEY"),
        env.now() / 1000.,
    );
    if route == Route::PageGrant
        && !primary
        && check_registry
        && !req.cross_site
        && phone::desktop_session(env, &req.cookies, false)?.is_some()
    {
        return Ok(Route::Desktop);
    }
    // The effect of an earlier owner login is overridden only for the
    // stock background protocol and only with a live exact desktop grant.
    // The public ingress has no registry access.
    if route == Route::Visit
        && !primary
        && check_registry
        && req.authorization.is_empty()
        && let Some(background) = req.desktop_background_route()
        && phone::desktop_session(env, &req.cookies, false)?.is_some()
    {
        return Ok(background);
    }
    // A saved desktop's marked discovery loses the lending path when
    // its grant ends, even if an earlier bookmark owner login remains.
    let saved_discovery = route == Route::Visit
        && !primary
        && req.authorization.is_empty()
        && req.method == "GET"
        && req.path == crate::lending::DISCOVERY
        && !req.content_encoding
        && req.desktop_background_route() == Some(Route::DesktopBackground);
    if saved_discovery {
        return Ok(Route::QuietRead);
    }
    if !req.quiet_read() {
        return Ok(route);
    }
    Ok(match route {
        Route::Visit if !req.authorization.is_empty() => Route::Deny,
        Route::Visit | Route::Desktop => Route::QuietRead,
        Route::Device if phone::bearer(&req.authorization).is_some() => Route::QuietRead,
        _ => route,
    })
}

#[wasm_bindgen]
pub fn is_browser_stream(path: &str) -> bool {
    path.strip_prefix("/api/bots/")
        .and_then(|rest| rest.strip_suffix("/browser/stream"))
        .is_some_and(crate::quiet::identifier)
}

#[wasm_bindgen]
pub fn immutable_asset_path(path: &str) -> bool {
    let Some((stem, ext)) = path
        .strip_prefix("/assets/")
        .and_then(|s| s.rsplit_once('.'))
    else {
        return false;
    };
    let safe = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
    matches!(ext, "js" | "css" | "woff2" | "svg" | "png" | "webp" | "ico")
        && stem.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && !stem.contains("..")
        && stem.bytes().all(|b| safe(b) || b == b'.')
        && stem
            .rsplit('.')
            .next()
            .and_then(|part| part.split_once('-'))
            .is_some_and(|(_, hash)| hash.len() >= 8)
}

#[wasm_bindgen]
pub fn private_cookie(pair: &str) -> bool {
    let Some((name, _)) = pair.split_once('=') else {
        return true;
    };
    [auth::COOKIE, "_port_auth"]
        .iter()
        .any(|reserved| name.trim().eq_ignore_ascii_case(reserved))
}

#[wasm_bindgen]
pub fn forward_header(key: &str) -> bool {
    !matches!(key, "host" | "forwarded" | "x-real-ip")
        && ![
            "x-forwarded-",
            "cf-",
            "x-omb-",
            "proxy-",
            "x-original-",
            "x-rewrite-",
        ]
        .iter()
        .any(|p| key.starts_with(p))
}

#[wasm_bindgen]
pub fn allow_redirect(env: &Io, visitor: &str, origin: &str, token: bool) -> bool {
    !token
        && (origin == visitor
            || origin == env.setting("PUBLIC_ORIGIN")
            || origin == env.setting("BOAT_ORIGIN"))
}

#[wasm_bindgen]
pub fn waiting_page(method: &str, upgrade: bool, accept: &str) -> bool {
    method == "GET" && !upgrade && accept.contains("text/html")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_canonical_browser_streams_are_passive() {
        assert!(is_browser_stream("/api/bots/Ab_1-2/browser/stream"));
        for id in ["", ".", "..", "a/b", "a.b", "%61", "é", &"x".repeat(129)] {
            assert!(!is_browser_stream(&format!(
                "/api/bots/{id}/browser/stream"
            )));
        }
        for path in [
            "/api/bots/id/browser/stream/",
            "/api/bots/id/browser/stream/extra",
            "/api/bots/id/browser/Stream",
            "/api/bots/id/browser/events",
            "/bots/id/browser/stream",
        ] {
            assert!(!is_browser_stream(path));
        }
    }

    #[test]
    fn restrict_immutable_assets_to_flat_hashed_names() {
        for ext in ["js", "css", "woff2", "svg", "png", "webp", "ico"] {
            assert!(immutable_asset_path(&format!(
                "/assets/app.min-Q1_b-A93.{ext}"
            )));
        }
        for path in [
            "/assets/app.js",
            "/assets/app-abc1234.js",
            "/assets/-abcdefgh.js",
            "/assets/app-abcdefgh.html",
            "/assets/app-abcdefgh.js.map",
            "/assets/app-abcdefgh.js?x",
            "/assets/app..a-abcdefgh.js",
            "/assets/app%20-abcdefgh.js",
            "/assets//app-abcdefgh.js",
            "/assets/a/b-abcdefgh.js",
            r"/assets/a\\b-abcdefgh.js",
            "/api/assets/app-abcdefgh.js",
            "/_omb/app-abcdefgh.js",
            "/api/owner-page-files/app-abcdefgh.js",
        ] {
            assert!(!immutable_asset_path(path), "{path}");
        }
    }

    #[test]
    fn bookmark_is_one_exact_https_dns_origin() {
        for value in [
            "https://bookmark.example.com",
            "https://a.my-home.example.com",
            "https://boat-dev.example.com",
        ] {
            assert!(bookmark_origin(value), "{value}");
        }
        for value in [
            "",
            "https://",
            "http://bookmark.example.com",
            "HTTPS://bookmark.example.com",
            "https://Bookmark.example.com",
            "https://bookmark.example.com/",
            "https://bookmark.example.com/app",
            "https://bookmark.example.com:443",
            "https://bookmark.example.com?key=value",
            "https://bookmark.example.com#app",
            "https://bookmark.example.com.",
            "https://bookmark.example.com ",
            "https://bookmark.example.com\\",
            "https://bookmark..example.com",
            "https://.example.com",
            "https://-bookmark.example.com",
            "https://bookmark-.example.com",
            "https://book_mark.example.com",
            "https://%62ookmark.example.com",
            "https://*.example.com",
            "https://user@bookmark.example.com",
            "https://127.0.0.1",
            "https://127.0.0.0x1",
            "https://[::1]",
            "https://localhost",
            "https://nested.localhost",
            "https://home.local",
            "https://hidden.internal",
            "https://name.test",
            "https://clock.invalid",
            "https://status.invalid",
            "https://boat.dev",
            "https://on.boat.dev",
            "https://fixture-8787.on.boat.dev",
            "https://workers.dev",
            "https://fixture.example.workers.dev",
        ] {
            assert!(!bookmark_origin(value), "{value}");
        }
        let label = "a".repeat(63);
        assert!(bookmark_origin(&format!(
            "https://{label}.{label}.{label}.{}",
            "b".repeat(61)
        )));
        assert!(!bookmark_origin(&format!(
            "https://{label}.{label}.{label}.{}",
            "b".repeat(62)
        )));
        assert!(!bookmark_origin(&format!("https://{label}a.example.com")));
    }

    #[test]
    fn reserved_paths_and_credentials_do_not_cross_the_proxy() {
        assert!(!forward_header("x-omb-runtime"));
        assert!(!forward_header("x-forwarded-proto"));
        assert!(forward_header("content-type"));
        assert!(private_cookie(" _port_auth =secret"));
        assert!(private_cookie("__Host-omb-edge=cookie"));
        assert!(!private_cookie("app=cookie"));
        assert!(!domain("https://user@other.workers.dev", ".workers.dev"));
        assert!(!domain("https://x.workers.dev/path", ".workers.dev"));
        assert!(domain("https://x.y.workers.dev", ".workers.dev"));
    }

    #[test]
    fn mcp_oauth_metadata_and_state_validation_are_strict() {
        let doc: serde_json::Value =
            serde_json::from_str(&mcp_client_metadata("https://omb.example.com").unwrap()).unwrap();
        assert_eq!(
            doc["client_id"],
            "https://omb.example.com/mcp-oauth/client-metadata.json"
        );
        assert_eq!(doc["client_name"], "OpenMausBot");
        assert_eq!(doc["token_endpoint_auth_method"], "none");
        assert_eq!(
            doc["redirect_uris"],
            serde_json::json!([
                "https://omb.example.com/mcp-oauth/callback",
                "http://127.0.0.1/mcp-oauth/callback",
                "http://[::1]/mcp-oauth/callback"
            ])
        );
        assert!(mcp_client_metadata("https://fixture.example.workers.dev").is_none());
        assert!(mcp_client_metadata("http://omb.example.com").is_none());
        assert!(mcp_oauth_state("a".repeat(43).as_str()));
        assert!(mcp_oauth_state("state_value-1234.5678~90"));
        assert!(!mcp_oauth_state("too-short"));
        assert!(!mcp_oauth_state(&"a".repeat(257)));
        assert!(!mcp_oauth_state("valid_length_with_space here"));
        assert!(!mcp_oauth_state("valid_length_with/slash12345"));
    }
}
