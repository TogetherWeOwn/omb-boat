use crate::{
    Result,
    app::{Bookmark, Http, Pin, Reply, Routine, Session, Status, Web, stock_starter, text},
    boat::{Boat, BudgetStage, Machine, Period, StopObservation, StopReceipt},
    local::{Config, State, marker},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    sync::Barrier,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MINUTE: u64 = 60_000;
const COLD_WAIT: u64 = 7 * MINUTE;
const BOOKMARK_REFRESH: u64 = 3_000;
const ALARM_LEAD: u64 = 7 * MINUTE;
const IDLE_WAIT: u64 = 15 * MINUTE;
const SCHEDULE_AHEAD: u64 = 28 * MINUTE;
const EFFECT_GRACE: u64 = 30_000;
const EXERCISE_WINDOW: u64 = 65 * MINUTE;
const RECOVERY_WINDOW: u64 = 10 * MINUTE;

pub trait Environment: Web {
    fn guard(&self) -> Result<()>;
    fn budget(&self, stage: BudgetStage, seconds: u32) -> Result<()>;
    fn machine(&self) -> Result<Machine>;
    fn stop_receipt(&self, id: &str) -> Result<StopReceipt>;
    fn periods(&self, since: u64, through: u64) -> Result<Vec<Period>>;
    fn now(&self) -> Result<u64>;
    fn elapsed(&self) -> u64;
    fn sleep(&self, millis: u64);
}

pub struct Live<'a> {
    config: &'a Config,
    http: Http,
    started: Instant,
}

impl<'a> Live<'a> {
    pub fn new(config: &'a Config) -> Self {
        Self {
            config,
            http: Http::new(),
            started: Instant::now(),
        }
    }

    fn boat(&self) -> Boat<'_> {
        Boat {
            config: self.config,
            http: &self.http,
        }
    }
}

impl Web for Live<'_> {
    fn request(&self, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Result<Reply> {
        self.http
            .send(&self.config.public_origin, path, headers, body)
    }
}

impl Environment for Live<'_> {
    fn guard(&self) -> Result<()> {
        self.boat().guard()
    }
    fn budget(&self, stage: BudgetStage, seconds: u32) -> Result<()> {
        self.boat().budget(stage, seconds)
    }
    fn machine(&self) -> Result<Machine> {
        self.boat().machine()
    }
    fn stop_receipt(&self, id: &str) -> Result<StopReceipt> {
        self.boat().stop_receipt(id)
    }
    fn periods(&self, since: u64, through: u64) -> Result<Vec<Period>> {
        self.boat().periods(since, through)
    }
    fn now(&self) -> Result<u64> {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| duration.as_millis().try_into().ok())
            .ok_or("operator clock has no valid Unix time")
    }
    fn elapsed(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
    fn sleep(&self, millis: u64) {
        thread::sleep(Duration::from_millis(millis));
    }
}

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    origin: String,
    owner: String,
    machine: MachineIdentity,
    routine: Routine,
    routine_id: String,
    #[serde(default)]
    stock_starter_id: Option<String>,
    effect_at: u64,
    effect_read_at: u64,
    pin: Pin,
}

#[derive(Deserialize, Serialize)]
struct RecoveryIntent {
    machine: MachineIdentity,
    routine: Routine,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct MachineIdentity {
    id: String,
    incarnation: String,
    project: String,
    task: String,
}

impl From<&Config> for MachineIdentity {
    fn from(config: &Config) -> Self {
        Self {
            id: config.boat_machine_id.clone(),
            incarnation: config.boat_incarnation_label.clone(),
            project: config.boat_project_label.clone(),
            task: config.boat_task_label.clone(),
        }
    }
}

fn wait<T>(
    io: &impl Environment,
    timeout: u64,
    interval: u64,
    reason: &'static str,
    mut check: impl FnMut() -> Result<Option<T>>,
) -> Result<T> {
    let deadline = io.elapsed() + timeout;
    while io.elapsed() < deadline {
        let result = check()?;
        let remaining = deadline.saturating_sub(io.elapsed());
        if remaining == 0 {
            break;
        }
        if let Some(result) = result {
            return Ok(result);
        }
        io.sleep(interval.min(remaining));
    }
    Err(reason)
}

fn both<T: Send>(run: impl Fn(usize) -> Result<T> + Sync) -> Result<(T, T)> {
    let start = Barrier::new(2);
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            start.wait();
            run(0)
        });
        let second = scope.spawn(|| {
            start.wait();
            run(1)
        });
        let first = first
            .join()
            .map_err(|_| "a concurrent bookmark client failed")??;
        let second = second
            .join()
            .map_err(|_| "a concurrent bookmark client failed")??;
        Ok((first, second))
    })
}

fn login<E: Environment>(app: &Bookmark<'_, E>, cookie: &str) -> Result<Session> {
    wait(
        app.web,
        COLD_WAIT,
        BOOKMARK_REFRESH,
        "bookmark did not become ready in time",
        || app.visit(cookie, app.web.now()?),
    )
}

struct DrillWindow {
    ends_at: u64,
    elapsed_limit: u64,
}

impl DrillWindow {
    fn new(io: &impl Environment, duration: u64) -> Result<Self> {
        Ok(Self {
            ends_at: io
                .now()?
                .checked_add(duration)
                .ok_or("operator clock overflow")?,
            elapsed_limit: io
                .elapsed()
                .checked_add(duration)
                .ok_or("operator clock overflow")?,
        })
    }

    fn ensure_open(&self, io: &impl Environment) -> Result<()> {
        self.ensure_remaining(io, 0)
    }

    fn ensure_remaining(&self, io: &impl Environment, millis: u64) -> Result<()> {
        if self.elapsed_limit.saturating_sub(io.elapsed()) <= millis
            || self.ends_at.saturating_sub(io.now()?) <= millis
        {
            return Err("the fixed drill window has insufficient time remaining");
        }
        Ok(())
    }

    fn check_background_alarm(&self, io: &impl Environment, wake_at: Option<u64>) -> Result<()> {
        self.ensure_open(io)?;
        if wake_at.is_some_and(|at| at <= self.ends_at) {
            return Err("edge background alarm overlaps the fixed drill window");
        }
        Ok(())
    }
}

struct Shutdown {
    previous_stop_requests: u64,
    write_acknowledged: u64,
    dispatch_floor: u64,
}

impl Shutdown {
    fn new(previous_stop_requests: u64, write_acknowledged: u64) -> Self {
        Self {
            previous_stop_requests,
            write_acknowledged,
            dispatch_floor: write_acknowledged,
        }
    }

    fn observe(
        &mut self,
        app: &Bookmark<'_, impl Environment>,
    ) -> Result<Option<(Status, StopObservation)>> {
        let machine = app.web.machine()?;
        let observed_at = app.web.now()?;
        let status = app.status()?;
        let dispatched = status
            .stop_requests
            .checked_sub(self.previous_stop_requests);
        match (machine, dispatched) {
            (Machine::Off(stopped), Some(1)) => {
                let receipt = app.web.stop_receipt(&stopped.id)?;
                let proof = StopObservation::capture(
                    stopped,
                    receipt,
                    self.write_acknowledged,
                    self.dispatch_floor,
                    observed_at,
                )?;
                Ok(Some((status, proof)))
            }
            (Machine::Ready | Machine::Transition, Some(0)) => {
                self.dispatch_floor = self.dispatch_floor.max(observed_at);
                Ok(None)
            }
            (Machine::Ready | Machine::Transition, Some(1)) => Ok(None),
            _ => Err("Boat shutdown state and edge stop dispatch count disagree"),
        }
    }
}

fn unique_routine<'a>(spec: &Routine, routines: &'a [Value]) -> Result<&'a Value> {
    spec.find(routines)?
        .ok_or("the exact synthetic routine was not present")
}

fn match_stock_starter(
    routines: &[Value],
    bot_id: &str,
    known_ids: &[&str],
    expected_starter: Option<&str>,
) -> Result<()> {
    if stock_starter(routines, bot_id, known_ids)? != expected_starter {
        return Err("the stock starter changed during the drill");
    }
    Ok(())
}

pub fn exercise(io: &impl Environment, config: &Config, state: &State) -> Result<()> {
    if state.read::<Value>("exercise.started")?.is_some() {
        return Err(
            "this drill already started; preserve its state and use a fresh target to repeat it",
        );
    }
    let window = DrillWindow::new(io, EXERCISE_WINDOW)?;
    let app = Bookmark { config, web: io };
    io.guard()?;
    io.budget(BudgetStage::ColdStart, 3600)?;
    let initial = app.status()?;
    window.check_background_alarm(io, initial.wake_at)?;
    if !matches!(io.machine()?, Machine::Off(_)) {
        return Err("cold exercise requires a stopped synthetic target");
    }
    let baseline_at = io.now()?;
    if !io.periods(baseline_at, baseline_at)?.is_empty() {
        return Err("Boat already recorded a new wake at the cold baseline");
    }
    let token = marker()?;
    state.record("exercise.started", &token)?;

    app.verify_anonymous()?;
    let anonymous = app.status()?;
    anonymous.verify_resumes(&initial, 0)?;
    window.check_background_alarm(io, anonymous.wake_at)?;
    if !matches!(io.machine()?, Machine::Off(_)) {
        return Err("the anonymous visit did not leave the target off");
    }

    let cold_started = io.now()?;
    let (a, b) = both(|_| app.edge_login())?;
    let (first, second) = both(|index| login(&app, if index == 0 { &a } else { &b }))?;
    if first.id == second.id || io.machine()? != Machine::Ready {
        return Err("the cold visits did not obtain two independent stock Home sessions");
    }
    let cold_ready = io.now()?;
    let awake = app.status()?;
    awake.verify_resumes(&initial, 1)?;
    window.check_background_alarm(io, awake.wake_at)?;
    let cold = io.periods(baseline_at, cold_ready)?;
    let [cold] = cold.as_slice() else {
        return Err("Boat did not record exactly one cold resume");
    };
    if cold.first || cold.start < cold_started || cold.start > cold_ready || cold.end.is_some() {
        return Err("Boat cold wake does not match the two cold visits");
    }

    io.budget(BudgetStage::ReadySession, 1800)?;
    let bot_id = app.default_bot(&first)?;
    let baseline_routines = app.routines(&first)?;
    let stock_starter_id = match stock_starter(&baseline_routines, &bot_id, &[]) {
        Ok(starter) => starter.map(str::to_owned),
        Err(error) => {
            state.record("exercise.prewrite-rejected", &MachineIdentity::from(config))?;
            return Err(error);
        }
    };
    let routine = Routine {
        name: format!("acceptance-{token}"),
        bot_id,
        marker: token,
        due: io
            .now()?
            .checked_add(SCHEDULE_AHEAD)
            .ok_or("operator clock overflow")?,
        enabled: true,
    };
    window.ensure_remaining(io, SCHEDULE_AHEAD + COLD_WAIT + EFFECT_GRACE + IDLE_WAIT)?;
    let routine_id = app.create(&first, &routine)?;
    let pending = app.routines(&first)?;
    let readback = unique_routine(&routine, &pending)?;
    routine.check_pending(readback)?;
    if readback["id"] != routine_id {
        return Err("created routine and app readback have different identities");
    }
    match_stock_starter(
        &pending,
        &routine.bot_id,
        &[&routine_id],
        stock_starter_id.as_deref(),
    )?;
    let acknowledged_at = io.now()?;

    let mut shutdown = Shutdown::new(initial.stop_requests, acknowledged_at);
    let (slept, alarm, cold_stop) = wait(
        io,
        IDLE_WAIT,
        5_000,
        "Home did not sleep with the accepted routine alarm",
        || {
            window.ensure_open(io)?;
            let Some((status, proof)) = shutdown.observe(&app)? else {
                return Ok(None);
            };
            status.verify_resumes(&initial, 1)?;
            let now = io.now()?;
            let alarm = status
                .wake_at
                .filter(|at| *at > now && *at == routine.due - ALARM_LEAD)
                .ok_or("Home slept without the expected deadline-based routine alarm")?;
            if status.generation <= initial.generation {
                return Err("edge did not record a committed backup before scheduled wake");
            }
            Ok(Some((status, alarm, proof)))
        },
    )?;
    state.record("exercise.cold-stop", &cold_stop)?;

    wait(
        io,
        SCHEDULE_AHEAD + COLD_WAIT,
        5_000,
        "Boat did not wake for the routine without an app visit",
        || {
            window.ensure_open(io)?;
            let now = io.now()?;
            if now > routine.due + COLD_WAIT {
                return Err("scheduled wake missed the evidence window");
            }
            if io.machine()? == Machine::Ready {
                if io.now()? < alarm {
                    return Err("Boat was ready again before the accepted alarm");
                }
                return Ok(Some(()));
            }
            Ok(None)
        },
    )?;
    let ready_at = io.now()?;
    app.status()?.verify_resumes(&initial, 2)?;
    verify_periods(
        &io.periods(baseline_at, ready_at)?,
        cold.start,
        acknowledged_at,
        alarm,
        ready_at,
        &cold_stop,
        None,
    )?;

    wait(
        io,
        COLD_WAIT + SCHEDULE_AHEAD,
        1_000,
        "operator clock did not reach the routine readback time",
        || {
            window.ensure_open(io)?;
            Ok((io.now()? >= routine.due + EFFECT_GRACE).then_some(()))
        },
    )?;
    if io.machine()? != Machine::Ready {
        return Err("Home was not ready before the first post-alarm app request");
    }
    window.ensure_open(io)?;
    let effect_read_at = io.now()?;
    let routines = app.routines(&first)?;
    let effect = unique_routine(&routine, &routines)?;
    let effect_at = routine.effect(effect, &routine_id, effect_read_at)?;
    if effect_at < alarm {
        return Err("routine effect predates the accepted wake alarm");
    }
    match_stock_starter(
        &routines,
        &routine.bot_id,
        &[&routine_id],
        stock_starter_id.as_deref(),
    )?;
    let read_completed = io.now()?;

    let mut shutdown = Shutdown::new(slept.stop_requests, read_completed);
    let (pin, scheduled_stop) = wait(
        io,
        IDLE_WAIT,
        5_000,
        "Home did not sleep with the routine receipt backed up",
        || {
            window.ensure_open(io)?;
            let Some((status, proof)) = shutdown.observe(&app)? else {
                return Ok(None);
            };
            status.verify_resumes(&initial, 2)?;
            window.check_background_alarm(io, status.wake_at)?;
            if status.generation <= slept.generation {
                return Err("edge did not commit a new backup before the final stop");
            }
            let pin = app.pin()?;
            if pin.generation != status.generation {
                return Err("edge status and archive head generations differ");
            }
            Ok(Some((pin, proof)))
        },
    )?;
    state.record("exercise.scheduled-stop", &scheduled_stop)?;
    let finished = io.now()?;
    verify_periods(
        &io.periods(baseline_at, finished)?,
        cold.start,
        acknowledged_at,
        alarm,
        ready_at,
        &cold_stop,
        Some((read_completed, &scheduled_stop)),
    )?;
    let completed = app.status()?;
    completed.verify_resumes(&initial, 2)?;
    window.check_background_alarm(io, completed.wake_at)?;
    if completed.stop_requests.checked_sub(slept.stop_requests) != Some(1)
        || completed.generation != pin.generation
    {
        return Err("edge stop evidence changed before exercise completion");
    }
    state.record(
        "exercise.completed",
        &Checkpoint {
            origin: config.public_origin.clone(),
            owner: config.owner_email.clone(),
            machine: MachineIdentity::from(config),
            routine,
            routine_id,
            stock_starter_id,
            effect_at,
            effect_read_at,
            pin,
        },
    )
}

fn verify_periods(
    periods: &[Period],
    cold_start: u64,
    acknowledged_at: u64,
    alarm: u64,
    ready_at: u64,
    cold_stop: &StopObservation,
    final_stop: Option<(u64, &StopObservation)>,
) -> Result<()> {
    let [cold, scheduled] = periods else {
        return Err("Boat did not record exactly two wakes over the full exercise");
    };
    cold_stop.verify_period(cold)?;
    let valid_end = match final_stop {
        Some((read_at, stop)) => {
            stop.verify_period(scheduled)?;
            scheduled.end.is_some_and(|end| end >= read_at)
                && stop.receipt.id != cold_stop.receipt.id
        }
        None => scheduled.end.is_none() && scheduled.stop.is_none(),
    };
    if cold.first
        || scheduled.first
        || cold.start != cold_start
        || cold_stop.off_observed_at >= alarm
        || !cold
            .end
            .is_some_and(|end| end >= acknowledged_at && end < alarm)
        || scheduled.start < alarm
        || scheduled.start > ready_at
        || !valid_end
    {
        return Err("Boat wake and stop periods contradict the cold or unattended evidence");
    }
    Ok(())
}

pub fn recovery(io: &impl Environment, config: &Config, state: &State) -> Result<()> {
    let original: Checkpoint = state
        .read("exercise.completed")?
        .ok_or("a completed exercise receipt is required before recovery")?;
    let replacement = MachineIdentity::from(config);
    if original.origin != config.public_origin
        || original.owner != config.owner_email
        || original.machine.project != replacement.project
        || original.machine.task != replacement.task
        || original.machine.id == replacement.id
        || original.machine.incarnation == replacement.incarnation
    {
        return Err(
            "recovery requires the same bookmark, owner and deployment labels on a new Boat incarnation",
        );
    }
    let resumed: Option<RecoveryIntent> = state.read("recovery.intent")?;
    if resumed
        .as_ref()
        .is_some_and(|intent| intent.machine != replacement)
    {
        return Err("an interrupted recovery write belongs to a different replacement");
    }
    let window = DrillWindow::new(io, RECOVERY_WINDOW)?;
    io.guard()?;
    io.budget(BudgetStage::ReadySession, 900)?;
    let app = Bookmark { config, web: io };
    let status = app.status()?;
    window.check_background_alarm(io, status.wake_at)?;
    let pin = app.pin()?;
    let matching_pin = pin == original.pin;
    let advanced_after_intent = resumed.is_some() && pin.generation > original.pin.generation;
    if io.machine()? != Machine::Ready
        || status.generation != pin.generation
        || !(matching_pin || advanced_after_intent)
    {
        return Err("replacement must already be active with the accepted exercise archive");
    }
    window.ensure_open(io)?;
    let cookie = app.edge_login()?;
    let session = login(&app, &cookie)?;
    let routines = app.routines(&session)?;
    let old_routine = unique_routine(&original.routine, &routines)?;
    if original
        .routine
        .effect(old_routine, &original.routine_id, original.effect_read_at)?
        != original.effect_at
    {
        return Err("replacement changed the exact restored effect");
    }
    let bot_id = app.default_bot(&session)?;
    if bot_id != original.routine.bot_id {
        return Err("replacement changed the restored stock bot");
    }
    if let Some(intent) = resumed {
        let routine = unique_routine(&intent.routine, &routines)
            .map_err(|_| "interrupted recovery write is unconfirmed; its POST was not replayed")?;
        intent.routine.check_pending(routine)?;
        let id = text(&routine["id"], "missing replacement write identity")?;
        if id == original.routine_id {
            return Err("replacement routine write reused the restored identity");
        }
        match_stock_starter(
            &routines,
            &bot_id,
            &[&original.routine_id, id],
            original.stock_starter_id.as_deref(),
        )?;
        window.ensure_open(io)?;
        return finish_recovery(state, id);
    }
    match_stock_starter(
        &routines,
        &bot_id,
        &[&original.routine_id],
        original.stock_starter_id.as_deref(),
    )?;
    let intent = RecoveryIntent {
        machine: replacement,
        routine: Routine {
            name: format!("{}-replacement", original.routine.name),
            bot_id,
            marker: marker()?,
            due: io
                .now()?
                .checked_add(SCHEDULE_AHEAD)
                .ok_or("operator clock overflow")?,
            enabled: false,
        },
    };
    let active = app.status()?;
    window.check_background_alarm(io, active.wake_at)?;
    state.record("recovery.intent", &intent)?;
    let id = app.create(&session, &intent.routine)?;
    let routines = app.routines(&session)?;
    let fresh = unique_routine(&intent.routine, &routines)?;
    intent.routine.check_pending(fresh)?;
    if fresh["id"] != id || id == original.routine_id {
        return Err("fresh replacement write did not retain a distinct identity");
    }
    match_stock_starter(
        &routines,
        &intent.routine.bot_id,
        &[&original.routine_id, &id],
        original.stock_starter_id.as_deref(),
    )?;
    window.ensure_open(io)?;
    finish_recovery(state, &id)
}

fn finish_recovery(state: &State, id: &str) -> Result<()> {
    if let Some(previous) = state.read::<String>("recovery.completed")? {
        if previous != id {
            return Err("replacement changed the previously read write identity");
        }
        return Ok(());
    }
    state.record("recovery.completed", &id)
}
