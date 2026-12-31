mod store;

use std::env;
use std::error::Error;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};
use store::Store;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str =
    "alarm DIR status | accept GENERATION nextDueAt|null LEAD | (due|recover) GENERATION AT NOW WAKE";

const MAX_STEP: u8 = 4;

#[derive(Clone, Copy)]
enum Phase {
    Armed,
    Retry { attempts: u8, after: u64 },
    Recovery { step: u8, after: u64 },
    Delivered,
    Exhausted,
}

impl Phase {
    fn recovery(now: u64, step: u8) -> Self {
        match now.checked_add(4000 << step) {
            Some(after) => Self::Recovery { step, after },
            None => Self::Exhausted,
        }
    }
}

#[derive(Clone, Copy)]
enum State {
    Cancelled,
    Alarm { at: u64, phase: Phase },
}

#[derive(Clone, Copy)]
struct Record {
    generation: u64,
    state: State,
}

impl Record {
    // Ordinary callers only see whether the bounded due budget is exhausted.
    fn receipt(self) -> String {
        match self.state {
            State::Alarm {
                at,
                phase: Phase::Recovery { .. },
            } => {
                format!("exhausted {} {at}", self.generation)
            }
            _ => self.encode(),
        }
    }

    fn encode(self) -> String {
        let g = self.generation;
        match self.state {
            State::Cancelled => format!("cancelled {g}"),
            State::Alarm { at, phase } => match phase {
                Phase::Armed => format!("armed {g} {at}"),
                Phase::Retry { attempts, after } => format!("retry {g} {at} {attempts} {after}"),
                Phase::Recovery { step, after } => format!("recovery {g} {at} {step} {after}"),
                Phase::Delivered => format!("delivered {g} {at}"),
                Phase::Exhausted => format!("exhausted {g} {at}"),
            },
        }
    }

    fn parse(line: &str) -> Result<Self> {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        let generation = fields.get(1).ok_or("missing generation")?.parse()?;
        let state = match fields.as_slice() {
            ["cancelled", _] => State::Cancelled,
            [name, _, at, rest @ ..] => {
                let at = at.parse()?;
                let phase = match (*name, rest) {
                    ("armed", []) => Phase::Armed,
                    ("delivered", []) => Phase::Delivered,
                    ("exhausted", []) => Phase::Exhausted,
                    ("recovery", [step, after]) => {
                        let step = step.parse()?;
                        let after = after.parse()?;
                        if step > MAX_STEP || after <= at {
                            return Err("invalid recovery schedule".into());
                        }
                        Phase::Recovery { step, after }
                    }
                    ("retry", [attempts @ ("1" | "2"), after]) => {
                        let after = after.parse()?;
                        if after < at {
                            return Err("invalid retry time".into());
                        }
                        Phase::Retry {
                            attempts: attempts.parse()?,
                            after,
                        }
                    }
                    _ => return Err("invalid alarm state".into()),
                };
                State::Alarm { at, phase }
            }
            _ => return Err("invalid alarm record".into()),
        };
        let record = Record { generation, state };
        if line != format!("{}\n", record.encode()) {
            return Err("invalid alarm encoding".into());
        }
        Ok(record)
    }

    fn save(self, store: &Store) -> Result<String> {
        let receipt = self.encode();
        store.save(&format!("{receipt}\n"))?;
        Ok(receipt)
    }

    fn at(self) -> Option<u64> {
        match self.state {
            State::Cancelled => None,
            State::Alarm { at, .. } => Some(at),
        }
    }
}

fn accept(
    store: &Store,
    current: Option<Record>,
    generation: u64,
    deadline: &str,
    lead: u64,
) -> Result<String> {
    let state = match deadline {
        "null" => State::Cancelled,
        value => State::Alarm {
            at: value.parse::<u64>()?.saturating_sub(lead),
            phase: Phase::Armed,
        },
    };
    let next = Record { generation, state };
    if let Some(old) = current {
        if generation == old.generation && next.at() == old.at() {
            return Ok(old.receipt());
        }
        if generation <= old.generation {
            return Err("stale or conflicting acceptance".into());
        }
    }
    next.save(store)
}

fn wake(program: &str, key: &str) -> Result<()> {
    let mut child = Command::new(program)
        .arg(key)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("wake failed: {status}").into())
            };
        }
        if start.elapsed() >= Duration::from_secs(5) {
            child.kill()?;
            child.wait()?;
            return Err("wake timed out".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn due(
    store: &Store,
    current: Option<Record>,
    recover: bool,
    generation: u64,
    at: u64,
    now: u64,
    program: &str,
) -> Result<String> {
    let (record, phase) = match current {
        Some(
            record @ Record {
                generation: g,
                state: State::Alarm { at: time, phase },
            },
        ) if g == generation && time == at => (record, phase),
        _ => return Ok("stale".into()),
    };
    let retry = |attempts, delay| match now.checked_add(delay) {
        Some(after) => Phase::Retry { attempts, after },
        None => Phase::Exhausted,
    };
    let (ready, next) = match phase {
        Phase::Delivered => return Ok(record.receipt()),
        Phase::Recovery { step, after } if recover => {
            (after, Phase::recovery(now, (step + 1).min(MAX_STEP)))
        }
        Phase::Recovery { .. } | Phase::Exhausted => return Err("wake attempts exhausted".into()),
        _ if recover => return Ok("stale".into()),
        Phase::Armed => (at, retry(1, 1000)),
        Phase::Retry { attempts: 1, after } => (after, retry(2, 2000)),
        Phase::Retry { after, .. } => (after, Phase::recovery(now, 0)),
    };
    if now < ready {
        return Ok("early".into());
    }

    // Charge before dispatch so a crash cannot reset the budget or backoff.
    let alarm = |phase| Record {
        generation,
        state: State::Alarm { at, phase },
    };
    alarm(next).save(store)?;
    wake(program, &format!("alarm-{generation}-{at}"))?;
    alarm(Phase::Delivered).save(store)
}

fn run() -> Result<String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (dir, args) = args.split_first().ok_or(USAGE)?;
    let store = Store::open(Path::new(dir))?;
    let current = store.read()?.as_deref().map(Record::parse).transpose()?;
    let fields = args.iter().map(String::as_str).collect::<Vec<_>>();
    match fields.as_slice() {
        ["status"] => Ok(current
            .map(|record| {
                if env::var("ALARM_SHOW_RECOVERY").as_deref() == Ok("1") {
                    record.encode()
                } else {
                    record.receipt()
                }
            })
            .unwrap_or_else(|| "empty".into())),
        ["accept", generation, deadline, lead] => accept(
            &store,
            current,
            generation.parse()?,
            deadline,
            lead.parse()?,
        ),
        [verb @ ("due" | "recover"), generation, at, now, program] => due(
            &store,
            current,
            *verb == "recover",
            generation.parse()?,
            at.parse()?,
            now.parse()?,
            program,
        ),
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(receipt) => {
            println!("{receipt}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("alarm: {e}");
            ExitCode::FAILURE
        }
    }
}
