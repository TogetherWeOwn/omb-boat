mod adapter;

use adapter::Adapter;
use std::{
    env,
    io::{self, BufRead, Write},
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

const TTL: u64 = 60;
const RENEW_AT: u64 = 30;
const MARGIN: u64 = 10;
// One inspection and two extend/readback pairs at 500 ms per command.
const BUDGET: u64 = 3;

enum Event {
    Tick,
    Active,
    IdleReport,
    Refused,
    Committed,
}

fn parse(line: &str) -> Option<(u64, Event)> {
    let fields = line.split_whitespace().collect::<Vec<_>>();
    let event = match fields.as_slice() {
        [_, "tick"] => Event::Tick,
        [_, "committed"] => Event::Committed,
        [_, wall, idle, busy, prepare] => {
            wall.parse::<i64>().ok()?;
            let idle = idle.parse::<bool>().ok()?;
            let busy = busy.parse::<bool>().ok()?;
            match *prepare {
                "409" => Event::Refused,
                "-" if busy || !idle => Event::Active,
                "-" => Event::IdleReport,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some((fields[0].parse().ok()?, event))
}

fn confirm(boat: &Adapter, tick: u64, previous: Option<u64>) -> Result<u64, &'static str> {
    let start = Instant::now();
    let target = tick.checked_add(TTL).ok_or("clock overflow")?;
    let expiry = boat.info(tick)?;
    if expiry > target || previous.is_some_and(|old| old != expiry) {
        return Err("unexpected expiry");
    }
    if expiry <= tick + MARGIN + BUDGET {
        return Err("insufficient time to renew");
    }
    if expiry > tick + RENEW_AT {
        return Ok(expiry);
    }

    for _ in 0..2 {
        boat.extend(tick, TTL);
        let observed = boat.info(tick)?;
        if start.elapsed() >= Duration::from_secs(BUDGET) {
            return Err("renewal over budget");
        }
        match observed {
            end if end == target => return Ok(end),
            end if end == expiry => continue,
            _ => return Err("unexpected extension readback"),
        }
    }
    Err("extension unconfirmed")
}

fn run(boat: Adapter) -> Result<(), String> {
    let mut last = None;
    let mut reason = None;
    for line in io::stdin().lock().lines() {
        let line = line.map_err(|_| "input error")?;
        let (tick, event) = parse(&line).ok_or("invalid synthetic report")?;
        if last.is_some_and(|(prior, _)| tick < prior) {
            return Err(format!("monotonic clock regressed tick={tick}"));
        }
        let current = match event {
            Event::Committed => {
                println!("protection-ended tick={tick}");
                return Ok(());
            }
            Event::Tick => reason.ok_or("tick before power report")?,
            Event::Active => "active",
            Event::IdleReport => "awaiting-commit",
            Event::Refused => "refused",
        };
        reason = Some(current);
        if last.is_some_and(|(prior, _)| tick == prior) {
            continue;
        }
        let expiry = confirm(&boat, tick, last.map(|(_, end)| end))
            .map_err(|why| format!("tick={tick} {why}"))?;
        println!(
            "confirmed tick={tick} reason={current} expiry={expiry} renew={}",
            expiry - RENEW_AT
        );
        last = Some((tick, expiry));
    }
    last.map(|_| ()).ok_or_else(|| "empty replay".into())
}

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if let [flag, machine, option, path] = args.as_slice() {
        let executable = PathBuf::from(path);
        if flag == "--disposable"
            && option == "--fake"
            && executable.is_absolute()
            && machine.starts_with("test-")
            && machine.len() > 5
            && machine
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return match run(Adapter {
                executable,
                machine: machine.clone(),
            }) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    let _ = writeln!(io::stderr(), "at-risk {error}");
                    ExitCode::FAILURE
                }
            };
        }
    }
    let _ = writeln!(
        io::stderr(),
        "usage: keepalive --disposable test-ID --fake /absolute/path/to/fake"
    );
    ExitCode::from(2)
}
