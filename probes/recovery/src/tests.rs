use super::*;

#[test]
fn clean_stop_recovers_all_acknowledged_writes_without_live_disk() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let disk = home.disk.clone();
    let mut store = Store::create(&root.0.join("store"))?;
    let replacement = root.0.join("replacement");
    home.write()?;
    assert_eq!(home.write()?, 2);
    store.stage(&home, 7)?;
    let mut running = Some(home);
    let receipt = planned_stop(&mut running, &mut store, 7)?;
    assert_eq!(receipt.generation(), 7);
    assert_eq!(receipt.acknowledged(), 2);
    assert_eq!(receipt.recovered(), 2);
    assert!(receipt.covers(7, 2));
    assert!(!receipt.covers(8, 2));
    assert!(!receipt.covers(7, 3));
    assert!(running.is_none());
    fs::remove_dir_all(disk)?;

    fs::create_dir(&replacement)?;
    assert!(store.restore_for_sleep(&replacement, 7, 1).is_err());
    assert!(fs::read_dir(&replacement)?.next().is_none());
    assert!(store.restore_for_sleep(&replacement, 7, 2)?.covers(7, 2));
    let db = sqlite::open(replacement.join(DB))?;
    expect_scalar(
        &db,
        "SELECT group_concat(seq) FROM (SELECT seq FROM writes ORDER BY seq)",
        "1,2",
    )?;
    for seq in [1, 2] {
        assert_eq!(
            fs::read_to_string(replacement.join(format!("attachment-{seq}.txt")))?,
            format!("Synthetic attachment for write {seq}\n")
        );
    }
    assert!(store.restore_for_sleep(&replacement, 7, 2).is_err());
    Ok(())
}

#[test]
fn disk_loss_loses_only_the_write_after_the_snapshot() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let mut store = Store::create(&root.0.join("store"))?;
    let replacement = root.0.join("replacement");
    home.write()?;
    home.write()?;
    store.stage(&home, 7)?;
    let receipt = store.publish(&home, 7)?;
    assert_eq!(home.write()?, 3);
    expect_scalar(&home.db, "SELECT max(seq) FROM writes", "3")?;
    fs::remove_dir_all(&home.disk)?;
    drop(home);

    assert!(!receipt.covers(7, 3));
    assert!(store.restore_for_sleep(&replacement, 7, 3).is_err());
    assert!(!replacement.exists());
    assert_eq!(store.restore_committed(&replacement, 7, None)?, 2);
    assert!(!replacement.join(attachment(3)).exists());
    Ok(())
}

#[test]
fn failed_verification_keeps_writer_and_previous_generation() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let mut store = Store::create(&root.0.join("store"))?;
    let next = store.committed(8);
    home.write()?;
    store.stage(&home, 7)?;
    store.publish(&home, 7)?;
    home.write()?;
    store.stage(&home, 8)?;
    fs::remove_file(store.staging(8).join(attachment(1)))?;

    let mut running = Some(home);
    assert!(planned_stop(&mut running, &mut store, 8).is_err());
    assert!(!next.exists());
    assert_eq!(running.unwrap().write()?, 3);
    assert_eq!(
        store.restore_committed(&root.0.join("replacement"), 7, None)?,
        1
    );
    Ok(())
}

#[test]
fn stale_generation_cannot_authorize_stop() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    home.write()?;
    let mut store = Store::create(&root.0.join("store"))?;
    assert!(store.stage(&home, 0).is_err());
    store.stage(&home, 7)?;
    let mut running = Some(home);
    assert!(planned_stop(&mut running, &mut store, 0).is_err());
    assert!(planned_stop(&mut running, &mut store, 8).is_err());
    assert!(!store.committed(7).exists());
    assert_eq!(running.as_mut().unwrap().write()?, 2);
    assert!(planned_stop(&mut running, &mut store, 7).is_err());
    assert!(!store.committed(7).exists());
    assert_eq!(running.unwrap().write()?, 3);
    Ok(())
}

#[test]
fn damaged_generations_leave_destination_empty() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    home.write()?;
    home.write()?;
    let destination = root.0.join("replacement");
    fs::create_dir(&destination)?;
    for fault in [
        "manifest",
        "generation",
        "missing",
        "checksum",
        "database",
        "content",
        "reference",
        "gap",
        "truncated",
        "orphan",
        "nul",
        "binary",
        "fractional",
    ] {
        let mut store = Store::create(&root.0.join(fault))?;
        store.stage(&home, 7)?;
        store.publish(&home, 7)?;
        let backup = store.committed(7).join("snapshot");
        match fault {
            "manifest" => fs::remove_file(backup.join("manifest"))?,
            "generation" => {
                let path = backup.join("manifest");
                let text = fs::read_to_string(&path)?;
                fs::write(path, text.strip_prefix("generation 7\n").unwrap())?;
            }
            "missing" => fs::remove_file(backup.join(attachment(2)))?,
            "checksum" => fs::write(backup.join("manifest"), "generation 7\nlast 2\n")?,
            "database" => fs::write(backup.join(DB), "not SQLite")?,
            "content" => fs::write(backup.join(attachment(1)), content(2))?,
            "reference" => sqlite::open(backup.join(DB))?
                .execute("UPDATE writes SET file = 'attachment-2.txt' WHERE seq = 1")?,
            "gap" => sqlite::open(backup.join(DB))?.execute("DELETE FROM writes WHERE seq = 1")?,
            "truncated" => {
                sqlite::open(backup.join(DB))?.execute("DELETE FROM writes WHERE seq = 2")?
            }
            "orphan" => fs::write(backup.join(attachment(3)), content(3))?,
            "nul" => sqlite::open(backup.join(DB))?
                .execute("UPDATE writes SET file = file || char(0) || 'tail'")?,
            "binary" => sqlite::open(backup.join(DB))?
                .execute("UPDATE writes SET file = CAST(file AS BLOB)")?,
            "fractional" => sqlite::open(backup.join(DB))?.execute(
                "ALTER TABLE writes RENAME TO original;
                 CREATE TABLE writes AS SELECT seq + 0.5 AS seq, file FROM original",
            )?,
            _ => unreachable!(),
        }
        // Even matching checksums cannot make a broken snapshot usable.
        if !matches!(fault, "manifest" | "generation" | "missing" | "checksum") {
            fs::write(backup.join("manifest"), manifest(&backup, 7, 2)?)?;
        }
        assert!(
            store.restore_for_sleep(&destination, 7, 2).is_err(),
            "{fault}"
        );
        assert!(fs::read_dir(&destination)?.next().is_none(), "{fault}");
    }
    Ok(())
}

#[test]
fn unpublished_staging_cannot_restore_for_sleep() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let latest = home.write()?;
    let mut store = Store::create(&root.0.join("store"))?;
    store.stage(&home, 11)?;
    let destination = root.0.join("replacement");
    let mut reopened = Store::open(&store.root)?;
    assert!(reopened.publish(&home, 11).is_err());
    let result = reopened.restore_for_sleep(&destination, 11, latest);
    assert!(result.is_err(), "{result:?}");
    assert!(!destination.exists());
    Ok(())
}

#[test]
fn staging_cannot_publish_to_itself() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    home.write()?;
    let mut store = Store::create(&root.0.join("store"))?;
    store.stage(&home, 11)?;
    let committed = store.root.join("committed");
    fs::remove_dir(&committed)?;
    std::os::unix::fs::symlink(store.root.join("staging"), &committed)?;
    let result = store.publish(&home, 11);
    assert!(result.is_err(), "{result:?}");
    assert_eq!(home.write()?, 2);
    Ok(())
}

#[test]
fn interrupted_publication_cannot_be_replaced_or_aliased() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let latest = home.write()?;
    let mut store = Store::create(&root.0.join("store"))?;
    store.stage(&home, 10)?;
    store.publish(&home, 10)?;
    assert!(store.stage(&home, 10).is_err());
    store.stage(&home, 11)?;
    // A crash after reservation leaves an empty generation.
    let slot = store.committed(11);
    fs::create_dir(&slot)?;
    assert!(store.publish(&home, 11).is_err());
    let dest = root.0.join("replacement");
    assert!(store.restore_for_sleep(&dest, 11, latest).is_err());
    std::os::unix::fs::symlink(store.staging(11), slot.join("snapshot"))?;
    assert!(store.restore_for_sleep(&dest, 11, latest).is_err());
    assert!(store
        .restore_for_sleep(&store.staging(12), 10, latest)
        .is_err());
    assert!(!store.staging(12).exists());
    assert!(!dest.exists());
    assert_eq!(home.write()?, 2);
    assert!(store.restore_for_sleep(&dest, 10, latest)?.covers(10, 1));
    Ok(())
}

#[test]
fn moving_unpublished_files_does_not_commit_them() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let latest = home.write()?;
    let mut store = Store::create(&root.0.join("store"))?;
    store.stage(&home, 11)?;
    fs::create_dir(store.committed(11))?;
    fs::rename(store.staging(11), store.committed(11).join("snapshot"))?;
    let reopened = Store::open(&store.root)?;
    let destination = root.0.join("replacement");
    assert!(reopened
        .restore_for_sleep(&destination, 11, latest)
        .is_err());
    assert!(!destination.exists());
    Ok(())
}

#[test]
fn a_link_to_live_data_cannot_authorize_sleep() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    home.write()?;
    let mut store = Store::create(&root.0.join("store"))?;
    store.stage(&home, 11)?;
    let staged = store.staging(11).join(attachment(1));
    fs::remove_file(&staged)?;
    fs::hard_link(home.disk.join(attachment(1)), staged)?;
    assert!(store.publish(&home, 11).is_err());
    assert_eq!(home.write()?, 2);
    Ok(())
}
