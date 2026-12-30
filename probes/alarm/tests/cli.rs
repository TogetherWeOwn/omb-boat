use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("alarm-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let wake = dir.join("wake");
        fs::write(
            &wake,
            r#"#!/bin/sh
set -eu
echo "$1" >> calls
if test -f interrupt; then kill -KILL "$PPID"; exit 1; fi
if test -f refuse; then exit 1; fi
if mkdir "$1" 2>/dev/null; then
    echo "$1" >> effects
else
    test -d "$1"
fi
if test -f crash; then kill -KILL "$PPID"; fi
"#,
        )
        .unwrap();
        fs::set_permissions(wake, fs::Permissions::from_mode(0o700)).unwrap();
        Self(dir)
    }

    fn command(&self, args: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_alarm"));
        cmd.current_dir(&self.0)
            .arg(".")
            .args(args.split_whitespace());
        cmd
    }

    fn run(&self, args: &str) -> Output {
        self.command(args).output().unwrap()
    }

    fn check(&self, args: &str, expected: &str) {
        let out = self.run(args);
        assert!(out.status.success(), "{args} {out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            expected,
            "{args}"
        );
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.join("calls")).unwrap()
    }
}

#[test]
fn latest_acceptance_moves_wake_in_both_directions() {
    let h = Home::new();
    h.check("status", "empty");
    h.check("accept 1 50 10", "armed 1 40");
    h.check("accept 2 100 10", "armed 2 90");
    h.check("due 1 40 40 ./wake", "stale");
    h.check("accept 3 80 10", "armed 3 70");
    h.check("accept 4 80 10", "armed 4 70");
    for args in ["accept 3 80 10", "accept 4 100 10", "accept 5 unknown 10"] {
        assert!(!h.run(args).status.success());
    }
    h.check("status", "armed 4 70");
    h.check("due 3 70 100 ./wake", "stale");
    h.check("due 4 69 100 ./wake", "stale");
    h.check("due 4 70 69 ./wake", "early");
    assert!(!h.0.join("calls").exists());
    h.check("due 4 70 70 ./wake", "delivered 4 70");
    h.check("accept 4 80 10", "delivered 4 70");
    h.check("due 4 70 100 ./wake", "delivered 4 70");
    assert_eq!(h.calls(), "alarm-4-70\n");
    assert!(h.0.join("alarm-4-70").is_dir());
}

#[test]
fn null_survives_restart_and_fences_old_acceptances() {
    let h = Home::new();
    h.check("accept 7 3 7", "armed 7 0");
    h.check("accept 8 null 7", "cancelled 8");
    h.check("accept 8 null 7", "cancelled 8");
    assert!(!h.run("accept 7 3 7").status.success());
    h.check("due 7 0 20 ./wake", "stale");
    h.check("status", "cancelled 8");
    assert!(!h.0.join("calls").exists());
    h.check("accept 9 3 7", "armed 9 0");
    h.check("due 9 0 20 ./wake", "delivered 9 0");
}

#[test]
fn concurrent_processes_share_one_claim() {
    let h = Home::new();
    h.check("accept 1 100 7", "armed 1 93");
    let children: Vec<_> = (0..12)
        .map(|_| {
            h.command("due 1 93 93 ./wake")
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    h.check("status", "delivered 1 93");
    assert_eq!(h.calls(), "alarm-1-93\n");
}

#[test]
fn lost_ack_retries_the_same_effect_after_restart() {
    let h = Home::new();
    h.check("accept 1 100 7", "armed 1 93");
    fs::write(h.0.join("crash"), "").unwrap();
    assert_eq!(h.run("due 1 93 93 ./wake").status.signal(), Some(9));
    assert!(h.0.join("alarm-1-93").is_dir());
    fs::remove_file(h.0.join("crash")).unwrap();
    h.check("status", "retry 1 93 1 1093");
    h.check("due 1 93 1092 ./wake", "early");
    h.check("due 1 93 1093 ./wake", "delivered 1 93");
    h.check("due 1 93 9999 ./wake", "delivered 1 93");
    assert_eq!(h.calls(), "alarm-1-93\nalarm-1-93\n");
    assert_eq!(
        fs::read_to_string(h.0.join("effects")).unwrap(),
        "alarm-1-93\n"
    );
}

#[test]
fn failed_attempts_are_bounded_across_processes() {
    let h = Home::new();
    fs::write(h.0.join("refuse"), "").unwrap();
    h.check("accept 1 100 7", "armed 1 93");
    assert!(!h.run("due 1 93 93 ./wake").status.success());
    h.check("accept 1 100 7", "retry 1 93 1 1093");
    h.check("due 1 93 94 ./wake", "early");
    assert!(!h.run("due 1 93 1093 ./wake").status.success());
    h.check("status", "retry 1 93 2 3093");
    assert!(!h.run("due 1 93 3093 ./wake").status.success());
    h.check("status", "exhausted 1 93");
    fs::remove_file(h.0.join("refuse")).unwrap();
    assert!(!h.run("due 1 93 9999 ./wake").status.success());
    assert_eq!(h.calls(), "alarm-1-93\n".repeat(3));
    assert!(!h.0.join("alarm-1-93").exists());
    h.check("accept 2 100 7", "armed 2 93");
    h.check("due 2 93 9999 ./wake", "delivered 2 93");
}

#[test]
fn cancellation_supersedes_a_pending_retry() {
    let h = Home::new();
    h.check("accept 7 100 7", "armed 7 93");
    assert!(!h.run("due 7 93 93 ./missing").status.success());
    h.check("status", "retry 7 93 1 1093");
    h.check("accept 8 null 7", "cancelled 8");
    h.check("due 7 93 1093 ./wake", "stale");
    assert!(!h.0.join("calls").exists());
}

#[test]
fn damaged_record_cannot_authorize_a_wake_or_reset_generation() {
    let h = Home::new();
    h.check("accept 7 100 7", "armed 7 93");
    fs::write(h.0.join("alarm"), "armed 7 93").unwrap();
    for args in ["status", "due 7 93 93 ./wake", "accept 1 100 7"] {
        assert!(!h.run(args).status.success());
    }
    assert!(!h.0.join("calls").exists());
}

#[test]
fn concurrent_acceptances_keep_the_highest_generation() {
    let h = Home::new();
    let children: Vec<_> = (1..=12)
        .rev()
        .map(|g| {
            h.command(&format!("accept {g} {g} 0"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for (i, mut child) in children.into_iter().enumerate() {
        let status = child.wait().unwrap();
        if i == 0 {
            assert!(status.success());
        }
    }
    h.check("status", "armed 12 12");
}

#[test]
fn interrupted_claim_releases_lock_and_recovers_before_effect() {
    let h = Home::new();
    h.check("accept 1 100 7", "armed 1 93");
    fs::write(h.0.join("interrupt"), "").unwrap();
    assert_eq!(h.run("due 1 93 93 ./wake").status.signal(), Some(9));
    assert!(!h.0.join("alarm-1-93").exists());
    fs::remove_file(h.0.join("interrupt")).unwrap();
    h.check("status", "retry 1 93 1 1093");
    h.check("due 1 93 1093 ./wake", "delivered 1 93");
    assert!(h.0.join("alarm-1-93").is_dir());
}

fn refusing_alarm(attempt: usize) -> Home {
    let h = Home::new();
    h.check("accept 31 200 50", "armed 31 150");
    fs::write(h.0.join("refuse"), "").unwrap();
    if attempt == 2 {
        assert!(!h.run("due 31 150 150 ./wake").status.success());
        h.check("status", "retry 31 150 1 1150");
    }
    h
}

#[test]
fn retry_overflow_exhausts_before_replay() {
    for (attempt, delay) in [(1, 1000), (2, 2000)] {
        for now in [u64::MAX, u64::MAX - delay + 1] {
            let h = refusing_alarm(attempt);
            let due = format!("due 31 150 {now} ./wake");
            assert!(!h.run(&due).status.success());
            fs::remove_file(h.0.join("refuse")).unwrap();
            assert!(!h.run(&due).status.success());
            h.check("status", "exhausted 31 150");
            h.check("accept 31 200 50", "exhausted 31 150");
            assert!(!h
                .run(&format!("due 31 150 {} ./wake", u64::MAX))
                .status
                .success());
            assert_eq!(h.calls(), "alarm-31-150\n".repeat(attempt));
        }
    }
}

#[test]
fn representable_retries_wait_the_full_delay() {
    for (attempt, delay) in [(1, 1000), (2, 2000)] {
        for after in [u64::MAX - 1, u64::MAX] {
            let h = refusing_alarm(attempt);
            let now = after - delay;
            assert!(!h.run(&format!("due 31 150 {now} ./wake")).status.success());
            h.check("status", &format!("retry 31 150 {attempt} {after}"));
            fs::remove_file(h.0.join("refuse")).unwrap();
            h.check(&format!("due 31 150 {} ./wake", after - 1), "early");
            let due = format!("due 31 150 {after} ./wake");
            h.check(&due, "delivered 31 150");
            h.check(&due, "delivered 31 150");
            assert_eq!(h.calls(), "alarm-31-150\n".repeat(attempt + 1));
        }
    }
}

#[test]
fn interrupted_wake_at_max_cannot_be_reclaimed() {
    let h = Home::new();
    h.check("accept 31 200 50", "armed 31 150");
    let due = format!("due 31 150 {} ./wake", u64::MAX);
    fs::write(h.0.join("interrupt"), "").unwrap();
    assert_eq!(h.run(&due).status.signal(), Some(9));
    h.check("status", "exhausted 31 150");
    fs::remove_file(h.0.join("interrupt")).unwrap();
    assert!(!h.run(&due).status.success());
    assert_eq!(h.calls(), "alarm-31-150\n");
    h.check("accept 32 200 50", "armed 32 150");
    h.check(
        &format!("due 32 150 {} ./wake", u64::MAX),
        "delivered 32 150",
    );
    h.check("status", "delivered 32 150");
}

fn interrupted_three_times(last: u64) -> Home {
    let h = Home::new();
    h.check("accept 1 93 0", "armed 1 93");
    fs::write(h.0.join("interrupt"), "").unwrap();
    for now in [93, 1093, last] {
        assert_eq!(
            h.run(&format!("due 1 93 {now} ./wake")).status.signal(),
            Some(9)
        );
    }
    fs::remove_file(h.0.join("interrupt")).unwrap();
    h.check("status", "exhausted 1 93");
    h
}

#[test]
fn recovery_waits_across_restarts_and_deduplicates_a_lost_ack() {
    let h = interrupted_three_times(3093);
    h.check("accept 1 93 0", "exhausted 1 93");
    h.check("recover 1 93 7092 ./wake", "early");
    assert_eq!(h.calls().lines().count(), 3);
    fs::write(h.0.join("crash"), "").unwrap();
    assert_eq!(h.run("recover 1 93 7093 ./wake").status.signal(), Some(9));
    fs::remove_file(h.0.join("crash")).unwrap();
    h.check("recover 1 93 15092 ./wake", "early");
    assert_eq!(h.calls().lines().count(), 4);
    h.check("recover 1 93 15093 ./wake", "delivered 1 93");
    h.check("status", "delivered 1 93");
    assert_eq!(h.calls(), "alarm-1-93\n".repeat(5));
    assert_eq!(
        fs::read_to_string(h.0.join("effects")).unwrap(),
        "alarm-1-93\n"
    );
}

#[test]
fn recovery_rechecks_cancellation_and_later_replacement() {
    for (deadline, receipt) in [("null", "cancelled 2"), ("9000", "armed 2 9000")] {
        let h = interrupted_three_times(3093);
        h.check(&format!("accept 2 {deadline} 0"), receipt);
        h.check("recover 1 93 7093 ./wake", "stale");
        h.check("status", receipt);
        assert_eq!(h.calls().lines().count(), 3);
        if deadline == "9000" {
            h.check("due 2 9000 8999 ./wake", "early");
            h.check("due 2 9000 9000 ./wake", "delivered 2 9000");
        }
    }
}

#[test]
fn recovery_accepts_max_but_never_wraps() {
    let max = u64::MAX;
    let cmd = format!("recover 1 93 {max} ./wake");
    let h = interrupted_three_times(max - 4000);
    h.check(&format!("recover 1 93 {} ./wake", max - 1), "early");
    h.check(&cmd, "delivered 1 93");
    let overflow = interrupted_three_times(max - 3999);
    assert!(!overflow.run(&cmd).status.success());
    assert_eq!(overflow.calls().lines().count(), 3);
}

#[test]
fn recovery_backoff_caps_at_64_seconds() {
    let h = interrupted_three_times(3093);
    fs::write(h.0.join("refuse"), "").unwrap();
    let mut now = 3093;
    for delay in [4000, 8000, 16000, 32000, 64000, 64000] {
        now += delay;
        h.check(&format!("recover 1 93 {} ./wake", now - 1), "early");
        assert!(!h
            .run(&format!("recover 1 93 {now} ./wake"))
            .status
            .success());
    }
    assert_eq!(h.calls(), "alarm-1-93\n".repeat(9));
}
