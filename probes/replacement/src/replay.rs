use disk_replay::Generation;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn source(generation: u64) -> PathBuf {
    PathBuf::from(format!("generations/{generation}"))
}

fn witness(old: u64) -> PathBuf {
    PathBuf::from(format!("ack-{old}"))
}

pub fn capture(old: u64, generation: u64, base: usize) -> Result<()> {
    let coordinator = File::options()
        .create(true)
        .append(true)
        .open("coordinator.lock")?;
    coordinator.lock()?;
    fs::create_dir_all("generations")?;
    File::open(".")?.sync_all()?;
    disk_replay::capture_generation(&source(generation), &witness(old), old, generation, base)
}

pub fn open(old: u64, generation: u64) -> Result<Generation> {
    Generation::open(&source(generation), &witness(old), old, generation)
}

pub fn check_machine(root: &Path, generation: u64, hash: &str, install: bool) -> Result<usize> {
    let old = fs::read_to_string(root.join("replaces"))?.parse()?;
    let evidence = open(old, generation)?;
    if evidence.fingerprint() != hash {
        return Err("acknowledgement evidence changed".into());
    }
    let disk = root.join("disk");
    if install && !disk.try_exists()? {
        evidence.replay(&disk, Path::new("interrupt-restore").try_exists()?)?;
        File::open(root)?.sync_all()?;
        // Simulate losing the adapter after installation but before its reply.
        if Path::new("interrupt-reply").try_exists()? {
            std::process::exit(75);
        }
    }
    evidence.verify(&disk)?;
    Ok(evidence.last())
}
