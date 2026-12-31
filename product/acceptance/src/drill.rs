use crate::{
    Result,
    app::{Bookmark, Http, Pin, Reply, Routine, Session, Web, text},
    boat::{Boat, Machine, Period},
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

pub trait Environment: Web {
    fn guard(&self) -> Result<()>;
    fn budget(&self, seconds: u32) -> Result<()>;
    fn machine(&self) -> Result<Machine>;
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
    fn budget(&self, seconds: u32) -> Result<()> {
        self.boat().budget(seconds)
    }
    fn machine(&self) -> Result<Machine> {
        self.boat().machine()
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

fn unique_routine<'a>(spec: &Routine, routines: &'a [Value]) -> Result<&'a Value> {
    spec.find(routines)?
        .ok_or("the exact synthetic routine was not present")
}

pub fn exercise(io: &impl Environment, config: &Config, state: &State) -> Result<()> {
    if state.read::<Value>("exercise.started")?.is_some() {
        return Err(
            "this drill already started; preserve its state and use a fresh target to repeat it",
        );
    }
    let app = Bookmark { config, web: io };
    io.guard()?;
    io.budget(3600)?;
    let initial = app.status()?;
    if initial.wake_at.is_some() || io.machine()? != Machine::Off {
        return Err("cold exercise requires a stopped synthetic target with no pending alarm");
    }
    let baseline_at = io.now()?;
    if !io.periods(baseline_at, baseline_at)?.is_empty() {
        return Err("Boat already recorded a new wake at the cold baseline");
    }
    let token = marker()?;
    state.record("exercise.started", &token)?;

    app.verify_anonymous()?;
    app.status()?.verify_resumes(initial, 0)?;
    if io.machine()? != Machine::Off {
        return Err("the anonymous visit did not leave the target off");
    }

    let cold_started = io.now()?;
    let (a, b) = both(|_| app.edge_login())?;
    let (first, second) = both(|index| login(&app, if index == 0 { &a } else { &b }))?;
    if first.id == second.id || io.machine()? != Machine::Ready {
        return Err("the cold visits did not obtain two independent stock Home sessions");
    }
    let cold_ready = io.now()?;
    app.status()?.verify_resumes(initial, 1)?;
    let cold = io.periods(baseline_at, cold_ready)?;
    let [cold] = cold.as_slice() else {
        return Err("Boat did not record exactly one cold resume");
    };
    if cold.first || cold.start < cold_started || cold.start > cold_ready || cold.end.is_some() {
        return Err("Boat cold wake does not match the two cold visits");
    }

    io.budget(1800)?;
    let bot_id = app.default_bot(&first)?;
    if !app.routines(&first)?.is_empty() {
        return Err("the synthetic Home already has routines");
    }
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
    let routine_id = app.create(&first, &routine)?;
    let pending = app.routines(&first)?;
    let pending = unique_routine(&routine, &pending)?;
    routine.check_pending(pending)?;
    if pending["id"] != routine_id {
        return Err("created routine and app readback have different identities");
    }
    let acknowledged_at = io.now()?;

    let (slept, alarm) = wait(
        io,
        IDLE_WAIT,
        5_000,
        "Home did not sleep with the accepted routine alarm",
        || {
            if io.machine()? != Machine::Off {
                return Ok(None);
            }
            let status = app.status()?;
            status.verify_resumes(initial, 1)?;
            let off_at = io.now()?;
            let alarm = status
                .wake_at
                .filter(|at| *at > off_at && *at == routine.due - ALARM_LEAD)
                .ok_or("Home slept without the expected deadline-based routine alarm")?;
            if status.stop_requests.checked_sub(initial.stop_requests) != Some(1)
                || status.generation <= initial.generation
            {
                return Err(
                    "edge did not record a committed backup and stop before scheduled wake",
                );
            }
            Ok(Some((status, alarm)))
        },
    )?;

    wait(
        io,
        SCHEDULE_AHEAD + COLD_WAIT,
        5_000,
        "Boat did not wake for the routine without an app visit",
        || {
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
    app.status()?.verify_resumes(initial, 2)?;
    verify_periods(
        &io.periods(baseline_at, ready_at)?,
        cold.start,
        acknowledged_at,
        alarm,
        ready_at,
        None,
    )?;

    wait(
        io,
        COLD_WAIT + SCHEDULE_AHEAD,
        1_000,
        "operator clock did not reach the routine readback time",
        || Ok((io.now()? >= routine.due + EFFECT_GRACE).then_some(())),
    )?;
    if io.machine()? != Machine::Ready {
        return Err("Home was not ready before the first post-alarm app request");
    }
    let effect_read_at = io.now()?;
    let routines = app.routines(&first)?;
    let effect = unique_routine(&routine, &routines)?;
    let effect_at = routine.effect(effect, &routine_id, effect_read_at)?;
    if effect_at < alarm {
        return Err("routine effect predates the accepted wake alarm");
    }
    let read_completed = io.now()?;

    let pin = wait(
        io,
        IDLE_WAIT,
        5_000,
        "Home did not sleep with the routine receipt backed up",
        || {
            if io.machine()? != Machine::Off {
                return Ok(None);
            }
            let status = app.status()?;
            status.verify_resumes(initial, 2)?;
            if status.stop_requests.checked_sub(slept.stop_requests) != Some(1)
                || status.generation <= slept.generation
                || status.wake_at.is_some()
            {
                return Err("edge did not commit a new backup before the final stop");
            }
            let pin = app.pin()?;
            if pin.generation != status.generation {
                return Err("edge status and archive head generations differ");
            }
            Ok(Some(pin))
        },
    )?;
    let finished = io.now()?;
    verify_periods(
        &io.periods(baseline_at, finished)?,
        cold.start,
        acknowledged_at,
        alarm,
        ready_at,
        Some(read_completed),
    )?;
    state.record(
        "exercise.completed",
        &Checkpoint {
            origin: config.public_origin.clone(),
            owner: config.owner_email.clone(),
            machine: MachineIdentity::from(config),
            routine,
            routine_id,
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
    final_read_at: Option<u64>,
) -> Result<()> {
    let [cold, scheduled] = periods else {
        return Err("Boat did not record exactly two wakes over the full exercise");
    };
    let valid_end = match final_read_at {
        Some(read_at) => {
            scheduled.end.is_some_and(|end| end >= read_at)
                && scheduled.stop_id.is_some()
                && scheduled.stop_id != cold.stop_id
        }
        None => scheduled.end.is_none(),
    };
    if cold.first
        || scheduled.first
        || cold.start != cold_start
        || cold.stop_id.is_none()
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
    io.guard()?;
    io.budget(900)?;
    let app = Bookmark { config, web: io };
    let status = app.status()?;
    let pin = app.pin()?;
    let matching_pin = pin == original.pin;
    let advanced_after_intent = resumed.is_some() && pin.generation > original.pin.generation;
    if io.machine()? != Machine::Ready
        || status.generation != pin.generation
        || !(matching_pin || advanced_after_intent)
    {
        return Err("replacement must already be active with the accepted exercise archive");
    }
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
    if let Some(intent) = resumed {
        let routine = unique_routine(&intent.routine, &routines)
            .map_err(|_| "interrupted recovery write is unconfirmed; its POST was not replayed")?;
        intent.routine.check_pending(routine)?;
        let id = text(&routine["id"], "missing replacement write identity")?;
        if id == original.routine_id {
            return Err("replacement routine write reused the restored identity");
        }
        return finish_recovery(state, id);
    }
    if routines.len() != 1 {
        return Err("replacement contains unexpected synthetic or scheduled work");
    }

    let bot_id = app.default_bot(&session)?;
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
    state.record("recovery.intent", &intent)?;
    let id = app.create(&session, &intent.routine)?;
    let routines = app.routines(&session)?;
    let fresh = unique_routine(&intent.routine, &routines)?;
    intent.routine.check_pending(fresh)?;
    if fresh["id"] != id || id == original.routine_id {
        return Err("fresh replacement write did not retain a distinct identity");
    }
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
