#![cfg(unix)]

use std::{
    env, fs,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::PathBuf,
    process::{self, Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        let root = env::temp_dir().join(format!(
            "deadline {} {}",
            process::id(),
            thread::current().name().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("alarm")).unwrap();
        let executable = root.join("alarm command");
        fs::write(&executable, include_bytes!("alarm.sh")).unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
        Self(root)
    }

    fn alarm(&self, file: &str) -> PathBuf {
        self.0.join("alarm").join(file)
    }

    fn command(&self, args: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_deadline"));
        cmd.arg(self.0.join("state"))
            .arg(self.0.join("alarm command"))
            .arg(self.0.join("alarm"))
            .args(args.split_ascii_whitespace());
        cmd
    }

    fn pause_status(&self, args: &str) -> Child {
        fs::write(self.alarm("hold"), "").unwrap();
        let child = self
            .command(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !self.alarm("captured").exists() {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(10));
        }
        child
    }

    #[track_caller]
    fn expect(&self, args: &str, expected: &str) {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "{args}: {out:?}");
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), expected);
    }

    #[track_caller]
    fn deny(&self, args: &str) {
        denied(self.command(args).output().unwrap());
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[track_caller]
fn denied(out: Output) {
    assert!(matches!(out.status.code(), Some(n) if n != 0), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}

#[test]
fn reschedule_and_cancel_supersede_late_native_replies() {
    let h = Home::new();
    h.expect("begin", "1");
    h.expect("reply 1 200 true 4102444800000 700", "confirmed 1");
    h.expect("check 1 verified", "sleep 1");
    h.expect("begin", "2");
    h.deny("check 1 verified");
    h.expect("begin", "3");
    h.expect("reply 3 200 true 4000000000000 800", "confirmed 3");
    h.deny("reply 2 200 true null 700");
    h.expect("check 3 verified", "sleep 3");
    assert_eq!(
        fs::read_to_string(h.alarm("current")).unwrap(),
        "armed 3 3999999999200\n"
    );

    h.expect("begin", "4");
    h.expect("begin", "5");
    h.expect("reply 5 200 true null 800", "confirmed 5");
    h.deny("reply 4 200 true 4102444800000 700");
    h.deny("retry 3");
    h.deny("check 3 verified");
    h.deny("reply 5 200 true 4102444800000 700");
    h.expect("check 5 verified", "sleep 5");
    assert_eq!(
        fs::read_to_string(h.alarm("current")).unwrap(),
        "cancelled 5\n"
    );
    assert_eq!(
        fs::read_to_string(h.alarm("accepts")).unwrap(),
        "accept 1 4102444800000 700\naccept 3 4000000000000 800\naccept 5 null 800\n"
    );
}

#[test]
fn delayed_confirmation_cannot_overwrite_a_reschedule() {
    let h = Home::new();
    h.expect("begin", "1");
    let old = h.pause_status("reply 1 200 true 4102444800000 700");
    h.expect("begin", "2");
    h.expect("reply 2 200 true 4000000000000 800", "confirmed 2");
    fs::remove_file(h.alarm("captured")).unwrap();
    denied(old.wait_with_output().unwrap());
    h.deny("check 1 verified");
    h.expect("check 2 verified", "sleep 2");
    assert_eq!(
        fs::read_to_string(h.alarm("current")).unwrap(),
        "armed 2 3999999999200\n"
    );
}

#[test]
fn status_captured_before_cancellation_cannot_authorize_sleep() {
    let h = Home::new();
    h.expect("begin", "1");
    h.expect("reply 1 200 true 4102444800000 700", "confirmed 1");
    let old = h.pause_status("check 1 verified");
    h.expect("begin", "2");
    h.expect("reply 2 200 true null 700", "confirmed 2");
    fs::remove_file(h.alarm("captured")).unwrap();
    denied(old.wait_with_output().unwrap());
    h.expect("check 2 verified", "sleep 2");
}

#[test]
fn restart_retries_unacknowledged_handoff_without_a_new_generation() {
    let h = Home::new();
    h.expect("begin", "1");
    let mut adapter = h.pause_status("reply 1 200 true 4102444800000 700");
    adapter.kill().unwrap();
    let crash = adapter.wait_with_output().unwrap();
    fs::remove_file(h.alarm("captured")).unwrap();
    assert_eq!(crash.status.signal(), Some(9));
    assert!(crash.stdout.is_empty());
    h.deny("check 1 verified");
    h.expect("retry", "confirmed 1");
    h.expect("check 1 verified", "sleep 1");
    assert_eq!(
        fs::read_to_string(h.alarm("accepts")).unwrap(),
        "accept 1 4102444800000 700\naccept 1 4102444800000 700\n"
    );
}

#[test]
fn wrong_stale_or_malformed_status_blocks_sleep() {
    let h = Home::new();
    h.expect("begin", "1");
    h.expect("reply 1 200 true 4102444800000 700", "confirmed 1");
    for bad in [
        "armed 1 4102444799301",
        "armed 0 4102444799300",
        "cancelled 1",
        "armed 1 4102444799300 extra",
        "armed 1 4102444799300\ncancelled 1",
        "armed 1 +4102444799300",
        "armed 1 18446744073709551616",
        "",
    ] {
        fs::write(h.alarm("override"), bad).unwrap();
        h.deny("check 1 verified");
    }
    h.expect("begin", "2");
    fs::write(h.alarm("override"), "cancelled 1").unwrap();
    h.deny("reply 2 200 true null 700");
    fs::remove_file(h.alarm("override")).unwrap();
    h.deny("check 2 verified");
    h.expect("retry 2", "confirmed 2");
    fs::write(h.alarm("override"), "cancelled 1").unwrap();
    h.deny("check 2 verified");
}

#[test]
fn command_failure_keeps_handoff_pending() {
    let h = Home::new();
    h.expect("begin", "1");
    fs::write(h.alarm("fail-accept"), "").unwrap();
    h.deny("reply 1 200 true null 700");
    fs::remove_file(h.alarm("fail-accept")).unwrap();
    fs::write(h.alarm("fail-status"), "").unwrap();
    h.deny("retry 1");
    fs::remove_file(h.alarm("fail-status")).unwrap();
    h.deny("check 1 verified");
    h.expect("retry 1", "confirmed 1");
    h.deny("check 1 failed");
    h.expect("check 1 verified", "sleep 1");
}

#[test]
fn no_consent_or_invalid_deadline_never_touches_alarm() {
    let h = Home::new();
    for (i, response) in [
        "409 true null",
        "200 false null",
        "200 true -1",
        "200 true 18446744073709551616",
    ]
    .iter()
    .enumerate()
    {
        let g = i + 1;
        h.expect("begin", &g.to_string());
        h.deny(&format!("reply {g} {response} 700"));
        h.deny(&format!("check {g} verified"));
    }
    assert!(!h.alarm("accepts").exists());
}

#[test]
fn wake_time_saturates_at_zero_and_prevents_sleep() {
    let h = Home::new();
    h.expect("begin", "1");
    h.expect("reply 1 200 true 5 700", "confirmed 1");
    assert_eq!(
        fs::read_to_string(h.alarm("current")).unwrap(),
        "armed 1 0\n"
    );
    h.deny("check 1 verified");
}

#[test]
fn disconnected_controller_cannot_receive_sleep_permission() {
    let h = Home::new();
    h.expect("begin", "1");
    h.expect("reply 1 200 true null 700", "confirmed 1");
    let mut child = h.pause_status("check 1 verified");
    drop(child.stdout.take());
    fs::remove_file(h.alarm("captured")).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
}
