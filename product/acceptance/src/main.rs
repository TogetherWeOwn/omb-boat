mod app;
mod boat;
mod drill;
mod local;

use std::{path::Path, process::ExitCode};

type Result<T> = std::result::Result<T, &'static str>;

const USAGE: &str =
    "Usage: omb-acceptance <exercise|recovery> CONFIG STATE_DIR --confirm-owned-synthetic";

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let [stage, config, state, confirm] = args.as_slice() else {
        return Err(USAGE);
    };
    if confirm != "--confirm-owned-synthetic" || (stage != "exercise" && stage != "recovery") {
        return Err(USAGE);
    }
    let config = local::Config::load(Path::new(config))?;
    let state = local::State::open(Path::new(state))?;
    let live = drill::Live::new(&config);
    if stage == "exercise" {
        drill::exercise(&live, &config, &state)?;
        println!(
            "PASS exercise: 2 owner sessions, 1 cold resume, 1 unattended resume, 1 durable quiet run, 1 recovery pin"
        );
    } else {
        drill::recovery(&live, &config, &state)?;
        println!(
            "PASS recovery: 1 restored receipt and 1 replacement write acknowledged and read back"
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("INCOMPLETE: {reason}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
