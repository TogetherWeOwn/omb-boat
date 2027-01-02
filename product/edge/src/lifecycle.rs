use crate::{
    backup::pin,
    boat::{Machine, TTL_SECONDS},
    external_wake::Attempt,
    ledger,
    prefs::PowerPrefs,
    transport::{Io, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cell::Cell;
use wasm_bindgen::prelude::*;

const BROWSER_QUIESCED: &str = "browserStreamQuiesced";
const LIMIT_RESET_FENCE_KEY: &str = "limitResetFence";
const LIMIT_RESET_NEXT_KEY: &str = "limitResetNext";
const RUNTIME_START_MS: i64 = 300_000;
const COLD_WAKE_MS: i64 = RUNTIME_START_MS + 120_000;
// Stock Home's desktop poll holds the runtime's read guard for up to 20 s.
const BACKGROUND_DRAIN_MS: i64 = 23_000;
const LIMIT_RESET_POLL_MS: i64 = 300_000;
const LIMIT_RESET_FENCE_MS: i64 = 90_000;

#[derive(Clone, Copy, PartialEq)]
enum Trigger {
    Scheduled,
    Poll,
    Visit,
    External,
}

enum Progress {
    Waiting,
    Started,
    Ready,
}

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

    async fn suspend(
        &mut self,
        io: &Io,
        visits: u64,
        until: i64,
        cancelled_streams: bool,
    ) -> Result<()> {
        let start = io.ms();
        let mut decision = io.sleep(until).await?;
        if cancelled_streams {
            // Cancellation can reach the runtime's read guard just after
            // the first negotiation arrives. Retry that proxy refusal only.
            for delay in [100, 250, 500, 1000] {
                if decision.is_some() {
                    break;
                }
                io.delay(delay).await;
                if io.ms() + 3000 >= until || visits != counter(io, "visits")? || paused(io)? {
                    return Ok(());
                }
                decision = io.sleep(until).await?;
            }
            if decision.is_none() {
                return Ok(());
            }
        }
        let omb_home::SleepDecision::Consent { next_due_at } = decision.ok_or(JsValue::NULL)?
        else {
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
        ledger::observe(io, false)?;
        clear_deadline(io, LIMIT_RESET_FENCE_KEY)?;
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

    fn confirm_quick_resume(&self, io: &Io, expires: i64) -> Result<()> {
        if !matches!(self.phase, Phase::Resuming { .. })
            || expires <= io.ms()
            || counter(io, "lastResumeHttpStatus")? != 200
        {
            return Ok(());
        }
        let request = counter(io, "resumeRequests")?;
        if request > counter(io, "lastConfirmedQuickResume")? {
            let accepted = counter(io, "resumeAccepted")?
                .checked_add(1)
                .ok_or(JsValue::NULL)?;
            io.confirm_resume(&request.to_string(), &accepted.to_string())?;
        }
        Ok(())
    }

    async fn check(
        &mut self,
        io: &Io,
        until: i64,
        trigger: Trigger,
        controller: &Controller,
    ) -> Result<Progress> {
        let visits = counter(io, "visits")?;
        let expiry = match io.machine(until).await? {
            Machine::Off { stopped_at } => {
                ledger::observe(io, false)?;
                // A poll can finish a wake, never request another provider start.
                if trigger == Trigger::Poll {
                    return Ok(Progress::Waiting);
                }
                if trigger != Trigger::External {
                    if let Some((before, wake_at)) = self.sleep_plan() {
                        if before == visits && wake_at.is_none_or(|t| t > io.ms()) {
                            self.phase = Phase::Asleep { visits, wake_at };
                            self.waiting_since = None;
                            self.save(io)?;
                            io.arm(wake_at.unwrap_or(io.ms() + 86_400_000) as f64)
                                .await?;
                            return Ok(Progress::Waiting);
                        }
                    } else if trigger == Trigger::Scheduled
                        && !matches!(self.phase, Phase::Resuming { .. })
                    {
                        return Ok(Progress::Waiting);
                    }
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
                        let wait = if io.ms() - attempted_at < 90_000 {
                            true
                        } else {
                            let observed = *observed_at.get_or_insert(io.ms());
                            self.save(io)?;
                            io.ms() - observed < 5000
                        };
                        if wait {
                            if trigger == Trigger::External
                                && !matches!(counter(io, "lastResumeHttpStatus")?, 200 | 202)
                            {
                                return Err(JsValue::NULL);
                            }
                            return Ok(Progress::Waiting);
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
                io.write("lastResumeHttpStatus", "0")?;
                increment(io, "resumeRequests")?;
                let r = io
                    .boat(
                        "POST",
                        "/resume",
                        Some(json!({"ttlSeconds":TTL_SECONDS})),
                        until,
                    )
                    .await?;
                io.write("lastResumeHttpStatus", &r.status.to_string())?;
                if r.status == 202 {
                    increment(io, "resumeAccepted")?;
                } else if r.status == 200
                    && let Ok(Machine::Ready { expires }) = io.machine(until).await
                {
                    self.confirm_quick_resume(io, expires)?;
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
                return match r.status {
                    200 | 202 => Ok(Progress::Started),
                    _ if trigger == Trigger::External => Err(JsValue::NULL),
                    _ => Ok(Progress::Waiting),
                };
            }
            Machine::Stopping => {
                ledger::observe(io, false)?;
                return if trigger == Trigger::External {
                    Err(JsValue::NULL)
                } else {
                    Ok(Progress::Waiting)
                };
            }
            Machine::Starting => return Ok(Progress::Waiting),
            Machine::Ready { expires } => {
                self.confirm_quick_resume(io, expires)?;
                expires
            }
        };
        if matches!(self.phase,Phase::Stopping{issued,..} if io.ms()-issued<90_000) {
            return if trigger == Trigger::External {
                Err(JsValue::NULL)
            } else {
                Ok(Progress::Waiting)
            };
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
            let prefs = PowerPrefs::reconcile(io)?;
            let power = io.power_with(prefs, until).await?;
            if paused(io)? || (trigger == Trigger::Poll && power.sleeping) {
                return Ok(Progress::Waiting);
            }
            ledger::observe(io, true)?;
            let active = matches!(self.phase, Phase::Awake);
            self.phase = Phase::Awake;
            self.waiting_since = None;
            self.last_start = None;
            self.start_pending = false;
            self.save(io)?;
            if !active {
                controller.last_human_activity_at.set(io.ms());
                clear_deadline(io, LIMIT_RESET_NEXT_KEY)?;
                clear_deadline(io, LIMIT_RESET_FENCE_KEY)?;
            }
            if !active
                || trigger != Trigger::Scheduled
                || power.sleeping
                || visits != counter(io, "visits")?
                || paused(io)?
                || io.ms() >= until
                || !prefs.allows_sleep()
                || prefs != PowerPrefs::load(io)?
            {
                return Ok(Progress::Ready);
            }
            if !controller.limit_resets_in_flight.get()
                && let Some(fence) =
                    reconcile_deadline(io, LIMIT_RESET_FENCE_KEY, LIMIT_RESET_FENCE_MS)?
            {
                io.arm(fence as f64).await?;
                return Ok(Progress::Ready);
            }
            // Stock Home counts open previews as maintenance and reconnects as
            // activity. Give its two-minute work window time to clear, then
            // require fresh signed power and native consent as usual.
            if !power.idle
                && io.ms() - controller.last_human_activity_at.get() >= prefs.idle_ms()
                && !power
                    .busy
                    .iter()
                    .any(|code| crate::reports::ACTIVE_WORK.contains(&code.as_str()))
                && io.abort_browser_streams()
            {
                io.write(BROWSER_QUIESCED, "yes")?;
                io.arm((io.ms() + 130_000) as f64).await?;
                return Ok(Progress::Ready);
            }
            let background = controller.background.get() != 0;
            if (power.idle || (background && power.busy == ["maintenance"]))
                && io.archive_budget(1)?.is_some()
            {
                controller.draining.set(true);
                let cancelled_sync = io.abort_link_sync();
                let cancelled_events = io.abort_event_streams();
                if background {
                    if !controller.drain_background(io, visits, until).await? {
                        return Ok(Progress::Ready);
                    }
                    let fresh = io.power(until).await?;
                    if !fresh.idle
                        || fresh.sleeping
                        || visits != counter(io, "visits")?
                        || paused(io)?
                        || io.ms() >= until
                    {
                        return Ok(Progress::Ready);
                    }
                }
                // Recheck the independent fence key unconditionally right before
                // sleep negotiation so an interrupted refresh during health,
                // power or drain I/O can never be overwritten or bypassed.
                if let Some(fence) =
                    reconcile_deadline(io, LIMIT_RESET_FENCE_KEY, LIMIT_RESET_FENCE_MS)?
                {
                    io.arm(fence as f64).await?;
                    return Ok(Progress::Ready);
                }
                self.suspend(io, visits, until, cancelled_sync || cancelled_events)
                    .await?;
                return Ok(Progress::Waiting);
            }
            return Ok(Progress::Ready);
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
            if paused(io)? {
                self.start_pending = false;
                self.last_start = None;
                self.save(io)?;
                return Err(JsValue::NULL);
            }
            let reply = io
                .boat(
                    "POST",
                    "/commands",
                    Some(json!({"command":"/home/user/omb/bin/omb-runtime start","detached":true})),
                    until,
                )
                .await;
            if reply
                .as_ref()
                .is_ok_and(|r| matches!(r.status, 400 | 401 | 402 | 403 | 404 | 409 | 429))
            {
                self.start_pending = false;
                self.save(io)?;
            }
            if trigger == Trigger::External {
                return if (200..300).contains(&reply?.status) {
                    Ok(Progress::Started)
                } else {
                    Err(JsValue::NULL)
                };
            }
        } else if trigger == Trigger::External {
            // Do not acknowledge an unhealthy Home when a recent start attempt
            // throttled dispatch and readiness is still unconfirmed.
            return Err(JsValue::NULL);
        }
        Ok(Progress::Waiting)
    }
}

async fn reconcile(io: &Io, trigger: Trigger, controller: &Controller) -> Result<Progress> {
    let mut state = State::load(io)?;
    let now = io.ms();
    if trigger != Trigger::External
        && let Phase::Asleep { visits, wake_at } = state.phase
        && visits == counter(io, "visits")?
        && wake_at.is_none_or(|t| t > now)
    {
        io.arm(wake_at.unwrap_or(now + 86_400_000) as f64).await?;
        return Ok(Progress::Waiting);
    }
    let since = *state.waiting_since.get_or_insert(now);
    let expired = !(since..since + COLD_WAKE_MS).contains(&now);
    if expired && trigger == Trigger::Poll {
        return Ok(Progress::Waiting);
    }
    if expired && trigger != Trigger::Scheduled {
        state.waiting_since = Some(now);
    }
    // A waiting page already has a durable wake and a retry alarm. Leave that
    // alarm in place while polling so the scheduled retry can still run.
    if trigger != Trigger::Poll {
        state.save(io)?;
        io.arm((now + 60_000) as f64).await?;
    }
    if expired && trigger == Trigger::Visit {
        return Err(JsValue::NULL);
    }
    let until = if expired {
        now + 15_000
    } else {
        (now + 15_000).min(since + COLD_WAKE_MS)
    };
    let until = if trigger == Trigger::Scheduled && controller.background.get() != 0 {
        until + BACKGROUND_DRAIN_MS
    } else {
        until
    };
    let progress = state.check(io, until, trigger, controller).await?;
    let ready = matches!(progress, Progress::Ready);
    if !ready && (matches!(state.phase, Phase::Asleep { .. }) || state.waiting_since.is_none()) {
        return Ok(progress);
    }
    if io.ms() >= until || io.ms() < now {
        return Err(JsValue::NULL);
    }
    if trigger == Trigger::Poll && ready {
        io.arm((io.ms() + 60_000) as f64).await?;
    } else if !ready
        && !expired
        && (trigger != Trigger::Poll || io.alarm_time().await?.as_f64().is_none())
    {
        io.arm((io.ms() + 5_000) as f64).await?;
    }
    Ok(progress)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Activation<PauseId = String> {
    generation: u64,
    sha256: String,
    boat_machine_id: String,
    bytes: Option<usize>,
    pause_id: PauseId,
}

impl Activation {
    fn validate(&self, io: &Io) -> Result<()> {
        let head = pin(io, "head")?.ok_or(JsValue::NULL)?;
        if !valid_pause_id(&self.pause_id)
            || self.boat_machine_id != io.setting("BOAT_MACHINE_ID")
            || io
                .read(&format!("retired/{}", self.boat_machine_id))?
                .is_some()
            || head.generation != self.generation
            || head.sha256 != self.sha256
            || self.bytes.is_some_and(|bytes| bytes != head.bytes)
            || io.read("head")? != io.read(&format!("pin/{}", self.generation))?
        {
            return Err(JsValue::NULL);
        }
        Ok(())
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct Controller {
    busy: Cell<bool>,
    draining: Cell<bool>,
    ready_until: Cell<i64>,
    background: Cell<u32>,
    last_human_activity_at: Cell<i64>,
    limit_resets_in_flight: Cell<bool>,
}

#[wasm_bindgen]
impl Controller {
    #[wasm_bindgen(constructor)]
    pub fn new(io: &Io) -> Self {
        Self {
            last_human_activity_at: Cell::new(io.ms()),
            ..Self::default()
        }
    }

    pub fn human_activity(&self, io: &Io) -> Result<()> {
        self.last_human_activity_at.set(io.ms());
        // Keep the reconnect gate across object eviction, without writing on every visit.
        if io.read(BROWSER_QUIESCED)?.as_deref() == Some("yes") {
            io.write(BROWSER_QUIESCED, "no")?;
        }
        Ok(())
    }

    pub fn stream_available(&self, io: &Io, browser: bool) -> Result<bool> {
        Ok(self.owner_phase(io, &State::load(io)?)? == "awake"
            && io.read("machine")?.as_deref() == Some(&io.setting("BOAT_MACHINE_ID"))
            && (!browser || io.read(BROWSER_QUIESCED)?.as_deref() != Some("yes")))
    }

    pub async fn cycle(&self, io: Io, visit: bool) -> Result<bool> {
        if !crate::http::configured(&io) {
            return Err(JsValue::NULL);
        }
        if let Some(marker) = io.read("paused")?
            && marker != "no"
        {
            return if !visit && valid_pause_id(&marker) {
                Ok(false)
            } else {
                Err(JsValue::NULL)
            };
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
        let trigger = if visit {
            Trigger::Visit
        } else {
            Trigger::Scheduled
        };
        if paused(&io)? || self.busy.get() {
            return Ok(false);
        }
        let result = self.run_cycle(&io, trigger).await;
        if paused(&io)? {
            return Err(JsValue::NULL);
        }
        let ready = matches!(result?, Progress::Ready);
        if ready {
            self.ready_until.set(io.ms() + 10_000);
        }
        Ok(ready)
    }

    pub async fn external_wake(&self, io: Io, timestamp: &str) -> Result<u16> {
        let signed_at = timestamp.parse().map_err(|_| JsValue::NULL)?;
        // Let an active cycle finish before interpreting its state or opening
        // a new attempt. A busy controller is a temporary refusal.
        for _ in 0..40 {
            if paused(&io)? {
                return Ok(409);
            }
            if !self.busy.get() {
                break;
            }
            io.delay(50).await;
        }
        if paused(&io)? || io.read("machine")?.as_deref() != Some(&io.setting("BOAT_MACHINE_ID")) {
            return Ok(409);
        }
        if self.busy.get() {
            return Ok(503);
        }
        let attempt = Attempt::new(&io, signed_at);
        if let Some(status) = Attempt::load(&io)?.and_then(|last| last.coalesce(&attempt)) {
            return Ok(status);
        }
        // Persist the attempt before any provider I/O so an interrupted
        // request or object restart still preserves the cooldown.
        attempt.save(&io)?;
        let result = self.run_cycle(&io, Trigger::External).await;
        if paused(&io)? {
            return Ok(409);
        }
        match result {
            Ok(progress) => {
                attempt.accept(&io)?;
                Ok(if matches!(progress, Progress::Started) {
                    202
                } else {
                    200
                })
            }
            Err(_) => {
                io.external_wake_failed();
                Ok(503)
            }
        }
    }

    pub fn background_available(&self, io: &Io, quiet_read: bool) -> Result<bool> {
        if paused(io)? || io.read("machine")?.as_deref() != Some(&io.setting("BOAT_MACHINE_ID")) {
            return Ok(false);
        }
        let state = State::load(io)?;
        let awake =
            matches!(state.phase, Phase::Awake) && state.lease.is_none() && !state.start_pending;
        if awake && quiet_read && self.busy.get() {
            return Err(JsValue::NULL);
        }
        Ok(awake)
    }

    pub fn begin_page_read(&self, io: &Io) -> Result<bool> {
        // Home checks the capability itself. A candidate may reach a ready
        // runtime, without reconciling Boat or counting an owner visit.
        if self.busy.get() || self.draining.get() || !self.background_available(io, false)? {
            return Ok(false);
        }
        self.background.set(self.background.get() + 1);
        Ok(true)
    }

    pub async fn begin_mcp_callback(&self, io: &Io) -> Result<bool> {
        // Wait briefly if a scheduled cycle is checking power while Home is
        // already awake, without ever waking a sleeping Home or calling Boat.
        for _ in 0..40 {
            if self.draining.get() || !self.background_available(io, false)? {
                return Ok(false);
            }
            if !self.busy.get() {
                self.background.set(self.background.get() + 1);
                return Ok(true);
            }
            io.delay(50).await;
        }
        if self.busy.get() || self.draining.get() || !self.background_available(io, false)? {
            return Ok(false);
        }
        self.background.set(self.background.get() + 1);
        Ok(true)
    }

    pub async fn begin_background(&self, io: &Io, path: &str, quiet_read: bool) -> Result<bool> {
        if path.ends_with("/lease") || path.ends_with("/result") {
            let until = io.ms() + 2000;
            while self.draining.get()
                && self.background_available(io, quiet_read)?
                && io.ms() < until
            {
                io.delay(50).await;
            }
        }
        if self.draining.get() || !self.background_available(io, quiet_read)? {
            return Ok(false);
        }
        // A persisted Awake can outlive a provider stop. This read-only
        // check never extends a lease, starts Home, or touches visits.
        let until = io.ms() + 3000;
        let machine = io
            .machine(until)
            .await
            .map_err(|_| JsValue::from_str("provider"))?;
        if !matches!(machine, Machine::Ready { expires } if expires > io.ms())
            || self.draining.get()
            || !self.background_available(io, quiet_read)?
            || io
                .power(until)
                .await
                .map_err(|_| JsValue::from_str("power"))?
                .sleeping
            || self.draining.get()
            || !self.background_available(io, quiet_read)?
        {
            return Ok(false);
        }
        self.background.set(self.background.get() + 1);
        Ok(true)
    }

    pub fn link_available(&self, io: &Io) -> Result<bool> {
        Ok(!self.draining.get() && self.background_available(io, false)?)
    }

    pub async fn begin_link_sync(&self, io: Io, path: &str) -> Result<bool> {
        let ready = self.begin_background(&io, path, true).await?;
        if ready {
            // Like stock Home, the edge never waits out standing exchanges.
            self.end_background();
        }
        Ok(ready)
    }

    pub fn end_background(&self) {
        self.background.set(self.background.get() - 1);
    }

    pub async fn begin_limit_resets(&self, io: &Io) -> Result<String> {
        if self.draining.get() || !self.background_available(io, true)? {
            return Ok("asleep".into());
        }
        let now = io.ms();
        if self.limit_resets_in_flight.get()
            || active_deadline(
                read_deadline(io, LIMIT_RESET_FENCE_KEY)?,
                now,
                LIMIT_RESET_FENCE_MS,
            )
            .is_some()
            || reconcile_deadline(io, LIMIT_RESET_NEXT_KEY, LIMIT_RESET_POLL_MS)?.is_some()
        {
            return Ok("unconfirmed".into());
        }
        // Reserve admission before async Boat and Home checks so concurrent
        // polls do not amplify provider or Home power traffic.
        let mut slot = FlagGuard::acquire(&self.limit_resets_in_flight);
        let until = now + 3000;
        let machine = io
            .machine(until)
            .await
            .map_err(|_| JsValue::from_str("provider"))?;
        if !matches!(machine, Machine::Ready { expires } if expires > io.ms())
            || self.draining.get()
            || !self.background_available(io, true)?
        {
            return Ok("asleep".into());
        }
        let power = io
            .power(until)
            .await
            .map_err(|_| JsValue::from_str("power"))?;
        if power.sleeping || self.draining.get() || !self.background_available(io, true)? {
            return Ok("asleep".into());
        }
        let now = io.ms();
        if power.idle
            || active_deadline(
                read_deadline(io, LIMIT_RESET_FENCE_KEY)?,
                now,
                LIMIT_RESET_FENCE_MS,
            )
            .is_some()
            || reconcile_deadline(io, LIMIT_RESET_NEXT_KEY, LIMIT_RESET_POLL_MS)?.is_some()
        {
            return Ok("unconfirmed".into());
        }
        // Persist the bounded five-minute cooldown and a write-ahead 90-second
        // sleep fence at admission so restarts, clock rollbacks, errors, or a
        // mid-flight object eviction before cleanup cannot race sleep consent.
        io.write(
            LIMIT_RESET_NEXT_KEY,
            &(now.saturating_add(LIMIT_RESET_POLL_MS)).to_string(),
        )?;
        io.write(
            LIMIT_RESET_FENCE_KEY,
            &(now.saturating_add(LIMIT_RESET_FENCE_MS)).to_string(),
        )?;
        slot.defuse();
        self.background.set(self.background.get() + 1);
        Ok("ready".into())
    }

    pub fn finish_limit_resets(&self, io: &Io, completed: bool) -> Result<()> {
        self.limit_resets_in_flight.set(false);
        self.background.set(self.background.get().saturating_sub(1));
        if completed {
            return clear_deadline(io, LIMIT_RESET_FENCE_KEY);
        }
        if !paused(io)? && matches!(State::load(io)?.phase, Phase::Awake) {
            io.write(
                LIMIT_RESET_FENCE_KEY,
                &(io.ms().saturating_add(LIMIT_RESET_FENCE_MS)).to_string(),
            )?;
        }
        Ok(())
    }

    pub fn pause(&self, io: &Io) -> Result<Option<String>> {
        self.ready_until.set(0);
        io.abort_link_sync();
        io.abort_event_streams();
        io.abort_browser_streams();
        ledger::observe(io, false)?;
        if self.busy.get() || self.background.get() != 0 {
            io.write("paused", "draining")?;
            return Ok(None);
        }
        let pause_id = io.nonce();
        io.write("paused", &pause_id)?;
        Ok(Some(pause_id))
    }

    pub async fn activate(&self, io: &Io, body: &str) -> Result<String> {
        if !body.trim_start().starts_with('{') {
            return Err(JsValue::NULL);
        }
        let request: Activation = serde_json::from_str(body).map_err(|_| JsValue::NULL)?;
        request.validate(io)?;
        let id = &request.boat_machine_id;
        let previous = io.read("machine")?.ok_or(JsValue::NULL)?;
        let pause = io.read("paused")?.ok_or(JsValue::NULL)?;
        if self.busy.get() {
            return Err(JsValue::NULL);
        }
        let receipt = serde_json::to_string(&request).map_err(|_| JsValue::NULL)?;
        let last = io.read("activation")?;
        let reply = json!({"paused":false,"boatMachineId":id}).to_string();
        if pause == "no" {
            return if previous == *id && last.as_ref() == Some(&receipt) {
                Ok(reply)
            } else {
                Err(JsValue::NULL)
            };
        }
        if request.pause_id != pause {
            return Err(JsValue::NULL);
        }
        self.busy.set(true);
        let armed = io.arm((io.ms() + 1000) as f64).await;
        self.busy.set(false);
        armed?;
        request.validate(io)?;
        if io.read("paused")?.as_ref() != Some(&pause)
            || io.read("machine")?.as_ref() != Some(&previous)
            || io.read("activation")? != last
        {
            return Err(JsValue::NULL);
        }
        let initial = serde_json::to_string(&State::default()).map_err(|_| JsValue::NULL)?;
        ledger::observe(io, false)?;
        if previous != *id {
            clear_deadline(io, LIMIT_RESET_NEXT_KEY)?;
            clear_deadline(io, LIMIT_RESET_FENCE_KEY)?;
        }
        io.commit_activation(&previous, id, &receipt, &initial)?;
        Ok(reply)
    }

    pub fn status(&self, io: &Io) -> Result<String> {
        self.report(io, false)
    }

    pub async fn manual_wake(&self, io: Io) -> Result<u16> {
        if paused(&io)? {
            return Ok(409);
        }
        self.human_activity(&io)?;
        Ok(if self.cycle(io, true).await? {
            200
        } else {
            202
        })
    }

    pub async fn readiness(&self, io: Io) -> Result<String> {
        let state = State::load(&io)?;
        let phase = self.owner_phase(&io, &state)?;
        let mut ready = false;
        if !self.busy.get()
            && !paused(&io)?
            && io.read("machine")?.as_deref() == Some(&io.setting("BOAT_MACHINE_ID"))
        {
            if phase == "starting" && state.waiting_since.is_some() {
                ready = matches!(self.run_cycle(&io, Trigger::Poll).await?, Progress::Ready);
                if ready && !paused(&io)? {
                    self.ready_until.set(io.ms() + 10_000);
                }
            } else if phase == "awake" {
                // A stale tab must not postpone the idle alarm or extend Boat.
                ready = (1..=10_000).contains(&(self.ready_until.get() - io.ms()));
                if !ready && self.begin_background(&io, "/_omb/ready", true).await? {
                    ready = io.healthy(io.ms() + 3000).await;
                    self.end_background();
                }
            }
        }
        let phase = self.owner_phase(&io, &State::load(&io)?)?;
        Ok(json!({"ready":ready && phase == "awake", "phase":phase}).to_string())
    }

    pub fn settings(&self, io: &Io, body: &str) -> Result<u16> {
        // Once the drain starts, the power decision and its consent must use
        // the same policy through freeze, backup and stop.
        if paused(io)?
            || self.draining.get()
            || matches!(State::load(io)?.phase, Phase::Stopping { .. })
            || io
                .read("machine")?
                .is_some_and(|id| id != io.setting("BOAT_MACHINE_ID"))
        {
            return Ok(409);
        }
        let Some(prefs) = PowerPrefs::load(io)?.update(body, io.ms()) else {
            return Ok(400);
        };
        prefs.save(io)?;
        self.human_activity(io)?;
        Ok(204)
    }

    pub fn dashboard(&self, io: &Io) -> Result<String> {
        self.report(io, true)
    }

    pub async fn live_home(&self, io: Io) -> Result<String> {
        if !self.begin_page_read(&io)? {
            return Err(JsValue::NULL);
        }
        let result = io.live_reports(self).await;
        self.end_background();
        result
    }
}

impl Controller {
    fn owner_phase(&self, io: &Io, state: &State) -> Result<&'static str> {
        Ok(if paused(io)? {
            "paused"
        } else if io.read("machine")?.is_none() {
            "asleep"
        } else {
            match state.phase {
                Phase::Asleep { .. } => "asleep",
                Phase::Stopping { .. } => "stopping",
                Phase::Resuming { .. } => "starting",
                // A completed stop retains its lease until the next thaw.
                Phase::Awake if self.draining.get() || state.lease.is_some() => "stopping",
                Phase::Awake if state.start_pending || state.waiting_since.is_some() => "starting",
                Phase::Awake => "awake",
            }
        })
    }

    // The owner projection ends before any operator-only recovery data.
    fn report(&self, io: &Io, owner: bool) -> Result<String> {
        let configured = io.setting("BOAT_MACHINE_ID");
        let marker = pause_marker(io)?;
        let paused = marker.is_some();
        let head = pin(io, "head")?;
        let machine = match io.read("machine")? {
            Some(bound) if paused || bound == configured => bound,
            None if head.is_none() => configured.clone(),
            _ => return Err(JsValue::NULL),
        };
        let state = State::load(io)?;
        let mut status = json!({
            "boatMachineId":machine,
            "resumeRequests":counter(io,"resumeRequests")?,
            "resumeAccepted":counter(io,"resumeAccepted")?,
            "stopRequests":counter(io,"stopRequests")?,
            "paused":paused, "generation":head.as_ref().map_or(0,|p|p.generation),
            "wakeAt":state.sleep_plan().and_then(|(_,at)|at)
        });
        let home_wake = crate::wake::observation(io, &machine)?;
        let external_wake = Attempt::load(io)?.and_then(|wake| wake.observation(io, &machine));
        if owner || home_wake.is_some() {
            status["lastHomeWake"] = json!(home_wake);
        }
        if owner || external_wake.is_some() {
            status["lastExternalWake"] = json!(external_wake);
        }
        if owner {
            let phase = self.owner_phase(io, &state)?;
            status["powerPrefs"] = json!(PowerPrefs::load(io)?);
            status["usage"] = ledger::usage(io)?;
            status["phase"] = json!(phase);
            status["archiveBytes"] = json!(head.map(|p| p.bytes));
            status["storageBytes"] = json!(io.storage_bytes());
            status["archiveBudget"] = json!({
                "used":io.archive_usage()?.1, "limit":crate::backup::DAILY_CHUNKS
            });
            status["grants"] = crate::phone::active_counts(io)?;
            return Ok(status.to_string());
        }
        let last_activation = if !paused && machine == configured && head.is_some() {
            // Pre-pause-ID receipts cannot confirm a retry. Only the stored
            // form may omit the ID. New activation requests still require it.
            io.read("activation")?
                .map(|s| {
                    serde_json::from_str::<Activation<Option<String>>>(&s)
                        .map_err(|_| JsValue::NULL)
                })
                .transpose()?
                .filter(|a| a.boat_machine_id == machine && a.pause_id.is_some())
                .map(|a| {
                    json!({
                        "generation":a.generation, "sha256":a.sha256,
                        "boatMachineId":a.boat_machine_id, "pauseId":a.pause_id,
                    })
                })
        } else {
            None
        };
        let last_status = counter(io, "lastResumeHttpStatus")?;
        status["lastActivation"] = json!(last_activation);
        status["lastResumeHttpStatus"] = json!((last_status != 0).then_some(last_status));
        if let Some(id) = marker.filter(|id| valid_pause_id(id)) {
            status["pauseId"] = json!(id);
        }
        Ok(status.to_string())
    }

    async fn run_cycle(&self, io: &Io, trigger: Trigger) -> Result<Progress> {
        self.busy.set(true);
        self.ready_until.set(0);
        let result = reconcile(io, trigger, self).await;
        self.draining.set(false);
        self.busy.set(false);
        result
    }

    async fn drain_background(&self, io: &Io, visits: u64, until: i64) -> Result<bool> {
        let end = (io.ms() + BACKGROUND_DRAIN_MS).min(until - 3000);
        // The drain excludes new lending traffic. Let admitted requests end
        // naturally so they keep their stock replies and release the runtime
        // read guard before its exclusive sleep negotiation.
        loop {
            if io.ms() >= end || paused(io)? || visits != counter(io, "visits")? {
                return Ok(false);
            }
            if self.background.get() == 0 {
                return Ok(true);
            }
            io.delay(100).await;
        }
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

pub(crate) fn paused(io: &Io) -> Result<bool> {
    Ok(pause_marker(io)?.is_some())
}

fn pause_marker(io: &Io) -> Result<Option<String>> {
    Ok(io.read("paused")?.filter(|marker| marker != "no"))
}

fn valid_pause_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn can_stop(now: i64, expires: i64, alarm: i64) -> bool {
    (expires - 85_000..expires - 15_000).contains(&now) && alarm > expires + 30_000
}

struct FlagGuard<'a> {
    flag: &'a Cell<bool>,
    active: bool,
}

impl<'a> FlagGuard<'a> {
    fn acquire(flag: &'a Cell<bool>) -> Self {
        flag.set(true);
        Self { flag, active: true }
    }

    fn defuse(&mut self) {
        self.active = false;
    }
}

impl Drop for FlagGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.flag.set(false);
        }
    }
}

fn active_deadline(until: Option<i64>, now: i64, max_ms: i64) -> Option<i64> {
    let until = until?.min(now.saturating_add(max_ms));
    (until > now).then_some(until)
}

fn read_deadline(io: &Io, key: &str) -> Result<Option<i64>> {
    match io.read(key)? {
        None => Ok(None),
        Some(raw) => {
            let value = raw.parse::<i64>().map_err(|_| JsValue::NULL)?;
            Ok((value > 0).then_some(value))
        }
    }
}

fn clear_deadline(io: &Io, key: &str) -> Result<()> {
    if read_deadline(io, key)?.is_some() {
        io.write(key, "0")?;
    }
    Ok(())
}

fn reconcile_deadline(io: &Io, key: &str, max_ms: i64) -> Result<Option<i64>> {
    let Some(saved) = read_deadline(io, key)? else {
        return Ok(None);
    };
    let now = io.ms();
    match active_deadline(Some(saved), now, max_ms) {
        Some(clamped) => {
            if clamped != saved {
                io.write(key, &clamped.to_string())?;
            }
            Ok(Some(clamped))
        }
        None => {
            io.write(key, "0")?;
            Ok(None)
        }
    }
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

    #[test]
    fn limit_reset_deadlines_expire_and_clamp_clock_rollback() {
        assert_eq!(active_deadline(None, 10_000, LIMIT_RESET_FENCE_MS), None);
        assert_eq!(
            active_deadline(Some(10_000), 10_000, LIMIT_RESET_FENCE_MS),
            None
        );
        assert_eq!(
            active_deadline(Some(9_999), 10_000, LIMIT_RESET_FENCE_MS),
            None
        );
        assert_eq!(
            active_deadline(Some(55_000), 10_000, LIMIT_RESET_FENCE_MS),
            Some(55_000)
        );
        assert_eq!(
            active_deadline(Some(500_000), 10_000, LIMIT_RESET_FENCE_MS),
            Some(10_000 + LIMIT_RESET_FENCE_MS)
        );
        assert_eq!(
            active_deadline(Some(999_999), 10_000, LIMIT_RESET_POLL_MS),
            Some(10_000 + LIMIT_RESET_POLL_MS)
        );
    }
}
