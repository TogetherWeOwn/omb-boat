//! Shared, non-sensitive proof returned by the privileged files check.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

pub const FILES: &str = "/srv/omb-files";
pub const CACHE: &str = "/var/cache/ombfiles";
pub const DESTINATION: &str = "/mnt/omb-files";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    pub id: u64,
    pub device: (u32, u32),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FilesMount {
    pub fuse: Mount,
    pub cache: Mount,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FilesStatus {
    pub mounts: FilesMount,
    pub clean: bool,
}

impl FilesMount {
    pub fn host() -> Result<Self> {
        let bytes = std::fs::read("/proc/self/mountinfo")?;
        Self::parse(&String::from_utf8_lossy(&bytes))
    }

    pub fn parse(info: &str) -> Result<Self> {
        Ok(Self {
            fuse: mount(info, FILES)?,
            cache: mount(info, CACHE)?,
        })
    }

    pub fn verify_bind(&self, info: &str) -> Result<()> {
        ensure!(
            mount(info, DESTINATION)?.device == self.fuse.device,
            "stale files bind"
        );
        Ok(())
    }
}

fn mount(info: &str, target: &str) -> Result<Mount> {
    let mut found = None;
    for line in info.lines() {
        let mut fields = line.split_ascii_whitespace();
        let id = fields.next().context("missing mount ID")?;
        let _parent = fields.next().context("missing parent")?;
        let device = fields.next().context("missing device")?;
        let root = fields.next().context("missing mount root")?;
        let path = fields.next().context("missing mount point")?;
        if path != target {
            ensure!(
                !path
                    .strip_prefix(target)
                    .is_some_and(|p| p.starts_with('/')),
                "nested mount"
            );
            continue;
        }
        let options = fields.next().context("missing mount options")?;
        ensure!(
            found.is_none() && root == "/" && options.split(',').next() == Some("rw"),
            "unexpected mount"
        );
        ensure!(fields.any(|f| f == "-"), "missing mount separator");
        let kind = fields.next().context("missing filesystem")?;
        let source = fields.next().context("missing source")?;
        ensure!(
            fields.next().and_then(|s| s.split(',').next()) == Some("rw")
                && fields.next().is_none(),
            "invalid filesystem options"
        );
        if target == CACHE {
            ensure!(
                kind == "ext4" && source.starts_with("/dev/"),
                "unexpected cache"
            );
        } else {
            ensure!(
                kind == "fuse.rclone" && source == "omb-boat-files",
                "unexpected files mount"
            );
        }
        let (major, minor) = device.split_once(':').context("invalid device")?;
        let mount = Mount {
            id: id.parse()?,
            device: (major.parse()?, minor.parse()?),
        };
        ensure!(mount.id > 0 && mount.device != (0, 0), "invalid mount");
        found = Some(mount);
    }
    let selected = found.context("required mount absent")?;
    if target == CACHE {
        let device = format!("{}:{}", selected.device.0, selected.device.1);
        ensure!(
            info.lines()
                .filter(|line| line.split_ascii_whitespace().nth(2) == Some(&device))
                .count()
                == 1,
            "cache device is shared"
        );
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "10 1 0:55 / /srv/omb-files rw,nosuid shared:5 - fuse.rclone omb-boat-files rw,user_id=0\n11 1 7:1 / /var/cache/ombfiles rw - ext4 /dev/loop1 rw";
    const BIND: &str = "20 2 0:55 / /mnt/omb-files rw - fuse.rclone omb-boat-files rw";

    #[test]
    fn only_a_single_writable_whole_filesystem_matches() {
        let mounts = FilesMount::parse(HOST).unwrap();
        mounts.verify_bind(BIND).unwrap();
        for bad in [
            HOST.lines().next().unwrap().to_owned(),
            HOST.lines().last().unwrap().to_owned(),
            format!("{HOST}\n{HOST}"),
            format!("{HOST}\n1 2 7:1 / / rw - ext4 /dev/loop1 rw"),
            format!("{HOST}\n5 2 3:2 / /var/cache/ombfiles/vfsMeta rw - tmpfs tmpfs rw"),
            HOST.replace("ext4", "tmpfs"),
            HOST.replace("rw", "ro"),
            HOST.replace("/ /var", "/subdir /var"),
            HOST.replace("fuse.rclone", "fuse"),
            HOST.replace("omb-boat-files", "other"),
            HOST.replace("0:55", "invalid"),
            HOST.replace(" - ", " "),
        ] {
            assert!(FilesMount::parse(&bad).is_err());
        }
        for bad in [
            String::new(),
            format!("{BIND}\n{BIND}"),
            BIND.replace("55", "56"),
            BIND.replace("rw", "ro"),
            BIND.replace("/ /mnt", "/subdir /mnt"),
            BIND.replace("fuse.rclone", "ext4"),
            BIND.replace("omb-boat-files", "other"),
            BIND.replace("/mnt/", "/wrong/"),
        ] {
            assert!(mounts.verify_bind(&bad).is_err());
        }
    }
}
