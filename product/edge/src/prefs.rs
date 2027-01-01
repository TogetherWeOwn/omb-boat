use crate::transport::{Io, Result};
use serde::{Deserialize, Deserializer, Serialize};
use wasm_bindgen::JsValue;

const KEY: &str = "powerPrefs/v1";
const TWO_HOURS: i64 = 120 * 60_000;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PowerPrefs {
    idle_minutes: u16,
    stay_awake_until: Option<i64>,
}

impl Default for PowerPrefs {
    fn default() -> Self {
        Self {
            idle_minutes: 10,
            stay_awake_until: None,
        }
    }
}

// Absence preserves the field. Explicit null, strings and fractions are invalid.
fn minutes<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<u16>, D::Error> {
    u16::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Update {
    #[serde(default, deserialize_with = "minutes")]
    idle_minutes: Option<u16>,
    #[serde(default, deserialize_with = "minutes")]
    stay_awake_minutes: Option<u16>,
}

impl PowerPrefs {
    fn normalized(mut self, now: i64) -> Option<Self> {
        if !matches!(self.idle_minutes, 5 | 10 | 30) {
            return None;
        }
        self.stay_awake_until = self
            .stay_awake_until
            .filter(|&end| end > now)
            .map(|end| end.min(now.saturating_add(TWO_HOURS)));
        Some(self)
    }

    fn stored(io: &Io) -> Result<Self> {
        io.read(KEY)?.map_or(Ok(Self::default()), |raw| {
            serde_json::from_str(&raw).map_err(|_| JsValue::NULL)
        })
    }

    pub fn load(io: &Io) -> Result<Self> {
        Self::stored(io)?.normalized(io.ms()).ok_or(JsValue::NULL)
    }

    // Only lifecycle checks may clean up deadlines. Quiet reads stay read-only.
    pub fn reconcile(io: &Io) -> Result<Self> {
        let stored = Self::stored(io)?;
        let prefs = stored.normalized(io.ms()).ok_or(JsValue::NULL)?;
        // Persist the cap once, so a clock rollback cannot create a sliding hold.
        if stored != prefs {
            prefs.save(io)?;
        }
        Ok(prefs)
    }

    pub fn save(self, io: &Io) -> Result<()> {
        io.write(
            KEY,
            &serde_json::to_string(&self).map_err(|_| JsValue::NULL)?,
        )
    }

    pub fn update(mut self, body: &str, now: i64) -> Option<Self> {
        if !body.trim_start().starts_with('{') {
            return None;
        }
        let update: Update = serde_json::from_str(body).ok()?;
        if update.idle_minutes.is_none() && update.stay_awake_minutes.is_none() {
            return None;
        }
        if let Some(idle) = update.idle_minutes {
            self.idle_minutes = idle;
        }
        if let Some(minutes) = update.stay_awake_minutes {
            self.stay_awake_until = match minutes {
                0 => None,
                120 => Some(now.checked_add(TWO_HOURS)?),
                _ => return None,
            };
        }
        self.normalized(now)
    }

    pub fn idle(self) -> Result<omb_home::IdleMinutes> {
        omb_home::IdleMinutes::new(self.idle_minutes).map_err(|_| JsValue::NULL)
    }

    pub fn idle_ms(self) -> i64 {
        i64::from(self.idle_minutes) * 60_000
    }

    pub fn allows_sleep(self) -> bool {
        self.stay_awake_until.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_is_bounded_even_after_rollback_and_expires_at_deadline() {
        let prefs = PowerPrefs::default()
            .update(r#"{"stayAwakeMinutes":120}"#, 100)
            .unwrap();
        assert_eq!(prefs.stay_awake_until, Some(TWO_HOURS + 100));
        assert_eq!(
            prefs.normalized(10).unwrap().stay_awake_until,
            Some(TWO_HOURS + 10)
        );
        assert!(!prefs.normalized(TWO_HOURS + 99).unwrap().allows_sleep());
        assert!(prefs.normalized(TWO_HOURS + 100).unwrap().allows_sleep());
        let changed = prefs.update(r#"{"idleMinutes":30}"#, 200).unwrap();
        assert_eq!(changed.stay_awake_until, prefs.stay_awake_until);
        assert!(
            changed
                .update(r#"{"stayAwakeMinutes":0}"#, 300)
                .unwrap()
                .allows_sleep()
        );
    }
}
