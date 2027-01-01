use crate::auth;
use wasm_bindgen::prelude::*;

pub const FILES: &str = "/api/owner-page-files/";
const PAGES: &str = "/api/published-pages/";
const COOKIE: &str = "omb_owner_page";

fn split<'a>(path: &'a str, prefix: &str) -> Option<(&'a str, &'a str)> {
    let tail = path.strip_prefix(prefix)?;
    Some(tail.split_once('/').unwrap_or((tail, "")))
}

fn page_id(path: &str) -> Option<&str> {
    let (id, _) = split(path, PAGES)?;
    ((20..=63).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    .then_some(id)
}

fn safe_path(raw: &str, decoded: &str) -> bool {
    !decoded.contains(['\\', '\0'])
        && !decoded.contains("//")
        && !decoded.split('/').any(|p| matches!(p, "." | ".."))
        && raw.bytes().filter(|b| *b == b'/').count()
            == decoded.bytes().filter(|b| *b == b'/').count()
}

pub fn file_path(raw: &str, decoded: &str) -> bool {
    let Some((token, _)) = raw.strip_prefix(FILES).and_then(|v| v.split_once('/')) else {
        return false;
    };
    auth::key_shape(token) && safe_path(raw, decoded)
}

pub fn page_path(raw: &str, decoded: &str) -> bool {
    page_id(raw).is_some() && safe_path(raw, decoded)
}

fn cookie_token(pair: &str) -> Option<&str> {
    let (name, value) = pair.trim().split_once('=')?;
    (name.trim() == COOKIE).then_some(value.trim())
}

#[wasm_bindgen]
pub fn page_cookie(cookies: &str) -> Option<String> {
    let mut tokens = cookies.split(';').filter_map(cookie_token);
    let token = tokens.next()?;
    (tokens.next().is_none() && auth::key_shape(token)).then(|| format!("{COOKIE}={token}"))
}

#[wasm_bindgen]
pub fn page_set_cookie(value: &str, path: &str) -> bool {
    let Some(id) = page_id(path) else {
        return false;
    };
    // Stock Home sets one HTTPS, host-only cookie, for this page's subtree.
    let Some((pair, attrs)) = value.split_once("; ") else {
        return false;
    };
    cookie_token(pair).is_some_and(auth::key_shape)
        && attrs == format!("Path={PAGES}{id}/; HttpOnly; SameSite=Lax; Max-Age=86400; Secure")
}

#[wasm_bindgen]
pub fn page_redirect(from: &str, to: &str, status: u16) -> bool {
    if page_id(to).is_none() {
        return false;
    }
    if let Some((_, file)) = split(from, FILES) {
        return status == 303 && split(to, PAGES).is_some_and(|(_, tail)| tail == file);
    }
    match status {
        303 => from == to || to.strip_suffix('/') == Some(from),
        308 => to.strip_suffix('/') == Some(from),
        _ => false,
    }
}

#[wasm_bindgen]
pub fn page_sandbox(csp: &str, site: &str) -> bool {
    let mut directives = csp.split(';').map(str::trim);
    let base = format!("base-uri {site}{FILES}");
    let has_base = directives.clone().any(|d| d == base);
    let sandbox = directives.find(|d| d.split_ascii_whitespace().next() == Some("sandbox"));
    has_base
        && sandbox.is_some_and(|d| {
            !d.split_ascii_whitespace()
                .any(|v| v.eq_ignore_ascii_case("allow-same-origin"))
        })
}
