#![cfg(not(target_arch = "wasm32"))]

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use omb_home::{
    BrowserOwner, Error, IdleMinutes, Request, Signer, Signing, SleepDecision, browser_session,
    parse_browser_pairing, parse_browser_redemption, parse_browser_session, parse_power,
    parse_readiness, parse_sleep, readiness, redeem_browser,
};
use serde_json::{Value, json};
use sha2::Sha256;

const OWNER: &str = "owner@example.test";
const CREDENTIAL: &str = "omb_pair_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const COOKIE: &str = "omb_session_8799_test=omb_sess_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const NOW: u64 = 1_790_000_000_000;
const EXPIRES: u64 = NOW + 120_000;

fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find_map(|(key, value)| (*key == name).then_some(value.as_str()))
}

fn random_base64url<const N: usize>() -> String {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).unwrap();
    URL_SAFE_NO_PAD.encode(bytes)
}

fn signing(nonce: &str) -> Signing<'_> {
    Signing::new(NOW / 1000, nonce).unwrap()
}

fn json_bytes(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

#[test]
fn signs_documented_method_target_and_exact_body() {
    let key = random_base64url::<32>();
    let signer = Signer::new(&key).unwrap();
    let idle = IdleMinutes::new(1).unwrap();
    let owner = BrowserOwner::new(OWNER).unwrap();
    let power_nonce = random_base64url::<18>();
    let sleep_nonce = random_base64url::<18>();
    let pairing_nonce = random_base64url::<18>();
    let cases = [
        (
            signer.power(Some(idle), signing(&power_nonce)),
            power_nonce,
            "GET",
            "/api/cloud/power?idleMinutes=1",
            "",
            "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU",
        ),
        (
            signer.sleep(Some(idle), signing(&sleep_nonce)),
            sleep_nonce,
            "POST",
            "/api/cloud/power/sleep",
            r#"{"idleMinutes":1}"#,
            "-HeUQ16CpqAJiT1PhAL2qrj2Pa-slDPzPvON4BHKTP0",
        ),
        (
            signer.browser_pairing(&owner, signing(&pairing_nonce)),
            pairing_nonce,
            "POST",
            "/api/cloud/pairing",
            r#"{"owner":"owner@example.test","purpose":"browser"}"#,
            "wtb--mrho03sgrQ1kPkbJ3k9-WM--m1lhy6GiziqCII",
        ),
    ];
    for (request, nonce, method, target, body, body_hash) in cases {
        assert_eq!(request.method(), method);
        assert_eq!(request.target(), target);
        assert_eq!(request.body(), body.as_bytes());
        let canonical = format!("v1\n1790000000\n{nonce}\n{method}\n{target}\n{body_hash}");
        let raw_signature = header(&request, "x-omb-cloud-signature")
            .unwrap()
            .strip_prefix("v1=")
            .unwrap();
        let signature = URL_SAFE_NO_PAD.decode(raw_signature).unwrap();
        let mut verifier = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
        verifier.update(canonical.as_bytes());
        verifier.verify_slice(&signature).unwrap();
        assert_eq!(
            header(&request, "x-omb-cloud-timestamp"),
            Some("1790000000")
        );
        assert_eq!(header(&request, "x-omb-cloud-nonce"), Some(nonce.as_str()));
        assert_eq!(
            header(&request, "content-type"),
            (method == "POST").then_some("application/json")
        );
    }

    assert_eq!(
        signer
            .power(None, signing(&random_base64url::<18>()))
            .target(),
        "/api/cloud/power"
    );
    assert_eq!(
        signer
            .sleep(None, signing(&random_base64url::<18>()))
            .body(),
        b"{}"
    );
}

#[test]
fn rejects_inputs_outside_the_upstream_contract() {
    assert_eq!(
        Signer::new("short").err(),
        Some(Error::InvalidBootstrapSecret)
    );
    assert_eq!(
        Signing::new(1, &format!("{}\r\n", random_base64url::<18>())).err(),
        Some(Error::InvalidNonce)
    );
    assert_eq!(
        Signing::new(1_000_000_000_000, &random_base64url::<18>()).err(),
        Some(Error::InvalidTimestamp)
    );
    assert_eq!(IdleMinutes::new(0).err(), Some(Error::InvalidIdleMinutes));
    assert_eq!(
        IdleMinutes::new(1441).err(),
        Some(Error::InvalidIdleMinutes)
    );
    assert!(IdleMinutes::new(1440).is_ok());
    for address in [
        "owner",
        "@host",
        "owner@a@b",
        "o wner@a",
        "o<wner@a",
        "õwner@a",
    ] {
        assert_eq!(BrowserOwner::new(address).err(), Some(Error::InvalidOwner));
    }
}

#[test]
fn requires_application_health() {
    let request = readiness();
    assert_eq!(request.method(), "GET");
    assert_eq!(request.target(), "/api/health");
    assert!(parse_readiness(200, br#"{"app":"openmausbot"}"#).is_ok());
    for ambiguous in [
        r#"{"app":"proxy"}"#,
        r#"{"app":"openmausbot","app":"openmausbot"}"#,
        r#"{"app":"proxy","app":"openmausbot"}"#,
        r#"{"app":"openmausbot","ok":false}"#,
        r#"{"app":"openmausbot","pid":42}"#,
        r#"["openmausbot"]"#,
    ] {
        assert_eq!(
            parse_readiness(200, ambiguous.as_bytes()),
            Err(Error::InvalidResponse)
        );
    }
    assert_eq!(
        parse_readiness(302, br#"{"app":"openmausbot"}"#),
        Err(Error::UnexpectedStatus(302))
    );
}

#[test]
fn browser_exchange_uses_only_the_short_lived_browser_credential() {
    let ordinary_window = json_bytes(json!({
        "code": "ABCD-EFGH-JKLM", "credential": CREDENTIAL, "expiresAt": EXPIRES
    }));
    assert_eq!(
        parse_browser_pairing(200, &ordinary_window).err(),
        Some(Error::InvalidResponse)
    );

    let browser_window = json_bytes(json!({
        "purpose": "browser", "credential": CREDENTIAL, "expiresAt": EXPIRES
    }));
    let pairing = parse_browser_pairing(200, &browser_window).unwrap();
    assert_eq!(pairing.expires_at(), EXPIRES);
    assert_eq!(
        redeem_browser(&pairing, EXPIRES).err(),
        Some(Error::ExpiredPairing)
    );
    let request = redeem_browser(&pairing, NOW).unwrap();
    assert_eq!(request.method(), "POST");
    assert_eq!(request.target(), "/api/auth/pair");
    assert_eq!(
        serde_json::from_slice::<Value>(request.body()).unwrap(),
        json!({ "code": CREDENTIAL, "browser": true, "cookie": true })
    );
    assert_eq!(header(&request, "x-omb-cloud-signature"), None);
}

#[test]
fn validates_and_reuses_the_stock_browser_cookie() {
    let owner = BrowserOwner::new(OWNER).unwrap();
    let session = json!({
        "id": "test", "owner": OWNER, "scopes": ["admin", "client"], "expiresAt": EXPIRES
    });
    let body = json_bytes(json!({ "session": session, "environment": { "cloudHome": true } }));
    let attrs = "; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600; Secure";
    let header_value = format!("{COOKIE}{attrs}");
    let outcome = parse_browser_redemption(200, &body, [header_value.as_str()], &owner).unwrap();
    assert_eq!(outcome.cookie.set_cookie(), header_value);
    let lookup = browser_session(&outcome.cookie);
    assert_eq!(lookup.method(), "GET");
    assert_eq!(lookup.target(), "/api/auth/session");
    assert_eq!(header(&lookup, "cookie"), Some(COOKIE));

    let invalid_headers = [
        COOKIE.to_owned(),
        header_value.replace("; Secure", ""),
        header_value.replace("HttpOnly", "Domain=example.test"),
        format!("{header_value}; Domain=example.test"),
        format!("{header_value}; Path=/"),
        format!("{header_value}\r\nX-Unexpected: value"),
        header_value.replace("Max-Age=3600", "Max-Age=0"),
    ];
    for invalid in invalid_headers {
        assert_eq!(
            parse_browser_redemption(200, &body, [invalid.as_str()], &owner).err(),
            Some(Error::InvalidSessionCookie)
        );
    }
    assert_eq!(
        parse_browser_redemption(200, &body, [], &owner).err(),
        Some(Error::InvalidSessionCookie)
    );
    assert_eq!(
        parse_browser_redemption(200, &body, [header_value.as_str(); 2], &owner).err(),
        Some(Error::InvalidSessionCookie)
    );
    let mut readback = session;
    readback["kind"] = json!("session");
    readback["via"] = json!("cookie");
    readback["cloudHome"] = json!(true);
    let active = parse_browser_session(200, &json_bytes(readback.clone()), &owner).unwrap();
    assert!(outcome.session.same_session(&active));

    for (key, wrong) in [
        ("via", json!("bearer")),
        ("kind", json!("loopback")),
        ("cloudHome", json!(false)),
        ("cloudGuest", json!(true)),
        ("owner", json!("someone-else@example.test")),
        ("scopes", json!(["client"])),
    ] {
        let mut bad = readback.clone();
        bad[key] = wrong;
        assert_eq!(
            parse_browser_session(200, &json_bytes(bad), &owner).err(),
            Some(Error::InvalidResponse)
        );
    }
}

#[test]
fn parses_native_power_and_requires_explicit_nullable_deadlines() {
    let report = json!({
        "v":1, "at": NOW, "bootedAt": NOW - 10_000, "wokeAt": NOW - 5_000,
        "idle": false, "busy": ["just-woke"], "lastActivityAt": null, "lastWorkAt": null,
        "nextDueAt": EXPIRES, "sleeping": false, "wokeBy": { "by": "session", "background": true }
    });
    let power = parse_power(200, &json_bytes(report.clone())).unwrap();
    assert!(!power.idle);
    assert_eq!(power.busy, ["just-woke"]);
    assert_eq!(power.next_due_at, Some(EXPIRES));
    assert_eq!(power.woke_by.unwrap().by, "session");
    for key in ["nextDueAt", "lastActivityAt", "lastWorkAt", "wokeBy"] {
        let mut missing = report.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert_eq!(
            parse_power(200, &json_bytes(missing)),
            Err(Error::InvalidResponse)
        );
    }
    let mut wrong_version = report;
    wrong_version["v"] = json!(2);
    assert_eq!(
        parse_power(200, &json_bytes(wrong_version)),
        Err(Error::InvalidResponse)
    );
}

#[test]
fn sleep_consent_needs_a_200_and_an_explicit_ready_answer() {
    let refusal = br#"{"ok":false,"busy":["just-woke","new-busy-code"]}"#;
    assert_eq!(
        parse_sleep(409, refusal),
        Ok(SleepDecision::Refused {
            busy: vec!["just-woke".into(), "new-busy-code".into()]
        })
    );
    assert_eq!(
        parse_sleep(200, br#"{"ok":true,"nextDueAt":null}"#),
        Ok(SleepDecision::Consent { next_due_at: None })
    );
    assert_eq!(
        parse_sleep(200, &json_bytes(json!({"ok":true,"nextDueAt":EXPIRES}))),
        Ok(SleepDecision::Consent {
            next_due_at: Some(EXPIRES)
        })
    );
    for malformed in [
        r#"{"ok":true}"#,
        r#"{"ok":true,"nextDueAt":"soon"}"#,
        r#"{"ok":true,"nextDueAt":0}"#,
        r#"{"ok":true,"nextDueAt":18446744073709551615}"#,
        r#"{"ok":false,"nextDueAt":null}"#,
        r#"{"ok":true,"nextDueAt":null,"busy":["just-woke"]}"#,
        r#"[true,null]"#,
    ] {
        assert_eq!(
            parse_sleep(200, malformed.as_bytes()),
            Err(Error::InvalidResponse)
        );
    }
    assert_eq!(
        parse_sleep(409, br#"{"ok":true,"nextDueAt":null}"#),
        Err(Error::InvalidResponse)
    );
    assert_eq!(parse_sleep(401, refusal), Err(Error::UnexpectedStatus(401)));
}

#[test]
fn exposes_projected_health_isolation_and_diagnose_fields() {
    use omb_home::health::{BoxKind, BoxReason, Seccomp, parse_box, parse_diagnose, parse_health};

    let health = parse_health(
        200,
        &json_bytes(json!({
            "v": 1, "version": "0.1.227", "at": NOW, "bootedAt": NOW - 5_000,
            "system": {"disk": {"totalBytes": 1000, "freeBytes": 400}},
            "clock": {"v": 1, "errorMs": -120, "measuredAt": NOW - 1_000},
        })),
    )
    .unwrap();
    let disk = health.disk.as_ref().unwrap();
    assert_eq!(disk.total_bytes, 1000);
    assert_eq!(disk.free_bytes, 400);
    assert_eq!(health.clock.as_ref().unwrap().error_ms, Some(-120));
    assert_eq!(
        serde_json::to_value(&health).unwrap()["clock"]["errorMs"],
        -120
    );

    let isolation = parse_box(
        200,
        &json_bytes(json!({
            "v": 1, "at": NOW, "box": "off", "reason": "userns-refused",
            "checks": null, "failed": [],
            "hardening": {"seccomp": "off", "hidepid": false},
        })),
    )
    .unwrap();
    assert!(matches!(isolation.kind, BoxKind::Off));
    assert!(matches!(isolation.reason, Some(BoxReason::UsernsRefused)));
    assert!(isolation.checks.is_none());
    assert!(matches!(isolation.hardening.seccomp, Seccomp::Off));
    assert!(!isolation.hardening.hidepid);

    let diagnose = parse_diagnose(
        200,
        &json_bytes(json!({
            "v": 1, "version": "0.1.227", "at": NOW, "bootedAt": NOW - 5_000,
            "incomplete": false, "reused": true, "tookMs": 42,
            "disk": {"detail": {"entries": 10, "tooDeep": 1, "unreadable": 0}},
            "memory": {"availableBytes": 512, "totalBytes": 1024},
        })),
    )
    .unwrap();
    assert!(diagnose.from_same_boot(&health));
    assert!(!diagnose.incomplete);
    assert!(diagnose.reused);
    assert_eq!(diagnose.took_ms, 42);
    assert_eq!(diagnose.available_memory_bytes, 512);
    let walk = diagnose.walk.as_ref().unwrap();
    assert_eq!((walk.entries, walk.too_deep, walk.unreadable), (10, 1, 0));
}
