use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use rusqlite::{Connection, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_omb-vault");
const DB: &str = ".openmausbot/messages.db";
const WAL: &str = ".openmausbot/messages.db-wal";
const SHM: &str = ".openmausbot/messages.db-shm";
const MARKER: &str = ".omb-cloud-home.json";

fn private_dir(path: PathBuf) -> PathBuf {
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn private_file(path: &Path, contents: impl AsRef<[u8]>) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn run(command: &mut Command) -> Value {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn failure(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    output
}

fn with_file_limit(command: &Command) -> Command {
    let mut limited = Command::new("bash");
    limited
        .args([
            "-c",
            r#"ulimit -c 0; ulimit -f 64; exec "$@""#,
            "vault",
            BIN,
        ])
        .args(command.get_args());
    limited
}

fn digest(path: &Path) -> String {
    hex::encode(Sha256::digest(fs::read(path).unwrap()))
}

struct Lab {
    root: TempDir,
    home: PathBuf,
    vault: PathBuf,
    key: PathBuf,
    received: PathBuf,
    replacement: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let home = private_dir(root.path().join("home"));
        let vault = private_dir(root.path().join("vault"));
        let key = private_dir(root.path().join("keys")).join("key");
        let received = private_dir(root.path().join("received"));
        let replacement = private_dir(root.path().join("replacement"));
        fs::create_dir(home.join(".openmausbot")).unwrap();
        fs::create_dir(home.join(".openmausbot/attachments")).unwrap();
        private_file(
            &home.join(MARKER),
            r#"{"version":1,"machine":"synthetic-home"}"#,
        );
        run(Command::new(BIN).arg("keygen").arg("--key").arg(&key));
        Self {
            root,
            home,
            vault,
            key,
            received,
            replacement,
        }
    }

    fn writer(&self) -> Connection {
        let writer = Connection::open(self.home.join(DB)).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode=WAL;
             PRAGMA wal_autocheckpoint=0;
             CREATE TABLE IF NOT EXISTS messages (seq INTEGER PRIMARY KEY, attachment TEXT);",
            )
            .unwrap();
        writer
    }

    fn snapshot(&self, generation: u64) -> Command {
        let mut command = Command::new(BIN);
        command
            .arg("snapshot")
            .arg("--source")
            .arg(&self.home)
            .arg("--vault")
            .arg(&self.vault)
            .arg("--key")
            .arg(&self.key)
            .arg("--generation")
            .arg(generation.to_string());
        command
    }

    fn restore(&self, generation: u64, sha: &str, destination: &Path) -> Command {
        let mut command = self.pinned("restore", generation, sha);
        command.arg("--destination").arg(destination);
        command
    }

    fn pinned(&self, op: &str, generation: u64, sha: &str) -> Command {
        let mut command = Command::new(BIN);
        command
            .arg(op)
            .arg("--vault")
            .arg(&self.received)
            .arg("--key")
            .arg(&self.key)
            .arg("--generation")
            .arg(generation.to_string())
            .arg("--sha256")
            .arg(sha);
        command
    }

    fn receive(&self, receipt: &Value, source: &Path) -> String {
        let file = receipt["artifact"].as_str().unwrap();
        let dest = self.received.join(file);
        fs::copy(source.join(file), &dest).unwrap();
        let sha = digest(&dest);
        assert_eq!(receipt["sha256"], sha);
        sha
    }
}

fn write_message(home: &Path, db: &Connection, seq: i64, bytes: &[u8]) {
    let attachment = format!(".openmausbot/attachments/{seq}.txt");
    private_file(&home.join(&attachment), bytes);
    db.execute(
        "INSERT INTO messages VALUES (?1, ?2)",
        params![seq, attachment],
    )
    .unwrap();
}

fn assert_messages(home: &Path, expected: &[&[u8]]) {
    let db = Connection::open(home.join(DB)).unwrap();
    let mut statement = db
        .prepare("SELECT seq, attachment FROM messages ORDER BY seq")
        .unwrap();
    let mut rows = statement.query([]).unwrap();
    for (index, expected) in expected.iter().enumerate() {
        let row = rows.next().unwrap().unwrap();
        assert_eq!(row.get::<_, i64>(0).unwrap(), index as i64 + 1);
        let path = row.get::<_, String>(1).unwrap();
        assert_eq!(fs::read(home.join(path)).unwrap(), *expected);
    }
    assert!(rows.next().unwrap().is_none());
}

#[test]
fn operator_restore_drill() {
    let lab = Lab::new();
    let writer = lab.writer();
    write_message(&lab.home, &writer, 1, b"alpha");
    let source_wal = digest(&lab.home.join(WAL));
    let large = vec![b'x'; 200_000];
    private_file(&lab.home.join("retained"), &large);
    fs::hard_link(lab.home.join("retained"), lab.home.join("retained-alias")).unwrap();
    private_file(
        &lab.home.join("removed"),
        b"delete this between generations",
    );
    let outside = lab.root.path().join("outside");
    private_file(&outside, b"outside-private-text");
    symlink(&outside, lab.home.join("opaque-link")).unwrap();
    fs::create_dir(lab.home.join("empty")).unwrap();

    let base = run(lab.snapshot(1).arg("--quiesced"));
    let first = lab.receive(&base, &lab.vault);
    assert_eq!(digest(&lab.home.join(WAL)), source_wal);
    assert_eq!(run(lab.snapshot(1).arg("--quiesced")), base);

    write_message(&lab.home, &writer, 2, b"beta");
    fs::remove_file(lab.home.join("removed")).unwrap();
    fs::set_permissions(lab.home.join("retained"), fs::Permissions::from_mode(0o640)).unwrap();
    let next = private_dir(lab.root.path().join("lease"));
    let second = run(Command::new(BIN)
        .arg("snapshot")
        .arg("--quiesced")
        .arg("--source")
        .arg(&lab.home)
        .arg("--vault")
        .arg(&next)
        .arg("--key")
        .arg(&lab.key)
        .args([
            "--generation",
            "2",
            "--parent-sha256",
            &first,
            "--parent-vault",
        ])
        .arg(&lab.received));
    assert_eq!(fs::read_dir(&next).unwrap().count(), 1);
    let second_sha = lab.receive(&second, &next);
    let base_bytes = fs::read(lab.received.join("1.ombv")).unwrap();
    let next_bytes = fs::read(lab.received.join("2.ombv")).unwrap();
    assert!(next_bytes.len() < large.len());
    assert!(
        !base_bytes
            .windows(20)
            .any(|window| window == b"outside-private-text")
    );
    assert!(
        !base_bytes
            .windows(14)
            .any(|window| window == b"synthetic-home")
    );
    assert!(lab.home.join(SHM).is_file());

    drop(writer);
    fs::rename(&lab.home, lab.root.path().join("unavailable-primary")).unwrap();
    run(&mut lab.pinned("verify", 2, &second_sha));
    let restored = lab.replacement.join("data");
    failure(&mut with_file_limit(&lab.restore(
        2,
        &second_sha,
        &restored,
    )));
    assert!(!restored.exists());
    run(&mut lab.restore(2, &second_sha, &restored));
    assert!(restored.join(WAL).is_file());
    assert!(!restored.join(SHM).exists());
    assert_eq!(fs::read(restored.join("retained")).unwrap(), large);
    assert_eq!(
        fs::metadata(restored.join("retained")).unwrap().ino(),
        fs::metadata(restored.join("retained-alias")).unwrap().ino()
    );
    assert_eq!(
        fs::metadata(restored.join("retained"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    assert!(restored.join("empty").is_dir());
    assert!(!restored.join("removed").exists());
    assert_eq!(
        fs::read_link(restored.join("opaque-link")).unwrap(),
        outside
    );
    assert_messages(&restored, &[b"alpha", b"beta"]);

    let old = lab.replacement.join("previous");
    run(&mut lab.restore(1, &first, &old));
    assert_messages(&old, &[b"alpha"]);
    assert!(old.join("removed").is_file());

    let writer = Connection::open(restored.join(DB)).unwrap();
    write_message(&restored, &writer, 3, b"gamma");
    let third = run(Command::new(BIN)
        .arg("snapshot")
        .arg("--quiesced")
        .arg("--source")
        .arg(&restored)
        .arg("--vault")
        .arg(&next)
        .arg("--key")
        .arg(&lab.key)
        .args([
            "--generation",
            "3",
            "--parent-sha256",
            &second_sha,
            "--parent-vault",
        ])
        .arg(&lab.received));
    let sha = lab.receive(&third, &next);
    let recovered_again = lab.replacement.join("third");
    run(&mut lab.restore(3, &sha, &recovered_again));
    assert_messages(&recovered_again, &[b"alpha", b"beta", b"gamma"]);
}

#[test]
fn restore_refuses_wrong_pin_wrong_key_missing_parent_and_damaged_ciphertext() {
    let lab = Lab::new();
    let writer = lab.writer();
    write_message(&lab.home, &writer, 1, b"first");
    let first = lab.receive(&run(lab.snapshot(1).arg("--quiesced")), &lab.vault);
    write_message(&lab.home, &writer, 2, b"second");
    let second = lab.receive(
        &run(lab
            .snapshot(2)
            .args(["--quiesced", "--parent-sha256", &first])),
        &lab.vault,
    );
    let destination = lab.replacement.join("data");

    failure(&mut lab.restore(2, &first, &destination));
    let wrong_key = lab.key.with_file_name("new-key");
    run(Command::new(BIN).arg("keygen").arg("--key").arg(&wrong_key));
    let wrong = lab.restore(2, &second, &destination);
    let args: Vec<_> = wrong
        .get_args()
        .map(|arg| {
            if arg == lab.key.as_os_str() {
                wrong_key.as_os_str()
            } else {
                arg
            }
        })
        .collect();
    failure(Command::new(BIN).args(args));

    let parent = lab.received.join("1.ombv");
    fs::rename(&parent, parent.with_extension("hidden")).unwrap();
    failure(&mut lab.restore(2, &second, &destination));
    fs::rename(parent.with_extension("hidden"), &parent).unwrap();

    let copied = lab.received.join("2.ombv");
    let original = fs::read(&copied).unwrap();
    let mut altered = original.clone();
    altered[40] ^= 1;
    let mut trailing = original.clone();
    trailing.push(0);
    for broken in [&altered[..], &original[..original.len() - 1], &trailing[..]] {
        private_file(&copied, broken);
        failure(&mut lab.restore(2, &digest(&copied), &destination));
        assert!(!destination.exists());
    }
    private_file(&copied, original);
    assert_eq!(digest(&copied), second);
    run(&mut lab.restore(2, &second, &destination));
    assert_messages(&destination, &[b"first", b"second"]);
    let nonempty = lab.replacement.join("nonempty");
    fs::create_dir(&nonempty).unwrap();
    fs::write(nonempty.join("keep"), b"old value").unwrap();
    failure(&mut lab.restore(2, &second, &nonempty));
    assert_eq!(fs::read(nonempty.join("keep")).unwrap(), b"old value");

    let linked = lab.replacement.join("dangling");
    symlink(lab.replacement.join("absent"), &linked).unwrap();
    failure(&mut lab.restore(2, &second, &linked));
    assert!(fs::symlink_metadata(linked).unwrap().is_symlink());
}

#[test]
fn capture_refuses_unsafe_inputs_and_preserves_a_good_generation_after_write_failure() {
    let lab = Lab::new();
    let writer = lab.writer();
    write_message(&lab.home, &writer, 1, b"first");
    failure(&mut lab.snapshot(1));
    let first = lab.receive(&run(lab.snapshot(1).arg("--quiesced")), &lab.vault);

    let original_key = digest(&lab.key);
    failure(Command::new(BIN).arg("keygen").arg("--key").arg(&lab.key));
    assert_eq!(original_key, digest(&lab.key));

    write_message(&lab.home, &writer, 2, b"second");
    failure(lab.snapshot(1).arg("--quiesced"));
    failure(lab.snapshot(2).arg("--quiesced"));
    failure(
        lab.snapshot(2)
            .args(["--quiesced", "--parent-sha256", &"f".repeat(64)]),
    );
    for byte in 0..4 {
        fs::write(lab.home.join(format!("extra-{byte}")), vec![byte; 32_000]).unwrap();
    }
    let mut snapshot = lab.snapshot(2);
    snapshot.args(["--quiesced", "--parent-sha256", &first]);
    failure(&mut with_file_limit(&snapshot));
    assert!(!lab.vault.join("2.ombv").exists());
    assert_eq!(digest(&lab.vault.join("1.ombv")), first);
    let prior = lab.replacement.join("prior");
    run(&mut lab.restore(1, &first, &prior));
    assert_messages(&prior, &[b"first"]);
    assert_messages(&lab.home, &[b"first", b"second"]);
    run(&mut snapshot);
}

#[test]
fn sqlite_documents_linked_into_a_stock_box_survive_incremental_restore() {
    let lab = Lab::new();
    let writer = lab.writer();
    write_message(&lab.home, &writer, 1, b"first");
    let first = lab.receive(&run(lab.snapshot(1).arg("--quiesced")), &lab.vault);
    let attachments = lab.home.join(".openmausbot/attachments");
    let box_uploads = lab.home.join(".openmausbot/box-uploads/bot/thread");
    fs::create_dir_all(&box_uploads).unwrap();
    let uploaded_name = "00000000-0000-4000-8000-000000000001.bin";
    let uploaded = attachments.join(uploaded_name);
    let upload_db = Connection::open(&uploaded).unwrap();
    upload_db
        .execute_batch(
            "CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('uploaded');",
        )
        .unwrap();
    drop(upload_db);
    fs::hard_link(&uploaded, box_uploads.join(uploaded_name)).unwrap();
    let lookalike = "00000000-0000-4000-8000-000000000002.bin";
    let fake_header = b"SQLite format 3\0ordinary upload bytes";
    private_file(&attachments.join(lookalike), fake_header);
    fs::hard_link(attachments.join(lookalike), box_uploads.join(lookalike)).unwrap();
    private_file(&attachments.join("messages.db"), fake_header);
    private_file(&attachments.join("messages.db-shm"), b"ordinary file bytes");
    write_message(&lab.home, &writer, 2, b"second");

    let second = lab.receive(
        &run(lab
            .snapshot(2)
            .args(["--quiesced", "--parent-sha256", &first])),
        &lab.vault,
    );
    run(&mut lab.pinned("verify", 1, &first));
    let restored = lab.replacement.join("data");
    run(&mut lab.restore(2, &second, &restored));
    let restored_attachments = restored.join(".openmausbot/attachments");
    let restored_box = restored.join(".openmausbot/box-uploads/bot/thread");
    for name in [uploaded_name, lookalike] {
        let canonical = restored_attachments.join(name);
        let linked = restored_box.join(name);
        assert_eq!(
            fs::read(&canonical).unwrap(),
            fs::read(attachments.join(name)).unwrap()
        );
        assert_eq!(
            fs::metadata(&canonical).unwrap().ino(),
            fs::metadata(&linked).unwrap().ino()
        );
    }
    assert_eq!(
        fs::read(restored_attachments.join("messages.db")).unwrap(),
        fake_header
    );
    assert_eq!(
        fs::read(restored_attachments.join("messages.db-shm")).unwrap(),
        b"ordinary file bytes"
    );
    assert_messages(&restored, &[b"first", b"second"]);
}

#[test]
fn a_hard_link_to_a_live_stock_database_blocks_publication() {
    let lab = Lab::new();
    let writer = lab.writer();
    write_message(&lab.home, &writer, 1, b"first");
    let first = lab.receive(&run(lab.snapshot(1).arg("--quiesced")), &lab.vault);
    for alias in [".alias-before-openmausbot", "alias-after-openmausbot"] {
        let alias = lab.home.join(alias);
        fs::hard_link(lab.home.join(DB), &alias).unwrap();
        let error = failure(
            lab.snapshot(2)
                .args(["--quiesced", "--parent-sha256", &first]),
        );
        assert!(
            String::from_utf8_lossy(&error.stderr)
                .contains("SQLite database has multiple hard links")
        );
        assert!(!lab.vault.join("2.ombv").exists());
        fs::remove_file(alias).unwrap();
    }
    run(&mut lab.pinned("verify", 1, &first));
}

#[test]
fn malformed_sqlite_with_a_real_header_fails_before_publication() {
    let lab = Lab::new();
    drop(lab.writer());
    let mut fake = vec![0; 4096];
    fake[..16].copy_from_slice(b"SQLite format 3\0");
    let job = lab
        .home
        .join(".openmausbot/.backups/jobs/00000000-0000-4000-8000-000000000003");
    fs::create_dir_all(&job).unwrap();
    fs::write(job.join("state.db"), &fake).unwrap();
    let error = failure(lab.snapshot(1).arg("--quiesced"));
    assert!(String::from_utf8_lossy(&error.stderr).contains("SQLite integrity check"));
    assert!(!lab.vault.join("1.ombv").exists());
    fs::remove_file(job.join("state.db")).unwrap();

    fs::write(lab.home.join(DB), fake).unwrap();
    let error = failure(lab.snapshot(1).arg("--quiesced"));
    assert!(String::from_utf8_lossy(&error.stderr).contains("SQLite integrity check"));
    assert!(!lab.vault.join("1.ombv").exists());
}

#[test]
fn malformed_wal_and_external_hard_link_fail_before_publication() {
    let lab = Lab::new();
    drop(lab.writer());
    fs::write(lab.home.join(WAL), [0; 128]).unwrap();
    let error = failure(lab.snapshot(1).arg("--quiesced"));
    assert!(String::from_utf8_lossy(&error.stderr).contains("invalid SQLite WAL header"));
    assert!(!lab.vault.join("1.ombv").exists());
    fs::remove_file(lab.home.join(WAL)).unwrap();

    let outside = lab.root.path().join("outside");
    private_file(&outside, b"outside");
    fs::hard_link(&outside, lab.home.join("external-alias")).unwrap();
    let error = failure(lab.snapshot(1).arg("--quiesced"));
    assert!(String::from_utf8_lossy(&error.stderr).contains("hard link leaves the source"));
    assert!(!lab.vault.join("1.ombv").exists());
}

#[test]
fn concurrent_different_captures_cannot_overwrite_the_winner() {
    let lab = Lab::new();
    let writer = lab.writer();
    write_message(&lab.home, &writer, 1, b"first");
    let alternative = Lab::new();
    let alternate_writer = alternative.writer();
    write_message(&alternative.home, &alternate_writer, 1, b"alternative");

    let mut first = lab.snapshot(1);
    first.arg("--quiesced");
    let mut conflicting = Command::new(BIN);
    conflicting
        .arg("snapshot")
        .arg("--quiesced")
        .arg("--source")
        .arg(&alternative.home)
        .arg("--vault")
        .arg(&lab.vault)
        .arg("--key")
        .arg(&lab.key)
        .args(["--generation", "1"]);
    let one = first
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let two = conflicting
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let one = one.wait_with_output().unwrap();
    let two = two.wait_with_output().unwrap();
    assert_ne!(one.status.success(), two.status.success());
    let (winner, value, loser) = if one.status.success() {
        (one, b"first".as_slice(), two)
    } else {
        (two, b"alternative".as_slice(), one)
    };
    assert!(loser.stdout.is_empty());
    let receipt = serde_json::from_slice(&winner.stdout).unwrap();
    let pin = lab.receive(&receipt, &lab.vault);
    let restored = lab.replacement.join("winner");
    run(&mut lab.restore(1, &pin, &restored));
    assert_messages(&restored, &[value]);
}

#[test]
fn juicefs_snapshots_preserve_home_identity_and_require_explicit_restore() {
    let lab = Lab::new();
    drop(lab.writer());
    let first = run(lab.snapshot(1).arg("--quiesced"));
    let parent = lab.receive(&first, &lab.vault);
    let live = lab.root.path().join("live");
    fs::rename(&lab.home, &live).unwrap();
    private_dir(lab.home.clone());
    let dump = lab.home.join("meta.json.gz");
    let bytes = |s: &str| {
        let path = lab.root.path().join("json");
        fs::write(&path, s).unwrap();
        let gzip = Command::new("gzip").arg("-nc").arg(&path).output().unwrap();
        assert!(gzip.status.success());
        gzip.stdout
    };
    let snapshot = |n, sha: &str| {
        let mut cmd = lab.snapshot(n);
        cmd.args(["--quiesced", "--parent-sha256", sha]);
        cmd
    };
    let capture = |n, sha: &str| {
        let mut cmd = snapshot(n, sha);
        cmd.arg("--juicefs-data").arg(&live);
        cmd
    };
    private_file(&dump, "invalid");
    failure(&mut capture(2, &parent));
    private_file(&dump, bytes("{}"));
    failure(&mut snapshot(2, &parent));
    private_file(&lab.home.join("extra"), "unexpected");
    failure(&mut capture(2, &parent));
    fs::remove_file(lab.home.join("extra")).unwrap();
    let marker = live.join(MARKER);
    let original = fs::read(&marker).unwrap();
    private_file(&marker, r#"{"version":1,"machine":"other"}"#);
    failure(&mut capture(2, &parent));
    private_file(&marker, original);
    let second = run(&mut capture(2, &parent));
    let sha = lab.receive(&second, &lab.vault);
    let latest = bytes(r#"{"Setting":{"SecretKey":"removed"}}"#);
    private_file(&dump, &latest);
    let third = run(&mut capture(3, &sha));
    let sha = lab.receive(&third, &lab.vault);
    run(&mut lab.pinned("verify", 3, &sha));
    let dest = lab.replacement.join("metadata");
    failure(&mut lab.restore(3, &sha, &dest));
    failure(lab.restore(1, &parent, &dest).arg("--juicefs"));
    assert!(!dest.exists());
    run(lab.restore(3, &sha, &dest).arg("--juicefs"));
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
    assert_eq!(fs::read(dest.join("meta.json.gz")).unwrap(), latest);

    fs::remove_dir_all(&lab.home).unwrap();
    fs::rename(live, &lab.home).unwrap();
    let fourth = run(&mut snapshot(4, &sha));
    let sha = lab.receive(&fourth, &lab.vault);
    run(&mut lab.restore(4, &sha, &lab.replacement.join("data")));
}
