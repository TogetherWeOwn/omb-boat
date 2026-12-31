use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Drill {
    root: PathBuf,
    replay: bool,
}

impl Drop for Drill {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

impl Drill {
    fn new() -> Self {
        let drill = Self::empty(false);
        assert_eq!(drill.seed("7", "2"), "acknowledged=3\n");
        drill
    }

    fn empty(replay: bool) -> Self {
        let path = std::env::temp_dir().join(format!(
            "replacement-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap()
        ));
        fs::create_dir(&path).unwrap();
        let drill = Self { root: path, replay };
        drill.write("bookmark", "1\n");
        drill.write("status-1", "lost\n");
        drill
    }

    fn seed(&self, generation: &str, writes: &str) -> String {
        success(
            Command::new(env!("CARGO_BIN_EXE_fake-machine"))
                .current_dir(&self.root)
                .args(["seed", generation, writes])
                .output()
                .unwrap(),
        )
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root.join(name)).unwrap()
    }

    fn write(&self, name: &str, data: &str) {
        fs::write(self.root.join(name), data).unwrap();
    }

    fn start(&self, generation: &str) -> Child {
        Command::new(env!("CARGO_BIN_EXE_replacement"))
            .args(self.replay.then_some("--replay"))
            .arg(&self.root)
            .args(["1", generation])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn blocked(&self, generation: &str) {
        let result = self.start(generation).wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(result.stdout.is_empty());
        assert_eq!(self.read("bookmark"), "1\n");
    }

    fn count(&self, action: &str) -> usize {
        self.read("calls")
            .lines()
            .filter(|line| line.starts_with(action))
            .count()
    }

    fn pause_health(&self) -> (File, Child) {
        let gate = File::create(self.root.join("health.lock")).unwrap();
        gate.lock().unwrap();
        let mut child = self.start("7");
        let start = Instant::now();
        while !fs::read_to_string(self.root.join("calls"))
            .unwrap_or_default()
            .contains("health ")
        {
            assert!(start.elapsed() < Duration::from_secs(10));
            assert!(child.try_wait().unwrap().is_none());
            std::thread::yield_now();
        }
        assert_eq!(self.read("bookmark"), "1\n");
        (gate, child)
    }

    fn receipt(&self) -> String {
        let hash = success(
            Command::new("sha256sum")
                .current_dir(&self.root)
                .arg("generations/7/manifest")
                .output()
                .unwrap(),
        );
        format!("2 1 7 {} 2\n", &hash[..64])
    }

    fn recover(&self) {
        let receipt = self.receipt();
        assert_eq!(
            success(self.start("7").wait_with_output().unwrap()),
            receipt
        );
        assert_eq!(self.read("bookmark"), receipt);
        let db = sqlite::open(self.root.join("machines/2/disk/home.sqlite")).unwrap();
        let mut rows = db
            .prepare("SELECT seq, file FROM writes ORDER BY seq")
            .unwrap();
        for seq in 1..=2 {
            assert_eq!(rows.next().unwrap(), sqlite::State::Row);
            assert_eq!(rows.read::<i64, _>(0).unwrap(), seq);
            let name = format!("attachment-{seq}.txt");
            assert_eq!(rows.read::<String, _>(1).unwrap(), name);
            assert_eq!(
                self.read(&format!("machines/2/disk/{name}")),
                format!("Synthetic attachment for write {seq}\n")
            );
        }
        assert_eq!(rows.next().unwrap(), sqlite::State::Done);
    }
}

#[test]
fn simultaneous_recoveries_switch_once_and_replay_the_persisted_receipt() {
    let d = Drill::new();
    let (gate, first) = d.pause_health();
    let second = d.start("7");
    drop(gate);
    let mut cutovers = 0;
    for child in [first, second] {
        let result = child.wait_with_output().unwrap();
        cutovers += String::from_utf8_lossy(&result.stderr)
            .matches("cutover ")
            .count();
        assert_eq!(success(result), d.receipt());
    }
    assert_eq!(cutovers, 1);
    let bookmark = File::open(d.root.join("bookmark")).unwrap();
    d.recover();
    assert_eq!(
        bookmark.metadata().unwrap().ino(),
        fs::metadata(d.root.join("bookmark")).unwrap().ino()
    );
    assert_eq!(d.count("create "), 1);
    assert_eq!(d.count("restore "), 1);
    assert_eq!(d.count("health "), 1);
    assert_eq!(fs::read_dir(d.root.join("machines")).unwrap().count(), 1);
}

#[test]
fn killed_after_restore_resumes_on_the_same_disk_and_checks_health_again() {
    let d = Drill::new();
    let (gate, mut child) = d.pause_health();
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    drop(gate);
    drop(child.wait_with_output().unwrap());
    assert_eq!(d.read("bookmark"), "1\n");
    d.recover();
    assert_eq!(d.count("restore "), 1);
    assert_eq!(d.count("create "), 1);
    assert_eq!(d.count("health "), 2);
}

#[test]
fn another_bookmark_writer_wins_during_health_check() {
    let d = Drill::new();
    let (gate, mut child) = d.pause_health();
    let lock = File::create(d.root.join("bookmark.lock")).unwrap();
    lock.lock().unwrap();
    d.write("bookmark", "9\n");
    drop(lock);
    drop(gate);
    assert!(!child.wait().unwrap().success());
    assert!(!d.start("7").wait().unwrap().success());
    assert_eq!(d.read("bookmark"), "9\n");
    assert_eq!(d.count("create "), 1);
}

#[test]
fn status_errors_and_transient_absence_do_not_authorize_replacement() {
    let d = Drill::new();
    for status in ["error", "missing", "present", "unknown"] {
        d.write("status-1", status);
        d.blocked("7");
    }
    assert!(!d.root.join("machines").exists());
    d.write("status-1", "lost");
    let (gate, mut child) = d.pause_health();
    d.write("status-1", "present");
    drop(gate);
    assert!(!child.wait().unwrap().success());
    assert_eq!(d.read("bookmark"), "1\n");
}

#[test]
fn failed_restore_keeps_generation_pinned_even_if_source_changes() {
    let d = Drill::new();
    d.seed("8", "2");
    // Keep the write sequence identical while changing the verified database bytes.
    let other = d.root.join("generations/8");
    sqlite::open(other.join("home.sqlite"))
        .unwrap()
        .execute("PRAGMA user_version = 8")
        .unwrap();
    let sums = success(
        Command::new("sha256sum")
            .current_dir(&other)
            .args(["home.sqlite", "attachment-1.txt", "attachment-2.txt"])
            .output()
            .unwrap(),
    );
    d.write(
        "generations/8/manifest",
        &format!("generation 8\nlast 2\n{sums}"),
    );
    let verified = success(
        Command::new(env!("CARGO_BIN_EXE_fake-machine"))
            .current_dir(&d.root)
            .args(["verify", "8"])
            .output()
            .unwrap(),
    );
    assert!(verified.ends_with(" 2\n"));
    assert_ne!(
        d.read("generations/7/manifest"),
        d.read("generations/8/manifest")
    );
    d.write("fail-restore", "");
    d.blocked("7");
    assert_eq!(d.count("health "), 0);
    assert!(!d.root.join("machines/2/disk").exists());
    fs::remove_file(d.root.join("fail-restore")).unwrap();
    d.blocked("8");
    let source = d.root.join("generations/7");
    let saved = d.root.join("saved");
    fs::rename(&source, &saved).unwrap();
    fs::rename(d.root.join("generations/8"), &source).unwrap();
    // Keep the substituted snapshot valid for 7 so only the pinned digest differs.
    d.write(
        "generations/7/manifest",
        &format!("generation 7\nlast 2\n{sums}"),
    );
    d.blocked("7");
    fs::rename(&source, d.root.join("generations/8")).unwrap();
    fs::rename(saved, source).unwrap();
    d.recover();
    assert_eq!(d.count("restore "), 2);
}

#[test]
fn failed_health_and_damaged_replacement_never_switch_the_bookmark() {
    let d = Drill::new();
    d.write("fail-health", "");
    d.blocked("7");
    fs::remove_file(d.root.join("fail-health")).unwrap();
    d.write("machines/2/disk/attachment-1.txt", "damaged");
    d.blocked("7");
    assert_eq!(d.count("restore "), 1);
    assert_eq!(d.count("health "), 2);
}

#[test]
fn snapshot_requires_the_requested_generation_and_independent_files() {
    let d = Drill::new();
    let manifest = d.read("generations/7/manifest");
    let body = manifest.strip_prefix("generation 7\n").unwrap();
    for invalid in [body.to_owned(), format!("generation 8\n{body}")] {
        d.write("generations/7/manifest", &invalid);
        d.blocked("7");
    }
    d.write("generations/7/manifest", &manifest);
    let alias = d.root.join("alias");
    fs::hard_link(d.root.join("generations/7/attachment-1.txt"), &alias).unwrap();
    d.blocked("7");
    assert!(!d.root.join("machines").exists());
    fs::remove_file(alias).unwrap();
    d.recover();
}

#[test]
fn damaged_generation_cannot_provision_a_machine() {
    let d = Drill::new();
    d.write("generations/7/attachment-1.txt", "damaged");
    d.blocked("7");
    assert_eq!(d.count("create "), 0);
}

#[test]
fn existing_unrelated_machine_is_never_reused() {
    let d = Drill::new();
    fs::create_dir_all(d.root.join("machines/2")).unwrap();
    d.write("machines/2/other", "keep");
    d.blocked("7");
    assert_eq!(d.read("machines/2/other"), "keep");
    assert_eq!(d.count("restore "), 0);
}

#[test]
fn later_loss_updates_the_write_and_fences_old_requests() {
    let d = Drill::new();
    d.recover();
    assert_eq!(d.seed("8", "4"), "acknowledged=5\n");
    d.write("status-2", "lost");
    let receipt = success(
        Command::new(env!("CARGO_BIN_EXE_replacement"))
            .arg(&d.root)
            .args(["2", "8"])
            .output()
            .unwrap(),
    );
    assert!(receipt.starts_with("3 2 8 "));
    assert!(receipt.ends_with(" 4\n"));
    assert!(!d.start("7").wait().unwrap().success());
    assert_eq!(d.read("bookmark"), receipt);
    assert_eq!(
        d.read("machines/3/disk/attachment-4.txt"),
        "Synthetic attachment for write 4\n"
    );
}

#[path = "process/replay.rs"]
mod replay;
