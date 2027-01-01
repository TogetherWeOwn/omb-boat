use std::sync::LazyLock;

use anyhow::{Result, ensure};
use serde::Deserialize;
use tokio::process::Command;

const APPARMOR: &str = "omb-home-narrow";
const APPARMOR_OPT: &str = "apparmor=omb-home-narrow";
const NNP_OPT: &str = "no-new-privileges=true";
const SHM_BYTES: u64 = 512 * 1024 * 1024;
const CAPS: [&str; 6] = [
    "CHOWN",
    "DAC_OVERRIDE",
    "SETUID",
    "SETGID",
    "KILL",
    "SYS_CHROOT",
];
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
    // Docker's seccomp profile gates chroot on the initial capability set, and
    // stock cloud-home-start checks the marker via access(2) as ruid=0 on the
    // owner-only 0700 /data bind mount before spawning unprivileged maus children.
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;
    use std::process::{Command as StdCommand, Output};

    const HELPER: &str = include_str!("../sandbox/omb-sandbox-check");
    const APPARMOR_PROFILE: &str = include_str!("../sandbox/omb-home-narrow.apparmor");
    const SECCOMP_PROFILE: &str = include_str!("../sandbox/seccomp-omb-home.json");

    fn write_file(path: &Path, content: &str, mode: u32) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn run_helper(root: &Path, args: &[&str]) -> Output {
        let prefix = root.to_str().unwrap();
        let relocated = HELPER
            .replace("/usr/bin/", &format!("{prefix}/usr/bin/"))
            .replace("/usr/sbin/", &format!("{prefix}/usr/sbin/"))
            .replace("/etc/", &format!("{prefix}/etc/"))
            .replace("/sys/", &format!("{prefix}/sys/"));
        let script = root.join("omb-sandbox-check");
        write_file(&script, &relocated, 0o755);
        StdCommand::new("/bin/sh")
            .arg(&script)
            .args(args)
            .env_clear()
            .output()
            .unwrap()
    }

    fn setup_helper_env(root: &Path) {
        let prefix = root.to_str().unwrap();
        write_file(
            &root.join("etc/apparmor.d/omb-home-narrow"),
            APPARMOR_PROFILE,
            0o644,
        );
        write_file(
            &root.join("etc/mausbot/seccomp-omb-home.json"),
            SECCOMP_PROFILE,
            0o644,
        );
        write_file(
            &root.join("sys/kernel/security/apparmor/profiles"),
            "",
            0o644,
        );
        write_file(
            &root.join("usr/bin/id"),
            &format!("#!/bin/sh\ncat '{prefix}/uid'\n"),
            0o755,
        );
        write_file(&root.join("uid"), "0\n", 0o600);
        write_file(
            &root.join("usr/bin/stat"),
            &format!("#!/bin/sh\ncat '{prefix}/stat'\n"),
            0o755,
        );
        write_file(&root.join("stat"), "0:0:644\n", 0o600);
        symlink("/usr/bin/sha256sum", root.join("usr/bin/sha256sum")).unwrap();
        symlink("/usr/bin/grep", root.join("usr/bin/grep")).unwrap();
        write_file(
            &root.join("usr/sbin/apparmor_parser"),
            &format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$*\" >> '{prefix}/parser.log'\n\
                 [ -f '{prefix}/parser-fail' ] && exit 1\n\
                 if [ -f '{prefix}/parser-profiles' ]; then\n\
                   cat '{prefix}/parser-profiles' > '{prefix}/sys/kernel/security/apparmor/profiles'\n\
                 else\n\
                   printf 'omb-home-narrow (enforce)\\n' > '{prefix}/sys/kernel/security/apparmor/profiles'\n\
                 fi\n"
            ),
            0o755,
        );
    }

    #[test]
    fn sandbox_check_helper_verifies_profiles_and_requires_enforced_apparmor() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        setup_helper_env(root);

        // Happy path loads policy with --replace --skip-cache and verifies enforce mode.
        let ok = run_helper(root, &[]);
        assert!(ok.status.success(), "{ok:?}");
        let expected_arg = format!(
            "--replace --skip-cache {}/etc/apparmor.d/omb-home-narrow\n",
            root.display()
        );
        assert_eq!(
            fs::read_to_string(root.join("parser.log")).unwrap(),
            expected_arg
        );

        // Rejects extra arguments before invoking apparmor_parser.
        fs::remove_file(root.join("parser.log")).unwrap();
        assert!(!run_helper(root, &["unexpected"]).status.success());
        assert!(!root.join("parser.log").exists());

        // Rejects non-root UID.
        write_file(&root.join("uid"), "1000\n", 0o600);
        assert!(!run_helper(root, &[]).status.success());
        assert!(!root.join("parser.log").exists());
        write_file(&root.join("uid"), "0\n", 0o600);

        // Rejects wrong ownership or mode.
        write_file(&root.join("stat"), "0:0:664\n", 0o600);
        assert!(!run_helper(root, &[]).status.success());
        assert!(!root.join("parser.log").exists());
        write_file(&root.join("stat"), "0:0:644\n", 0o600);

        // Rejects symlinked profile even if target bytes match.
        let apparmor = root.join("etc/apparmor.d/omb-home-narrow");
        let target = root.join("real-apparmor");
        fs::rename(&apparmor, &target).unwrap();
        symlink(&target, &apparmor).unwrap();
        assert!(!run_helper(root, &[]).status.success());
        assert!(!root.join("parser.log").exists());
        fs::remove_file(&apparmor).unwrap();
        fs::rename(&target, &apparmor).unwrap();

        // Rejects modified AppArmor or seccomp profile via real sha256sum.
        write_file(&apparmor, "tampered\n", 0o644);
        assert!(!run_helper(root, &[]).status.success());
        assert!(!root.join("parser.log").exists());
        write_file(&apparmor, APPARMOR_PROFILE, 0o644);

        let seccomp = root.join("etc/mausbot/seccomp-omb-home.json");
        write_file(&seccomp, "{}\n", 0o644);
        assert!(!run_helper(root, &[]).status.success());
        assert!(!root.join("parser.log").exists());
        write_file(&seccomp, SECCOMP_PROFILE, 0o644);

        // Rejects apparmor_parser failure.
        write_file(&root.join("parser-fail"), "", 0o600);
        assert!(!run_helper(root, &[]).status.success());
        fs::remove_file(root.join("parser-fail")).unwrap();

        // Rejects complain mode, missing profile, or non-exact enforce line.
        for bad_profiles in [
            "omb-home-narrow (complain)\n",
            "",
            "omb-home-narrow (enforce) extra\n",
        ] {
            write_file(&root.join("parser-profiles"), bad_profiles, 0o600);
            assert!(
                !run_helper(root, &[]).status.success(),
                "accepted bad profiles: {bad_profiles:?}"
            );
        }
        fs::remove_file(root.join("parser-profiles")).unwrap();

        // Succeeds again once enforce mode is restored.
        assert!(run_helper(root, &[]).status.success());
    }
}
