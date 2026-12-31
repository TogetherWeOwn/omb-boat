use crate::{
    boat::{Machine, TTL_SECONDS},
    transport::{Io, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use wasm_bindgen::prelude::*;

#[derive(Default, Serialize, Deserialize)]
enum Phase {
    #[default]
    Awake,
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
    waiting_since: Option<i64>,
    last_start: Option<i64>,
}

impl State {
    fn save(&self, io: &Io) -> Result<()> {
        io.write(
            "state",
            &serde_json::to_string(self).map_err(|_| JsValue::NULL)?,
        )
    }

    async fn check(&mut self, io: &Io, until: i64, visit: bool) -> Result<bool> {
        let expiry = match io.machine(until).await? {
            Machine::Off { stopped_at } => {
                if !visit {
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
                if io.ms() + 1000 >= until {
                    return Err(JsValue::NULL);
                }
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
                    self.phase = Phase::Awake;
                    self.save(io)?;
                    return Err(JsValue::NULL);
                }
                return Ok(false);
            }
            Machine::Starting | Machine::Stopping => return Ok(false),
            Machine::Ready { expires } => expires,
        };
        if expiry < io.ms() + 420_000 {
            io.capacity(false, until).await?;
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
        if io.healthy(until).await {
            io.power(until).await?;
            self.phase = Phase::Awake;
            self.waiting_since = None;
            self.last_start = None;
            self.save(io)?;
            return Ok(true);
        }
        if self.last_start.is_none_or(|t| io.ms() - t >= 60_000) {
            self.last_start = Some(io.ms());
            self.save(io)?;
            io.sync().await?;
            io.boat(
                "POST",
                "/commands",
                Some(json!({"command":"/home/user/omb/bin/omb-runtime start","detached":true})),
                until,
            )
            .await?;
        }
        Ok(false)
    }
}

async fn reconcile(io: &Io, visit: bool) -> Result<bool> {
    let mut state: State = match io.read("state")? {
        Some(text) => serde_json::from_str(&text).map_err(|_| JsValue::NULL)?,
        None if visit => State::default(),
        None => return Ok(false),
    };
    let now = io.ms();
    let since = *state.waiting_since.get_or_insert(now);
    let expired = !(since..since + 90_000).contains(&now);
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
        (now + 15_000).min(since + 90_000)
    };
    let ready = state.check(io, until, visit).await?;
    if io.ms() >= until || io.ms() < now {
        return Err(JsValue::NULL);
    }
    if !ready && !expired {
        io.arm((io.ms() + 5_000) as f64).await?;
    }
    Ok(ready)
}

use std::cell::Cell;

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
        if !crate::http::configured(&io) {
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
        if self.busy.replace(true) {
            return Ok(false);
        }
        self.ready_until.set(0);
        let result = reconcile(&io, visit).await;
        self.busy.set(false);
        if matches!(result, Ok(true)) {
            self.ready_until.set(io.ms() + 10_000);
        }
        result
    }

    pub fn status(&self, io: &Io) -> Result<String> {
        Ok(json!({
            "resumeRequests":counter(io,"resumeRequests")?,
            "resumeAccepted":counter(io,"resumeAccepted")?,
            "stopRequests":counter(io,"stopRequests")?,
            "paused":false, "generation":0, "wakeAt":null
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
