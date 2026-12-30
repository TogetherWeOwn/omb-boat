use super::*;

#[test]
fn clean_stop_recovers_all_acknowledged_writes_without_live_disk() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let disk = home.disk.clone();
    let candidate = root.0.join("candidate");
    let backup = root.0.join("backup");
    let replacement = root.0.join("replacement");
    home.write()?;
    assert_eq!(home.write()?, 2);
    home.snapshot(&candidate)?;
    let mut running = Some(home);
    planned_stop(&mut running, &candidate, &backup)?;
    assert!(running.is_none());
    fs::remove_dir_all(disk)?;

    fs::create_dir(&replacement)?;
    assert_eq!(restore(&backup, &replacement)?, 2);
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
    assert!(restore(&backup, &replacement).is_err());
    Ok(())
}

#[test]
fn disk_loss_loses_only_the_write_after_the_snapshot() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let candidate = root.0.join("candidate");
    let backup = root.0.join("backup");
    let replacement = root.0.join("replacement");
    home.write()?;
    home.write()?;
    home.snapshot(&candidate)?;
    publish(&home, &candidate, &backup)?;
    assert_eq!(home.write()?, 3);
    expect_scalar(&home.db, "SELECT max(seq) FROM writes", "3")?;
    fs::remove_dir_all(&home.disk)?;
    drop(home);

    assert_eq!(restore(&backup, &replacement)?, 2);
    assert!(!replacement.join(attachment(3)).exists());
    Ok(())
}

#[test]
fn failed_verification_keeps_writer_and_previous_generation() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    let candidate = root.0.join("candidate");
    let good = root.0.join("first");
    let next = root.0.join("second");
    home.write()?;
    home.snapshot(&candidate)?;
    publish(&home, &candidate, &good)?;
    home.write()?;
    home.snapshot(&candidate)?;
    fs::remove_file(candidate.join(attachment(1)))?;

    let mut running = Some(home);
    assert!(planned_stop(&mut running, &candidate, &next).is_err());
    assert!(!next.exists());
    assert_eq!(running.unwrap().write()?, 3);
    assert_eq!(restore(&good, &root.0.join("replacement"))?, 1);
    Ok(())
}

#[test]
fn stale_generation_cannot_authorize_stop() -> Result<()> {
    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    home.write()?;
    let candidate = root.0.join("candidate");
    home.snapshot(&candidate)?;
    home.write()?;
    let mut running = Some(home);
    assert!(planned_stop(&mut running, &candidate, &root.0.join("backup")).is_err());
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
        "missing",
        "checksum",
        "database",
        "content",
        "reference",
    ] {
        let backup = root.0.join(fault);
        home.snapshot(&backup)?;
        match fault {
            "manifest" => fs::remove_file(backup.join("manifest"))?,
            "missing" => fs::remove_file(backup.join(attachment(2)))?,
            "checksum" => fs::write(backup.join("manifest"), "last 2\n")?,
            "database" => fs::write(backup.join(DB), "not SQLite")?,
            "content" => fs::write(backup.join(attachment(1)), content(2))?,
            "reference" => sqlite::open(backup.join(DB))?
                .execute("UPDATE writes SET file = 'attachment-2.txt' WHERE seq = 1")?,
            _ => unreachable!(),
        }
        // Even matching checksums cannot make a broken snapshot usable.
        if matches!(fault, "database" | "content" | "reference") {
            fs::write(backup.join("manifest"), manifest(&backup, 2)?)?;
        }
        assert!(restore(&backup, &destination).is_err(), "{fault}");
        assert!(fs::read_dir(&destination)?.next().is_none(), "{fault}");
    }
    Ok(())
}
