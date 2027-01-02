use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Ensure, http::Request, private};

const MAX_ARTIFACT: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct Pin {
    pub generation: u64,
    pub sha256: String,
    pub bytes: u64,
}

impl Pin {
    pub fn validate(&self) -> Result<()> {
        let ok = self.generation > 0 && self.bytes > 0 && self.bytes <= MAX_ARTIFACT;
        (ok && private::hex_digest(&self.sha256)).or_bail("invalid backup receipt")
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct PauseId(String);

impl TryFrom<String> for PauseId {
    type Error = anyhow::Error;
    fn try_from(id: String) -> Result<Self> {
        (id.len() == 32 && private::is_hex(&id)).or_bail("invalid Worker pause ID")?;
        Ok(Self(id))
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivationRequest {
    pub generation: u64,
    pub sha256: String,
    pub boat_machine_id: String,
    pub pause_id: PauseId,
}

impl ActivationRequest {
    pub fn new(id: &str, pause_id: PauseId, pin: &Pin) -> Self {
        Self {
            generation: pin.generation,
            sha256: pin.sha256.clone(),
            boat_machine_id: id.to_owned(),
            pause_id,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Wake {
    pub woke_at: u64,
    pub received_at: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeStatus {
    #[serde(default, skip_serializing)]
    pub boat_machine_id: Option<String>,
    pub paused: bool,
    #[serde(default, skip_serializing)]
    pub pause_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
    #[serde(default, skip_serializing)]
    last_activation: Option<Value>,
    #[serde(default)]
    pub resume_requests: Option<u64>,
    #[serde(default)]
    pub resume_accepted: Option<u64>,
    #[serde(default)]
    pub stop_requests: Option<u64>,
    #[serde(default)]
    pub last_home_wake: Option<Wake>,
    #[serde(default)]
    pub last_external_wake: Option<u64>,
}

impl EdgeStatus {
    pub fn matches_machine(&self, id: &str) -> bool {
        self.boat_machine_id.as_deref() == Some(id)
    }

    pub fn matches_pause(&self, pause: &PauseId) -> bool {
        self.pause_id.as_deref() == Some(&pause.0)
    }

    pub fn has_monitor_fields(&self) -> bool {
        self.boat_machine_id.is_some()
            && self.generation.is_some()
            && self.resume_requests.is_some()
            && self.resume_accepted.is_some()
            && self.stop_requests.is_some()
    }

    pub fn active_receipt(&self) -> Option<ActivationRequest> {
        let r: ActivationRequest = serde_json::from_value(self.last_activation.clone()?).ok()?;
        let ok = !self.paused && self.matches_machine(&r.boat_machine_id);
        (ok && self.generation.is_some_and(|g| g >= r.generation)).then_some(r)
    }
}

pub struct Edge<'a>(pub &'a str, pub &'a str);

impl<'a> Edge<'a> {
    fn req<T>(&self, p: &str, b: Option<&str>, f: impl FnOnce(&Request) -> Result<T>) -> Result<T> {
        let auth = format!("Bearer {}", self.1);
        f(&Request(self.0, p, &[("Authorization", &auth)], b))
    }

    fn json<T: DeserializeOwned>(&self, path: &str, body: Option<&str>) -> Result<T> {
        self.req(path, body, |r| r.json(20))
    }

    pub fn pause(&self) -> Result<Option<PauseId>> {
        let (st, r): (_, Value) = self.req("/_omb/pause", Some(""), |r| r.json_status(20))?;
        if st == 409 {
            return Ok(None);
        }
        ensure!(st == 200, "private endpoint returned HTTP {st}");
        (r["paused"] == true).or_bail("Worker did not confirm pause")?;
        let id = r["pauseId"].as_str().context("Worker missing pause ID")?;
        Ok(Some(PauseId::try_from(id.to_owned())?))
    }

    pub(crate) fn status(&self) -> Result<EdgeStatus> {
        self.json("/_omb/status", None)
    }

    pub fn require_active_machine(&self, id: &str) -> Result<()> {
        let s = self.status()?;
        let ok = !s.paused && s.matches_machine(id);
        ok.or_bail("Worker did not confirm the same active sandbox")
    }

    pub fn require_paused_head(&self, id: &str, pause_id: &PauseId, pin: &Pin) -> Result<()> {
        (&self.head()? == pin).or_bail("Worker head does not match the verified pin")?;
        let s = self.status()?;
        (s.paused && s.matches_machine(id)).or_bail("Worker did not confirm the recorded pause")?;
        (s.pause_id.is_some()).or_bail("Worker did not report current pause ID")?;
        (s.matches_pause(pause_id)).or_bail("Worker did not confirm the recorded pause ID")?;
        (s.generation == Some(pin.generation))
            .or_bail("Worker did not confirm the backup generation")
    }

    pub fn require_same_machine_rollback(&self, id: &str, pause_id: &PauseId) -> Result<()> {
        let valid = |r: ActivationRequest| {
            let ok = r.boat_machine_id == id && &r.pause_id == pause_id;
            ok && r.generation > 0 && private::hex_digest(&r.sha256)
        };
        let ok = self.status()?.active_receipt().is_some_and(valid);
        ok.or_bail("Worker did not confirm the same-machine rollback")
    }

    pub fn activate(&self, act: &ActivationRequest) -> Result<()> {
        let r: Value = self.json("/_omb/activate", Some(&serde_json::to_string(act)?))?;
        let ok = r["paused"] == false && r["boatMachineId"] == act.boat_machine_id;
        ok.or_bail("unexpected Worker activation reply")
    }

    pub fn head(&self) -> Result<Pin> {
        let pin: Pin = self.json("/_omb/export/head", None)?;
        pin.validate()?;
        Ok(pin)
    }
}

pub struct Vault<'a>(pub &'a Path, pub &'a Path);

impl<'a> Vault<'a> {
    pub fn key(&self) -> PathBuf {
        self.1.join("vault.key")
    }

    pub fn archive(&self, g: u64) -> PathBuf {
        Self::archive_in(&self.1.join("archives"), g)
    }

    fn archive_in(dir: &Path, g: u64) -> PathBuf {
        dir.join(format!("{g}.ombv"))
    }

    fn matches_pin(dir: &Path, pin: &Pin) -> Result<bool> {
        let f = private::file(&Self::archive_in(dir, pin.generation))?;
        Ok(private::digest(f)? == (pin.bytes, pin.sha256.clone()))
    }

    fn link_archives(&self, dir: &Path, count: u64) -> Result<()> {
        for g in 1..=count {
            let acc = self.archive(g);
            private::file(&acc)?;
            fs::hard_link(acc, Self::archive_in(dir, g))?;
        }
        Ok(())
    }

    fn command(&self, action: &str) -> Command {
        let mut cmd = Command::new(self.0);
        cmd.args([action, "--key"]).arg(self.key());
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    pub fn init(&self) -> Result<()> {
        if !self.key().try_exists()? {
            (self.command("keygen").status()?.success()).or_bail("Vault key generation failed")?;
        }
        let key = private::file(&self.key())?;
        (key.metadata()?.len() > 0).or_bail("Vault key file is empty")?;
        key.sync_all()?;
        private::sync(self.1)?;
        private::create_directory(&self.1.join("archives"))?;
        private::create_directory(&self.1.join("pins"))
    }

    pub fn pin(&self) -> Result<Option<Pin>> {
        let file = self.1.join("head.json");
        if !file.try_exists()? {
            return Ok(None);
        }
        let pin: Pin = private::read(&file)?;
        pin.validate()?;
        let p = self.1.join(format!("pins/{}.json", pin.generation));
        (pin == private::read(&p)?).or_bail("head has no matching pin")?;
        Ok(Some(pin))
    }

    fn verify_in(&self, dir: &Path, pin: &Pin) -> Result<()> {
        private::file(&self.key())?;
        let ok = Self::matches_pin(dir, pin)?;
        ok.or_bail("encrypted head payload does not match the independent pin")?;
        let g = pin.generation.to_string();
        let mut cmd = self.command("verify");
        cmd.arg("--vault").arg(dir);
        cmd.args(["--generation", &g, "--sha256", &pin.sha256]);
        (cmd.status()?.success()).or_bail("Vault could not verify backup chain")
    }

    pub fn verify(&self, pin: &Pin) -> Result<()> {
        self.verify_in(&self.1.join("archives"), pin)
    }

    pub fn audit(&self, edge: &Edge<'_>) -> Result<(Pin, bool)> {
        let prior = self.pin()?.context("missing independent pin")?;
        let remote = edge.head()?;
        (remote.generation >= prior.generation).or_bail("regressed head")?;
        let staging = private::tempdir(None)?;
        self.fetch(edge, staging.path(), &remote, 0)?;
        (Self::matches_pin(staging.path(), &prior)?).or_bail("pinned ancestor changed")?;
        self.verify_in(staging.path(), &remote)?;
        (remote == edge.head()?).or_bail("head moved during verification")?;
        staging.close()?;
        Ok((remote.clone(), remote == prior))
    }

    fn fetch(&self, edge: &Edge<'_>, dir: &Path, remote: &Pin, last: u64) -> Result<()> {
        self.link_archives(dir, last)?;
        for g in last + 1..=remote.generation {
            let max = if g == remote.generation {
                remote.bytes
            } else {
                MAX_ARTIFACT
            };
            let dl = edge.req(&format!("/_omb/export/{g}"), None, |r| r.download(dir, max))?;
            private::publish(dl, &Self::archive_in(dir, g), false)?;
        }
        Ok(())
    }

    pub fn export(&self, edge: &Edge<'_>) -> Result<Pin> {
        let (remote, prior) = (edge.head()?, self.pin()?);
        let last = prior.as_ref().map_or(0, |p| p.generation);
        (remote.generation >= last).or_bail("Worker export head regressed")?;
        if remote.generation == last {
            (prior.as_ref() == Some(&remote)).or_bail("Worker changed a pinned generation")?;
            self.verify(&remote)?;
            return Ok(remote);
        }
        let staging = private::tempdir(Some(self.1))?;
        self.fetch(edge, staging.path(), &remote, last)?;
        self.verify_in(staging.path(), &remote)?;
        for g in last + 1..=remote.generation {
            let (staged, arch) = (Self::archive_in(staging.path(), g), self.archive(g));
            if let Err(e) = fs::hard_link(&staged, &arch) {
                if e.kind() != ErrorKind::AlreadyExists {
                    return Err(e).context("publish verified archive");
                }
                let a = private::digest(private::file(&staged)?)?;
                let b = private::digest(private::file(&arch)?)?;
                (a == b).or_bail("previous export left different ciphertext")?;
            }
        }
        private::sync(&self.1.join("archives"))?;
        let history = self.1.join(format!("pins/{}.json", remote.generation));
        if history.try_exists()? {
            let same = private::read::<Pin>(&history)? == remote;
            same.or_bail("previous attempt pinned different ciphertext")?;
        } else {
            private::write(&history, &remote)?;
        }
        private::write(&self.1.join("head.json"), &remote)?;
        Ok(remote)
    }
}

pub fn binary(path: &Path) -> Result<PathBuf> {
    let path = fs::canonicalize(path).context("locate trusted executable")?;
    let meta = fs::metadata(&path).context("open trusted executable")?;
    let ok = meta.is_file() && meta.permissions().mode() & 0o111 != 0;
    ok.or_bail("expected executable")?;
    Ok(path)
}

impl crate::Operator {
    pub fn capture_upgrade(&self, program: &Path, parent: &Pin) -> Result<u64> {
        let (vault, root) = (self.vault(program), self.dir.join("pre-upgrade"));
        private::create_directory(&root)?;
        let staging = private::tempdir(Some(&root))?;
        vault.link_archives(staging.path(), parent.generation)?;
        let g = parent.generation.checked_add(1).context("gen overflow")?;
        let (lease, host) = (crate::uuid()?.replace('-', ""), self.host()?);
        let (auth, cookie) = (format!("Bearer {}", self.m().runtime_token), host.cookie());
        let hdrs = [("Cookie", cookie.as_str()), ("Authorization", &auth)];
        let post =
            |p, b: Value, t| Request(&host.origin, p, &hdrs, Some(&b.to_string())).json::<Value>(t);
        crate::health_check::consent(self, parent)?;
        let captured = (|| -> Result<Pin> {
            let exp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64 + 80_000;
            let b =
                json!({"lease":lease,"generation":g,"parentSha256":parent.sha256,"expiresAt":exp});
            let r = post("/_omb/prepare", b, 85)?;
            let ok = r["lease"] == lease && r["expiresAt"] == exp && r["generation"] == g;
            ok.or_bail("unexpected lease")?;
            let pin: Pin = serde_json::from_value(r)?;
            pin.validate()?;
            let dl_hdrs = [hdrs[0], hdrs[1], ("X-Omb-Lease", &lease)];
            let req = Request(&host.origin, "/_omb/archive", &dl_hdrs, None);
            let dl = req.download(staging.path(), pin.bytes)?;
            private::publish(dl, &Vault::archive_in(staging.path(), g), false)?;
            Ok(pin)
        })();
        (post("/_omb/thaw", json!({"lease":lease}), 20)?["ok"] == true).or_bail("thaw failed")?;
        let pin = captured?;
        vault.verify_in(staging.path(), &pin)?;
        private::write(&staging.path().join("receipt.json"), &pin)?;
        fs::rename(staging.path(), root.join(format!("{g}-{}", crate::uuid()?)))?;
        private::sync(&root)?;
        Ok(g)
    }
}
