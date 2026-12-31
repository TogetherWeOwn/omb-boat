use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::Path,
};

use super::Result;

pub fn number(raw: &str) -> Result<u64> {
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err("expected unsigned decimal".into());
    }
    Ok(raw.parse()?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Intent {
    pub due: Option<u64>,
    pub lead: u64,
}

impl Intent {
    pub fn parse(due: &str, lead: &str) -> Result<Self> {
        Ok(Self {
            due: match due {
                "null" => None,
                value => Some(number(value)?),
            },
            lead: number(lead)?,
        })
    }

    pub fn deadline(self) -> String {
        self.due
            .map_or_else(|| "null".into(), |due| due.to_string())
    }

    pub fn wake(self) -> Option<u64> {
        self.due.map(|due| due.saturating_sub(self.lead))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Asking,
    Denied,
    Pending(Intent),
    Confirmed(Intent),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub generation: u64,
    pub started: u64,
    pub phase: Phase,
}

impl Request {
    pub fn fresh(self, now: u64) -> bool {
        matches!(now.checked_sub(self.started), Some(0..120_000))
    }

    fn decode(record: &str) -> Result<Self> {
        let fields = record.split(' ').collect::<Vec<_>>();
        let [generation, started, rest @ ..] = fields.as_slice() else {
            return Err("invalid journal".into());
        };
        let phase = match rest {
            ["asking"] => Phase::Asking,
            ["denied"] => Phase::Denied,
            ["pending", due, lead] => Phase::Pending(Intent::parse(due, lead)?),
            ["confirmed", due, lead] => Phase::Confirmed(Intent::parse(due, lead)?),
            _ => return Err("invalid journal".into()),
        };
        Ok(Self {
            generation: number(generation)?,
            started: number(started)?,
            phase,
        })
    }
}

// Lock a stable inode. The record itself is replaced on each transition.
pub struct Journal<'a> {
    dir: &'a Path,
    _lock: File,
}

impl<'a> Journal<'a> {
    pub fn open(dir: &'a Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))?;
        lock.lock()?;
        Ok(Self { dir, _lock: lock })
    }

    pub fn read(&self) -> Result<Option<Request>> {
        match fs::read_to_string(self.dir.join("request")) {
            Ok(raw) => Ok(Some(Request::decode(&raw)?)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, request: Request) -> Result<()> {
        let tmp = self.dir.join("request.tmp");
        let mut file = File::create(&tmp)?;
        write!(file, "{} {} ", request.generation, request.started)?;
        match request.phase {
            Phase::Asking => write!(file, "asking")?,
            Phase::Denied => write!(file, "denied")?,
            Phase::Pending(i) => write!(file, "pending {} {}", i.deadline(), i.lead)?,
            Phase::Confirmed(i) => write!(file, "confirmed {} {}", i.deadline(), i.lead)?,
        }
        file.sync_all()?;
        fs::rename(tmp, self.dir.join("request"))?;
        File::open(self.dir)?.sync_all()?;
        Ok(())
    }
}
