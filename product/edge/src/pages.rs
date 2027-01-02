use base64::{Engine, engine::general_purpose::STANDARD};
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::sync::OnceLock;
use wasm_bindgen::prelude::*;

const OWNER_STYLE: &str = include_str!("owner.css");
const LOGIN_SCRIPT: &str = concat!(include_str!("passkeys.js"), include_str!("login.js"));
const WAKE_SCRIPT: &str = include_str!("wake.js");
const MANAGE_SCRIPT: &str = concat!(include_str!("passkeys.js"), include_str!("manage.js"));
const PAIR_SCRIPT: &str = include_str!("pair.js");
const BRAND: &str = r#"<div class="brand"><svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"><path d="M3 10 12 3l9 7v10H3z"/><path d="M9 20v-7h6v7"/></svg>OpenMausBot</div>"#;

const SIMPLE_STYLE: &str = r#"
*{box-sizing:border-box}body{margin:0;background:#f2f6f7;color:#142a36;font:16px/1.5 system-ui,sans-serif}
main{width:min(30rem,94%);margin:5vh auto;background:white;border:1px solid #d5e0e5;border-radius:20px;padding:clamp(16px,5vw,36px)}
h1{font-size:1.55rem;letter-spacing:-.03em;line-height:1.18;margin:.6rem 0 1rem}
small{font-weight:650;letter-spacing:.04em;color:#106864}a{color:#08665f}
svg{display:block;width:min(100%,360px);margin:1rem auto}code{font-weight:bold;letter-spacing:.06em}
button{color:white;background:#09625d;border:0;border-radius:10px;padding:.8rem 1.1rem;font:inherit;font-weight:650;cursor:pointer}
button:hover{background:#064d49}p{margin:.8rem 0 1.3rem}footer{margin-top:1.4rem}
input{display:block;width:100%;margin:.3rem 0 1rem;padding:.7rem;border:1px solid #879da1;border-radius:8px;font:inherit}
"#;

fn hash_b64(source: &str) -> String {
    STANDARD.encode(Sha256::digest(source))
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&#39;")
}

fn owner_doc(title: &str, content: &str, script: &str) -> String {
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title} · OpenMausBot</title><style>{OWNER_STYLE}</style></head><body>{content}<script>{script}</script></body></html>"#
    )
}

#[wasm_bindgen]
pub fn owner_csp(manage: bool, waiting: bool) -> String {
    static STYLE_HASH: OnceLock<String> = OnceLock::new();
    static LOGIN_HASH: OnceLock<String> = OnceLock::new();
    static WAKE_HASH: OnceLock<String> = OnceLock::new();
    static MANAGE_HASH: OnceLock<String> = OnceLock::new();
    let style = STYLE_HASH.get_or_init(|| hash_b64(OWNER_STYLE));
    let script = if waiting {
        WAKE_HASH.get_or_init(|| hash_b64(WAKE_SCRIPT))
    } else if manage {
        MANAGE_HASH.get_or_init(|| hash_b64(MANAGE_SCRIPT))
    } else {
        LOGIN_HASH.get_or_init(|| hash_b64(LOGIN_SCRIPT))
    };
    format!(
        "default-src 'none'; style-src 'sha256-{style}'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; script-src 'sha256-{script}'; connect-src 'self'"
    )
}

#[wasm_bindgen]
pub fn login_page(next: &str) -> String {
    owner_doc(
        "Sign in",
        &format!(
            r#"<main class="single card">{BRAND}
<h1>Sign in to Home</h1><p id="hint" role="status">Enter your owner key to continue on this device.</p>
<button type="button" class="secondary submit" id="passkey" hidden>Sign in with Passkey</button>
<form method="post" action="/_omb/login">
<input type="hidden" name="next" value="{}">
<label for="key">Owner key</label>
<div class="field"><input type="password" id="key" name="key" autocomplete="current-password" autocapitalize="none" spellcheck="false" aria-describedby="hint" required>
<button type="button" class="plain" id="toggle" aria-controls="key" hidden>Show</button></div>
<button class="submit" type="submit">Open Home <span aria-hidden="true">→</span></button>
</form><footer>Only sign in on a device you trust.</footer></main>"#,
            escape_attr(next)
        ),
        LOGIN_SCRIPT,
    )
}

#[wasm_bindgen]
pub fn waking_page(path: &str) -> String {
    owner_doc(
        "Waking Home",
        &format!(
            r#"<main class="single card">{BRAND}
<div class="spinner" aria-hidden="true"></div>
<h1 role="status">Waking your Home…</h1>
<p>Home is starting. We’ll take you back to your page when it’s ready.</p>
<a class="retry" href="{}">Try now <span aria-hidden="true">→</span></a></main>"#,
            escape_attr(path)
        ),
        WAKE_SCRIPT,
    )
}

#[wasm_bindgen]
pub fn manage_page(bookmark: &str, site: &str) -> String {
    let pair = if site == bookmark {
        r#"<a href="/_omb/android">Pair Android</a>"#.to_owned()
    } else if omb_home::bookmark_origin(bookmark) {
        format!(
            r#"<a href="{bookmark}/_omb/login?next=/_omb/android" rel="noreferrer">Pair Android</a>"#
        )
    } else {
        "Pair Android requires a custom bookmark".to_owned()
    };
    let body = include_str!("manage.html")
        .replace("{BRAND}", BRAND)
        .replace("{PAIR}", &pair);
    owner_doc("Manage Home", &body, MANAGE_SCRIPT)
}

#[wasm_bindgen]
pub fn android_style_hash() -> String {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_b64(SIMPLE_STYLE)).clone()
}

#[wasm_bindgen]
pub fn pair_script_hash() -> String {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_b64(PAIR_SCRIPT)).clone()
}

#[wasm_bindgen]
pub fn devices_script() -> String {
    include_str!("devices.js").to_owned()
}

#[wasm_bindgen]
pub fn pair_page() -> String {
    format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Connect to Home · OpenMausBot</title><style>{SIMPLE_STYLE}</style>
<main><small>OpenMausBot</small><h1>Connect to Home</h1>
<p>Use a fresh code from Settings → Devices on your own Home. Keep that panel open while connecting.</p>
<form><label>Pairing code<input name="code" required autocomplete="off" spellcheck="false" maxlength="64" placeholder="XXXX-XXXX-XXXX"></label>
<button type="submit">Connect</button></form>
<p role="status" aria-live="polite"></p></main><script>{PAIR_SCRIPT}</script></html>"#
    )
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
    if !crate::key_shape(key)
        || offer.code.len() != 14
        || !offer.code.bytes().enumerate().all(|(i, c)| match i {
            4 | 9 => c == b'-',
            _ => b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(&c),
        })
    {
        return None;
    }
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

#[wasm_bindgen]
pub fn phone_geometry(site: &str, response: &str) -> Option<String> {
    let (_, side, path) = qr(site, response)?;
    Some(serde_json::json!({"side": side, "path": path}).to_string())
}

#[wasm_bindgen]
pub fn android_page(site: &str, response: Option<String>) -> Option<String> {
    let content = match response {
        Some(body) => {
            let (code, side, path) = qr(site, &body)?;
            format!(
                r#"<h1>Scan with OpenMausBot</h1>
<p>Open the Android app and choose its QR scanner. This one-time code grants owner access. Keep it private.</p>
<svg xmlns="http://www.w3.org/2000/svg" role="img" aria-label="One-time Android invitation" viewBox="0 0 {side} {side}" shape-rendering="crispEdges"><rect width="100%" height="100%" fill="white"/><path d="{path}" fill="black"/></svg>
<p>If your app accepts a manual code, enter <strong>{site}</strong> and <code>{code}</code>.</p>
<p>The invitation expires two minutes after creation. Check the phone in Home under Settings → Devices.</p>
<a href="/_omb/android">Start again</a>"#
            )
        }
        None => String::from(
            r#"<h1>Pair your Android phone</h1>
<p>Have the OpenMausBot scanner ready on your phone. The QR works for two minutes and grants owner access. Only pair your own device.</p>
<form action="/_omb/android" method="post"><button name="create" value="1">Create Android QR</button></form>"#,
        ),
    };
    Some(format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Pair Android · OpenMausBot</title><style>{SIMPLE_STYLE}</style><main><small>OpenMausBot</small>{content}<footer><a href="/">Back to Home</a></footer></main></html>"#
    ))
}
