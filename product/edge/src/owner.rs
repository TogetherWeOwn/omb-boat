//! Self-contained owner documents. Only escaped return paths vary per request.
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use wasm_bindgen::prelude::*;

const STYLE: &str = include_str!("owner.css");
const LOGIN: &str = concat!(include_str!("passkeys.js"), include_str!("login.js"));
const WAKE: &str = include_str!("wake.js");
const MANAGE: &str = concat!(include_str!("passkeys.js"), include_str!("manage.js"));
const BRAND: &str = r#"<div class="brand"><svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"><path d="M3 10 12 3l9 7v10H3z"/><path d="M9 20v-7h6v7"/></svg>OpenMausBot</div>"#;

fn attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&#39;")
}

fn document(title: &str, content: &str, script: &str) -> String {
    let script = if script.is_empty() {
        String::new()
    } else {
        format!("<script>{script}</script>")
    };
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title} · OpenMausBot</title><style>{STYLE}</style></head><body>{content}{script}</body></html>"#
    )
}

#[wasm_bindgen]
pub fn owner_csp(manage: bool, waiting: bool) -> String {
    let hash = |source: &str| STANDARD.encode(Sha256::digest(source));
    let mut policy = format!(
        "default-src 'none'; style-src 'sha256-{}'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        hash(STYLE)
    );
    let script = if waiting {
        WAKE
    } else if manage {
        MANAGE
    } else {
        LOGIN
    };
    policy.push_str(&format!("; script-src 'sha256-{}'", hash(script)));
    policy.push_str("; connect-src 'self'");
    policy
}

#[wasm_bindgen]
pub fn login_page(next: &str) -> String {
    document(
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
            attribute(next)
        ),
        LOGIN,
    )
}

#[wasm_bindgen]
pub fn waking_page(path: &str) -> String {
    document(
        "Waking Home",
        &format!(
            r#"<main class="single card">{BRAND}
<div class="spinner" aria-hidden="true"></div>
<h1 role="status">Waking your Home…</h1>
<p>Home is starting. We’ll take you back to your page when it’s ready.</p>
<a class="retry" href="{}">Try now <span aria-hidden="true">→</span></a></main>"#,
            attribute(path)
        ),
        WAKE,
    )
}

#[wasm_bindgen]
pub fn manage_page(bookmark: &str, site: &str) -> String {
    let pair = if site == bookmark {
        r#"<a href="/_omb/android">Pair Android</a>"#.to_owned()
    } else if crate::http::bookmark_origin(bookmark) {
        format!(
            r#"<a href="{bookmark}/_omb/login?next=/_omb/android" rel="noreferrer">Pair Android</a>"#
        )
    } else {
        "Pair Android requires a custom bookmark".to_owned()
    };
    let body = include_str!("manage.html")
        .replace("{BRAND}", BRAND)
        .replace("{PAIR}", &pair);
    document("Manage Home", &body, MANAGE)
}
