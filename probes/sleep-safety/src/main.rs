use std::{
    env,
    io::{self, BufRead, Write},
    path::Path,
    process::{Command, ExitCode, Stdio},
    thread,
};

enum Decision {
    Sleep,
    StayAwake { refused: bool },
}

fn decide(
    bin: &Path,
    home: &[&str],
    generation: &str,
    backup: &str,
    idle: bool,
    busy: bool,
    action: &[&str],
) -> Decision {
    let deadline = |operation: &str, evidence: &[&str], expected: &str| {
        Command::new(bin.with_file_name("deadline"))
            .args(home)
            .args([operation, generation])
            .args(evidence)
            .stderr(Stdio::inherit())
            .output()
            .is_ok_and(|out| {
                out.status.success()
                    && out.stdout == format!("{expected} {generation}\n").as_bytes()
            })
    };

    let confirmed = match action {
        [] => true,
        ["reply", fields @ ..] => deadline("reply", fields, "confirmed"),
        ["retry"] => deadline("retry", &[], "confirmed"),
        _ => false,
    };
    if confirmed && idle && !busy && backup == "verified" && deadline("check", &[backup], "sleep") {
        Decision::Sleep
    } else {
        Decision::StayAwake {
            refused: matches!(action, ["reply", "409", ..]),
        }
    }
}

fn protect(bin: &Path, machine: &[&str], idle: bool, busy: bool, refused: bool) -> io::Result<()> {
    let mut child = Command::new(bin.with_file_name("keepalive"))
        .args(machine)
        .stdin(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().unwrap();
    // Report failed renewals even if the caller is still waiting to send its next tick.
    let feeder = thread::spawn(move || -> io::Result<()> {
        let prepare = if refused { "409" } else { "-" };
        for line in io::stdin().lock().lines() {
            let tick = line?.parse::<u64>().map_err(io::Error::other)?;
            writeln!(pipe, "{tick} 0 {idle} {busy} {prepare}")?;
        }
        Ok(())
    });
    if !child.wait()?.success() {
        return Err(io::Error::other("keepalive failed"));
    }
    feeder
        .join()
        .map_err(|_| io::Error::other("input failed"))?
}

fn run(args: &[&str]) -> Option<io::Result<()>> {
    let [_, alarm, _, "--disposable", id, "--fake", fake, generation, backup, idle, busy, action @ ..] =
        args
    else {
        return None;
    };
    if !Path::new(alarm).is_absolute()
        || !Path::new(fake).is_absolute()
        || !id.starts_with("test-")
        || id.len() <= 5
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || generation.parse::<u64>().ok()?.to_string() != *generation
    {
        return None;
    }
    let idle = idle.parse().ok()?;
    let busy = busy.parse().ok()?;
    let bin = match env::current_exe() {
        Ok(bin) => bin,
        Err(e) => return Some(Err(e)),
    };
    Some(
        match decide(&bin, &args[..3], generation, backup, idle, busy, action) {
            Decision::Sleep => writeln!(io::stdout(), "sleep {generation}"),
            Decision::StayAwake { refused } => writeln!(io::stdout(), "stay-awake {generation}")
                .and_then(|_| protect(&bin, &args[3..7], idle, busy, refused)),
        },
    )
}

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Some(Ok(())) => ExitCode::SUCCESS,
        Some(Err(error)) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::FAILURE,
        Some(Err(error)) => {
            let _ = writeln!(io::stderr(), "unsafe {error}");
            ExitCode::FAILURE
        }
        None => {
            let _ = writeln!(io::stderr(), "usage: sleep-safety STATE /ALARM DIR --disposable test-ID --fake /FAKE G BACKUP IDLE BUSY [reply HTTP OK DUE LEAD | retry]");
            ExitCode::from(2)
        }
    }
}
