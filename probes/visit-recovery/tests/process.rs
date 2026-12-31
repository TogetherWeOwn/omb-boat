use sqlite::State;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const INPUT: &str =
    "one\talpha\ntwo\tbeta\nthree\t☀\nfour\tdelta\nfive\t  spaces  \nsix Ω\tlast\t☂\n";
const JOURNAL: &str = "generations/7/backup/journal";
const DISK: &str = "machines/2/disk";
const ADAPTER: &str = env!("CARGO_BIN_EXE_visit-recovery");

fn finish(child: Child, ok: bool) -> String {
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(if ok { 0 } else { 1 }),
        "{output:?}"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    if !ok {
        assert!(stdout.is_empty(), "{stdout}");
    }
    stdout
}

fn check_disk(path: &Path, count: usize) {
    assert_eq!(fs::read_dir(path).unwrap().count(), count + 1);
    let db = sqlite::open(path.join("home.sqlite")).unwrap();
    let mut rows = db
        .prepare("SELECT seq, body, file FROM writes ORDER BY seq")
        .unwrap();
    for (i, line) in INPUT.lines().take(count).enumerate() {
        let (body, bytes) = line.split_once('\t').unwrap();
        let name = format!("attachment-{}.txt", i + 1);
        assert_eq!(rows.next().unwrap(), State::Row);
        assert_eq!(rows.read::<i64, _>(0).unwrap(), (i + 1) as i64);
        assert_eq!(rows.read::<String, _>(1).unwrap(), body);
        assert_eq!(rows.read::<String, _>(2).unwrap(), name);
        assert_eq!(fs::read(path.join(name)).unwrap(), bytes.as_bytes());
    }
    assert_eq!(rows.next().unwrap(), State::Done);
}

struct Lab(PathBuf);

impl Drop for Lab {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Lab {
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }

    fn put(&self, name: &str, value: &str) {
        let tmp = self.0.join("input.tmp");
        fs::write(&tmp, value).unwrap();
        fs::rename(tmp, self.0.join(name)).unwrap();
    }

    fn count(&self, log: &str, prefix: &str) -> usize {
        self.read(log)
            .lines()
            .filter(|s| s.starts_with(prefix))
            .count()
    }

    fn start(&self, args: &str) -> Child {
        Command::new(env!("CARGO_BIN_EXE_visit-stop"))
            .arg(&self.0)
            .arg(ADAPTER)
            .args(args.split_whitespace())
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn queue() -> (Self, [Child; 2]) {
        let path = std::env::temp_dir().join(format!(
            "visit-recovery-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap()
        ));
        fs::create_dir(&path).unwrap();
        let lab = Lab(path);
        lab.put("bookmark", "1\n");
        lab.put("status-1", "present");
        let mut writer = Command::new(env!("CARGO_BIN_EXE_fake-machine"))
            .current_dir(&lab.0)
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
            finish(writer, true),
            "ack=1\nack=2\nack=3\nack=4\nack=5\nack=6\n"
        );
        check_disk(&lab.0.join("generations/7/backup/snapshot"), 5);
        finish(lab.start("sleep"), true);
        assert_eq!(lab.count("visits", "stop 1"), 1);
        let mut visitors = [lab.start("visit a"), lab.start("visit b")];
        for (id, child) in ["a", "b"].into_iter().zip(&mut visitors) {
            let mut line = String::new();
            BufReader::with_capacity(1, child.stdout.as_mut().unwrap())
                .read_line(&mut line)
                .unwrap();
            assert_eq!(line, format!("queued {id}\n"));
        }
        fs::remove_dir_all(lab.0.join("generations/7/primary")).unwrap();
        lab.pending();
        (lab, visitors)
    }

    fn pending(&self) {
        assert_eq!(self.read("bookmark"), "1\n");
        assert_eq!(self.count("events", "cutover "), 0);
        assert_eq!(self.count("visits", "serve "), 0);
        for id in ["a", "b"] {
            assert!(!self.0.join(format!("delivery-{id}")).exists());
        }
    }

    fn health_gate(&self) -> File {
        let gate = File::create(self.0.join("health.lock")).unwrap();
        gate.lock().unwrap();
        self.put("status-1", "lost");
        let start = Instant::now();
        while self.count("calls", "health 2 ") == 0 {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{}",
                self.read("events")
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        self.pending();
        check_disk(&self.0.join(DISK), 6);
        gate
    }

    fn retry(&self) {
        let retries = [self.start("reconcile"), self.start("reconcile")];
        for retry in retries {
            finish(retry, true);
        }
        self.recovered();
    }

    fn recovered(&self) {
        let receipt = self.read("bookmark");
        let digest = Command::new("sha256sum")
            .current_dir(&self.0)
            .arg("ack-1")
            .output()
            .unwrap();
        assert!(digest.status.success());
        assert_eq!(
            receipt,
            format!(
                "2 1 7 replay:{} 6\n",
                &String::from_utf8(digest.stdout).unwrap()[..64]
            )
        );
        for id in ["a", "b"] {
            assert_eq!(
                self.read(&format!("delivery-{id}")),
                format!("home.test {id} 2\n")
            );
            assert_eq!(
                finish(self.start(&format!("visit {id}")), true),
                format!("served {id} home.test 2\n")
            );
        }
        assert_eq!(self.read("bookmark"), receipt);
        assert_eq!(self.count("visits", "serve "), 2);
        assert_eq!(self.count("events", "cutover 1 -> 2"), 1);
        assert_eq!(self.count("calls", "create "), 1);
        assert_eq!(self.count("calls", "restore "), 1);
        assert_eq!(fs::read_dir(self.0.join("machines")).unwrap().count(), 1);
        check_disk(&self.0.join(DISK), 6);
    }
}

#[test]
fn two_visitors_wait_for_one_healthy_replay() {
    let (lab, mut visitors) = Lab::queue();
    let gate = lab.health_gate();
    for child in &mut visitors {
        assert!(child.try_wait().unwrap().is_none());
    }
    drop(gate);
    for (id, child) in ["a", "b"].into_iter().zip(visitors) {
        assert_eq!(finish(child, true), format!("served {id} home.test 2\n"));
    }
    lab.recovered();

    // A past cutover cannot authorize a fresh visit after disk damage.
    let attachment = "machines/2/disk/attachment-6.txt";
    lab.put(attachment, "broken");
    let result = lab.start("visit c").wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(result.stdout, b"queued c\n");
    assert!(!lab.0.join("delivery-c").exists());
    lab.put(attachment, "last\t☂");
    finish(lab.start("reconcile"), true);
    assert_eq!(lab.read("delivery-c"), "home.test c 2\n");
}

#[test]
fn restart_after_install_before_cutover_rechecks_health() {
    let (lab, visitors) = Lab::queue();
    let gate = lab.health_gate();
    // Stop both coordinators and their adapter descendants while publication is blocked.
    for child in &visitors {
        assert!(Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .status()
            .unwrap()
            .success());
    }
    for child in visitors {
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    lab.put("fail-health", "");
    drop(gate);
    finish(lab.start("reconcile"), false);
    lab.pending();
    assert!(lab.read("events").contains("unhealthy machine"));
    fs::remove_file(lab.0.join("fail-health")).unwrap();
    lab.retry();
}

#[test]
fn corrupt_sixth_frame_preserves_queue_until_repaired() {
    let (lab, visitors) = Lab::queue();
    let good = lab.read(JOURNAL);
    lab.put(JOURNAL, &good.replace("last", "bad"));
    lab.put("status-1", "lost");
    for child in visitors {
        finish(child, false);
    }
    lab.pending();
    assert!(lab.read("events").contains("journal checksum mismatch"));
    assert!(!lab.0.join("machines").exists());
    lab.put(JOURNAL, &good);
    lab.retry();
}

#[test]
fn status_outage_and_missing_machine_do_not_confirm_loss() {
    let (lab, visitors) = Lab::queue();
    lab.put("status-1", "error");
    for child in visitors {
        finish(child, false);
    }
    lab.put("status-1", "missing");
    finish(lab.start("reconcile"), false);
    lab.pending();
    assert_eq!(lab.count("visits", "resume "), 0);
    assert!(!lab.0.join("machines").exists());
    lab.put("status-1", "lost");
    lab.retry();
}

#[test]
fn failed_health_returns_no_success_to_either_visitor() {
    let (lab, visitors) = Lab::queue();
    lab.put("fail-health", "");
    lab.put("status-1", "lost");
    for child in visitors {
        finish(child, false);
    }
    lab.pending();
    check_disk(&lab.0.join(DISK), 6);
    fs::remove_file(lab.0.join("fail-health")).unwrap();
    lab.retry();
}

#[test]
fn outage_at_second_loss_check_blocks_publication() {
    let (lab, visitors) = Lab::queue();
    let gate = lab.health_gate();
    lab.put("status-1", "error");
    drop(gate);
    for child in visitors {
        finish(child, false);
    }
    lab.pending();
    assert!(lab.read("events").contains("temporary status failure"));
    lab.put("status-1", "lost");
    lab.retry();
}

#[test]
fn replay_requires_an_exact_durable_delivery() {
    let (lab, visitors) = Lab::queue();
    lab.put("status-1", "lost");
    for child in visitors {
        finish(child, true);
    }
    lab.recovered();
    let journal = lab.read("journal");
    let conflict = journal.replace("a 2\n", "a 3\n");
    assert_ne!(journal, conflict);
    lab.put("journal", &conflict);
    for retry in [lab.start("visit a"), lab.start("visit a")] {
        finish(retry, false);
    }
    assert_eq!(lab.read("journal"), conflict);
    assert_eq!(lab.read("delivery-a"), "home.test a 2\n");

    lab.put("journal", &journal);
    let path = lab.0.join("delivery-a");
    fs::remove_file(&path).unwrap();
    finish(lab.start("visit a"), false);
    assert!(!path.exists());
    for bad in [
        "",
        "home.test b 2\n",
        "other.test a 2\n",
        "home.test a 3\n",
        "home.test a 2",
        "home.test a 2\n\n",
        "home.test a 2\nextra\n",
    ] {
        lab.put("delivery-a", bad);
        finish(lab.start("visit a"), false);
        assert_eq!(lab.read("delivery-a"), bad);
    }
    assert_eq!(lab.read("journal"), journal);
    lab.put("delivery-a", "home.test a 2\n");
    for retry in [lab.start("visit a"), lab.start("visit a")] {
        assert_eq!(finish(retry, true), "served a home.test 2\n");
    }
    lab.recovered();
}
