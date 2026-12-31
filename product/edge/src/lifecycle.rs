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
                if !visit
                    || matches!(self.phase, Phase::Resuming{stopped_at:previous} if stopped_at<=previous)
                {
                    return Ok(false);
                }
                io.capacity(true, until).await?;
                self.phase = Phase::Resuming { stopped_at };
                self.save(io)?;
                io.sync().await?;
                let r = io
                    .boat(
                        "POST",
                        "/resume",
                        Some(json!({"ttlSeconds":TTL_SECONDS})),
                        until,
                    )
                    .await?;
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

#[wasm_bindgen]
pub async fn reconcile(io: Io, visit: bool) -> Result<bool> {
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
    state.save(&io)?;
    io.arm((now + 60_000) as f64).await?;
    if expired && visit {
        return Err(JsValue::NULL);
    }
    let until = if expired {
        now + 15_000
    } else {
        (now + 15_000).min(since + 90_000)
    };
    let ready = state.check(&io, until, visit).await?;
    if io.ms() >= until || io.ms() < now {
        return Err(JsValue::NULL);
    }
    if !ready && !expired {
        io.arm((io.ms() + 5_000) as f64).await?;
    }
    Ok(ready)
}
