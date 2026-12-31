//! The server's /pair link puts the code in a fragment, invisible to HTTP.
//! Serve the small landing document at the edge so a visit alone cannot
//! start a machine. Only Home can redeem an invitation or issue its cookie.
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use wasm_bindgen::prelude::*;

const SCRIPT: &str = include_str!("pair.js");

#[wasm_bindgen]
pub fn devices_script() -> String {
    include_str!("devices.js").to_owned()
}

#[wasm_bindgen]
pub fn pair_script_hash() -> String {
    STANDARD.encode(Sha256::digest(SCRIPT))
}

#[wasm_bindgen]
pub fn pair_page() -> String {
    let style = crate::android::STYLE;
    format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Connect to Home · OpenMausBot</title><style>{style}</style>
<main><small>OpenMausBot</small><h1>Connect to Home</h1>
<p>Use a fresh code from Settings → Devices on your own Home. Keep that panel open while connecting.</p>
<form><label>Pairing code<input name="code" required autocomplete="off" spellcheck="false" maxlength="64" placeholder="XXXX-XXXX-XXXX"></label>
<button type="submit">Connect</button></form>
<p role="status" aria-live="polite"></p></main><script>{SCRIPT}</script></html>"#
    )
}
