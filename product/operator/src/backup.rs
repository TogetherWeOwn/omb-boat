use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{http::Request, private};

const MAX_ARTIFACT: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct Pin {
    pub generation: u64,
    pub sha256: String,
    pub bytes: u64,
}

impl Pin {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.generation > 0
                && self.bytes > 0
                && self.bytes <= MAX_ARTIFACT
                && private::hex_digest(&self.sha256),
            "invalid backup receipt"
        );
        Ok(())
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct PauseId(String);

impl TryFrom<String> for PauseId {
    type Error = anyhow::Error;

    fn try_from(id: String) -> Result<Self> {
        ensure!(
            id.len() == 32
                && id
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
            "invalid Worker pause ID"
        );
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

pub enum PauseReply {
    Draining,
    Paused(PauseId),
}

pub enum ActivationStatus {
    Paused,
    Committed,
    Unconfirmed,
}

pub struct Edge<'a> {
    pub origin: &'a str,
    pub export_key: &'a str,
}

impl Edge<'_> {
    pub fn pause(&self) -> Result<PauseReply> {
        let auth = format!("Bearer {}", self.export_key);
        let request = Request {
            origin: self.origin,
            path: "/_omb/pause",
            headers: &[("Authorization", &auth)],
            body: Some(""),
        };
        let (status, reply): (_, Value) = request.response()?;
        if status == 409 {
            return Ok(PauseReply::Draining);
        }
        ensure!(status == 200, "private endpoint returned HTTP {status}");
        ensure!(reply["paused"] == true, "Worker did not confirm pause");
        let pause_id = reply["pauseId"]
            .as_str()
            .context("Worker did not return its pause ID")?;
        Ok(PauseReply::Paused(PauseId::try_from(pause_id.to_owned())?))
    }

    pub(crate) fn status<T: DeserializeOwned>(&self) -> Result<T> {
        let auth = format!("Bearer {}", self.export_key);
        Request {
            origin: self.origin,
            path: "/_omb/status",
            headers: &[("Authorization", &auth)],
            body: None,
        }
        .json()
    }

    pub fn paused(&self) -> Result<bool> {
        self.status::<Value>()?["paused"]
            .as_bool()
            .context("Worker status did not confirm its pause state")
    }

    pub fn require_active_machine(&self, id: &str) -> Result<()> {
        let status: Value = self.status()?;
        ensure!(
            status["paused"] == false && status["boatMachineId"] == id,
            "Worker status did not confirm the same active sandbox"
        );
        Ok(())
    }

    pub fn require_paused_head(&self, id: &str, pause_id: &PauseId, pin: &Pin) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Status {
            paused: bool,
            boat_machine_id: String,
            pause_id: Option<PauseId>,
            generation: u64,
        }

        ensure!(
            &self.head()? == pin,
            "Worker backup head does not match the independently verified pin"
        );
        let status: Status = self.status()?;
        ensure!(
            status.paused && status.boat_machine_id == id,
            "Worker status did not confirm the recorded pause on the bound machine"
        );
        let current = status
            .pause_id
            .context("Worker status did not report its current pause ID")?;
        ensure!(
            &current == pause_id,
            "Worker status did not confirm the recorded pause ID"
        );
        ensure!(
            status.generation == pin.generation,
            "Worker status did not confirm the pinned backup generation"
        );
        Ok(())
    }

    pub fn activation_status(&self, activation: &ActivationRequest) -> Result<ActivationStatus> {
        let status: Value = self.status()?;
        if status["paused"] == true {
            return Ok(ActivationStatus::Paused);
        }
        if active_receipt(&status).as_ref() == Some(activation) {
            Ok(ActivationStatus::Committed)
        } else {
            Ok(ActivationStatus::Unconfirmed)
        }
    }

    pub fn require_same_machine_rollback(&self, id: &str, pause_id: &PauseId) -> Result<()> {
        ensure!(
            active_receipt(&self.status()?).is_some_and(|receipt| {
                receipt.boat_machine_id == id
                    && &receipt.pause_id == pause_id
                    && receipt.generation > 0
                    && private::hex_digest(&receipt.sha256)
            }),
            "Worker status did not confirm the same-machine rollback for the recorded pause"
        );
        Ok(())
    }

    pub fn activate(&self, activation: &ActivationRequest) -> Result<()> {
        let auth = format!("Bearer {}", self.export_key);
        let body = serde_json::to_string(activation)?;
        let request = Request {
            origin: self.origin,
            path: "/_omb/activate",
            headers: &[("Authorization", &auth)],
            body: Some(&body),
        };
        let reply: Value = request.json()?;
        ensure!(
            reply["paused"] == false && reply["boatMachineId"] == activation.boat_machine_id,
            "unexpected Worker activation reply"
        );
        Ok(())
    }

    pub fn head(&self) -> Result<Pin> {
        let auth = format!("Bearer {}", self.export_key);
        let request = Request {
            origin: self.origin,
            path: "/_omb/export/head",
            headers: &[("Authorization", &auth)],
            body: None,
        };
        let pin: Pin = request.json()?;
        pin.validate()?;
        Ok(pin)
    }
}

fn active_receipt(status: &Value) -> Option<ActivationRequest> {
    let receipt: ActivationRequest =
        serde_json::from_value(status["lastActivation"].clone()).ok()?;
    (status["paused"] == false
        && status["boatMachineId"] == receipt.boat_machine_id
        && status["generation"]
            .as_u64()
            .is_some_and(|generation| generation >= receipt.generation))
    .then_some(receipt)
}

pub struct Vault<'a> {
    pub program: &'a Path,
    pub root: &'a Path,
}

impl Vault<'_> {
    pub fn key(&self) -> PathBuf {
        self.root.join("vault.key")
    }

    pub fn archive(&self, generation: u64) -> PathBuf {
        self.root
            .join("archives")
            .join(format!("{generation}.ombv"))
    }

    fn command(&self, action: &str) -> Command {
        let mut command = Command::new(self.program);
        command
            .arg(action)
            .arg("--key")
            .arg(self.key())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    pub fn init(&self) -> Result<()> {
        if !self.key().try_exists()? {
            ensure!(
                self.command("keygen").status()?.success(),
                "Vault key generation failed"
            );
        }
        let key = private::file(&self.key())?;
        ensure!(key.metadata()?.len() > 0, "Vault key file is empty");
        key.sync_all()?;
        private::sync(self.root)?;
        private::create_directory(&self.root.join("archives"))?;
        private::create_directory(&self.root.join("pins"))
    }

    pub fn pin(&self) -> Result<Option<Pin>> {
        let file = self.root.join("head.json");
        if !file.try_exists()? {
            return Ok(None);
        }
        let pin: Pin = private::read(&file)?;
        pin.validate()?;
        let accepted: Pin = private::read(
            &self
                .root
                .join("pins")
                .join(format!("{}.json", pin.generation)),
        )?;
        ensure!(
            pin == accepted,
            "backup head has no matching independent pin"
        );
        Ok(Some(pin))
    }

    fn verify_in(&self, dir: &Path, pin: &Pin) -> Result<()> {
        private::file(&self.key())?;
        let artifact = private::file(&dir.join(format!("{}.ombv", pin.generation)))?;
        ensure!(
            private::digest(artifact)? == (pin.bytes, pin.sha256.clone()),
            "encrypted head payload does not match the independent pin"
        );
        ensure!(
            self.command("verify")
                .arg("--vault")
                .arg(dir)
                .args([
                    "--generation",
                    &pin.generation.to_string(),
                    "--sha256",
                    &pin.sha256
                ])
                .status()?
                .success(),
            "Vault could not authenticate, replay and verify the backup chain"
        );
        Ok(())
    }

    pub fn verify(&self, pin: &Pin) -> Result<()> {
        self.verify_in(&self.root.join("archives"), pin)
    }

    // Fetch even already-pinned generations from the Worker for an independent audit.
    pub fn audit(&self, edge: &Edge<'_>) -> Result<(Pin, bool)> {
        let prior = self.pin()?.context("missing independent pin")?;
        let remote = edge.head()?;
        ensure!(remote.generation >= prior.generation, "regressed head");
        let staging = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        self.fetch(edge, staging.path(), &remote, 0)?;
        let accepted = staging.path().join(format!("{}.ombv", prior.generation));
        ensure!(
            private::digest(private::file(&accepted)?)? == (prior.bytes, prior.sha256.clone()),
            "pinned ancestor changed"
        );
        self.verify_in(staging.path(), &remote)?;
        ensure!(remote == edge.head()?, "head moved during verification");
        staging.close()?;
        let current = remote == prior;
        Ok((remote, current))
    }

    fn fetch(&self, edge: &Edge<'_>, directory: &Path, remote: &Pin, last: u64) -> Result<()> {
        let auth = format!("Bearer {}", edge.export_key);
        for generation in 1..=remote.generation {
            let staged = directory.join(format!("{generation}.ombv"));
            if generation <= last {
                let accepted = self.archive(generation);
                private::file(&accepted)?;
                fs::hard_link(accepted, &staged)?;
                continue;
            }

            let path = format!("/_omb/export/{generation}");
            let request = Request {
                origin: edge.origin,
                path: &path,
                headers: &[("Authorization", &auth)],
                body: None,
            };
            let max_bytes = if generation == remote.generation {
                remote.bytes
            } else {
                MAX_ARTIFACT
            };
            let download = request.download(directory, max_bytes)?;
            private::publish(download, &staged, false)?;
        }

        Ok(())
    }

    pub fn export(&self, edge: &Edge<'_>) -> Result<Pin> {
        let remote = edge.head()?;
        let prior = self.pin()?;
        let last = prior.as_ref().map_or(0, |pin| pin.generation);
        ensure!(remote.generation >= last, "Worker export head regressed");
        if remote.generation == last {
            ensure!(
                prior.as_ref() == Some(&remote),
                "Worker changed a pinned generation"
            );
            self.verify(&remote)?;
            return Ok(remote);
        }

        let staging = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(self.root)?;
        self.fetch(edge, staging.path(), &remote, last)?;
        self.verify_in(staging.path(), &remote)?;
        let archives = self.root.join("archives");
        for generation in last + 1..=remote.generation {
            let staged = staging.path().join(format!("{generation}.ombv"));
            let archive = self.archive(generation);
            match fs::hard_link(&staged, &archive) {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure!(
                        private::digest(private::file(&staged)?)?
                            == private::digest(private::file(&archive)?)?,
                        "previous export attempt left different ciphertext; preserve and reconcile it"
                    );
                }
                Err(error) => return Err(error).context("publish verified archive"),
            }
        }
        private::sync(&archives)?;

        let history = self
            .root
            .join("pins")
            .join(format!("{}.json", remote.generation));
        if history.try_exists()? {
            ensure!(
                private::read::<Pin>(&history)? == remote,
                "previous attempt pinned different ciphertext"
            );
        } else {
            private::write(&history, &remote)?;
        }
        private::write(&self.root.join("head.json"), &remote)?;
        Ok(remote)
    }
}

pub fn binary(path: &Path) -> Result<PathBuf> {
    let path = fs::canonicalize(path).context("locate trusted executable")?;
    let metadata = fs::metadata(&path).context("open trusted executable")?;
    ensure!(
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        "expected a regular executable"
    );
    Ok(path)
}

// The Worker cannot publish a new generation during maintenance. Retain the
// runtime's fresh candidate separately, never as the Worker's activation pin.
impl crate::Operator {
    pub fn capture_upgrade(&self, program: &Path, parent: &Pin) -> Result<u64> {
        use serde_json::json;
        use std::time::{SystemTime, UNIX_EPOCH};

        let vault = self.vault(program);
        let root = self.dir.join("pre-upgrade");
        private::create_directory(&root)?;
        let staging = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&root)?;
        for generation in 1..=parent.generation {
            let archive = vault.archive(generation);
            private::file(&archive)?;
            fs::hard_link(&archive, staging.path().join(format!("{generation}.ombv")))?;
        }
        let generation = parent
            .generation
            .checked_add(1)
            .context("generation overflow")?;
        let lease = crate::uuid()?.replace('-', "");
        let host = self.machine().host.as_ref().context("missing host")?;
        let auth = format!("Bearer {}", self.machine().runtime_token);
        let cookie = format!("_port_auth={}", host.port_auth);
        let headers = [
            ("Cookie", cookie.as_str()),
            ("Authorization", auth.as_str()),
        ];
        let post = |path: &str, body: Value, seconds| -> Result<Value> {
            Request {
                origin: &host.origin,
                path,
                headers: &headers,
                body: Some(&body.to_string()),
            }
            .json_with_timeout(seconds)
        };
        crate::health_check::consent(self, parent)?;
        let captured = (|| -> Result<Pin> {
            let expires = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64 + 80_000;
            let receipt = post(
                "/_omb/prepare",
                json!({"lease":lease,"generation":generation,
                "parentSha256":parent.sha256,"expiresAt":expires}),
                85,
            )?;
            ensure!(
                receipt["lease"] == lease
                    && receipt["expiresAt"] == expires
                    && receipt["generation"] == generation,
                "unexpected lease"
            );
            let pin: Pin = serde_json::from_value(receipt)?;
            pin.validate()?;
            let download = Request {
                origin: &host.origin,
                path: "/_omb/archive",
                headers: &[headers[0], headers[1], ("X-Omb-Lease", &lease)],
                body: None,
            }
            .download(staging.path(), pin.bytes)?;
            private::publish(
                download,
                &staging.path().join(format!("{generation}.ombv")),
                false,
            )?;
            Ok(pin)
        })();
        let thaw = post("/_omb/thaw", json!({"lease":lease}), 20)?;
        ensure!(thaw["ok"] == true, "thaw failed");
        let pin = captured?;
        vault.verify_in(staging.path(), &pin)?;
        private::write(&staging.path().join("receipt.json"), &pin)?;
        fs::rename(
            staging.path(),
            root.join(format!("{generation}-{}", crate::uuid()?)),
        )?;
        private::sync(&root)?;
        Ok(generation)
    }
}
