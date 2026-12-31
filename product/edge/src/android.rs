//! Render Home's one-time Android invitation locally. Never put the secret
//! in a navigation URL, a third-party image request or browser storage.
use base64::{Engine, engine::general_purpose::STANDARD};
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use wasm_bindgen::prelude::*;

pub(crate) const STYLE: &str = r#"
*{box-sizing:border-box}body{margin:0;background:#f2f6f7;color:#142a36;font:16px/1.5 system-ui,sans-serif}
main{width:min(30rem,94%);margin:5vh auto;background:white;border:1px solid #d5e0e5;border-radius:20px;padding:clamp(16px,5vw,36px)}
h1{font-size:1.55rem;letter-spacing:-.03em;line-height:1.18;margin:.6rem 0 1rem}
small{font-weight:650;letter-spacing:.04em;color:#106864}a{color:#08665f}
svg{display:block;width:min(100%,360px);margin:1rem auto}code{font-weight:bold;letter-spacing:.06em}
button{color:white;background:#09625d;border:0;border-radius:10px;padding:.8rem 1.1rem;font:inherit;font-weight:650;cursor:pointer}
button:hover{background:#064d49}p{margin:.8rem 0 1.3rem}footer{margin-top:1.4rem}
input{display:block;width:100%;margin:.3rem 0 1rem;padding:.7rem;border:1px solid #879da1;border-radius:8px;font:inherit}
"#;

#[wasm_bindgen]
pub fn android_style_hash() -> String {
    STANDARD.encode(Sha256::digest(STYLE))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Invite {
    code: String,
    credential: String,
    invite_url: String,
}

fn qr(site: &str, response: &str) -> Option<(String, i32, String)> {
    let host = site.strip_prefix("https://")?;
    let offer: Invite = serde_json::from_str(response).ok()?;
    let key = offer.credential.strip_prefix("omb_pair_")?;
    if !crate::auth::key_shape(key)
        || offer.code.len() != 14
        || !offer.code.bytes().enumerate().all(|(i, c)| match i {
            4 | 9 => c == b'-',
            _ => b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(&c),
        })
    {
        return None;
    }
    // Match the stock direct link exactly. Only the optional display name
    // may follow the credential. Never advertise alternate endpoints.
    let prefix = format!(
        "openmausbot://pair?address=https%3A%2F%2F{host}&token={}",
        offer.credential
    );
    let extra = offer.invite_url.strip_prefix(&prefix)?;
    if !extra.is_empty() && (!extra.starts_with("&name=") || extra[6..].contains(['&', '#'])) {
        return None;
    }
    if offer.invite_url.len() > 768 || !offer.invite_url.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let qr = QrCode::encode_text(&offer.invite_url, QrCodeEcc::Medium).ok()?;
    let side = qr.size() + 8;
    let mut path = String::new();
    for y in 0..qr.size() {
        for x in 0..qr.size() {
            if qr.get_module(x, y) {
                write!(path, "M{} {}h1v1h-1z", x + 4, y + 4).ok()?;
            }
        }
    }
    Some((offer.code, side, path))
}

/// Render the same validated native invitation for the stock Devices card.
/// Only numeric SVG geometry crosses into the DOM adapter.
#[wasm_bindgen]
pub fn phone_geometry(site: &str, response: &str) -> Option<String> {
    let (_, side, path) = qr(site, response)?;
    Some(serde_json::json!({"side":side,"path":path}).to_string())
}

fn image(site: &str, response: &str) -> Option<String> {
    let (code, side, path) = qr(site, response)?;
    Some(format!(
        r#"<h1>Scan with OpenMausBot</h1>
<p>Open the Android app and choose its QR scanner. This one-time code grants owner access. Keep it private.</p>
<svg xmlns="http://www.w3.org/2000/svg" role="img" aria-label="One-time Android invitation" viewBox="0 0 {side} {side}" shape-rendering="crispEdges"><rect width="100%" height="100%" fill="white"/><path d="{path}" fill="black"/></svg>
<p>If your app accepts a manual code, enter <strong>{site}</strong> and <code>{}</code>.</p>
<p>The invitation expires two minutes after creation. Check the phone in Home under Settings → Devices.</p>
<a href="/_omb/android">Start again</a>"#,
        code
    ))
}

#[wasm_bindgen]
pub fn android_page(site: &str, response: Option<String>) -> Option<String> {
    let content = match response {
        Some(body) => image(site, &body)?,
        None => String::from(
            r#"<h1>Pair your Android phone</h1>
<p>Have the OpenMausBot scanner ready on your phone. The QR works for two minutes and grants owner access. Only pair your own device.</p>
<form action="/_omb/android" method="post"><button name="create" value="1">Create Android QR</button></form>"#,
        ),
    };
    Some(format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Pair Android · OpenMausBot</title><style>{STYLE}</style><main><small>OpenMausBot</small>{content}<footer><a href="/">Back to Home</a></footer></main></html>"#
    ))
}
