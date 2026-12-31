use std::env;
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Error, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct Alarm(String);

impl Alarm {
    fn parse(value: &OsStr) -> io::Result<Self> {
        fn canonical(field: &str) -> bool {
            field.parse::<u64>().is_ok_and(|n| n.to_string() == field)
        }

        if let Some((generation, at)) = value
            .to_str()
            .and_then(|s| s.strip_prefix("alarm-"))
            .and_then(|s| s.split_once('-'))
        {
            if canonical(generation) && canonical(at) {
                return Ok(Self(format!("alarm-{generation}-{at}")));
            }
        }
        Err(Error::new(
            ErrorKind::InvalidInput,
            "expected alarm-G-AT with canonical u64 fields",
        ))
    }
}

struct Queue {
    home: PathBuf,
    directory: File,
}

impl Queue {
    fn open() -> io::Result<Self> {
        let home = env::var_os("WAKE_HOME")
            .map(PathBuf::from)
            .ok_or_else(|| Error::other("set WAKE_HOME to a private absolute directory"))?;
        if !home.is_absolute() {
            return Err(Error::other("WAKE_HOME must be absolute"));
        }
        let directory = private_directory(&home)?;
        Ok(Self { home, directory })
    }

    fn enqueue(&self, alarm: &Alarm) -> io::Result<()> {
        let receipt = self.home.join(&alarm.0);
        match DirBuilder::new().mode(0o700).create(&receipt) {
            Ok(()) => (),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        // A concurrent creator may have died before either sync.
        private_directory(&receipt)?.sync_all()?;
        self.directory.sync_all()
    }

    fn drain(
        &self,
        controller: &Path,
        args: impl Iterator<Item = std::ffi::OsString>,
    ) -> io::Result<()> {
        if !controller.is_absolute() {
            return Err(Error::other("controller must be an absolute path"));
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.home.join(".drain"))?;
        lock.lock()?;
        let mut command = Command::new(controller);
        command.args(args);
        let mut pending = Vec::new();
        for entry in fs::read_dir(&self.home)? {
            let name = entry?.file_name();
            if name != ".drain" {
                pending.push(Alarm::parse(&name)?);
            }
        }
        for alarm in pending {
            let receipt = self.home.join(&alarm.0);
            let directory = private_directory(&receipt)?;
            let done = receipt.join("done");
            match fs::symlink_metadata(&done) {
                Ok(info) if info.is_file() => {
                    directory.sync_all()?;
                    continue;
                }
                Ok(_) => return Err(Error::other("invalid completion marker")),
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
            // The drain can see a new directory before the sender has synced it.
            directory.sync_all()?;
            self.directory.sync_all()?;
            // Keep the lock alive through a parent crash via the child's stdin.
            let status = command
                .stdin(lock.try_clone()?)
                .env("WAKE_KEY", &alarm.0)
                .status()?;
            if !status.success() {
                return Err(Error::other(format!(
                    "controller failed for {} ({status})",
                    alarm.0
                )));
            }
            File::create_new(done)?.sync_all()?;
            directory.sync_all()?;
        }
        Ok(())
    }
}

fn private_directory(path: &Path) -> io::Result<File> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_dir() || info.mode() & 0o077 != 0 || info.uid() != fs::metadata("/proc/self")?.uid()
    {
        return Err(Error::other(format!(
            "expected a private directory owned by caller at {}",
            path.display()
        )));
    }
    File::open(path)
}

fn main() -> io::Result<()> {
    let start = Instant::now();
    let mut args = env::args_os().skip(1);
    let first = args
        .next()
        .ok_or_else(|| Error::other("expected alarm-G-AT or drain /controller [args...]"))?;
    if first == "drain" {
        let controller = args
            .next()
            .ok_or_else(|| Error::other("missing controller"))?;
        return Queue::open()?.drain(Path::new(&controller), args);
    }
    if args.next().is_some() {
        return Err(Error::other("expected a single alarm key"));
    }
    Queue::open()?.enqueue(&Alarm::parse(&first)?)?;
    if start.elapsed() >= Duration::from_secs(5) {
        return Err(Error::new(
            ErrorKind::TimedOut,
            "enqueue exceeded five seconds",
        ));
    }
    Ok(())
}
