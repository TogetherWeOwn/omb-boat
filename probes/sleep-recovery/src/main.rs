//! Foreground command adapter for a private synthetic fixture.
use recovery::{Home, RecoveryReceipt, Result, Store};
use std::fs::{self, File};
use std::path::Path;
use std::{env, process};

fn latest() -> Result<i64> {
    Ok(fs::read_to_string("latest")?.parse()?)
}

fn write(home: &mut Home) -> Result<i64> {
    let seq = home.write()?;
    fs::write("latest", seq.to_string())?;
    Ok(seq)
}

fn token(receipt: &RecoveryReceipt) -> String {
    format!("verified-{}-{}", receipt.generation(), receipt.recovered())
}

fn commit(g: &str, expires: &str, due: &str, id: &str) -> Result<()> {
    let generation = g.parse()?;
    let ack = latest()?;
    Home::reopen_live(Path::new("."), ack)?;
    if fs::read_to_string("grant")? != format!("{g} {expires} {due} {ack}")
        || fs::read_to_string("alarm")? != format!("{g} {due} 90")
        || fs::read_to_string("receipt")? != id
    {
        return Err("missing or changed confirmation".into());
    }
    // Publication may have been damaged since the backup command returned.
    let store = Store::open(Path::new("store"))?;
    let trial = Path::new("trial");
    let receipt = store.restore_for_sleep(trial, generation, ack)?;
    fs::remove_dir_all(trial)?;
    if !receipt.covers(generation, ack) || token(&receipt) != id {
        return Err("stale receipt".into());
    }
    fs::remove_file("grant")?;
    fs::write("off", g)?;
    Ok(())
}

fn main() -> Result<()> {
    // The test installs a symlink to this executable inside each fixture.
    let mut args = env::args();
    let path = args.next().ok_or("missing adapter path")?;
    env::set_current_dir(Path::new(&path).parent().ok_or("missing fixture")?)?;
    let lock = File::open("writer.lock")?;
    lock.lock()?;
    let args: Vec<_> = args.collect();
    let fields: Vec<_> = args.iter().map(String::as_str).collect();
    let running = !Path::new("off").try_exists()?;
    match fields.as_slice() {
        ["write"] if running => {
            let mut home = Home::reopen_live(Path::new("."), latest()?)?;
            println!("{}", write(&mut home)?);
        }
        ["prepare", g] if running => {
            // A repeated prepare must never refresh an old grant after a write.
            let generation = g.parse::<u64>()?;
            File::create_new(format!("prepared-{generation}"))?;
            fs::write("grant", format!("{g} 20 100 {}", latest()?))?;
            println!("accepted {g} 20 100");
        }
        ["backup", g, due] if running => {
            let generation = g.parse()?;
            let mut home = Home::reopen_live(Path::new("."), latest()?)?;
            let mut store = Store::open(Path::new("store"))?;
            store.stage(&home, generation)?;
            // Deterministic interruptions at the staging boundary.
            match fs::read_to_string("fault").as_deref() {
                Ok("pending") => {
                    println!("pending {g} {due}");
                    return Ok(());
                }
                Ok("interrupt") => {
                    // Model exit between the two publication renames.
                    let slot = Path::new("store/committed").join(generation.to_string());
                    fs::create_dir(&slot)?;
                    fs::rename(
                        Path::new("store/staging").join(generation.to_string()),
                        slot.join("snapshot"),
                    )?;
                    process::exit(42);
                }
                Ok("write") => {
                    write(&mut home)?;
                }
                _ => {}
            }
            let receipt = store.publish(&home, generation)?;
            if !receipt.covers(generation, latest()?) {
                return Err("stale publication".into());
            }
            let id = token(&receipt);
            fs::write("receipt", &id)?;
            println!("durable {g} {due} {id}");
        }
        ["arm", g, due, at] if running => {
            fs::write("alarm", format!("{g} {due} {at}"))?;
            println!("confirmed {g} {due} {at}");
        }
        ["commit", g, expires, due, id] if running => {
            if commit(g, expires, due, id).is_ok() {
                println!("committed {g}");
            } else {
                println!("refused {g}");
            }
        }
        ["cancel", g] if running => {
            if Path::new("grant").try_exists()? {
                fs::remove_file("grant")?;
            }
            fs::write("cancelled", g)?;
            println!("cancelled {g}");
        }
        ["inspect", g] => println!("{} {g}", if running { "running" } else { "off" }),
        ["resume", g] if fs::read_to_string("off")? == *g => {
            if Path::new("live").try_exists()? {
                Home::reopen_live(Path::new("."), latest()?)?;
            } else {
                Home::restart(
                    &Store::open(Path::new("store"))?,
                    Path::new("live"),
                    g.parse()?,
                    latest()?,
                )?;
            }
            fs::remove_file("off")?;
            println!("resumed {g}");
        }
        _ => return Err("unexpected command or machine state".into()),
    }
    Ok(())
}
