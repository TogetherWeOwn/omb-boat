// One disposable shutdown (1), one captured generation (7), machines 1 and 2.
use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::process::{Command, Stdio};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn append(path: &str) -> std::io::Result<File> {
    File::options().create(true).append(true).open(path)
}

fn lock(path: &str) -> Result<File> {
    let file = append(path)?;
    file.lock()?;
    Ok(file)
}

fn run(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(env::current_exe()?.with_file_name(program))
        .args(args)
        .stdin(Stdio::inherit()) // Keep visit-stop's dispatch lock through replacement.
        .stderr(append("events")?)
        .output()?;
    if !output.status.success() {
        return Err(format!("{program} {} failed", args[0]).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

enum Bookmark {
    Original,
    Replay(String),
}

fn bookmark() -> Result<Bookmark> {
    let record = fs::read_to_string("bookmark")?;
    let fields = record.split_whitespace().collect::<Vec<_>>();
    match fields.as_slice() {
        ["1"] => Ok(Bookmark::Original),
        ["2", "1", "7", hash, "6"]
            if hash
                .strip_prefix("replay:")
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                && fs::read_to_string("replacement-1")? == format!("7 {hash} 6 2\n")
                && fs::read_to_string("machines/2/replaces")? == "1" =>
        {
            Ok(Bookmark::Replay(hash.to_string()))
        }
        _ => Err("unexpected bookmark or replacement".into()),
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn receipt(id: &str) -> Result<Option<String>> {
    let path = format!("delivery-{id}");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_file() => return Err("expected regular delivery receipt".into()),
        Ok(_) => (),
    }
    let saved = fs::read_to_string(path)?;
    if saved != format!("home.test {id} 2\n") {
        return Err("conflicting delivery".into());
    }
    Ok(Some(saved))
}

fn deliver(id: &str) -> Result<()> {
    if receipt(id)?.is_none() {
        let mut file = File::create(".delivery.tmp")?;
        writeln!(file, "home.test {id} 2")?;
        file.sync_all()?;
        fs::rename(".delivery.tmp", format!("delivery-{id}"))?;
    }
    File::open(".")?.sync_all()?;
    Ok(())
}

// A completed switch only establishes past health. Keep both locks through delivery.
fn check_target(visitor: Option<&str>) -> Result<()> {
    let _bookmark = lock("bookmark.lock")?;
    let _data = lock("data.lock")?;
    let Bookmark::Replay(hash) = bookmark()? else {
        return Err("cutover pending".into());
    };
    if run("fake-machine", &["validate", "2", "7", &hash, "6"])?.trim() != "healthy" {
        return Err("unhealthy replacement".into());
    }
    if let Some(id) = visitor {
        deliver(id)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    writeln!(append("visits")?, "{}", args.join(" "))?;
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let reply = match words.as_slice() {
        ["now"] => "100",
        ["power"] => "200 idle -",
        ["sleep"] => "200 true -",
        ["backup", "1"] => {
            let verified = run("fake-machine", &["verify", "7", "1"])?;
            if !verified.trim().ends_with(" 6")
                || !fs::read_to_string("ack-1")?.starts_with("1 7 5 6 ")
            {
                return Err("expected five snapshot writes and six acknowledgements".into());
            }
            "verified"
        }
        ["stop", "1"] => {
            if !matches!(bookmark()?, Bookmark::Original)
                || run("fake-machine", &["status", "1"])?.trim() != "present"
            {
                return Err("expected original machine".into());
            }
            "accepted"
        }
        ["inspect", "1"] => match bookmark()? {
            Bookmark::Original => match run("fake-machine", &["status", "1"])?.trim() {
                "present" => "1 pending",
                "lost" => "1 off",
                _ => return Err("loss unconfirmed".into()),
            },
            Bookmark::Replay(_) => "1 running 2",
        },
        ["resume", "1"] => {
            let receipt = run("replacement", &["--replay", ".", "1", "7"])?;
            if !matches!(bookmark()?, Bookmark::Replay(_))
                || fs::read_to_string("bookmark")? != receipt
            {
                return Err("unconfirmed cutover".into());
            }
            "accepted"
        }
        ["health", "2"] => {
            check_target(None)?;
            "healthy"
        }
        ["receipt", "home.test", id] if valid_id(id) => {
            print!("{}", receipt(id)?.ok_or("missing delivery receipt")?);
            return Ok(());
        }
        ["serve", "home.test", id, "2"] if valid_id(id) => {
            check_target(Some(id))?;
            "served"
        }
        _ => return Err("unsupported visit-recovery command".into()),
    };
    println!("{reply}");
    Ok(())
}
