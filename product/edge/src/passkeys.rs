//! Single-owner WebAuthn. The controller spends a challenge synchronously,
//! then re-reads the registry after WebCrypto before committing any change.
use crate::{
    auth,
    transport::{Io, Result},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wasm_bindgen::prelude::*;

const KEYS: &str = "passkeys/v1";
const PENDING: &str = "passkey-challenges/v1";
const TTL: i64 = 120_000;
const LIMIT: usize = 8;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Passkey {
    id: String,
    label: String,
    origin: String,
    x: String,
    y: String,
    sign_count: u32,
    created_at: i64,
    last_used_at: Option<i64>,
}

#[derive(Deserialize, Serialize)]
struct Challenge {
    value: String,
    origin: String,
    register: bool,
    issued: i64,
}

impl Challenge {
    fn live(&self, now: i64) -> bool {
        (0..TTL).contains(&now.saturating_sub(self.issued))
    }

    fn issue(self, pending: &mut Vec<Self>) {
        pending.retain(|c| c.live(self.issued));
        if pending.len() >= 16 {
            // Public login probes must not crowd out owner enrollment.
            let index = pending.iter().position(|c| !c.register).unwrap_or(0);
            pending.remove(index);
        }
        pending.push(self);
    }

    fn take(pending: &mut Vec<Self>, value: &str, now: i64) -> Option<Self> {
        let i = pending.iter().position(|c| c.value == value)?;
        let c = pending.remove(i);
        c.live(now).then_some(c)
    }
}

fn read<T: serde::de::DeserializeOwned>(io: &Io, key: &str) -> Result<Vec<T>> {
    match io.read(key)? {
        None => Ok(Vec::new()),
        Some(raw) => serde_json::from_str(&raw).map_err(|_| JsValue::NULL),
    }
}

fn write<T: Serialize>(io: &Io, key: &str, items: &[T]) -> Result<()> {
    io.write(
        key,
        &serde_json::to_string(items).map_err(|_| JsValue::NULL)?,
    )
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 342 && B64.decode(id).is_ok_and(|v| v.len() <= 256)
}

fn user_id(site: &str) -> String {
    B64.encode(Sha256::digest(format!("omb-edge-owner-v1\n{site}")))
}

#[wasm_bindgen]
pub fn passkey_list(io: &Io, site: &str) -> Result<String> {
    let keys = read::<Passkey>(io, KEYS)?;
    let list: Vec<_> = keys.iter().filter(|k| k.origin == site).map(|k| {
        json!({
            "id": k.id, "label": k.label, "createdAt": k.created_at, "lastUsedAt": k.last_used_at,
        })
    }).collect();
    Ok(Value::Array(list).to_string())
}

#[wasm_bindgen]
pub fn passkey_remove(io: &Io, site: &str, id: &str) -> Result<bool> {
    let mut keys = read::<Passkey>(io, KEYS)?;
    let Some(i) = keys.iter().position(|k| k.origin == site && k.id == id) else {
        return Ok(false);
    };
    keys.remove(i);
    write(io, KEYS, &keys)?;
    Ok(true)
}

#[wasm_bindgen]
pub fn passkey_options(io: &Io, site: &str, register: bool, random: &[u8]) -> Result<String> {
    let keys = read::<Passkey>(io, KEYS)?;
    let ids: Vec<_> = keys
        .iter()
        .filter(|k| k.origin == site)
        .map(|k| json!({"type":"public-key", "id":k.id}))
        .collect();
    if !register && ids.is_empty() {
        return Ok(json!({"available":false}).to_string());
    }
    if random.len() != 32 || (register && keys.len() >= LIMIT) {
        return Err(JsValue::NULL);
    }
    let challenge = B64.encode(random);
    let mut pending = read(io, PENDING)?;
    Challenge {
        value: challenge.clone(),
        origin: site.into(),
        register,
        issued: io.ms(),
    }
    .issue(&mut pending);
    write(io, PENDING, &pending)?;
    let host = site.strip_prefix("https://").ok_or(JsValue::NULL)?;
    Ok(if register {
        json!({
            "challenge":challenge, "timeout":TTL, "attestation":"none",
            "rp":{"id":host,"name":"OpenMausBot"},
            "user":{"id":user_id(site),"name":"owner","displayName":"Home owner"},
            "pubKeyCredParams":[{"type":"public-key","alg":-7}],
            "authenticatorSelection":{"residentKey":"preferred","userVerification":"required"},
            "excludeCredentials":ids,
        })
    } else {
        json!({"available":true, "challenge":challenge, "rpId":host, "allowCredentials":ids,
            "timeout":TTL, "userVerification":"required"})
    }
    .to_string())
}

#[derive(Deserialize)]
struct Client {
    origin: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, rename = "crossOrigin")]
    cross_origin: bool,
}

impl Client {
    fn matches(&self, c: &Challenge, site: &str, register: bool) -> bool {
        c.origin == site
            && c.register == register
            && self.origin == site
            && !self.cross_origin
            && self.kind
                == if register {
                    "webauthn.create"
                } else {
                    "webauthn.get"
                }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    id: String,
    #[serde(default)]
    label: String,
    attestation_object: Option<String>,
    authenticator_data: Option<String>,
    signature: Option<String>,
    user_handle: Option<String>,
}

fn label(value: &str) -> Option<String> {
    let name = value.trim();
    if name.chars().count() > 64
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._()-'".contains(c))
    {
        return None;
    }
    Some(if name.is_empty() { "Passkey" } else { name }.into())
}

fn advances(stored: u32, incoming: u32) -> bool {
    (stored == 0 && incoming == 0) || incoming > stored
}

#[wasm_bindgen]
pub async fn passkey_verify(
    io: Io,
    site: &str,
    register: bool,
    body: &str,
    cookies: &str,
) -> Result<Option<String>> {
    // Spend any identifiable challenge before decoding the rest of the
    // envelope, even when a required response field is missing or malformed.
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(rename = "clientDataJSON")]
        client_data: String,
    }
    #[derive(Deserialize)]
    struct Claim {
        challenge: String,
    }
    let envelope: Envelope = serde_json::from_str(body).map_err(|_| JsValue::NULL)?;
    let decode = |s: &str| B64.decode(s).map_err(|_| JsValue::NULL);
    let raw = decode(&envelope.client_data)?;
    let claim: Claim = serde_json::from_slice(&raw).map_err(|_| JsValue::NULL)?;
    let mut pending = read(&io, PENDING)?;
    let challenge =
        Challenge::take(&mut pending, &claim.challenge, io.ms()).ok_or(JsValue::NULL)?;
    write(&io, PENDING, &pending)?;
    let client: Client = serde_json::from_slice(&raw).map_err(|_| JsValue::NULL)?;
    let reply: Response = serde_json::from_str(body).map_err(|_| JsValue::NULL)?;
    if !client.matches(&challenge, site, register) || !valid_id(&reply.id) {
        return Err(JsValue::NULL);
    }
    let owner = io.setting("OWNER_KEY");
    if register {
        let name = label(&reply.label).ok_or(JsValue::NULL)?;
        let object = decode(&reply.attestation_object.ok_or(JsValue::NULL)?)?;
        let (x, y, count) = registration(&object, site, &reply.id).ok_or(JsValue::NULL)?;
        // With attestation "none", the authenticated owner authorizes
        // enrollment. Import also checks that the point is on P-256.
        if !io.check_passkey(&x, &y, None, None).await? {
            return Err(JsValue::NULL);
        }
        let mut keys = read::<Passkey>(&io, KEYS)?;
        let now = io.ms();
        if !challenge.live(now)
            || !auth::authorize(&owner, site, cookies, io.now() / 1000.)
            || keys.len() >= LIMIT
            || keys.iter().any(|k| k.origin == site && k.id == reply.id)
        {
            return Err(JsValue::NULL);
        }
        keys.push(Passkey {
            id: reply.id,
            origin: site.into(),
            label: name,
            x,
            y,
            sign_count: count,
            created_at: now,
            last_used_at: None,
        });
        write(&io, KEYS, &keys)?;
        return Ok(None);
    }

    if reply
        .user_handle
        .is_some_and(|handle| handle != user_id(site))
    {
        return Err(JsValue::NULL);
    }
    let key = read::<Passkey>(&io, KEYS)?
        .into_iter()
        .find(|k| k.origin == site && k.id == reply.id)
        .ok_or(JsValue::NULL)?;
    let mut message = decode(&reply.authenticator_data.ok_or(JsValue::NULL)?)?;
    let (count, rest) = authenticator(&message, site, false).ok_or(JsValue::NULL)?;
    if !rest.is_empty() || !advances(key.sign_count, count) {
        return Err(JsValue::NULL);
    }
    let signature = p1363(&decode(&reply.signature.ok_or(JsValue::NULL)?)?).ok_or(JsValue::NULL)?;
    message.extend_from_slice(&Sha256::digest(raw));
    if !io
        .check_passkey(&key.x, &key.y, Some(signature.to_vec()), Some(message))
        .await?
    {
        return Err(JsValue::NULL);
    }
    let mut keys = read::<Passkey>(&io, KEYS)?;
    let current = keys
        .iter_mut()
        .find(|k| {
            k.origin == site
                && k.id == key.id
                && k.x == key.x
                && k.y == key.y
                && k.created_at == key.created_at
        })
        .ok_or(JsValue::NULL)?;
    let now = io.ms();
    if !challenge.live(now) || !advances(current.sign_count, count) {
        return Err(JsValue::NULL);
    }
    current.sign_count = count;
    current.last_used_at = Some(now);
    write(&io, KEYS, &keys)?;
    Ok(Some(auth::owner_cookie(&owner, site, io.now() / 1000.)))
}

// Reject unexpected attested keys or extensions on assertions, and
// a backup state without backup eligibility.
fn authenticator<'a>(data: &'a [u8], site: &str, register: bool) -> Option<(u32, &'a [u8])> {
    let (head, rest) = data.split_at_checked(37)?;
    let flags = head[32];
    if head[..32] != Sha256::digest(site.strip_prefix("https://")?)[..]
        || flags & 0x05 != 0x05
        || (flags & 0x40 != 0) != register
        || (!register && flags & 0x80 != 0)
        || flags & 0x18 == 0x10
    {
        return None;
    }
    Some((u32::from_be_bytes(head[33..].try_into().ok()?), rest))
}

// Definite-length CBOR only. Accept exactly the three "none" attestation
// fields and the five EC2 parameters, in any order. No recursive decoder.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (value, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(value)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn string(&mut self, major: u8) -> Option<&'a [u8]> {
        let tag = self.byte()?;
        if tag >> 5 != major {
            return None;
        }
        let n = match tag & 31 {
            n @ 0..=23 => n as usize,
            24 => self.byte()? as usize,
            25 => u16::from_be_bytes(self.take(2)?.try_into().ok()?) as usize,
            _ => return None,
        };
        self.take(n)
    }

    fn coordinate(&mut self) -> Option<String> {
        let value = self.string(2)?;
        (value.len() == 32).then(|| B64.encode(value))
    }
}

fn registration(object: &[u8], site: &str, id: &str) -> Option<(String, String, u32)> {
    let mut bytes = Bytes(object);
    if bytes.byte()? != 0xa3 {
        return None;
    }
    let (mut fmt, mut stmt, mut data) = (false, false, None);
    for _ in 0..3 {
        match bytes.string(3)? {
            b"fmt" if !fmt && bytes.string(3)? == b"none" => fmt = true,
            b"attStmt" if !stmt && bytes.byte()? == 0xa0 => stmt = true,
            b"authData" if data.is_none() => data = Some(bytes.string(2)?),
            _ => return None,
        }
    }
    if !bytes.0.is_empty() {
        return None;
    }
    let data = data?;
    let (count, rest) = authenticator(data, site, true)?;
    let mut key = Bytes(rest);
    key.take(16)?; // AAGUID
    let size = u16::from_be_bytes(key.take(2)?.try_into().ok()?) as usize;
    if !(1..=256).contains(&size) || B64.encode(key.take(size)?) != id || key.byte()? != 0xa5 {
        return None;
    }
    let (mut kty, mut alg, mut curve, mut x, mut y) = (false, false, false, None, None);
    for _ in 0..5 {
        match key.byte()? {
            1 if !kty && key.byte()? == 2 => kty = true,
            3 if !alg && key.byte()? == 0x26 => alg = true,
            0x20 if !curve && key.byte()? == 1 => curve = true,
            0x21 if x.is_none() => x = Some(key.coordinate()?),
            0x22 if y.is_none() => y = Some(key.coordinate()?),
            _ => return None,
        }
    }
    // Some authenticators report their default protection policy even
    // without an extension request. It never substitutes for the UV flag.
    if data[32] & 0x80 != 0 {
        let mut protection = false;
        let mut secret = false;
        let fields = key.byte()?.checked_sub(0xa0)?;
        if !(1..=2).contains(&fields) {
            return None;
        }
        for _ in 0..fields {
            match key.string(3)? {
                b"credProtect" if !protection && matches!(key.byte()?, 1..=3) => protection = true,
                b"hmac-secret" if !secret && matches!(key.byte()?, 0xf4 | 0xf5) => secret = true,
                _ => return None,
            }
        }
    }
    if !key.0.is_empty() {
        return None;
    }
    Some((x?, y?, count))
}

fn p1363(der: &[u8]) -> Option<[u8; 64]> {
    let mut input = Bytes(der);
    if !(8..=72).contains(&der.len())
        || input.byte()? != 0x30
        || input.byte()? as usize != der.len() - 2
    {
        return None;
    }
    let mut out = [0; 64];
    for half in out.as_chunks_mut::<32>().0 {
        if input.byte()? != 2 {
            return None;
        }
        let n = input.byte()? as usize;
        let integer = input.take(n)?;
        let magnitude = match integer {
            [0, high, ..] if *high >= 128 => &integer[1..],
            [1..=127, ..] => integer,
            _ => return None,
        };
        half.get_mut(32usize.checked_sub(magnitude.len())?..)?
            .copy_from_slice(magnitude);
    }
    input.0.is_empty().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SITE: &str = "https://home.example.com";

    fn challenge(n: i64) -> Challenge {
        Challenge {
            value: n.to_string(),
            origin: SITE.into(),
            register: false,
            issued: n,
        }
    }

    #[test]
    fn challenges_are_bounded_single_use_and_expire_at_two_minutes() {
        let mut pending = Vec::new();
        for n in 0..17 {
            challenge(n).issue(&mut pending);
        }
        assert_eq!(pending.len(), 16);
        assert!(Challenge::take(&mut pending, "0", 18).is_none());
        assert!(Challenge::take(&mut pending, "1", TTL).is_some());
        assert!(Challenge::take(&mut pending, "1", TTL).is_none());
        assert!(Challenge::take(&mut pending, "2", TTL + 2).is_none());
        assert!(Challenge::take(&mut pending, "3", 2).is_none());
        challenge(2 * TTL).issue(&mut pending);
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn client_data_is_bound_to_origin_and_ceremony() {
        let c = challenge(0);
        let mut client = Client {
            kind: "webauthn.get".into(),
            origin: SITE.into(),
            cross_origin: false,
        };
        assert!(client.matches(&c, SITE, false));
        assert!(!client.matches(&c, SITE, true));
        assert!(!client.matches(&c, "https://example.com", false));
        client.kind = "webauthn.create".into();
        assert!(!client.matches(&c, SITE, false));
        client.kind = "webauthn.get".into();
        client.cross_origin = true;
        assert!(!client.matches(&c, SITE, false));
        client.cross_origin = false;
        client.origin.push('/');
        assert!(!client.matches(&c, SITE, false));
    }

    #[test]
    fn credential_and_label_bounds() {
        assert!(valid_id(&B64.encode([0; 256])));
        for id in ["", "AA==", "AA/", "AB", &B64.encode([0; 257])] {
            assert!(!valid_id(id));
        }
        assert_eq!(label("  Work laptop  ").unwrap(), "Work laptop");
        assert_eq!(label(" ").unwrap(), "Passkey");
        assert!(label(&"a".repeat(64)).is_some());
        for name in ["<b>", "test\nfoo", &"a".repeat(65)] {
            assert!(label(name).is_none());
        }
    }

    #[test]
    fn synced_zero_counts_or_strict_increase_only() {
        assert!(advances(0, 0) && advances(0, 1) && advances(1, 2));
        assert!(!advances(1, 0) && !advances(2, 2) && !advances(2, 1) && !advances(u32::MAX, 0));
    }

    fn header(flags: u8) -> Vec<u8> {
        let mut data = Sha256::digest("home.example.com").to_vec();
        data.extend([flags, 0, 1, 2, 3]);
        data
    }

    #[test]
    fn assertions_require_exact_rp_presence_verification_and_no_attestation() {
        assert_eq!(
            authenticator(&header(0x1d), SITE, false).unwrap().0,
            0x010203
        );
        assert!(authenticator(&header(5), "https://example.com", false).is_none());
        assert!(authenticator(&header(5)[..36], SITE, false).is_none());
        for flags in [0, 1, 4, 0x15, 0x45, 0x85] {
            assert!(authenticator(&header(flags), SITE, false).is_none());
        }
    }

    #[test]
    fn attestation_requires_complete_ec2_es256_p256_and_matching_id() {
        let mut data = header(0x45);
        data.extend([0; 16]);
        data.extend([0, 2, 7, 9, 0xa5, 1, 2, 3, 0x26, 0x20, 1, 0x21, 0x58, 32]);
        data.extend([3; 32]);
        data.extend([0x22, 0x58, 32]);
        data.extend([4; 32]);
        let mut object = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58".to_vec();
        object.push(data.len() as u8);
        let offset = object.len();
        object.extend(data);
        let id = B64.encode([7, 9]);
        assert_eq!(
            registration(&object, SITE, &id).unwrap(),
            (B64.encode([3; 32]), B64.encode([4; 32]), 0x010203)
        );
        assert!(registration(&object, SITE, "AA").is_none());
        assert!(registration(&object, "https://other.example.com", &id).is_none());
        for n in 0..object.len() {
            assert!(registration(&object[..n], SITE, &id).is_none());
        }
        for (i, bad) in [
            (32, 5),
            (32, 0x41),
            (32, 0x44),
            (53, 1),
            (57, 0xa4),
            (59, 1),
            (61, 0x27),
            (63, 2),
            (66, 31),
            (99, 0x21),
            (101, 33),
        ] {
            let mut altered = object.clone();
            altered[offset + i] = bad;
            assert!(registration(&altered, SITE, &id).is_none(), "{i}");
        }
        let mut extended = object.clone();
        let extension = b"\xa1\x6bcredProtect\x02";
        extended[offset + 32] |= 0x80;
        extended[offset - 1] += extension.len() as u8;
        extended.extend(extension);
        assert!(registration(&extended, SITE, &id).is_some());
        extended.pop();
        assert!(registration(&extended, SITE, &id).is_none());
        object.push(0);
        assert!(registration(&object, SITE, &id).is_none());
    }

    #[test]
    fn der_integers_are_positive_minimal_and_exactly_framed() {
        let mut valid = vec![0x30, 38, 2, 33, 0];
        valid.extend([0x80; 32]);
        valid.extend([2, 1, 1]);
        let raw = p1363(&valid).unwrap();
        assert_eq!(raw[..32], [0x80; 32]);
        assert_eq!(raw[32..63], [0; 31]);
        assert_eq!(raw[63], 1);
        for n in 0..valid.len() {
            assert!(p1363(&valid[..n]).is_none());
        }
        valid[4] = 1;
        assert!(p1363(&valid).is_none());
        for bad in [
            vec![0x30, 6, 2, 1, 0, 2, 1, 1],
            vec![0x30, 6, 2, 1, 1, 2, 1, 0],
            vec![0x30, 6, 2, 1, 128, 2, 1, 1],
            vec![0x30, 7, 2, 2, 0, 1, 2, 1, 1],
            vec![0x30, 7, 2, 1, 1, 2, 1, 1, 0],
            vec![0x30, 6, 2, 1, 1, 2, 1, 1, 0],
            vec![0x30, 0x81, 6, 2, 1, 1, 2, 1, 1],
            vec![0x30, 7, 2, 0x81, 1, 1, 2, 1, 1],
            vec![0x30, 6, 2, 0, 2, 2, 1, 1],
            vec![0x31, 6, 2, 1, 1, 2, 1, 1],
        ] {
            assert!(p1363(&bad).is_none(), "{bad:?}");
        }
    }
}
