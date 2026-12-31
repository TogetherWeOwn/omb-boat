use sqlite::State;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const APP: &str = env!("CARGO_BIN_EXE_wake-recovery");
const RECEIVER: &str = env!("CARGO_BIN_EXE_receiver");
const INPUT: &str =
    "one\talpha\ntwo\tbeta\nthree\t☀\nfour\tdelta\nfive\t  spaces  \nsix Ω\tlast\t☂\n";
const JOURNAL: &str = "generations/7/backup/journal";
const DISK: &str = "machines/2/disk";

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn check_disk(path: &Path, count: usize) {
    assert_eq!(fs::read_dir(path).unwrap().count(), count + 1);
    let db = sqlite::open(path.join("home.sqlite")).unwrap();
    let mut rows = db
        .prepare("SELECT seq, body, file FROM writes ORDER BY seq")
        .unwrap();
    for (i, line) in INPUT.lines().take(count).enumerate() {
        let (body, bytes) = line.split_once('\t').unwrap();
        let file = format!("attachment-{}.txt", i + 1);
        assert_eq!(rows.next().unwrap(), State::Row);
        assert_eq!(rows.read::<i64, _>(0).unwrap(), (i + 1) as i64);
        assert_eq!(rows.read::<String, _>(1).unwrap(), body);
        assert_eq!(rows.read::<String, _>(2).unwrap(), file);
        assert_eq!(fs::read(path.join(file)).unwrap(), bytes.as_bytes());
    }
    assert_eq!(rows.next().unwrap(), State::Done);
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}

struct Lab {
    root: PathBuf,
    key: String,
}

impl Drop for Lab {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

impl Lab {
    fn command(&self, bin: &str) -> Command {
        let mut cmd = Command::new(bin);
        cmd.current_dir(&self.root)
            .env("WAKE", RECEIVER)
            .env("WAKE_HOME", self.root.join("queue"));
        cmd
    }

    fn put(&self, path: &str, data: &str) {
        let tmp = self.root.join("input.tmp");
        fs::write(&tmp, data).unwrap();
        fs::rename(tmp, self.root.join(path)).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    fn wait(&self, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "timeout: {} {}",
                self.read("journal"),
                self.read("events")
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn captured() -> Self {
        let root = std::env::temp_dir().join(format!(
            "wake-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let lab = Lab {
            root,
            key: String::new(),
        };
        for dir in ["queue", "state"] {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(lab.root.join(dir))
                .unwrap();
        }
        lab.put("bookmark", "1\n");
        lab.put("status-1", "present");
        let mut writer = lab
            .command(env!("CARGO_BIN_EXE_fake-machine"))
            .args(["capture", "1", "7", "5"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(INPUT.as_bytes())
            .unwrap();
        assert_eq!(
            success(writer.wait_with_output().unwrap()),
            "ack=1\nack=2\nack=3\nack=4\nack=5\nack=6\n"
        );
        check_disk(&lab.root.join("generations/7/backup/snapshot"), 5);
        lab
    }

    fn scheduled() -> Self {
        let mut lab = Self::captured();
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 2;
        lab.key = format!("alarm-1-{}", at * 1000);
        success(
            lab.command(APP)
                .arg("sleep")
                .arg(at.to_string())
                .output()
                .unwrap(),
        );
        assert_eq!(lab.read("state/alarm"), format!("armed 1 {}\n", at * 1000));
        assert!(lab.read("visits").lines().any(|line| line == "stop 1"));
        fs::remove_dir_all(lab.root.join("generations/7/primary")).unwrap();
        lab
    }

    fn enqueue(&self) {
        let _timer = Running(
            self.command(env!("CARGO_BIN_EXE_timer"))
                .args([env!("CARGO_BIN_EXE_alarm"), "state", RECEIVER])
                .spawn()
                .unwrap(),
        );
        let ms = self.key.strip_prefix("alarm-1-").unwrap();
        self.wait(|| self.read("state/alarm") == format!("delivered 1 {ms}\n"));
        assert!(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis()
                >= ms.parse().unwrap()
        );
        assert!(self.root.join("queue").join(&self.key).is_dir());
        self.pending();
    }

    fn done(&self) -> bool {
        self.root
            .join("queue")
            .join(&self.key)
            .join("done")
            .is_file()
    }

    fn pending(&self) {
        assert!(!self.done());
        assert_eq!(self.read("bookmark"), "1\n");
        assert!(!self.read("events").contains("cutover"));
        assert!(!self
            .read("visits")
            .lines()
            .any(|line| line.starts_with("serve ")));
        assert!(!fs::read_dir(&self.root).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("delivery-")));
    }

    fn scan(&self) -> Output {
        self.command(RECEIVER)
            .args(["drain", APP, "wake"])
            .output()
            .unwrap()
    }

    fn restart(&self) {
        let _drain = Running(
            self.command(env!("CARGO_BIN_EXE_drain"))
                .args([APP, "wake"])
                .spawn()
                .unwrap(),
        );
        self.wait(|| self.done());
        success(self.command(RECEIVER).arg(&self.key).output().unwrap());
        success(
            self.command(RECEIVER)
                .args(["drain", "/bin/false"])
                .output()
                .unwrap(),
        );
    }

    fn recovered(&self, visitors: &[&str]) {
        let digest = success(self.command("sha256sum").arg("ack-1").output().unwrap());
        assert_eq!(
            self.read("bookmark"),
            format!("2 1 7 replay:{} 6\n", &digest[..64])
        );
        assert_eq!(self.read("events").matches("cutover 1 -> 2").count(), 1);
        assert_eq!(fs::read_dir(self.root.join("machines")).unwrap().count(), 1);
        for prefix in ["create 1", "restore 2 ", "health 2 "] {
            assert_eq!(
                self.read("calls")
                    .lines()
                    .filter(|l| l.starts_with(prefix))
                    .count(),
                1
            );
        }
        check_disk(&self.root.join(DISK), 6);
        for id in visitors.iter().copied().chain([self.key.as_str()]) {
            assert_eq!(
                self.read(&format!("delivery-{id}")),
                format!("home.test {id} 2\n")
            );
        }
        assert_eq!(
            self.read("visits")
                .lines()
                .filter(|line| line.starts_with("serve "))
                .count(),
            visitors.len() + 1
        );
    }
}

#[test]
fn sleep_waits_for_unchanged_journal() {
    contend_with_sleep(None);
}

#[test]
fn sleep_rejects_queued_visit() {
    contend_with_sleep(Some("1 waking\noak \n# visits 1\n"));
}

#[test]
fn sleep_rejects_changed_alarm() {
    contend_with_sleep(Some("1 alarm 42\n# visits 0\n"));
}

fn contend_with_sleep(replacement: Option<&str>) {
    let lab = Lab::captured();
    // Block the real stop adapter after visit-stop has published the alarm.
    let status = lab.root.join("status-1");
    fs::remove_file(&status).unwrap();
    success(lab.command("mkfifo").arg(&status).output().unwrap());
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 60;
    let mut sleep = Running(
        lab.command(APP)
            .arg("sleep")
            .arg(at.to_string())
            .spawn()
            .unwrap(),
    );
    let lock = lab.root.join("state.lock");
    let mut writer = None;
    lab.wait(|| {
        assert!(sleep.0.try_wait().unwrap().is_none());
        const O_NONBLOCK: i32 = 0o4000;
        writer = File::options()
            .write(true)
            .custom_flags(O_NONBLOCK)
            .open(&status)
            .ok();
        writer.is_some()
    });
    let guard = File::open(&lock).unwrap();
    guard.try_lock().unwrap();
    let original = format!("1 alarm {at}\n# visits 0\n");
    assert_eq!(lab.read("journal"), original);
    writer.take().unwrap().write_all(b"present\n").unwrap();

    // Wait for the parent to reach confirmation before changing the journal.
    let fds = format!("/proc/{}/fd", sleep.0.id());
    lab.wait(|| {
        assert_eq!(
            sleep.0.try_wait().unwrap(),
            None,
            "sleep exited under state.lock"
        );
        fs::read_dir(&fds)
            .unwrap()
            .flatten()
            .any(|entry| fs::read_link(entry.path()).is_ok_and(|path| path == lock))
    });
    if let Some(data) = replacement {
        lab.put("journal", data);
    }
    drop(guard);
    lab.wait(|| sleep.0.try_wait().unwrap().is_some());
    assert_eq!(
        sleep.0.wait().unwrap().code(),
        Some(i32::from(replacement.is_some()))
    );
    assert_eq!(lab.read("journal"), replacement.unwrap_or(&original));
}

#[test]
fn visitor_joins_alarm_and_receiver_dies_before_ack() {
    let lab = Lab::scheduled();
    lab.enqueue();
    // The controller finishes both durable effects before the receiver can mark done.
    let mut drain = lab
        .command(RECEIVER)
        .args([
            "drain",
            "/bin/sh",
            "-ec",
            r#""$1" wake && kill -KILL "$PPID""#,
            "interrupt",
            APP,
        ])
        .spawn()
        .unwrap();
    lab.wait(|| lab.read("journal").starts_with("1 waking\n"));
    let visitor = lab
        .command(APP)
        .args(["visit", "oak"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    lab.wait(|| lab.read("journal").contains("oak \n"));
    let gate = File::create(lab.root.join("health.lock")).unwrap();
    gate.lock().unwrap();
    lab.put("status-1", "lost");
    lab.wait(|| lab.read("calls").contains("health 2 "));
    check_disk(&lab.root.join(DISK), 6);
    lab.pending();
    drop(gate);
    assert_eq!(
        success(visitor.wait_with_output().unwrap()),
        "queued oak\nserved oak home.test 2\n"
    );
    assert_eq!(drain.wait().unwrap().signal(), Some(9));
    assert!(!lab.done());
    lab.recovered(&["oak"]);
    let path = lab.root.join(format!("delivery-{}", lab.key));
    let effect = File::open(&path).unwrap();
    lab.restart();
    assert_eq!(
        effect.metadata().unwrap().ino(),
        fs::metadata(path).unwrap().ino()
    );
    assert_eq!(
        success(lab.command(APP).args(["visit", "oak"]).output().unwrap()),
        "served oak home.test 2\n"
    );
    lab.recovered(&["oak"]);
}

#[test]
fn no_visitor_needed_after_restart() {
    let lab = Lab::scheduled();
    lab.put("status-1", "missing");
    lab.enqueue();
    assert!(!lab.scan().status.success());
    lab.pending();
    lab.put("status-1", "lost");
    lab.restart();
    lab.recovered(&[]);
}

#[test]
fn visitor_wins_but_alarm_rechecks_the_installed_disk() {
    let lab = Lab::scheduled();
    lab.put("status-1", "lost");
    lab.enqueue();
    assert_eq!(
        success(lab.command(APP).args(["visit", "elm"]).output().unwrap()),
        "queued elm\nserved elm home.test 2\n"
    );
    let file = "machines/2/disk/attachment-6.txt";
    lab.put(file, "damaged");
    assert!(!lab.scan().status.success());
    assert!(!lab.done());
    assert!(!lab.root.join(format!("delivery-{}", lab.key)).exists());
    lab.put(file, "last\t☂");
    lab.restart();
    lab.recovered(&["elm"]);
}

#[test]
fn damaged_tail_keeps_both_requests_pending_until_repair() {
    let lab = Lab::scheduled();
    let journal = lab.read(JOURNAL);
    lab.put(JOURNAL, &journal.replace("last", "bad"));
    lab.put("status-1", "lost");
    let visitor = lab.command(APP).args(["visit", "ash"]).output().unwrap();
    assert!(!visitor.status.success());
    assert_eq!(visitor.stdout, b"queued ash\n");
    lab.enqueue();
    assert!(!lab.scan().status.success());
    lab.pending();
    assert!(lab.read("events").contains("journal checksum mismatch"));
    assert!(!lab.root.join("machines").exists());
    lab.put(JOURNAL, &journal);
    lab.restart();
    lab.recovered(&["ash"]);
}
