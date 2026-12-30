use super::{Home, Result, Scratch, Store};
use std::fs;
use std::path::Path;
use std::process::{self, Command};

#[test]
fn interrupted_staging_preserves_published_generation() -> Result<()> {
    const CHILD: &str = "RECOVERY_DRILL_WRITER";
    const INTERRUPTED: i32 = 42;

    if std::env::var_os(CHILD).as_deref() == Some(std::env::current_dir()?.as_os_str()) {
        // Only write inside a new directory. Leave cleanup to the parent.
        let root = Path::new("fixture");
        fs::create_dir(root)?;
        let mut home = Home::new(root)?;
        home.write()?;
        let acknowledged = home.write()?;
        let mut store = Store::create(&root.join("store"))?;
        store.stage(&home, 41)?;
        let receipt = store.publish(&home, 41)?;
        assert!(receipt.covers(41, acknowledged));

        let latest = home.write()?;
        assert!(!receipt.covers(41, latest));
        fs::write(root.join("latest"), latest.to_string())?;
        store.stage(&home, 42)?;
        // Exit before publication, without closing SQLite or running destructors.
        process::exit(INTERRUPTED);
    }

    let scratch = Scratch::new(&std::env::temp_dir())?;
    let status = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "restart::interrupted_staging_preserves_published_generation",
        ])
        .env(CHILD, scratch.0.canonicalize()?)
        .current_dir(&scratch.0)
        .status()?;
    assert_eq!(status.code(), Some(INTERRUPTED));

    let root = scratch.0.join("fixture");
    fs::remove_dir_all(root.join("live"))?;
    let latest = fs::read_to_string(root.join("latest"))?.parse::<i64>()?;
    assert_eq!(latest, 3);
    let store = Store::open(&root.join("store"))?;
    assert!(store.staging(42).is_dir());
    assert!(Store::open(&store.staging(42)).is_err());
    let replacement = root.join("replacement");
    assert!(store.restore_for_sleep(&replacement, 42, latest).is_err());
    assert!(Home::restart(&store, &replacement, 42, latest).is_err());
    assert!(store.restore_for_sleep(&replacement, 41, latest).is_err());
    assert!(store.restore_for_sleep(&replacement, 42, 2).is_err());
    assert!(!replacement.exists());

    let receipt = store.restore_for_sleep(&replacement, 41, 2)?;
    assert_eq!(receipt.generation(), 41);
    assert_eq!(receipt.acknowledged(), 2);
    assert_eq!(receipt.recovered(), 2);
    assert!(!receipt.covers(41, latest));
    assert!(!receipt.covers(42, latest));
    assert_eq!(
        fs::read_to_string(replacement.join("attachment-2.txt"))?,
        "Synthetic attachment for write 2\n"
    );
    assert!(!replacement.join("attachment-3.txt").exists());
    Ok(())
}

#[test]
fn restart_restores_latest_write_and_can_resume_writing() -> Result<()> {
    let scratch = Scratch::new(&std::env::temp_dir())?;
    let root = &scratch.0;
    let backup = root.join("store");
    let latest = {
        let mut store = Store::create(&backup)?;
        let mut home = Home::new(root)?;
        home.write()?;
        let latest = home.write()?;
        store.stage(&home, 17)?;
        store.publish(&home, 17)?;
        latest
    };
    fs::remove_dir_all(root.join("live"))?;

    let replacement = root.join("replacement");
    let mut store = Store::open(&backup)?;
    let mut restarted = Home::restart(&store, &replacement, 17, latest)?;
    assert_eq!(restarted.write()?, 3);
    store.stage(&restarted, 18)?;
    let receipt = store.publish(&restarted, 18)?;
    assert!(receipt.covers(18, 3));
    drop(restarted);
    fs::remove_dir_all(replacement)?;

    let restored = root.join("restored");
    let reopened = Store::open(&backup)?;
    assert_eq!(reopened.restore_for_sleep(&restored, 18, 3)?.recovered(), 3);
    let db = sqlite::open(restored.join("home.sqlite"))?;
    let mut rows = db.prepare("SELECT seq, file FROM writes ORDER BY seq")?;
    for seq in [1_i64, 2, 3] {
        assert_eq!(rows.next()?, sqlite::State::Row);
        assert_eq!(rows.read::<i64, _>(0)?, seq);
        let file = rows.read::<String, _>(1)?;
        assert_eq!(file, format!("attachment-{seq}.txt"));
        assert_eq!(
            fs::read_to_string(restored.join(file))?,
            format!("Synthetic attachment for write {seq}\n")
        );
    }
    assert_eq!(rows.next()?, sqlite::State::Done);
    Ok(())
}
