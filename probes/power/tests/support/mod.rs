pub type Tick = u64;

#[derive(Debug, Clone, Copy)]
pub struct PowerReport {
    pub can_sleep: bool,
    pub deadline: Option<Tick>,
}

#[derive(Debug, Clone, Copy)]
pub enum Reply {
    Busy,
    Unknown,
    Accepted {
        expires: Tick,
        deadline: Option<Tick>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alarm {
    pub generation: u64,
    pub at: Tick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    Running,
    Off,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Stop,
    Inspect(Machine),
    Resume,
}

#[derive(Default)]
pub struct Boat {
    pub commands: Vec<Command>,
    pub served: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Awake,
    Asking,
    Backup { expires: Tick, alarm: Option<Alarm> },
    Confirm { expires: Tick, alarm: Alarm },
    Stopping,
    Off,
    Resuming,
}

// Survives a controller restart. A stop stays unresolved until Boat reports a final state.
#[derive(Default)]
struct Journal {
    unresolved_stop: bool,
    generation: u64,
    alarm: Option<Alarm>,
    visitors: Vec<&'static str>,
    wake: bool,
}

pub struct Probe {
    pub boat: Boat,
    now: Tick,
    lead: Tick,
    phase: Phase,
    saved: Journal,
}

impl Probe {
    pub fn new(lead: Tick) -> Self {
        Self {
            boat: Boat::default(),
            now: 0,
            lead,
            phase: Phase::Awake,
            saved: Journal::default(),
        }
    }

    pub fn advance(&mut self, to: Tick) {
        assert!(to >= self.now);
        self.now = to;
    }

    fn command(&mut self, command: Command) {
        println!("{} Boat {command:?}", self.now);
        self.boat.commands.push(command);
    }

    pub fn report(&mut self, report: PowerReport) -> Option<u64> {
        println!(
            "{} report can_sleep={} deadline={:?}",
            self.now, report.can_sleep, report.deadline
        );
        if !matches!(self.phase, Phase::Awake) || !report.can_sleep {
            return None;
        }
        self.saved.generation += 1;
        self.phase = Phase::Asking;
        Some(self.saved.generation)
    }

    pub fn reply(&mut self, generation: u64, reply: Reply) {
        println!("{} reply #{generation} {reply:?}", self.now);
        if generation != self.saved.generation || !matches!(self.phase, Phase::Asking) {
            return;
        }
        self.phase = match reply {
            Reply::Accepted { expires, deadline } if expires > self.now => {
                let alarm = deadline.map(|due| Alarm {
                    generation,
                    at: due.saturating_sub(self.lead),
                });
                Phase::Backup { expires, alarm }
            }
            _ => Phase::Awake,
        };
    }

    pub fn backup(&mut self, generation: u64, verified: bool) -> Option<Alarm> {
        println!("{} backup #{generation} verified={verified}", self.now);
        let Phase::Backup { expires, alarm } = self.phase else {
            return None;
        };
        if generation != self.saved.generation {
            return None;
        }
        self.phase = Phase::Awake;
        if !verified || self.now >= expires {
            return None;
        }
        match alarm {
            Some(a) if a.at > self.now => {
                println!("{} arm {a:?}", self.now);
                self.phase = Phase::Confirm { expires, alarm: a };
                Some(a)
            }
            Some(_) => None,
            None => {
                self.stop(None);
                None
            }
        }
    }

    pub fn confirmed(&mut self, receipt: Option<Alarm>) {
        println!("{} alarm receipt {receipt:?}", self.now);
        let Phase::Confirm { expires, alarm } = self.phase else {
            return;
        };
        self.phase = Phase::Awake;
        if receipt == Some(alarm) && self.now < expires && self.now < alarm.at {
            self.stop(Some(alarm));
        }
    }

    fn stop(&mut self, alarm: Option<Alarm>) {
        self.saved.alarm = alarm;
        self.saved.unresolved_stop = true;
        self.phase = Phase::Stopping;
        self.command(Command::Stop);
    }

    pub fn visit(&mut self, visitor: &'static str) {
        println!("{} visit {visitor}", self.now);
        self.saved.visitors.push(visitor);
        self.wake();
    }

    pub fn fire(&mut self, alarm: Alarm) {
        println!("{} fire {alarm:?}", self.now);
        if self.saved.alarm == Some(alarm) && self.now >= alarm.at {
            self.wake();
        }
    }

    fn wake(&mut self) {
        self.saved.alarm = None;
        match self.phase {
            Phase::Stopping => self.saved.wake = true,
            Phase::Off => {
                self.phase = Phase::Resuming;
                self.command(Command::Resume);
            }
            Phase::Resuming => {}
            _ => self.ready(),
        }
    }

    fn ready(&mut self) {
        self.phase = Phase::Awake;
        self.saved.wake = false;
        self.saved.alarm = None;
        for visitor in self.saved.visitors.drain(..) {
            println!("{} served {visitor} at home.test", self.now);
            self.boat.served.push(visitor);
        }
    }

    pub fn resumed(&mut self) {
        assert!(matches!(self.phase, Phase::Resuming));
        self.ready();
    }

    pub fn restart(mut self, observed: Machine) -> Self {
        println!("{} restart", self.now);
        assert!(self.saved.unresolved_stop);
        self.phase = Phase::Stopping;
        self.reconcile(observed);
        self
    }

    pub fn reconcile(&mut self, observed: Machine) {
        assert!(matches!(self.phase, Phase::Stopping));
        self.command(Command::Inspect(observed));
        self.saved.unresolved_stop = observed == Machine::Pending;
        match observed {
            Machine::Pending => {}
            Machine::Running => self.ready(),
            Machine::Off => {
                self.phase = Phase::Off;
                if self.saved.wake {
                    self.wake();
                }
            }
        }
    }
}
