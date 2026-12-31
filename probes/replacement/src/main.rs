use std::env;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn lock(path: &str) -> Result<File> {
    let file = File::options().create(true).append(true).open(path)?;
    file.lock()?;
    Ok(file)
}

fn publish(path: &str, record: &str) -> Result<()> {
    let temp = format!("{path}.tmp");
    let mut file = File::create(&temp)?;
    file.write_all(record.as_bytes())?;
    file.sync_all()?;
    fs::rename(temp, path)?;
    File::open(".")?.sync_all()?;
    Ok(())
}

fn machine(args: &[&str]) -> Result<String> {
    let output = Command::new(env::current_exe()?.with_file_name("fake-machine"))
        .args(args)
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err(format!("{} failed", args[0]).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn confirm_loss(old: &str) -> Result<()> {
    match machine(&["status", old])?.as_str() {
        "lost" => Ok(()),
        "present" => Err("machine still present".into()),
        "missing" => Err("loss unconfirmed, retry later".into()),
        _ => Err("unknown status".into()),
    }
}

enum Progress {
    Pending,
    Restored(String),
}

fn valid_digest(hash: &str) -> bool {
    let digest = hash.strip_prefix("replay:").unwrap_or(hash);
    digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
}

fn replace(old: &str, generation: &str, replay: bool) -> Result<String> {
    let _coordinator = lock("coordinator.lock")?;
    let before = fs::read_to_string("bookmark")?;
    let fields = before.split_whitespace().collect::<Vec<_>>();
    match fields.as_slice() {
        [new, previous, source, hash, last]
            if new.parse::<u64>()? != previous.parse::<u64>()?
                && source.parse::<u64>().is_ok()
                && valid_digest(hash)
                && last.parse::<i64>()? > 0 =>
        {
            if *previous == old && *source == generation && hash.starts_with("replay:") == replay {
                return Ok(before);
            }
            if *new != old {
                return Err("stale bookmark".into());
            }
        }
        [target] if *target == old => (),
        _ => return Err("stale or invalid bookmark".into()),
    }

    confirm_loss(old)?;
    let verified = if replay {
        machine(&["verify", generation, old])?
    } else {
        if std::path::Path::new(&format!("ack-{old}")).try_exists()? {
            return Err("journal capture requires --replay".into());
        }
        machine(&["verify", generation])?
    };
    let (hash, last) = verified.split_once(' ').ok_or("invalid verification")?;
    if !valid_digest(hash) || hash.starts_with("replay:") != replay || last.parse::<i64>()? < 1 {
        return Err("invalid generation evidence".into());
    }
    let path = format!("replacement-{old}");
    let pin = format!("{generation} {hash} {last}");
    let progress = match fs::read_to_string(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => {
            publish(&path, &format!("{pin} pending\n"))?;
            Progress::Pending
        }
        Err(err) => return Err(err.into()),
        Ok(record) => match record.trim_end().rsplit_once(' ') {
            Some((saved, "pending")) if saved == pin => Progress::Pending,
            Some((saved, id)) if saved == pin => Progress::Restored(id.parse::<u64>()?.to_string()),
            _ => return Err("generation does not match pending replacement".into()),
        },
    };

    let new = match progress {
        Progress::Pending => {
            let new = machine(&["create", old])?.parse::<u64>()?.to_string();
            if new == old {
                return Err("expected a fresh machine".into());
            }
            if machine(&["restore", &new, generation, hash])? != last {
                return Err("restore returned wrong last write".into());
            }
            publish(&path, &format!("{pin} {new}\n"))?;
            new
        }
        Progress::Restored(new) => new,
    };

    if new == old || machine(&["health", &new, generation, hash, last])? != "healthy" {
        return Err("replacement unhealthy".into());
    }
    confirm_loss(old)?;
    let _bookmark = lock("bookmark.lock")?;
    if fs::read_to_string("bookmark")? != before {
        return Err("bookmark changed during replacement".into());
    }
    // The coordinator owns the lock so it outlives the verifier subprocess
    // and covers the bookmark rename and directory sync.
    let _data = lock("data.lock")?;
    if machine(&["validate", &new, generation, hash, last])? != "healthy" {
        return Err("replacement unhealthy at publication".into());
    }
    let receipt = format!("{new} {old} {pin}\n");
    publish("bookmark", &receipt)?;
    eprintln!("cutover {old} -> {new}");
    Ok(receipt)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (root, old, generation, replay) = match args.as_slice() {
        [root, old, generation] => (root, old, generation, false),
        [flag, root, old, generation] if flag == "--replay" => (root, old, generation, true),
        _ => return Err("usage: replacement [--replay] ROOT EXPECTED GENERATION".into()),
    };
    env::set_current_dir(root)?;
    let old = old.parse::<u64>()?.to_string();
    let generation = generation.parse::<u64>()?.to_string();
    print!("{}", replace(&old, &generation, replay)?);
    Ok(())
}
