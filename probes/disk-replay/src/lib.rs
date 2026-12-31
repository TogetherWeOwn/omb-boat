mod home;

use std::fs::{self, File};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SNAPSHOT: usize = 2;

struct Record {
    seq: i64,
    row: String,
    attachment: String,
}

impl Record {
    fn parse(seq: i64, data: &str) -> Result<Self> {
        let (row, attachment) = data.split_once('\t').ok_or("expected row and attachment")?;
        if row.is_empty() || attachment.is_empty() || data.contains(['\0', '\r', '\n']) {
            return Err("invalid synthetic write".into());
        }
        Ok(Self {
            seq,
            row: row.into(),
            attachment: attachment.into(),
        })
    }

    fn filename(&self) -> String {
        format!("attachment-{}.txt", self.seq)
    }
}

fn digest(bytes: &[u8]) -> Result<String> {
    let mut child = Command::new("sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(bytes)?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err("sha256sum failed".into());
    }
    Ok(String::from_utf8(output.stdout)?[..64].to_owned())
}

fn sync(dir: &Path) -> Result<()> {
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn copy_home(from: &Path, to: &Path, records: &[Record]) -> Result<()> {
    for name in std::iter::once(home::DB.to_owned()).chain(records.iter().map(Record::filename)) {
        let target = to.join(&name);
        fs::copy(from.join(name), &target)?;
        sync(&target)?;
    }
    sync(to)?;
    home::verify(to, records)
}

// Publish the whole tiny log atomically so a torn append cannot replace a good prefix.
fn publish(backup: &Path, prefix: &mut String, record: &Record, interrupt: bool) -> Result<()> {
    let data = format!("{}\t{}\t{}", record.seq, record.row, record.attachment);
    let frame = format!("{}\t{data}\n", digest(data.as_bytes())?);
    let pending = backup.join("journal.pending");
    let mut file = File::create_new(&pending)?;
    file.write_all(prefix.as_bytes())?;
    if interrupt {
        file.write_all(&frame.as_bytes()[..frame.len() / 2])?;
        file.sync_all()?;
        process::exit(75);
    }
    file.write_all(frame.as_bytes())?;
    file.sync_all()?;
    fs::rename(pending, backup.join("journal"))?;
    sync(backup)?;
    prefix.push_str(&frame);
    Ok(())
}

pub fn capture(root: &Path, interrupt: Option<i64>) -> Result<()> {
    write_input(root, SNAPSHOT, interrupt, None)
}

struct Witness<'a> {
    path: &'a Path,
    old: u64,
    generation: u64,
}

impl Witness<'_> {
    fn publish(&self, base: usize, last: usize, snapshot: &str, prefix: &str) -> Result<()> {
        let journal = digest(prefix.as_bytes())?;
        let record = format!(
            "{} {} {base} {last} {snapshot} {journal}\n",
            self.old, self.generation
        );
        let mut pending = self.path.as_os_str().to_owned();
        pending.push(".pending");
        let mut file = File::create_new(&pending)?;
        file.write_all(record.as_bytes())?;
        file.sync_all()?;
        fs::rename(pending, self.path)?;
        sync(self.path.canonicalize()?.parent().ok_or("missing parent")?)
    }
}

pub fn capture_generation(
    root: &Path,
    witness: &Path,
    old: u64,
    generation: u64,
    base: usize,
) -> Result<()> {
    if base == 0 || witness.try_exists()? {
        return Err("expected a nonempty snapshot and fresh acknowledgement path".into());
    }
    write_input(
        root,
        base,
        None,
        Some(Witness {
            path: witness,
            old,
            generation,
        }),
    )
}

fn write_input(
    root: &Path,
    base: usize,
    interrupt: Option<i64>,
    witness: Option<Witness>,
) -> Result<()> {
    fs::create_dir(root)?;
    sync(root.canonicalize()?.parent().ok_or("missing parent")?)?;
    let primary = root.join("primary");
    let backup = root.join("backup");
    fs::create_dir(&primary)?;
    fs::create_dir(&backup)?;
    sync(root)?;
    home::init(&primary)?;

    if let Some(w) = &witness {
        let identity = backup.join("generation");
        fs::write(&identity, format!("{} {}\n", w.old, w.generation))?;
        sync(&identity)?;
    }
    let mut checksum = String::new();
    let mut records = Vec::new();
    let mut prefix = String::new();
    for line in io::stdin().lock().lines() {
        let seq = records.len() as i64 + 1;
        let record = Record::parse(seq, &line?)?;
        home::apply(&primary, &record)?;
        publish(&backup, &mut prefix, &record, interrupt == Some(seq))?;
        records.push(record);
        if records.len() < base {
            continue;
        }
        if records.len() == base {
            let snapshot = backup.join("snapshot");
            fs::create_dir(&snapshot)?;
            copy_home(&primary, &snapshot, &records)?;
            checksum = digest(&fs::read(snapshot.join(home::DB))?)?;
            let manifest = backup.join("snapshot.sha256");
            fs::write(&manifest, &checksum)?;
            sync(&manifest)?;
            sync(&backup)?;
        }
        // Release the first batch only when both the snapshot and evidence are durable.
        if let Some(w) = &witness {
            w.publish(base, records.len(), &checksum, &prefix)?;
        }
        if records.len() == base {
            for n in 1..base {
                println!("ack={n}");
            }
        }
        println!("ack={seq}");
        io::stdout().flush()?;
    }
    if records.len() < base || interrupt.is_some() {
        return Err("input ended before snapshot or requested interruption".into());
    }
    Ok(())
}

fn read_journal(journal: &str, last: usize) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for line in journal.split_inclusive('\n') {
        let frame = line.strip_suffix('\n').ok_or("torn record")?;
        let (checksum, data) = frame.split_once('\t').ok_or("missing checksum")?;
        if digest(data.as_bytes())? != checksum {
            return Err("journal checksum mismatch".into());
        }
        let (seq, payload) = data.split_once('\t').ok_or("missing sequence")?;
        let expected = records.len() as i64 + 1;
        if seq != expected.to_string() {
            return Err(format!("expected write {expected}").into());
        }
        records.push(Record::parse(expected, payload)?);
    }
    if records.len() != last {
        return Err("journal does not cover the acknowledged writes".into());
    }
    Ok(records)
}

struct Backup {
    snapshot: PathBuf,
    checksum: String,
    base: usize,
    records: Vec<Record>,
}

impl Backup {
    fn load(backup: &Path, journal: &str, base: usize, last: usize) -> Result<Self> {
        if base == 0 || last < base {
            return Err("invalid snapshot size".into());
        }
        let records = read_journal(journal, last)?;
        let snapshot = backup.join("snapshot");
        let checksum = fs::read_to_string(backup.join("snapshot.sha256"))?;
        if digest(&fs::read(snapshot.join(home::DB))?)? != checksum {
            return Err("snapshot checksum mismatch".into());
        }
        home::verify(&snapshot, &records[..base])?;
        Ok(Self {
            snapshot,
            checksum,
            base,
            records,
        })
    }

    fn replay(&self, target: &Path, interrupt: bool) -> Result<()> {
        let (base, tail) = self.records.split_at(self.base);
        if target.try_exists()? {
            return Err("replay needs a fresh target".into());
        }
        let staging = target.with_file_name(format!(".disk-replay-{}", process::id()));
        fs::create_dir(&staging)?;
        let restore = || -> Result<()> {
            copy_home(&self.snapshot, &staging, base)?;
            if digest(&fs::read(staging.join(home::DB))?)? != self.checksum {
                return Err("snapshot changed during replay".into());
            }
            // The replacement drill can kill the adapter with only the base staged.
            if interrupt {
                process::exit(75);
            }
            for record in tail {
                home::apply(&staging, record)?;
            }
            home::verify(&staging, &self.records)?;
            sync(&staging)?;
            fs::rename(&staging, target)?;
            Ok(())
        };
        if let Err(error) = restore() {
            fs::remove_dir_all(staging)?;
            return Err(error);
        }
        Ok(())
    }
}

pub struct Generation {
    backup: Backup,
    fingerprint: String,
}

impl Generation {
    pub fn open(root: &Path, witness: &Path, old: u64, generation: u64) -> Result<Self> {
        let dir = root.join("backup");
        let evidence = fs::read_to_string(witness)?;
        let fields: Vec<_> = evidence
            .strip_suffix('\n')
            .ok_or("torn acknowledgement")?
            .split(' ')
            .collect();
        let [machine, source, base, last, snapshot_hash, journal_hash] = fields.as_slice() else {
            return Err("invalid acknowledgement".into());
        };
        if machine.parse::<u64>()? != old
            || source.parse::<u64>()? != generation
            || fs::read_to_string(dir.join("generation"))? != format!("{old} {generation}\n")
        {
            return Err("wrong machine or generation".into());
        }
        let journal = fs::read_to_string(dir.join("journal"))?;
        let backup = Backup::load(&dir, &journal, base.parse()?, last.parse()?)?;
        if *snapshot_hash != backup.checksum || *journal_hash != digest(journal.as_bytes())? {
            return Err("backup differs from acknowledged data".into());
        }
        Ok(Self {
            backup,
            fingerprint: digest(evidence.as_bytes())?,
        })
    }

    pub fn last(&self) -> usize {
        self.backup.records.len()
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn replay(&self, target: &Path, interrupt: bool) -> Result<()> {
        self.backup.replay(target, interrupt)
    }

    pub fn verify(&self, disk: &Path) -> Result<()> {
        home::verify(disk, &self.backup.records)
    }
}

pub fn replay(backup: &Path, last: usize, target: &Path) -> Result<()> {
    let journal = fs::read_to_string(backup.join("journal"))?;
    Backup::load(backup, &journal, SNAPSHOT, last)?.replay(target, false)?;
    println!("snapshot={SNAPSHOT} last_recovered={last} verified_attachments={last}");
    Ok(())
}
