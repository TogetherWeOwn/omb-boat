//! The pinned desktop's own-server lending probe. The stock Home still
//! authenticates the cookie and authorizes every computer operation.
use crate::{
    phone,
    transport::{Io, Result},
};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

pub const SESSION: &str = "/api/auth/session";
pub const DISCOVERY: &str = "/.well-known/openmausbot/environment";
const VERSION: &str = "0.1.227";

fn uuid(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 36
        && matches!(b[14], b'1'..=b'8')
        && matches!(b[19], b'8' | b'9' | b'a' | b'b')
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
}

pub fn computer_path(path: &str) -> bool {
    match path.strip_prefix("/api/shared-computers/") {
        Some("connect") => true,
        Some(action) => action.split_once('/').is_some_and(|(id, action)| {
            uuid(id) && matches!(action, "poll" | "lease" | "result" | "disconnect")
        }),
        None => false,
    }
}

pub fn computer_secret(secret: &str) -> bool {
    secret.len() == 64
        && secret
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

// For this release the invitation's cookie session has no owner email.
// The signed-in Cloud reply uses admin for ownership. Extra session fields
// (e.g. cloudGuest, hosted, team, speaker or reactor) disqualify this view.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OwnerSession<'a> {
    kind: &'a str,
    via: &'a str,
    id: &'a str,
    environment_id: &'a str,
    label: String,
    scopes: [&'a str; 2],
    expires_at: i64,
    #[serde(skip_serializing)]
    cloud_home: bool,
    speech_approval: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor<'a> {
    environment_id: &'a str,
    version: &'a str,
    platform: &'a str,
    #[serde(borrow)]
    capabilities: Capabilities<'a>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities<'a> {
    remote_sessions: bool,
    cloud_home: bool,
    #[serde(default)]
    cloud_team: bool,
    bot_move: u8,
    shared_computers: bool,
    self_update: &'a str,
}

fn cookie_namespace(cookie: &str, environment: &str) -> bool {
    let suffix: String = environment
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();
    cookie
        .strip_prefix("omb_session_")
        .and_then(|pair| pair.split_once('='))
        .and_then(|(name, _)| name.split_once('_'))
        .is_some_and(|(port, name)| {
            port.parse::<u16>()
                .is_ok_and(|number| number != 0 && number.to_string() == port)
                && name == suffix
        })
}

#[wasm_bindgen]
pub fn desktop_lending_view(
    io: &Io,
    cookies: &str,
    session: &str,
    descriptor: &str,
) -> Result<Option<String>> {
    let Some(cookie) = phone::desktop_cookie(cookies) else {
        return Ok(None);
    };
    let Some((id, environment, version)) = phone::lending_device(io, cookie)? else {
        return Ok(None);
    };
    let (Ok(session), Ok(descriptor)) = (
        serde_json::from_str::<OwnerSession>(session),
        serde_json::from_str::<Descriptor>(descriptor),
    ) else {
        return Ok(None);
    };
    let caps = descriptor.capabilities;
    // botMove is Cloud Home's check for no guests or shared membership.
    // The session shape also detects shared sign-in lists and other people.
    if session.kind != "session"
        || session.via != "cookie"
        || session.id != id
        || !uuid(&id)
        || session.environment_id != environment
        || descriptor.environment_id != environment
        || !uuid(&environment)
        || !cookie_namespace(cookie, &environment)
        || session.expires_at <= io.ms()
        || !session.cloud_home
        || !session.scopes.contains(&"admin")
        || !session.scopes.contains(&"client")
        || !matches!(session.speech_approval, "mac" | "none")
        || descriptor.platform.is_empty()
        || version != VERSION
        || descriptor.version != VERSION
        || !caps.remote_sessions
        || !caps.cloud_home
        || caps.cloud_team
        || caps.bot_move != 1
        || !caps.shared_computers
        || caps.self_update != "operator"
    {
        return Ok(None);
    }
    let mut reply = serde_json::to_value(session).map_err(|_| JsValue::NULL)?;
    reply["own"] = serde_json::Value::Bool(true);
    Ok(Some(reply.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_paths_use_a_single_uuid_and_action() {
        let id = "1584068f-46a9-4bf8-827a-f8ede7136980";
        assert!(computer_path("/api/shared-computers/connect"));
        for action in ["poll", "lease", "result", "disconnect"] {
            assert!(computer_path(&format!(
                "/api/shared-computers/{id}/{action}"
            )));
        }
        for action in ["poll/", "pol%6c", "poll/lease", "link", "forget", "poll?"] {
            assert!(!computer_path(&format!(
                "/api/shared-computers/{id}/{action}"
            )));
        }
        assert!(!computer_path("/api/shared-computers/1584068f/poll"));
        assert!(cookie_namespace("omb_session_8799_1584068f46a9=opaque", id));
        assert!(!cookie_namespace(
            "omb_session_8799_1584068f46a8=opaque",
            id
        ));
        assert!(!cookie_namespace(
            "omb_session_08799_1584068f46a9=opaque",
            id
        ));
    }
}
