use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub struct Adapter {
    pub executable: PathBuf,
    pub machine: String,
}

impl Adapter {
    pub fn info(&self, tick: u64) -> Result<u64, &'static str> {
        let child = run(Command::new(&self.executable)
            .args(["info", &self.machine, &tick.to_string()])
            .stdout(Stdio::piped()))?;

        // Foreground adapters finish before we read. A full pipe triggers the same timeout.
        let mut reply = String::new();
        child
            .stdout
            .unwrap()
            .take(1025)
            .read_to_string(&mut reply)
            .map_err(|_| "unreadable info")?;
        if reply.len() > 1024 {
            return Err("oversized info");
        }
        let mut fields = reply.split_ascii_whitespace();
        if fields.next() != Some(self.machine.as_str())
            || fields.next() != Some("running")
            || fields.next() != Some(tick.to_string().as_str())
        {
            return Err("unexpected machine, state or tick");
        }
        let expiry = fields.next().ok_or("missing expiry")?;
        if fields.next().is_some() || !expiry.bytes().all(|b| b.is_ascii_digit()) {
            return Err("invalid info");
        }
        expiry.parse().map_err(|_| "invalid expiry")
    }

    pub fn extend(&self, tick: u64, ttl: u64) {
        // Only a subsequent info can confirm the effect, even on exit zero.
        let _ = run(Command::new(&self.executable)
            .args(["extend", &self.machine, &tick.to_string(), &ttl.to_string()])
            .stdout(Stdio::null()));
    }
}

fn run(command: &mut Command) -> Result<Child, &'static str> {
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "adapter launch failed")?;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(child),
            Ok(Some(_)) => return Err("adapter failed"),
            Ok(None) => thread::sleep(Duration::from_millis(2)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("adapter did not finish")
}
