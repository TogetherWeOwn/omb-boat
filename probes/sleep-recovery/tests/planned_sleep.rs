use recovery::{Home, Result, Store};
use sleep::Coordinator;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir()
            .canonicalize()?
            .join(format!("sleep recovery {}-{id}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path)?;
        let fixture = Self(path);
        let root = &fixture.0;
        fs::write(root.join("writer.lock"), "")?;
        for role in ["native", "backup", "alarm-adapter"] {
            symlink(env!("CARGO_BIN_EXE_sleep-recovery"), root.join(role))?;
        }
        let mut home = Home::new(root)?;
        assert_eq!(home.write()?, 1);
        assert_eq!(home.write()?, 2);
        fs::write(root.join("latest"), "2")?;
        Store::create(&root.join("store"))?;
        Ok(fixture)
    }

    fn command(&self, role: &str, args: &[&str]) -> Result<String> {
        let output = Command::new(self.0.join(role)).args(args).output()?;
        assert!(output.status.success(), "{output:?}");
        Ok(String::from_utf8(output.stdout)?)
    }

    fn previous_backup(&self) -> Result<()> {
        let output = Command::new(self.0.join("backup"))
            .args(["backup", "41", "100"])
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"durable 41 100 verified-41-2\n");
        Ok(())
    }

    fn open(&self) -> Result<Coordinator> {
        Ok(Coordinator::open(
            &self.0,
            &self.0.join("native"),
            &self.0.join("backup"),
            &self.0.join("alarm-adapter"),
            10,
        )?)
    }

    fn prepare(&self) -> Result<Coordinator> {
        let mut c = self.open()?;
        c.report(true, Some(100), 0)?;
        c.step(1)?;
        Ok(c)
    }

    fn write(&self, seq: i64) -> Result<()> {
        let output = Command::new(self.0.join("native")).arg("write").output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, format!("{seq}\n").as_bytes());
        self.check_live(seq)
    }

    fn check_live(&self, latest: i64) -> Result<()> {
        let live = self.0.join("live");
        let db = sqlite::open(live.join("home.sqlite"))?;
        let mut rows = db.prepare("SELECT seq, file FROM writes ORDER BY seq")?;
        for seq in 1..=latest {
            assert_eq!(rows.next()?, sqlite::State::Row);
            assert_eq!(rows.read::<i64, _>(0)?, seq);
            let name = rows.read::<String, _>(1)?;
            assert_eq!(name, format!("attachment-{seq}.txt"));
            assert_eq!(
                fs::read(live.join(name))?,
                format!("Synthetic attachment for write {seq}\n").as_bytes()
            );
        }
        assert_eq!(rows.next()?, sqlite::State::Done);
        Ok(())
    }

    fn rejected(&self, mut c: Coordinator, next: i64) -> Result<()> {
        assert!(c.step(4).is_err());
        assert!(c.needs_step());
        c.step(5)?;
        assert!(!c.needs_step());
        assert_eq!(fs::read_to_string(self.0.join("cancelled"))?, "1");
        assert!(!self.0.join("off").exists());
        c.visit("awake")?;
        assert_eq!(c.served(), ["awake"]);
        self.write(next)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn planned_sleep_restores_all_acknowledgments_after_live_disk_loss() -> Result<()> {
    let f = Fixture::new()?;
    f.write(3)?;
    let mut c = f.prepare()?;
    for tick in 2..=5 {
        c.step(tick)?;
    }
    assert!(!c.needs_step());
    assert_eq!(fs::read_to_string(f.0.join("off"))?, "1");
    assert!(!Command::new(f.0.join("native"))
        .arg("write")
        .output()?
        .status
        .success());
    drop(c);
    fs::remove_dir_all(f.0.join("live"))?;
    let mut c = f.open()?;
    c.fire(1, 90, 90)?;
    assert!(c.needs_step());
    c.step(91)?;
    assert!(!c.needs_step());
    f.check_live(3)?;
    f.write(4)
}

#[test]
fn pending_interrupted_or_outdated_stage_never_authorizes_sleep() -> Result<()> {
    for fault in ["pending", "interrupt", "write"] {
        let f = Fixture::new()?;
        f.previous_backup()?;
        fs::write(f.0.join("fault"), fault)?;
        let c = f.prepare()?;
        f.rejected(c, if fault == "write" { 4 } else { 3 })?;
        let store = Store::open(&f.0.join("store"))?;
        assert!(store
            .restore_for_sleep(&f.0.join("replacement"), 1, 2)
            .is_err());
        assert!(!f.0.join("replacement").exists());
        assert!(store
            .restore_for_sleep(&f.0.join("replacement"), 41, 2)?
            .covers(41, 2));
    }
    Ok(())
}

#[test]
fn missing_backup_or_alarm_reply_cancels() -> Result<()> {
    for role in ["backup", "alarm-adapter"] {
        let f = Fixture::new()?;
        let path = f.0.join(role);
        fs::remove_file(&path)?;
        symlink("/bin/true", path)?;
        let mut c = f.prepare()?;
        if role == "alarm-adapter" {
            c.step(2)?;
        }
        f.rejected(c, 3)?;
    }
    Ok(())
}

#[test]
fn commit_rechecks_writer_receipt_alarm_and_committed_bytes() -> Result<()> {
    for fault in [
        "write",
        "receipt",
        "alarm",
        "grant",
        "attachment",
        "database",
        "manifest",
    ] {
        let f = Fixture::new()?;
        let mut c = f.prepare()?;
        c.step(2)?;
        c.step(3)?;
        let snapshot = f.0.join("store/committed/1/snapshot");
        match fault {
            "write" => f.write(3)?,
            "receipt" | "alarm" | "grant" => fs::remove_file(f.0.join(fault))?,
            "attachment" => fs::write(snapshot.join("attachment-1.txt"), "damaged")?,
            "database" => fs::write(snapshot.join("home.sqlite"), "damaged")?,
            "manifest" => fs::rename(snapshot.join("manifest"), snapshot.join("pending-manifest"))?,
            _ => unreachable!(),
        }
        f.rejected(c, if fault == "write" { 4 } else { 3 })?;
    }
    Ok(())
}

#[test]
fn old_receipt_with_same_sequence_cannot_authorize_a_new_generation() -> Result<()> {
    let f = Fixture::new()?;
    f.previous_backup()?;
    // Replay the old receipt under a fresh envelope. Even the current
    // generation exists and verifies, so commit must bind the exact token.
    let backup = f.0.join("backup");
    fs::rename(&backup, f.0.join("publish"))?;
    fs::write(
        &backup,
        r#"#!/bin/sh
set -eu
cd "${0%/*}"
old=$(/bin/cat receipt)
./publish "$@" >/dev/null
printf %s "$old" > receipt
echo "durable $2 $3 $old"
"#,
    )?;
    fs::set_permissions(backup, fs::Permissions::from_mode(0o700))?;
    let mut c = f.prepare()?;
    c.step(2)?;
    c.step(3)?;
    let store = Store::open(&f.0.join("store"))?;
    assert!(store
        .restore_for_sleep(&f.0.join("trial-replay"), 1, 2)?
        .covers(1, 2));
    f.rejected(c, 3)
}

#[test]
fn a_backup_covering_new_activity_cannot_renew_consent() -> Result<()> {
    let f = Fixture::new()?;
    f.write(3)?;
    f.write(4)?;
    assert_eq!(
        f.command("native", &["prepare", "1"])?,
        "accepted 1 20 100\n"
    );
    f.write(5)?;
    let backup = f.command("backup", &["backup", "1", "100"])?;
    let id = backup.trim_end().strip_prefix("durable 1 100 ").unwrap();
    assert_eq!(id, "verified-1-5");
    assert_eq!(
        f.command("alarm-adapter", &["arm", "1", "100", "90"])?,
        "confirmed 1 100 90\n"
    );
    let commit = ["commit", "1", "20", "100", id];
    let reply = f.command("native", &commit)?;
    let state = f.command("native", &["inspect", "1"])?;
    println!("{backup}{reply}{state}");
    assert_eq!(reply, "refused 1\n");
    assert_eq!(state, "running 1\n");
    assert!(!Command::new(f.0.join("native"))
        .args(["prepare", "1"])
        .output()?
        .status
        .success());
    assert_eq!(f.command("native", &commit)?, "refused 1\n");
    f.check_live(5)?;
    f.write(6)
}

#[test]
fn activity_before_backup_cancels_then_fresh_consent_can_sleep() -> Result<()> {
    let f = Fixture::new()?;
    f.write(3)?;
    f.write(4)?;
    let mut c = f.prepare()?;
    f.write(5)?;
    c.step(2)?;
    c.step(3)?;
    f.rejected(c, 6)?;

    let mut c = f.open()?;
    c.report(true, Some(100), 6)?;
    for tick in 7..=11 {
        c.step(tick)?;
    }
    assert!(!c.needs_step());
    assert_eq!(f.command("native", &["inspect", "2"])?, "off 2\n");
    Ok(())
}

#[test]
fn resume_does_not_reactivate_consumed_consent() -> Result<()> {
    let f = Fixture::new()?;
    let mut c = f.prepare()?;
    for tick in 2..=5 {
        c.step(tick)?;
    }
    c.visit("wake")?;
    c.step(6)?;
    assert_eq!(c.served(), ["wake"]);
    assert_eq!(
        f.command("native", &["commit", "1", "20", "100", "verified-1-2"])?,
        "refused 1\n"
    );
    f.write(3)
}
