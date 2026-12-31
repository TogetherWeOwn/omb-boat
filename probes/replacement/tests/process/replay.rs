use super::*;
use sqlite::State;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

const INPUT: &str = "red\tfirst text\nblue\tsecond text\n☀\twarm\nfour\ttab\there\nfive\t  spaces  \nsix Ω\tlast\t☂\n";
const BACKUP: &str = "generations/7/backup";
const DISK: &str = "machines/2/disk";

fn check_home(dir: &Path, count: usize) {
    let db = sqlite::open(dir.join("home.sqlite")).unwrap();
    let mut rows = db
        .prepare("SELECT seq, body, file FROM writes ORDER BY seq")
        .unwrap();
    for (i, line) in INPUT.lines().take(count).enumerate() {
        let (body, attachment) = line.split_once('\t').unwrap();
        let file = format!("attachment-{}.txt", i + 1);
        assert_eq!(rows.next().unwrap(), State::Row);
        assert_eq!(rows.read::<i64, _>(0).unwrap(), (i + 1) as i64);
        assert_eq!(rows.read::<Vec<u8>, _>(1).unwrap(), body.as_bytes());
        assert_eq!(rows.read::<Vec<u8>, _>(2).unwrap(), file.as_bytes());
        assert_eq!(fs::read(dir.join(file)).unwrap(), attachment.as_bytes());
    }
    assert_eq!(rows.next().unwrap(), State::Done);
}

fn writer(root: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_fake-machine"))
        .current_dir(root)
        .args(["capture", "1", "7", "5"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn capture(root: &Path, input: &str) {
    let mut writer = writer(root);
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    assert_eq!(
        success(writer.wait_with_output().unwrap()),
        "ack=1\nack=2\nack=3\nack=4\nack=5\nack=6\n"
    );
}

fn lost_primary() -> Drill {
    let d = Drill::empty(true);
    d.write("status-1", "present");
    capture(&d.root, INPUT);
    let primary = d.root.join("generations/7/primary");
    check_home(&primary, 6);
    check_home(&d.root.join(BACKUP).join("snapshot"), 5);
    fs::remove_dir_all(primary).unwrap();
    d.write("status-1", "lost");
    d
}

fn cutover(d: &Drill, children: Vec<Child>) {
    let mut switches = 0;
    for child in children {
        let result = child.wait_with_output().unwrap();
        switches += String::from_utf8_lossy(&result.stderr)
            .matches("cutover 1 -> 2")
            .count();
        let receipt = success(result);
        assert!(receipt.starts_with("2 1 7 replay:"));
        assert!(receipt.ends_with(" 6\n"));
        assert_eq!(d.read("bookmark"), receipt);
    }
    assert_eq!(switches, 1);
    check_home(&d.root.join(DISK), 6);
    let receipt = d.read("bookmark");
    let retry = d.start("7").wait_with_output().unwrap();
    assert!(retry.stderr.is_empty());
    assert_eq!(success(retry), receipt);
    assert_eq!(fs::read_dir(d.root.join("machines")).unwrap().count(), 1);
}

#[test]
fn interrupted_install_and_concurrent_retries_cut_over_once() {
    let d = lost_primary();
    d.write("interrupt-restore", "");
    d.blocked("7");
    assert_eq!(d.count("health "), 0);
    assert!(!d.root.join(DISK).exists());
    fs::remove_file(d.root.join("interrupt-restore")).unwrap();
    d.write("interrupt-reply", "");
    d.blocked("7");
    let db = File::open(d.root.join(DISK).join("home.sqlite")).unwrap();
    fs::remove_file(d.root.join("interrupt-reply")).unwrap();
    let (gate, first) = d.pause_health();
    let second = d.start("7");
    check_home(&d.root.join(DISK), 6);
    assert_eq!(d.read("bookmark"), "1\n");
    drop(gate);
    cutover(&d, vec![first, second]);
    assert_eq!(d.count("health "), 1);
    assert_eq!(
        db.metadata().unwrap().ino(),
        fs::metadata(d.root.join(DISK).join("home.sqlite"))
            .unwrap()
            .ino()
    );
}

#[test]
fn intact_prefix_missing_tail_and_wrong_generation_cannot_cut_over() {
    let d = lost_primary();
    let journal = d.root.join(BACKUP).join("journal");
    let full = fs::read_to_string(&journal).unwrap();
    let prefix: String = full.split_inclusive('\n').take(5).collect();
    fs::write(&journal, prefix).unwrap();
    d.blocked("7");
    fs::write(journal, full).unwrap();

    let attachment = d.root.join(BACKUP).join("snapshot/attachment-5.txt");
    fs::write(&attachment, "spaces").unwrap();
    d.blocked("7");
    fs::write(attachment, "  spaces  ").unwrap();

    let source = d.root.join("generations/7");
    let other = d.root.join("generations/8");
    fs::rename(&source, &other).unwrap();
    d.blocked("8");
    fs::rename(other, source).unwrap();
    let identity = d.root.join(BACKUP).join("generation");
    let original = fs::read(&identity).unwrap();
    fs::write(&identity, "1 8\n").unwrap();
    d.blocked("7");
    fs::write(identity, original).unwrap();

    let evidence = d.read("ack-1");
    fs::remove_file(d.root.join("ack-1")).unwrap();
    d.blocked("7");
    d.write("ack-1", &evidence);
    assert!(!d.root.join("machines").exists());
    cutover(&d, vec![d.start("7")]);
}

#[test]
fn health_rechecks_installed_rows_and_attachments_before_cutover() {
    let d = lost_primary();
    let (gate, child) = d.pause_health();
    let file = d.root.join(DISK).join("attachment-6.txt");
    fs::write(&file, "last\t!").unwrap();
    drop(gate);
    assert!(!child.wait_with_output().unwrap().status.success());
    assert_eq!(d.read("bookmark"), "1\n");
    fs::remove_file(&file).unwrap();
    d.blocked("7");
    fs::write(file, "last\t☂").unwrap();
    let db = sqlite::open(d.root.join(DISK).join("home.sqlite")).unwrap();
    db.execute("UPDATE writes SET body='six' WHERE seq=6")
        .unwrap();
    d.blocked("7");
    db.execute("UPDATE writes SET body='six Ω' WHERE seq=6")
        .unwrap();
    drop(db);
    cutover(&d, vec![d.start("7")]);
}

#[test]
fn valid_but_different_sixth_frame_does_not_match_the_acknowledgement() {
    let d = lost_primary();
    let other = d.root.join("other");
    fs::create_dir(&other).unwrap();
    capture(&other, &INPUT.replace("last", "different"));
    let journal = d.root.join(BACKUP).join("journal");
    let saved = fs::read(&journal).unwrap();
    fs::copy(other.join(BACKUP).join("journal"), &journal).unwrap();
    d.blocked("7");
    fs::write(journal, saved).unwrap();
    cutover(&d, vec![d.start("7")]);
}

#[test]
fn unavailable_acknowledgement_store_withholds_six_and_blocks_uncertain_tail() {
    let d = Drill::empty(true);
    let mut child = writer(&d.root);
    let mut input = child.stdin.take().unwrap();
    let mut acks = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut lines = INPUT.lines();
    for line in lines.by_ref().take(5) {
        writeln!(input, "{line}").unwrap();
    }
    for seq in 1..=5 {
        assert_eq!(acks.next().unwrap().unwrap(), format!("ack={seq}"));
    }
    let evidence = d.root.join("ack-1");
    let saved = d.root.join("saved");
    fs::rename(&evidence, &saved).unwrap();
    fs::create_dir(&evidence).unwrap();
    writeln!(input, "{}", lines.next().unwrap()).unwrap();
    drop(input);
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(acks.next().is_none());
    fs::remove_dir(&evidence).unwrap();
    fs::rename(saved, evidence).unwrap();
    let primary = d.root.join("generations/7/primary");
    check_home(&primary, 6);
    fs::remove_dir_all(primary).unwrap();
    d.blocked("7");
}

// On Linux the coordinator opens bookmark.lock after the second status reply.
// Holding it here keeps publication blocked until the fault has been read back.
fn pause_publication(d: &Drill) -> (File, Child) {
    let path = d.root.join("bookmark.lock");
    let gate = File::create(&path).unwrap();
    gate.lock().unwrap();
    let mut child = d.start("7");
    let descriptors = format!("/proc/{}/fd", child.id());
    let start = Instant::now();
    while !fs::read_dir(&descriptors)
        .unwrap()
        .flatten()
        .any(|fd| fs::read_link(fd.path()).is_ok_and(|target| target == path))
    {
        assert!(child.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    }
    let calls = d.read("calls");
    let (_, after_health) = calls.split_once("health 2 ").unwrap();
    assert!(after_health.lines().any(|line| line == "status 1"));
    assert_eq!(d.read("bookmark"), "1\n");
    check_home(&d.root.join(DISK), 6);
    (gate, child)
}

fn expect_refusal(d: &Drill, gate: File, child: Child) {
    assert_eq!(d.read("bookmark"), "1\n");
    drop(gate);
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(result.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&result.stderr).contains("cutover"));
    assert_eq!(d.read("bookmark"), "1\n");
}

#[test]
fn publication_refuses_changed_attachment() {
    let d = lost_primary();
    let (gate, child) = pause_publication(&d);
    let file = d.root.join(DISK).join("attachment-6.txt");
    fs::write(&file, "damaged").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"damaged");
    expect_refusal(&d, gate, child);
    fs::write(file, "last\t☂").unwrap();
    cutover(&d, vec![d.start("7")]);
}

#[test]
fn publication_refuses_changed_row() {
    let d = lost_primary();
    let (gate, child) = pause_publication(&d);
    let path = d.root.join(DISK).join("home.sqlite");
    sqlite::open(&path)
        .unwrap()
        .execute("UPDATE writes SET body='damaged' WHERE seq=6")
        .unwrap();
    {
        let db = sqlite::open(&path).unwrap();
        let mut row = db.prepare("SELECT body FROM writes WHERE seq=6").unwrap();
        assert_eq!(row.next().unwrap(), State::Row);
        assert_eq!(row.read::<String, _>(0).unwrap(), "damaged");
    }
    expect_refusal(&d, gate, child);
    sqlite::open(path)
        .unwrap()
        .execute("UPDATE writes SET body='six Ω' WHERE seq=6")
        .unwrap();
    cutover(&d, vec![d.start("7")]);
}

#[test]
fn publication_refuses_missing_acknowledged_tail() {
    let d = lost_primary();
    let (gate, child) = pause_publication(&d);
    let journal = d.root.join(BACKUP).join("journal");
    let full = fs::read_to_string(&journal).unwrap();
    let prefix: String = full.split_inclusive('\n').take(5).collect();
    fs::write(&journal, &prefix).unwrap();
    assert_eq!(fs::read_to_string(&journal).unwrap().lines().count(), 5);
    expect_refusal(&d, gate, child);
    fs::write(journal, full).unwrap();
    cutover(&d, vec![d.start("7")]);
}
