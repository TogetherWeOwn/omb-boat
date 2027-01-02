use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::boat::KeyInventory;
use crate::{
    ACTIONS, Ensure, FenceKeys, Key, Machine, Maintenance, Operator, Phase, key_name, private,
    random_bytes,
};

const KEY_VISIBILITY: &str = "Boat did not confirm personal owner key visibility";
const RETIRE_HINT: &str = "revoke the exact key through the Boat owner and retry";

#[derive(Subcommand)]
pub enum RenewalAction {
    Prepare,
    Stage {
        #[arg(long)]
        key_file: PathBuf,
    },
    Commit {
        #[arg(long)]
        deployed_key_id: String,
    },
    Abort {
        #[arg(long = "current-deployment-confirmed")]
        confirmed: bool,
        #[arg(
            long = "confirm-create-never-attempted",
            value_name = "NAME",
            conflicts_with = "confirmed"
        )]
        never: Option<String>,
    },
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct RenewalId(String);

impl TryFrom<String> for RenewalId {
    type Error = anyhow::Error;
    fn try_from(value: String) -> Result<Self> {
        let ok = value.len() == 11 && URL_SAFE_NO_PAD.decode(&value).is_ok_and(|b| b.len() == 8);
        ok.or_bail("invalid Worker renewal identifier")?;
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

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RenewalPhase {
    #[default]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked_id: Option<String>,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct KeyRetirement {
    name: String,
    sandbox_id: String,
    key_id: String,
}

impl Machine {
    pub fn validate_renewal(&self, version: u8) -> Result<()> {
        let Ok((key, rid)) = self.issued() else {
            return (self.renewal.is_none()).or_bail("renewal has no current Worker key");
        };
        let up = version == 2 || (rid.is_none() && self.renewal.is_none());
        up.or_bail("renewal requires an upgraded operator journal")?;
        let Some(r) = &self.renewal else {
            return Ok(());
        };
        let (rev_id, ret_id, k) = (r.revoked_id.as_deref(), r.retiring_id.as_deref(), &r.key);
        let rev = rev_id.is_none_or(|id| k.is_none() && ret_id == Some(id));
        let st = self.phase == Phase::Fencing || r.phase == RenewalPhase::Aborting;
        let ret =
            ret_id.is_none_or(|id| id != key.id && st && k.as_ref().is_none_or(|c| c.id == id));
        let ids = Some(&r.id) != rid && k.as_ref().is_none_or(|c| c.id != key.id);
        let comm = r.phase != RenewalPhase::Committed || k.is_some();
        let ok = matches!(self.phase, Phase::Ready | Phase::Fencing) && ids && rev && ret && comm;
        ok.or_bail("inconsistent Worker renewal journal")
    }
}

impl Operator {
    fn cand_name(&self, r: &Renewal) -> String {
        r.id.key_name(&self.m().incarnation)
    }

    fn require_owner_key(&self, inv: &KeyInventory) -> Result<()> {
        self.owner_key_visible(inv)?.or_bail(KEY_VISIBILITY)
    }

    fn check_cand(&self, sb: &str, r: &Renewal, k: &Key) -> Result<(KeyInventory, PathBuf, Value)> {
        let inv = self.boat.key_inventory(sb)?;
        self.current_key_visible(&inv)?;
        self.boat.check_renewal(&inv, sb, &self.cand_name(r), k)?;
        let path = self.dir.join(self.bindings_file(Some(&r.id)));
        Ok((inv, path, self.worker_bindings(k)?))
    }

    pub fn renew_key(&mut self, action: RenewalAction) -> Result<&'static str> {
        let f_ok = matches!(action, RenewalAction::Abort { never: Some(_), .. });
        let ready = self.m().phase == Phase::Ready || (self.m().phase == Phase::Fencing && f_ok);
        ready.or_bail("renewal requires a ready Home journal")?;
        (self.m().issued().is_ok()).or_bail("renewal requires Worker key")?;
        Ok(match action {
            RenewalAction::Prepare => {
                self.prepare_renewal()?;
                "Protected renewal request saved to renewal-request.json."
            }
            RenewalAction::Stage { key_file } => {
                self.stage_renewal(private::read(&key_file)?)?;
                "Candidate bindings saved to the owner-only file named in the renewal request."
            }
            RenewalAction::Commit { deployed_key_id } => {
                self.commit_renewal(&deployed_key_id)?;
                "Candidate recorded as the current Worker key. Previous key retirement verified."
            }
            RenewalAction::Abort { confirmed, never } => {
                if let Some(name) = never.as_deref() {
                    self.retire_candidate(Some(name))?;
                } else {
                    self.abort_renewal(confirmed)?;
                }
                "No Worker key renewal is pending."
            }
        })
    }

    pub(crate) fn active_target(&self) -> Result<String> {
        let maint = &self.state.maintenance;
        let resumed = match maint {
            Maintenance::Unrequested if !self.m().unactivated_restore(maint) => None,
            Maintenance::Resumed(id) => Some(id),
            _ => bail!("complete Home maintenance before renewing its Worker key"),
        };
        self.check_fences()?;
        let sb = self.observed()?;
        if let Some(id) = resumed {
            self.edge().require_same_machine_rollback(&sb.id, id)?;
        }
        Ok(sb.id)
    }

    fn prepare_renewal(&mut self) -> Result<()> {
        let sb = self.active_target()?;
        let inv = self.boat.key_inventory(&sb)?;
        self.require_owner_key(&inv)?;
        if self.m().renewal.is_none() {
            let id = RenewalId(URL_SAFE_NO_PAD.encode(random_bytes::<8>()?));
            let name = id.key_name(&self.m().incarnation);
            let free = self.m().key_name() != name && inv.record(&sb, &name, None)?.is_none();
            free.or_bail("candidate key name already exists")?;
            self.state.version = 2;
            self.state.machine.renewal = Some(Renewal {
                id,
                key: None,
                phase: RenewalPhase::Pending,
                retiring_id: None,
                revoked_id: None,
            });
            self.save()?;
        }
        let r = self.pending_renewal()?;
        let file = self.bindings_file(Some(&r.id));
        let req = json!({"name": self.cand_name(r), "sandboxId": sb, "actions": ACTIONS, "ttl": "30d", "bindingsFile": file});
        private::write(&self.dir.join("renewal-request.json"), &req)
    }

    fn pending_renewal(&self) -> Result<&Renewal> {
        let r = self.m().renewal.as_ref();
        let r = r.context("run renew-key prepare first")?;
        (r.phase == RenewalPhase::Pending).or_bail("finish commit or abort before staging")?;
        Ok(r)
    }

    fn stage_renewal(&mut self, reply: Value) -> Result<()> {
        let sb = self.active_target()?;
        let r = self.pending_renewal()?;
        let key = Key::from_reply(&sb, &self.cand_name(r), &reply)?;
        let (cur, prev) = (self.m().issued_key()?, r.key.as_ref());
        let same = prev.is_none_or(|s| s.id == key.id && s.secret == key.secret);
        let ok = key.id != cur.id && key.secret != cur.secret && same;
        ok.or_bail("creation response does not match this candidate")?;
        let (_, path, bindings) = self.check_cand(&sb, r, &key)?;
        self.commit(|s| s.machine.renewal.as_mut().unwrap().key = Some(key))?;
        private::write(&path, &bindings)
    }

    fn commit_renewal(&mut self, deployed_id: &str) -> Result<()> {
        let (cur, rid) = self.m().issued()?;
        let Some(r) = &self.m().renewal else {
            return (rid.is_some() && cur.id == deployed_id).or_bail("no matching renewal pending");
        };
        (r.phase != RenewalPhase::Aborting).or_bail("finish aborting renewal")?;
        let cand = r.key.as_ref().context("stage candidate bindings first")?;
        (cand.id == deployed_id).or_bail("deployment must use exact staged key ID")?;
        let sb = self.active_target()?;
        let (inv, path, expected) = self.check_cand(&sb, r, cand)?;
        let republish = r.phase == RenewalPhase::Committed && private::is_missing(&path);
        if !republish {
            let same = private::read::<Value>(&path)? == expected;
            same.or_bail("candidate binding file does not match staged key")?;
        }
        self.edge().require_active_machine(&sb)?;
        if republish {
            private::write(&path, &expected)?;
        }
        if r.phase != RenewalPhase::Committed {
            self.commit(|s| s.machine.renewal.as_mut().unwrap().phase = RenewalPhase::Committed)?;
        }
        self.retire_key(&inv, &self.m().key_name(), self.m().issued_key()?, false)?;
        let r = self.state.machine.renewal.take().unwrap();
        self.set_worker_key(r.key.unwrap(), Some(r.id))
    }

    fn abort_renewal(&mut self, confirmed: bool) -> Result<()> {
        let Some(r) = self.m().renewal.as_ref() else {
            return Ok(());
        };
        let ok = r.phase != RenewalPhase::Committed;
        ok.or_bail("deployment was confirmed; retry commit or fence Home")?;
        let ok = r.phase == RenewalPhase::Aborting || r.key.is_none() || confirmed;
        ok.or_bail("confirm unused or restore the previous bindings")?;
        self.retire_candidate(None)
    }

    fn current_key_visible(&self, inv: &KeyInventory) -> Result<bool> {
        let m = self.m();
        if let Ok(key) = m.issued_key()
            && let Some(rec) = inv.record(m.id()?, &m.key_name(), Some(&key.id))?
        {
            key.verify_record(rec)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn owner_key_visible(&self, inv: &KeyInventory) -> Result<bool> {
        if self.current_key_visible(inv)? {
            return Ok(true);
        }
        if let Some(r) = &self.m().renewal
            && let Some(key) = &r.key
        {
            let (name, sb) = (self.cand_name(r), self.m().id()?);
            if inv.record(sb, &name, Some(&key.id))?.is_some() {
                self.boat.check_renewal(inv, sb, &name, key)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn check_fencing_key_inventory(&mut self, legacy_stop: bool) -> Result<FenceKeys> {
        let m = self.m();
        let (sb, cur_name) = (m.id()?, m.key_name());
        let inv = self.boat.key_inventory(sb)?;
        let cand = m.renewal.as_ref().map(|r| self.cand_name(r));
        let mut allowed = vec![cur_name.as_str()];
        allowed.extend(cand.as_deref());
        inv.check_clean(&m.incarnation, None, &allowed)?;
        if let Some(checked) = m.fence_keys {
            return Ok(checked);
        }
        if self.owner_key_visible(&inv)? {
            self.state.machine.phase = Phase::Fencing;
            self.state.machine.fence_keys = Some(FenceKeys::InventoryConfirmed);
            self.save()?;
            return Ok(FenceKeys::InventoryConfirmed);
        }
        let ok = m.phase == Phase::Fencing && m.renewal.is_none() && legacy_stop;
        ok.or_bail(KEY_VISIBILITY)?;
        let key = m.issued_key()?;
        let saved = self.load_retirement()?.context("missing retirement")?;
        let ok = saved.name == cur_name && saved.sandbox_id == sb && saved.key_id == key.id;
        ok.or_bail("does not match the journaled key and sandbox")?;
        self.boat.verify_key_usage(sb, &cur_name, key)?;
        self.boat.verify_key_retired(sb, key, false)?;
        Ok(FenceKeys::Retired)
    }

    pub fn retire_candidate(&mut self, unattempted: Option<&str>) -> Result<()> {
        let Some(r) = &self.m().renewal else {
            return (unattempted.is_none()).or_bail("no Worker key renewal is pending");
        };
        let (sb, name) = (self.m().id()?.to_owned(), self.cand_name(r));
        let unstaged = r.key.is_none() && r.retiring_id.is_none();
        if let Some(conf) = unattempted {
            (conf == name).or_bail("confirm the exact journaled candidate name")?;
            let ok = r.phase != RenewalPhase::Committed && unstaged;
            ok.or_bail("candidate creation was recorded; retire exact key")?;
        }
        let inv = self.boat.key_inventory(&sb)?;
        let earlier = if unstaged {
            self.load_retirement()?.filter(|s| s.name == name)
        } else {
            None
        };
        let same_sb = earlier.as_ref().is_none_or(|s| s.sandbox_id == sb);
        same_sb.or_bail("candidate retirement record names different sandbox")?;
        let earlier_id = earlier.as_ref().map(|s| s.key_id.as_str());
        let kid = r.key.as_ref().map(|k| k.id.as_str());
        let rec = inv.record(&sb, &name, kid.or(r.retiring_id.as_deref()).or(earlier_id))?;
        let retiring_id = rec.and_then(|v| v["id"].as_str()).or(earlier_id);
        if unattempted.is_some() {
            (retiring_id.is_none()).or_bail("candidate creation was recorded; retire exact key")?;
            self.require_owner_key(&inv)?;
            return self.commit(|s| s.machine.renewal = None);
        }
        if unstaged && retiring_id.is_none() {
            self.require_owner_key(&inv)?;
            bail!("candidate creation is unresolved; reconcile or confirm never attempted");
        }
        let record_id = r.retiring_id.is_none() && retiring_id.is_some();
        let start_abort = self.m().phase == Phase::Ready && r.phase != RenewalPhase::Aborting;
        if record_id {
            self.require_owner_key(&inv)?;
            if let (Some(key), Some(rec)) = (&r.key, rec) {
                key.verify_record(rec)?;
            }
        }
        if record_id || start_abort {
            let id = retiring_id.map(str::to_owned);
            let r = self.state.machine.renewal.as_mut().unwrap();
            r.retiring_id = r.retiring_id.take().or(id);
            if start_abort {
                r.phase = RenewalPhase::Aborting;
            }
            self.save()?;
        }
        let r = self.m().renewal.as_ref().unwrap();
        if let Some(key) = &r.key {
            self.retire_key(&inv, &name, key, r.retiring_id.is_some())?;
        } else if let Some(key_id) = r.retiring_id.clone() {
            if r.revoked_id.is_none() {
                self.require_owner_key(&inv)?;
                self.save_retirement(&name, &key_id)?;
                let hint = format!("{RETIRE_HINT}; the candidate retirement was not confirmed");
                self.boat.revoke_key(&sb, &key_id).context(hint)?;
                self.commit(|s| {
                    s.machine.renewal.as_mut().unwrap().revoked_id = Some(key_id.clone())
                })?;
            }
            let gone = !self.boat.has_key(&sb, &name, Some(&key_id))?;
            gone.or_bail("old key still present; reconcile with Boat owner")?;
        }
        self.commit(|s| s.machine.renewal = None)
    }

    fn load_retirement(&self) -> Result<Option<KeyRetirement>> {
        let p = self.dir.join("key-retirement.json");
        let ok = !private::is_missing(&p);
        ok.then(|| private::read(&p)).transpose()
    }

    fn save_retirement(&self, name: &str, key_id: &str) -> Result<()> {
        let rec = KeyRetirement {
            name: name.to_owned(),
            sandbox_id: self.m().id()?.to_owned(),
            key_id: key_id.to_owned(),
        };
        private::write(&self.dir.join("key-retirement.json"), &rec)
    }

    pub fn retire_key(&self, inv: &KeyInventory, name: &str, key: &Key, id_ok: bool) -> Result<()> {
        let sb = self.m().id()?;
        let rec = inv.record(sb, name, Some(&key.id))?;
        (self.owner_key_visible(inv)? || (id_ok && rec.is_none())).or_bail(KEY_VISIBILITY)?;
        self.save_retirement(name, &key.id)?;
        let ack = if let Some(rec) = rec {
            key.verify_record(rec)?;
            let revoked = self.boat.revoke_key(sb, &key.id);
            let gone = !self.boat.has_key(sb, name, Some(&key.id))?;
            ensure!(gone, "old key still present; {RETIRE_HINT}");
            revoked.is_ok()
        } else {
            false
        };
        self.boat
            .verify_key_retired(sb, key, ack)
            .context(RETIRE_HINT)
    }
}
