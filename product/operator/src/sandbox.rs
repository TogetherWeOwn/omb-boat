use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

use crate::Operator;

const SOURCE: &str = "/home/user/omb/sandbox";
const STAGE: &str = "/etc/mausbot/.omb-sandbox-stage";
const HELPER: &str = "/usr/local/libexec/omb-sandbox-check";

const ASSETS: [Asset; 4] = [
    Asset {
        name: "omb-home-narrow.apparmor",
        bytes: include_bytes!("../../runtime/sandbox/omb-home-narrow.apparmor"),
        destination: "/etc/apparmor.d/omb-home-narrow",
        mode: "644",
    },
    Asset {
        name: "seccomp-omb-home.json",
        bytes: include_bytes!("../../runtime/sandbox/seccomp-omb-home.json"),
        destination: "/etc/mausbot/seccomp-omb-home.json",
        mode: "644",
    },
    Asset {
        name: "omb-sandbox-check",
        bytes: include_bytes!("../../runtime/sandbox/omb-sandbox-check"),
        destination: HELPER,
        mode: "755",
    },
    Asset {
        name: "omb-sandbox-sudoers",
        bytes: include_bytes!("../../runtime/sandbox/omb-sandbox-sudoers"),
        destination: "/etc/sudoers.d/omb-sandbox",
        mode: "440",
    },
];

struct Asset {
    name: &'static str,
    bytes: &'static [u8],
    destination: &'static str,
    mode: &'static str,
}

impl Operator {
    pub fn stage_sandbox(&self, id: &str) -> Result<()> {
        self.boat.exec(id, &["mkdir", "-p", "-m", "700", SOURCE])?;
        for asset in &ASSETS {
            self.upload_text(id, &format!("{SOURCE}/{}", asset.name), asset.bytes)?;
        }
        Ok(())
    }

    pub fn install_sandbox(&self, id: &str) -> Result<()> {
        self.boat.exec(
            id,
            &[
                "sudo",
                "-n",
                "install",
                "-d",
                "-m",
                "755",
                "-o",
                "0",
                "-g",
                "0",
                "/etc/mausbot",
                "/usr/local/libexec",
            ],
        )?;
        self.boat.exec(
            id,
            &[
                "sudo", "-n", "install", "-d", "-m", "700", "-o", "0", "-g", "0", STAGE,
            ],
        )?;
        for asset in &ASSETS {
            let staged = format!("{STAGE}/{}", asset.name);
            self.copy_root_file(id, &format!("{SOURCE}/{}", asset.name), &staged, "440")?;
            self.require_sandbox_asset(id, asset, &staged)?;
        }
        self.boat.exec(
            id,
            &[
                "sudo",
                "-n",
                "/usr/sbin/visudo",
                "-cf",
                &format!("{STAGE}/omb-sandbox-sudoers"),
            ],
        )?;
        for asset in &ASSETS {
            let staged = format!("{STAGE}/{}", asset.name);
            self.copy_root_file(id, &staged, asset.destination, asset.mode)?;
            self.require_sandbox_asset(id, asset, asset.destination)?;
        }
        self.boat
            .exec(id, &["sudo", "-n", HELPER])
            .context("could not load the pinned Home sandbox profiles on Boat")
    }

    fn require_sandbox_asset(&self, id: &str, asset: &Asset, path: &str) -> Result<()> {
        let readback = self
            .boat
            .exec_text(id, &["sudo", "-n", "sha256sum", "--", path])?;
        ensure!(
            readback.trim() == format!("{:x}  {path}", Sha256::digest(asset.bytes)),
            "root-owned sandbox file did not match the trusted asset: {path}"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_profiles_match_the_host_check_pins() {
        let helper = std::str::from_utf8(ASSETS[2].bytes).unwrap();
        for (asset, variable, pin) in [
            (
                &ASSETS[0],
                "$apparmor",
                "ac9c78c9e570856ee53ed86e6bdcf1c23d54fc8d8227e7423ba2b143a84b55ae",
            ),
            (
                &ASSETS[1],
                "$seccomp",
                "18ff83942a77d1dd6c460a91c2e024af6b1a008e0a097d8e2541e6d729adb61d",
            ),
        ] {
            assert_eq!(format!("{:x}", Sha256::digest(asset.bytes)), pin);
            assert!(
                helper
                    .lines()
                    .any(|line| line == format!("{pin}  {variable}"))
            );
        }
    }
}
