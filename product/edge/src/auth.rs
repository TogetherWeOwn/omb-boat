use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use wasm_bindgen::prelude::*;

pub const COOKIE: &str = "__Host-omb-edge";
const LIFE: i64 = 7 * 86400;

pub(crate) fn key_shape(value: &str) -> bool {
    value.len() == 43 && URL_SAFE_NO_PAD.decode(value).is_ok_and(|v| v.len() == 32)
}

fn signature(key: &str, origin: &str, expiry: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(format!("omb-edge-v1\n{origin}\n{expiry}").as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

#[wasm_bindgen]
pub fn login(key: &str, origin: &str, value: &str, now: f64) -> Option<String> {
    if !key_shape(key) || !bool::from(key.as_bytes().ct_eq(value.as_bytes())) {
        return None;
    }
    Some(owner_cookie(key, origin, now))
}

pub(crate) fn owner_cookie(key: &str, origin: &str, now: f64) -> String {
    let expiry = now as i64 + LIFE;
    format!(
        "{COOKIE}={expiry}.{}; Path=/; Max-Age={LIFE}; HttpOnly; Secure; SameSite=Strict",
        signature(key, origin, expiry)
    )
}

#[wasm_bindgen]
pub fn authorize(key: &str, origin: &str, cookies: &str, now: f64) -> bool {
    let mut matches = cookies
        .split(';')
        .filter_map(|pair| pair.trim().strip_prefix("__Host-omb-edge="));
    let Some((expiry, tag)) = matches.next().and_then(|v| v.split_once('.')) else {
        return false;
    };
    let Ok(expiry) = expiry.parse::<i64>() else {
        return false;
    };
    matches.next().is_none()
        && key_shape(key)
        && expiry > now as i64
        && expiry <= now as i64 + LIFE
        && bool::from(
            signature(key, origin, expiry)
                .as_bytes()
                .ct_eq(tag.as_bytes()),
        )
}

#[wasm_bindgen]
pub fn export_allowed(key: &str, authorization: &str) -> bool {
    key_shape(key)
        && bool::from(
            format!("Bearer {key}")
                .as_bytes()
                .ct_eq(authorization.as_bytes()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_is_host_bound_expires_and_hides_owner_key() {
        let key = URL_SAFE_NO_PAD.encode([1; 32]);
        let origin = "https://home.test";
        assert!(login("short", origin, "short", 0.).is_none());
        let cookie = login(&key, origin, &key, 0.).unwrap();
        assert!(!cookie.contains(&key));
        assert!(authorize(&key, origin, &cookie, 0.));
        assert!(!authorize(&key, "https://other.test", &cookie, 0.));
        assert!(!authorize(&key, origin, &cookie, LIFE as f64));
        assert!(!authorize(&key, origin, &format!("{cookie};{cookie}"), 0.));
        assert!(!export_allowed(&key, &cookie));
    }
}
