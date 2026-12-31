#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{self, Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = env::temp_dir().join(format!(
            "sleep safety {} {}",
            process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("alarm")).unwrap();
        let executable = root.join("alarm command");
        fs::write(&executable, include_bytes!("../../deadline/tests/alarm.sh")).unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("expiry"), "60\n").unwrap();
        Self(root)
    }

    fn command(&self, binary: &str) -> Command {
        let mut cmd = Command::new(binary);
        cmd.arg(self.0.join("state"))
            .arg(self.0.join("alarm command"))
            .arg(self.0.join("alarm"));
        cmd
    }

    #[track_caller]
    fn deadline(&self, args: &str, expected: &str) {
        let out = self
            .command(env!("CARGO_BIN_EXE_deadline"))
            .args(args.split_whitespace())
            .output()
            .unwrap();
        assert_eq!(success(out), format!("{expected}\n"));
    }

    fn decision(&self, args: &str, ticks: &str) -> Command {
        let input = self.0.join("ticks");
        fs::write(&input, ticks).unwrap();
        let mut cmd = self.command(env!("CARGO_BIN_EXE_sleep-safety"));
        cmd.args(["--disposable", "test-one", "--fake"])
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../keepalive/tests/fake.sh"
            ))
            .args(args.split_whitespace())
            .env("FAKE_DIR", &self.0)
            .env_remove("FAULT")
            .stdin(fs::File::open(input).unwrap());
        cmd
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }

    #[track_caller]
    fn protected(&self, out: Output) {
        let stdout = success(out);
        assert!(stdout.starts_with("stay-awake 1\n"), "{stdout}");
        assert!(stdout.ends_with("expiry=150 renew=120\n"), "{stdout}");
        assert_eq!(self.read("expiry"), "150\n");
        assert_eq!(
            self.read("calls"),
            concat!(
                "info test-one 0\n",
                "info test-one 30\nextend test-one 30 60\ninfo test-one 30\n",
                "info test-one 60\nextend test-one 60 60\ninfo test-one 60\n",
                "info test-one 90\nextend test-one 90 60\ninfo test-one 90\n"
            )
        );
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[track_caller]
fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

const TICKS: &str = "0\n30\n30\n60\n90\n";
const PREPARE: &str = "1 verified true false reply 200 true 4102444800000 700";

#[test]
fn closed_decision_pipe_fails_without_panicking_or_starting_keepalive() {
    for args in [PREPARE, "1 verified true false reply 409 false null 700"] {
        let h = Home::new();
        h.deadline("begin", "1");
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let out = h.decision(args, "30\n").stdout(writer).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
        assert!(!h.0.join("calls").exists());
    }
}

#[test]
fn healthy_stop_skips_renewal_even_at_threshold() {
    let h = Home::new();
    h.deadline("begin", "1");
    assert_eq!(
        success(h.decision(PREPARE, "30\n").output().unwrap()),
        "sleep 1\n"
    );
    assert_eq!(h.read("alarm/current"), "armed 1 4102444799300\n");
    assert!(!h.0.join("calls").exists());
    assert_eq!(h.read("expiry"), "60\n");
}

#[test]
fn refusal_overrides_idle_and_survives_restart() {
    let h = Home::new();
    h.deadline("begin", "1");
    let out = success(
        h.decision("1 verified true false reply 409 false null 700", "30\n")
            .output()
            .unwrap(),
    );
    assert_eq!(
        out,
        "stay-awake 1\nconfirmed tick=30 reason=refused expiry=90 renew=60\n"
    );
    assert!(!h.0.join("alarm/accepts").exists());
    let again = success(
        h.decision("1 verified true false", "60\n")
            .output()
            .unwrap(),
    );
    assert!(again.starts_with("stay-awake 1\n"));
    assert_eq!(h.read("expiry"), "120\n");
}

#[test]
fn failed_confirmation_protects_until_restart_and_retry() {
    let h = Home::new();
    h.deadline("begin", "1");
    let fault = h.0.join("alarm/fail-status");
    fs::write(&fault, "").unwrap();
    h.protected(
        h.decision(PREPARE, TICKS)
            .env("FAULT", "lost")
            .output()
            .unwrap(),
    );
    fs::remove_file(fault).unwrap();
    let before = h.read("calls");
    assert_eq!(
        success(
            h.decision("1 verified true false retry", "120\n")
                .output()
                .unwrap()
        ),
        "sleep 1\n"
    );
    assert_eq!(h.read("calls"), before);
    assert_eq!(
        h.read("alarm/accepts"),
        "accept 1 4102444800000 700\n".repeat(2)
    );
}

#[test]
fn stale_alarm_and_ineffective_extension_are_unsafe() {
    let h = Home::new();
    h.deadline("begin", "1");
    h.deadline("reply 1 200 true 4102444800000 700", "confirmed 1");
    fs::write(h.0.join("alarm/override"), "armed 0 4102444799300").unwrap();
    let out = h
        .decision("1 verified true false", "30\n")
        .env("FAULT", "empty-success")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(out.stdout, b"stay-awake 1\n");
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .lines()
        .any(|s| s.starts_with("unsafe ")));
    assert_eq!(h.read("expiry"), "60\n");
    assert_eq!(
        h.read("calls").matches("extend test-one 30 60\n").count(),
        2
    );
}

#[test]
fn fresh_alarm_alone_cannot_override_activity_or_missing_backup() {
    for evidence in [
        "1 verified false true",
        "1 verified true true",
        "1 failed true false",
    ] {
        let h = Home::new();
        h.deadline("begin", "1");
        h.deadline("reply 1 200 true null 700", "confirmed 1");
        h.protected(h.decision(evidence, TICKS).output().unwrap());
    }
}

fn supersede(old: &str, due: &str, expected: &str) {
    let h = Home::new();
    h.deadline("begin", "1");
    if old != PREPARE {
        h.deadline("reply 1 200 true 4102444800000 700", "confirmed 1");
    }
    fs::write(h.0.join("alarm/hold"), "").unwrap();
    let child = h
        .decision(old, TICKS)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let captured = h.0.join("alarm/captured");
    let start = Instant::now();
    while !captured.exists() {
        assert!(start.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(5));
    }
    h.deadline("begin", "2");
    h.deadline(&format!("reply 2 200 true {due} 800"), "confirmed 2");
    fs::remove_file(captured).unwrap();
    h.protected(child.wait_with_output().unwrap());
    assert_eq!(h.read("alarm/current"), expected);
    let before = h.read("calls");
    assert_eq!(
        success(
            h.decision("2 verified true false", "120\n")
                .output()
                .unwrap()
        ),
        "sleep 2\n"
    );
    assert_eq!(h.read("calls"), before);
}

#[test]
fn revised_deadline_beats_delayed_confirmation() {
    supersede(PREPARE, "4000000000000", "armed 2 3999999999200\n");
}

#[test]
fn cancellation_beats_delayed_final_check() {
    supersede("1 verified true false", "null", "cancelled 2\n");
}

#[test]
fn active_work_outlives_original_ttl_after_failed_handoff() {
    let h = Home::new();
    h.deadline("begin", "1");
    fs::write(h.0.join("alarm/fail-accept"), "").unwrap();
    let out = h
        .decision(
            "1 verified false true reply 200 true 4102444800000 700",
            TICKS,
        )
        .output()
        .unwrap();
    assert_eq!(h.read("alarm/accepts"), "accept 1 4102444800000 700\n");
    assert!(!h.0.join("alarm/current").exists());
    assert!(String::from_utf8_lossy(&out.stdout).contains("tick=90 reason=active expiry=150"));
    h.protected(out);
}

#[test]
fn a_due_wake_blocks_sleep_even_after_matching_readback() {
    let h = Home::new();
    h.deadline("begin", "1");
    h.protected(
        h.decision("1 verified true false reply 200 true 5 700", TICKS)
            .output()
            .unwrap(),
    );
    assert_eq!(h.read("alarm/current"), "armed 1 0\n");
}

#[test]
fn ticks_cannot_supply_a_stop_commitment() {
    let h = Home::new();
    h.deadline("begin", "1");
    let out = h
        .decision("1 verified false true", "30\n60 committed\n")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unsafe"));
    assert_eq!(h.read("expiry"), "90\n");
}
