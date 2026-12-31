use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

pub struct Store {
    directory: File,
    path: PathBuf,
}

impl Store {
    pub fn open(path: &Path) -> io::Result<Self> {
        // The directory stays locked across replacement of the record inode.
        let directory = File::open(path)?;
        if !directory.metadata()?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        directory.lock()?;
        // Finish a rename if the previous writer died before its directory sync.
        directory.sync_all()?;
        Ok(Self {
            directory,
            path: path.to_owned(),
        })
    }

    pub fn read(&self) -> io::Result<Option<String>> {
        let path = self.path.join("alarm");
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
            Ok(meta) if meta.is_file() => fs::read_to_string(path).map(Some),
            Ok(_) => Err(io::Error::new(
                ErrorKind::InvalidData,
                "expected a regular alarm file",
            )),
        }
    }

    pub fn save(&self, record: &str) -> io::Result<()> {
        let temp = self.path.join("alarm.tmp");
        // Only this writer holds the lock, so any leftover staging file is stale.
        if let Err(e) = fs::remove_file(&temp) {
            if e.kind() != ErrorKind::NotFound {
                return Err(e);
            }
        }
        let mut file = File::create_new(&temp)?;
        file.write_all(record.as_bytes())?;
        file.sync_all()?;
        fs::rename(temp, self.path.join("alarm"))?;
        self.directory.sync_all()
    }
}
