use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown, symlink};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use rustix::fs::{Mode, OFlags, ResolveFlags, fchown, open, openat2};
use rustix::process::{Gid, Uid};
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempDir};
use walkdir::WalkDir;

use crate::crypto::{Digest, copy_hashed};

pub const MARKER: &str = ".omb-cloud-home.json";
const SQLITE_HEADER: &[u8] = b"SQLite format 3\0";
const MESSAGES: &str = ".openmausbot/messages.db";
const STOCK_DATABASES: &[&str] = &[
    MESSAGES,
    ".openmausbot/runtime.db",
    ".openmausbot/bursts.db",
    ".openmausbot/registry.db",
    ".openmausbot/automation-queues.db",
    ".openmausbot/platform-v1/runs.db",
    ".openmausbot/speech-devices.sqlite",
    ".openmausbot/sync/index.db",
    ".openmausbot/team-direct/messages.sqlite",
];

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Content {
    pub sha256: Digest,
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum Kind {
    Directory,
    Symlink { target: String },
    Hardlink { target: String },
    File { content: Content, sqlite: bool },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    uid: u32,
    gid: u32,
    mode: u32,
    kind: Kind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tree(Vec<Entry>);

impl Tree {
    fn entry(&self, path: &str) -> Option<&Entry> {
        self.0
            .binary_search_by(|entry| entry.path.as_str().cmp(path))
            .ok()
            .map(|index| &self.0[index])
    }

    fn get(&self, path: &str) -> Option<&Kind> {
        self.entry(path).map(|entry| &entry.kind)
    }

    pub fn marker(&self) -> Result<Content> {
        match self.get(MARKER) {
            Some(Kind::File {
                content,
                sqlite: false,
            }) if content.size <= 4096 => Ok(*content),
            _ => anyhow::bail!("missing or invalid Cloud Home volume marker"),
        }
    }

    pub fn contents(&self) -> BTreeSet<Content> {
        self.0
            .iter()
            .filter_map(|entry| match entry.kind {
                Kind::File { content, .. } => Some(content),
                _ => None,
            })
            .collect()
    }

    pub fn validate(&self, juicefs: bool) -> Result<()> {
        ensure!(
            self.0
                .first()
                .is_some_and(|entry| entry.path.is_empty() && entry.kind == Kind::Directory),
            "missing volume root"
        );
        ensure!(
            self.0.windows(2).all(|pair| pair[0].path < pair[1].path),
            "manifest paths must be unique and sorted"
        );
        for entry in &self.0 {
            ensure!(
                entry.mode <= 0o7777 && entry.uid != u32::MAX && entry.gid != u32::MAX,
                "invalid file metadata"
            );
            if !entry.path.is_empty() {
                ensure!(
                    entry
                        .path
                        .split('/')
                        .all(|segment| !matches!(segment, "" | "." | "..")
                            && !segment.contains('\0')),
                    "invalid volume-relative path"
                );
                let parent = entry.path.rsplit_once('/').map_or("", |(parent, _)| parent);
                ensure!(
                    self.get(parent) == Some(&Kind::Directory),
                    "manifest path without a directory parent"
                );
            }
            if let Kind::Symlink { target } = &entry.kind {
                ensure!(
                    !target.is_empty() && !target.contains('\0'),
                    "invalid symbolic link target"
                );
            }
            if let Kind::Hardlink { target } = &entry.kind {
                let original = self.entry(target).context("missing hard-link target")?;
                let sqlite_sidecar = sidecar(target).is_some_and(|(base, _)| {
                    matches!(self.get(base), Some(Kind::File { sqlite: true, .. }))
                });
                ensure!(
                    target < &entry.path
                        && !sqlite_sidecar
                        && matches!(original.kind, Kind::File { sqlite: false, .. })
                        && (entry.uid, entry.gid, entry.mode)
                            == (original.uid, original.gid, original.mode),
                    "invalid hard-link target"
                );
            }
            if matches!(entry.kind, Kind::File { .. }) {
                ensure!(entry.mode & 0o6000 == 0, "set-ID file cannot be restored");
            }
            if is_stock_database(&entry.path) {
                ensure!(
                    matches!(entry.kind, Kind::File { sqlite: true, .. }),
                    "invalid stock SQLite database {}",
                    entry.path
                );
            }
            if let Some((base, suffix)) = sidecar(&entry.path) {
                let database = matches!(self.get(base), Some(Kind::File { sqlite: true, .. }));
                ensure!(
                    !is_stock_database(base) || database,
                    "orphan stock SQLite sidecar"
                );
                if database {
                    ensure!(
                        suffix != "-shm" && matches!(entry.kind, Kind::File { sqlite: false, .. }),
                        "invalid SQLite sidecar"
                    );
                }
            }
        }
        if juicefs {
            ensure!(
                self.0.len() == 2
                    && self.0[0].mode == 0o700
                    && self.0[1].mode == 0o600
                    && matches!(self.get("meta.json.gz"), Some(Kind::File {sqlite:false, content}) if content.size > 0),
                "expected only a private JuiceFS dump"
            );
            return Ok(());
        }
        ensure!(
            self.get(MESSAGES).is_some(),
            "missing stock messages database"
        );
        self.marker()?;
        Ok(())
    }
}

fn sidecar(path: &str) -> Option<(&str, &str)> {
    ["-wal", "-shm", "-journal"]
        .into_iter()
        .find_map(|suffix| path.strip_suffix(suffix).map(|base| (base, suffix)))
}

fn is_stock_database(path: &str) -> bool {
    STOCK_DATABASES.contains(&path)
        || matches!(
            path.strip_prefix(".openmausbot/.backups/jobs/")
                .and_then(|job| job.split_once('/')),
            Some((job, "state.db")) if !job.is_empty()
        )
}

pub struct Blobs(PathBuf);

impl Blobs {
    pub fn new(path: PathBuf) -> Result<Self> {
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self, content: Content) -> PathBuf {
        self.0.join(format!("{}-{}", content.sha256, content.size))
    }

    pub fn ingest(&self, reader: impl Read) -> Result<Content> {
        let mut pending = NamedTempFile::new_in(&self.0)?;
        let (size, sha256) = copy_hashed(reader, &mut pending)?;
        let content = Content { sha256, size };
        pending
            .persist(self.path(content))
            .context("stage file bytes")?;
        Ok(content)
    }
}

pub struct Capture {
    pub tree: Tree,
    pub stamps: Stamps,
}

pub struct Stamps(BTreeMap<String, Stamp>);

#[derive(Eq, PartialEq)]
struct Stamp {
    dev: u64,
    inode: u64,
    links: u64,
    uid: u32,
    gid: u32,
    mode: u32,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl From<&Metadata> for Stamp {
    fn from(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            inode: meta.ino(),
            links: meta.nlink(),
            uid: meta.uid(),
            gid: meta.gid(),
            mode: meta.mode(),
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

impl Stamps {
    pub fn recheck(&self, source: &Path) -> Result<()> {
        for (path, stamp) in &self.0 {
            let current =
                fs::symlink_metadata(source.join(path)).context("source changed after capture")?;
            ensure!(
                *stamp == Stamp::from(&current),
                "source changed after capture"
            );
        }
        Ok(())
    }
}

pub fn capture(source: &Path, blobs: &Blobs, juicefs: bool) -> Result<Capture> {
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let root = File::from(open(source, dir_flags, Mode::empty())?);
    let root_stamp = Stamp::from(&root.metadata()?);
    let mut stamps = BTreeMap::new();
    let mut entries = BTreeMap::new();
    for item in WalkDir::new(source)
        .follow_links(false)
        .follow_root_links(false)
    {
        let item = item?;
        let path = item
            .path()
            .strip_prefix(source)?
            .to_str()
            .context("non-UTF-8 volume path")?;
        let meta = fs::symlink_metadata(item.path())?;
        let stamp = Stamp::from(&meta);
        ensure!(stamp.dev == root_stamp.dev, "nested filesystem in source");
        let kind = if path.is_empty() {
            ensure!(stamp == root_stamp, "source root changed while opening");
            Kind::Directory
        } else if meta.is_symlink() {
            let target = fs::read_link(item.path())?
                .into_os_string()
                .into_string()
                .map_err(|_| anyhow::anyhow!("non-UTF-8 symbolic link target"))?;
            Kind::Symlink { target }
        } else {
            ensure!(
                meta.is_dir() || meta.is_file(),
                "unsupported volume file type"
            );
            let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
            let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
            let fd = File::from(openat2(&root, path, flags, Mode::empty(), resolve)?);
            ensure!(
                Stamp::from(&fd.metadata()?) == stamp,
                "source changed while opening"
            );
            if meta.is_dir() {
                Kind::Directory
            } else {
                let content = blobs.ingest(&fd)?;
                ensure!(
                    content.size == stamp.size && Stamp::from(&fd.metadata()?) == stamp,
                    "source changed while reading"
                );
                Kind::File {
                    content,
                    sqlite: is_stock_database(path),
                }
            }
        };
        let entry = Entry {
            path: path.into(),
            uid: stamp.uid,
            gid: stamp.gid,
            mode: stamp.mode & 0o7777,
            kind,
        };
        entries.insert(path.to_owned(), entry);
        stamps.insert(path.to_owned(), stamp);
    }

    let shared_memory: Vec<_> = entries
        .values()
        .filter_map(|entry| match entry.kind {
            Kind::File { sqlite: true, .. } => Some(format!("{}-shm", entry.path)),
            _ => None,
        })
        .collect();
    for path in shared_memory {
        if let Some(entry) = entries.remove(&path) {
            ensure!(
                matches!(entry.kind, Kind::File { sqlite: false, .. }) && stamps[&path].links == 1,
                "invalid SQLite shared-memory file"
            );
        }
    }

    let mut hardlinks = BTreeMap::<_, (String, u64)>::new();
    for (path, entry) in &mut entries {
        let stamp = &stamps[path];
        if let Kind::File { sqlite, .. } = entry.kind
            && stamp.links > 1
        {
            ensure!(!sqlite, "SQLite database has multiple hard links");
            let (target, count) = hardlinks
                .entry((stamp.dev, stamp.inode))
                .or_insert_with(|| (path.clone(), 0));
            *count += 1;
            if target != path {
                entry.kind = Kind::Hardlink {
                    target: target.clone(),
                };
            }
        }
    }
    for (path, count) in hardlinks.values() {
        ensure!(
            stamps[path].links == *count,
            "hard link leaves the source volume"
        );
    }

    let tree = Tree(entries.into_values().collect());
    tree.validate(juicefs)?;
    Ok(Capture {
        tree,
        stamps: Stamps(stamps),
    })
}

// Keep the same identity across full-volume and metadata-only generations.
pub fn live_marker(data: &Path) -> Result<Content> {
    let dir = openat2(
        rustix::fs::CWD,
        data,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let file = File::from(openat2(
        &dir,
        MARKER,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?);
    let meta = file.metadata()?;
    ensure!(meta.is_file() && meta.len() <= 4096, "invalid live marker");
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == meta.len(), "live marker changed");
    verify_marker(bytes.as_slice())?;
    Ok(Content {
        sha256: crate::crypto::checksum(bytes.as_slice())?,
        size: meta.len(),
    })
}

fn verify_marker(reader: impl Read) -> Result<()> {
    #[derive(Deserialize)]
    struct VolumeMarker {
        version: u32,
        machine: String,
    }

    let marker: VolumeMarker =
        serde_json::from_reader(reader).context("invalid Cloud Home volume marker")?;
    ensure!(
        marker.version == 1 && !marker.machine.is_empty(),
        "invalid Cloud Home volume marker"
    );

    Ok(())
}

pub fn verify(tree: &Tree, blobs: &Blobs, juicefs: bool) -> Result<()> {
    if juicefs {
        let Some(Kind::File { content, .. }) = tree.get("meta.json.gz") else {
            anyhow::bail!("missing metadata dump");
        };
        let mut header = [0; 3];
        File::open(blobs.path(*content))?.read_exact(&mut header)?;
        ensure!(header == [0x1f, 0x8b, 8], "expected gzip dump");
        return Ok(());
    }
    verify_marker(File::open(blobs.path(tree.marker()?))?)?;
    for entry in &tree.0 {
        if let Kind::File {
            sqlite: true,
            content,
        } = entry.kind
        {
            verify_sqlite(tree, blobs, &entry.path, content)
                .with_context(|| format!("SQLite integrity check failed for {}", entry.path))?;
        }
    }
    Ok(())
}

fn verify_sqlite(tree: &Tree, blobs: &Blobs, path: &str, content: Content) -> Result<()> {
    let check = TempDir::new_in(&blobs.0)?;
    let database = check.path().join("database");
    fs::copy(blobs.path(content), &database)?;
    let mut header = [0; 16];
    File::open(&database)?.read_exact(&mut header)?;
    ensure!(header == SQLITE_HEADER, "missing SQLite header");

    for suffix in ["-wal", "-journal"] {
        if let Some(Kind::File { content, .. }) = tree.get(&format!("{path}{suffix}")) {
            let source = blobs.path(*content);
            if suffix == "-wal" && content.size != 0 {
                let mut header = [0; 32];
                File::open(&source)?.read_exact(&mut header)?;
                ensure!(
                    matches!(header[..4], [0x37, 0x7f, 0x06, 0x82 | 0x83]),
                    "invalid SQLite WAL header"
                );
            }
            fs::copy(source, check.path().join(format!("database{suffix}")))?;
        }
    }
    let connection = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    connection.pragma_update(None, "trusted_schema", false)?;
    let mut statement = connection.prepare("PRAGMA integrity_check")?;
    let mut rows = statement.query([])?;
    let result: Option<String> = rows.next()?.map(|row| row.get(0)).transpose()?;
    ensure!(
        result.as_deref() == Some("ok") && rows.next()?.is_none(),
        "SQLite reported corruption"
    );
    Ok(())
}

pub fn install(tree: &Tree, blobs: &Blobs, root: &Path) -> Result<()> {
    for entry in &tree.0 {
        let path = if entry.path.is_empty() {
            root.to_path_buf()
        } else {
            root.join(&entry.path)
        };
        match &entry.kind {
            Kind::Directory => fs::create_dir(&path)?,
            Kind::Symlink { target } => {
                symlink(target, &path)?;
                let meta = fs::symlink_metadata(&path)?;
                if meta.uid() != entry.uid || meta.gid() != entry.gid {
                    lchown(&path, Some(entry.uid), Some(entry.gid))?;
                }
            }
            Kind::Hardlink { target } => fs::hard_link(root.join(target), &path)?,
            Kind::File { content, .. } => {
                let file = File::create_new(&path)?;
                let (size, sha256) = copy_hashed(File::open(blobs.path(*content))?, &file)?;
                ensure!(
                    Content { size, sha256 } == *content,
                    "staged file differs from its manifest"
                );
                apply_metadata(&file, entry)?;
            }
        }
    }
    for entry in tree
        .0
        .iter()
        .rev()
        .filter(|entry| entry.kind == Kind::Directory)
    {
        apply_metadata(&File::open(root.join(&entry.path))?, entry)?;
    }
    Ok(())
}

fn apply_metadata(file: &File, entry: &Entry) -> Result<()> {
    let meta = file.metadata()?;
    if meta.uid() != entry.uid || meta.gid() != entry.gid {
        fchown(
            file,
            Some(Uid::from_raw(entry.uid)),
            Some(Gid::from_raw(entry.gid)),
        )?;
    }
    file.set_permissions(Permissions::from_mode(entry.mode))?;
    let installed = file.metadata()?;
    ensure!(
        installed.uid() == entry.uid
            && installed.gid() == entry.gid
            && installed.mode() & 0o7777 == entry.mode,
        "could not restore requested file metadata"
    );
    Ok(file.sync_all()?)
}

pub fn verify_content(input: impl Read, output: impl Write, expected: Content) -> Result<()> {
    let (size, sha256) = copy_hashed(input.take(expected.size), output)?;
    ensure!(
        Content { size, sha256 } == expected,
        "file bytes differ from artifact manifest"
    );
    Ok(())
}
