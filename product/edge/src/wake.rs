use crate::{
    lifecycle::paused,
    transport::{Io, Result},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wasm_bindgen::prelude::*;

pub const PATH: &str = "/api/cloud/machines/woke";
const KEY: &str = "lastHomeWake";
const SIGNING_SKEW_S: u64 = 300;
const MAX_SAFE_MS: u64 = 9_007_199_254_740_991;
const MAX_RECENT: usize = 64;

#[derive(Deserialize)]
struct Admission<'a> {
    machine: &'a str,
    timestamp: &'a str,
    nonce: &'a str,
    signature: &'a str,
    received_at: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Notice {
    v: u8,
    woke_at: u64,
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    home_id: String,
    boat_id: String,
    signed_at: u64,
    woke_at: u64,
    received_at: u64,
    #[serde(default)]
    recent: Vec<(u64, NoticeId)>,
}

#[derive(Deserialize, Serialize)]
enum NoticeId {
    SignatureHash(String),
    // Receipts written before replay tracking only identify the two clocks.
    LegacyWakeTime(u64),
}

impl Receipt {
    fn load(io: &Io) -> Result<Option<Self>> {
        io.read(KEY)?
            .map(|value| serde_json::from_str(&value).map_err(|_| JsValue::NULL))
            .transpose()
    }

    fn record(mut self, io: &Io, tag: &[u8]) -> Result<u16> {
        // All reads and the one write are synchronous in the Durable Object.
        if paused(io)? || io.read("machine")?.as_ref() != Some(&self.boat_id) {
            return Ok(409);
        }

        // A replacement can correct its signing clock. Order only within the
        // binding, but remember already recorded notices across replacements.
        let fingerprint = URL_SAFE_NO_PAD.encode(Sha256::digest(tag));
        if let Some(previous) = Self::load(io)?.filter(|r| r.home_id == self.home_id) {
            if previous.boat_id == self.boat_id && previous.signed_at >= self.signed_at {
                return Ok(204);
            }
            self.recent = previous.recent;
            if self.recent.is_empty() {
                self.recent.push((
                    previous.signed_at,
                    NoticeId::LegacyWakeTime(previous.woke_at),
                ));
            }
            if self.recent.iter().any(|(at, id)| {
                *at == self.signed_at
                    && match id {
                        NoticeId::SignatureHash(hash) => *hash == fingerprint,
                        NoticeId::LegacyWakeTime(time) => *time == self.woke_at,
                    }
            }) {
                return Ok(204);
            }
            self.recent
                .retain(|(at, _)| at.saturating_add(SIGNING_SKEW_S) >= self.received_at / 1000);
            // Never evict a still-valid fingerprint to make room.
            if self.recent.len() >= MAX_RECENT {
                return Ok(409);
            }
        }
        self.recent
            .push((self.signed_at, NoticeId::SignatureHash(fingerprint)));
        io.write(
            KEY,
            &serde_json::to_string(&self).map_err(|_| JsValue::NULL)?,
        )?;
        Ok(204)
    }
}

pub fn observation(io: &Io, boat_id: &str) -> Result<Option<Value>> {
    Ok(Receipt::load(io)?
        .filter(|r| r.boat_id == boat_id && r.home_id == io.setting("OMB_CLOUD_MACHINE_ID"))
        .map(|r| json!({"wokeAt":r.woke_at,"receivedAt":r.received_at})))
}

#[wasm_bindgen]
pub fn wake_receipt(io: &Io, body: &[u8], metadata: &str, store: bool) -> u16 {
    let Ok(Admission {
        machine,
        timestamp,
        nonce,
        signature,
        received_at,
    }) = serde_json::from_str(metadata)
    else {
        return 401;
    };
    let home_id = io.setting("OMB_CLOUD_MACHINE_ID");
    let Some(signed_at) = timestamp.parse::<u64>().ok().filter(|&time| {
        time.to_string() == timestamp
            && (1..=MAX_SAFE_MS).contains(&received_at)
            && (received_at / 1000).abs_diff(time) <= SIGNING_SKEW_S
            && omb_home::Signing::new(time, nonce).is_ok()
    }) else {
        return 401;
    };
    if machine != home_id
        || !(3..=128).contains(&machine.len())
        || !machine.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !machine
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || nonce.len() != 24
    {
        return 401;
    }
    let Some(tag) = signature
        .strip_prefix("v1=")
        .filter(|tag| tag.len() == 43)
        .and_then(|tag| URL_SAFE_NO_PAD.decode(tag).ok())
    else {
        return 401;
    };
    let secret = io.setting("OMB_CLOUD_BOOTSTRAP_SECRET");
    let digest = Sha256::digest(body);
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(
        format!("omb-power-woke-v1\n{machine}\n{timestamp}\n{nonce}\n{digest:x}").as_bytes(),
    );
    if mac.verify_slice(&tag).is_err() {
        return 401;
    }
    // Serde also accepts positional arrays for structs. Home sends an object.
    if !body.trim_ascii_start().starts_with(b"{") {
        return 400;
    }
    let Ok(notice) = serde_json::from_slice::<Notice>(body) else {
        return 400;
    };
    if notice.v != 1 || !(1..=MAX_SAFE_MS).contains(&notice.woke_at) {
        return 400;
    }
    if !store {
        return 204;
    }

    let receipt = Receipt {
        home_id,
        boat_id: io.setting("BOAT_MACHINE_ID"),
        signed_at,
        woke_at: notice.woke_at,
        received_at,
        recent: Vec::new(),
    };
    receipt.record(io, &tag).unwrap_or(503)
}
