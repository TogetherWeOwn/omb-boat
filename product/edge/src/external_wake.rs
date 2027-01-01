use crate::transport::{Io, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use wasm_bindgen::prelude::*;

pub const PATH: &str = "/api/cloud/machines/wake";
const KEY: &str = "externalWake";
const SKEW_SECONDS: i64 = 300;
const COOLDOWN_MS: i64 = 60_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Wake {
    machine_id: String,
}

fn valid_secret(secret: &str) -> bool {
    secret.len() >= 32 && secret.bytes().all(|c| c.is_ascii_graphic())
}

#[wasm_bindgen]
pub fn external_wake_enabled(io: &Io) -> bool {
    valid_secret(&io.setting("CLOUD_GRANT_SECRET"))
}

fn fresh(timestamp: i64, now: i64) -> bool {
    timestamp > 0 && timestamp.abs_diff(now / 1000) <= SKEW_SECONDS as u64
}

fn verify(
    secret: &str,
    machine: &str,
    now: i64,
    body: &[u8],
    timestamp: &str,
    signature: &str,
) -> u16 {
    if !valid_secret(secret) {
        return 403;
    }
    let payload = (body.len() <= 4096 && body.trim_ascii_start().starts_with(b"{"))
        .then(|| serde_json::from_slice::<Wake>(body).ok())
        .flatten();
    if payload
        .as_ref()
        .is_some_and(|body| body.machine_id != machine)
        || machine.is_empty()
        || !timestamp
            .parse::<i64>()
            .is_ok_and(|at| at.to_string() == timestamp && fresh(at, now))
    {
        return 403;
    }
    let Some(tag) = signature
        .strip_prefix("v1=")
        .filter(|tag| tag.len() == 43)
        .and_then(|tag| URL_SAFE_NO_PAD.decode(tag).ok())
    else {
        return 403;
    };
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(format!("omb-cloud-wake:v1\n{timestamp}\n{machine}").as_bytes());
    if bool::from(mac.finalize().into_bytes().as_slice().ct_eq(&tag)) {
        // Only an authenticated caller can distinguish malformed input from
        // a disabled endpoint. The tag always binds the configured Home ID.
        if payload.is_some() { 200 } else { 400 }
    } else {
        403
    }
}

#[wasm_bindgen]
pub fn verify_external_wake(io: &Io, body: &[u8], timestamp: &str, signature: &str) -> u16 {
    verify(
        &io.setting("CLOUD_GRANT_SECRET"),
        &io.setting("OMB_CLOUD_MACHINE_ID"),
        io.ms(),
        body,
        timestamp,
        signature,
    )
}

#[derive(Deserialize, Serialize)]
pub struct Attempt {
    home_id: String,
    boat_id: String,
    signed_at: i64,
    at: i64,
    accepted: bool,
}

impl Attempt {
    pub fn new(io: &Io, signed_at: i64) -> Self {
        Self {
            home_id: io.setting("OMB_CLOUD_MACHINE_ID"),
            boat_id: io.setting("BOAT_MACHINE_ID"),
            signed_at,
            at: io.ms(),
            accepted: false,
        }
    }

    pub fn load(io: &Io) -> Result<Option<Self>> {
        io.read(KEY)?
            .map(|s| serde_json::from_str(&s).map_err(|_| JsValue::NULL))
            .transpose()
    }

    pub fn coalesce(&self, next: &Self) -> Option<u16> {
        if self.home_id != next.home_id {
            return None;
        }
        let same_boat = self.boat_id == next.boat_id;
        if next.signed_at <= self.signed_at && fresh(self.signed_at, next.at) {
            return Some(if !same_boat {
                409
            } else if self.accepted {
                200
            } else {
                503
            });
        }
        if same_boat && next.at >= self.at && next.at - self.at < COOLDOWN_MS {
            return Some(if self.accepted { 200 } else { 503 });
        }
        None
    }

    pub fn save(&self, io: &Io) -> Result<()> {
        io.write(
            KEY,
            &serde_json::to_string(self).map_err(|_| JsValue::NULL)?,
        )
    }

    pub fn accept(mut self, io: &Io) -> Result<()> {
        self.accepted = true;
        self.save(io)
    }

    pub fn observation(&self, io: &Io, boat_id: &str) -> Option<i64> {
        (self.boat_id == boat_id && self.home_id == io.setting("OMB_CLOUD_MACHINE_ID"))
            .then_some(self.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const MACHINE: &str = "fixture-home";
    const AT: &str = "1800000000";
    const NOW: i64 = 1_800_000_000_000;
    const BODY: &[u8] = br#"{"machineId":"fixture-home"}"#;
    const TAG: &str = "v1=PfJczrv6f2QT1uom2BpPj_yGi9bZ1Y_3l377kwH31gE";

    #[test]
    fn verifies_broker_vector_and_inclusive_skew() {
        for delta in [-300_000, 0, 300_000] {
            assert_eq!(verify(SECRET, MACHINE, NOW + delta, BODY, AT, TAG), 200);
        }
        for delta in [-301_000, 301_000] {
            assert_eq!(verify(SECRET, MACHINE, NOW + delta, BODY, AT, TAG), 403);
        }
    }

    #[test]
    fn refuses_unsafe_secret_and_noncanonical_authentication() {
        for secret in ["", "short", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n"] {
            assert_eq!(verify(secret, MACHINE, NOW, b"invalid", AT, TAG), 403);
        }
        for (timestamp, tag) in [
            ("01800000000", TAG),
            ("+1800000000", TAG),
            (AT, &TAG[3..]),
            (AT, &format!("{TAG}=")),
            // Same decoded bytes with nonzero unused bits.
            (AT, &format!("{}F", &TAG[..TAG.len() - 1])),
        ] {
            assert_eq!(verify(SECRET, MACHINE, NOW, BODY, timestamp, tag), 403);
        }
        assert_eq!(verify(SECRET, "other-home", NOW, BODY, AT, TAG), 403);
    }

    #[test]
    fn only_a_bounded_machine_object_is_accepted() {
        for body in [
            br#"["fixture-home"]"#.as_slice(),
            br#"{"machineId":"fixture-home","extra":0}"#,
            br#"{"machineId":"fixture-home","machineId":"fixture-home"}"#,
            br#"{"machineId":null}"#,
            &vec![b' '; 4097],
        ] {
            assert_eq!(verify(SECRET, MACHINE, NOW, body, AT, TAG), 400);
        }
    }

    #[test]
    fn cooldown_and_replay_survive_replacement_and_failure() {
        let attempt = |boat: &str, seconds, accepted| Attempt {
            home_id: MACHINE.into(),
            boat_id: boat.into(),
            signed_at: NOW / 1000 + seconds,
            at: NOW + seconds * 1000,
            accepted,
        };
        let success = attempt("first", 0, true);
        let failure = attempt("first", 0, false);
        assert_eq!(success.coalesce(&attempt("first", 59, false)), Some(200));
        assert_eq!(failure.coalesce(&attempt("first", 59, false)), Some(503));
        assert_eq!(failure.coalesce(&attempt("first", 60, false)), None);
        let mut next = attempt("second", 61, false);
        next.signed_at = success.signed_at;
        assert_eq!(success.coalesce(&next), Some(409));
        next.boat_id = "first".into();
        assert_eq!(success.coalesce(&next), Some(200));
        assert_eq!(failure.coalesce(&next), Some(503));

        // A backward Worker clock adjustment must not trap newer signed wakes in cooldown.
        let mut clock_back = attempt("first", 10, false);
        clock_back.at = NOW - 5_000;
        assert_eq!(success.coalesce(&clock_back), None);
        assert_eq!(failure.coalesce(&clock_back), None);
    }
}
