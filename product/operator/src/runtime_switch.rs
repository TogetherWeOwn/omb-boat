use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Args;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::backup::{PauseId, Pin, binary};
use crate::{
    Activation, BINARIES_MANIFEST, Binaries, Ensure, Operator, Phase, RUNTIME, VAULT, private,
};

#[derive(Args)]
pub struct ConfirmArgs {
    #[arg(long)]
    previous: PathBuf,
    #[arg(long)]
    runtime: PathBuf,
    #[arg(long)]
    previous_vault: Option<PathBuf>,
    #[arg(long)]
    vault: PathBuf,
    #[arg(long, required = true)]
    confirm_switch: bool,
}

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
    (bytes != 0).or_bail("trusted executable is empty")?;
    Ok(sha256)
}

impl Operator {
    pub(crate) fn require_live_binaries(&self, id: &str, bins: &Binaries) -> Result<()> {
        let m = bins.manifest();
        let sum = Sha256::digest(m.as_bytes());
        let exp = format!("{m}{sum:x}  {BINARIES_MANIFEST}\n");
        let paths = [RUNTIME, VAULT, BINARIES_MANIFEST];
        self.boat.require_binary_digests(id, &paths, &exp)
    }

    pub fn confirm_runtime(&mut self, a: ConfirmArgs) -> Result<&'static str> {
        (a.confirm_switch).or_bail("runtime switch requires --confirm-switch")?;
        let m = self.m();
        let ok = m.phase == Phase::Ready && m.host.is_some() && m.issued().is_ok();
        ok.or_bail("runtime switch requires a ready Home")?;
        let unreq = m.activation == Activation::Unrequested && m.activation_request.is_none();
        (!m.has_pending_ops() && unreq).or_bail("resolve pending machine operations first")?;
        let (id, pause_id, rec) = (m.id()?, self.pause_id()?, self.bins()?);
        let prev_sha = executable_digest(&binary(&a.previous)?)?;
        let rt_sha = executable_digest(&binary(&a.runtime)?)?;
        (prev_sha != rt_sha).or_bail("runtime binaries must differ")?;
        let vault_path = binary(&a.vault)?;
        let vault_sha = executable_digest(&vault_path)?;
        let prev_v = a
            .previous_vault
            .as_deref()
            .map(|path| -> Result<_> {
                let p = binary(path)?;
                let sha = executable_digest(&p)?;
                (sha != vault_sha).or_bail("Vault binaries must differ")?;
                Ok((p, sha))
            })
            .transpose()?;
        if prev_v.is_none() {
            (vault_sha == rec.vault_sha256)
                .or_bail("Vault does not match the recorded executable")?;
        }
        let local = self.vault(&vault_path);
        let pin = local.pin()?.context("runtime switch requires backup pin")?;
        let receipt = RuntimeSwitch {
            machine_id: id.to_owned(),
            pause_id: pause_id.clone(),
            pin,
            previous_sha256: prev_sha,
            runtime_sha256: rt_sha,
            previous_vault_sha256: prev_v.as_ref().map(|(_, s)| s.clone()),
            vault_sha256: prev_v.as_ref().map(|_| vault_sha.clone()),
        };
        let replay = rec.runtime_sha256 == receipt.runtime_sha256
            && rec.vault_sha256 == vault_sha
            && m.runtime_switch.as_ref() == Some(&receipt);
        let ok_rt = replay || rec.runtime_sha256 == receipt.previous_sha256;
        ok_rt.or_bail("previous runtime does not match journal")?;
        let ok_v = replay || prev_v.as_ref().map_or(&vault_sha, |(_, s)| s) == &rec.vault_sha256;
        ok_v.or_bail("previous Vault does not match journal")?;
        let edge = self.edge();
        edge.require_paused_head(id, pause_id, &receipt.pin)?;
        if let Some((p, _)) = &prev_v {
            self.vault(p).verify(&receipt.pin)?;
        }
        local.verify(&receipt.pin)?;
        self.require_running_sandbox(false, "bound sandbox is not currently running")?;
        let bins = Binaries {
            runtime_sha256: receipt.runtime_sha256.clone(),
            vault_sha256: vault_sha,
        };
        self.require_live_binaries(id, &bins)?;
        edge.require_paused_head(id, pause_id, &receipt.pin)?;
        if replay {
            private::sync(&self.dir)?;
        } else {
            self.state.machine.binaries = Some(bins);
            self.state.machine.runtime_switch = Some(receipt);
            self.save()?;
        }
        Ok("Runtime switch verified and recorded for the paused Home.")
    }
}
