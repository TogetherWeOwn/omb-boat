#![cfg(not(target_arch = "wasm32"))]

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use omb_home::{
    BrowserOwner, Error, IdleMinutes, Request, Signer, Signing, SleepDecision, browser_session,
    health::{BoxKind, BoxReason, Seccomp, parse_box, parse_diagnose, parse_health},
    parse_browser_pairing, parse_browser_redemption, parse_browser_session, parse_power,
    parse_readiness, parse_sleep, readiness, redeem_browser,
};
use serde_json::{Value, json};
use sha2::Sha256;

const OWNER: &str = "owner@example.test";
const CRED: &str = "omb_pair_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const COOKIE: &str = "omb_session_8799_test=omb_sess_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const NOW: u64 = 1_790_000_000_000;
const EXPIRES: u64 = NOW + 120_000;

fn hdr<'a>(r: &'a Request, k: &str) -> Option<&'a str> {
    r.headers()
        .iter()
        .find_map(|(n, v)| (*n == k).then_some(v.as_str()))
}

fn b64<const N: usize>() -> String {
    let mut b = [0; N];
    getrandom::fill(&mut b).unwrap();
    URL_SAFE_NO_PAD.encode(b)
}

fn sig(n: &str) -> Signing<'_> {
    Signing::new(NOW / 1000, n).unwrap()
}
fn jb(v: Value) -> Vec<u8> {
    serde_json::to_vec(&v).unwrap()
}
fn err<T>(r: Result<T, Error>, want: Error) {
    assert_eq!(r.err(), Some(want));
}

#[test]
fn signs_documented_requests_and_rejects_invalid_inputs() {
    use Error::*;
    let (key, idle) = (b64::<32>(), IdleMinutes::new(1).unwrap());
    let signer = Signer::new(&key).unwrap();
    let owner = BrowserOwner::new(OWNER).unwrap();
    let check = |req: Request, nonce: &str, spec: &str| {
        let p: Vec<_> = spec.split('|').collect();
        let (m, t, body, digest) = (p[0], p[1], p[2], p[3]);
        assert!(req.method() == m && req.target() == t && req.body() == body.as_bytes());
        let raw = hdr(&req, "x-omb-cloud-signature").unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
        mac.update(format!("v1\n1790000000\n{nonce}\n{m}\n{t}\n{digest}").as_bytes());
        let sig_bytes = URL_SAFE_NO_PAD
            .decode(raw.strip_prefix("v1=").unwrap())
            .unwrap();
        mac.verify_slice(&sig_bytes).unwrap();
        assert_eq!(hdr(&req, "x-omb-cloud-timestamp"), Some("1790000000"));
        assert_eq!(hdr(&req, "x-omb-cloud-nonce"), Some(nonce));
        assert_eq!(
            hdr(&req, "content-type"),
            (m == "POST").then_some("application/json")
        );
    };
    let (n1, n2, n3) = (b64::<18>(), b64::<18>(), b64::<18>());
    let s1 = "GET|/api/cloud/power?idleMinutes=1||47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU";
    let s2 = r#"POST|/api/cloud/power/sleep|{"idleMinutes":1}|-HeUQ16CpqAJiT1PhAL2qrj2Pa-slDPzPvON4BHKTP0"#;
    let s3 = r#"POST|/api/cloud/pairing|{"owner":"owner@example.test","purpose":"browser"}|wtb--mrho03sgrQ1kPkbJ3k9-WM--m1lhy6GiziqCII"#;
    check(signer.power(Some(idle), sig(&n1)), &n1, s1);
    check(signer.sleep(Some(idle), sig(&n2)), &n2, s2);
    check(signer.browser_pairing(&owner, sig(&n3)), &n3, s3);
    assert_eq!(signer.power(None, sig(&n1)).target(), "/api/cloud/power");
    assert_eq!(signer.sleep(None, sig(&n2)).body(), b"{}");

    err(Signer::new("short"), InvalidBootstrapSecret);
    err(Signing::new(1, &format!("{n1}\r\n")), InvalidNonce);
    err(Signing::new(1_000_000_000_000, &n1), InvalidTimestamp);
    err(IdleMinutes::new(0), InvalidIdleMinutes);
    err(IdleMinutes::new(1441), InvalidIdleMinutes);
    assert!(IdleMinutes::new(1440).is_ok());
    for addr in "owner|@host|owner@a@b|o wner@a|o<wner@a|õwner@a".split('|') {
        err(BrowserOwner::new(addr), InvalidOwner);
    }
}

#[test]
fn readiness_and_browser_pairing_cookie_session_contract() {
    use Error::*;
    let r = readiness();
    assert_eq!((r.method(), r.target()), ("GET", "/api/health"));
    let ok_app = br#"{"app":"openmausbot"}"#;
    assert!(parse_readiness(200, ok_app).is_ok());
    let bad_ready = concat!(
        r#"{"app":"proxy"}|{"app":"openmausbot","app":"openmausbot"}|"#,
        r#"{"app":"proxy","app":"openmausbot"}|{"app":"openmausbot","ok":false}|"#,
        r#"{"app":"openmausbot","pid":42}|["openmausbot"]"#,
    );
    for b in bad_ready.split('|') {
        err(parse_readiness(200, b.as_bytes()), InvalidResponse);
    }
    err(parse_readiness(302, ok_app), UnexpectedStatus(302));

    let ord = jb(json!({"code": "ABCD-EFGH-JKLM", "credential": CRED, "expiresAt": EXPIRES}));
    err(parse_browser_pairing(200, &ord), InvalidResponse);
    let win = jb(json!({"purpose": "browser", "credential": CRED, "expiresAt": EXPIRES}));
    let pairing = parse_browser_pairing(200, &win).unwrap();
    assert_eq!(pairing.expires_at(), EXPIRES);
    err(redeem_browser(&pairing, EXPIRES), ExpiredPairing);
    let req = redeem_browser(&pairing, NOW).unwrap();
    assert_eq!((req.method(), req.target()), ("POST", "/api/auth/pair"));
    let parsed: Value = serde_json::from_slice(req.body()).unwrap();
    assert_eq!(
        parsed,
        json!({"code": CRED, "browser": true, "cookie": true})
    );
    assert_eq!(hdr(&req, "x-omb-cloud-signature"), None);

    let owner = BrowserOwner::new(OWNER).unwrap();
    let sess =
        json!({"id": "test", "owner": OWNER, "scopes": ["admin", "client"], "expiresAt": EXPIRES});
    let body = jb(json!({"session": sess, "environment": {"cloudHome": true}}));
    let hv = format!("{COOKIE}; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600; Secure");
    let red = |c: &[&str]| parse_browser_redemption(200, &body, c.iter().copied(), &owner);
    let out = red(&[hv.as_str()]).unwrap();
    assert_eq!(out.cookie.set_cookie(), hv);
    let lk = browser_session(&out.cookie);
    assert_eq!((lk.method(), lk.target()), ("GET", "/api/auth/session"));
    assert_eq!(hdr(&lk, "cookie"), Some(COOKIE));
    let bad_c = |s: &str| err(red(&[s]), InvalidSessionCookie);
    bad_c(COOKIE);
    bad_c(&hv.replace("; Secure", ""));
    bad_c(&hv.replace("HttpOnly", "Domain=example.test"));
    bad_c(&format!("{hv}; Domain=example.test"));
    bad_c(&format!("{hv}; Path=/"));
    bad_c(&format!("{hv}\r\nX-Unexpected: value"));
    bad_c(&hv.replace("Max-Age=3600", "Max-Age=0"));
    err(red(&[]), InvalidSessionCookie);
    err(red(&[hv.as_str(); 2]), InvalidSessionCookie);

    let mut rb = sess;
    (rb["kind"], rb["via"], rb["cloudHome"]) = (json!("session"), json!("cookie"), json!(true));
    let ps = |v| parse_browser_session(200, &jb(v), &owner);
    assert!(out.session.same_session(&ps(rb.clone()).unwrap()));
    let bad_sess = json!({
        "via": "bearer", "kind": "loopback", "cloudHome": false, "cloudGuest": true,
        "owner": "someone-else@example.test", "scopes": ["client"],
    });
    for (k, v) in bad_sess.as_object().unwrap() {
        let mut bad = rb.clone();
        bad[k] = v.clone();
        err(ps(bad), InvalidResponse);
    }
}

#[test]
fn power_sleep_and_health_projections() {
    use Error::*;
    use SleepDecision::*;
    let report = json!({
        "v": 1, "at": NOW, "bootedAt": NOW - 10_000, "wokeAt": NOW - 5_000,
        "idle": false, "busy": ["just-woke"], "lastActivityAt": null, "lastWorkAt": null,
        "nextDueAt": EXPIRES, "sleeping": false, "wokeBy": {"by": "session", "background": true}
    });
    let pp = |v| parse_power(200, &jb(v));
    let power = pp(report.clone()).unwrap();
    assert!(!power.idle && power.busy == ["just-woke"] && power.next_due_at == Some(EXPIRES));
    assert_eq!(power.woke_by.unwrap().by, "session");
    for k in "nextDueAt lastActivityAt lastWorkAt wokeBy".split(' ') {
        let mut m = report.clone();
        m.as_object_mut().unwrap().remove(k);
        err(pp(m), InvalidResponse);
    }
    let mut v2 = report;
    v2["v"] = json!(2);
    err(pp(v2), InvalidResponse);

    let refusal = br#"{"ok":false,"busy":["just-woke","new-busy-code"]}"#;
    let busy = vec!["just-woke".into(), "new-busy-code".into()];
    assert_eq!(parse_sleep(409, refusal), Ok(Refused { busy }));
    let ok_null = br#"{"ok":true,"nextDueAt":null}"#;
    assert_eq!(parse_sleep(200, ok_null), Ok(Consent { next_due_at: None }));
    let ok_exp = jb(json!({"ok":true,"nextDueAt":EXPIRES}));
    let want_exp = Consent {
        next_due_at: Some(EXPIRES),
    };
    assert_eq!(parse_sleep(200, &ok_exp), Ok(want_exp));
    let bad_sleep = concat!(
        r#"{"ok":true}|{"ok":true,"nextDueAt":"soon"}|{"ok":true,"nextDueAt":0}|"#,
        r#"{"ok":true,"nextDueAt":18446744073709551615}|{"ok":false,"nextDueAt":null}|"#,
        r#"{"ok":true,"nextDueAt":null,"busy":["just-woke"]}|[true,null]"#,
    );
    for b in bad_sleep.split('|') {
        err(parse_sleep(200, b.as_bytes()), InvalidResponse);
    }
    err(parse_sleep(409, ok_null), InvalidResponse);
    err(parse_sleep(401, refusal), UnexpectedStatus(401));

    let hb = jb(json!({
        "v": 1, "version": "0.1.227", "at": NOW, "bootedAt": NOW - 5_000,
        "system": {"disk": {"totalBytes": 1000, "freeBytes": 400}},
        "clock": {"v": 1, "errorMs": -120, "measuredAt": NOW - 1_000},
    }));
    let health = parse_health(200, &hb).unwrap();
    let d = health.disk.as_ref().unwrap();
    assert_eq!((d.total_bytes, d.free_bytes), (1000, 400));
    assert_eq!(health.clock.as_ref().unwrap().error_ms, Some(-120));
    assert_eq!(
        serde_json::to_value(&health).unwrap()["clock"]["errorMs"],
        -120
    );
    let dup_h = format!(
        r#"{{"v":1,"version":"0.1.227","at":{NOW},"bootedAt":{},"bootedAt":{},"system":{{"disk":null}}}}"#,
        NOW - 5_000,
        NOW - 4_000
    );
    err(parse_health(200, dup_h.as_bytes()), InvalidResponse);

    let bb = jb(json!({
        "v": 1, "at": NOW, "box": "off", "reason": "userns-refused",
        "checks": null, "failed": [], "hardening": {"seccomp": "off", "hidepid": false},
    }));
    let iso = parse_box(200, &bb).unwrap();
    assert!(matches!(iso.kind, BoxKind::Off) && iso.checks.is_none());
    assert!(matches!(iso.reason, Some(BoxReason::UsernsRefused)));
    assert!(matches!(iso.hardening.seccomp, Seccomp::Off) && !iso.hardening.hidepid);

    let db = jb(json!({
        "v": 1, "version": "0.1.227", "at": NOW, "bootedAt": NOW - 5_000,
        "incomplete": false, "reused": true, "tookMs": 42,
        "disk": {"detail": {"entries": 10, "tooDeep": 1, "unreadable": 0}},
        "memory": {"availableBytes": 512, "totalBytes": 1024},
    }));
    let diag = parse_diagnose(200, &db).unwrap();
    let w = diag.walk.as_ref().unwrap();
    assert!(diag.from_same_boot(&health) && !diag.incomplete && diag.reused);
    assert_eq!((diag.took_ms, diag.available_memory_bytes), (42, 512));
    assert_eq!((w.entries, w.too_deep, w.unreadable), (10, 1, 0));
    let dup_d = format!(
        r#"{{"v":1,"version":"0.1.227","at":{NOW},"bootedAt":{},"bootedAt":{},"incomplete":true,"reused":false,"tookMs":1,"disk":{{"detail":null}},"memory":{{"availableBytes":1,"totalBytes":2}}}}"#,
        NOW - 5_000,
        NOW - 4_000
    );
    err(parse_diagnose(200, dup_d.as_bytes()), InvalidResponse);
}
