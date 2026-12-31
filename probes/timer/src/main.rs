use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const POLL: Duration = Duration::from_millis(500);

enum Status {
    Idle,
    Exhausted,
    Pending {
        command: &'static str,
        generation: u64,
        at: u64,
        trigger: u64,
    },
}

fn parse(line: &str) -> io::Result<Status> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid alarm status {line:?}"),
        )
    };
    let mut fields = line.strip_suffix('\n').unwrap_or(line).split(' ');
    let kind = fields.next().unwrap();
    let numbers = fields
        .map(|word| {
            if !word.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            word.parse::<u64>().map_err(|_| invalid())
        })
        .collect::<io::Result<Vec<_>>>()?;
    match (kind, numbers.as_slice()) {
        ("empty", []) | ("cancelled", [_]) | ("delivered", [_, _]) => Ok(Status::Idle),
        ("exhausted", [_, _]) => Ok(Status::Exhausted),
        ("armed", &[generation, at]) => Ok(Status::Pending {
            command: "due",
            generation,
            at,
            trigger: at,
        }),
        ("retry", &[generation, at, _, trigger]) => Ok(Status::Pending {
            command: "due",
            generation,
            at,
            trigger,
        }),
        ("recovery", &[generation, at, 0..=4, trigger]) if trigger > at => Ok(Status::Pending {
            command: "recover",
            generation,
            at,
            trigger,
        }),
        _ => Err(invalid()),
    }
}

unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}

fn run(cmd: &mut Command, limit: Duration) -> io::Result<String> {
    let start = Instant::now();
    let mut child = cmd.process_group(0).stdin(Stdio::null()).spawn()?;
    loop {
        match child.try_wait() {
            Ok(Some(exit)) if exit.success() => break,
            Ok(Some(exit)) => return Err(io::Error::other(exit.to_string())),
            Ok(None) if start.elapsed() < limit => sleep(Duration::from_millis(10)),
            result => {
                // SAFETY: process_group(0) made this unreaped child the group
                // leader. A negative PID targets its group, including the receiver.
                unsafe {
                    kill(-(child.id() as i32), 9);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().unwrap_or_else(|| {
                    io::Error::new(io::ErrorKind::TimedOut, "alarm timed out")
                }));
            }
        }
    }

    let mut line = String::new();
    if let Some(pipe) = child.stdout {
        // A descendant could still hold the pipe open after alarm exits.
        const F_SETFL: i32 = 4;
        const O_NONBLOCK: i32 = 0o4000;
        // SAFETY: pipe owns this fd. F_SETFL takes an integer flag argument.
        if unsafe { fcntl(pipe.as_raw_fd(), F_SETFL, O_NONBLOCK) } == -1 {
            return Err(io::Error::last_os_error());
        }
        pipe.take(257).read_to_string(&mut line)?;
        if line.len() > 256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid oversized alarm status",
            ));
        }
    }
    Ok(line)
}

fn tick(alarm: &Path, dir: &Path, wake: &Path) -> io::Result<Duration> {
    let line = run(
        Command::new(alarm)
            .arg(dir)
            .arg("status")
            .env("ALARM_SHOW_RECOVERY", "1")
            .stdout(Stdio::piped()),
        Duration::from_secs(2),
    )
    .map_err(|e| io::Error::other(format!("alarm status failed: {e}")))?;
    match parse(&line)? {
        Status::Idle => (),
        Status::Exhausted => return Err(io::Error::other(line.trim_end())),
        Status::Pending {
            command,
            generation,
            at,
            trigger,
        } => {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis() as u64;
            if trigger > now {
                return Ok(POLL.min(Duration::from_millis(trigger - now)));
            }
            run(
                Command::new(alarm)
                    .arg(dir)
                    .arg(command)
                    .arg(generation.to_string())
                    .arg(at.to_string())
                    .arg(now.to_string())
                    .arg(wake)
                    .stdout(Stdio::null()),
                Duration::from_secs(7),
            )
            .map_err(|e| {
                io::Error::other(format!("alarm {command} {generation} {at} failed: {e}"))
            })?;
        }
    }
    Ok(POLL)
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .collect();
    let (alarm, dir, wake) = match args.as_slice() {
        [alarm, dir, wake] if alarm.is_absolute() && wake.is_absolute() => (alarm, dir, wake),
        _ => {
            eprintln!("usage: timer /absolute/alarm DIR /absolute/wake");
            return ExitCode::from(2);
        }
    };
    let mut previous = None;
    loop {
        let result = tick(alarm, dir, wake);
        let error = result.as_ref().err().map(ToString::to_string);
        if error != previous {
            if let Some(message) = &error {
                eprintln!("timer: {message}");
            }
            previous = error;
        }
        sleep(result.unwrap_or(POLL));
    }
}
