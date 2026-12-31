use crate::{
    Result,
    app::{Reply, Web},
    boat::{BudgetStage, Machine, Period, PeriodStop, StopReceipt, Stopped},
    drill::{Environment, exercise, recovery},
    local::{Config, State},
};
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder},
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
};

const EPOCH: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const BOOKMARK: &str = "https://home.example.test";
const OWNER: &str = "owner@example.test";
const PRIMARY_INCARNATION: &str = "11111111-1111-4111-8111-111111111111";
const REPLACEMENT_INCARNATION: &str = "22222222-2222-4222-8222-222222222222";
const COLD_STOP: &str = "stop_0123456789abcdef";
const SCHEDULED_STOP: &str = "stop_fedcba9876543210";

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    AnonymousWake,
    SameSession,
    ForeignRedirect,
    Guest,
    BadCookie,
    DuplicateEdgeResume,
    WrongMachine,
    WrongReplacementMachine,
    MissingProviderResume,
    DuplicateProviderResume,
    NoScheduledWake,
    StopWithoutAlarm,
    DistantNativeAlarm,
    BaselineAlarmAtCutoff,
    FinalAlarmInsideWindow,
    RecoveryAlarmInsideWindow,
    MissingAlarmField,
    DuplicateAlarmField,
    InvalidAlarmField,
    WrongAlarmLead,
    SlowColdStart,
    MissingStop,
    OmittedLedgerStop,
    StaleStop,
    WrongLedgerStop,
    ExcessiveMeterLead,
    ReusedStopId,
    StopEndsAfterOff,
    EarlyWake,
    LateEffect,
    WrongEffect,
    DoubleEffect,
    LostExerciseReply,
    LostReplacementReply,
    ReplacementDidNotWrite,
}

struct Fixtures {
    fault: Fault,
    now: AtomicU64,
    inner: Mutex<Home>,
}

#[derive(Default)]
struct Home {
    background_routines: Vec<Value>,
    original: Option<Value>,
    fresh: Option<Value>,
    visits: u64,
    posts: u64,
    login_posts: u64,
    cold_start: Option<u64>,
    final_read: Option<u64>,
    replacement: bool,
}

impl Fixtures {
    fn new(fault: Fault) -> Self {
        Self {
            fault,
            now: AtomicU64::new(EPOCH + 1_000),
            inner: Mutex::new(Home::default()),
        }
    }

    fn replacement(&self) {
        self.inner.lock().unwrap().replacement = true;
    }

    fn times(&self, home: &Home) -> Option<(u64, u64, u64)> {
        let due = home.original.as_ref()?["schedule"]["at"].as_u64()?;
        let first_stop = due - 14 * MINUTE;
        let wake = due - 7 * MINUTE;
        Some((due, first_stop, wake))
    }

    fn current_machine(&self, home: &Home) -> Machine {
        let now = self.now.load(SeqCst);
        if home.replacement {
            return Machine::Ready;
        }
        let Some((_, stop, wake)) = self.times(home) else {
            return if home.cold_start.is_some() {
                Machine::Ready
            } else {
                Machine::Off(Stopped {
                    id: COLD_STOP.into(),
                    at: EPOCH,
                })
            };
        };
        let stops = if let Some(read) = home.final_read.filter(|read| now >= read + 6 * MINUTE) {
            Some((read + 6 * MINUTE, self.scheduled_stop_id()))
        } else if (stop..wake).contains(&now)
            || (self.fault == Fault::NoScheduledWake && now >= stop)
        {
            Some((stop, COLD_STOP))
        } else {
            None
        };
        match stops {
            Some((off, id)) => Machine::Off(Stopped {
                id: id.into(),
                at: if self.fault == Fault::StaleStop {
                    EPOCH
                } else {
                    off - 1
                },
            }),
            None => Machine::Ready,
        }
    }

    fn scheduled_stop_id(&self) -> &'static str {
        if self.fault == Fault::ReusedStopId {
            COLD_STOP
        } else {
            SCHEDULED_STOP
        }
    }

    fn meter_end(off: u64) -> u64 {
        off - 9_000
    }

    fn stop_requested(&self, off: u64, scheduled: bool) -> u64 {
        Self::meter_end(off)
            + if self.fault == Fault::ExcessiveMeterLead {
                251
            } else if scheduled {
                35
            } else {
                121
            }
    }

    fn period_stop(&self, off: u64, scheduled: bool) -> Option<PeriodStop> {
        if matches!(
            self.fault,
            Fault::OmittedLedgerStop | Fault::ExcessiveMeterLead
        ) {
            return None;
        }
        let id = if scheduled || self.fault == Fault::WrongLedgerStop {
            self.scheduled_stop_id()
        } else {
            COLD_STOP
        };
        Some(PeriodStop {
            id: id.into(),
            requested_at: self.stop_requested(off, scheduled),
        })
    }

    fn status(&self, home: &Home, now: u64) -> Value {
        if home.replacement {
            return json!({"resumeRequests":0,"resumeAccepted":0,"stopRequests":0,"wakeAt":match self.fault {
                Fault::DistantNativeAlarm => Some(EPOCH + 5 * 60 * MINUTE),
                Fault::RecoveryAlarmInsideWindow => Some(now + 8 * MINUTE),
                _ => None,
            },"generation":2,"paused":false,"boatMachineId":if self.fault == Fault::WrongReplacementMachine { "bx_23456789" } else { "bx_abcdefgh" }});
        }
        let mut resume = u64::from(home.cold_start.is_some());
        let mut stop = 0;
        let mut alarm = None;
        if let Some((_, first_stop, wake)) = self.times(home) {
            if now >= Self::meter_end(first_stop) {
                stop = 1;
                if self.fault != Fault::StopWithoutAlarm && now < wake {
                    alarm = Some(if self.fault == Fault::WrongAlarmLead {
                        wake - MINUTE
                    } else {
                        wake
                    });
                }
            }
            if now >= wake && self.fault != Fault::NoScheduledWake {
                resume += 1;
            }
        }
        if self.fault == Fault::DuplicateEdgeResume && resume > 0 {
            resume += 1;
        }
        if home
            .final_read
            .is_some_and(|read| now >= Self::meter_end(read + 6 * MINUTE))
        {
            stop = 2;
        }
        match (self.fault, resume, stop) {
            (Fault::DistantNativeAlarm, 0, _) | (Fault::DistantNativeAlarm, _, 2) => {
                alarm = Some(EPOCH + 5 * 60 * MINUTE);
            }
            (Fault::BaselineAlarmAtCutoff, 0, _) => alarm = Some(EPOCH + 1_000 + 65 * MINUTE),
            (Fault::FinalAlarmInsideWindow, _, 2) => alarm = Some(EPOCH + 60 * MINUTE),
            _ => {}
        }
        json!({"resumeRequests":resume,"resumeAccepted":resume,"stopRequests":stop,
               "wakeAt":alarm,"generation":stop,"paused":false,
               "boatMachineId":if self.fault == Fault::WrongMachine { "bx_abcdefgh" } else { "bx_23456789" }})
    }
}

fn reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        body: body.to_string().into_bytes(),
        ..Reply::default()
    }
}

impl Web for Fixtures {
    fn request(&self, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Result<Reply> {
        let mut home = self.inner.lock().unwrap();
        let now = self.now.load(SeqCst);
        let header = |name| {
            headers
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| *value)
        };
        match (path, body) {
            ("/_omb/status", None) => {
                assert!(header("origin").is_none());
                assert!(header("authorization").is_some());
                let mut status = self.status(&home, now);
                if self.fault == Fault::MissingAlarmField {
                    status.as_object_mut().unwrap().remove("wakeAt");
                } else if self.fault == Fault::InvalidAlarmField {
                    status["wakeAt"] = json!("unknown");
                }
                let mut response = reply(200, status);
                if self.fault == Fault::DuplicateAlarmField {
                    assert_eq!(response.body.pop(), Some(b'}'));
                    response.body.extend_from_slice(br#","wakeAt":null}"#);
                }
                Ok(response)
            }
            ("/_omb/export/head", None) => {
                assert!(header("origin").is_none());
                assert!(header("authorization").is_some());
                Ok(reply(
                    200,
                    json!({"generation":2,"sha256":"a".repeat(64),"bytes":37}),
                ))
            }
            ("/_omb/login", Some(body)) => {
                assert_eq!(header("origin"), Some(BOOKMARK));
                assert_eq!(body, format!("key={}", "o".repeat(43)));
                home.login_posts += 1;
                let mut login = reply(303, Value::Null);
                let location = if self.fault == Fault::ForeignRedirect {
                    "https://outside.example.test"
                } else {
                    "/"
                };
                login.headers.insert("location", location.parse().unwrap());
                login.headers.insert("set-cookie", format!(
                    "__Host-omb-edge=c{}; Path=/; Max-Age=600; HttpOnly; Secure; SameSite=Strict",
                    home.login_posts,
                ).parse().unwrap());
                Ok(login)
            }
            ("/", None) if header("cookie").is_none() => {
                if self.fault == Fault::AnonymousWake {
                    home.cold_start = Some(now);
                }
                Ok(reply(401, Value::Null))
            }
            ("/", None) => {
                if !home.replacement {
                    assert!(home.login_posts >= 2);
                }
                let cookie = header("cookie").unwrap();
                if cookie.contains("omb_session_443_home=") {
                    let mut landing = reply(200, json!("homepage"));
                    landing
                        .headers
                        .insert("content-type", "text/html".parse().unwrap());
                    return Ok(landing);
                }
                let cold_start = *home.cold_start.get_or_insert(now);
                if self.fault == Fault::SlowColdStart
                    && !home.replacement
                    && now < cold_start + 6 * MINUTE + 30_000
                {
                    let mut waiting = reply(503, json!("Home is starting"));
                    waiting.headers.insert("refresh", "3".parse().unwrap());
                    return Ok(waiting);
                }
                home.visits += 1;
                let mut landing = reply(303, Value::Null);
                landing.headers.insert("location", "/".parse().unwrap());
                landing
                    .headers
                    .insert("content-type", "text/html".parse().unwrap());
                let index = cookie.chars().last().unwrap();
                let attrs = if self.fault == Fault::BadCookie {
                    "Domain=example.test; Path=/; Max-Age=600; HttpOnly; SameSite=Lax"
                } else {
                    "Path=/; Max-Age=600; HttpOnly; Secure; SameSite=Lax"
                };
                landing.headers.insert(
                    "set-cookie",
                    format!("omb_session_443_home=omb_sess_{index}; {attrs}")
                        .parse()
                        .unwrap(),
                );
                Ok(landing)
            }
            ("/api/auth/session", None) => {
                let cookies = header("cookie").unwrap();
                assert!(cookies.contains("__Host-omb-edge"));
                assert!(cookies.contains("omb_session_443_home=omb_sess_"));
                let id = if self.fault == Fault::SameSession {
                    '1'
                } else {
                    cookies.chars().last().unwrap()
                };
                Ok(reply(
                    200,
                    json!({
                        "kind":"session","via":"cookie","cloudHome":true,
                        "cloudGuest":self.fault == Fault::Guest,"id":id.to_string(),
                        "owner":OWNER, "scopes":["admin","client"],"expiresAt":now + 60 * MINUTE,
                    }),
                ))
            }
            ("/api/bots?messages=0", None) => {
                assert!(header("cookie").is_some());
                Ok(reply(200, json!({"bots":[{"id":"bot"}]})))
            }
            ("/api/routines", Some(body)) => {
                assert_eq!(header("origin"), Some(BOOKMARK));
                assert!(header("cookie").is_some());
                home.posts += 1;
                let mut routine: Value = serde_json::from_str(body).unwrap();
                assert_eq!(routine["runOnStartup"], false);
                assert_eq!(routine["schedule"]["type"], "once");
                assert!(
                    routine["script"]["code"]
                        .as_str()
                        .unwrap()
                        .starts_with("return { state: ")
                );
                assert!(routine.get("deliver").is_none());
                routine.as_object_mut().unwrap().remove("runOnStartup");
                if home.replacement {
                    routine["id"] = json!("replacement");
                    assert_eq!(routine["enabled"], false);
                    routine["nextRunAt"] = Value::Null;
                    if self.fault == Fault::ReplacementDidNotWrite {
                        return Err("synthetic transport lost the write");
                    }
                    assert!(
                        home.fresh.replace(routine.clone()).is_none(),
                        "duplicated replacement POST"
                    );
                    if self.fault == Fault::LostReplacementReply {
                        return Err("synthetic transport lost the reply");
                    }
                } else {
                    routine["id"] = json!("original");
                    assert_eq!(routine["enabled"], true);
                    routine["nextRunAt"] = routine["schedule"]["at"].clone();
                    assert!(
                        home.original.replace(routine.clone()).is_none(),
                        "duplicated exercise POST"
                    );
                    if self.fault == Fault::LostExerciseReply {
                        return Err("synthetic transport lost the reply");
                    }
                }
                Ok(reply(201, json!({"routine":routine})))
            }
            ("/api/routines", None) => {
                assert!(header("cookie").is_some());
                if !home.replacement
                    && let Some((due, _, _)) = self.times(&home)
                    && now >= due
                {
                    assert_eq!(
                        home.visits, 2,
                        "a bookmark visit occurred during the unattended interval"
                    );
                    home.final_read.get_or_insert(now);
                    let old = home.original.as_mut().unwrap();
                    let code = old["script"]["code"].as_str().unwrap();
                    let marker: Value = serde_json::from_str(
                        code.strip_prefix("return { state: ")
                            .unwrap()
                            .strip_suffix(" };")
                            .unwrap(),
                    )
                    .unwrap();
                    old["enabled"] = json!(false);
                    old["nextRunAt"] = Value::Null;
                    let at = if self.fault == Fault::LateEffect {
                        now
                    } else {
                        due + 1
                    };
                    let runs = if self.fault == Fault::DoubleEffect {
                        2
                    } else {
                        1
                    };
                    let marker = if self.fault == Fault::WrongEffect {
                        json!("different")
                    } else {
                        marker
                    };
                    old["scriptRun"] =
                        json!({"at":at,"outcome":"quiet","runs":runs,"state":marker});
                }
                let routines: Vec<_> = home
                    .background_routines
                    .iter()
                    .chain(home.original.iter())
                    .chain(home.fresh.iter())
                    .collect();
                Ok(reply(200, json!({"routines":routines})))
            }
            _ => panic!("unexpected synthetic request"),
        }
    }
}

impl Environment for Fixtures {
    fn guard(&self) -> Result<()> {
        Ok(())
    }
    fn budget(&self, stage: BudgetStage, _: u32) -> Result<()> {
        assert!(matches!(
            (stage, self.machine()?),
            (BudgetStage::ColdStart, Machine::Off(_)) | (BudgetStage::ReadySession, Machine::Ready)
        ));
        Ok(())
    }
    fn machine(&self) -> Result<Machine> {
        Ok(self.current_machine(&self.inner.lock().unwrap()))
    }
    fn stop_receipt(&self, id: &str) -> Result<StopReceipt> {
        if self.fault == Fault::MissingStop {
            return Err("independent Boat stop receipt unavailable");
        }
        let home = self.inner.lock().unwrap();
        let now = self.now.load(SeqCst);
        let scheduled_off = home
            .final_read
            .map(|at| at + 6 * MINUTE)
            .filter(|off| now >= *off);
        let scheduled = scheduled_off.is_some();
        let off = scheduled_off
            .or_else(|| self.times(&home).map(|(_, off, _)| off))
            .ok_or("no drill stop was observed")?;
        assert!(now >= off, "receipt was read before Boat was off");
        let expected = if scheduled {
            self.scheduled_stop_id()
        } else {
            COLD_STOP
        };
        assert_eq!(id, expected);
        let requested_at = if self.fault == Fault::StaleStop {
            EPOCH
        } else {
            self.stop_requested(off, scheduled)
        };
        let ended_at = if self.fault == Fault::StopEndsAfterOff {
            now + 1
        } else {
            off - 1
        };
        Ok(StopReceipt {
            id: id.into(),
            requested_at,
            ended_at,
        })
    }
    fn periods(&self, _: u64, _: u64) -> Result<Vec<Period>> {
        let home = self.inner.lock().unwrap();
        if self.fault == Fault::MissingProviderResume {
            return Ok(vec![]);
        }
        let Some(start) = home.cold_start else {
            return Ok(vec![]);
        };
        let now = self.now.load(SeqCst);
        let stop = self
            .times(&home)
            .filter(|(_, stop, _)| now >= *stop)
            .map(|(_, stop, _)| stop);
        let mut periods = vec![Period {
            start,
            end: stop.map(Self::meter_end),
            first: false,
            stop: stop.and_then(|off| self.period_stop(off, false)),
        }];
        if self.fault == Fault::DuplicateProviderResume {
            periods.push(Period {
                start,
                end: None,
                first: false,
                stop: None,
            });
        }
        if let Some((_, _, wake)) = self.times(&home)
            && now >= wake
        {
            let end = home
                .final_read
                .map(|at| at + 6 * MINUTE)
                .filter(|end| now >= *end);
            periods.push(Period {
                start: if self.fault == Fault::EarlyWake {
                    wake - 1
                } else {
                    wake
                },
                end: end.map(Self::meter_end),
                first: false,
                stop: end.and_then(|off| self.period_stop(off, true)),
            });
        }
        Ok(periods)
    }
    fn now(&self) -> Result<u64> {
        Ok(self.now.load(SeqCst))
    }
    fn elapsed(&self) -> u64 {
        self.now.load(SeqCst) - EPOCH
    }
    fn sleep(&self, millis: u64) {
        self.now.fetch_add(millis, SeqCst);
    }
}

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "omb-acceptance-{}",
            crate::local::marker().unwrap()
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn config(&self, machine: &str) -> Config {
        let path = self.0.join("config.json");
        fs::write(
            &path,
            json!({
                "syntheticTarget":true,"publicOrigin":BOOKMARK,"ownerEmail":OWNER,
                "ownerKey":"o".repeat(43),"exportKey":"e".repeat(43),
                "boatCli":"/private/boat", "boatMachineId":machine,
                "boatProjectLabel":"fixture","boatTaskLabel":"synthetic",
                "boatIncarnationLabel": if machine == "bx_23456789" {
                    PRIMARY_INCARNATION
                } else {
                    REPLACEMENT_INCARNATION
                },
                "boatHoldFile":"/private/keep", "boatReadKey":"boat_fixture",
            })
            .to_string(),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        Config::load(&path).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn stock_starter_fixture() -> Value {
    json!({
        "id": "stock-starter", "name": "Keep an eye on my day",
        "botId": "bot", "prompt": crate::app::STOCK_STARTER_PROMPT,
        "enabled": true, "target": "bot", "runOn": "maus",
        "deliver": "brief", "access": "read-and-draft",
        "durationMinutes": 30, "timeoutMinutes": 15, "attachments": [],
        "checks": ["calendar", "mail", "runs"],
        "schedule": {"type": "interval", "everyMinutes": 15, "anchorAt": EPOCH},
        "createdAt": EPOCH - 900_000, "updatedAt": EPOCH - 900_000,
        "checkedAt": EPOCH - 500, "nextRunAt": EPOCH,
    })
}

#[test]
fn exercises_and_recovers_with_the_unchanged_stock_starter() {
    let dir = Temp::new();
    let state = State::open(&dir.0).unwrap();
    let io = Fixtures::new(Fault::None);
    let primary = dir.config("bx_23456789");
    let replacement = dir.config("bx_abcdefgh");
    let starter = stock_starter_fixture();
    io.inner.lock().unwrap().background_routines = vec![starter.clone()];
    assert_eq!(exercise(&io, &primary, &state), Ok(()));
    assert_eq!(
        io.inner.lock().unwrap().background_routines,
        vec![starter.clone()]
    );
    assert!(!dir.0.join("exercise.prewrite-rejected").exists());

    io.replacement();
    let mut modified = starter.clone();
    modified["enabled"] = json!(false);
    io.inner.lock().unwrap().background_routines = vec![modified];
    assert!(recovery(&io, &replacement, &state).is_err());
    assert_eq!(io.inner.lock().unwrap().posts, 1);

    let mut advanced = starter;
    advanced["checkedAt"] = json!(EPOCH + MINUTE);
    advanced["nextRunAt"] = json!(EPOCH + 900_000);
    io.inner.lock().unwrap().background_routines = vec![advanced.clone()];
    assert_eq!(recovery(&io, &replacement, &state), Ok(()));
    assert_eq!(recovery(&io, &replacement, &state), Ok(()));
    let home = io.inner.lock().unwrap();
    assert_eq!(home.posts, 2);
    assert_eq!(home.background_routines, vec![advanced]);
}

#[test]
fn refuses_nonstock_routines_before_any_acceptance_write() {
    for (field, value) in [
        ("/name", json!("an unrelated routine")),
        ("/botId", json!("another bot")),
        ("/enabled", json!(false)),
        ("/schedule/everyMinutes", json!(16)),
        ("/schedule/anchorAt", json!(EPOCH + 1)),
        ("/updatedAt", json!(EPOCH)),
        ("/checks", json!(["calendar"])),
        ("/prompt", json!("customized instructions")),
        ("/access", json!("full")),
        ("/attachments", json!([{"id":"unexpected"}])),
        ("/nextRunAt", Value::Null),
    ] {
        let dir = Temp::new();
        let state = State::open(&dir.0).unwrap();
        let primary = dir.config("bx_23456789");
        let io = Fixtures::new(Fault::None);
        let mut modified = stock_starter_fixture();
        *modified.pointer_mut(field).unwrap() = value;
        io.inner.lock().unwrap().background_routines = vec![modified];
        assert_eq!(
            exercise(&io, &primary, &state),
            Err("unexpected or modified stock Home routines"),
            "{field}"
        );
        assert_eq!(io.inner.lock().unwrap().posts, 0);
        assert!(dir.0.join("exercise.prewrite-rejected").exists());
        assert!(!dir.0.join("exercise.completed").exists());
        assert!(exercise(&io, &primary, &state).is_err());
    }
}

#[test]
fn refuses_duplicate_starters_and_added_execution_options() {
    let stock = stock_starter_fixture();
    let duplicate = [stock.clone(), stock.clone()];
    assert!(crate::app::stock_starter(&duplicate, "bot", &[]).is_err());
    for (field, value) in [
        ("script", json!({"code":"return 1"})),
        ("runOnStartup", json!(true)),
        ("accounts", json!({"gmail":"another-account"})),
        ("botIds", json!(["bot", "other"])),
    ] {
        let mut modified = stock.clone();
        modified[field] = value;
        assert!(
            crate::app::stock_starter(&[modified], "bot", &[]).is_err(),
            "{field}"
        );
    }
}

#[test]
fn exercises_and_recovers_the_same_bookmark() {
    let dir = Temp::new();
    let state = State::open(&dir.0).unwrap();
    let mut io = Fixtures::new(Fault::None);
    let primary = dir.config("bx_23456789");
    let replacement = dir.config("bx_abcdefgh");
    assert_eq!(exercise(&io, &primary, &state), Ok(()));
    assert_eq!(io.inner.lock().unwrap().posts, 1);
    assert!(recovery(&io, &primary, &state).is_err());
    io.replacement();
    io.fault = Fault::WrongReplacementMachine;
    assert_eq!(
        recovery(&io, &replacement, &state),
        Err("edge status did not bind the exact dedicated Boat sandbox"),
    );
    io.fault = Fault::None;
    let mut reused = dir.config("bx_abcdefgh");
    reused.boat_incarnation_label = PRIMARY_INCARNATION.into();
    assert!(recovery(&io, &reused, &state).is_err());
    reused.boat_incarnation_label = REPLACEMENT_INCARNATION.into();
    reused.boat_task_label = "other-task".into();
    assert!(recovery(&io, &reused, &state).is_err());
    assert_eq!(io.inner.lock().unwrap().login_posts, 2);
    assert_eq!(recovery(&io, &replacement, &state), Ok(()));
    assert_eq!(recovery(&io, &replacement, &state), Ok(()));
    assert_eq!(io.inner.lock().unwrap().posts, 2);
}

#[test]
fn joins_a_slow_cold_start_and_follows_the_local_pairing_redirect() {
    let dir = Temp::new();
    let state = State::open(&dir.0).unwrap();
    let primary = dir.config("bx_23456789");
    let io = Fixtures::new(Fault::SlowColdStart);
    assert_eq!(exercise(&io, &primary, &state), Ok(()));
    assert_eq!(io.inner.lock().unwrap().visits, 2);
}

#[test]
fn exercises_with_distant_background_alarms_on_a_stock_home() {
    let dir = Temp::new();
    let state = State::open(&dir.0).unwrap();
    let primary = dir.config("bx_23456789");
    let mut io = Fixtures::new(Fault::DistantNativeAlarm);
    let replacement = dir.config("bx_abcdefgh");
    assert_eq!(exercise(&io, &primary, &state), Ok(()));
    io.replacement();
    io.fault = Fault::RecoveryAlarmInsideWindow;
    assert_eq!(
        recovery(&io, &replacement, &state),
        Err("edge background alarm overlaps the fixed drill window"),
    );
    assert_eq!(io.inner.lock().unwrap().posts, 1);
    io.fault = Fault::DistantNativeAlarm;
    assert_eq!(recovery(&io, &replacement, &state), Ok(()));
}

#[test]
fn rejects_near_and_ambiguous_background_alarms() {
    for fault in [Fault::BaselineAlarmAtCutoff, Fault::FinalAlarmInsideWindow] {
        let dir = Temp::new();
        let state = State::open(&dir.0).unwrap();
        let primary = dir.config("bx_23456789");
        let io = Fixtures::new(fault);
        assert_eq!(
            exercise(&io, &primary, &state),
            Err("edge background alarm overlaps the fixed drill window"),
        );
        let expected_posts = u64::from(fault == Fault::FinalAlarmInsideWindow);
        assert_eq!(io.inner.lock().unwrap().posts, expected_posts);
        assert!(!dir.0.join("exercise.completed").exists());
    }
    for fault in [
        Fault::MissingAlarmField,
        Fault::DuplicateAlarmField,
        Fault::InvalidAlarmField,
    ] {
        let dir = Temp::new();
        let state = State::open(&dir.0).unwrap();
        let primary = dir.config("bx_23456789");
        let io = Fixtures::new(fault);
        assert_eq!(
            exercise(&io, &primary, &state),
            Err("read-only edge status unavailable or invalid"),
        );
        assert_eq!(io.inner.lock().unwrap().login_posts, 0);
    }
}

#[test]
fn exercises_with_unlinked_meter_periods_and_retains_both_stop_observations() {
    let dir = Temp::new();
    let state = State::open(&dir.0).unwrap();
    let primary = dir.config("bx_23456789");
    let io = Fixtures::new(Fault::OmittedLedgerStop);
    assert_eq!(exercise(&io, &primary, &state), Ok(()));
    for (name, id, lead) in [
        ("exercise.cold-stop", COLD_STOP, 121),
        ("exercise.scheduled-stop", SCHEDULED_STOP, 35),
    ] {
        let saved: Value = state.read(name).unwrap().unwrap();
        let ended = saved["receipt"]["ended_at"].as_u64().unwrap();
        assert_eq!(saved["receipt"]["id"], id);
        assert!(ended <= saved["off_observed_at"].as_u64().unwrap());
        assert_eq!(
            saved["receipt"]["requested_at"].as_u64(),
            Some(ended + 1 - 9_000 + lead)
        );
    }
}

#[test]
fn rejects_impossible_successes_and_records_no_recovery_checkpoint() {
    for (fault, error) in [
        (
            Fault::AnonymousWake,
            "edge resume requests and acceptances disagree with the drill",
        ),
        (
            Fault::SameSession,
            "the cold visits did not obtain two independent stock Home sessions",
        ),
        (
            Fault::ForeignRedirect,
            "owner login did not redirect to the same bookmark",
        ),
        (
            Fault::Guest,
            "stock Home did not return a current owner session",
        ),
        (
            Fault::BadCookie,
            "invalid or duplicate secure bookmark cookie",
        ),
        (
            Fault::WrongMachine,
            "edge status did not bind the exact dedicated Boat sandbox",
        ),
        (
            Fault::DuplicateEdgeResume,
            "edge resume requests and acceptances disagree with the drill",
        ),
        (
            Fault::MissingProviderResume,
            "Boat did not record exactly one cold resume",
        ),
        (
            Fault::DuplicateProviderResume,
            "Boat did not record exactly one cold resume",
        ),
        (
            Fault::NoScheduledWake,
            "scheduled wake missed the evidence window",
        ),
        (
            Fault::StopWithoutAlarm,
            "Home slept without the expected deadline-based routine alarm",
        ),
        (
            Fault::WrongAlarmLead,
            "Home slept without the expected deadline-based routine alarm",
        ),
        (
            Fault::MissingStop,
            "independent Boat stop receipt unavailable",
        ),
        (
            Fault::StaleStop,
            "Boat stop receipt was stale or outside the observed shutdown window",
        ),
        (
            Fault::WrongLedgerStop,
            "Boat wake period and independently confirmed stop disagree",
        ),
        (
            Fault::ExcessiveMeterLead,
            "Boat wake period and independently confirmed stop disagree",
        ),
        (
            Fault::ReusedStopId,
            "Boat wake and stop periods contradict the cold or unattended evidence",
        ),
        (
            Fault::StopEndsAfterOff,
            "Boat stop receipt was stale or outside the observed shutdown window",
        ),
        (
            Fault::EarlyWake,
            "Boat wake and stop periods contradict the cold or unattended evidence",
        ),
        (
            Fault::LateEffect,
            "routine did not persist exactly one quiet effect before the app visit",
        ),
        (
            Fault::WrongEffect,
            "routine did not persist exactly one quiet effect before the app visit",
        ),
        (
            Fault::DoubleEffect,
            "routine did not persist exactly one quiet effect before the app visit",
        ),
    ] {
        let dir = Temp::new();
        let state = State::open(&dir.0).unwrap();
        let primary = dir.config("bx_23456789");
        assert_eq!(
            exercise(&Fixtures::new(fault), &primary, &state),
            Err(error)
        );
        assert!(!dir.0.join("exercise.completed").exists());
    }
}

#[test]
fn lost_exercise_reply_cannot_replay_or_authorize_recovery() {
    let dir = Temp::new();
    let state = State::open(&dir.0).unwrap();
    let primary = dir.config("bx_23456789");
    let io = Fixtures::new(Fault::LostExerciseReply);
    assert!(exercise(&io, &primary, &state).is_err());
    assert!(exercise(&io, &primary, &state).is_err());
    assert_eq!(io.inner.lock().unwrap().posts, 1);
    assert!(!dir.0.join("exercise.completed").exists());
    assert!(!dir.0.join("exercise.prewrite-rejected").exists());
}

#[test]
fn recovery_reconciles_a_lost_reply_without_resending_and_rejects_missing_write() {
    for (fault, expected) in [
        (Fault::LostReplacementReply, true),
        (Fault::ReplacementDidNotWrite, false),
    ] {
        let dir = Temp::new();
        let state = State::open(&dir.0).unwrap();
        let primary = dir.config("bx_23456789");
        let replacement = dir.config("bx_abcdefgh");
        let mut io = Fixtures::new(Fault::None);
        exercise(&io, &primary, &state).unwrap();
        io.replacement();
        io.fault = fault;
        assert!(recovery(&io, &replacement, &state).is_err());
        let mut relabeled = dir.config("bx_abcdefgh");
        relabeled.boat_incarnation_label = "33333333-3333-4333-8333-333333333333".into();
        assert_eq!(
            recovery(&io, &relabeled, &state),
            Err("an interrupted recovery write belongs to a different replacement"),
        );

        assert_eq!(recovery(&io, &replacement, &state).is_ok(), expected);
        assert_eq!(io.inner.lock().unwrap().posts, 2);
        assert_eq!(dir.0.join("recovery.completed").exists(), expected);
    }
}

#[test]
fn protected_files_reject_permission_errors_symlinks_and_reentry() {
    let dir = Temp::new();
    let state = State::open(&dir.0).unwrap();
    assert!(State::open(&dir.0).is_err());
    let _ = dir.config("bx_23456789");
    let config_file = dir.0.join("config.json");
    let symlink_file = dir.0.join("symlink.json");
    symlink(&config_file, &symlink_file).unwrap();
    assert!(Config::load(&symlink_file).is_err());
    fs::set_permissions(&config_file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Config::load(&config_file).is_err());
    state.record("reserved", &true).unwrap();
    assert!(state.record("reserved", &false).is_err());
    assert_eq!(state.read::<bool>("reserved"), Ok(Some(true)));
}

#[test]
fn boat_lookup_distinguishes_the_replacement_from_the_retired_writer() {
    let dir = Temp::new();
    let mut config = dir.config("bx_abcdefgh");
    config.boat_cli = dir.0.join("boat");
    config.boat_hold_file = dir.0.join("keep");
    fs::write(
        &config.boat_cli,
        r#"#!/bin/sh
case " $* " in
    *" list --all --label project=fixture --label task=synthetic --label omb-incarnation=22222222-2222-4222-8222-222222222222 "*)
        printf '%s\n' '{"ok":true,"sandboxes":[{"id":"bx_abcdefgh","access":"owner","team":null,"labels":{"project":"fixture","task":"synthetic","omb-incarnation":"22222222-2222-4222-8222-222222222222"}}]}'
        ;;
    *" list --all --label project=fixture --label task=synthetic "*)
        printf '%s\n' '{"ok":true,"sandboxes":[{"id":"bx_23456789","access":"owner","team":null,"labels":{"project":"fixture","task":"synthetic","omb-incarnation":"11111111-1111-4111-8111-111111111111"}},{"id":"bx_abcdefgh","access":"owner","team":null,"labels":{"project":"fixture","task":"synthetic","omb-incarnation":"22222222-2222-4222-8222-222222222222"}}]}'
        ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&config.boat_cli, fs::Permissions::from_mode(0o700)).unwrap();
    let http = crate::app::Http::new();
    let boat = crate::boat::Boat {
        config: &config,
        http: &http,
    };
    assert_eq!(boat.guard(), Ok(()));
}

#[test]
fn boat_refuses_ambiguous_unowned_held_and_mismatched_incarnations() {
    let dir = Temp::new();
    let mut config = dir.config("bx_abcdefgh");
    config.boat_cli = dir.0.join("boat");
    config.boat_hold_file = dir.0.join("keep");
    fs::write(
        &config.boat_cli,
        r#"#!/bin/sh
case " $* " in
    *" list --all --label project=fixture --label task=synthetic --label omb-incarnation=22222222-2222-4222-8222-222222222222 "*)
        cat "$0.list"
        ;;
    *" info bx_abcdefgh "*) cat "$0.info" ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&config.boat_cli, fs::Permissions::from_mode(0o700)).unwrap();
    let http = crate::app::Http::new();
    let boat = crate::boat::Boat {
        config: &config,
        http: &http,
    };
    let sandbox = json!({
        "id":"bx_abcdefgh", "access":"owner", "team":null, "state":"ready",
        "labels":{"project":"fixture", "task":"synthetic", "omb-incarnation":REPLACEMENT_INCARNATION},
    });
    let list_path = dir.0.join("boat.list");
    let info_path = dir.0.join("boat.info");
    fs::write(&info_path, json!({"ok":true,"sandbox":sandbox}).to_string()).unwrap();
    assert_eq!(boat.machine(), Ok(Machine::Ready));

    let mut stopped = sandbox.clone();
    stopped["state"] = json!("stopped");
    stopped["snapshotAvailable"] = json!(true);
    stopped["stoppedAt"] = json!("2027-01-15T08:13:46.081Z");
    stopped["archiveAfter"] = Value::Null;
    stopped["stop"] = json!({"id": COLD_STOP, "status": "completed", "forced": false});
    fs::write(&info_path, stopped.to_string()).unwrap();
    let Machine::Off(observed) = boat.machine().unwrap() else {
        panic!("official CLI fixture should be fully stopped");
    };
    assert_eq!(observed.id, COLD_STOP);

    for list in [json!({"ok":true,"sandboxes":[sandbox]}), json!([sandbox])] {
        fs::write(&list_path, list.to_string()).unwrap();
        assert_eq!(boat.guard(), Ok(()));
    }
    for list in [
        json!({"ok":false,"sandboxes":[sandbox]}),
        json!({"ok":true,"sandboxes":[]}),
        json!({"ok":true,"sandboxes":[sandbox,sandbox]}),
    ] {
        fs::write(&list_path, list.to_string()).unwrap();
        assert!(boat.guard().is_err());
    }
    for (path, value) in [
        ("/id", json!("bx_23456789")),
        ("/access", json!("view")),
        ("/access", Value::Null),
        ("/team", json!({})),
        ("/labels/project", json!("other-project")),
        ("/labels/task", json!("other-task")),
        ("/labels/omb-incarnation", json!(PRIMARY_INCARNATION)),
        ("/labels/omb-incarnation", Value::Null),
    ] {
        let mut unrelated = sandbox.clone();
        *unrelated.pointer_mut(path).unwrap() = value;
        fs::write(&list_path, json!({"sandboxes":[unrelated]}).to_string()).unwrap();
        fs::write(&info_path, unrelated.to_string()).unwrap();
        let error = "Boat did not confirm the exact owned personal sandbox and incarnation labels";
        assert_eq!(boat.guard(), Err(error), "{path}");
        assert_eq!(boat.machine(), Err(error), "{path}");
    }

    fs::write(&list_path, json!([sandbox]).to_string()).unwrap();
    fs::write(&info_path, sandbox.to_string()).unwrap();
    fs::write(&config.boat_hold_file, "bx_23456789\n").unwrap();
    assert_eq!(boat.guard(), Ok(()));
    assert_eq!(boat.machine(), Ok(Machine::Ready));
    fs::write(&config.boat_hold_file, "bx_abcdefgh\n").unwrap();
    assert_eq!(
        boat.guard(),
        Err("a Boat hold covers the dedicated sandbox")
    );
    assert_eq!(
        boat.machine(),
        Err("a Boat hold covers the dedicated sandbox")
    );
}

#[test]
fn config_requires_the_operators_exact_incarnation_label() {
    let dir = Temp::new();
    let _ = dir.config("bx_23456789");
    let file = dir.0.join("config.json");
    let original: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for invalid in [
        Value::Null,
        json!("11111111-1111-5111-8111-111111111111"),
        json!("tag;unrelated"),
    ] {
        let mut config = original.clone();
        config["boatIncarnationLabel"] = invalid;
        fs::write(&file, config.to_string()).unwrap();
        assert!(Config::load(&file).is_err());
    }
    let mut without = original;
    without
        .as_object_mut()
        .unwrap()
        .remove("boatIncarnationLabel");
    fs::write(&file, without.to_string()).unwrap();
    assert!(Config::load(&file).is_err());
}

pub(crate) fn personal_limits() -> Value {
    json!({
        "canStart":true, "nextStartDollars":0, "activeSandboxes":0, "maxActiveSandboxes":5,
        "keepGoing":{"enabled":false,"mode":"wallet"}, "wallet":{"balanceDollars":12.5},
        "subscriptionRemainingSeconds":7200,
        "planIncluded":{"vmHours":10,"vmHoursRemaining":2,"periodEnd":"2099-12-31T23:59:59Z"},
        "starts":{"unlimited":false, "minute":{"limit":5,"used":2,"remaining":3},
            "hour":{"limit":50,"used":40,"remaining":10},"day":{"limit":100,"used":97,"remaining":3}},
        "machineTypes":[{"type":"default","available":true}]
    })
}

#[test]
fn boat_preflight_requires_the_personal_included_quote() {
    let dir = Temp::new();
    let mut config = dir.config("bx_abcdefgh");
    config.boat_cli = dir.0.join("boat");
    config.boat_hold_file = dir.0.join("keep");
    fs::write(
        &config.boat_cli,
        r#"#!/bin/sh
case " $* " in
    *" info bx_abcdefgh "*) cat "$0.info" ;;
    *" limits --all "*) cat "$0.limits" ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&config.boat_cli, fs::Permissions::from_mode(0o700)).unwrap();
    let http = crate::app::Http::new();
    let boat = crate::boat::Boat {
        config: &config,
        http: &http,
    };
    let info_path = dir.0.join("boat.info");
    let mut sandbox = json!({
        "id":"bx_abcdefgh","access":"owner","team":null,"billingMultiplier":1,
        "state":"stopped","stop":{"id":COLD_STOP,"status":"completed"},
        "stoppedAt":"2027-01-15T08:13:46.081Z","archiveAfter":null,"snapshotAvailable":true,
        "labels":{"project":"fixture","task":"synthetic","omb-incarnation":REPLACEMENT_INCARNATION},
    });
    fs::write(&info_path, json!({"ok":true,"sandbox":sandbox}).to_string()).unwrap();
    let path = dir.0.join("boat.limits");
    let good = personal_limits();
    fs::write(&path, good.to_string()).unwrap();
    assert_eq!(boat.budget(BudgetStage::ColdStart, 3600), Ok(()));
    for (field, bad) in [
        ("/starts/day", json!({"limit":100,"used":98,"remaining":2})),
        ("/planIncluded/periodEnd", json!("2000-01-01T00:00:00Z")),
        ("/keepGoing/enabled", json!(true)),
        ("/keepGoing", Value::Null),
        ("/keepGoing/mode", json!("invoice")),
        ("/activeSandboxes", json!(5)),
        ("/subscriptionRemainingSeconds", json!(3599)),
        ("/planIncluded/vmHoursRemaining", json!(0.9)),
        ("/wallet/balanceDollars", json!(-1)),
        ("/machineTypes/0/available", json!(false)),
        ("/nextStartDollars", json!(0.01)),
        ("/starts/hour", json!({"limit":50,"used":48,"remaining":3})),
    ] {
        let mut denied = good.clone();
        *denied.pointer_mut(field).unwrap() = bad;
        fs::write(&path, denied.to_string()).unwrap();
        assert!(
            boat.budget(BudgetStage::ColdStart, 3600).is_err(),
            "{field}"
        );
    }
    let mut denied = good;
    for status in [json!(false), Value::Null, json!("true")] {
        denied["ok"] = status;
        fs::write(&path, denied.to_string()).unwrap();
        assert!(boat.budget(BudgetStage::ColdStart, 3600).is_err());
    }

    let mut sole_slot = personal_limits();
    sole_slot["activeSandboxes"] = json!(1);
    sole_slot["maxActiveSandboxes"] = json!(1);
    sole_slot["canStart"] = json!(false);
    fs::write(&path, sole_slot.to_string()).unwrap();
    assert!(boat.budget(BudgetStage::ColdStart, 3600).is_err());
    assert!(boat.budget(BudgetStage::ReadySession, 1800).is_err());

    sandbox["state"] = json!("ready");
    sandbox["stoppedAt"] = Value::Null;
    fs::write(&info_path, json!({"ok":true,"sandbox":sandbox}).to_string()).unwrap();
    assert_eq!(boat.budget(BudgetStage::ReadySession, 1800), Ok(()));
    assert!(boat.budget(BudgetStage::ColdStart, 3600).is_err());

    let mut unquoted = sole_slot.clone();
    unquoted["nextStartDollars"] = Value::Null;
    fs::write(&path, unquoted.to_string()).unwrap();
    assert_eq!(boat.budget(BudgetStage::ReadySession, 1800), Ok(()));
    unquoted.as_object_mut().unwrap().remove("nextStartDollars");
    fs::write(&path, unquoted.to_string()).unwrap();
    assert!(boat.budget(BudgetStage::ReadySession, 1800).is_err());

    for (field, bad) in [
        ("/nextStartDollars", json!(0.01)),
        ("/starts/day", json!({"limit":100,"used":98,"remaining":2})),
        ("/subscriptionRemainingSeconds", json!(1800)),
        ("/activeSandboxes", json!(2)),
        ("/keepGoing/enabled", json!(true)),
    ] {
        let mut denied = sole_slot.clone();
        *denied.pointer_mut(field).unwrap() = bad;
        fs::write(&path, denied.to_string()).unwrap();
        assert!(
            boat.budget(BudgetStage::ReadySession, 1800).is_err(),
            "{field}"
        );
    }
}
