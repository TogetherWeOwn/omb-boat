use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use hyper::header::HeaderValue;
use rustix::process::geteuid;
use serde::Deserialize;
use subtle::ConstantTimeEq;

pub const DEFAULT_PATH: &str = "/home/user/omb/runtime.json";

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    #[serde(
        default,
        deserialize_with = "image",
        skip_serializing_if = "Option::is_none"
    )]
    pub image: Option<String>,
    pub public_origin: String,
    pub boat_origin: String,
    pub data_dir: PathBuf,
    #[serde(default)]
    pub files_mount: bool,
    #[serde(default)]
    pub data_mount: bool,
    #[serde(default)]
    pub sandbox: bool,
    pub state_dir: PathBuf,
    pub runtime_token_file: PathBuf,
    pub home_env_file: PathBuf,
    pub vault_key_file: PathBuf,
    pub vault_bin: PathBuf,
}

pub const STOCK: &str = "ghcr.io/milind-soni/openmausbot-cloud-home";

pub fn pinned(image: &str) -> bool {
    image
        .strip_prefix(STOCK)
        .and_then(|s| s.strip_prefix("@sha256:"))
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')))
}

fn image<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let image = String::deserialize(input)?;
    if !pinned(&image) {
        return Err(serde::de::Error::custom("expected pinned stock Home image"));
    }
    Ok(Some(image))
}

impl Settings {
    pub fn managed_restart(&self) -> bool {
        self.data_mount || self.files_mount || self.sandbox
    }

    pub fn image(&self) -> &str {
        self.image.as_deref().unwrap_or(crate::container::IMAGE)
    }
}

pub struct Origin {
    pub url: HeaderValue,
    pub host: HeaderValue,
}

impl Origin {
    pub fn parse(value: &str) -> Result<Self> {
        let url = url::Url::parse(value).context("invalid HTTPS origin")?;
        ensure!(
            url.scheme() == "https" && url.origin().ascii_serialization() == value,
            "expected an exact HTTPS origin"
        );
        let mut origin = Self {
            url: HeaderValue::from_str(value)?,
            host: HeaderValue::from_str(&value["https://".len()..])?,
        };
        origin.url.set_sensitive(true);
        Ok(origin)
    }
}

pub struct Config {
    pub source: PathBuf,
    pub paths: Settings,
    pub public: Origin,
    pub boat: Origin,
    token: [u8; 43],
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let paths: Settings =
            serde_json::from_slice(&protected_file(path)?).context("invalid runtime config")?;
        if paths.data_mount {
            #[cfg(not(test))]
            ensure!(
                paths.data_dir == Path::new(omb_runtime::DATA_DIR),
                "unexpected JuiceFS data directory"
            );
            for (dir, mount) in [
                (&paths.state_dir, omb_runtime::DATA_MOUNT),
                (&paths.state_dir, omb_runtime::DATA_CACHE),
                (&paths.data_dir, omb_runtime::DATA_CACHE),
            ] {
                ensure!(
                    !dir.starts_with(mount) && !Path::new(mount).starts_with(dir),
                    "data mounts must be separate"
                );
            }
        }
        for dir in [&paths.data_dir, &paths.state_dir] {
            if paths.files_mount {
                for mount in [omb_runtime::FILES, omb_runtime::CACHE] {
                    ensure!(
                        !dir.starts_with(mount) && !Path::new(mount).starts_with(dir),
                        "files mounts must be separate"
                    );
                }
            }
            ensure!(
                dir.is_absolute()
                    && dir
                        .components()
                        .all(|c| !matches!(c, Component::ParentDir | Component::CurDir)),
                "runtime directories must be absolute, canonical, and owner-only"
            );
            // When JuiceFS owns /data, the FUSE mount can still be starting
            // right after Boat reports a cold resume ready. Validate stateDir
            // immediately and validate dataDir inside the startup retry loop
            // right after omb-data-check proves the JuiceFS mount is live.
            if !paths.data_mount || dir != &paths.data_dir {
                validate_directory(dir)?;
            }
        }
        ensure!(
            fs::metadata(&paths.state_dir)?.uid() == geteuid().as_raw(),
            "runtime state directory must belong to the supervisor user"
        );
        ensure!(
            !paths.data_dir.starts_with(&paths.state_dir)
                && !paths.state_dir.starts_with(&paths.data_dir),
            "data and runtime state must be separate directories"
        );
        for path in [
            &paths.runtime_token_file,
            &paths.home_env_file,
            &paths.vault_key_file,
            &paths.vault_bin,
        ] {
            let canonical = fs::canonicalize(path).context("missing runtime input")?;
            ensure!(
                canonical == *path && !canonical.starts_with(&paths.data_dir),
                "runtime inputs must be canonical and outside the data directory"
            );
        }
        let public = Origin::parse(&paths.public_origin).context("invalid publicOrigin")?;
        let boat = Origin::parse(&paths.boat_origin).context("invalid boatOrigin")?;
        ensure!(
            public.url != boat.url,
            "publicOrigin and boatOrigin must differ"
        );
        let file = protected_file(&paths.runtime_token_file)?;
        let token = file.strip_suffix(b"\n").unwrap_or(&file);
        ensure!(base64url(token, 43), "invalid runtime token format");
        let token = token.try_into().context("invalid runtime token length")?;
        validate_home_env(&protected_file(&paths.home_env_file)?, &paths.public_origin)?;
        protected_metadata(&paths.vault_key_file)?;
        Ok(Self {
            source: path.to_owned(),
            paths,
            public,
            boat,
            token,
        })
    }

    pub fn authenticates(&self, candidate: &[u8]) -> bool {
        bool::from(self.token.as_slice().ct_eq(candidate))
    }
}

fn protected_metadata(path: &Path) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path).context("missing protected runtime file")?;
    ensure!(
        path.is_absolute()
            && metadata.is_file()
            && metadata.uid() == geteuid().as_raw()
            && metadata.mode() & 0o077 == 0,
        "runtime files must be absolute, owner-only regular files"
    );
    Ok(metadata)
}

pub(crate) fn validate_directory(dir: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(dir).context("missing runtime directory")?;
    ensure!(
        metadata.is_dir() && metadata.mode() & 0o077 == 0 && fs::canonicalize(dir)? == *dir,
        "runtime directories must be absolute, canonical, and owner-only"
    );
    Ok(())
}

pub(crate) fn protected_file(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        protected_metadata(path)?.len() <= 16_384,
        "runtime file is too large"
    );
    fs::read(path).context("could not read protected runtime file")
}

fn base64url(value: &[u8], size: usize) -> bool {
    value.len() == size
        && value
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn validate_home_env(contents: &[u8], public: &str) -> Result<()> {
    let contents = std::str::from_utf8(contents).context("invalid Home env encoding")?;
    let mut vars = BTreeMap::new();
    for line in contents.split_terminator('\n') {
        let (key, value) = line.split_once('=').context("invalid Home env line")?;
        ensure!(
            matches!(
                key,
                "OMB_CLOUD_ROLE"
                    | "OMB_CLOUD_MACHINE_ID"
                    | "OMB_CLOUD_ADMIN_URL"
                    | "OMB_CLOUD_BOOTSTRAP_SECRET"
                    | "OMB_PUBLIC_URL"
            ) && value.bytes().all(|c| c.is_ascii_graphic())
                && !value.is_empty()
                && vars.insert(key, value).is_none(),
            "Home env must contain one literal value for each stock bootstrap key"
        );
    }
    ensure!(
        vars.len() == 5
            && vars["OMB_CLOUD_ROLE"] == "home"
            && vars["OMB_PUBLIC_URL"] == public
            && base64url(vars["OMB_CLOUD_BOOTSTRAP_SECRET"].as_bytes(), 43),
        "invalid stock Home bootstrap values"
    );
    Origin::parse(vars["OMB_CLOUD_ADMIN_URL"]).context("invalid Home Admin origin")?;
    let id = vars["OMB_CLOUD_MACHINE_ID"].as_bytes();
    ensure!(
        id.len() == 36
            && id.iter().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    *b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            }),
        "Home machine ID must be a UUID"
    );
    Ok(())
}
