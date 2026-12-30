use std::{
    fs::{self, File},
    io::{self, Error, ErrorKind, Result, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use Phase::*;

#[derive(Clone, Copy)]
struct Consent {
    expires: u64,
    deadline: Option<u64>,
    alarm: Option<u64>,
}

enum Phase {
    Awake,
    Prepare,
    Backup(Consent),
    Arm(Consent, String),
    Commit(Consent, String),
    Cancel,
    UnknownCommit,
    Inspect,
    Off,
    Resume,
    UnknownResume,
}

pub struct Coordinator {
    dir: PathBuf,
    lock: File,
    native: PathBuf,
    backup: PathBuf,
    alarm: PathBuf,
    lead: u64,
    generation: u64,
    now: u64,
    phase: Phase,
    at: Option<u64>,
    wake: bool,
    waiting: Vec<String>,
    served: Vec<String>,
    poisoned: bool,
}

fn invalid() -> Error {
    Error::new(
        ErrorKind::InvalidData,
        "invalid coordinator record or adapter reply",
    )
}

fn number(s: &str) -> Result<u64> {
    let n: u64 = s.parse().map_err(|_| invalid())?;
    if n.to_string() != s {
        return Err(invalid());
    }
    Ok(n)
}

fn optional(s: &str) -> Result<Option<u64>> {
    if s == "-" {
        Ok(None)
    } else {
        number(s).map(Some)
    }
}

fn display(n: Option<u64>) -> String {
    n.map_or_else(|| "-".into(), |v| v.to_string())
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && !matches!(s, "-" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        // A concurrent fork may hold a copy until exec, delaying a restart.
        let _ = self.lock.unlock();
    }
}

impl Coordinator {
    pub fn open(dir: &Path, native: &Path, backup: &Path, alarm: &Path, lead: u64) -> Result<Self> {
        if ![native, backup, alarm].iter().all(|p| p.is_absolute()) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "expected absolute adapter paths",
            ));
        }
        let dir = dir.canonicalize()?;
        let lock = File::open(&dir)?;
        lock.try_lock().map_err(Error::from)?;
        let data = match fs::read_to_string(dir.join("journal")) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => "awake 0 0 - false\n\n\n".into(),
            Err(e) => return Err(e),
        };
        let lines: Vec<_> = data.split('\n').collect();
        let [header, waiting, served, ""] = lines.as_slice() else {
            return Err(invalid());
        };
        let fields: Vec<_> = header.split(' ').collect();
        let [state, generation, now, at, wake] = fields.as_slice() else {
            return Err(invalid());
        };
        let phase = match *state {
            "awake" => Awake,
            "cancel" => Cancel,
            "unknown" => UnknownCommit,
            "inspect" => Inspect,
            "off" => Off,
            "resume" => Resume,
            "resuming" => UnknownResume,
            _ => return Err(invalid()),
        };
        let ids = |s: &str| -> Result<Vec<String>> {
            if s.is_empty() {
                return Ok(Vec::new());
            }
            s.split(' ')
                .map(|id| {
                    if identifier(id) {
                        Ok(id.to_owned())
                    } else {
                        Err(invalid())
                    }
                })
                .collect()
        };
        Ok(Self {
            dir,
            lock,
            native: native.into(),
            backup: backup.into(),
            alarm: alarm.into(),
            lead,
            generation: number(generation)?,
            now: number(now)?,
            phase,
            at: optional(at)?,
            wake: wake.parse().map_err(|_| invalid())?,
            waiting: ids(waiting)?,
            served: ids(served)?,
            poisoned: false,
        })
    }

    fn check(&self) -> Result<()> {
        if self.poisoned {
            return Err(Error::other("reopen after journal failure"));
        }
        Ok(())
    }

    fn save(&mut self) -> Result<()> {
        self.check()?;
        self.poisoned = true;
        // A restart never reuses a grant, receipt or partial alarm confirmation.
        let state = match self.phase {
            Awake => "awake",
            Prepare | Backup(_) | Arm(..) | Commit(..) | Cancel => "cancel",
            UnknownCommit => "unknown",
            Inspect => "inspect",
            Off => "off",
            Resume => "resume",
            UnknownResume => "resuming",
        };
        let path = self.dir.join("journal.tmp");
        let mut f = File::create(&path)?;
        writeln!(
            f,
            "{} {} {} {} {}",
            state,
            self.generation,
            self.now,
            display(self.at),
            self.wake
        )?;
        writeln!(f, "{}", self.waiting.join(" "))?;
        writeln!(f, "{}", self.served.join(" "))?;
        f.sync_all()?;
        fs::rename(path, self.dir.join("journal"))?;
        self.lock.sync_all()?;
        self.poisoned = false;
        Ok(())
    }

    pub fn served(&self) -> &[String] {
        &self.served
    }

    /// Keep driving recovery even when the previous command failed.
    pub fn needs_step(&self) -> bool {
        !matches!(self.phase, Awake | Off)
    }

    fn advance(&mut self, now: u64) -> Result<()> {
        self.check()?;
        if now < self.now {
            if matches!(self.phase, Prepare | Backup(_) | Arm(..) | Commit(..)) {
                self.phase = Cancel;
                self.save()?;
            }
            return Err(Error::new(ErrorKind::InvalidInput, "time moved backwards"));
        }
        self.now = now;
        Ok(())
    }

    pub fn report(&mut self, can_sleep: bool, _deadline: Option<u64>, now: u64) -> Result<()> {
        self.advance(now)?;
        match self.phase {
            Awake if can_sleep => {
                self.generation = self.generation.checked_add(1).ok_or_else(invalid)?;
                self.phase = Prepare;
            }
            // A new snapshot supersedes the pending request. Never patch a grant.
            Prepare | Backup(_) | Arm(..) | Commit(..) => self.phase = Cancel,
            _ => {}
        }
        self.save()
    }

    pub fn visit(&mut self, id: &str) -> Result<()> {
        self.check()?;
        if !identifier(id) {
            if matches!(self.phase, Prepare | Backup(_) | Arm(..) | Commit(..)) {
                self.phase = Cancel;
                self.save()?;
            }
            return Err(invalid());
        }
        match self.phase {
            Awake => self.served.push(id.into()),
            Prepare | Backup(_) | Arm(..) | Commit(..) | Cancel => {
                self.phase = Cancel;
                self.served.push(id.into());
            }
            _ => {
                self.waiting.push(id.into());
                self.wake();
            }
        }
        self.save()
    }

    fn wake(&mut self) {
        self.at = None;
        self.wake = true;
        if matches!(self.phase, Off) {
            self.phase = Resume;
        }
    }

    pub fn fire(&mut self, generation: u64, at: u64, now: u64) -> Result<()> {
        self.advance(now)?;
        if self.generation == generation && self.at == Some(at) && now >= at {
            self.wake();
        }
        self.save()
    }

    fn ready(&mut self) {
        self.phase = Awake;
        self.at = None;
        self.wake = false;
        self.served.append(&mut self.waiting);
    }

    pub fn step(&mut self, now: u64) -> Result<()> {
        self.advance(now)?;
        let result = self.dispatch();
        self.save()?;
        result
    }

    fn dispatch(&mut self) -> Result<()> {
        let g = self.generation.to_string();
        // Fail closed on any error while constructing a sleep plan.
        let phase = std::mem::replace(&mut self.phase, Cancel);
        match phase {
            Awake | Off => self.phase = phase,
            Prepare => {
                let reply = self.run(&self.native, &["prepare", &g])?;
                let fields: Vec<_> = reply.split(' ').collect();
                let ["accepted", id, expires, due] = fields.as_slice() else {
                    return Err(invalid());
                };
                if *id != g {
                    return Err(invalid());
                }
                let deadline = optional(due)?;
                let grant = Consent {
                    expires: number(expires)?,
                    deadline,
                    alarm: deadline.map(|d| d.saturating_sub(self.lead)),
                };
                self.fresh(grant)?;
                self.phase = Backup(grant);
            }
            Backup(grant) => {
                self.fresh(grant)?;
                let d = display(grant.deadline);
                let reply = self.run(&self.backup, &["backup", &g, &d])?;
                let receipt = reply
                    .strip_prefix(&format!("durable {g} {d} "))
                    .filter(|r| identifier(r))
                    .ok_or_else(invalid)?
                    .to_owned();
                self.phase = if grant.alarm.is_some() {
                    Arm(grant, receipt)
                } else {
                    Commit(grant, receipt)
                };
            }
            Arm(grant, receipt) => {
                self.fresh(grant)?;
                let d = display(grant.deadline);
                let at = display(grant.alarm);
                if self.run(&self.alarm, &["arm", &g, &d, &at])?
                    != format!("confirmed {g} {d} {at}")
                {
                    return Err(invalid());
                }
                self.phase = Commit(grant, receipt);
            }
            Commit(grant, receipt) => {
                self.fresh(grant)?;
                self.phase = UnknownCommit;
                self.save()?;
                let reply = self.run(
                    &self.native,
                    &[
                        "commit",
                        &g,
                        &grant.expires.to_string(),
                        &display(grant.deadline),
                        &receipt,
                    ],
                )?;
                if reply == format!("refused {g}") {
                    self.phase = Cancel;
                    return Err(invalid());
                }
                if reply != format!("committed {g}") {
                    return Err(invalid());
                }
                self.phase = Inspect;
                self.at = grant.alarm;
            }
            Cancel => {
                if self.run(&self.native, &["cancel", &g])? != format!("cancelled {g}") {
                    return Err(invalid());
                }
                self.ready();
            }
            UnknownCommit | Inspect | UnknownResume => {
                self.phase = phase;
                let reply = self
                    .run(&self.native, &["inspect", &g])
                    .inspect_err(|_| self.wake())?;
                if reply == format!("running {g}") {
                    let uncertain = matches!(self.phase, UnknownCommit);
                    self.ready();
                    if uncertain {
                        self.phase = Cancel;
                    }
                } else if reply == format!("off {g}") {
                    self.phase = if self.wake || matches!(self.phase, UnknownCommit | UnknownResume)
                    {
                        Resume
                    } else {
                        Off
                    };
                } else if reply != format!("pending {g}") {
                    self.wake();
                    return Err(invalid());
                }
            }
            Resume => {
                self.phase = UnknownResume;
                self.save()?;
                if self.run(&self.native, &["resume", &g])? != format!("resumed {g}") {
                    return Err(invalid());
                }
                self.ready();
            }
        }
        Ok(())
    }

    fn fresh(&self, grant: Consent) -> Result<()> {
        if self.now >= grant.expires || grant.alarm.is_some_and(|at| self.now >= at) {
            return Err(Error::new(
                ErrorKind::TimedOut,
                "consent expired or wake due",
            ));
        }
        Ok(())
    }

    fn run(&self, adapter: &Path, args: &[&str]) -> Result<String> {
        // Keep the exclusive lock alive until the foreground adapter exits.
        let mut child = Command::new(adapter)
            .args(args)
            .env_clear()
            .stdin(self.lock.try_clone()?)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let start = Instant::now();
        while child.try_wait()?.is_none() {
            if start.elapsed() >= Duration::from_secs(5) {
                let _ = child.kill();
                child.wait()?;
                return Err(Error::new(ErrorKind::TimedOut, "adapter timeout"));
            }
            thread::sleep(Duration::from_millis(2));
        }
        let output = child.wait_with_output()?;
        if !output.status.success() || !output.stderr.is_empty() {
            return Err(io::Error::other("adapter failed"));
        }
        let mut reply = String::from_utf8(output.stdout).map_err(|_| invalid())?;
        if reply.pop() != Some('\n') || reply.contains('\n') {
            return Err(invalid());
        }
        Ok(reply)
    }
}
