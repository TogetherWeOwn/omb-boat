use crate::{
    http::Route,
    phone,
    transport::{Io, Result},
};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use wasm_bindgen::prelude::*;

pub const PAIR: &str = "/api/bot-link/pair";
pub const SYNC: &str = "/api/bot-link/sync";
pub const FILE: &str = "/api/bot-link/file";
const KEY: &str = "bot-link/v1";
const CAPACITY: usize = 32;
const INVITE_MS: i64 = 10 * 60_000;
const TERM_MS: i64 = 30 * 86_400_000;
const MAX_AGE_MS: i64 = 180 * 86_400_000;

pub fn bearer_route(path: &str, method: &str) -> Option<Route> {
    match (path, method) {
        (PAIR, "POST") => Some(Route::LinkInvite),
        (SYNC, "POST") => Some(Route::LinkSync),
        (FILE, "GET" | "PUT") => Some(Route::LinkFile),
        _ => None,
    }
}

#[wasm_bindgen]
pub fn link_file_limit() -> u32 {
    100 * 1024 * 1024
}

#[wasm_bindgen]
pub fn link_level(value: &str) -> bool {
    matches!(value, "1" | "2" | "3")
}

#[derive(Deserialize)]
struct Descriptor {
    #[serde(rename = "environmentId")]
    environment_id: String,
    capabilities: Capabilities,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    cloud_home: bool,
    #[serde(default)]
    cloud_team: bool,
    bot_link: u8,
    bot_link_invite: u8,
}

#[wasm_bindgen]
pub fn link_discovery(body: &str) -> Option<String> {
    let descriptor: Descriptor = serde_json::from_str(body).ok()?;
    let caps = descriptor.capabilities;
    (caps.cloud_home
        && !caps.cloud_team
        && caps.bot_link == 3
        && caps.bot_link_invite == 1
        && peer_id(&descriptor.environment_id))
    .then(|| {
        serde_json::json!({
            "environmentId": descriptor.environment_id,
            "capabilities": {"botLink": caps.bot_link, "botLinkInvite": caps.bot_link_invite},
        })
        .to_string()
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pairing {
    computer: Place,
    name: String,
    kind: Option<String>,
    invite: Option<bool>,
}

impl Pairing {
    fn parse(body: &str) -> Option<Self> {
        let pair: Self = serde_json::from_str(body).ok()?;
        (valid_place(&pair.computer)
            && valid_name(&pair.name)
            && matches!(pair.kind.as_deref(), None | Some("computer" | "server"))
            && pair.invite != Some(false))
        .then_some(pair)
    }

    fn redeems(&self, spent: &Grant) -> bool {
        self.computer.id == spent.peer
            && self.invite.is_none()
            && self.kind.as_deref() == Some("server")
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Issued {
    Link {
        token: String,
        place: Place,
    },
    Invite {
        invite: String,
        place: Place,
        #[serde(rename = "expiresInMs")]
        expires_in_ms: i64,
    },
}

fn peer_id(value: &str) -> bool {
    !value.is_empty() && value.encode_utf16().count() <= 200
}

fn valid_name(value: &str) -> bool {
    (1..=120).contains(&value.trim().encode_utf16().count())
}

fn valid_place(place: &Place) -> bool {
    peer_id(&place.id) && valid_name(&place.name)
}

#[derive(Deserialize, Serialize)]
struct Grant {
    digest: String,
    site: String,
    peer: String,
    issuer: String,
    invite: bool,
    until: i64,
    max_until: i64,
}

impl Grant {
    fn renew(&mut self, now: i64) -> bool {
        if self.invite || self.until <= now || self.until - now > TERM_MS / 2 {
            return false;
        }
        let until = self.max_until.min(now + TERM_MS);
        let extended = until > self.until;
        self.until = until;
        extended
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Registry {
    scope: String,
    revision: u64,
    grants: Vec<Grant>,
}

fn digest(io: &Io, purpose: &str, values: &[&str]) -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let mut mac = Hmac::<Sha256>::new_from_slice(io.setting("OWNER_KEY").as_bytes()).unwrap();
    for field in ["omb-bot-link-v1", purpose]
        .into_iter()
        .chain(values.iter().copied())
    {
        mac.update(field.as_bytes());
        mac.update(&[0]);
    }
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

pub fn active_count(io: &Io) -> Result<usize> {
    Ok(Registry::read(io, false)?.map_or(0, |r| r.grants.iter().filter(|g| !g.invite).count()))
}

impl Registry {
    fn load(io: &Io) -> Result<Option<Self>> {
        Self::read(io, true)
    }

    fn read(io: &Io, reset_stale: bool) -> Result<Option<Self>> {
        let machine = io.setting("BOAT_MACHINE_ID");
        if io.read("machine")?.as_deref() != Some(&machine) {
            if reset_stale && io.read(KEY)?.is_some() {
                Self::default().save(io)?;
            }
            return Ok(None);
        }
        let scope = digest(
            io,
            "scope",
            &[
                &machine,
                &io.setting("BOAT_ORIGIN"),
                &io.setting("OMB_CLOUD_MACHINE_ID"),
                &io.setting("PUBLIC_ORIGIN"),
                &io.setting("BOOKMARK_ORIGIN"),
                &io.read("activation")?.unwrap_or_default(),
            ],
        );
        let mut r: Self = io
            .read(KEY)?
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|_| JsValue::NULL)?
            .unwrap_or_default();
        if r.scope != scope {
            let fresh = Self {
                scope,
                ..Self::default()
            };
            if reset_stale && (!r.grants.is_empty() || !r.scope.is_empty()) {
                fresh.save(io)?;
            }
            return Ok(Some(fresh));
        }
        r.prune(io.ms());
        Ok(Some(r))
    }

    fn prune(&mut self, now: i64) {
        self.grants.retain(|g| g.until > now);
    }

    fn save(&self, io: &Io) -> Result<()> {
        io.write(
            KEY,
            &serde_json::to_string(self).map_err(|_| JsValue::NULL)?,
        )
    }

    fn insert(&mut self, grant: Grant) -> bool {
        if self
            .grants
            .iter()
            .any(|g| bool::from(g.digest.as_bytes().ct_eq(grant.digest.as_bytes())))
        {
            return false;
        }
        // There is one accepted link per peer at Home, even across origins.
        self.grants
            .retain(|g| grant.invite || g.invite || g.peer != grant.peer);
        self.grants.push(grant);
        if self.grants.len() > CAPACITY {
            self.grants.remove(0);
        }
        true
    }

    fn find(&self, io: &Io, site: &str, auth: &str, invite: bool) -> Option<usize> {
        let tag = digest(io, "bearer", &[phone::bearer(auth)?]);
        self.grants.iter().position(|g| {
            g.site == site
                && bool::from(g.digest.as_bytes().ct_eq(tag.as_bytes()))
                && g.invite == invite
        })
    }

    fn revision(&self) -> String {
        format!("{}:{}", self.scope, self.revision)
    }
}

#[wasm_bindgen]
pub fn link_revision(io: &Io) -> Result<Option<String>> {
    Ok(Registry::load(io)?.map(|r| r.revision()))
}

/// An invite is spent before reading its body or contacting Home.
#[wasm_bindgen]
pub fn link_spend(io: &Io, site: &str, auth: &str) -> Result<Option<String>> {
    let Some(mut r) = Registry::load(io)? else {
        return Ok(None);
    };
    let Some(index) = r.find(io, site, auth, true) else {
        return Ok(None);
    };
    let spent = r.grants.remove(index);
    r.save(io)?;
    Ok(Some(
        serde_json::to_string(&spent).map_err(|_| JsValue::NULL)?,
    ))
}

#[wasm_bindgen]
pub fn link_live(io: &Io, site: &str, auth: &str, invite: bool) -> Result<Option<f64>> {
    let Some(r) = Registry::load(io)? else {
        return Ok(None);
    };
    Ok(r.find(io, site, auth, invite)
        .map(|i| (r.grants[i].until - io.ms()) as f64))
}

#[wasm_bindgen]
pub fn link_pair_peer(body: &str, spent: Option<String>) -> Option<String> {
    let pair = Pairing::parse(body)?;
    if let Some(spent) = spent
        && !pair.redeems(&serde_json::from_str(&spent).ok()?)
    {
        return None;
    }
    Some(pair.computer.id)
}

#[wasm_bindgen]
pub fn link_capture(
    io: &Io,
    site: &str,
    owner_cookie: &str,
    body: &str,
    reply: &str,
    revision: &str,
    spent: Option<String>,
) -> Result<bool> {
    let Some(mut r) = Registry::load(io)? else {
        return Ok(false);
    };
    if r.revision() != revision {
        return Ok(false);
    }
    let (Some(pair), Ok(issued)) = (Pairing::parse(body), serde_json::from_str::<Issued>(reply))
    else {
        return Ok(false);
    };
    let now = io.ms();
    let invite = pair.invite == Some(true);
    let (secret, term) = match issued {
        Issued::Link { token, place } if !invite && valid_place(&place) => (token, TERM_MS),
        Issued::Invite {
            invite: token,
            place,
            expires_in_ms,
        } if invite
            && pair.kind.as_deref() == Some("server")
            && valid_place(&place)
            && (1..=INVITE_MS).contains(&expires_in_ms) =>
        {
            (token, expires_in_ms)
        }
        _ => return Ok(false),
    };
    let issuer = if let Some(spent) = spent {
        let spent: Grant = serde_json::from_str(&spent).map_err(|_| JsValue::NULL)?;
        if spent.site != site || spent.until <= now || !pair.redeems(&spent) {
            return Ok(false);
        }
        spent.issuer
    } else {
        let Some(cookie) = phone::desktop_cookie(owner_cookie) else {
            return Ok(false);
        };
        digest(io, "issuer", &[cookie])
    };
    let Some(secret) = secret
        .strip_prefix("omb_sess_")
        .filter(|s| crate::auth::key_shape(s))
    else {
        return Ok(false);
    };
    if !r.insert(Grant {
        digest: digest(io, "bearer", &[secret]),
        site: site.into(),
        peer: pair.computer.id,
        issuer,
        invite,
        until: now + term,
        max_until: now + if invite { term } else { MAX_AGE_MS },
    }) {
        return Ok(false);
    }
    r.save(io)?;
    Ok(true)
}

#[wasm_bindgen]
pub fn link_finish(io: &Io, site: &str, auth: &str, revoke: bool) -> Result<bool> {
    let Some(mut r) = Registry::load(io)? else {
        return Ok(false);
    };
    let Some(index) = r.find(io, site, auth, false) else {
        return Ok(false);
    };
    if revoke {
        r.grants.remove(index);
        r.save(io)?;
    } else if r.grants[index].renew(io.ms()) {
        r.save(io)?;
    }
    Ok(true)
}

/// Owner unlink applies to the named peer (or all peers when absent) at Home.
/// A targeted unlink with a malformed peer ID leaves unrelated grants untouched.
#[wasm_bindgen]
pub fn link_unlink(io: &Io, peer: Option<String>) -> Result<()> {
    let Some(mut r) = Registry::load(io)? else {
        return Ok(());
    };
    if let Some(peer) = peer {
        if !peer_id(&peer) {
            return Ok(());
        }
        r.grants.retain(|g| g.peer != peer);
    } else {
        r.grants.clear();
    }
    // Fence a pair response already in flight, even if no grant exists yet.
    r.revision = r.revision.checked_add(1).ok_or(JsValue::NULL)?;
    r.save(io)
}

/// Logout applies to every link and invite issued by the departing cookie.
#[wasm_bindgen]
pub fn link_revoke_owner(io: &Io, cookies: &str) -> Result<()> {
    let Some(mut r) = Registry::load(io)? else {
        return Ok(());
    };
    let Some(cookie) = phone::desktop_cookie(cookies) else {
        return Ok(());
    };
    let issuer = digest(io, "issuer", &[cookie]);
    r.grants.retain(|g| g.issuer != issuer);
    // Fence a pair response already in flight, even if no grant exists yet.
    r.revision = r.revision.checked_add(1).ok_or(JsValue::NULL)?;
    r.save(io)
}

#[wasm_bindgen]
pub fn link_goodbye(body: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Sync {
        frames: Vec<serde_json::Value>,
    }
    serde_json::from_slice::<Sync>(body).is_ok_and(|sync| {
        sync.frames.iter().any(|f| {
            f.as_object().is_some_and(|object| {
                object.len() == 1 && object.get("t").and_then(|t| t.as_str()) == Some("bye")
            })
        })
    })
}

#[wasm_bindgen]
pub fn link_owner(io: &Io, site: &str, cookies: &str) -> Result<Option<String>> {
    let Some(cookie) = phone::desktop_cookie(cookies) else {
        return Ok(None);
    };
    let owner = crate::auth::authorize(&io.setting("OWNER_KEY"), site, cookies, io.now() / 1000.);
    Ok((owner
        || (site == io.setting("BOOKMARK_ORIGIN")
            && phone::desktop_session(io, cookie, false)?.is_some()))
    .then(|| cookie.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(digest: usize, peer: &str, invite: bool) -> Grant {
        Grant {
            digest: digest.to_string(),
            site: "https://home.example".into(),
            peer: peer.into(),
            issuer: "browser".into(),
            invite,
            until: if invite { INVITE_MS } else { TERM_MS },
            max_until: if invite { INVITE_MS } else { MAX_AGE_MS },
        }
    }

    #[test]
    fn scoped_routes_match_stock_exact_methods_and_paths() {
        for (path, method, route) in [
            (PAIR, "POST", Route::LinkInvite),
            (SYNC, "POST", Route::LinkSync),
            (FILE, "GET", Route::LinkFile),
            (FILE, "PUT", Route::LinkFile),
        ] {
            assert_eq!(bearer_route(path, method), Some(route));
            assert_eq!(bearer_route(&format!("{path}/"), method), None);
            assert_eq!(bearer_route(&path.to_ascii_uppercase(), method), None);
        }
        for (path, method) in [
            (PAIR, "DELETE"),
            (SYNC, "GET"),
            (FILE, "HEAD"),
            (FILE, "POST"),
            ("/api/bot-link/commands", "PUT"),
            ("/api/auth/session", "GET"),
        ] {
            assert_eq!(bearer_route(path, method), None);
        }
    }

    #[test]
    fn replacement_is_per_peer_and_oldest_issuance_is_evicted() {
        let mut r = Registry::default();
        for n in 0..CAPACITY {
            assert!(r.insert(grant(n, &format!("peer-{n}"), false)));
        }
        assert!(!r.insert(grant(0, "another-peer", false)));
        assert!(r.insert(grant(CAPACITY, "peer-1", true)));
        assert_eq!(r.grants.len(), CAPACITY);
        assert!(r.grants.iter().all(|g| g.peer != "peer-0"));
        let mut replacement = grant(CAPACITY + 1, "peer-1", false);
        replacement.site = "https://other.example".into();
        assert!(r.insert(replacement));
        let peers: Vec<_> = r.grants.iter().filter(|g| g.peer == "peer-1").collect();
        assert_eq!(peers.len(), 2);
        assert_eq!(
            peers.iter().find(|g| !g.invite).unwrap().site,
            "https://other.example"
        );
    }

    #[test]
    fn a_live_link_renews_halfway_up_to_its_maximum_but_an_invite_never_renews() {
        let mut link = grant(1, "peer", false);
        assert!(!link.renew(TERM_MS / 2 - 1));
        assert!(link.renew(TERM_MS / 2));
        assert_eq!(link.until, TERM_MS + TERM_MS / 2);
        assert!(!link.renew(link.until));
        link.until = MAX_AGE_MS - 1;
        assert!(link.renew(MAX_AGE_MS - TERM_MS / 2));
        assert_eq!(link.until, MAX_AGE_MS);
        assert!(!link.renew(MAX_AGE_MS - 1));
        let mut invite = grant(2, "server", true);
        assert!(!invite.renew(INVITE_MS - 1));

        let mut r = Registry {
            grants: vec![link, invite],
            ..Registry::default()
        };
        r.prune(INVITE_MS - 1);
        assert_eq!(r.grants.len(), 2);
        r.prune(INVITE_MS);
        assert_eq!(r.grants.len(), 1);
        r.prune(MAX_AGE_MS);
        assert!(r.grants.is_empty());
    }

    #[test]
    fn invites_redeem_only_for_the_named_server_and_replies_carry_one_credential() {
        let spent = serde_json::to_string(&grant(1, "server", true)).unwrap();
        let server = serde_json::json!({
            "computer":{"id":"server","name":"Server"}, "name":"Home", "kind":"server"
        });
        assert_eq!(
            link_pair_peer(&server.to_string(), Some(spent.clone())),
            Some("server".into())
        );
        for (field, value) in [
            ("kind", serde_json::json!("computer")),
            (
                "computer",
                serde_json::json!({"id":"other","name":"Server"}),
            ),
            ("invite", serde_json::json!(true)),
            ("extra", serde_json::json!(true)),
        ] {
            let mut invalid = server.clone();
            invalid[field] = value;
            assert_eq!(
                link_pair_peer(&invalid.to_string(), Some(spent.clone())),
                None
            );
        }
        let mixed = r#"{"token":"link","invite":"one-time","expiresInMs":60,"place":{"id":"home","name":"Home"}}"#;
        assert!(serde_json::from_str::<Issued>(mixed).is_err());
    }

    #[test]
    fn only_a_stock_bye_frame_ends_an_accepted_exchange() {
        assert!(link_goodbye(br#"{"frames":[{"t":"hello"},{"t":"bye"}]}"#));
        for body in [
            br#"{"frames":[{"t":"bye","extra":true}]}"#.as_slice(),
            br#"{"frames":[{"text":"bye"}]}"#,
            br#"{"frames":[{"frame":{"t":"bye"}}]}"#,
            br#"{"frames":"bye"}"#,
        ] {
            assert!(!link_goodbye(body));
        }
    }

    #[test]
    fn discovery_projects_only_the_supported_personal_home_capabilities() {
        let data = serde_json::json!({
            "environmentId":"home", "label":"private", "platform":"linux",
            "capabilities":{"cloudHome":true,"botLink":3,"botLinkInvite":1,"private":true}
        });
        let result = link_discovery(&data.to_string()).unwrap();
        assert_eq!(
            result,
            r#"{"capabilities":{"botLink":3,"botLinkInvite":1},"environmentId":"home"}"#
        );
        for (key, value) in [
            ("cloudTeam", true.into()),
            ("botLink", 2.into()),
            ("botLinkInvite", 0.into()),
        ] {
            let mut denied = data.clone();
            denied["capabilities"][key] = value;
            assert_eq!(link_discovery(&denied.to_string()), None);
        }
    }
}
