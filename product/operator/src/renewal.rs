use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::boat::KeyInventory;
use crate::{
    ACTIONS, Activation, FenceKeys, Key, Machine, Maintenance, Operator, Phase, WorkerKey,
};
use crate::{key_name, private, random_bytes};

const KEY_VISIBILITY: &str =
    "Boat did not confirm personal owner key visibility for the journaled machine";

#[derive(Subcommand)]
pub enum RenewalAction {
    /// Record a fresh candidate name and save the protected Boat CLI request.
    Prepare,
    /// Validate the owner's creation response and save separate candidate bindings.
    Stage {
        #[arg(long)]
        key_file: PathBuf,
    },
    /// Confirm the exact deployed candidate and retire the previous key.
    Commit {
        #[arg(long)]
        deployed_key_id: String,
    },
    /// Revoke the candidate and keep the previous key recorded as current.
    Abort {
        /// Confirm the candidate was never deployed or the previous binding is active again.
        #[arg(long)]
        current_deployment_confirmed: bool,
    },
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct RenewalId(String);

impl TryFrom<String> for RenewalId {
    type Error = anyhow::Error;

    fn try_from(value: String) -> Result<Self> {
        ensure!(
            value.len() == 11
                && URL_SAFE_NO_PAD
                    .decode(&value)
                    .is_ok_and(|bytes| bytes.len() == 8),
            "invalid Worker renewal identifier"
        );
        Ok(Self(value))
    }
}

impl RenewalId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn key_name(&self, incarnation: &str) -> String {
        format!("{}-{}", key_name(incarnation), self.0)
    }
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RenewalPhase {
    Pending,
    Committed,
    Aborting,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Renewal {
    id: RenewalId,
    key: Option<Key>,
    pub phase: RenewalPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retiring_id: Option<String>,
}

impl Machine {
    pub fn validate_renewal(&self, version: u8) -> Result<()> {
        let WorkerKey::Issued { key, renewal_id } = &self.worker_key else {
            ensure!(self.renewal.is_none(), "renewal has no current Worker key");
            return Ok(());
        };
        ensure!(
            version == 2 || (renewal_id.is_none() && self.renewal.is_none()),
            "renewal requires an upgraded operator journal"
        );
        if let Some(renewal) = &self.renewal {
            ensure!(
                matches!(self.phase, Phase::Ready | Phase::Fencing)
                    && Some(&renewal.id) != renewal_id.as_ref()
                    && renewal
                        .key
                        .as_ref()
                        .is_none_or(|candidate| candidate.id != key.id)
                    && (renewal.phase != RenewalPhase::Committed || renewal.key.is_some())
                    && renewal.retiring_id.as_ref().is_none_or(|id| {
                        id != &key.id
                            && (self.phase == Phase::Fencing
                                || renewal.phase == RenewalPhase::Aborting)
                            && renewal
                                .key
                                .as_ref()
                                .is_none_or(|candidate| &candidate.id == id)
                    }),
                "inconsistent Worker renewal journal"
            );
        }
        Ok(())
    }
}

impl Operator {
    pub fn renew_key(&mut self, action: RenewalAction) -> Result<&'static str> {
        ensure!(
            self.machine().phase == Phase::Ready,
            "renewal requires a ready Home journal"
        );
        ensure!(
            matches!(self.machine().worker_key, WorkerKey::Issued { .. }),
            "renewal requires an existing Worker key"
        );
        match action {
            RenewalAction::Prepare => {
                self.prepare_renewal()?;
                Ok("Protected renewal request saved to renewal-request.json.")
            }
            RenewalAction::Stage { key_file } => {
                self.stage_renewal(private::read(&key_file)?)?;
                Ok("Candidate bindings saved to the owner-only file named in the renewal request.")
            }
            RenewalAction::Commit { deployed_key_id } => {
                self.commit_renewal(&deployed_key_id)?;
                Ok(
                    "Candidate recorded as the current Worker key. Previous key retirement verified.",
                )
            }
            RenewalAction::Abort {
                current_deployment_confirmed,
            } => {
                self.abort_renewal(current_deployment_confirmed)?;
                Ok("No Worker key renewal is pending.")
            }
        }
    }

    fn renewal_target(&self) -> Result<String> {
        let resumed_pause = match &self.state.maintenance {
            Maintenance::Unrequested
                if self.machine().restore.is_none()
                    || self.machine().activation == Activation::Confirmed =>
            {
                None
            }
            Maintenance::Resumed(pause_id) => Some(pause_id),
            _ => {
                return Err(anyhow!(
                    "complete Home maintenance before renewing its Worker key"
                ));
            }
        };
        self.check_fences()?;
        let sandbox = self.observed()?;
        if let Some(pause_id) = resumed_pause {
            self.edge()
                .require_same_machine_rollback(&sandbox.id, pause_id)?;
        }
        Ok(sandbox.id)
    }

    fn prepare_renewal(&mut self) -> Result<()> {
        let sandbox = self.renewal_target()?;
        let inventory = self.boat.key_inventory(&sandbox)?;
        ensure!(self.owner_key_visible(&inventory)?, KEY_VISIBILITY);
        if self.machine().renewal.is_none() {
            let id = RenewalId(URL_SAFE_NO_PAD.encode(random_bytes::<8>()?));
            let name = id.key_name(&self.machine().incarnation);
            ensure!(
                self.machine().key_name() != name
                    && inventory.record(&sandbox, &name, None)?.is_none(),
                "candidate key name already exists"
            );
            // Version 1 operators must not overlook authority from a renewal in progress.
            self.state.version = 2;
            self.state.machine.renewal = Some(Renewal {
                id,
                key: None,
                phase: RenewalPhase::Pending,
                retiring_id: None,
            });
            self.save()?;
        }
        let renewal = self.pending_renewal()?;
        let path = self.bindings_path(Some(&renewal.id));
        private::write(
            &self.dir.join("renewal-request.json"),
            &json!({
                "name": renewal.id.key_name(&self.machine().incarnation),
                "sandboxId": sandbox,
                "actions": ACTIONS,
                "ttl": "30d",
                "bindingsFile": path.file_name().and_then(|name| name.to_str()).context("invalid candidate binding filename")?,
            }),
        )
    }

    fn pending_renewal(&self) -> Result<&Renewal> {
        let renewal = self
            .machine()
            .renewal
            .as_ref()
            .context("run renew-key prepare first")?;
        ensure!(
            renewal.phase == RenewalPhase::Pending,
            "finish the recorded commit or abort before preparing or staging a key"
        );
        Ok(renewal)
    }

    fn stage_renewal(&mut self, reply: Value) -> Result<()> {
        let sandbox = self.renewal_target()?;
        let renewal = self.pending_renewal()?;
        let name = renewal.id.key_name(&self.machine().incarnation);
        let key = Key::from_reply(&sandbox, &name, &reply)?;
        let WorkerKey::Issued { key: current, .. } = &self.machine().worker_key else {
            unreachable!()
        };
        ensure!(
            key.id != current.id
                && key.secret != current.secret
                && renewal
                    .key
                    .as_ref()
                    .is_none_or(|staged| staged.id == key.id && staged.secret == key.secret),
            "creation response does not match the candidate for this renewal"
        );
        let inventory = self.boat.key_inventory(&sandbox)?;
        self.current_key_visible(&inventory)?;
        self.boat
            .verify_renewal_key(&sandbox, &inventory, &name, &key)?;
        let path = self.bindings_path(Some(&renewal.id));
        let bindings = self.worker_bindings(&key)?;
        self.state.machine.renewal.as_mut().unwrap().key = Some(key);
        self.save()?;
        private::write(&path, &bindings)
    }

    fn commit_renewal(&mut self, deployed_id: &str) -> Result<()> {
        let WorkerKey::Issued {
            key: current,
            renewal_id,
        } = &self.machine().worker_key
        else {
            unreachable!()
        };
        let Some(renewal) = &self.machine().renewal else {
            ensure!(
                renewal_id.is_some() && current.id == deployed_id,
                "no matching Worker renewal is pending"
            );
            return Ok(());
        };
        ensure!(
            renewal.phase != RenewalPhase::Aborting,
            "finish aborting this renewal"
        );
        let candidate = renewal
            .key
            .as_ref()
            .context("stage the candidate bindings first")?;
        ensure!(
            candidate.id == deployed_id,
            "the confirmed deployment must use the exact staged key ID"
        );
        let sandbox = self.renewal_target()?;
        let inventory = self.boat.key_inventory(&sandbox)?;
        self.current_key_visible(&inventory)?;
        self.boat.verify_renewal_key(
            &sandbox,
            &inventory,
            &renewal.id.key_name(&self.machine().incarnation),
            candidate,
        )?;
        let path = self.bindings_path(Some(&renewal.id));
        let expected = self.worker_bindings(candidate)?;
        let republish = renewal.phase == RenewalPhase::Committed
            && path
                .symlink_metadata()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        if !republish {
            let bindings: Value = private::read(&path)?;
            ensure!(
                bindings == expected,
                "candidate binding file does not match the staged Worker key"
            );
        }
        self.edge().require_active_machine(&sandbox)?;

        if republish {
            private::write(&path, &expected)?;
        }
        if renewal.phase != RenewalPhase::Committed {
            self.state.machine.renewal.as_mut().unwrap().phase = RenewalPhase::Committed;
            self.save()?;
        }
        let WorkerKey::Issued { key: current, .. } = &self.machine().worker_key else {
            unreachable!()
        };
        self.retire_key(
            &inventory,
            &self.machine().key_name(),
            &current.id,
            Some(current),
            false,
        )?;
        let renewal = self.state.machine.renewal.take().unwrap();
        self.state.machine.worker_key = WorkerKey::Issued {
            key: renewal.key.unwrap(),
            renewal_id: Some(renewal.id),
        };
        self.save()
    }

    fn abort_renewal(&mut self, current_deployment_confirmed: bool) -> Result<()> {
        let Some(renewal) = self.state.machine.renewal.as_mut() else {
            return Ok(());
        };
        ensure!(
            renewal.phase != RenewalPhase::Committed,
            "deployment was confirmed; retry commit or fence the Home"
        );
        ensure!(
            renewal.phase == RenewalPhase::Aborting
                || renewal.key.is_none()
                || current_deployment_confirmed,
            "confirm the candidate was never deployed or restore the previous bindings before aborting"
        );
        renewal.phase = RenewalPhase::Aborting;
        self.save()?;
        self.retire_candidate()?;
        self.state.machine.renewal = None;
        self.save()
    }

    fn current_key_visible(&self, inventory: &KeyInventory) -> Result<bool> {
        let WorkerKey::Issued { key, .. } = &self.machine().worker_key else {
            return Ok(false);
        };
        let Some(record) = inventory.record(
            self.machine().id()?,
            &self.machine().key_name(),
            Some(&key.id),
        )?
        else {
            return Ok(false);
        };
        key.verify_record(record)?;
        Ok(true)
    }

    fn owner_key_visible(&self, inventory: &KeyInventory) -> Result<bool> {
        if self.current_key_visible(inventory)? {
            return Ok(true);
        }
        let Some(renewal) = self.machine().renewal.as_ref() else {
            return Ok(false);
        };
        let Some(key) = renewal.key.as_ref() else {
            return Ok(false);
        };
        let name = renewal.id.key_name(&self.machine().incarnation);
        let sandbox = self.machine().id()?;
        if inventory.record(sandbox, &name, Some(&key.id))?.is_none() {
            return Ok(false);
        }
        self.boat
            .verify_renewal_key(sandbox, inventory, &name, key)?;
        Ok(true)
    }

    pub fn check_fencing_key_inventory(&mut self) -> Result<()> {
        let machine = self.machine();
        let sandbox = machine.id()?;
        let inventory = self.boat.key_inventory(sandbox)?;
        let base = key_name(&machine.incarnation);
        let current_name = machine.key_name();
        let candidate_name = machine
            .renewal
            .as_ref()
            .map(|renewal| renewal.id.key_name(&machine.incarnation));
        let mut allowed = vec![current_name.as_str()];
        allowed.extend(candidate_name.as_deref());
        ensure!(
            !inventory.has_worker_key(&base, None, &allowed),
            "another Worker key remains; reconcile with the Boat owner before fencing"
        );
        if machine.fence_keys.is_none() {
            ensure!(self.owner_key_visible(&inventory)?, KEY_VISIBILITY);
            self.state.machine.fence_keys = Some(FenceKeys::InventoryConfirmed);
            self.save()?;
        }
        Ok(())
    }

    pub fn retire_candidate(&mut self) -> Result<()> {
        let Some(renewal) = &self.machine().renewal else {
            return Ok(());
        };
        let sandbox = self.machine().id()?;
        let name = renewal.id.key_name(&self.machine().incarnation);
        let inventory = self.boat.key_inventory(sandbox)?;
        let expected = renewal
            .key
            .as_ref()
            .map(|key| key.id.as_str())
            .or(renewal.retiring_id.as_deref());
        if let Some(record) = inventory.record(sandbox, &name, expected)?
            && renewal.retiring_id.is_none()
        {
            ensure!(self.owner_key_visible(&inventory)?, KEY_VISIBILITY);
            if let Some(key) = &renewal.key {
                key.verify_record(record)?;
            }
            self.state.machine.renewal.as_mut().unwrap().retiring_id =
                record["id"].as_str().map(str::to_owned);
            self.save()?;
        }
        let renewal = self.machine().renewal.as_ref().unwrap();
        if let Some(id) = &renewal.retiring_id {
            self.retire_key(&inventory, &name, id, renewal.key.as_ref(), true)?;
        } else if let Some(key) = &renewal.key {
            self.retire_key(&inventory, &name, &key.id, Some(key), false)?;
        } else {
            ensure!(self.owner_key_visible(&inventory)?, KEY_VISIBILITY);
        }
        Ok(())
    }

    pub fn retire_key(
        &self,
        inventory: &KeyInventory,
        name: &str,
        key_id: &str,
        key: Option<&Key>,
        previously_confirmed: bool,
    ) -> Result<()> {
        let sandbox = self.machine().id()?;
        let record = inventory.record(sandbox, name, Some(key_id))?;
        let visible = self.owner_key_visible(inventory)?;
        ensure!(
            visible || (previously_confirmed && record.is_none() && key.is_some()),
            KEY_VISIBILITY
        );
        private::write(
            &self.dir.join("key-retirement.json"),
            &json!({
                "name": name,
                "sandboxId": sandbox,
                "keyId": key_id,
            }),
        )?;
        let mut confirmed = visible;
        if let Some(record) = record {
            if let Some(key) = key {
                key.verify_record(record)?;
            }
            let revoked = self.boat.revoke_key(sandbox, key_id);
            let refreshed = self.boat.key_inventory(sandbox)?;
            ensure!(
                refreshed.record(sandbox, name, Some(key_id))?.is_none(),
                "old Boat control key is still present; revoke the exact key through the Boat owner using the private retirement record, then retry"
            );
            confirmed = self.owner_key_visible(&refreshed)? || (revoked.is_ok() && key.is_some());
        }
        if let Some(key) = key {
            // With no visible witness or successful revoke reply, expiry alone
            // cannot reconcile the disappearance of a previously checked key.
            self.boat.verify_key_retired(sandbox, key, confirmed)
                .context("revoke the exact key through the Boat owner using the private retirement record, then retry")?;
        } else {
            ensure!(confirmed, KEY_VISIBILITY);
        }
        Ok(())
    }
}
