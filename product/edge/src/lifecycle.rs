use crate::{
    backup::pin,
    boat::{Machine, TTL_SECONDS},
    transport::{Io, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cell::Cell;
use wasm_bindgen::prelude::*;

const RUNTIME_START_MS: i64 = 300_000;
const COLD_WAKE_MS: i64 = RUNTIME_START_MS + 120_000;

#[derive(Default, Serialize, Deserialize)]
enum Phase {
    #[default]
    Awake,
    Stopping {
        visits: u64,
        wake_at: Option<i64>,
        issued: i64,
    },
    Asleep {
        visits: u64,
        wake_at: Option<i64>,
    },
    Resuming {
        stopped_at: i64,
        #[serde(default)]
        attempted_at: i64,
        #[serde(default)]
        observed_at: Option<i64>,
    },
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    phase: Phase,
    #[serde(default)]
    lease: Option<String>,
    waiting_since: Option<i64>,
    last_start: Option<i64>,
    #[serde(default)]
    start_pending: bool,
}

impl State {
    fn save(&self, io: &Io) -> Result<()> {
        io.write(
            "state",
            &serde_json::to_string(self).map_err(|_| JsValue::NULL)?,
        )
    }

    fn load(io: &Io) -> Result<Self> {
        io.read("state")?.map_or(Ok(Self::default()), |text| {
            serde_json::from_str(&text).map_err(|_| JsValue::NULL)
        })
    }

    fn sleep_plan(&self) -> Option<(u64, Option<i64>)> {
        match self.phase {
            Phase::Stopping {
                visits, wake_at, ..
            }
            | Phase::Asleep { visits, wake_at } => Some((visits, wake_at)),
            _ => None,
        }
    }

    async fn release(&mut self, io: &Io) -> Result<()> {
        if let Some(lease) = &self.lease {
            io.thaw(lease).await?;
            self.lease = None;
            self.save(io)?;
        }
        Ok(())
    }

    async fn prepare(
        &self,
        io: &Io,
        lease: &str,
        expires: i64,
        alarm: i64,
        visits: u64,
    ) -> Result<()> {
        io.backup(lease, expires).await?;
        if !matches!(io.machine(expires-20_000).await?,Machine::Ready{expires:ttl} if ttl>expires) {
            return Err(JsValue::NULL);
        }
        io.arm(alarm as f64).await?;
        io.frozen(lease).await?;
        let actual = io.alarm_time().await?.as_f64();
        let current = Self::load(io)?;
        if !matches!(current.phase, Phase::Awake)
            || actual != Some(alarm as f64)
            || !can_stop(io.ms(), expires, alarm)
            || visits != counter(io, "visits")?
            || paused(io)?
            || current.lease.as_deref() != Some(lease)
        {
            return Err(JsValue::NULL);
        }
        Ok(())
    }

    async fn suspend(&mut self, io: &Io, visits: u64, until: i64) -> Result<()> {
        let start = io.ms();
        let omb_home::SleepDecision::Consent { next_due_at } = io.sleep(until).await? else {
            return Ok(());
        };
        let wake_at = next_due_at.map(|t| t as i64 - COLD_WAKE_MS);
        let alarm = wake_at.unwrap_or(start + 86_400_000);
        let expires = start + 85_000;
        if !can_stop(io.ms(), expires, alarm) || visits != counter(io, "visits")? || paused(io)? {
            return Ok(());
        }
        let lease = io.nonce();
        self.lease = Some(lease.clone());
        self.save(io)?;
        if self
            .prepare(io, &lease, expires, alarm, visits)
            .await
            .is_err()
        {
            let thaw = self.release(io).await;
            io.arm((io.ms() + 60_000) as f64).await?;
            return thaw;
        }
        self.phase = Phase::Stopping {
            visits,
            wake_at,
            issued: io.ms(),
        };
        self.save(io)?;
        increment(io, "stopRequests")?;
        let _ = io.boat("POST", "/stop", None, io.ms() + 6000).await;
        io.arm((io.ms() + 5000) as f64).await?;
        Ok(())
    }

    async fn check(&mut self, io: &Io, until: i64, visit: bool) -> Result<bool> {
        let visits = counter(io, "visits")?;
        let expiry = match io.machine(until).await? {
            Machine::Off { stopped_at } => {
                if let Some((before, wake_at)) = self.sleep_plan() {
                    if before == visits && wake_at.is_none_or(|t| t > io.ms()) {
                        self.phase = Phase::Asleep { visits, wake_at };
                        self.waiting_since = None;
                        self.save(io)?;
                        io.arm(wake_at.unwrap_or(io.ms() + 86_400_000) as f64)
                            .await?;
                        return Ok(false);
                    }
                } else if !visit && !matches!(self.phase, Phase::Resuming { .. }) {
                    return Ok(false);
                }
                if let Phase::Resuming {
                    stopped_at: previous,
                    attempted_at,
                    ref mut observed_at,
                } = self.phase
                {
                    if stopped_at < previous {
                        return Err(JsValue::NULL);
                    }
                    if stopped_at == previous {
                        if io.ms() - attempted_at < 90_000 {
                            return Ok(false);
                        }
                        let observed = *observed_at.get_or_insert(io.ms());
                        self.save(io)?;
                        if io.ms() - observed < 5000 {
                            return Ok(false);
                        }
                    }
                }
                io.capacity(true, until).await?;
                if io.ms() + 1000 >= until || paused(io)? {
                    return Err(JsValue::NULL);
                }
                self.last_start = None;
                self.start_pending = false;
                self.phase = Phase::Resuming {
                    stopped_at,
                    attempted_at: io.ms(),
                    observed_at: None,
                };
                self.save(io)?;
                increment(io, "resumeRequests")?;
                let r = io
                    .boat(
                        "POST",
                        "/resume",
                        Some(json!({"ttlSeconds":TTL_SECONDS})),
                        until,
                    )
                    .await?;
                if r.status == 202 {
                    increment(io, "resumeAccepted")?;
                }
                if matches!(r.status, 400 | 401 | 402 | 403 | 404 | 429) {
                    self.phase = Phase::Resuming {
                        stopped_at,
                        attempted_at: 0,
                        observed_at: Some(0),
                    };
                    self.save(io)?;
                    return Err(JsValue::NULL);
                }
                return Ok(false);
            }
            Machine::Starting | Machine::Stopping => return Ok(false),
            Machine::Ready { expires } => expires,
        };
        if matches!(self.phase,Phase::Stopping{issued,..} if io.ms()-issued<90_000) {
            return Ok(false);
        }
        if paused(io)? {
            return Err(JsValue::NULL);
        }
        if expiry < io.ms() + 420_000 {
            io.capacity(false, until).await?;
            if paused(io)? {
                return Err(JsValue::NULL);
            }
            let _ = io
                .boat(
                    "PATCH",
                    "",
                    Some(json!({"ttlSeconds":TTL_SECONDS,"extendOnly":true})),
                    until,
                )
                .await;
            if !matches!(io.machine(until).await?,Machine::Ready{expires} if expires>=io.ms()+780_000)
            {
                return Err(JsValue::NULL);
            }
        }
        if self.release(io).await.is_ok() && io.healthy(until).await {
            let power = io.power(until).await?;
            let active = matches!(self.phase, Phase::Awake);
            self.phase = Phase::Awake;
            self.waiting_since = None;
            self.last_start = None;
            self.start_pending = false;
            self.save(io)?;
            if active
                && !visit
                && power.idle
                && !power.sleeping
                && visits == counter(io, "visits")?
                && !paused(io)?
                && io.ms() < until
                && io.archive_budget(1)?.is_some()
            {
                self.suspend(io, visits, until).await?;
                return Ok(false);
            }
            return Ok(true);
        }
        let retry_after = if self.start_pending {
            RUNTIME_START_MS
        } else {
            60_000
        };
        if !paused(io)? && self.last_start.is_none_or(|t| io.ms() - t >= retry_after) {
            self.last_start = Some(io.ms());
            self.start_pending = true;
            self.save(io)?;
            io.sync().await?;
            let reply = io
                .boat(
                    "POST",
                    "/commands",
                    Some(json!({"command":"/home/user/omb/bin/omb-runtime start","detached":true})),
                    until,
                )
                .await;
            if reply.is_ok_and(|r| matches!(r.status, 400 | 401 | 402 | 403 | 404 | 409 | 429)) {
                self.start_pending = false;
                self.save(io)?;
            }
        }
        Ok(false)
    }
}

async fn reconcile(io: &Io, visit: bool) -> Result<bool> {
    let mut state = State::load(io)?;
    let now = io.ms();
    if let Phase::Asleep { visits, wake_at } = state.phase
        && visits == counter(io, "visits")?
        && wake_at.is_none_or(|t| t > now)
    {
        io.arm(wake_at.unwrap_or(now + 86_400_000) as f64).await?;
        return Ok(false);
    }
    let since = *state.waiting_since.get_or_insert(now);
    let expired = !(since..since + COLD_WAKE_MS).contains(&now);
    if expired && visit {
        state.waiting_since = Some(now);
    }
    state.save(io)?;
    io.arm((now + 60_000) as f64).await?;
    if expired && visit {
        return Err(JsValue::NULL);
    }
    let until = if expired {
        now + 15_000
    } else {
        (now + 15_000).min(since + COLD_WAKE_MS)
    };
    let ready = state.check(io, until, visit).await?;
    if !ready && (matches!(state.phase, Phase::Asleep { .. }) || state.waiting_since.is_none()) {
        return Ok(false);
    }
    if io.ms() >= until || io.ms() < now {
        return Err(JsValue::NULL);
    }
    if !ready && !expired {
        io.arm((io.ms() + 5_000) as f64).await?;
    }
    Ok(ready)
}

#[wasm_bindgen]
#[derive(Default)]
pub struct Controller {
    busy: Cell<bool>,
    ready_until: Cell<i64>,
}

#[wasm_bindgen]
impl Controller {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn cycle(&self, io: Io, visit: bool) -> Result<bool> {
        if !crate::http::configured(&io) || paused(&io)? {
            return Err(JsValue::NULL);
        }
        let id = io.setting("BOAT_MACHINE_ID");
        match io.read("machine")? {
            Some(saved) if saved != id => return Err(JsValue::NULL),
            None if visit => io.write("machine", &id)?,
            None => return Ok(false),
            _ => (),
        }
        if visit {
            increment(&io, "visits")?;
            for _ in 0..40 {
                if !self.busy.get() {
                    break;
                }
                io.delay(50).await;
            }
            if !self.busy.get() && (1..=10_000).contains(&(self.ready_until.get() - io.ms())) {
                return Ok(true);
            }
        }
        if paused(&io)? || self.busy.replace(true) {
            return Ok(false);
        }
        self.ready_until.set(0);
        let result = reconcile(&io, visit).await;
        self.busy.set(false);
        if paused(&io)? {
            return Err(JsValue::NULL);
        }
        if matches!(result, Ok(true)) {
            self.ready_until.set(io.ms() + 10_000);
        }
        result
    }

    pub fn pause(&self, io: &Io) -> Result<bool> {
        io.write("paused", "yes")?;
        self.ready_until.set(0);
        Ok(!self.busy.get())
    }

    pub async fn activate(&self, io: &Io, body: &str) -> Result<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Activation {
            generation: u64,
            sha256: String,
            boat_machine_id: String,
        }
        let request: Activation = serde_json::from_str(body).map_err(|_| JsValue::NULL)?;
        let head = pin(io, "head")?.ok_or(JsValue::NULL)?;
        let id = io.setting("BOAT_MACHINE_ID");
        if !paused(io)?
            || self.busy.get()
            || request.boat_machine_id != id
            || head.generation != request.generation
            || head.sha256 != request.sha256
        {
            return Err(JsValue::NULL);
        }
        io.arm((io.ms() + 1000) as f64).await?;
        if io.read("machine")?.as_ref() != Some(&id) {
            State::default().save(io)?;
            io.write("machine", &id)?;
        }
        io.write("paused", "no")?;
        Ok(json!({"paused":false,"boatMachineId":id}).to_string())
    }

    pub fn status(&self, io: &Io) -> Result<String> {
        Ok(json!({
            "resumeRequests":counter(io,"resumeRequests")?,
            "resumeAccepted":counter(io,"resumeAccepted")?,
            "stopRequests":counter(io,"stopRequests")?,
            "paused":paused(io)?, "generation":pin(io,"head")?.map_or(0,|p|p.generation),
            "wakeAt":State::load(io)?.sleep_plan().and_then(|(_,at)|at)
        })
        .to_string())
    }
}

fn counter(io: &Io, key: &str) -> Result<u64> {
    io.read(key)?
        .map_or(Ok(0), |n| n.parse().map_err(|_| JsValue::NULL))
}

fn increment(io: &Io, key: &str) -> Result<()> {
    io.write(
        key,
        &counter(io, key)?
            .checked_add(1)
            .ok_or(JsValue::NULL)?
            .to_string(),
    )
}

fn paused(io: &Io) -> Result<bool> {
    Ok(io.read("paused")?.is_some_and(|v| v != "no"))
}

fn can_stop(now: i64, expires: i64, alarm: i64) -> bool {
    (expires - 85_000..expires - 15_000).contains(&now) && alarm > expires + 30_000
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lost_lease_close_deadline_or_clock_reversal_refuses_stop() {
        assert!(can_stop(10_000, 95_000, 300_000));
        assert!(!can_stop(9_000, 95_000, 300_000));
        assert!(!can_stop(80_000, 95_000, 300_000));
        assert!(!can_stop(10_000, 95_000, 120_000));
    }
}
