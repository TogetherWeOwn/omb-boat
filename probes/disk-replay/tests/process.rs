use sqlite::State;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_disk-replay");
const INPUT: &str = "red\tfirst text\nblue\tsecond text\nthird row\t☀ and rain\nfour\ttab\there\n";

struct Run(PathBuf);

impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "disk-replay-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn capture(input: &str, interrupt: bool) -> Self {
        let run = Self::new();
        let mut cmd = Command::new(BIN);
        cmd.current_dir(&run.0).args(["capture", "run"]);
        if interrupt {
            cmd.args(["--interrupt", "4"]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let (code, acks) = if interrupt {
            (75, "ack=1\nack=2\nack=3\n")
        } else {
            (0, "ack=1\nack=2\nack=3\nack=4\n")
        };
        assert_eq!(output.status.code(), Some(code));
        assert_eq!(output.stdout, acks.as_bytes());
        let primary = run.0.join("run/primary");
        check_home(&primary, input, 4);
        fs::remove_dir_all(primary).unwrap();
        run
    }

    fn replay(&self, last: usize, target: &str) -> Output {
        Command::new(BIN)
            .current_dir(&self.0)
            .args(["replay", "run/backup", &last.to_string(), target])
            .output()
            .unwrap()
    }

    fn refused(&self) {
        let out = self.replay(4, "restored");
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(!self.0.join("restored").exists());
    }

    fn journal(&self) -> PathBuf {
        self.0.join("run/backup/journal")
    }
}

fn check_home(dir: &Path, input: &str, count: usize) {
    assert_eq!(fs::read_dir(dir).unwrap().count(), count + 1);
    let db = sqlite::open(dir.join("home.sqlite")).unwrap();
    let mut rows = db
        .prepare("SELECT seq, body, file FROM writes ORDER BY seq")
        .unwrap();
    for (index, line) in input.lines().take(count).enumerate() {
        let (body, bytes) = line.split_once('\t').unwrap();
        let seq = index + 1;
        let file = format!("attachment-{seq}.txt");
        assert_eq!(rows.next().unwrap(), State::Row);
        assert_eq!(rows.read::<i64, _>(0).unwrap(), seq as i64);
        assert_eq!(rows.read::<String, _>(1).unwrap(), body);
        assert_eq!(rows.read::<String, _>(2).unwrap(), file);
        assert_eq!(fs::read(dir.join(file)).unwrap(), bytes.as_bytes());
    }
    assert_eq!(rows.next().unwrap(), State::Done);
}

#[test]
fn restores_every_ack_twice_from_the_same_backup() {
    let run = Run::capture(INPUT, false);
    check_home(&run.0.join("run/backup/snapshot"), INPUT, 2);
    for target in ["first", "second"] {
        let out = run.replay(4, target);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            out.stdout,
            b"snapshot=2 last_recovered=4 verified_attachments=4\n"
        );
        check_home(&run.0.join(target), INPUT, 4);
    }
    assert!(!run.replay(4, "first").status.success());
    check_home(&run.0.join("first"), INPUT, 4);
}

#[test]
fn interrupted_fourth_append_leaves_three_durable_acks() {
    let run = Run::capture(INPUT, true);
    let out = run.replay(3, "three");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        out.stdout,
        b"snapshot=2 last_recovered=3 verified_attachments=3\n"
    );
    check_home(&run.0.join("three"), INPUT, 3);
    run.refused();
}

#[test]
fn refuses_gaps_reordering_and_conflicting_duplicates_with_valid_checksums() {
    let run = Run::capture(INPUT, false);
    let other = Run::capture(&INPUT.replace("third row", "different"), false);
    let journal = fs::read_to_string(run.journal()).unwrap();
    let alternate = fs::read_to_string(other.journal()).unwrap();
    let frames: Vec<_> = journal.split_inclusive('\n').collect();
    let conflict = alternate.split_inclusive('\n').nth(2).unwrap();
    let [a, b, c, d] = frames[..] else {
        panic!("expected four records")
    };
    for bad in [
        vec![a, b, d],
        vec![a, b, c],
        vec![a, b, d, c],
        vec![a, b, c, conflict],
        vec![a, b, c, conflict, d],
    ] {
        fs::write(run.journal(), bad.concat()).unwrap();
        run.refused();
    }
}

#[test]
fn refuses_missing_torn_or_corrupt_published_journal() {
    let run = Run::capture(INPUT, false);
    let journal = fs::read_to_string(run.journal()).unwrap();
    fs::remove_file(run.journal()).unwrap();
    run.refused();
    for bad in [
        journal.trim_end().to_owned(),
        journal.replace("third row", "bad value"),
        journal.replace("rain", "snow"),
    ] {
        fs::write(run.journal(), bad).unwrap();
        run.refused();
    }
}

#[test]
fn refuses_damaged_snapshot_rows_and_attachments() {
    let run = Run::capture(INPUT, false);
    let base = run.0.join("run/backup/snapshot");
    let file = base.join("attachment-2.txt");
    fs::write(&file, "wrong").unwrap();
    run.refused();
    fs::remove_file(&file).unwrap();
    run.refused();
    fs::write(file, "second text").unwrap();
    sqlite::open(base.join("home.sqlite"))
        .unwrap()
        .execute("UPDATE writes SET body='wrong' WHERE seq=1")
        .unwrap();
    run.refused();
}

#[test]
fn unavailable_backup_blocks_ack_three_even_after_primary_commit() {
    let run = Run::new();
    let mut child = Command::new(BIN)
        .current_dir(&run.0)
        .args(["capture", "run"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut acks = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut lines = INPUT.lines();
    for _ in 0..2 {
        writeln!(input, "{}", lines.next().unwrap()).unwrap();
    }
    assert_eq!(acks.next().unwrap().unwrap(), "ack=1");
    assert_eq!(acks.next().unwrap().unwrap(), "ack=2");
    let backup = run.0.join("run/backup");
    let offline = run.0.join("offline");
    fs::rename(&backup, &offline).unwrap();
    writeln!(input, "{}", lines.next().unwrap()).unwrap();
    drop(input);
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(acks.next().is_none());

    let primary = run.0.join("run/primary");
    check_home(&primary, INPUT, 3);
    fs::remove_dir_all(primary).unwrap();
    fs::rename(offline, backup).unwrap();
    assert!(run.replay(2, "two").status.success());
    check_home(&run.0.join("two"), INPUT, 2);
}
