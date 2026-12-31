use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

// A clean cut before the footer otherwise looks exactly like a legacy journal.
const MARKER: &str = "journal.v2";

#[derive(Default, PartialEq, Clone, Copy)]
pub enum Phase {
    #[default]
    Awake,
    Preparing,
    Stopping(Option<u64>),
    Waking,
    Cancelling,
    Resuming,
}

#[derive(Default)]
pub struct Journal {
    pub generation: u64,
    pub phase: Phase,
    // A receipt names the healthy target that acknowledged this visit.
    pub visits: BTreeMap<String, Option<String>>,
}

pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl Journal {
    pub fn pending(&self) -> bool {
        self.visits.values().any(Option::is_none)
    }

    pub fn read() -> io::Result<Self> {
        let protected = Path::new(MARKER).try_exists()?;
        let data = match fs::read_to_string("journal") {
            Err(e) if !protected && e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            result => result?,
        };
        let invalid = || io::Error::other("invalid journal");
        if !data.ends_with('\n') {
            return Err(invalid());
        }
        let mut lines = data.lines();
        let footer = if protected
            || lines
                .clone()
                .next_back()
                .is_some_and(|s| s.starts_with('#'))
        {
            Some(lines.next_back().ok_or_else(invalid)?)
        } else {
            None
        };
        let (generation, phase) = lines
            .next()
            .and_then(|s| s.split_once(' '))
            .ok_or_else(invalid)?;
        let generation = generation.parse().map_err(|_| invalid())?;
        let phase = match phase {
            "awake" => Phase::Awake,
            "preparing" => Phase::Preparing,
            "stopping" => Phase::Stopping(None),
            "waking" => Phase::Waking,
            "cancelling" => Phase::Cancelling,
            "resuming" => Phase::Resuming,
            s => Phase::Stopping(Some(
                s.strip_prefix("alarm ")
                    .ok_or_else(invalid)?
                    .parse()
                    .map_err(|_| invalid())?,
            )),
        };
        let mut visits = BTreeMap::new();
        for line in lines {
            let (id, target) = line.split_once(' ').ok_or_else(invalid)?;
            if !valid_id(id) || !(target.is_empty() || valid_id(target)) {
                return Err(invalid());
            }
            let receipt = (!target.is_empty()).then(|| target.to_owned());
            if visits.insert(id.to_owned(), receipt).is_some() {
                return Err(invalid());
            }
        }
        if footer.is_some_and(|s| s != format!("# visits {}", visits.len())) {
            return Err(invalid());
        }
        let state = Self {
            generation,
            phase,
            visits,
        };
        // Under state.lock, upgrade legacy data or finish an interrupted upgrade.
        if !protected {
            state.save()?;
        }
        Ok(state)
    }

    pub fn save(&self) -> io::Result<()> {
        let mut file = File::create("journal.tmp")?;
        write!(file, "{} ", self.generation)?;
        match self.phase {
            Phase::Awake => writeln!(file, "awake")?,
            Phase::Preparing => writeln!(file, "preparing")?,
            Phase::Stopping(None) => writeln!(file, "stopping")?,
            Phase::Stopping(Some(at)) => writeln!(file, "alarm {at}")?,
            Phase::Waking => writeln!(file, "waking")?,
            Phase::Cancelling => writeln!(file, "cancelling")?,
            Phase::Resuming => writeln!(file, "resuming")?,
        }
        for (id, receipt) in &self.visits {
            writeln!(file, "{id} {}", receipt.as_deref().unwrap_or(""))?;
        }
        writeln!(file, "# visits {}", self.visits.len())?;
        file.sync_all()?;
        fs::rename("journal.tmp", "journal")?;
        let dir = File::open(".")?;
        dir.sync_all()?;
        // Publish the permanent requirement only after the footer is durable.
        if !Path::new(MARKER).try_exists()? {
            File::create_new(MARKER)?.sync_all()?;
            dir.sync_all()?;
        }
        Ok(())
    }
}
