use std::sync::LazyLock;

use anyhow::{Result, ensure};
use serde::Deserialize;
use tokio::process::Command;

const APPARMOR: &str = "omb-home-narrow";
const APPARMOR_OPT: &str = "apparmor=omb-home-narrow";
const NNP_OPT: &str = "no-new-privileges=true";
const SHM_BYTES: u64 = 512 * 1024 * 1024;
const CAPS: [&str; 5] = ["CHOWN", "SETUID", "SETGID", "KILL", "SYS_CHROOT"];
const SECCOMP: &str = include_str!("../sandbox/seccomp-omb-home.json");

static SECCOMP_OPT: LazyLock<String> = LazyLock::new(|| {
    // Docker sends the profile inline after removing JSON whitespace outside
    // strings. Keep the pinned bytes inside strings, including its comments.
    let mut option = String::from("seccomp=");
    let mut quoted = false;
    let mut escaped = false;
    for c in SECCOMP.chars() {
        if quoted || !matches!(c, ' ' | '\n' | '\r' | '\t') {
            option.push(c);
        }
        if c == '"' && !escaped {
            quoted = !quoted;
        }
        escaped = quoted && c == '\\' && !escaped;
    }
    option
});

pub fn configure(command: &mut Command) {
    command.args([
        "--init",
        "--shm-size",
        "512m",
        "--security-opt",
        "seccomp=/etc/mausbot/seccomp-omb-home.json",
        "--security-opt",
        APPARMOR_OPT,
        "--security-opt",
        "systempaths=unconfined",
        "--security-opt",
        NNP_OPT,
        "--cap-drop",
        "ALL",
    ]);
    // Docker's seccomp profile gates chroot on the initial capability set.
    for cap in CAPS {
        command.args(["--cap-add", cap]);
    }
}

#[derive(Deserialize)]
pub struct SandboxInspect {
    pub apparmor: String,
    pub options: Option<Vec<String>>,
    pub masked: Option<Vec<String>>,
    pub readonly: Option<Vec<String>>,
    pub privileged: bool,
    pub init: Option<bool>,
    pub shm: u64,
    pub cap_add: Option<Vec<String>>,
    pub cap_drop: Option<Vec<String>>,
}

impl SandboxInspect {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.apparmor == APPARMOR
                && exact(
                    self.options.as_deref(),
                    &[APPARMOR_OPT, NNP_OPT, &SECCOMP_OPT]
                )
                && exact(self.masked.as_deref(), &[])
                && exact(self.readonly.as_deref(), &[])
                && !self.privileged
                && self.init == Some(true)
                && self.shm == SHM_BYTES
                && self.cap_add.as_ref().is_some_and(|caps| {
                    let caps: Vec<_> = caps
                        .iter()
                        .map(|cap| cap.strip_prefix("CAP_").unwrap_or(cap))
                        .collect();
                    caps.len() == CAPS.len() && CAPS.iter().all(|cap| caps.contains(cap))
                })
                && exact(self.cap_drop.as_deref(), &["ALL"]),
            "managed container does not match the pinned Home sandbox configuration"
        );
        Ok(())
    }
}

fn exact(values: Option<&[String]>, expected: &[&str]) -> bool {
    values.is_some_and(|values| {
        values.len() == expected.len()
            && expected
                .iter()
                .all(|&item| values.iter().any(|value| value == item))
    })
}
