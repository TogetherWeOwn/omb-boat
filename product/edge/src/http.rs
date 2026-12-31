use crate::{auth, transport::Io};
use serde::Deserialize;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
#[derive(PartialEq, Debug, Clone, Copy)]
pub enum Route {
    Deny,
    Prompt,
    Login,
    Visit,
    Status,
    Export,
    Pause,
    Activate,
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
    query: bool,
    token: bool,
    method: String,
    origin: Option<String>,
    cross_site: bool,
    upgrade: bool,
    content_type: String,
    cookies: String,
    authorization: String,
}

impl Request {
    fn route(&self, owner: &str, export: &str, now: f64) -> Route {
        if self.token || self.cross_site {
            return Route::Deny;
        }
        let path = self.path.to_ascii_lowercase();
        if !self.query
            && !self.upgrade
            && self.origin.is_none()
            && auth::export_allowed(export, &self.authorization)
        {
            return match (self.method.as_str(), path.as_str()) {
                ("GET", "/_omb/status") => Route::Status,
                ("GET", path) if path.starts_with("/_omb/export/") => Route::Export,
                ("POST", "/_omb/pause") => Route::Pause,
                ("POST", "/_omb/activate") => Route::Activate,
                _ => Route::Deny,
            };
        }
        let read = matches!(self.method.as_str(), "GET" | "HEAD" | "OPTIONS") && !self.upgrade;
        if self
            .origin
            .as_ref()
            .map_or(!read, |origin| *origin != self.site)
        {
            return Route::Deny;
        }
        if path == "/_omb/login"
            && !self.query
            && !self.upgrade
            && self.method == "POST"
            && self.content_type.split(';').next() == Some("application/x-www-form-urlencoded")
        {
            return Route::Login;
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
        if auth::authorize(owner, &self.site, &self.cookies, now) {
            Route::Visit
        } else if path == "/" && !self.query && !self.upgrade && self.method == "GET" {
            Route::Prompt
        } else {
            Route::Deny
        }
    }
}

#[wasm_bindgen]
pub fn ingress(env: &Io, metadata: &str) -> Route {
    let Ok(req) = serde_json::from_str::<Request>(metadata) else {
        return Route::Deny;
    };
    if !configured(env) || req.site != env.setting("PUBLIC_ORIGIN") {
        return Route::Deny;
    }
    req.route(
        &env.setting("OWNER_KEY"),
        &env.setting("EXPORT_KEY"),
        env.now() / 1000.,
    )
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
pub fn allow_redirect(env: &Io, origin: &str, token: bool) -> bool {
    !token && (origin == env.setting("PUBLIC_ORIGIN") || origin == env.setting("BOAT_ORIGIN"))
}

#[wasm_bindgen]
pub fn waiting_page(method: &str, upgrade: bool, accept: &str) -> bool {
    method == "GET" && !upgrade && accept.contains("text/html")
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
