use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{self, Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

const KEY: &str = "alarm-7-1700000000000";
const NEXT: &str = "alarm-8-1700000000000";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        Self::named("home")
    }

    fn named(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "receiver-{}-{}-{name}",
            process::id(),
            std::thread::current().name().unwrap()
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        DirBuilder::new()
            .mode(0o700)
            .create(path.join("queue"))
            .unwrap();
        Self(path)
    }

    fn receiver(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_receiver"));
        cmd.current_dir(&self.0)
            .env("WAKE_HOME", self.0.join("queue"));
        cmd
    }

    fn send(&self, key: &str) {
        assert!(self.receiver().arg(key).status().unwrap().success());
    }

    fn drain(&self) -> Command {
        let mut cmd = self.receiver();
        cmd.args([
            "drain",
            "/bin/sh",
            "-ec",
            r#"
            test "$#" -eq 1 && test "$1" = 'fixed * argument' || exit 3
            mkdir active || exit 4
            trap 'rmdir active' EXIT
            echo "$WAKE_KEY" >> attempts
            if test -f fail; then exit 5; fi
            if mkdir "effect-$WAKE_KEY" 2>/dev/null; then
                echo "$WAKE_KEY" >> effects
            fi
            n=0
            while test -f hold; do
                n=$((n+1))
                test "$n" -lt 1000 || exit 6
                sleep 0.01
            done
        "#,
            "fake",
            "fixed * argument",
        ]);
        cmd
    }

    fn lines(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.0.join(name))
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }

    fn wait_for(&self, name: &str) {
        let start = Instant::now();
        while !self.0.join(name).exists() {
            assert!(start.elapsed() < Duration::from_secs(5));
            sleep(Duration::from_millis(10));
        }
    }

    fn hold(&self) -> Child {
        self.send(KEY);
        fs::write(self.0.join("hold"), "").unwrap();
        let child = self.drain().spawn().unwrap();
        self.wait_for("effects");
        child
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn rejected(command: &mut Command) {
    assert!(!command.output().unwrap().status.success(), "{command:?}");
}

#[test]
fn rejects_malformed_input_and_unsafe_configuration() {
    let f = Fixture::new();
    for key in [
        "",
        "alarm-1",
        "alarm-01-2",
        "alarm-1-02",
        "alarm-+1-2",
        "alarm-1--2",
        "alarm-1-2\n",
        "alarm-1-2/..",
        "alarm-1-2-3",
        "alarm-18446744073709551616-2",
        "alarm-0-18446744073709551616",
    ] {
        rejected(f.receiver().arg(key));
    }
    rejected(f.receiver().args([KEY, NEXT]));
    rejected(f.receiver().arg(KEY).env_remove("WAKE_HOME"));
    rejected(f.receiver().arg(KEY).env("WAKE_HOME", "queue"));
    fs::set_permissions(f.0.join("queue"), Permissions::from_mode(0o755)).unwrap();
    rejected(f.receiver().arg(KEY));
    fs::set_permissions(f.0.join("queue"), Permissions::from_mode(0o700)).unwrap();
    f.send("alarm-0-18446744073709551615");
    rejected(f.receiver().args(["drain", "true"]));
    assert!(f.drain().status().unwrap().success());
    assert_eq!(f.lines("attempts"), ["alarm-0-18446744073709551615"]);
}

#[test]
fn concurrent_senders_and_stale_replay() {
    let f = Fixture::new();
    let mut senders: Vec<_> = (0..16)
        .map(|_| f.receiver().arg(KEY).spawn().unwrap())
        .collect();
    for child in &mut senders {
        assert!(child.wait().unwrap().success());
    }
    assert!(f.drain().status().unwrap().success());
    f.send(NEXT);
    assert!(f.drain().status().unwrap().success());
    f.send(KEY);
    assert!(f.drain().status().unwrap().success());
    assert_eq!(f.lines("attempts"), [KEY, NEXT]);
}

#[test]
fn failed_controller_leaves_work_pending() {
    let f = Fixture::new();
    f.send(KEY);
    fs::write(f.0.join("fail"), "").unwrap();
    assert!(!f.drain().output().unwrap().status.success());
    fs::remove_file(f.0.join("fail")).unwrap();
    assert!(f.drain().status().unwrap().success());
    assert_eq!(f.lines("attempts"), [KEY, KEY]);
    assert_eq!(f.lines("effects"), [KEY]);
}

#[test]
fn slow_controller_does_not_block_acknowledgement() {
    let f = Fixture::new();
    let mut first = f.hold();
    let start = Instant::now();
    f.send(KEY);
    f.send(NEXT);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(first.try_wait().unwrap().is_none());
    let mut second = f.drain().spawn().unwrap();
    sleep(Duration::from_millis(100));
    assert!(second.try_wait().unwrap().is_none());
    fs::remove_file(f.0.join("hold")).unwrap();
    assert!(first.wait().unwrap().success());
    assert!(second.wait().unwrap().success());
    assert_eq!(f.lines("attempts"), [KEY, NEXT]);
}

#[test]
fn retry_reconciles_an_effect_after_drain_crash() {
    let f = Fixture::new();
    let mut first = f.hold();
    first.kill().unwrap();
    first.wait().unwrap();
    let mut retry = f.drain().spawn().unwrap();
    sleep(Duration::from_millis(100));
    assert!(retry.try_wait().unwrap().is_none());
    fs::remove_file(f.0.join("hold")).unwrap();
    assert!(retry.wait().unwrap().success());
    f.send(KEY);
    assert!(f.drain().status().unwrap().success());
    assert_eq!(f.lines("attempts"), [KEY, KEY]);
    assert_eq!(f.lines("effects"), [KEY]);
}

#[test]
fn separate_homes_drain_independently_and_use_both_key_fields() {
    let a = Fixture::new();
    let b = Fixture::named("other");
    let mut slow = a.hold();
    b.send(KEY);
    assert!(b.drain().status().unwrap().success());
    let later = "alarm-7-1700000000001";
    b.send(later);
    assert!(b.drain().status().unwrap().success());
    assert_eq!(b.lines("effects"), [KEY, later]);
    assert!(slow.try_wait().unwrap().is_none());
    fs::remove_file(a.0.join("hold")).unwrap();
    assert!(slow.wait().unwrap().success());
    assert_eq!(a.lines("effects"), [KEY]);
}

#[test]
fn sender_crash_after_enqueue_before_recording_success() {
    let f = Fixture::new();
    let mut sender = Command::new("/bin/sh")
        .current_dir(&f.0)
        .env("WAKE_HOME", f.0.join("queue"))
        .args([
            "-ec",
            r#""$1" "$2" && touch acknowledged && exec sleep 10"#,
            "sender",
            env!("CARGO_BIN_EXE_receiver"),
            KEY,
        ])
        .spawn()
        .unwrap();
    f.wait_for("acknowledged");
    sender.kill().unwrap();
    assert!(!sender.wait().unwrap().success());
    f.send(KEY);
    assert!(f.drain().status().unwrap().success());
    assert_eq!(f.lines("attempts"), [KEY]);
}
