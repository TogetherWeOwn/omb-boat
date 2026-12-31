use crate::Result;
use rustix::{fs::OFlags, process::geteuid};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const RECORD_LIMIT: usize = 32 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub synthetic_target: bool,
    pub public_origin: String,
    pub owner_email: String,
    pub owner_key: String,
    pub export_key: String,
    pub boat_cli: PathBuf,
    pub boat_machine_id: String,
    pub boat_project_label: String,
    pub boat_task_label: String,
    pub boat_incarnation_label: String,
    pub boat_hold_file: PathBuf,
    pub boat_read_key: String,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let config: Self = read_record(path)?.ok_or("missing protected configuration")?;
        let host = config.public_origin.strip_prefix("https://").unwrap_or("");
        let valid_host = host.contains('.')
            && host.len() <= 253
            && host.as_bytes().last().is_some_and(u8::is_ascii_lowercase)
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
            && !host.ends_with(".boat.dev")
            && host != "boat.dev";
        let valid_key = |key: &str| key.len() == 43 && token(key);
        if !config.synthetic_target
            || !valid_host
            || !config
                .owner_email
                .split_once('@')
                .is_some_and(|(local, domain)| {
                    !local.is_empty() && !domain.is_empty() && !domain.contains('@')
                })
            || config.owner_email.len() > 254
            || !config.owner_email.bytes().all(|b| b.is_ascii_graphic())
            || !valid_key(&config.owner_key)
            || !valid_key(&config.export_key)
            || config.owner_key == config.export_key
            || !config
                .boat_machine_id
                .strip_prefix("bx_")
                .is_some_and(|id| {
                    id.len() == 8
                        && id
                            .bytes()
                            .all(|b| b"23456789abcdefghjkmnpqrstuvwxyz".contains(&b))
                })
            || !token(&config.boat_project_label)
            || !token(&config.boat_task_label)
            || !valid_incarnation(&config.boat_incarnation_label)
            || !config.boat_cli.is_absolute()
            || !config.boat_hold_file.is_absolute()
            || !config.boat_read_key.starts_with("boat_")
            || config.boat_read_key.len() > 256
            || !token(&config.boat_read_key)
        {
            return Err("invalid synthetic target configuration");
        }
        Ok(config)
    }
}

fn valid_incarnation(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub struct State {
    path: PathBuf,
    directory: File,
}

impl State {
    pub fn open(path: &Path) -> Result<Self> {
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::DIRECTORY).bits() as i32)
            .open(path)
            .map_err(|_| "state directory must exist and be protected")?;
        let metadata = directory
            .metadata()
            .map_err(|_| "state directory metadata unavailable")?;
        if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o7777 != 0o700 {
            return Err("state directory must be owned by the operator and mode 0700");
        }
        directory
            .try_lock()
            .map_err(|_| "state directory is locked by another drill")?;
        Ok(Self {
            path: path.into(),
            directory,
        })
    }

    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        read_record(&self.path.join(name))
    }

    pub fn record(&self, name: &str, data: &impl Serialize) -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.path.join(name))
            .map_err(|_| "could not reserve a new private state record")?;
        serde_json::to_writer(&mut file, data)
            .map_err(|_| "could not write private state record")?;
        file.write_all(b"\n")
            .and_then(|()| file.sync_all())
            .and_then(|()| self.directory.sync_all())
            .map_err(|_| "could not sync private state record")
    }
}

fn read_record<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("could not open protected file"),
    };
    let metadata = file
        .metadata()
        .map_err(|_| "protected file metadata unavailable")?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != geteuid().as_raw()
        || metadata.mode() & 0o7777 != 0o600
    {
        return Err("protected file must be owned by the operator and mode 0600");
    }
    let mut bytes = Vec::new();
    file.take((RECORD_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "could not read protected file")?;
    if bytes.len() > RECORD_LIMIT {
        return Err("protected file exceeds the size limit");
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "invalid or interrupted protected record")
}

pub fn marker() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| "could not generate a trial marker")?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
