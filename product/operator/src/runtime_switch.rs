use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::backup::{PauseId, Pin, binary};
use crate::private;
use crate::{Activation, BINARIES_MANIFEST, Binaries, Operator, Phase, RUNTIME, VAULT, WorkerKey};

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSwitch {
    machine_id: String,
    pause_id: PauseId,
    pin: Pin,
    previous_sha256: String,
    runtime_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_vault_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vault_sha256: Option<String>,
}

pub(crate) fn executable_digest(path: &Path) -> Result<String> {
    let (bytes, sha256) = private::digest(File::open(path)?)?;
    ensure!(bytes != 0, "trusted executable is empty");
    Ok(sha256)
}

impl Operator {
    pub(crate) fn require_live_binaries(&self, id: &str, binaries: &Binaries) -> Result<()> {
        let manifest = binaries.manifest();
        let expected = format!(
            "{manifest}{:x}  {BINARIES_MANIFEST}\n",
            Sha256::digest(manifest.as_bytes())
        );
        self.boat
            .require_binary_digests(id, &[RUNTIME, VAULT, BINARIES_MANIFEST], &expected)?;
        Ok(())
    }

    pub fn confirm_runtime(
        &mut self,
        previous: &Path,
        runtime: &Path,
        previous_vault: Option<&Path>,
        vault: &Path,
    ) -> Result<()> {
        let machine = self.machine();
        ensure!(
            machine.phase == Phase::Ready,
            "runtime switch requires a ready Home"
        );
        ensure!(
            machine.host.is_some() && matches!(machine.worker_key, WorkerKey::Issued { .. }),
            "runtime switch requires an installed Home with Worker bindings"
        );
        ensure!(
            machine.transfer.is_none()
                && machine.renewal.is_none()
                && !machine.resume_pending
                && machine.fence_keys.is_none()
                && machine.fence_stop.is_none()
                && machine.activation == Activation::Unrequested
                && machine.activation_request.is_none(),
            "resolve pending machine operations before confirming a runtime switch"
        );
        let id = machine.id()?;
        let pause_id = self.state.maintenance.pause_id()?;
        let recorded = machine
            .binaries
            .as_ref()
            .context("missing binary receipt")?;
        let previous_sha256 = executable_digest(&binary(previous)?)?;
        let runtime_sha256 = executable_digest(&binary(runtime)?)?;
        ensure!(
            previous_sha256 != runtime_sha256,
            "runtime binaries must differ"
        );

        let vault_path = binary(vault)?;
        let vault_sha256 = executable_digest(&vault_path)?;
        let previous_vault_info = match previous_vault {
            Some(path) => {
                let prev_path = binary(path)?;
                let prev_sha = executable_digest(&prev_path)?;
                ensure!(
                    prev_sha != vault_sha256,
                    "Vault binaries must differ when --previous-vault is provided"
                );
                Some((prev_path, prev_sha))
            }
            None => {
                ensure!(
                    vault_sha256 == recorded.vault_sha256,
                    "Vault does not match the recorded executable"
                );
                None
            }
        };
        let local = self.vault(&vault_path);
        let pin = local
            .pin()?
            .context("runtime switch requires an independent backup pin")?;
        let receipt = RuntimeSwitch {
            machine_id: id.to_owned(),
            pause_id: pause_id.clone(),
            pin,
            previous_sha256,
            runtime_sha256,
            previous_vault_sha256: previous_vault_info.as_ref().map(|(_, sha)| sha.clone()),
            vault_sha256: previous_vault_info.as_ref().map(|_| vault_sha256.clone()),
        };
        let replay = recorded.runtime_sha256 == receipt.runtime_sha256
            && recorded.vault_sha256 == vault_sha256
            && machine.runtime_switch.as_ref() == Some(&receipt);
        ensure!(
            replay || recorded.runtime_sha256 == receipt.previous_sha256,
            "previous runtime does not match the journal or an exact switch receipt"
        );
        ensure!(
            replay
                || previous_vault_info
                    .as_ref()
                    .map_or(&vault_sha256, |(_, sha)| sha)
                    == &recorded.vault_sha256,
            "previous Vault does not match the journal or an exact switch receipt"
        );

        let edge = self.edge();
        edge.require_paused_head(id, pause_id, &receipt.pin)?;
        if let Some((prev_path, _)) = &previous_vault_info {
            self.vault(prev_path).verify(&receipt.pin)?;
        }
        local.verify(&receipt.pin)?;
        self.check_fences()?;
        let sandbox = self.observed()?;
        ensure!(
            sandbox.running(),
            "bound Boat sandbox is not currently running"
        );
        self.boat.require_network(id)?;

        let binaries = Binaries {
            runtime_sha256: receipt.runtime_sha256.clone(),
            vault_sha256,
        };
        self.require_live_binaries(id, &binaries)?;
        edge.require_paused_head(id, pause_id, &receipt.pin)?;

        if replay {
            // A prior save may have renamed the journal before the directory sync failed.
            return private::sync(&self.dir);
        }
        self.state.machine.binaries = Some(binaries);
        self.state.machine.runtime_switch = Some(receipt);
        self.save()
    }
}
