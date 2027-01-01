//! Observed controller time, never an estimate of provider charges.
use crate::transport::{Io, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use wasm_bindgen::JsValue;

const KEY: &str = "ledger/v1";
const DAY: i64 = 86_400_000;
const LIMIT: usize = 512;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Interval {
    start_ms: i64,
    end_ms: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    since: i64,
    intervals: VecDeque<Interval>,
}

impl Ledger {
    fn new(now: i64) -> Self {
        Self {
            since: now,
            intervals: VecDeque::new(),
        }
    }

    fn observe(&mut self, now: i64, awake: bool) {
        let cutoff = now - 30 * DAY;
        while self
            .intervals
            .front()
            .is_some_and(|i| i.end_ms.is_some_and(|end| end <= cutoff))
        {
            self.intervals.pop_front();
        }
        let last = self.intervals.back_mut();
        if let Some(open) = last.filter(|i| i.end_ms.is_none()) {
            if !awake {
                open.end_ms = Some(now.max(open.start_ms));
            }
        } else if awake {
            // A backwards clock must not overlap a previously closed interval.
            let previous = self
                .intervals
                .back()
                .and_then(|i| i.end_ms)
                .unwrap_or(self.since);
            self.intervals.push_back(Interval {
                start_ms: now.max(previous),
                end_ms: None,
            });
            if self.intervals.len() > LIMIT {
                // Don't count evicted awake time as sleep.
                self.since = self.intervals.pop_front().unwrap().end_ms.unwrap();
            }
        }
    }

    fn usage(&self, now: i64) -> Value {
        let duration = |days| (now - self.since).clamp(0, days * DAY);
        let awake = |days| {
            let since = now - duration(days);
            self.intervals
                .iter()
                .map(|i| {
                    let end = i.end_ms.unwrap_or(now).min(now);
                    (end - i.start_ms.max(since)).max(0)
                })
                .sum::<i64>()
        };
        let tracked = duration(30);
        let total = awake(30);
        let sleep = if tracked > 0 {
            100.0 * (tracked - total) as f64 / tracked as f64
        } else {
            0.0
        };
        json!({
            "awakeMs24h":awake(1), "awakeMs7d":awake(7), "awakeMs30d":total,
            "trackedMs30d":tracked, "sleepPercent30d":sleep,
            "intervals":self.intervals.iter().filter(|i| i.start_ms <= now && i.end_ms.is_none_or(|end| end > now - 30 * DAY)).count()
        })
    }
}

fn load(io: &Io) -> Result<Ledger> {
    io.read(KEY)?.map_or_else(
        || Ok(Ledger::new(io.ms())),
        |text| serde_json::from_str(&text).map_err(|_| JsValue::NULL),
    )
}

pub fn observe(io: &Io, awake: bool) -> Result<()> {
    let mut ledger = load(io)?;
    let count = ledger.intervals.len();
    let open = ledger.intervals.back().is_some_and(|i| i.end_ms.is_none());
    ledger.observe(io.ms(), awake);
    if open != awake || count != ledger.intervals.len() {
        io.write(
            KEY,
            &serde_json::to_string(&ledger).map_err(|_| JsValue::NULL)?,
        )?;
    }
    Ok(())
}

pub fn usage(io: &Io) -> Result<Value> {
    Ok(load(io)?.usage(io.ms()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_windows_clip_open_and_closed_intervals() {
        let mut ledger = Ledger::new(0);
        ledger.observe(0, true);
        ledger.observe(2 * DAY, false);
        ledger.observe(23 * DAY, true);
        ledger.observe(25 * DAY, false);
        ledger.observe(30 * DAY, true);
        ledger.observe(31 * DAY, true);
        assert_eq!(
            ledger.usage(31 * DAY),
            json!({
                "awakeMs24h":DAY,"awakeMs7d":2*DAY,"awakeMs30d":4*DAY,
                "trackedMs30d":30*DAY,"sleepPercent30d":100.0*26.0/30.0,"intervals":3
            })
        );
        ledger.observe(32 * DAY, false);
        assert_eq!(ledger.intervals.len(), 2);
        ledger.observe(70 * DAY, false);
        assert!(ledger.intervals.is_empty());
        assert_eq!(ledger.usage(70 * DAY)["sleepPercent30d"], 100.0);
    }

    #[test]
    fn rollback_and_repeated_observations_cannot_overlap_or_go_negative() {
        let mut ledger = Ledger::new(100);
        for (now, awake) in [
            (100, true),
            (150, true),
            (200, false),
            (110, true),
            (90, false),
            (95, false),
            (120, true),
        ] {
            ledger.observe(now, awake);
        }
        assert_eq!(ledger.usage(90)["awakeMs30d"], 0);
        assert_eq!(ledger.usage(150)["awakeMs30d"], 50);
        assert_eq!(ledger.usage(250)["awakeMs30d"], 150);
        assert_eq!(ledger.intervals.len(), 3);
    }

    #[test]
    fn eviction_reduces_the_tracked_window() {
        let mut ledger = Ledger::new(0);
        for i in 0..600 {
            ledger.observe(i * 2, true);
            ledger.observe(i * 2 + 1, false);
        }
        assert_eq!(ledger.intervals.len(), LIMIT);
        assert_eq!(ledger.usage(1200)["trackedMs30d"], 1025);
        assert_eq!(ledger.usage(1200)["awakeMs30d"], 512);
    }
}
