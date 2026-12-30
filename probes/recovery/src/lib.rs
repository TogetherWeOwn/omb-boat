use sqlite::{Connection, OpenFlags, State, Type};
use std::error::Error;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
const PENDING: &str = "pending-manifest";
const COMMITTED: &str = "manifest";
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

/// Evidence from a successful restore of a synthetic generation.
#[derive(Debug)]
pub struct RecoveryReceipt {
    generation: u64,
    acknowledged: i64,
    recovered: i64,
}

impl RecoveryReceipt {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn acknowledged(&self) -> i64 {
        self.acknowledged
    }

    pub fn recovered(&self) -> i64 {
        self.recovered
    }

    /// Check again at the stop handoff in case the attempt or writer advanced.
    pub fn covers(&self, generation: u64, latest: i64) -> bool {
        self.generation == generation && self.acknowledged == latest && self.recovered == latest
    }
}

/// Single synthetic writer in a disposable directory.
pub struct Home {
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
    pub fn new(root: &Path) -> Result<Self> {
        let disk = root.join("live");
        fs::create_dir(&disk)?;
        let home = Self::open(&disk, OpenFlags::new().with_create(), 0)?;
        home.db
            .execute("CREATE TABLE writes(seq INTEGER PRIMARY KEY, file TEXT NOT NULL)")?;
        Ok(home)
    }

    fn open(disk: &Path, flags: OpenFlags, acknowledged: i64) -> Result<Self> {
        let db = Connection::open_with_flags(disk.join(DB), flags.with_read_write())?;
        expect_scalar(&db, "PRAGMA journal_mode=WAL", "wal")?;
        db.execute("PRAGMA wal_autocheckpoint=0")?;
        Ok(Self {
            disk: disk.to_owned(),
            db,
            acknowledged,
        })
    }

    /// Reattach the sole writer between foreground commands. The controller
    /// must hold its writer lock and supply the last acknowledged sequence.
    pub fn reopen_live(root: &Path, latest: i64) -> Result<Self> {
        let disk = root.join("live");
        if check_rows(&disk)? != latest {
            return Err("live writes disagree with acknowledgment".into());
        }
        Self::open(&disk, OpenFlags::new(), latest)
    }

    /// Reopen a verified replacement and continue the synthetic write sequence.
    pub fn restart(
        store: &Store,
        destination: &Path,
        generation: u64,
        latest: i64,
    ) -> Result<Self> {
        let receipt = store.restore_for_sleep(destination, generation, latest)?;
        Self::open(destination, OpenFlags::new(), receipt.recovered())
    }

    pub fn write(&mut self) -> Result<i64> {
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
    fn snapshot(&self, candidate: &Path, generation: u64) -> Result<()> {
        if generation == 0 {
            return Err("missing generation".into());
        }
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
            candidate.join(PENDING),
            manifest(candidate, generation, self.acknowledged)?,
        )?;
        Ok(())
    }
}

fn files(last: i64) -> impl Iterator<Item = String> {
    std::iter::once(DB.to_owned()).chain((1..=last).map(attachment))
}

fn manifest(dir: &Path, generation: u64, last: i64) -> Result<String> {
    let output = Command::new("sha256sum")
        .current_dir(dir)
        .args(files(last))
        .output()?;
    if !output.status.success() {
        return Err("cannot checksum generation".into());
    }
    Ok(format!(
        "generation {generation}\nlast {last}\n{}",
        std::str::from_utf8(&output.stdout)?
    ))
}

fn check_rows(dir: &Path) -> Result<i64> {
    let db = Connection::open_with_flags(dir.join(DB), OpenFlags::new().with_read_only())?;
    expect_scalar(&db, "PRAGMA integrity_check", "ok")?;
    let mut rows = db.prepare("SELECT seq, file FROM writes ORDER BY seq")?;
    let mut last = 0;
    while rows.next()? == State::Row {
        if rows.column_type(0)? != Type::Integer || rows.column_type(1)? != Type::String {
            return Err("invalid write types".into());
        }
        let seq = rows.read::<i64, _>(0)?;
        let file = attachment(seq);
        if seq != last + 1
            || rows.read::<Vec<u8>, _>(1)? != file.as_bytes()
            || fs::read(dir.join(file))? != content(seq).as_bytes()
        {
            return Err(format!("invalid write {seq}").into());
        }
        last = seq;
    }
    Ok(last)
}

fn require_independent_file(path: &Path) -> Result<()> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err("expected an independent regular file".into());
    }
    Ok(())
}

// Verify in isolation. Never interpret manifest text as a path or let a
// sidecar from the source directory participate in recovery.
fn restore(
    backup: &Path,
    manifest_name: &str,
    destination: &Path,
    generation: u64,
    latest: Option<i64>,
) -> Result<i64> {
    if generation == 0 || !backup.symlink_metadata()?.is_dir() {
        return Err("missing generation".into());
    }
    if destination.is_symlink()
        || (destination.exists() && fs::read_dir(destination)?.next().is_some())
    {
        return Err("restore requires an empty directory".into());
    }
    let staged = Scratch::new(destination.parent().ok_or("missing restore parent")?)?;
    let manifest_path = backup.join(manifest_name);
    require_independent_file(&manifest_path)?;
    let expected = fs::read_to_string(manifest_path)?;
    let last: i64 = expected
        .lines()
        .nth(1)
        .and_then(|line| line.strip_prefix("last "))
        .ok_or("invalid manifest")?
        .parse()?;
    let entries = fs::read_dir(backup)?.try_fold(0_u64, |count, entry| entry.map(|_| count + 1))?;
    // The generation contains exactly the database, manifest and one file per write.
    if last < 1 || last as u64 + 2 != entries {
        return Err("inconsistent generation contents".into());
    }
    for file in files(last) {
        let source = backup.join(&file);
        require_independent_file(&source)?;
        fs::copy(source, staged.0.join(file))?;
    }
    if manifest(&staged.0, generation, last)? != expected {
        return Err("generation manifest mismatch".into());
    }
    let recovered = check_rows(&staged.0)?;
    if recovered != last || latest.is_some_and(|ack| ack != recovered) {
        return Err("generation verification failed".into());
    }
    fs::rename(&staged.0, destination)?;
    Ok(recovered)
}

/// A single controller owns a disposable backup tree. Reopening it abandons
/// any in-flight attempt, even if all snapshot files made it to disk.
pub struct Store {
    root: PathBuf,
    pending: Option<u64>,
}

fn directory(path: &Path) -> Result<PathBuf> {
    let absolute = std::env::current_dir()?.join(path);
    if !absolute.is_dir() || absolute.canonicalize()? != absolute {
        return Err("expected a directory without aliases".into());
    }
    Ok(absolute)
}

impl Store {
    pub fn create(root: &Path) -> Result<Self> {
        fs::create_dir(root)?;
        let root = directory(root)?;
        fs::create_dir(root.join("staging"))?;
        fs::create_dir(root.join("committed"))?;
        Self::open(&root)
    }

    pub fn open(root: &Path) -> Result<Self> {
        let root = directory(root)?;
        directory(&root.join("staging"))?;
        directory(&root.join("committed"))?;
        Ok(Self {
            root,
            pending: None,
        })
    }

    fn staging(&self, generation: u64) -> PathBuf {
        self.root.join("staging").join(generation.to_string())
    }

    fn committed(&self, generation: u64) -> PathBuf {
        self.root.join("committed").join(generation.to_string())
    }

    pub fn stage(&mut self, home: &Home, generation: u64) -> Result<()> {
        self.pending = None;
        directory(&self.root.join("staging"))?;
        directory(&self.root.join("committed"))?;
        if self.committed(generation).try_exists()? {
            return Err("generation already reserved".into());
        }
        home.snapshot(&self.staging(generation), generation)?;
        self.pending = Some(generation);
        Ok(())
    }

    pub fn publish(&mut self, home: &Home, generation: u64) -> Result<RecoveryReceipt> {
        if self.pending != Some(generation) {
            return Err("no matching staged attempt".into());
        }
        let candidate = directory(&self.staging(generation))?;
        let trial = Scratch::new(&self.root)?;
        let recovered = restore(
            &candidate,
            PENDING,
            &trial.0,
            generation,
            Some(home.acknowledged),
        )?;

        // Reserve without replacing even an empty directory. Only the final
        // rename makes the verified snapshot visible to restart.
        directory(&self.root.join("committed"))?;
        let committed = self.committed(generation);
        fs::create_dir(&committed)?;
        let snapshot = committed.join("snapshot");
        fs::rename(candidate, &snapshot)?;
        fs::rename(snapshot.join(PENDING), snapshot.join(COMMITTED))?;
        self.pending = None;
        Ok(RecoveryReceipt {
            generation,
            acknowledged: home.acknowledged,
            recovered,
        })
    }

    fn restore_committed(
        &self,
        destination: &Path,
        generation: u64,
        latest: Option<i64>,
    ) -> Result<i64> {
        let backup = directory(&self.committed(generation).join("snapshot"))?;
        let parent = directory(destination.parent().ok_or("missing restore parent")?)?;
        let target = parent.join(destination.file_name().ok_or("missing restore name")?);
        if target.starts_with(&self.root) {
            return Err("replacement must be outside the store".into());
        }
        restore(&backup, COMMITTED, &target, generation, latest)
    }

    pub fn restore_for_sleep(
        &self,
        destination: &Path,
        generation: u64,
        latest: i64,
    ) -> Result<RecoveryReceipt> {
        let recovered = self.restore_committed(destination, generation, Some(latest))?;
        Ok(RecoveryReceipt {
            generation,
            acknowledged: latest,
            recovered,
        })
    }
}

fn planned_stop(
    running: &mut Option<Home>,
    store: &mut Store,
    generation: u64,
) -> Result<RecoveryReceipt> {
    let home = running.as_ref().ok_or("already stopped")?;
    let receipt = store.publish(home, generation)?;
    if !receipt.covers(generation, home.acknowledged) {
        return Err("backup is stale".into());
    }
    *running = None;
    Ok(receipt)
}

pub fn drill() -> Result<()> {
    for clean_stop in [true, false] {
        let root = Scratch::new(&std::env::temp_dir())?;
        let mut home = Home::new(&root.0)?;
        home.write()?;
        let mut acknowledged = home.write()?;
        let mut store = Store::create(&root.0.join("store"))?;
        store.stage(&home, 1)?;
        let disk = home.disk.clone();
        let scenario = if clean_stop {
            planned_stop(&mut Some(home), &mut store, 1)?;
            fs::remove_dir_all(disk)?;
            "clean stop"
        } else {
            store.publish(&home, 1)?;
            acknowledged = home.write()?;
            // Unlink the live files while SQLite is still open.
            fs::remove_dir_all(disk)?;
            drop(home);
            "lost disk"
        };
        let replacement = root.0.join("replacement");
        let recovered = if clean_stop {
            let mut restarted =
                Home::restart(&Store::open(&store.root)?, &replacement, 1, acknowledged)?;
            let recovered = restarted.acknowledged;
            println!(
                "restart: generation=1 next acknowledged={}",
                restarted.write()?
            );
            recovered
        } else {
            if store
                .restore_for_sleep(&replacement, 1, acknowledged)
                .is_ok()
            {
                return Err("accepted a backup missing the last write".into());
            }
            store.restore_committed(&replacement, 1, None)?
        };
        println!("{scenario}: acknowledged={acknowledged} recovered={recovered}");
    }

    let root = Scratch::new(&std::env::temp_dir())?;
    let mut home = Home::new(&root.0)?;
    home.write()?;
    let mut store = Store::create(&root.0.join("store"))?;
    store.stage(&home, 1)?;
    store.publish(&home, 1)?;
    home.write()?;
    store.stage(&home, 2)?;
    fs::write(store.staging(2).join(attachment(1)), "damaged")?;
    let mut running = Some(home);
    if planned_stop(&mut running, &mut store, 2).is_ok() {
        return Err("accepted a corrupt backup".into());
    }
    let next = running.as_mut().ok_or("writer stopped")?.write()?;
    let previous = store.restore_committed(&root.0.join("replacement"), 1, None)?;
    println!(
        "corrupt backup: stop blocked, next acknowledged={next}, previous recovered={previous}"
    );
    Ok(())
}

#[cfg(test)]
mod restart;
#[cfg(test)]
mod tests;
