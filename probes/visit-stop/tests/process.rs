use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Lab(PathBuf);

impl Drop for Lab {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Lab {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "visit-stop-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let lab = Self(path);
        lab.put("adapter", include_str!("adapter.sh"));
        fs::set_permissions(lab.0.join("adapter"), fs::Permissions::from_mode(0o700)).unwrap();
        lab.put("clock", "100");
        lab.put("machine", "running original");
        lab
    }

    fn put(&self, name: &str, data: &str) {
        let tmp = self.0.join("input.tmp");
        fs::write(&tmp, data).unwrap();
        fs::rename(tmp, self.0.join(name)).unwrap();
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.0.join(name)).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }

    fn start(&self, args: &str) -> Child {
        Command::new(env!("CARGO_BIN_EXE_visit-stop"))
            .arg(&self.0)
            .arg(self.0.join("adapter"))
            .args(args.split_whitespace())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn run(&self, args: &str) -> String {
        success(self.start(args))
    }

    fn fails(&self, args: &str) {
        let output = self.start(args).wait_with_output().unwrap();
        assert!(!output.status.success(), "{args} unexpectedly succeeded");
    }

    fn count(&self, verb: &str) -> usize {
        self.read("calls")
            .lines()
            .filter(|line| line.split_whitespace().next() == Some(verb))
            .count()
    }

    fn wait(&self, condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "{}",
                self.read("calls")
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn visitors(&self) -> [Child; 2] {
        let mut children = [self.start("visit a"), self.start("visit b")];
        for (id, child) in ["a", "b"].into_iter().zip(&mut children) {
            let mut line = String::new();
            BufReader::with_capacity(1, child.stdout.as_mut().unwrap())
                .read_line(&mut line)
                .unwrap();
            assert_eq!(line, format!("queued {id}\n"));
        }
        children
    }

    fn delivered(&self, target: &str, resumes: usize) {
        let mut deliveries: Vec<_> = self.read("deliveries").lines().map(String::from).collect();
        deliveries.sort();
        assert_eq!(
            deliveries,
            [
                format!("home.test a {target}"),
                format!("home.test b {target}")
            ]
        );
        assert_eq!(self.read("resumes").lines().count(), resumes);
    }
}

fn success(child: Child) -> String {
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn finish(children: [Child; 2], target: &str) {
    for (id, child) in ["a", "b"].into_iter().zip(children) {
        assert_eq!(success(child), format!("served {id} home.test {target}\n"));
    }
}

#[test]
fn visits_cancel_before_dispatch_despite_late_alarm_confirmation() {
    let lab = Lab::new();
    lab.put("hold-arm", "");
    let sleep = lab.start("sleep");
    lab.wait(|| lab.0.join("waiting-arm").exists());
    finish(lab.visitors(), "original");
    lab.remove("hold-arm");
    success(sleep);
    lab.put("clock", "590");
    lab.run("alarm 1 590");
    assert_eq!(lab.count("stop"), 0);
    lab.delivered("original", 0);
}

#[test]
fn cancelable_provider_stop_is_cancelled_once() {
    let lab = Lab::new();
    lab.run("sleep");
    lab.put("machine", "cancelable");
    finish(lab.visitors(), "original");
    assert_eq!(lab.count("cancel"), 1);
    lab.delivered("original", 0);
}

#[test]
fn committed_stop_waits_for_one_healthy_replacement() {
    let lab = Lab::new();
    lab.put("hold-stop", "");
    let sleep = lab.start("sleep");
    lab.wait(|| lab.0.join("waiting-stop").exists());
    let visitors = lab.visitors();
    lab.remove("hold-stop");
    success(sleep);
    lab.wait(|| lab.count("inspect") >= 2);
    assert_eq!(lab.count("resume"), 0);
    assert_eq!(lab.count("serve"), 0);
    lab.put("machine", "off");
    lab.wait(|| lab.count("resume") == 1 && lab.read("machine").trim() == "pending");
    lab.put("cold", "");
    lab.put("machine", "running replacement");
    lab.wait(|| lab.count("health") >= 2);
    assert_eq!(lab.count("serve"), 0);
    lab.remove("cold");
    finish(visitors, "replacement");
    assert_eq!(lab.count("resume"), 1);
    lab.delivered("replacement", 1);
}

#[test]
fn restart_recovers_both_queued_visits_and_an_inflight_resume() {
    let lab = Lab::new();
    lab.run("sleep");
    let mut visitors = lab.visitors();
    lab.wait(|| lab.count("inspect") >= 2);
    for child in &mut visitors {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    lab.fails("sleep");
    assert_eq!(lab.count("resume"), 0);
    lab.put("machine", "off");
    let mut driver = lab.start("reconcile");
    lab.wait(|| lab.read("calls").contains("resume 1\ninspect 1"));
    driver.kill().unwrap();
    driver.wait().unwrap();
    lab.put("machine", "off");
    let before = lab.count("inspect");
    let restarted = lab.start("reconcile");
    lab.wait(|| lab.count("inspect") >= before + 2);
    assert_eq!(lab.count("serve"), 0);
    lab.put("machine", "running replacement");
    success(restarted);
    lab.delivered("replacement", 1);
    assert_eq!(lab.run("visit a"), "served a home.test replacement\n");
    lab.run("visit b");
    assert_eq!(lab.count("resume"), 1);
    assert_eq!(lab.count("serve"), 2);
    lab.delivered("replacement", 1);
}

#[test]
fn lost_replies_and_failed_commands_reconcile_without_losing_visitors() {
    let lab = Lab::new();
    lab.put("lose-stop", "");
    lab.fails("sleep");
    lab.put("fail-inspect", "");
    lab.fails("visit a");
    lab.remove("fail-inspect");
    lab.put("reply-inspect", "0 running stale");
    lab.fails("visit b");
    lab.remove("reply-inspect");
    assert_eq!(lab.count("serve") + lab.count("resume"), 0);
    lab.put("machine", "off");
    lab.put("lose-resume", "");
    lab.fails("reconcile");
    lab.put("machine", "running replacement");
    lab.put("fail-health", "");
    lab.fails("reconcile");
    assert_eq!(lab.count("serve"), 0);
    lab.remove("fail-health");
    lab.put("lose-serve", "");
    lab.fails("reconcile");
    lab.remove("lose-serve");
    lab.run("reconcile");
    lab.delivered("replacement", 1);
    assert_eq!(lab.count("stop"), 1);
}

#[test]
fn late_stop_failure_leaves_the_original_running() {
    let lab = Lab::new();
    lab.run("sleep");
    let visitors = lab.visitors();
    lab.wait(|| lab.count("inspect") >= 2);
    lab.put("machine", "running original");
    finish(visitors, "original");
    lab.delivered("original", 0);
}

#[test]
fn only_fresh_confirmed_consent_allows_shutdown() {
    for (file, value) in [
        ("reply-power", "200 busy 400"),
        ("reply-sleep", "409 busy"),
        ("reply-sleep", "200 false 600"),
        ("reply-sleep", "200 true 110"),
        ("reply-sleep", "200 true invalid"),
        ("fail-backup", ""),
        ("reply-backup", "unverified"),
        ("fail-arm", ""),
        ("reply-arm", "armed 1 390"),
        ("reply-arm", "armed 0 590"),
    ] {
        let lab = Lab::new();
        lab.put(file, value);
        let output = lab.start("sleep").wait_with_output().unwrap();
        assert!(output.status.code().is_some());
        assert_eq!(lab.count("stop"), 0, "{file} {value}");
        finish(lab.visitors(), "original");
        lab.delivered("original", 0);
    }
}

#[test]
fn expiry_during_backup_or_confirmation_blocks_stop() {
    for command in ["backup", "arm"] {
        let lab = Lab::new();
        lab.put(&format!("hold-{command}"), "");
        let sleep = lab.start("sleep");
        lab.wait(|| lab.0.join(format!("waiting-{command}")).exists());
        lab.put("clock", "220");
        lab.remove(&format!("hold-{command}"));
        success(sleep);
        assert_eq!(lab.count("stop"), 0);
    }
}

#[test]
fn alarm_uses_accepted_deadline_and_wakes_once_without_visitors() {
    let lab = Lab::new();
    lab.run("sleep");
    assert!(lab.read("calls").contains("arm 1 590\n"));
    lab.put("machine", "off");
    lab.run("alarm 1 590");
    lab.put("clock", "590");
    lab.run("alarm 0 590");
    lab.run("alarm 1 390");
    assert_eq!(lab.count("resume"), 0);
    let first = lab.start("alarm 1 590");
    lab.wait(|| lab.read("machine").trim() == "pending");
    lab.run("alarm 1 590");
    lab.put("machine", "running replacement");
    success(first);
    assert_eq!(lab.count("resume"), 1);
    assert_eq!(lab.count("serve"), 0);
}

#[test]
fn removed_deadline_needs_no_alarm() {
    let lab = Lab::new();
    lab.put("reply-sleep", "200 true -");
    lab.run("sleep");
    assert_eq!(lab.count("arm"), 0);
    assert_eq!(lab.count("stop"), 1);
}

#[test]
fn restart_during_stop_dispatch_cannot_serve_the_old_machine() {
    let lab = Lab::new();
    lab.put("hold-stop", "");
    let mut sleep = lab.start("sleep");
    lab.wait(|| lab.0.join("waiting-stop").exists());
    sleep.kill().unwrap();
    sleep.wait().unwrap();
    let visitors = lab.visitors();
    lab.remove("hold-stop");
    lab.wait(|| lab.count("inspect") >= 2);
    assert_eq!(lab.count("serve"), 0);
    lab.put("machine", "off");
    lab.wait(|| lab.read("machine").trim() == "pending");
    lab.put("machine", "running replacement");
    finish(visitors, "replacement");
    lab.delivered("replacement", 1);
}

#[test]
fn alarm_and_duplicate_visits_join_the_same_wake() {
    let lab = Lab::new();
    lab.run("sleep");
    lab.put("clock", "590");
    let alarm = lab.start("alarm 1 590");
    lab.wait(|| lab.count("inspect") >= 1);
    let visitors = lab.visitors();
    let duplicate = lab.start("visit a");
    lab.put("machine", "off");
    lab.wait(|| lab.read("machine").trim() == "pending");
    lab.put("machine", "running replacement");
    success(alarm);
    finish(visitors, "replacement");
    assert_eq!(success(duplicate), "served a home.test replacement\n");
    assert_eq!(lab.count("serve"), 2);
    lab.delivered("replacement", 1);
}

#[test]
fn failed_cancel_and_rejected_resume_keep_the_queue_for_retry() {
    let lab = Lab::new();
    lab.run("sleep");
    lab.put("machine", "cancelable");
    lab.put("fail-cancel", "");
    lab.fails("visit a");
    assert_eq!(lab.count("resume"), 0);
    lab.put("machine", "off");
    lab.put("fail-resume", "");
    lab.fails("visit b");
    assert_eq!(lab.count("serve"), 0);
    assert_eq!(lab.count("resume"), 1);
    lab.remove("fail-resume");
    let retry = lab.start("reconcile");
    lab.wait(|| lab.read("machine").trim() == "pending");
    lab.put("machine", "running replacement");
    success(retry);
    // Two command attempts, only the retry was accepted.
    assert_eq!(lab.count("resume"), 2);
    lab.delivered("replacement", 1);
}

#[test]
fn an_accepted_cancel_can_still_lose_to_a_late_stop() {
    let lab = Lab::new();
    lab.run("sleep");
    lab.put("machine", "cancelable");
    lab.put("reply-cancel", "accepted");
    let visitors = lab.visitors();
    lab.wait(|| lab.count("inspect") >= 3);
    assert_eq!(lab.count("serve"), 0);
    assert_eq!(lab.count("cancel"), 1);
    lab.put("machine", "off");
    lab.wait(|| lab.read("machine").trim() == "pending");
    lab.put("machine", "running replacement");
    finish(visitors, "replacement");
    lab.delivered("replacement", 1);
}

#[test]
fn a_serve_reply_alone_cannot_confirm_delivery() {
    let lab = Lab::new();
    lab.put("reply-serve", "served");
    let failed = lab.start("visit oak").wait_with_output().unwrap();
    assert!(!failed.status.success());
    assert_eq!(failed.stdout, b"queued oak\n");
    lab.remove("reply-serve");
    assert_eq!(lab.run("visit oak"), "served oak home.test original\n");
    assert_eq!(lab.read("deliveries"), "home.test oak original\n");
}

#[test]
fn historical_replay_checks_the_original_delivery_after_replacement() {
    let lab = Lab::new();
    assert_eq!(
        lab.run("visit oak"),
        "queued oak\nserved oak home.test original\n"
    );
    lab.put("machine", "running replacement");
    lab.put("receipt-oak", "home.test oak replacement\n");
    let failed = lab.start("visit oak").wait_with_output().unwrap();
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    lab.put("receipt-oak", "home.test oak original\n");
    assert_eq!(lab.run("visit oak"), "served oak home.test original\n");
    assert_eq!(lab.read("deliveries"), "home.test oak original\n");
    assert_eq!(lab.count("serve"), 1);
}

#[test]
fn truncated_queue_blocks_all_commands_until_repaired() {
    let lab = Lab::new();
    lab.run("sleep");
    lab.put("fail-inspect", "");
    lab.fails("visit cedar");
    lab.remove("fail-inspect");
    lab.put("machine", "running replacement");
    let intact = lab.read("journal");
    assert!(intact.starts_with("1 waking\n"));
    assert!(intact.lines().any(|line| line == "cedar "));
    let calls = lab.read("calls");

    // Include a clean header, a partial row, a complete row and every other cut.
    for cut in 0..intact.len() {
        lab.put("journal", &intact[..cut]);
        let result = lab.start("reconcile").wait_with_output().unwrap();
        assert!(!result.status.success(), "accepted prefix of {cut} bytes");
        assert!(result.stdout.is_empty());
        assert_eq!(lab.read("journal"), &intact[..cut]);
        assert_eq!(lab.read("calls"), calls);
    }
    let missing_row = intact.replace("cedar \n", "");
    lab.put("journal", &missing_row);
    lab.fails("reconcile");
    assert_eq!(lab.read("journal"), missing_row);
    assert_eq!(lab.read("calls"), calls);

    lab.put("journal", "1 waking\n");
    for action in ["visit cedar", "visit new", "alarm 1 590", "sleep"] {
        lab.fails(action);
        assert_eq!(lab.read("journal"), "1 waking\n");
        assert_eq!(lab.read("calls"), calls);
    }
    lab.remove("journal");
    lab.fails("reconcile");
    assert!(!lab.0.join("journal").exists());
    assert_eq!(lab.read("calls"), calls);

    lab.put("journal", &intact);
    lab.run("reconcile");
    assert_eq!(lab.read("receipt-cedar"), "home.test cedar replacement\n");
    lab.run("reconcile");
    lab.put("machine", "running later");
    assert_eq!(
        lab.run("visit cedar"),
        "served cedar home.test replacement\n"
    );
    assert_eq!(lab.count("serve"), 1);
    assert_eq!(lab.count("receipt"), 2);
    assert_eq!(lab.read("deliveries"), "home.test cedar replacement\n");
}

#[test]
fn legacy_journal_requires_complete_lines_and_upgrades_under_the_state_lock() {
    let lab = Lab::new();
    let legacy = "1 waking\nbirch original\ncedar \n";
    for incomplete in [
        "1 waking",
        "1 waking\nbirch orig",
        legacy.trim_end_matches('\n'),
    ] {
        lab.put("journal", incomplete);
        lab.fails("reconcile");
        assert_eq!(lab.read("journal"), incomplete);
        assert_eq!(lab.read("calls"), "");
    }

    let state = fs::File::create(lab.0.join("state.lock")).unwrap();
    state.lock().unwrap();
    let driver = fs::File::open(lab.0.join("driver.lock")).unwrap();
    let mut drain = lab.start("reconcile");
    lab.wait(|| match driver.try_lock() {
        Ok(()) => {
            driver.unlock().unwrap();
            false
        }
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(e) => panic!("{e}"),
    });
    assert!(drain.try_wait().unwrap().is_none());
    lab.put("journal", legacy);
    lab.put("receipt-birch", "home.test birch original\n");
    lab.put("machine", "running replacement");
    drop(state);
    success(drain);
    assert_eq!(lab.read("deliveries"), "home.test cedar replacement\n");
    assert_eq!(lab.run("visit birch"), "served birch home.test original\n");

    let calls = lab.read("calls");
    lab.put("journal", "1 awake\nbirch original\n");
    lab.fails("reconcile");
    assert_eq!(lab.read("calls"), calls);
}

#[test]
fn restart_finishes_an_interrupted_upgrade_before_dispatch() {
    let lab = Lab::new();
    // The first rename reached disk, but the format marker did not.
    lab.put("journal", "1 waking\ncedar \n# visits 1\n");
    lab.put("fail-inspect", "");
    lab.fails("reconcile");
    assert_eq!(lab.count("inspect"), 1);
    lab.remove("fail-inspect");
    lab.put("journal", "1 waking\n");
    lab.fails("reconcile");
    assert_eq!(lab.count("inspect"), 1);
    assert_eq!(lab.read("journal"), "1 waking\n");
}

#[test]
fn restart_ignores_unpublished_saves_and_rechecks_delivery_after_a_crash() {
    let lab = Lab::new();
    lab.put("hold-receipt", "");
    let mut client = lab.start("visit cedar");
    lab.wait(|| lab.0.join("waiting-receipt").exists());
    client.kill().unwrap();
    client.wait().unwrap();
    lab.remove("hold-receipt");
    let pending = lab.read("journal");
    assert!(pending.lines().any(|line| line == "cedar "));
    lab.put("journal.tmp", "0 awake\n");
    lab.put("journal", "0 awake\n");
    let calls = lab.read("calls");
    lab.fails("reconcile");
    assert_eq!(lab.read("calls"), calls);
    assert_eq!(lab.read("journal.tmp"), "0 awake\n");

    lab.put("journal", &pending);
    lab.run("reconcile");
    assert_eq!(lab.run("visit cedar"), "served cedar home.test original\n");
    assert_eq!(lab.read("deliveries"), "home.test cedar original\n");
}
