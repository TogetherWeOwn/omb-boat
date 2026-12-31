//! One private synthetic home per directory. Only the coordinator can dispatch commit.
use recovery::{Home, Result, Store};
use sleep::Coordinator;
use std::{
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::{symlink, DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

#[allow(dead_code)]
#[path = "../../deadline/src/state.rs"]
mod state;

const MACHINE: &str = "test-home";
const LEAD: u64 = 10;
const MS: u64 = 1000;

fn binary(name: &str) -> Result<PathBuf> {
    Ok(env::current_exe()?.with_file_name(name))
}

fn init(root: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(root)?;
    env::set_current_dir(root)?;
    for name in ["writer.lock", "gate", "controller", "visits"] {
        File::create_new(name)?;
    }
    fs::create_dir("wake")?;
    fs::create_dir("deadline")?;
    symlink(binary("sleep-recovery")?, "native")?;
    for (name, script) in [
        // Serialize the fake's read/modify/write even if a controller dies
        // with an accept still in flight. Status remains interruptible.
        (
            "mock",
            r#"#!/bin/sh
if [ "$2" = accept ]; then
    exec flock "$1/accept.lock" ./alarm.sh "$@"
fi
exec ./alarm.sh "$@"
"#,
        ),
        ("alarm.sh", include_str!("../../deadline/tests/alarm.sh")),
        ("fake", include_str!("../../keepalive/tests/fake.sh")),
    ] {
        fs::write(name, script)?;
        fs::set_permissions(name, fs::Permissions::from_mode(0o700))?;
    }
    let mut home = Home::new(Path::new("."))?;
    home.write()?;
    fs::write("latest", home.write()?.to_string())?;
    Store::create(Path::new("store"))?;
    fs::write("expiry", "60\n")?;
    fs::write("tick", "0\n")?;
    fs::write("now", "0")?;
    fs::write("fixture", MACHINE)?;
    Ok(())
}

fn read(name: &str) -> Result<String> {
    Ok(fs::read_to_string(name)?)
}

fn gate() -> Result<File> {
    let lock = File::open("gate")?;
    lock.lock()?;
    Ok(lock)
}

fn running() -> Result<()> {
    if Path::new("off").try_exists()? {
        return Err("writer is off".into());
    }
    Ok(())
}

fn native(args: &[&str]) -> Result<String> {
    let out = Command::new(env::current_dir()?.join("native"))
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err("native command failed".into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn deadline() -> Result<Command> {
    let mut cmd = Command::new(binary("deadline")?);
    cmd.arg("deadline")
        .arg(env::current_dir()?.join("mock"))
        .arg("wake");
    Ok(cmd)
}

fn begin() -> Result<state::Request> {
    let out = deadline()?.arg("begin").output()?;
    let wake = state::Journal::open(Path::new("deadline"))?
        .read()?
        .ok_or("no request")?;
    if !out.status.success()
        || out.stdout != format!("{}\n", wake.generation).as_bytes()
        || wake.phase != state::Phase::Asking
    {
        return Err("wake request failed".into());
    }
    Ok(wake)
}

fn cancel() -> Result<()> {
    if Path::new("grant").try_exists()? {
        let grant = read("grant")?;
        let g = grant.split(' ').next().ok_or("missing generation")?;
        if native(&["cancel", g])? != format!("cancelled {g}\n") {
            return Err("cancellation failed".into());
        }
    }
    Ok(())
}

// Supersede any old readback without fabricating a native sleep reply.
// Reserve a newer generation for a direct, cancellation-only alarm command.
fn revoke() -> Result<()> {
    cancel()?;
    let id = begin()?.generation.to_string();
    let status = Command::new("./mock")
        .args(["wake", "accept", &id, "null", "0"])
        .status()?;
    let out = Command::new("./mock").args(["wake", "status"]).output()?;
    if !status.success()
        || !out.status.success()
        || out.stdout != format!("cancelled {id}\n").as_bytes()
    {
        return Err("unconfirmed alarm cancellation".into());
    }
    Ok(())
}

fn machine(cmd: &mut Command) -> Result<()> {
    let root = env::current_dir()?;
    cmd.args(["--disposable", MACHINE, "--fake"])
        .arg(root.join("fake"))
        .env("FAKE_DIR", root);
    Ok(())
}

// The fake TTL clock is driven explicitly, including during alarm latency.
// Hold the gate across each extension and its readback.
fn protect(tick: u64) -> Result<()> {
    running()?;
    if tick < read("tick")?.trim().parse()? {
        return Err("regressed TTL clock".into());
    }
    fs::write("tick", format!("{tick}\n"))?;
    let mut cmd = Command::new(binary("keepalive")?);
    machine(&mut cmd)?;
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    writeln!(child.stdin.take().unwrap(), "{tick} 0 false true -")?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err("unsafe: keepalive failed".into());
    }
    let _ = io::stderr().write_all(&out.stdout);
    Ok(())
}

fn now() -> Result<u64> {
    Ok(read("now")?.parse()?)
}

fn wall() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn coordinator() -> Result<Coordinator> {
    let root = env::current_dir()?;
    let adapter = root.join("native");
    Ok(Coordinator::open(
        &root, &adapter, &adapter, &adapter, LEAD,
    )?)
}

// On reopen, incomplete preparation becomes cancellation. An uncertain
// commit is inspected and reversed by the supplied coordinator.
fn recover(c: &mut Coordinator) -> Result<()> {
    while c.needs_step() {
        c.step(now()?)?;
    }
    Ok(())
}

struct Attempt {
    generation: u64,
    ack: i64,
    expires: u64,
    due: u64,
    wake: state::Request,
    intent: state::Intent,
}

impl Attempt {
    fn prepare(c: &mut Coordinator) -> Result<Self> {
        running()?;
        protect(read("tick")?.trim().parse()?)?;
        let tick = now()?;
        c.report(true, None, tick)?;
        let wake = begin()?;
        c.step(tick)?; // Native prepare, including validation of its response.
        let grant = read("grant")?;
        let fields = grant.split(' ').collect::<Vec<_>>();
        let [g, expiry, deadline, seq] = fields.as_slice() else {
            return Err("invalid grant".into());
        };
        let due = deadline.parse::<u64>()?;
        let delta = due
            .checked_sub(tick)
            .and_then(|d| d.checked_mul(MS))
            .ok_or("invalid due")?;
        let intent = state::Intent {
            due: Some(wake.started.checked_add(delta).ok_or("deadline overflow")?),
            lead: LEAD * MS,
        };
        Ok(Self {
            generation: g.parse()?,
            ack: seq.parse()?,
            expires: expiry.parse()?,
            due,
            wake,
            intent,
        })
    }

    fn evidence(&self) -> Result<()> {
        let Self {
            generation: g,
            ack,
            expires,
            due,
            ..
        } = self;
        if read("grant")? != format!("{g} {expires} {due} {ack}")
            || read("latest")? != ack.to_string()
            || read("receipt")? != format!("verified-{g}-{ack}")
        {
            return Err("consent or receipt changed".into());
        }
        let trial = &PathBuf::from(format!("verification-{g}"));
        let receipt = Store::open(Path::new("store"))?.restore_for_sleep(trial, *g, *ack)?;
        fs::remove_dir_all(trial)?;
        if !receipt.covers(*g, *ack) {
            return Err("incomplete backup".into());
        }
        Ok(())
    }

    fn confirm(&self) -> Result<()> {
        self.evidence()?;
        let root = env::current_dir()?;
        let mut cmd = Command::new(binary("sleep-safety")?);
        cmd.arg("deadline").arg(root.join("mock")).arg("wake");
        machine(&mut cmd)?;
        let id = self.wake.generation;
        // Only a successful native prepare and verified publication reach here.
        let mut child = cmd
            .args([
                &id.to_string(),
                "verified",
                "true",
                "false",
                "reply",
                "200",
                "true",
                &self.intent.deadline(),
                &self.intent.lead.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        reader.read_line(&mut line)?;
        if line == format!("stay-awake {id}\n") {
            let _gate = gate()?;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(read("tick")?.as_bytes())?;
            // Drain the single tick's reply even when diagnostics are disconnected.
            let mut report = Vec::new();
            let drained = reader.read_to_end(&mut report);
            let status = child.wait()?;
            drained?;
            let _ = io::stderr().write_all(&report);
            if !status.success() {
                return Err("unsafe: wake and keepalive failed".into());
            }
            return Err("wake not confirmed".into());
        }
        drop(child.stdin.take());
        let extra = std::io::copy(&mut reader, &mut std::io::sink())?;
        if !child.wait()?.success() || extra != 0 || line != format!("sleep {id}\n") {
            return Err("invalid safety decision".into());
        }
        Ok(())
    }

    fn check_wake(&self) -> Result<()> {
        let id = self.wake.generation;
        let check = deadline()?
            .args(["check", &id.to_string(), "verified"])
            .output()?;
        if !check.status.success() || check.stdout != format!("sleep {id}\n").as_bytes() {
            return Err("final wake check failed".into());
        }
        Ok(())
    }

    fn commit(self, c: &mut Coordinator) -> Result<u64> {
        let journal = state::Journal::open(Path::new("deadline"))?;
        let expected = state::Request {
            phase: state::Phase::Confirmed(self.intent),
            ..self.wake
        };
        let at = self.intent.wake().ok_or("missing wake")?;
        let tick = now()?;
        self.evidence()?;
        let time = wall()?;
        if journal.read()? != Some(expected)
            || !expected.fresh(time)
            || time >= at
            || read("wake/current")? != format!("armed {} {at}\n", expected.generation)
            || tick >= self.expires
        {
            return Err("expired or superseded".into());
        }
        // Native commit re-restores the snapshot and consumes this grant
        // under writer.lock. No writer, tick or cancellation can overtake it.
        c.step(tick)?;
        c.step(tick)?;
        if c.needs_step() || read("off")? != self.generation.to_string() {
            return Err("stop unconfirmed".into());
        }
        Ok(self.generation)
    }
}

// The driver has one source of visits. Each byte represents one resume
// request. After recovery the coordinator's served list is the durable
// cursor, including any interrupted resume that inspection just resolved.
fn deliver_visits(c: &mut Coordinator) -> Result<bool> {
    let count = fs::metadata("visits")?.len();
    let served = c.served().len() as u64;
    for _ in served..count {
        c.visit("visitor")?;
    }
    Ok(count > served)
}

fn suspend(c: &mut Coordinator, gate: &File) -> Result<u64> {
    let attempt = Attempt::prepare(c)?;
    // Keep ownership, but let ticks, writes and visitors through while
    // external commands run. Reacquire even on failure before recovery.
    gate.unlock()?;
    let result: Result<()> = (|| {
        c.step(now()?)?; // Stage, verify and publish.
        attempt.confirm()?;
        c.step(now()?)?; // Record the native alarm after external confirmation.
        attempt.check_wake()
    })();
    gate.lock()?;
    result?;
    if deliver_visits(c)? {
        return Err("visit cancelled suspend".into());
    }
    attempt.commit(c)
}

// Deliver the simulated event printed by the alarm fixture. A visit can
// also wake the writer independently of this scheduled event.
fn fire(c: &mut Coordinator, id: u64, at: u64) -> Result<()> {
    let request = state::Journal::open(Path::new("deadline"))?
        .read()?
        .ok_or("missing request")?;
    let generation = read("off")?.parse::<u64>()?;
    let alarm = read("alarm")?;
    let fields = alarm.split(' ').collect::<Vec<_>>();
    let [g, _, when] = fields.as_slice() else {
        return Err("invalid native alarm".into());
    };
    if request.generation != id
        || !matches!(request.phase, state::Phase::Confirmed(i) if i.wake() == Some(at))
        || read("wake/current")? != format!("armed {id} {at}\n")
        || g.parse::<u64>()? != generation
    {
        return Err("stale alarm".into());
    }
    let scheduled = when.parse::<u64>()?;
    let tick = scheduled.max(now()?);
    fs::write("now", tick.to_string())?;
    c.fire(generation, scheduled, tick)?;
    recover(c)?;
    running()
}

// Return the committed reply so output failure cannot enter action recovery.
fn run(args: &[&str]) -> Result<Option<String>> {
    let [root, action, rest @ ..] = args else {
        return Err("usage: safe-suspend ROOT ACTION [T]".into());
    };
    if *action == "init" && rest.is_empty() {
        return init(Path::new(root)).map(|()| None);
    }
    env::set_current_dir(root)?;
    if read("fixture")? != MACHINE {
        return Err("expected disposable fixture".into());
    }
    match (*action, rest) {
        ("suspend" | "recover" | "resume", []) | ("fire", [_, _]) => {
            let gate = gate()?;
            let owner = File::open("controller")?;
            if *action == "resume" {
                let mut visits = File::options().append(true).open("visits")?;
                visits.write_all(b"v")?;
                visits.sync_all()?;
                // Only an awake suspend doing external work releases the
                // gate while retaining ownership. It must drain before stop.
                match owner.try_lock() {
                    Ok(()) => {}
                    Err(std::fs::TryLockError::WouldBlock) => return running().map(|()| None),
                    Err(e) => return Err(e.into()),
                }
            } else {
                owner.try_lock()?;
            }
            let mut c = coordinator()?;
            recover(&mut c)?;
            if deliver_visits(&mut c)? {
                recover(&mut c)?;
                running()?;
                if *action == "suspend" {
                    return Err("visit cancelled suspend".into());
                }
            }
            if let [id, at] = rest {
                return fire(&mut c, id.parse()?, at.parse()?).map(|()| None);
            }
            if *action == "suspend" {
                match suspend(&mut c, &gate) {
                    Ok(generation) => return Ok(Some(format!("sleep {generation}\n"))),
                    Err(error) => {
                        drop(c);
                        let mut reopened = coordinator()?;
                        recover(&mut reopened)?;
                        deliver_visits(&mut reopened)?;
                        protect(read("tick")?.trim().parse()?)?;
                        return Err(error);
                    }
                }
            }
        }
        _ => {
            let _gate = gate()?;
            running()?;
            match (*action, rest) {
                ("write", []) => return native(&["write"]).map(Some),
                ("cancel", []) => revoke()?,
                ("tick", [t]) => {
                    if let Err(e) = protect(t.parse()?) {
                        cancel()?;
                        return Err(e);
                    }
                }
                ("advance", [t]) => {
                    let tick = t.parse::<u64>()?;
                    if tick < now()? {
                        cancel()?;
                        return Err("native clock regressed".into());
                    }
                    fs::write("now", tick.to_string())?;
                }
                _ => return Err("unexpected command or time regression".into()),
            }
        }
    }
    Ok(None)
}

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let reply = match run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Ok(None) => return ExitCode::SUCCESS,
        Ok(Some(reply)) => reply,
        Err(error) => {
            let _ = writeln!(io::stderr(), "Error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut out = io::stdout().lock();
    if out
        .write_all(reply.as_bytes())
        .and_then(|_| out.flush())
        .is_err()
    {
        let _ = writeln!(
            io::stderr(),
            "{} committed but unacknowledged ({}). Check latest and off. Do not retry.",
            args[1],
            reply.trim_end()
        );
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}
