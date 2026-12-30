use sleep::Coordinator;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

// Each adapter has its own executable name. The log records the actual argv.
const FAKE: &str = r#"#!/bin/sh
set -eu
cd "${0%/*}"
role=${0##*/}
echo "$role $*" >> calls
if test -f "$1.interrupt" && test "$PPID" = "$(/bin/cat interrupt)"; then
    kill -KILL "$PPID"
    exit 1
fi
if test -f "$1.reply"; then
    /bin/cat "$1.reply"
    test ! -f "$1.fail"
    exit
fi
case "$role/$1" in
    native/prepare)
        echo "$2 20 100" > grant
        echo "accepted $2 20 100" ;;
    backup/backup)
        echo "$2 $3" > "snapshot-$2"
        /bin/sync "snapshot-$2"
        echo "durable $2 $3 snapshot-$2" ;;
    alarm/arm)
        echo "$2 $3 $4" > wake
        /bin/sync wake
        echo "confirmed $(/bin/cat wake)" ;;
    native/commit)
        if test "$(/bin/cat grant)" = "$2 $3 $4" &&
           test "$(/bin/cat "$5")" = "$2 $4"; then
            echo "committed $2"
        else
            echo "refused $2"
        fi ;;
    native/cancel) echo "cancelled $2" ;;
    native/inspect) echo "off $2" ;;
    native/resume) echo "resumed $2" ;;
    *) exit 2 ;;
esac
"#;

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sleep probe {}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for name in ["native", "backup", "alarm"] {
            let path = dir.join(name);
            fs::write(&path, FAKE).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self(dir)
    }

    fn open(&self) -> Coordinator {
        Coordinator::open(
            &self.0,
            &self.0.join("native"),
            &self.0.join("backup"),
            &self.0.join("alarm"),
            10,
        )
        .unwrap()
    }

    fn set(&self, file: &str, data: &str) {
        fs::write(self.0.join(file), data).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.0.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn start(&self, steps: usize) -> Coordinator {
        let mut c = self.open();
        c.report(true, Some(50), 0).unwrap();
        advance(&mut c, steps, 0);
        c
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn advance(c: &mut Coordinator, steps: usize, now: u64) {
    for _ in 0..steps {
        c.step(now).unwrap();
    }
}

#[test]
fn fresh_consent_replaces_report_and_binds_receipts_to_commit() {
    let home = Home::new();
    let mut c = home.open();
    c.report(false, None, 0).unwrap();
    advance(&mut c, 5, 0);
    assert!(home.calls().is_empty());
    c.report(true, Some(50), 0).unwrap();
    advance(&mut c, 5, 1);
    assert_eq!(
        home.calls(),
        [
            "native prepare 1",
            "backup backup 1 100",
            "alarm arm 1 100 90",
            "native commit 1 20 100 snapshot-1",
            "native inspect 1",
        ]
    );
}

#[test]
fn removed_deadline_skips_alarm_and_ignores_firing() {
    let home = Home::new();
    home.set("prepare.reply", "accepted 1 20 -\n");
    home.set("grant", "1 20 -\n");
    let mut c = home.start(4);
    c.fire(1, 40, 50).unwrap();
    c.step(50).unwrap();
    assert_eq!(
        home.calls(),
        [
            "native prepare 1",
            "backup backup 1 -",
            "native commit 1 20 - snapshot-1",
            "native inspect 1",
        ]
    );
    c.visit("a").unwrap();
    c.step(51).unwrap();
    assert_eq!(c.served(), ["a"]);
}

#[test]
fn rejected_or_ambiguous_evidence_cancels_without_commit() {
    for (stage, reply, prior) in [
        ("prepare", "busy 1\n", 0),
        ("prepare", "unknown 1\n", 0),
        ("prepare", "accepted 0 20 100\n", 0),
        ("prepare", "", 0),
        ("prepare", "accepted 1 20 100\nrefused 1\n", 0),
        ("backup", "durable 0 100 old\n", 1),
        ("backup", "durable 1 50 old\n", 1),
        ("backup", "durable 1 100 \n", 1),
        ("backup", "pending 1 100 abc\n", 1),
        ("arm", "confirmed 0 100 90\n", 2),
        ("arm", "confirmed 1 50 90\n", 2),
        ("arm", "confirmed 1 100 91\n", 2),
        ("arm", "confirmed 1 100 90 extra\n", 2),
    ] {
        let home = Home::new();
        home.set(&format!("{stage}.reply"), reply);
        let mut c = home.start(prior);
        assert!(c.step(0).is_err(), "{reply:?}");
        advance(&mut c, 4, 0);
        assert_eq!(home.calls().last().unwrap(), "native cancel 1");
        assert_eq!(home.calls().len(), prior + 2);
    }
}

#[test]
fn nonzero_exit_overrides_a_valid_reply() {
    let home = Home::new();
    home.set("arm.reply", "confirmed 1 100 90\n");
    home.set("arm.fail", "");
    let mut c = home.start(2);
    assert!(c.step(0).is_err());
    c.step(0).unwrap();
    assert_eq!(home.calls()[3], "native cancel 1");
}

#[test]
fn expired_consent_and_due_wake_cannot_commit() {
    for (steps, now, deadline) in [
        (1, 20, 100),
        (2, 20, 100),
        (3, 20, 100),
        (3, 9, 19),
        (0, 0, 5),
    ] {
        let home = Home::new();
        home.set("prepare.reply", &format!("accepted 1 20 {deadline}\n"));
        let mut c = home.start(steps);
        for _ in 0..5 {
            let _ = c.step(now);
        }
        assert!(!home.calls().iter().any(|s| s.contains("commit")));
        assert_eq!(home.calls().last().unwrap(), "native cancel 1");
    }
}

#[test]
fn native_change_after_confirmation_refuses_commit() {
    let home = Home::new();
    let mut c = home.start(3);
    home.set("grant", "1 20 101\n");
    assert!(c.step(1).is_err());
    assert!(c.needs_step());
    c.step(1).unwrap();
    assert!(!c.needs_step());
    assert_eq!(home.calls()[4], "native cancel 1");
    c.visit("a").unwrap();
    assert_eq!(c.served(), ["a"]);
}

#[test]
fn visits_before_dispatch_cancel_even_after_confirmation() {
    for steps in 1..=3 {
        let home = Home::new();
        let mut c = home.start(steps);
        c.visit("a").unwrap();
        advance(&mut c, 4, 0);
        assert_eq!(home.calls()[steps], "native cancel 1");
        assert_eq!(home.calls().len(), steps + 1);
        assert_eq!(c.served(), ["a"]);
    }
}

#[test]
fn alarm_and_two_visits_share_one_resume_in_any_order() {
    for order in ["ab!", "a!b", "!ab", "!ba", "b!a", "ba!"] {
        let home = Home::new();
        let mut c = home.start(5);
        for event in order.chars() {
            if event == '!' {
                c.fire(1, 90, 90).unwrap();
            } else {
                c.visit(&event.to_string()).unwrap();
            }
        }
        assert!(c.served().is_empty());
        advance(&mut c, 3, 90);
        let mut served = c.served().to_vec();
        served.sort();
        assert_eq!(served, ["a", "b"]);
        assert_eq!(&home.calls()[5..], ["native resume 1"]);
    }
}

#[test]
fn early_wrong_and_old_alarms_are_inert_across_generations() {
    let home = Home::new();
    let mut c = home.start(5);
    c.visit("a").unwrap();
    c.step(1).unwrap();
    drop(c);
    let mut c = home.open();
    c.report(true, None, 2).unwrap();
    advance(&mut c, 5, 2);
    c.fire(2, 90, 89).unwrap();
    c.fire(2, 89, 90).unwrap();
    c.fire(1, 90, 90).unwrap();
    c.step(90).unwrap();
    assert_eq!(home.calls().last().unwrap(), "native inspect 2");
    c.fire(2, 90, 90).unwrap();
    c.fire(2, 90, 90).unwrap();
    advance(&mut c, 2, 90);
    assert_eq!(&home.calls()[11..], ["native resume 2"]);
}

#[test]
fn restart_cancels_incomplete_prepare_and_never_reuses_generation() {
    for steps in 1..=3 {
        let home = Home::new();
        drop(home.start(steps));
        let mut c = home.open();
        advance(&mut c, 5, 1);
        assert_eq!(&home.calls()[steps..], ["native cancel 1"]);
        c.report(true, None, 2).unwrap();
        c.step(2).unwrap();
        assert_eq!(home.calls().last().unwrap(), "native prepare 2");
    }
}

#[test]
fn pending_stop_queues_visits_across_restarts_until_final_observation() {
    for outcome in ["running", "off"] {
        let home = Home::new();
        let mut c = home.start(4);
        c.visit("a").unwrap();
        drop(c);
        home.set("inspect.reply", "pending 1\n");
        let mut c = home.open();
        c.step(1).unwrap();
        c.visit("b").unwrap();
        c.report(true, None, 2).unwrap();
        assert!(c.served().is_empty());
        drop(c);
        home.set("inspect.reply", &format!("{outcome} 1\n"));
        let mut c = home.open();
        c.step(3).unwrap();
        if outcome == "off" {
            assert!(c.served().is_empty());
            c.step(4).unwrap();
        }
        assert_eq!(c.served(), ["a", "b"]);
        assert_eq!(home.calls().len(), if outcome == "off" { 7 } else { 6 });
    }
}

#[test]
fn alarm_while_pending_survives_restart_without_visitors() {
    let home = Home::new();
    drop(home.start(4));
    home.set("inspect.reply", "pending 1\n");
    let mut c = home.open();
    c.step(90).unwrap();
    c.fire(1, 90, 90).unwrap();
    drop(c);
    home.set("inspect.reply", "off 1\n");
    let mut c = home.open();
    c.step(90).unwrap();
    c.fire(1, 90, 90).unwrap();
    advance(&mut c, 2, 90);
    assert_eq!(
        &home.calls()[4..],
        ["native inspect 1", "native inspect 1", "native resume 1"]
    );
}

#[test]
fn ambiguous_commit_is_inspected_and_reversed_never_repeated() {
    let home = Home::new();
    home.set("commit.reply", "committed 0\n");
    let mut c = home.start(3);
    assert!(c.step(1).is_err());
    drop(c);
    let mut c = home.open();
    advance(&mut c, 3, 2);
    assert_eq!(&home.calls()[4..], ["native inspect 1", "native resume 1"]);
}

#[test]
fn rejects_relative_commands_and_competing_owners() {
    let home = Home::new();
    let path = home.0.join("native");
    assert!(Coordinator::open(&home.0, &path, Path::new("backup"), &path, 10).is_err());
    let _owner = home.open();
    assert!(Coordinator::open(&home.0, &path, &path, &path, 10).is_err());
}

#[test]
fn crash_during_dispatch_recovers_without_replay() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    if let Some(dir) = std::env::var_os("SLEEP_TEST_CHILD_DIR") {
        let home = std::mem::ManuallyDrop::new(Home(dir.into()));
        home.set("interrupt", &std::process::id().to_string());
        home.start(4);
        panic!("fake missed dispatch");
    }

    for (stage, recovery) in [
        ("backup", vec!["native cancel 1"]),
        ("commit", vec!["native inspect 1", "native resume 1"]),
    ] {
        let home = Home::new();
        home.set(&format!("{stage}.interrupt"), "");
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_during_dispatch_recovers_without_replay"])
            .env("SLEEP_TEST_CHILD_DIR", &home.0)
            .output()
            .unwrap();
        assert_eq!(output.status.signal(), Some(9), "{output:?}");
        let dispatched = home.calls().len();
        let mut c = home.open();
        advance(&mut c, 4, 1);
        assert_eq!(&home.calls()[dispatched..], recovery);
    }
}

#[test]
fn uncertain_running_commit_preserves_visits_through_cancel_restart() {
    let home = Home::new();
    home.set("commit.reply", "");
    home.set("inspect.reply", "running 1\n");
    let mut c = home.start(3);
    assert!(c.step(1).is_err());
    c.visit("a").unwrap();
    c.step(2).unwrap();
    drop(c);
    let mut c = home.open();
    c.step(3).unwrap();
    assert_eq!(home.calls().last().unwrap(), "native cancel 1");
    assert_eq!(c.served(), ["a"]);
}

#[test]
fn superseded_grant_stays_cancelled_even_if_cancel_fails() {
    for eligible in [false, true] {
        let home = Home::new();
        let mut c = home.start(3);
        c.report(eligible, Some(99), 1).unwrap();
        home.set("cancel.reply", "cancelled 0\n");
        assert!(c.step(2).is_err());
        drop(c);
        home.set("cancel.reply", "cancelled 1\n");
        let mut c = home.open();
        c.report(true, None, 3).unwrap();
        advance(&mut c, 3, 3);
        assert_eq!(&home.calls()[3..], ["native cancel 1", "native cancel 1"]);
    }
}

#[test]
fn lost_resume_reply_requires_inspection_before_serving() {
    let home = Home::new();
    let mut c = home.start(5);
    c.visit("a").unwrap();
    home.set("resume.reply", "");
    assert!(c.step(1).is_err());
    assert!(c.served().is_empty());
    drop(c);
    home.set("inspect.reply", "running 1\n");
    let mut c = home.open();
    c.visit("b").unwrap();
    assert!(c.served().is_empty());
    c.step(2).unwrap();
    assert_eq!(c.served(), ["a", "b"]);
    assert_eq!(&home.calls()[5..], ["native resume 1", "native inspect 1"]);
}

#[test]
fn ambiguous_inspection_keeps_the_wake_request_on_restart() {
    let home = Home::new();
    let mut c = home.start(4);
    home.set("inspect.reply", "off 0\n");
    assert!(c.step(1).is_err());
    drop(c);
    home.set("inspect.reply", "off 1\n");
    let mut c = home.open();
    advance(&mut c, 2, 2);
    assert_eq!(
        &home.calls()[4..],
        ["native inspect 1", "native inspect 1", "native resume 1"]
    );
}

#[test]
fn clock_regression_invalidates_the_grant() {
    let home = Home::new();
    let mut c = home.start(2);
    c.step(10).unwrap();
    assert!(c.step(9).is_err());
    c.step(10).unwrap();
    assert_eq!(&home.calls()[3..], ["native cancel 1"]);
}
