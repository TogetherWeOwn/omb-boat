use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

struct Replay {
    status: i32,
    out: String,
    err: String,
    calls: Vec<String>,
    expiry: u64,
}

fn replay(machine: &str, mode: &str, input: &str) -> Replay {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = env::temp_dir().join(format!(
        "keepalive-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("expiry"), "60\n").unwrap();
    fs::write(dir.join("input"), input).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_keepalive"))
        .args(["--disposable", machine, "--fake"])
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake.sh"))
        .env("FAKE_DIR", &dir)
        .env("FAULT", mode)
        .stdin(fs::File::open(dir.join("input")).unwrap())
        .output()
        .unwrap();
    let calls = fs::read_to_string(dir.join("calls")).unwrap_or_default();
    let expiry = fs::read_to_string(dir.join("expiry"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    Replay {
        status: result.status.code().unwrap(),
        out: String::from_utf8(result.stdout).unwrap(),
        err: String::from_utf8(result.stderr).unwrap(),
        calls: calls.lines().map(String::from).collect(),
        expiry,
    }
}

const ACTIVE: &str = "30 100 false true -\n";

#[test]
fn active_through_four_original_lifetimes_with_wall_jumps_and_duplicates() {
    let mut input = String::new();
    for t in (0..=240).step_by(10) {
        let wall = if t % 20 == 0 { 900000 } else { -100 };
        let report = format!("{t} {wall} false true -\n");
        input.push_str(&report.repeat(2));
    }
    let r = replay("test-one", "normal", &input);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(r.out.lines().count(), 25);
    assert_eq!(r.expiry, 300);
    let mut end = 60;
    for call in &r.calls {
        let args = call.split_whitespace().collect::<Vec<_>>();
        assert_eq!(args[1], "test-one");
        let tick = args[2].parse::<u64>().unwrap();
        assert!(tick + 10 < end);
        match args[0] {
            "info" => assert_eq!(args.len(), 3),
            "extend" => {
                assert_eq!(tick, end - 30);
                assert_eq!(args[3], "60");
                end = tick + 60;
            }
            _ => panic!("unexpected operation {call}"),
        }
    }
    assert_eq!(end, 300);
    assert!(r
        .out
        .ends_with("confirmed tick=240 reason=active expiry=300 renew=270\n"));
}

#[test]
fn refused_prepare_overrides_idle_and_commit_ends_replay_even_on_same_tick() {
    let r = replay(
        "test-one",
        "normal",
        "29 90 true false -\n30 91 true false 409\n30 committed\n60 92 false true -\n",
    );
    assert_eq!(r.status, 0);
    assert!(r.out.contains("reason=refused expiry=90"));
    assert!(r.out.ends_with("protection-ended tick=30\n"));
    assert_eq!(
        r.calls,
        [
            "info test-one 29",
            "info test-one 30",
            "extend test-one 30 60",
            "info test-one 30"
        ]
    );
}

#[test]
fn idle_report_alone_cannot_end_protection() {
    let r = replay("test-one", "normal", "30 99 true false -\n");
    assert_eq!(r.status, 0);
    assert_eq!(r.expiry, 90);
    assert!(r.out.contains("awaiting-commit"));
}

#[test]
fn lost_ack_is_confirmed_without_repeating_the_write() {
    for fault in ["lost", "lost-timeout"] {
        let r = replay("test-one", fault, ACTIVE);
        assert_eq!(r.status, 0);
        assert_eq!(r.expiry, 90);
        assert!(r.out.contains("expiry=90"));
        assert_eq!(
            r.calls,
            [
                "info test-one 30",
                "extend test-one 30 60",
                "info test-one 30"
            ]
        );
    }
}

#[test]
fn unchanged_readback_permits_one_retry() {
    let r = replay("test-one", "transient", ACTIVE);
    assert_eq!(r.status, 0);
    assert_eq!(r.expiry, 90);
    assert_eq!(
        r.calls.iter().filter(|s| s.starts_with("extend")).count(),
        2
    );
}

#[test]
fn stalled_or_ineffective_extension_fails_before_margin_without_false_confirmation() {
    for mode in ["stall", "empty-success"] {
        let start = Instant::now();
        let r = replay(
            "test-one",
            mode,
            "46 100 false true -\n47 101 false true -\n",
        );
        assert!(start.elapsed() < Duration::from_secs(4));
        assert_eq!(r.status, 1);
        assert!(r.err.contains("at-risk tick=46"));
        assert!(r.out.is_empty());
        assert_eq!(r.expiry, 60);
        assert_eq!(
            r.calls,
            [
                "info test-one 46",
                "extend test-one 46 60",
                "info test-one 46",
                "extend test-one 46 60",
                "info test-one 46"
            ]
        );
    }
}

#[test]
fn unknown_or_partial_effect_is_never_retried_or_claimed() {
    for mode in ["unavailable", "short"] {
        let r = replay("test-one", mode, ACTIVE);
        assert_eq!(r.status, 1);
        assert!(r.err.contains("at-risk"));
        assert!(r.out.is_empty());
        assert_eq!(
            r.calls,
            [
                "info test-one 30",
                "extend test-one 30 60",
                "info test-one 30"
            ]
        );
    }
}

#[test]
fn reject_untrusted_or_late_info_without_writing() {
    for (mode, report) in [
        ("wrong", ACTIVE),
        ("malformed", ACTIVE),
        ("stale", ACTIVE),
        ("stopped", ACTIVE),
        ("normal", "47 100 false true -"),
        ("normal", "60 100 false true -"),
    ] {
        let r = replay("test-one", mode, report);
        assert_eq!(r.status, 1);
        assert!(r.out.is_empty());
        assert_eq!(r.calls.len(), 1);
        assert!(r.calls[0].starts_with("info "));
    }
}

#[test]
fn regressed_monotonic_time_fails_closed() {
    let r = replay(
        "test-one",
        "normal",
        "29 100 false true -\n28 101 false true -",
    );
    assert_eq!(r.status, 1);
    assert_eq!(r.calls, ["info test-one 29"]);
    assert!(r.err.contains("at-risk"));
}

#[test]
fn no_default_machine_or_implicit_power_consent() {
    for machine in ["", "other", "--all", "test-one test-two"] {
        let r = replay(machine, "normal", ACTIVE);
        assert_eq!(r.status, 2);
        assert!(r.calls.is_empty());
    }
    let r = replay("test-one", "normal", "30 100 false true 200");
    assert_eq!(r.status, 1);
    assert!(r.calls.is_empty());
}

#[test]
fn refusal_keeps_renewing_during_report_silence_until_commit() {
    let r = replay(
        "test-one",
        "normal",
        "0 1 true false 409\n30 tick\n60 tick\n90 tick\n120 committed\n150 tick",
    );
    assert_eq!(r.status, 0);
    assert_eq!(r.expiry, 150);
    assert!(r.out.contains("tick=90 reason=refused expiry=150"));
    assert!(r.out.ends_with("protection-ended tick=120\n"));
    assert_eq!(r.calls.last().unwrap(), "info test-one 90");
}
