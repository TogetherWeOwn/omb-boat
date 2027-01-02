use crate::{
    auth, phone,
    transport::{Io, Result},
};
use wasm_bindgen::prelude::*;

// Exact read shapes from the pinned personal Home renderer and desktop.
// Query values are checked as written so the runtime sees the same target.
// Side-effecting GETs (connectors/connected, browser-sites, published-apps,
// automation-folders, computer/recovery, plan-usage, ?refresh=1) stay outside
// quiet admission. Queryless /api/limit-resets is admitted because every open
// stock 0.1.227 browser tab polls it every 60s with x-omb-background: 1; see
// docs/compatibility.md for stock Home's awake ensureFresh() behavior.
pub fn read_path(path: &str, search: &str) -> bool {
    let query = search.strip_prefix('?').unwrap_or(search);
    match path {
        "/api/auth/session"
        | "/api/auth/sessions"
        | "/api/computers/browsing"
        | "/api/diagnostics/storage"
        | "/api/inbox"
        | "/api/inbox/count"
        | "/api/instances"
        | "/api/license"
        | "/api/limit-resets"
        | "/api/live/call"
        | "/api/me"
        | "/api/needs-you"
        | "/api/pending"
        | "/api/phones"
        | "/api/settings/custom-domain"
        | "/api/shared-computers"
        | "/api/time-zone"
        | "/api/usb-phones" => search.is_empty(),
        "/api/bots" => query == "messages=3",
        _ => match path.split('/').collect::<Vec<_>>().as_slice() {
            ["", "api", "bots", bot] if identifier(bot) => query == "messages=80",
            ["", "api", "bots", bot, "bot-api" | "pending"] if identifier(bot) => search.is_empty(),
            ["", "api", "threads", thread, "messages"] if identifier(thread) => {
                match query.split_once('&') {
                    None => matches!(query, "limit=8" | "limit=80"),
                    Some(("limit=1", cursor)) => {
                        cursor.strip_prefix("around=").is_some_and(identifier)
                    }
                    Some(("limit=8", cursor)) => {
                        cursor.strip_prefix("before=").is_some_and(identifier)
                    }
                    _ => false,
                }
            }
            ["", "api", "threads", thread, "job"] if identifier(thread) => job_query(query),
            _ => false,
        },
    }
}

fn job_query(query: &str) -> bool {
    let wait = if let Some(since) = query.strip_prefix("since=") {
        let (at, wait) = since.split_once('&').unwrap_or((since, ""));
        if query.ends_with('&')
            || !at.bytes().all(|c| c.is_ascii_digit())
            || !at
                .parse::<u64>()
                .is_ok_and(|at| at <= 9_007_199_254_740_991)
        {
            return false;
        }
        wait
    } else {
        query
    };
    wait.is_empty()
        || wait
            .strip_prefix("wait=25000&version=")
            .is_some_and(|id| id.len() == 16 && identifier(id))
}

pub(crate) fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// Return the only cookie to relay, or an empty string for a live bearer.
/// Admission never creates, renews or removes a grant.
#[wasm_bindgen]
pub fn quiet_credential(
    io: &Io,
    site: &str,
    cookies: &str,
    bearer: &str,
) -> Result<Option<String>> {
    let bookmark = site == io.setting("BOOKMARK_ORIGIN");
    if !bookmark && site != io.setting("PUBLIC_ORIGIN") {
        return Ok(None);
    }
    if !bearer.is_empty() {
        return Ok(
            (bookmark && cookies.is_empty() && phone::phone_device(io, bearer, None)?)
                .then(String::new),
        );
    }
    let Some(cookie) = phone::desktop_cookie(cookies) else {
        return Ok(None);
    };
    let desktop = bookmark && phone::desktop_session(io, cookie, false)?.is_some();
    let allowed = desktop
        || (auth::authorize(&io.setting("OWNER_KEY"), site, cookies, io.now() / 1000.)
            && phone::browser_grant(io, site, cookie)?);
    Ok(allowed.then(|| cookie.to_owned()))
}

/// A valid edge owner with an old or deleted Home cookie can safely defer.
/// This result carries no Home authority and requires no upstream lookup.
#[wasm_bindgen]
pub fn quiet_owner_can_defer(io: &Io, site: &str, cookies: &str) -> Result<bool> {
    if !auth::authorize(&io.setting("OWNER_KEY"), site, cookies, io.now() / 1000.) {
        return Ok(false);
    }
    let primary = io.setting("PUBLIC_ORIGIN");
    let bookmark = io.setting("BOOKMARK_ORIGIN");
    let Some(cookie) = phone::desktop_cookie(cookies) else {
        // Logout clears the stock cookie in other open tabs too. An auth
        // refusal would make the renderer check its session as a visit.
        // Keep malformed or duplicate session cookies on the denial path.
        return Ok((site == primary || site == bookmark)
            && phone::session_cookies(cookies).next().is_none());
    };
    if !omb_home::SessionCookie::valid_request_cookie(cookie) {
        return Ok(false);
    }
    if site == primary {
        Ok(!phone::browser_grant(io, &bookmark, cookie)?
            && phone::desktop_session(io, cookie, false)?.is_none())
    } else if site == bookmark {
        Ok(!phone::browser_grant(io, &primary, cookie)?)
    } else {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_match_the_pinned_read_forms() {
        for (path, query) in [
            ("/api/limit-resets", ""),
            ("/api/diagnostics/storage", ""),
            ("/api/needs-you", ""),
            ("/api/me", ""),
            ("/api/computers/browsing", ""),
            ("/api/license", ""),
            ("/api/usb-phones", ""),
            ("/api/bots/one/bot-api", ""),
            ("/api/bots", "?messages=3"),
            ("/api/bots/one", "?messages=80"),
            ("/api/threads/one/messages", "?limit=8&before=two"),
            ("/api/threads/one/messages", "?limit=1&around=two"),
            ("/api/threads/one/job", ""),
            ("/api/threads/one/job", "?since=1792354900000"),
            (
                "/api/threads/one/job",
                "?wait=25000&version=abcde-fghij_klmn",
            ),
            (
                "/api/threads/one/job",
                "?since=0&wait=25000&version=abcde-fghij_klmn",
            ),
        ] {
            assert!(read_path(path, query), "{path}{query}");
        }
        for (path, query) in [
            ("/api/INBOX", ""),
            ("/api/inbox/", ""),
            ("/api/inbox/count", "?ticket=ab"),
            ("/api/limit-resets", "?refresh=1"),
            ("/api/diagnostics/storage", "?refresh=1"),
            ("/api/diagnostics/storage/measure", ""),
            ("/api/connectors/connected", ""),
            ("/api/published-apps", ""),
            (
                "/api/published-apps/framing",
                "?url=https://example.com&origin=https://omb.example",
            ),
            ("/api/automation-folders", ""),
            ("/api/usb-phones/dev1/stream", ""),
            ("/api/browser-sites", ""),
            ("/api/browser-sites", "?bot=one"),
            ("/api/browser-sites", "?bot=one&extra=1"),
            ("/api/bots/one/bot-api", "?full=1"),
            ("/api/bots/one/computer/recovery", ""),
            ("/api/bots/one/computer/recovery", "?full=1"),
            ("/api/plan-usage", ""),
            ("/api/bots", "?messages=3&messages=80"),
            ("/api/bots", "?%6dessages=3"),
            ("/api/bots", "?messages=3&own=1"),
            ("/api/threads/one/messages", "?limit=8&before=%61"),
            ("/api/threads/../messages", "?limit=8"),
            ("/api/threads/one/messages/id/file", "?limit=8"),
            ("/api/threads/one/job", "?since=0&"),
            (
                "/api/threads/one/job",
                "?since=0&wait=25001&version=abcde-fghij_klmn",
            ),
            (
                "/api/threads/one/job",
                "?wait=25000&version=abcde-fghij_klmn&full=1",
            ),
            ("/api/events", ""),
            ("/api/team/people", ""),
            ("/api/auth/pair", ""),
            ("/api/auth/pairing", ""),
            ("/api/auth/stream-ticket", ""),
            ("/api/cloud/power", ""),
            ("/api/settings/credentials", ""),
            ("/_omb/export/head", ""),
        ] {
            assert!(!read_path(path, query), "{path}{query}");
        }
    }
}
