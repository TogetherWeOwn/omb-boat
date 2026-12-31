use std::{
    env, fs,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::PathBuf,
    process::{self, Child, Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

struct Machine(PathBuf);

impl Machine {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let m = Self(env::temp_dir().join(format!("safe suspend {}-{id}", process::id())));
        assert!(!m.0.exists());
        m.ok("init");
        m
    }

    fn command(&self, args: &str) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_safe-suspend"));
        c.arg(&self.0)
            .args(args.split_whitespace())
            .env_remove("FAULT");
        c
    }

    #[track_caller]
    fn ok(&self, args: &str) -> String {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "{args}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn hold(&self) -> Child {
        fs::write(self.0.join("wake/hold"), "").unwrap();
        let mut child = self
            .command("suspend")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !self.0.join("wake/captured").exists() {
            assert!(child.try_wait().unwrap().is_none());
            assert!(start.elapsed() < Duration::from_secs(4));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!self.0.join("off").exists());
        child
    }

    fn release(&self, mut child: Child) -> Output {
        assert!(
            child.try_wait().unwrap().is_none(),
            "controller exited before readback"
        );
        fs::remove_file(self.0.join("wake/captured")).unwrap();
        child.wait_with_output().unwrap()
    }

    #[track_caller]
    fn awake(&self, out: Output, next: u64) {
        assert!(matches!(out.status.code(), Some(n) if n != 0), "{out:?}");
        assert!(!String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|s| s.starts_with("sleep ")));
        assert!(!self.0.join("off").exists());
        assert_eq!(self.ok("write"), format!("{next}\n"));
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn work_continues_under_delayed_ack_and_invalidates_the_snapshot() {
    let m = Machine::new();
    let pending = m.hold();
    assert_eq!(m.ok("write"), "3\n");
    assert_eq!(m.read("wake/accepts").lines().count(), 1);
    for tick in ["tick 30", "tick 60", "tick 90"] {
        m.ok(tick);
    }
    assert_eq!(
        fs::read_to_string(m.0.join("expiry")).unwrap().trim(),
        "150"
    );
    m.awake(m.release(pending), 4);
    assert_eq!(m.ok("suspend"), "sleep 2\n");
    fs::remove_dir_all(m.0.join("live")).unwrap();
    m.ok("resume");
    assert_eq!(m.ok("write"), "5\n");
}

#[test]
fn delayed_ack_cannot_override_cancellation_or_expiry() {
    for action in ["cancel", "advance 20"] {
        let m = Machine::new();
        let pending = m.hold();
        m.ok(action);
        if action == "cancel" {
            assert_eq!(m.read("wake/current"), "cancelled 2\n");
        }
        m.awake(m.release(pending), 3);
    }
}

#[test]
fn final_readback_and_restore_must_still_succeed_after_ack() {
    for file in [
        "wake/current",
        "receipt",
        "grant",
        "store/committed/1/snapshot/attachment-2.txt",
    ] {
        let m = Machine::new();
        let pending = m.hold();
        assert!(m.0.join(file).is_file());
        fs::write(m.0.join(file), "damaged").unwrap();
        m.awake(m.release(pending), 3);
    }
}

#[test]
fn failed_alarm_or_unpublished_backup_keeps_work_alive() {
    for (file, value) in [("wake/fail-status", ""), ("fault", "interrupt")] {
        let m = Machine::new();
        fs::write(m.0.join(file), value).unwrap();
        m.awake(m.command("suspend").output().unwrap(), 3);
        m.ok("tick 30");
        m.ok("tick 60");
        assert_eq!(
            fs::read_to_string(m.0.join("expiry")).unwrap().trim(),
            "120"
        );
    }
}

#[test]
fn controller_restart_abandons_an_unfinished_handoff() {
    let m = Machine::new();
    let mut pending = m.hold();
    pending.kill().unwrap();
    assert_eq!(pending.wait().unwrap().signal(), Some(9));
    assert!(m.ok("recover").is_empty());
    assert!(m.ok("recover").is_empty());
    fs::remove_file(m.0.join("wake/captured")).unwrap();
    let out = finished(pending);
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !err.contains("panicked") && !err.contains("Broken pipe"),
        "{err}"
    );
    assert!(!m.0.join("off").exists());
    assert_eq!(m.ok("write"), "3\n");
    assert_eq!(m.ok("suspend"), "sleep 2\n");
}

#[test]
fn confirmed_stop_restores_all_acknowledged_writes_without_live_disk() {
    let m = Machine::new();
    assert_eq!(m.ok("write"), "3\n");
    let pending = m.hold();
    let armed = m.read("wake/current");
    let at = armed
        .strip_prefix("armed 1 ")
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap();
    assert_eq!(
        m.read("wake/accepts"),
        format!("accept 1 {} 10000\n", at + 10000)
    );
    let out = m.release(pending);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"sleep 1\n");
    assert_eq!(fs::read_to_string(m.0.join("off")).unwrap(), "1");
    assert!(!m.command("write").output().unwrap().status.success());
    let live = m.0.join("live");
    fs::remove_dir_all(&live).unwrap();
    for event in [format!("fire 0 {at}"), format!("fire 1 {}", at + 1)] {
        assert!(!m.command(&event).output().unwrap().status.success());
        assert!(!live.exists());
    }
    m.ok(&format!("fire 1 {at}"));
    check_live(&m, 3);
    assert_eq!(m.ok("write"), "4\n");
}

#[test]
fn interrupted_publication_preserves_previous_snapshot() {
    let m = Machine::new();
    let pending = m.hold();
    m.ok("cancel");
    m.awake(m.release(pending), 3);
    fs::write(m.0.join("fault"), "interrupt").unwrap();
    m.awake(m.command("suspend").output().unwrap(), 4);
    let store = recovery::Store::open(&m.0.join("store")).unwrap();
    let dest = m.0.join("replacement");
    assert!(store.restore_for_sleep(&dest, 2, 3).is_err());
    assert!(store.restore_for_sleep(&dest, 1, 2).unwrap().covers(1, 2));
}

#[test]
fn cancellation_during_final_readback_wins_over_captured_success() {
    let m = hold_final_check();
    let pending = m.hold();
    m.ok("cancel");
    m.awake(m.release(pending), 3);
    assert_eq!(m.read("wake/current"), "cancelled 2\n");
    assert_eq!(m.ok("suspend"), "sleep 2\n");
    assert!(m.read("wake/current").starts_with("armed 3 "));
}

#[test]
fn failed_renewal_revokes_consent_and_reports_risk() {
    let m = Machine::new();
    let pending = m.hold();
    let out = m
        .command("tick 30")
        .env("FAULT", "empty-success")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("at-risk"));
    assert_eq!(m.read("expiry"), "60\n");
    m.awake(m.release(pending), 3);
    assert_eq!(m.read("expiry"), "90\n");
}

#[test]
fn stale_alarm_and_pending_snapshot_never_stop_the_writer() {
    for (name, value) in [
        ("wake/override", "armed 0 0"),
        ("wake/fail-accept", ""),
        ("fault", "pending"),
        ("fault", "write"),
    ] {
        let m = Machine::new();
        fs::write(m.0.join(name), value).unwrap();
        m.awake(
            m.command("suspend").output().unwrap(),
            if value == "write" { 4 } else { 3 },
        );
        m.ok("tick 30");
        assert_eq!(m.read("expiry"), "90\n");
    }
}

// EOF on inherited stderr also requires the safety child to finish.
fn finished(child: Child) -> Output {
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || tx.send(child.wait_with_output().unwrap()).unwrap());
    rx.recv_timeout(Duration::from_secs(3))
        .expect("process or descendant still running")
}

fn visitors(m: &Machine) {
    let children: Vec<_> = (0..3)
        .map(|_| {
            m.command("resume")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let out = finished(child);
        assert!(out.status.success(), "{out:?}");
        assert!(out.stdout.is_empty());
    }
}

fn served(m: &Machine) -> usize {
    let native = m.0.join("native");
    sleep::Coordinator::open(&m.0, &native, &native, &native, 10)
        .unwrap()
        .served()
        .len()
}

#[test]
fn visitors_cancel_held_suspend_then_share_one_restore() {
    let m = Machine::new();
    let pending = m.hold();
    visitors(&m);
    m.ok("tick 30");
    assert_eq!(m.read("expiry"), "90\n");
    m.awake(m.release(pending), 3);
    assert_eq!(m.read("cancelled"), "1");
    assert_eq!(served(&m), 3);
    assert_eq!(m.ok("suspend"), "sleep 2\n");
    fs::remove_dir_all(m.0.join("live")).unwrap();
    let native = m.0.join("native");
    fs::rename(&native, m.0.join("adapter")).unwrap();
    fs::write(
        &native,
        r#"#!/bin/sh
set -eu
if [ "$1" = resume ]; then echo "$*" >> resumes; fi
exec ./adapter "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(native, fs::Permissions::from_mode(0o700)).unwrap();
    visitors(&m);
    assert_eq!(m.read("resumes"), "resume 2\n");
    assert_eq!(served(&m), 6);
    assert_eq!(m.ok("write"), "4\n");
}

#[test]
fn visitors_survive_controller_loss_before_readback() {
    let m = Machine::new();
    let mut pending = m.hold();
    visitors(&m);
    pending.kill().unwrap();
    assert_eq!(pending.wait().unwrap().signal(), Some(9));
    m.ok("recover");
    m.ok("recover");
    fs::remove_file(m.0.join("wake/captured")).unwrap();
    let out = finished(pending);
    assert!(out.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
    assert_eq!(served(&m), 3);
    assert_eq!(m.ok("write"), "3\n");
    assert_eq!(m.ok("suspend"), "sleep 2\n");
}

fn hold_final_check() -> Machine {
    let m = Machine::new();
    // Delay the check after sleep-safety has finished both of its readbacks.
    let mock = m.0.join("mock");
    fs::rename(&mock, m.0.join("inner")).unwrap();
    fs::write(
        &mock,
        r#"#!/bin/sh
set -eu
if [ "$2" = status ] && [ ! -f alarm ]; then
    cat wake/current
    exit
fi
exec ./inner "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(mock, fs::Permissions::from_mode(0o700)).unwrap();
    m
}

#[test]
fn visit_during_final_readback_prevents_stop() {
    let m = hold_final_check();
    let pending = m.hold();
    visitors(&m);
    m.awake(m.release(pending), 3);
    assert_eq!(served(&m), 3);
    assert_eq!(m.ok("suspend"), "sleep 2\n");
}

fn check_live(m: &Machine, latest: i64) {
    assert_eq!(m.read("latest"), latest.to_string());
    let live = m.0.join("live");
    let db = sqlite::open(live.join("home.sqlite")).unwrap();
    let mut rows = db
        .prepare("SELECT seq, file FROM writes ORDER BY seq")
        .unwrap();
    for seq in 1_i64..=latest {
        assert_eq!(rows.next().unwrap(), sqlite::State::Row);
        assert_eq!(rows.read::<i64, _>(0).unwrap(), seq);
        let file = rows.read::<String, _>(1).unwrap();
        assert_eq!(file, format!("attachment-{seq}.txt"));
        assert_eq!(
            fs::read_to_string(live.join(file)).unwrap(),
            format!("Synthetic attachment for write {seq}\n")
        );
    }
    assert_eq!(rows.next().unwrap(), sqlite::State::Done);
    assert!(!live.join(format!("attachment-{}.txt", latest + 1)).exists());
}

fn disconnected() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    writer.into()
}

fn lost_ack(m: &Machine, action: &str, close_stderr: bool) {
    let mut command = m.command(action);
    command.stdout(disconnected());
    if close_stderr {
        command.stderr(disconnected());
    }
    let out = command.output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    if !close_stderr {
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains("committed but unacknowledged"), "{err}");
        assert!(err.contains(action), "{err}");
        assert!(!err.contains("panicked"), "{err}");
    }
}

#[test]
fn disconnected_suspend_preserves_the_stop_and_restorable_snapshot() {
    for close_stderr in [false, true] {
        let m = Machine::new();
        lost_ack(&m, "suspend", close_stderr);
        assert_eq!(m.read("off"), "1");
        check_live(&m, 2);
        fs::remove_dir_all(m.0.join("live")).unwrap();
        m.ok("recover");
        assert_eq!(m.read("off"), "1");
        assert_eq!(m.read("wake/accepts").lines().count(), 1);
        assert!(!m.0.join("cancelled").exists());
        m.ok("resume");
        check_live(&m, 2);
        assert_eq!(m.ok("write"), "3\n");
        assert_eq!(m.ok("suspend"), "sleep 2\n");
    }
}

#[test]
fn disconnected_write_is_included_once_in_the_next_restore() {
    for close_stderr in [false, true] {
        let m = Machine::new();
        lost_ack(&m, "write", close_stderr);
        assert!(!m.0.join("off").exists());
        check_live(&m, 3);
        m.ok("recover");
        check_live(&m, 3);
        assert_eq!(m.ok("suspend"), "sleep 1\n");
        fs::remove_dir_all(m.0.join("live")).unwrap();
        m.ok("resume");
        check_live(&m, 3);
        assert_eq!(m.ok("write"), "4\n");
        check_live(&m, 4);
    }
}

#[test]
fn disconnected_stderr_preserves_renewal_refusal_and_success() {
    let m = Machine::new();
    let run = |action| m.command(action).stderr(disconnected()).output().unwrap();
    assert_eq!(run("tick 30").status.code(), Some(0));
    assert_eq!(m.read("expiry"), "90\n");
    let fault = m.0.join("wake/fail-status");
    fs::write(&fault, "").unwrap();
    let failed = run("suspend");
    assert_eq!(failed.status.code(), Some(1));
    assert!(failed.stdout.is_empty());
    assert_eq!(m.read("cancelled"), "1");
    assert!(!m.0.join("off").exists());
    fs::remove_file(fault).unwrap();
    let stopped = run("suspend");
    assert_eq!(stopped.status.code(), Some(0));
    assert_eq!(stopped.stdout, b"sleep 2\n");
    assert_eq!(run("write").status.code(), Some(1));
    m.ok("resume");
    check_live(&m, 2);
}
