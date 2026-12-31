mod journal;
mod sleep;

use journal::{valid_id, Journal, Phase::*};
use std::fs::File;
use std::io::{self, Error};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::{env, thread, time::Duration};

struct Adapter(PathBuf);

impl Adapter {
    fn call(&self, args: &[&str]) -> io::Result<String> {
        Ok(self.invoke(args, Stdio::null())?.trim().to_owned())
    }

    fn invoke(&self, args: &[&str], stdin: Stdio) -> io::Result<String> {
        let reply = Command::new(&self.0).args(args).stdin(stdin).output()?;
        if !reply.status.success() {
            return Err(Error::other(format!(
                "{} failed ({})",
                args[0], reply.status
            )));
        }
        String::from_utf8(reply.stdout).map_err(Error::other)
    }

    fn verify_delivery(&self, id: &str, target: &str) -> io::Result<()> {
        // Compare the entire record, including its terminating newline.
        let record = self.invoke(&["receipt", "home.test", id], Stdio::null())?;
        if record != format!("home.test {id} {target}\n") {
            return Err(Error::other("delivery receipt mismatch"));
        }
        Ok(())
    }

    fn effect(&self, driver: &File, args: &[&str], expected: &str) -> io::Result<()> {
        // Keep the dispatch lock alive in the child if the coordinator dies
        // before the provider has registered this operation.
        if self.invoke(args, driver.try_clone()?.into())?.trim() != expected {
            return Err(Error::other(format!("unconfirmed {}", args[0])));
        }
        Ok(())
    }

    fn now(&self) -> io::Result<u64> {
        self.call(&["now"])?.parse().map_err(Error::other)
    }
}

fn lock(name: &str) -> io::Result<File> {
    let file = File::options().create(true).append(true).open(name)?;
    file.lock()?;
    Ok(file)
}

fn shutdown(adapter: &Adapter) -> io::Result<()> {
    let preparation = File::options()
        .create(true)
        .append(true)
        .open("prepare.lock")?;
    preparation.try_lock().map_err(Error::other)?;
    let generation = {
        let _lock = lock("state.lock")?;
        let mut state = Journal::read()?;
        if !matches!(state.phase, Awake | Preparing) || state.pending() {
            return Err(Error::other("shutdown blocked by unresolved work"));
        }
        state.generation = state
            .generation
            .checked_add(1)
            .ok_or_else(|| Error::other("generation overflow"))?;
        state.phase = Preparing;
        state.save()?;
        state.generation
    };

    // Visits can invalidate the plan even while backup or alarm confirmation blocks.
    let plan = sleep::prepare(adapter, generation);
    let driver = lock("driver.lock")?;
    let guard = lock("state.lock")?;
    let mut state = Journal::read()?;
    if state.generation != generation || state.phase != Preparing {
        println!("cancelled");
        return Ok(());
    }
    let Some(plan) = plan? else {
        state.phase = Awake;
        return state.save();
    };
    let now = adapter.now()?;
    if now < plan.checked_at || now >= plan.expires || plan.alarm.is_some_and(|at| now >= at) {
        state.phase = Awake;
        return state.save();
    }
    state.phase = Stopping(plan.alarm);
    state.save()?;
    drop(guard);
    adapter.effect(&driver, &["stop", &generation.to_string()], "accepted")
}

fn visit(id: &str) -> io::Result<()> {
    let _guard = lock("state.lock")?;
    let mut state = Journal::read()?;
    if !state.visits.contains_key(id) {
        state.visits.insert(id.to_owned(), None);
        state.phase = match state.phase {
            Preparing => Awake,
            Stopping(_) => Waking,
            phase => phase,
        };
        state.save()?;
        println!("queued {id}");
    }
    Ok(())
}

fn alarm(adapter: &Adapter, generation: u64, at: u64) -> io::Result<bool> {
    let _guard = lock("state.lock")?;
    let mut state = Journal::read()?;
    if state.generation == generation && state.phase == Stopping(Some(at)) && adapter.now()? >= at {
        state.phase = Waking;
        state.save()?;
        return Ok(true);
    }
    Ok(false)
}

// Release both locks between observations so another process can join or recover.
fn step(adapter: &Adapter, visitor: Option<&str>) -> io::Result<bool> {
    let driver = lock("driver.lock")?;
    let _guard = lock("state.lock")?;
    let mut state = Journal::read()?;
    if let Some(id) = visitor {
        if let Some(target) = state
            .visits
            .get(id)
            .ok_or_else(|| Error::other("missing visit"))?
        {
            adapter.verify_delivery(id, target)?;
            println!("served {id} home.test {target}");
            return Ok(true);
        }
    }
    if !state.pending() && matches!(state.phase, Awake | Preparing) {
        return Ok(true);
    }

    let key = state.generation.to_string();
    let observation = adapter.call(&["inspect", &key])?;
    let Some(status) = observation.strip_prefix(&format!("{key} ")) else {
        return Err(Error::other("stale inspection"));
    };
    match status {
        "pending" => Ok(false),
        "cancelable" if state.phase == Cancelling => Ok(false),
        "cancelable" if state.phase == Waking => {
            adapter.effect(&driver, &["cancel", &key], "accepted")?;
            state.phase = Cancelling;
            state.save()?;
            Ok(false)
        }
        "cancelable" | "off" if matches!(state.phase, Stopping(_)) => Ok(true),
        "off" if state.phase == Resuming => Ok(false),
        "off" => {
            adapter.effect(&driver, &["resume", &key], "accepted")?;
            state.phase = Resuming;
            state.save()?;
            Ok(false)
        }
        _ => {
            let target = status
                .strip_prefix("running ")
                .filter(|s| valid_id(s))
                .ok_or_else(|| Error::other("unknown machine state"))?;
            match adapter.call(&["health", target])?.as_str() {
                "starting" => return Ok(false),
                "healthy" => (),
                _ => return Err(Error::other("health unconfirmed")),
            }
            state.phase = Awake;
            if !state.pending() {
                state.save()?;
            }
            while let Some((id, receipt)) = state.visits.iter_mut().find(|(_, r)| r.is_none()) {
                adapter.effect(&driver, &["serve", "home.test", id, target], "served")?;
                adapter.verify_delivery(id, target)?;
                *receipt = Some(target.to_owned());
                state.save()?;
            }
            if let Some(id) = visitor {
                println!("served {id} home.test {target}");
            }
            Ok(true)
        }
    }
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let usage = || {
        Error::other("usage: visit-stop DIR ADAPTER (sleep | visit ID | alarm GEN AT | reconcile)")
    };
    let [dir, program, action, rest @ ..] = args.as_slice() else {
        return Err(usage());
    };
    let adapter = Adapter(PathBuf::from(program).canonicalize()?);
    env::set_current_dir(dir)?;
    let visitor = match (action.as_str(), rest) {
        ("sleep", []) => return shutdown(&adapter),
        ("visit", [id]) if valid_id(id) => {
            visit(id)?;
            Some(id.as_str())
        }
        ("alarm", [generation, at]) => {
            if !alarm(
                &adapter,
                generation.parse().map_err(Error::other)?,
                at.parse().map_err(Error::other)?,
            )? {
                return Ok(());
            }
            None
        }
        ("reconcile", []) => None,
        _ => return Err(usage()),
    };
    for _ in 0..200 {
        if step(&adapter, visitor)? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err(Error::other("still pending, run reconcile"))
}
