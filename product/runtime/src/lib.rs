//! Shared, non-sensitive proof returned by the privileged mount checks.
use anyhow::{Context, Result, ensure};
use rustix::fs::{self, AtFlags, Mode, OFlags, ResolveFlags, StatxFlags};
use serde::{Deserialize, Serialize};
use std::fs::File;

pub const DATA_MOUNT: &str = "/srv/omb-data";
pub const DATA_DIR: &str = "/srv/omb-data/data";
pub const DATA_CACHE: &str = "/var/cache/ombdata";
pub const DATA_DEST: &str = "/data";
pub const DATA_SOURCE: &str = "JuiceFS:omb-boat-data";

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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DataMount {
    pub fuse: Mount,
    pub cache: Mount,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DataStatus {
    pub mounts: DataMount,
    pub clean: bool,
}

impl DataMount {
    pub fn host() -> Result<Self> {
        Self::parse(&String::from_utf8_lossy(&std::fs::read(
            "/proc/self/mountinfo",
        )?))
    }

    pub fn parse(info: &str) -> Result<Self> {
        Ok(Self {
            fuse: mount(info, DATA_MOUNT)?,
            cache: mount(info, DATA_CACHE)?,
        })
    }

    pub fn verify_bind(&self, info: &str) -> Result<()> {
        ensure!(
            mount(info, DATA_DEST)?.device == self.fuse.device,
            "stale data bind"
        );
        Ok(())
    }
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

fn device_number(device: &str) -> Result<(u32, u32)> {
    let (major, minor) = device.split_once(':').context("invalid device")?;
    Ok((major.parse()?, minor.parse()?))
}

fn mount(info: &str, target: &str) -> Result<Mount> {
    let expected_root = if target == DATA_DEST { DATA_DEST } else { "/" };
    let cache = matches!(target, CACHE | DATA_CACHE);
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
            found.is_none() && root == expected_root && options.split(',').next() == Some("rw"),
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
        if cache {
            ensure!(
                kind == "ext4" && source.starts_with("/dev/") && source.len() > 5,
                "unexpected cache"
            );
        } else if matches!(target, DATA_MOUNT | DATA_DEST) {
            ensure!(
                kind == "fuse.juicefs" && source == DATA_SOURCE,
                "unexpected data mount"
            );
        } else {
            ensure!(
                kind == "fuse.rclone" && source == "omb-boat-files",
                "unexpected files mount"
            );
        }
        let mount = Mount {
            id: id.parse()?,
            device: device_number(device)?,
        };
        ensure!(mount.id > 0 && mount.device != (0, 0), "invalid mount");
        found = Some(mount);
    }
    let selected = found.context("required mount absent")?;
    if cache {
        ensure!(
            info.lines()
                .filter(|line| line
                    .split_ascii_whitespace()
                    .nth(2)
                    .and_then(|s| device_number(s).ok())
                    == Some(selected.device))
                .count()
                == 1,
            "cache device is shared"
        );
    }
    Ok(selected)
}

pub fn open_mount(path: &str, mount: Mount) -> Result<File> {
    let file = File::from(fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    let status = fs::statx(&file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
    ensure!(
        status.stx_mnt_id == mount.id
            && (status.stx_dev_major, status.stx_dev_minor) == mount.device,
        "mount changed"
    );
    Ok(file)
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

    const DATA_HOST: &str = "30 1 0:65 / /srv/omb-data rw,nosuid shared:5 - fuse.juicefs JuiceFS:omb-boat-data rw,user_id=0\n31 1 7:2 / /var/cache/ombdata rw - ext4 /dev/loop2 rw";
    const DATA_BIND: &str = "40 2 0:65 /data /data rw - fuse.juicefs JuiceFS:omb-boat-data rw";

    #[test]
    fn data_host_requires_whole_writable_volume_and_exclusive_cache() {
        let mounts = DataMount::parse(&format!("{HOST}\n{DATA_HOST}")).unwrap();
        assert_eq!(
            mounts.fuse,
            Mount {
                id: 30,
                device: (0, 65)
            }
        );
        assert_eq!(
            mounts.cache,
            Mount {
                id: 31,
                device: (7, 2)
            }
        );
        for bad in [
            DATA_HOST.lines().next().unwrap().to_owned(),
            DATA_HOST.lines().last().unwrap().to_owned(),
            format!("{DATA_HOST}\n{DATA_HOST}"),
            format!("{DATA_HOST}\n32 1 7:2 /other /elsewhere rw - ext4 /dev/loop2 rw"),
            format!("{DATA_HOST}\n32 1 07:02 /other /elsewhere rw - ext4 /dev/loop2 rw"),
            format!("{DATA_HOST}\n32 1 0:1 / /srv/omb-data/data rw - tmpfs tmpfs rw"),
            format!("{DATA_HOST}\n32 1 0:1 / /var/cache/ombdata/rawstaging rw - tmpfs tmpfs rw"),
            DATA_HOST.replace("/ /srv", "/data /srv"),
            DATA_HOST.replace("/ /var", "/sub /var"),
            DATA_HOST.replace("rw,nosuid", "ro,nosuid"),
            DATA_HOST.replace("rw,user", "ro,user"),
            DATA_HOST.replace("rw - ext4", "ro - ext4"),
            DATA_HOST.replace("loop2 rw", "loop2 ro"),
            DATA_HOST.replace("fuse.juicefs", "fuse.rclone"),
            DATA_HOST.replace(DATA_SOURCE, "JuiceFS:other"),
            DATA_HOST.replace("ext4", "xfs"),
            DATA_HOST.replace("/dev/loop2", "none"),
            DATA_HOST.replace("0:65", "0:0"),
            DATA_HOST.replace("7:2", "invalid"),
            DATA_HOST.replace(" - ", " "),
        ] {
            assert!(DataMount::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn data_bind_is_only_the_data_subtree_on_the_verified_device() {
        let mounts = DataMount::parse(DATA_HOST).unwrap();
        mounts.verify_bind(&format!("{DATA_BIND}\n{BIND}")).unwrap();
        for bad in [
            String::new(),
            format!("{DATA_BIND}\n{DATA_BIND}"),
            format!("{DATA_BIND}\n41 2 0:1 / /data/tmp rw - tmpfs tmpfs rw"),
            DATA_BIND.replace("/data /data", "/ /data"),
            DATA_BIND.replace("/data /data", "/data /elsewhere"),
            DATA_BIND.replace("0:65", "0:66"),
            DATA_BIND.replace("rw -", "ro -"),
            DATA_BIND.replace("data rw", "data ro"),
            DATA_BIND.replace("fuse.juicefs", "ext4"),
            DATA_BIND.replace(DATA_SOURCE, "JuiceFS:other"),
        ] {
            assert!(mounts.verify_bind(&bad).is_err(), "{bad}");
        }
    }
}
