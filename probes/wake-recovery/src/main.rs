use std::env;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

// Share visit-stop's durable state format. Only visit-stop writes the journal.
#[allow(dead_code)]
#[path = "../../visit-stop/src/journal.rs"]
mod journal;
use journal::{Journal, Phase};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

// The shutdown coordinator speaks seconds. Timer and receiver speak milliseconds.
struct Alarm(u64);

impl Alarm {
    fn millis(&self) -> Result<u64> {
        self.0.checked_mul(1000).ok_or("alarm time overflow".into())
    }

    fn due(&self) -> Result<u64> {
        self.0.checked_add(10).ok_or("deadline overflow".into())
    }

    fn arm(&self) -> Result<()> {
        let due = Alarm(self.due()?).millis()?;
        expect(
            "alarm",
            &["state", "accept", "1", &due.to_string(), "10000"],
            &format!("armed 1 {}\n", self.millis()?),
        )?;
        println!("armed 1 {}", self.0);
        Ok(())
    }

    fn delivered(key: &str) -> Result<Self> {
        let ms: u64 = key
            .strip_prefix("alarm-1-")
            .ok_or("unexpected wake key")?
            .parse()?;
        let alarm = Alarm(ms / 1000);
        if key != format!("alarm-1-{}", alarm.millis()?) || now()? < alarm.0 {
            return Err("invalid or early wake".into());
        }
        expect(
            "alarm",
            &["state", "status"],
            &format!("delivered 1 {ms}\n"),
        )?;
        Ok(alarm)
    }
}

fn sibling(name: &str) -> Result<Command> {
    Ok(Command::new(env::current_exe()?.with_file_name(name)))
}

fn expect(program: &str, args: &[&str], receipt: &str) -> Result<()> {
    let output = sibling(program)?
        .args(args)
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() || output.stdout != receipt.as_bytes() {
        return Err(format!("{program} {} unconfirmed", args[0]).into());
    }
    Ok(())
}

fn coordinator(args: &[&str]) -> Result<Command> {
    let mut cmd = sibling("visit-stop")?;
    cmd.arg(".").arg(env::current_exe()?).args(args);
    Ok(cmd)
}

fn receipt(id: &str) -> Result<()> {
    expect(
        "visit-recovery",
        &["receipt", "home.test", id],
        &format!("home.test {id} 2\n"),
    )
}

fn wake() -> Result<()> {
    let key = env::var("WAKE_KEY")?;
    let at = Alarm::delivered(&key)?;
    // A visitor or an interrupted drain may have already consumed the alarm
    // transition. In that case the alarm command alone is a successful no-op.
    for args in [&["alarm", "1", &at.0.to_string()][..], &["reconcile"]] {
        if !coordinator(args)?.status()?.success() {
            return Err("wake still pending".into());
        }
    }

    let guard = File::open("state.lock")?;
    guard.lock()?;
    let state = Journal::read()?;
    if state.generation != 1 || state.phase != Phase::Awake {
        return Err("shutdown unresolved".into());
    }
    for (id, target) in state.visits {
        if target.as_deref() != Some("2") {
            return Err("visit unresolved".into());
        }
        receipt(&id)?;
    }

    // A previous cutover doesn't establish health for a late alarm.
    expect("visit-recovery", &["health", "2"], "healthy\n")?;
    // Receiver may have crashed after delivery but before writing done.
    if !std::path::Path::new(&format!("delivery-{key}")).try_exists()? {
        expect(
            "visit-recovery",
            &["serve", "home.test", &key, "2"],
            "served\n",
        )?;
    }
    receipt(&key)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["sleep", at] => {
            let at = Alarm(at.parse()?);
            if at.0 <= now()? {
                return Err("expected a future alarm".into());
            }
            let status = coordinator(&["sleep"])?
                .env("WAKE_DUE", at.due()?.to_string())
                .status()?;
            if !status.success() {
                return Err("scheduled shutdown unconfirmed".into());
            }
            let guard = File::open("state.lock")?;
            guard.lock()?;
            let state = Journal::read()?;
            if state.generation != 1 || state.phase != Phase::Stopping(Some(at.0)) {
                return Err("scheduled shutdown unconfirmed".into());
            }
        }
        ["visit", id] if !id.starts_with("alarm-") => {
            return Err(coordinator(&words)?.exec().into())
        }
        ["wake"] => return wake(),

        // Adapter calls from visit-stop. Preserve its stdin dispatch lock on exec.
        ["now"] => println!("{}", now()?),
        ["sleep"] => println!("200 true {}", env::var("WAKE_DUE")?),
        ["arm", "1", at] => return Alarm(at.parse()?).arm(),
        ["power" | "backup" | "stop" | "inspect" | "resume" | "health" | "serve" | "receipt", ..] => {
            return Err(sibling("visit-recovery")?.args(&args).exec().into())
        }
        _ => return Err("usage: wake-recovery sleep AT_SECONDS | visit ID | wake".into()),
    }
    Ok(())
}
