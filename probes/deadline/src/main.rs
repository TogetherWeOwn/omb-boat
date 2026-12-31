mod state;

use state::{number, Intent, Journal, Phase::*, Request};
use std::{
    env,
    io::{self, Write},
    path::Path,
    process::{Command, ExitCode},
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

struct Alarm<'a> {
    program: &'a str,
    dir: &'a str,
}

impl Alarm<'_> {
    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let output = Command::new(self.program)
            .arg(self.dir)
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err("alarm command failed".into());
        }
        Ok(output.stdout)
    }

    fn verify(&self, generation: u64, intent: Intent) -> Result<()> {
        let expected = match intent.wake() {
            Some(at) => format!("armed {generation} {at}"),
            None => format!("cancelled {generation}"),
        };
        let status = self.run(&["status"])?;
        if status.strip_suffix(b"\n").unwrap_or(&status) != expected.as_bytes() {
            return Err("alarm readback mismatch".into());
        }
        Ok(())
    }
}

fn run(args: &[String]) -> Result<()> {
    let [state, program, dir, action, rest @ ..] = args else {
        return Err("usage: deadline STATE ALARM DIR begin|reply|retry|check ...".into());
    };
    let state = Path::new(state);
    let alarm = Alarm { program, dir };
    let journal = Journal::open(state)?;
    let saved = journal.read()?;
    let fields = rest.iter().map(String::as_str).collect::<Vec<_>>();
    if action == "begin" && fields.is_empty() {
        let generation = saved
            .map_or(0, |r| r.generation)
            .checked_add(1)
            .ok_or("generation exhausted")?;
        journal.save(Request {
            generation,
            started: now()?,
            phase: Asking,
        })?;
        writeln!(io::stdout(), "{generation}")?;
        return Ok(());
    }

    let mut request = saved.ok_or("no native request")?;
    let g = request.generation;
    let evidence = match fields.as_slice() {
        [] if action == "retry" => &[][..],
        [id, evidence @ ..] if number(id)? == g => evidence,
        _ => return Err("missing or stale generation".into()),
    };
    if !request.fresh(now()?) {
        return Err("expired request".into());
    }

    let intent = match (action.as_str(), request.phase, evidence) {
        ("reply", Asking, reply) => {
            let parsed = match reply {
                ["200", "true", due, lead] => Intent::parse(due, lead),
                _ => Err("native sleep refused or unknown".into()),
            };
            request.phase = match &parsed {
                Ok(i) => Pending(*i),
                Err(_) => Denied,
            };
            journal.save(request)?;
            parsed?
        }
        ("retry", Pending(i), []) | ("check", Confirmed(i), ["verified"]) => i,
        _ => return Err("unexpected action or missing evidence".into()),
    };

    // A newer native request can supersede us during either child process.
    drop(journal);
    if matches!(request.phase, Pending(_)) {
        alarm.run(&[
            "accept",
            &g.to_string(),
            &intent.deadline(),
            &intent.lead.to_string(),
        ])?;
    }
    alarm.verify(g, intent)?;

    let journal = Journal::open(state)?;
    let current = journal.read()?;
    let time = now()?;
    if current != Some(request) || !request.fresh(time) {
        return Err("superseded or expired during handoff".into());
    }
    match request.phase {
        Pending(_) => {
            request.phase = Confirmed(intent);
            journal.save(request)?;
            writeln!(io::stdout(), "confirmed {g}")?;
        }
        Confirmed(_) => {
            if intent.wake().is_some_and(|at| at <= time) {
                return Err("wake already due".into());
            }
            writeln!(io::stdout(), "sleep {g}")?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_window_excludes_timeout_and_clock_rollback() {
        let request = Request {
            generation: 1,
            started: 100,
            phase: Asking,
        };
        assert!(!request.fresh(99));
        assert!(request.fresh(100));
        assert!(request.fresh(120_099));
        assert!(!request.fresh(120_100));
    }
}
