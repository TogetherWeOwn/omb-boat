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
    received_at: i64,
}

impl Receipt {
    fn load(io: &Io) -> Result<Option<Self>> {
        io.read(KEY)?
            .map(|value| serde_json::from_str(&value).map_err(|_| JsValue::NULL))
            .transpose()
    }
}

pub fn observation(io: &Io, boat_id: &str) -> Result<Option<Value>> {
    Ok(Receipt::load(io)?
        .filter(|r| r.boat_id == boat_id && r.home_id == io.setting("OMB_CLOUD_MACHINE_ID"))
        .map(|r| json!({"wokeAt":r.woke_at,"receivedAt":r.received_at})))
}

#[wasm_bindgen]
pub fn wake_receipt(
    io: &Io,
    body: &[u8],
    machine: &str,
    timestamp: &str,
    nonce: &str,
    signature: &str,
    store: bool,
) -> Result<u16> {
    let received_at = io.ms();
    let home_id = io.setting("OMB_CLOUD_MACHINE_ID");
    let Some(signed_at) = timestamp.parse::<u64>().ok().filter(|&time| {
        time.to_string() == timestamp
            && (received_at as u64 / 1000).abs_diff(time) <= SIGNING_SKEW_S
            && omb_home::Signing::new(time, nonce).is_ok()
    }) else {
        return Ok(401);
    };
    if machine != home_id
        || !(3..=128).contains(&machine.len())
        || !machine.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !machine
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || nonce.len() != 24
    {
        return Ok(401);
    }
    let Some(tag) = signature
        .strip_prefix("v1=")
        .filter(|tag| tag.len() == 43)
        .and_then(|tag| URL_SAFE_NO_PAD.decode(tag).ok())
    else {
        return Ok(401);
    };
    let secret = io.setting("OMB_CLOUD_BOOTSTRAP_SECRET");
    let digest = Sha256::digest(body);
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| JsValue::NULL)?;
    mac.update(
        format!("omb-power-woke-v1\n{machine}\n{timestamp}\n{nonce}\n{digest:x}").as_bytes(),
    );
    if mac.verify_slice(&tag).is_err() {
        return Ok(401);
    }
    let Ok(notice) = serde_json::from_slice::<Notice>(body) else {
        return Ok(400);
    };
    if notice.v != 1 || !(1..=MAX_SAFE_MS).contains(&notice.woke_at) {
        return Ok(400);
    }
    if !store {
        return Ok(204);
    }

    // The signed clock can be corrected after Home captures wokeAt. Use only
    // signed seconds to order deliveries. Equal seconds keep the first receipt.
    // The check and the one write run synchronously in the Durable Object.
    let boat_id = io.setting("BOAT_MACHINE_ID");
    if paused(io)?
        || io.read("machine")?.as_ref() != Some(&boat_id)
        || Receipt::load(io)?.is_some_and(|r| r.home_id == home_id && r.signed_at >= signed_at)
    {
        return Ok(204);
    }
    let receipt = Receipt {
        home_id,
        boat_id,
        signed_at,
        woke_at: notice.woke_at,
        received_at,
    };
    io.write(
        KEY,
        &serde_json::to_string(&receipt).map_err(|_| JsValue::NULL)?,
    )?;
    Ok(204)
}
