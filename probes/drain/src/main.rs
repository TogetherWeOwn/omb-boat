use std::env;
use std::io;
use std::path::Path;
use std::process::{Command, ExitCode, ExitStatus};
use std::thread;
use std::time::Duration;

const POLL: Duration = Duration::from_secs(5);
const MAX_DELAY: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let receiver = env::var_os("WAKE").unwrap_or_default();
    let home = env::var_os("WAKE_HOME").unwrap_or_default();
    let controller = args.next().unwrap_or_default();
    if [&receiver, &home, &controller]
        .iter()
        .any(|path| !Path::new(path).is_absolute())
    {
        eprintln!("usage: WAKE=/receiver WAKE_HOME=/home drain /controller [args...]");
        return ExitCode::from(2);
    }

    let mut command = Command::new(receiver);
    command.arg("drain").arg(controller).args(args);
    supervise(std::iter::repeat_with(|| command.status()), thread::sleep);
    ExitCode::SUCCESS
}

fn supervise(
    attempts: impl IntoIterator<Item = io::Result<ExitStatus>>,
    mut sleep: impl FnMut(Duration),
) {
    let mut retry = POLL;
    for result in attempts {
        match result {
            Ok(status) if status.success() => {
                retry = POLL;
                sleep(POLL);
                continue;
            }
            Ok(status) => eprintln!("receiver drain failed ({status}), retrying in {retry:?}"),
            Err(error) => eprintln!("cannot run receiver drain ({error}), retrying in {retry:?}"),
        }
        sleep(retry);
        retry = (retry * 2).min(MAX_DELAY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn slow_drain_gets_a_full_pause_before_the_next_start() {
        let clock = Cell::new(0);
        let mut starts = Vec::new();
        let attempts = (0..3).map(|_| {
            starts.push(clock.get());
            clock.set(clock.get() + 45);
            Ok(ExitStatus::from_raw(0))
        });
        supervise(attempts, |pause| clock.set(clock.get() + pause.as_secs()));
        assert_eq!(starts, [0, 50, 100]);
    }

    #[test]
    fn errors_back_off_to_a_minute_and_success_resets_the_delay() {
        let scripts = [
            "exit 1",
            "kill -TERM $$",
            "exit 1",
            "exit 1",
            "exit 1",
            "exit 0",
            "exit 1",
            "exit 1",
        ];
        let missing = std::iter::once_with(|| Command::new("/dev/null/missing").status());
        let attempts = missing.chain(
            scripts
                .into_iter()
                .map(|script| Command::new("/bin/sh").args(["-c", script]).status()),
        );
        let mut pauses = Vec::new();
        supervise(attempts, |pause| pauses.push(pause.as_secs()));
        assert_eq!(pauses, [5, 10, 20, 40, 60, 60, 5, 5, 10]);
    }
}
