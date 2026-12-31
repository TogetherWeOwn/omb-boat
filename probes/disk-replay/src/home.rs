use crate::{Record, Result};
use sqlite::{Connection, OpenFlags, State};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

pub const DB: &str = "home.sqlite";

pub fn init(dir: &Path) -> Result<()> {
    let db = sqlite::open(dir.join(DB))?;
    db.execute(
        "CREATE TABLE writes(seq INTEGER PRIMARY KEY, body TEXT NOT NULL, file TEXT NOT NULL)",
    )?;
    Ok(())
}

pub fn apply(dir: &Path, record: &Record) -> Result<()> {
    let db = Connection::open_with_flags(dir.join(DB), OpenFlags::new().with_read_write())?;
    let filename = record.filename();
    let mut attachment = File::create_new(dir.join(&filename))?;
    attachment.write_all(record.attachment.as_bytes())?;
    attachment.sync_all()?;

    let mut insert = db.prepare("INSERT INTO writes(seq, body, file) VALUES (?, ?, ?)")?;
    insert.bind((1, record.seq))?;
    insert.bind((2, record.row.as_str()))?;
    insert.bind((3, filename.as_str()))?;
    insert.next()?;
    Ok(())
}

pub fn verify(dir: &Path, records: &[Record]) -> Result<()> {
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        if !entry?.file_type()?.is_file() {
            return Err("expected regular home files".into());
        }
        count += 1;
    }
    if count != records.len() + 1 {
        return Err("unexpected home file count".into());
    }

    let db = Connection::open_with_flags(dir.join(DB), OpenFlags::new().with_read_only())?;
    let mut check = db.prepare("PRAGMA integrity_check")?;
    if check.next()? != State::Row
        || check.read::<String, _>(0)? != "ok"
        || check.next()? != State::Done
    {
        return Err("SQLite integrity check failed".into());
    }

    let mut rows = db.prepare("SELECT seq, body, file FROM writes ORDER BY seq")?;
    for record in records {
        let filename = record.filename();
        if rows.next()? != State::Row
            || rows.read::<i64, _>(0)? != record.seq
            || rows.read::<Vec<u8>, _>(1)? != record.row.as_bytes()
            || rows.read::<Vec<u8>, _>(2)? != filename.as_bytes()
            || fs::read(dir.join(filename))? != record.attachment.as_bytes()
        {
            return Err(format!("invalid write {}", record.seq).into());
        }
    }
    if rows.next()? != State::Done {
        return Err("unexpected extra row".into());
    }
    Ok(())
}
