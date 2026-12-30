use std::fs::{self, File, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TIMER: &str = env!("CARGO_BIN_EXE_timer");

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

struct Fixture {
    dir: PathBuf,
    timer: Child,
}

impl Fixture {
    fn start(record: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "timer {} {}",
            std::process::id(),
            std::thread::current().name().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        for (name, body) in [
            ("alarm", include_str!("alarm.sh")),
            (
                "wake",
                "#!/bin/sh\nif test -f slow; then sleep 5; fi\necho \"$@\" >> wakes\n",
            ),
        ] {
            fs::write(dir.join(name), body).unwrap();
            fs::set_permissions(dir.join(name), Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(dir.join("record"), record).unwrap();
        let timer = Self::spawn(&dir);
        Self { dir, timer }
    }

    fn spawn(dir: &std::path::Path) -> Child {
        Command::new(TIMER)
            .arg(dir.join("alarm"))
            .arg(dir)
            .arg(dir.join("wake"))
            .stderr(File::create(dir.join("errors")).unwrap())
            .spawn()
            .unwrap()
    }

    fn replace(&self, record: &str) {
        fs::write(self.dir.join("new"), record).unwrap();
        fs::rename(self.dir.join("new"), self.dir.join("record")).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.dir.join(file)).unwrap_or_default()
    }

    fn wait(&self, file: &str, needle: &str) {
        let start = Instant::now();
        while !self.read(file).contains(needle) {
            assert!(
                start.elapsed() < Duration::from_secs(11),
                "missing {needle} in {file}, errors {}",
                self.read("errors")
            );
            sleep(Duration::from_millis(20));
        }
    }

    fn check_wake(&self, generation: u64, at: u64, earliest: u64) {
        self.wait("wakes", "\n");
        let wake = self.read("wakes");
        let timestamp = wake
            .trim()
            .strip_prefix(&format!("{generation} {at} "))
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert!((earliest..=now()).contains(&timestamp));
        self.wait("reads", &format!("delivered {generation} {at}"));
        assert_eq!(self.read("wakes"), wake);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.timer.kill();
        self.timer.wait().unwrap();
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

#[test]
fn deadline_fires_without_a_visitor() {
    let at = now() + 700;
    let f = Fixture::start(&format!("armed 1 {at}"));
    f.check_wake(1, at, at);
    assert_eq!(f.read("calls"), f.read("wakes"));
}

#[test]
fn atomic_replacement_moves_a_distant_deadline_forward() {
    let f = Fixture::start(&format!("armed 2 {}", now() + 60000));
    f.wait("reads", "armed 2");
    let at = now() + 200;
    f.replace(&format!("armed 3 {at}"));
    f.check_wake(3, at, at);
}

#[test]
fn cancellation_prevents_a_pending_call() {
    let at = now() + 900;
    let f = Fixture::start(&format!("armed 4 {at}"));
    f.wait("reads", "armed 4");
    f.replace("cancelled 5");
    f.wait("reads", "cancelled 5");
    sleep(Duration::from_secs(1));
    assert!(f.read("calls").is_empty());
    assert!(f.read("wakes").is_empty());
}

#[test]
fn restart_picks_up_an_overdue_record() {
    let mut f = Fixture::start("empty");
    f.wait("reads", "empty");
    f.timer.kill().unwrap();
    f.timer.wait().unwrap();
    f.replace("armed 6 123");
    let start = now();
    f.timer = Fixture::spawn(&f.dir);
    f.check_wake(6, 123, start);
}

#[test]
fn failed_due_rereads_retry_and_preserves_original_deadline() {
    let f = Fixture::start("empty");
    f.wait("reads", "empty");
    let after = now() + 1800;
    fs::write(f.dir.join("retry"), after.to_string()).unwrap();
    f.replace("armed 7 42");
    f.wait("reads", "retry 7 42 1");
    f.check_wake(7, 42, after);
    assert_eq!(f.read("calls").lines().count(), 2);
}

#[test]
fn allows_five_seconds_for_the_receiver() {
    let f = Fixture::start("empty");
    f.wait("reads", "empty");
    fs::write(f.dir.join("slow"), "").unwrap();
    let start = now();
    f.replace("armed 8 42");
    f.check_wake(8, 42, start);
    assert_eq!(f.read("calls"), f.read("wakes"));
}

#[test]
fn hung_due_is_bounded_and_new_generation_wins() {
    let f = Fixture::start("empty");
    f.wait("reads", "empty");
    fs::write(f.dir.join("stall"), "").unwrap();
    let start = now();
    f.replace("armed 7 2");
    f.check_wake(8, 1, start + 5000);
    assert_eq!(f.read("calls").lines().count(), 2);
}

#[test]
fn status_errors_and_terminal_records_never_trigger_due() {
    let f = Fixture::start("hang");
    f.wait("reads", "hang");
    f.replace("error");
    f.wait("reads", "error");
    f.replace("retry 1 0 bad 0");
    f.wait("errors", "invalid");
    f.replace("exhausted 2 0");
    f.wait("errors", "exhausted");
    assert!(f.read("calls").is_empty());
    f.replace("armed 3 1");
    f.check_wake(3, 1, 1);
}

#[cfg(target_os = "linux")]
#[test]
fn idle_timer_sleeps_and_limits_status_processes() {
    let f = Fixture::start("empty");
    f.wait("reads", "empty");
    let cpu_ns = || {
        fs::read_to_string(format!("/proc/{}/schedstat", f.timer.id()))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    let before = cpu_ns();
    sleep(Duration::from_millis(1500));
    assert!(cpu_ns() - before < 100_000_000);
    assert!((2..=6).contains(&f.read("reads").lines().count()));
    assert!(f.read("calls").is_empty());
}

#[test]
fn rejects_relative_commands() {
    for args in [["alarm", ".", "/wake"], ["/alarm", ".", "wake"]] {
        let output = Command::new(TIMER).args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(!output.stderr.is_empty());
    }
}
