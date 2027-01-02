use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

use crate::Operator;

const SRC: &str = "/home/user/omb/sandbox";
const STAGE: &str = "/etc/mausbot/.omb-sandbox-stage";
const HELPER: &str = "/usr/local/libexec/omb-sandbox-check";
const APPARMOR: &[u8] = include_bytes!("../../runtime/sandbox/omb-home-narrow.apparmor");
const SECCOMP: &[u8] = include_bytes!("../../runtime/sandbox/seccomp-omb-home.json");
const CHECK: &[u8] = include_bytes!("../../runtime/sandbox/omb-sandbox-check");
const SUDOERS: &[u8] = include_bytes!("../../runtime/sandbox/omb-sandbox-sudoers");

type Asset = (&'static str, &'static [u8], &'static str, &'static str);
const ASSETS: [Asset; 4] = [
    (
        "omb-home-narrow.apparmor",
        APPARMOR,
        "/etc/apparmor.d/omb-home-narrow",
        "644",
    ),
    (
        "seccomp-omb-home.json",
        SECCOMP,
        "/etc/mausbot/seccomp-omb-home.json",
        "644",
    ),
    ("omb-sandbox-check", CHECK, HELPER, "755"),
    (
        "omb-sandbox-sudoers",
        SUDOERS,
        "/etc/sudoers.d/omb-sandbox",
        "440",
    ),
];

impl Operator {
    pub fn stage_sandbox(&self, id: &str) -> Result<()> {
        self.words(id, &format!("mkdir -p -m 700 {SRC}"))?;
        for (name, bytes, _, _) in ASSETS {
            self.upload_text(id, &format!("{SRC}/{name}"), bytes)?;
        }
        Ok(())
    }

    pub fn install_sandbox(&self, id: &str) -> Result<()> {
        let dirs = "install -d -m 755 -o 0 -g 0 /etc/mausbot /usr/local/libexec";
        self.sudo(id, dirs)?;
        self.sudo(id, &format!("install -d -m 700 -o 0 -g 0 {STAGE}"))?;
        for (n, b, _, _) in ASSETS {
            self.stage_asset(id, &format!("{SRC}/{n}"), &format!("{STAGE}/{n}"), "440", b)?;
        }
        let chk = format!("/usr/sbin/visudo -cf {STAGE}/omb-sandbox-sudoers");
        self.sudo(id, &chk)?;
        for (n, b, dst, mode) in ASSETS {
            self.stage_asset(id, &format!("{STAGE}/{n}"), dst, mode, b)?;
        }
        let ctx = "could not load the pinned Home sandbox profiles on Boat";
        self.sudo(id, HELPER).context(ctx)
    }

    fn stage_asset(&self, id: &str, src: &str, dst: &str, mode: &str, bytes: &[u8]) -> Result<()> {
        self.copy_root_file(id, src, dst, mode)?;
        let sum = self.sudo_text(id, &format!("sha256sum -- {dst}"))?;
        let ok = sum.trim() == format!("{:x}  {dst}", Sha256::digest(bytes));
        ensure!(ok, "did not match the trusted asset: {dst}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_profiles_match_the_host_check_pins() {
        let helper = std::str::from_utf8(CHECK).unwrap();
        let p0 = "ac9c78c9e570856ee53ed86e6bdcf1c23d54fc8d8227e7423ba2b143a84b55ae";
        let p1 = "18ff83942a77d1dd6c460a91c2e024af6b1a008e0a097d8e2541e6d729adb61d";
        for (bytes, var, pin) in [(APPARMOR, "$apparmor", p0), (SECCOMP, "$seccomp", p1)] {
            assert_eq!(format!("{:x}", Sha256::digest(bytes)), pin);
            assert!(helper.lines().any(|l| l == format!("{pin}  {var}")));
        }
    }
}
