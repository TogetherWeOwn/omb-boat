#[path = "../replay.rs"]
mod replay;

use recovery::{Home, Result, Store};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> Result<Self> {
        for attempt in 0.. {
            let path = parent.join(format!(".fake-machine-{}-{attempt}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        unreachable!()
    }

    fn snapshot(&self, generation: u64) -> PathBuf {
        self.0
            .join(format!("store/committed/{generation}/snapshot"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn directory(path: &Path) -> Result<()> {
    if path.canonicalize()? != std::env::current_dir()?.join(path) || !path.is_dir() {
        return Err("expected a directory without aliases".into());
    }
    Ok(())
}

fn seed(generation: u64, writes: i64) -> Result<()> {
    let root = Scratch::new(Path::new("."))?;
    let mut home = Home::new(&root.0)?;
    for _ in 0..writes {
        home.write()?;
    }
    let mut store = Store::create(&root.0.join("store"))?;
    store.stage(&home, generation)?;
    if !store.publish(&home, generation)?.covers(generation, writes) {
        return Err("incomplete snapshot".into());
    }

    fs::create_dir_all("generations")?;
    directory(Path::new("generations"))?;
    let target = PathBuf::from(format!("generations/{generation}"));
    if target.try_exists()? {
        return Err("generation already reserved".into());
    }
    fs::rename(root.snapshot(generation), target)?;
    println!("acknowledged={}", home.write()?);
    Ok(())
}

fn create(old: u64) -> Result<u64> {
    let new = old.checked_add(1).ok_or("no machine ID available")?;
    let machine = PathBuf::from(format!("machines/{new}"));
    fs::create_dir_all("machines")?;
    directory(Path::new("machines"))?;
    if !machine.try_exists()? {
        let staged = Scratch::new(Path::new("machines"))?;
        fs::write(staged.0.join("replaces"), old.to_string())?;
        fs::rename(&staged.0, &machine)?;
    }
    if !machine.symlink_metadata()?.is_dir()
        || fs::read_to_string(machine.join("replaces"))? != old.to_string()
    {
        return Err("machine already in use".into());
    }
    Ok(new)
}

fn independent_file(path: &Path) -> Result<()> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err("expected an independent regular file".into());
    }
    Ok(())
}

// The probes share flat generations. Import one into a private store so
// recovery validates the exact bytes used for both the digest and the disk.
fn restore(scratch: &Scratch, generation: u64) -> Result<(String, usize)> {
    let source = PathBuf::from(format!("generations/{generation}"));
    directory(&source)?;
    let store = Store::create(&scratch.0.join("store"))?;
    let snapshot = scratch.snapshot(generation);
    fs::create_dir_all(&snapshot)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        independent_file(&entry.path())?;
        fs::copy(entry.path(), snapshot.join(entry.file_name()))?;
    }
    let manifest = snapshot.join("manifest");
    let last = fs::read_to_string(&manifest)?
        .lines()
        .nth(1)
        .and_then(|line| line.strip_prefix("last "))
        .ok_or("missing snapshot sequence")?
        .parse()?;
    let disk = scratch.0.join("disk");
    let receipt = store.restore_for_sleep(&disk, generation, last)?;
    let digest = Command::new("sha256sum").arg(manifest).output()?;
    if !digest.status.success() {
        return Err("cannot hash manifest".into());
    }
    let hash = std::str::from_utf8(&digest.stdout)?
        .split_once(' ')
        .ok_or("missing hash")?
        .0;
    Ok((hash.to_owned(), receipt.recovered().try_into()?))
}

fn trial(generation: u64) -> Result<()> {
    let scratch = Scratch::new(Path::new("."))?;
    let (hash, last) = restore(&scratch, generation)?;
    println!("{hash} {last}");
    Ok(())
}

fn check_machine(root: &Path, generation: u64, hash: &str, install: bool) -> Result<usize> {
    directory(root)?;
    if let Some(digest) = hash.strip_prefix("replay:") {
        return replay::check_machine(root, generation, digest, install);
    }

    let scratch = Scratch::new(root)?;
    let (actual, last) = restore(&scratch, generation)?;
    if actual != hash {
        return Err("snapshot changed".into());
    }
    let candidate = scratch.0.join("disk");
    fs::write(candidate.join("generation"), generation.to_string())?;
    let disk = root.join("disk");
    if install && !disk.try_exists()? {
        fs::rename(candidate, disk)?;
        return Ok(last);
    }

    // Include the generation marker and reject unexpected SQLite sidecars.
    directory(&disk)?;
    if fs::read_dir(&disk)?.count() != last + 2 {
        return Err("unexpected installed file count".into());
    }
    for entry in fs::read_dir(candidate)? {
        let entry = entry?;
        let installed = disk.join(entry.file_name());
        independent_file(&installed)?;
        if fs::read(installed)? != fs::read(entry.path())? {
            return Err("wrong generation or damaged machine".into());
        }
    }
    Ok(last)
}

fn lock(path: &str) -> Result<fs::File> {
    let file = fs::File::options().create(true).append(true).open(path)?;
    file.lock()?;
    Ok(file)
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    if let ["seed", generation, writes] = words.as_slice() {
        let _data = lock("data.lock")?;
        return seed(generation.parse()?, writes.parse()?);
    }
    if let ["capture", old, generation, base] = words.as_slice() {
        return replay::capture(old.parse()?, generation.parse()?, base.parse()?);
    }
    let mut calls = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("calls")?;
    writeln!(calls, "{}", args.join(" "))?;
    match words.as_slice() {
        ["status", machine] => {
            let status = fs::read_to_string(format!("status-{}", machine.parse::<u64>()?))?;
            if status.trim() == "error" {
                return Err("temporary status failure".into());
            }
            print!("{status}");
        }
        ["verify", generation] => trial(generation.parse()?)?,
        ["verify", generation, old] => {
            let evidence = replay::open(old.parse()?, generation.parse()?)?;
            println!("replay:{} {}", evidence.fingerprint(), evidence.last());
        }
        ["create", old] => {
            let _data = lock("data.lock")?;
            println!("{}", create(old.parse()?)?);
        }
        ["restore", machine, generation, hash] => {
            let _data = lock("data.lock")?;
            if Path::new("fail-restore").try_exists()? {
                return Err("restore failed".into());
            }
            let root = PathBuf::from(format!("machines/{}", machine.parse::<u64>()?));
            println!("{}", check_machine(&root, generation.parse()?, hash, true)?);
        }
        ["health" | "validate", machine, generation, hash, last] => {
            let root = PathBuf::from(format!("machines/{}", machine.parse::<u64>()?));
            let _gate = if words[0] == "health" {
                Some(lock("health.lock")?)
            } else {
                None
            };
            let recovered = check_machine(&root, generation.parse()?, hash, false)?;
            if Path::new("fail-health").try_exists()? || recovered != last.parse::<usize>()? {
                return Err("unhealthy machine".into());
            }
            println!("healthy");
        }
        _ => return Err("invalid fake command".into()),
    }
    Ok(())
}
