use crate::Adapter;
use std::io::{self, Error, ErrorKind};

#[allow(dead_code)]
#[path = "../../power/tests/support/mod.rs"]
mod power;

use power::{Command, PowerReport, Probe, Reply};

pub struct Plan {
    pub checked_at: u64,
    pub expires: u64,
    pub alarm: Option<u64>,
}

fn deadline(value: &str) -> io::Result<Option<u64>> {
    match value {
        "-" => Ok(None),
        _ => value
            .parse()
            .map(Some)
            .map_err(|_| Error::new(ErrorKind::InvalidData, "invalid nextDueAt")),
    }
}

pub fn prepare(adapter: &Adapter, generation: u64) -> io::Result<Option<Plan>> {
    let mut probe = Probe::new(10);
    let report = adapter.call(&["power"])?;
    let report = match report.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["200", state @ ("idle" | "busy"), due] => PowerReport {
            can_sleep: *state == "idle",
            deadline: deadline(due)?,
        },
        _ => return Err(Error::new(ErrorKind::InvalidData, "invalid power report")),
    };
    let Some(id) = probe.report(report) else {
        return Ok(None);
    };

    let start = adapter.now()?;
    let expires = start
        .checked_add(120)
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "invalid clock"))?;
    let response = adapter.call(&["sleep"])?;
    let reply = match response.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["200", "true", due] => Reply::Accepted {
            expires,
            deadline: deadline(due)?,
        },
        ["409", "busy"] => return Ok(None),
        _ => return Err(Error::new(ErrorKind::InvalidData, "invalid sleep response")),
    };
    let mut last = start;
    let mut advance = |probe: &mut Probe| -> io::Result<u64> {
        let now = adapter.now()?;
        if now < last {
            return Err(Error::new(ErrorKind::InvalidData, "clock moved backwards"));
        }
        last = now;
        probe.advance(now);
        Ok(now)
    };
    let received = advance(&mut probe)?;
    probe.reply(id, reply);
    if received >= expires {
        return Ok(None);
    }

    // Only the durable generation crosses the adapter boundary. The fresh
    // power probe numbers its single negotiation locally.
    let key = generation.to_string();
    if adapter.call(&["backup", &key])? != "verified" {
        return Err(Error::new(ErrorKind::InvalidData, "backup unverified"));
    }
    advance(&mut probe)?;
    let alarm = probe.backup(id, true);
    if let Some(alarm) = alarm {
        let at = alarm.at.to_string();
        if adapter.call(&["arm", &key, &at])? != format!("armed {key} {at}") {
            return Err(Error::new(ErrorKind::InvalidData, "alarm unconfirmed"));
        }
        advance(&mut probe)?;
        probe.confirmed(Some(alarm));
    }
    Ok((probe.boat.commands == [Command::Stop]).then_some(Plan {
        checked_at: last,
        expires,
        alarm: alarm.map(|a| a.at),
    }))
}
