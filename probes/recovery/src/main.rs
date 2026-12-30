use sqlite::{Connection, OpenFlags, State};
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const DB: &str = "home.sqlite";

struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> Result<Self> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = parent.join(format!("recovery-{}-{stamp}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Home {
    disk: PathBuf,
    db: Connection,
    acknowledged: i64,
}

fn attachment(seq: i64) -> String {
    format!("attachment-{seq}.txt")
}

fn content(seq: i64) -> String {
    format!("Synthetic attachment for write {seq}\n")
}

fn expect_scalar(db: &Connection, query: &str, expected: &str) -> Result<()> {
    let mut stmt = db.prepare(query)?;
    if stmt.next()? != State::Row
        || stmt.read::<String, _>(0)? != expected
        || stmt.next()? != State::Done
    {
        return Err(format!("unexpected result for {query}").into());
    }
    Ok(())
}

impl Home {
    fn new(root: &Path) -> Result<Self> {
        let disk = root.join("live");
        fs::create_dir(&disk)?;
        let db = sqlite::open(disk.join(DB))?;
        expect_scalar(&db, "PRAGMA journal_mode=WAL", "wal")?;
        db.execute(
            "PRAGMA wal_autocheckpoint=0;
             CREATE TABLE writes(seq INTEGER PRIMARY KEY, file TEXT NOT NULL)",
        )?;
        Ok(Self {
            disk,
            db,
            acknowledged: 0,
        })
    }

    fn write(&mut self) -> Result<i64> {
        let seq = self.acknowledged + 1;
        let file = attachment(seq);
        fs::write(self.disk.join(&file), content(seq))?;
        self.db
            .execute(format!("INSERT INTO writes VALUES ({seq}, '{file}')"))?;
        self.acknowledged = seq;
        Ok(seq)
    }

    // The only writer stays idle while SQLite snapshots committed WAL frames
    // and we copy the matching attachment set.
    fn snapshot(&self, candidate: &Path) -> Result<()> {
        fs::create_dir(candidate)?;
        let mut vacuum = self.db.prepare("VACUUM INTO ?")?;
        vacuum.bind((
            1,
            candidate.join(DB).to_str().ok_or("invalid snapshot path")?,
        ))?;
        vacuum.next()?;
        for seq in 1..=self.acknowledged {
            let file = attachment(seq);
            fs::copy(self.disk.join(&file), candidate.join(file))?;
        }
        fs::write(
            candidate.join("manifest"),
            manifest(candidate, self.acknowledged)?,
        )?;
        Ok(())
    }
}

fn files(last: i64) -> impl Iterator<Item = String> {
    std::iter::once(DB.to_owned()).chain((1..=last).map(attachment))
}

fn manifest(dir: &Path, last: i64) -> Result<String> {
    let output = Command::new("sha256sum")
        .current_dir(dir)
        .args(files(last))
        .output()?;
    if !output.status.success() {
        return Err("cannot checksum generation".into());
    }
    Ok(format!(
        "last {last}\n{}",
        std::str::from_utf8(&output.stdout)?
    ))
}

fn check_rows(dir: &Path) -> Result<i64> {
    let db = Connection::open_with_flags(dir.join(DB), OpenFlags::new().with_read_only())?;
    expect_scalar(&db, "PRAGMA integrity_check", "ok")?;
    let mut rows = db.prepare("SELECT seq, file FROM writes ORDER BY seq")?;
    let mut last = 0;
    while rows.next()? == State::Row {
        let seq = rows.read::<i64, _>(0)?;
        let file = rows.read::<String, _>(1)?;
        if seq != last + 1
            || file != attachment(seq)
            || fs::read(dir.join(file))? != content(seq).as_bytes()
        {
            return Err(format!("invalid write {seq}").into());
        }
        last = seq;
    }
    Ok(last)
}

// Verify in isolation. Never interpret manifest text as a path or let a
// sidecar from the source directory participate in recovery.
fn restore(generation: &Path, destination: &Path) -> Result<i64> {
    if destination.exists() && fs::read_dir(destination)?.next().is_some() {
        return Err("restore requires an empty directory".into());
    }
    let staged = Scratch::new(destination.parent().ok_or("missing restore parent")?)?;
    let manifest_path = generation.join("manifest");
    if !manifest_path.symlink_metadata()?.is_file() {
        return Err("expected regular manifest".into());
    }
    let expected = fs::read_to_string(manifest_path)?;
    let last: i64 = expected
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("last "))
        .ok_or("invalid manifest")?
        .parse()?;
    if last < 1 {
        return Err("empty generation".into());
    }
    for file in files(last) {
        let source = generation.join(&file);
        if !source.symlink_metadata()?.is_file() {
            return Err("expected regular file".into());
        }
        fs::copy(source, staged.0.join(file))?;
    }
    if manifest(&staged.0, last)? != expected || check_rows(&staged.0)? != last {
        return Err("generation verification failed".into());
    }
    fs::rename(&staged.0, destination)?;
    Ok(last)
}

fn publish(home: &Home, candidate: &Path, backup: &Path) -> Result<()> {
    let trial = Scratch::new(candidate.parent().ok_or("missing backup parent")?)?;
    if restore(candidate, &trial.0)? != home.acknowledged {
        return Err("backup is stale".into());
    }
    fs::rename(candidate, backup)?;
    Ok(())
}

fn planned_stop(running: &mut Option<Home>, candidate: &Path, backup: &Path) -> Result<()> {
    publish(
        running.as_ref().ok_or("already stopped")?,
        candidate,
        backup,
    )?;
    *running = None;
    Ok(())
}

fn main() -> Result<()> {
    for clean_stop in [true, false] {
        let root = Scratch::new(&std::env::temp_dir())?;
        let mut home = Home::new(&root.0)?;
        home.write()?;
        let mut acknowledged = home.write()?;
        let candidate = root.0.join("candidate");
        let good = root.0.join("verified");
        home.snapshot(&candidate)?;
        let disk = home.disk.clone();
        let scenario = if clean_stop {
            planned_stop(&mut Some(home), &candidate, &good)?;
            fs::remove_dir_all(disk)?;
            "clean stop"
        } else {
            publish(&home, &candidate, &good)?;
            acknowledged = home.write()?;
            // Unlink the live files while SQLite is still open.
            fs::remove_dir_all(disk)?;
            drop(home);
            "lost disk"
        };
        let recovered = restore(&good, &root.0.join("replacement"))?;
        println!("{scenario}: acknowledged={acknowledged} recovered={recovered}");
    }

    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    home.write()?;
    let candidate = root.0.join("candidate");
    let good = root.0.join("verified-1");
    home.snapshot(&candidate)?;
    publish(&home, &candidate, &good)?;
    home.write()?;
    home.snapshot(&candidate)?;
    fs::write(candidate.join(attachment(1)), "damaged")?;
    let mut running = Some(home);
    if planned_stop(&mut running, &candidate, &root.0.join("verified-2")).is_ok() {
        return Err("accepted a corrupt backup".into());
    }
    let next = running.as_mut().ok_or("writer stopped")?.write()?;
    let previous = restore(&good, &root.0.join("replacement"))?;
    println!(
        "corrupt backup: stop blocked, next acknowledged={next}, previous recovered={previous}"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
