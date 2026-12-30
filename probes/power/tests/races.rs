mod support;
use support::{Alarm, Command::*, Machine::*, PowerReport, Probe, Reply::*, Tick};

const IDLE: PowerReport = PowerReport {
    can_sleep: true,
    deadline: Some(50),
};

fn accept(p: &mut Probe, deadline: Option<Tick>) -> u64 {
    let id = p.report(IDLE).unwrap();
    p.reply(
        id,
        Accepted {
            expires: 20,
            deadline,
        },
    );
    id
}

fn arm(p: &mut Probe) -> Alarm {
    let id = accept(p, Some(100));
    p.backup(id, true).unwrap()
}

#[test]
fn simultaneous_visits_and_alarm_share_one_resume_in_every_order() {
    for order in ["ab!", "a!b", "!ab", "!ba", "b!a", "ba!"] {
        let mut p = Probe::new(7);
        let alarm = arm(&mut p);
        assert_eq!(alarm.at, 93);
        p.confirmed(Some(alarm));
        p.reconcile(Off);
        p.advance(93);
        for event in order.chars() {
            match event {
                '!' => p.fire(alarm),
                'a' => p.visit("a"),
                _ => p.visit("b"),
            }
        }
        assert!(p.boat.served.is_empty());
        assert_eq!(p.boat.commands, [Stop, Inspect(Off), Resume]);
        p.resumed();
        p.boat.served.sort();
        assert_eq!(p.boat.served, ["a", "b"]);
    }
}

#[test]
fn changed_deadline_wakes_without_visitors_and_rejects_stale_alarm() {
    let mut p = Probe::new(10);
    let old = arm(&mut p);
    p.confirmed(Some(old));
    p.reconcile(Off);
    p.visit("a");
    p.resumed();
    let current = arm(&mut p);
    assert_eq!(current.at, 90);
    p.confirmed(Some(current));
    p.reconcile(Off);
    p.advance(89);
    p.fire(current);
    p.advance(90);
    p.fire(old);
    assert_eq!(
        p.boat.commands,
        [Stop, Inspect(Off), Resume, Stop, Inspect(Off)]
    );
    p.fire(current);
    p.fire(current);
    assert_eq!(
        p.boat.commands,
        [Stop, Inspect(Off), Resume, Stop, Inspect(Off), Resume]
    );
}

#[test]
fn removed_deadline_allows_sleep_without_an_alarm() {
    let mut p = Probe::new(10);
    let id = accept(&mut p, None);
    assert_eq!(p.backup(id, true), None);
    p.reconcile(Off);
    p.advance(50);
    p.fire(Alarm {
        generation: id,
        at: 40,
    });
    assert_eq!(p.boat.commands, [Stop, Inspect(Off)]);
    p.visit("a");
    assert_eq!(p.boat.commands, [Stop, Inspect(Off), Resume]);
}

#[test]
fn busy_unknown_or_missing_consent_never_stops() {
    let mut p = Probe::new(10);
    assert_eq!(
        p.report(PowerReport {
            can_sleep: false,
            ..IDLE
        }),
        None
    );
    for reply in [Busy, Unknown] {
        let id = p.report(IDLE).unwrap();
        p.reply(id, reply);
        p.backup(id, true);
    }
    let id = p.report(IDLE).unwrap();
    p.reply(
        id - 1,
        Accepted {
            expires: 20,
            deadline: None,
        },
    );
    p.backup(id, true);
    assert!(p.boat.commands.is_empty());
    p.visit("a");
    assert_eq!(p.boat.served, ["a"]);
}

#[test]
fn failed_backup_or_unconfirmed_alarm_keeps_home_running() {
    let mut p = Probe::new(10);
    let id = accept(&mut p, None);
    p.backup(id, false);
    let alarm = arm(&mut p);
    assert!(p.boat.commands.is_empty());
    p.confirmed(None);
    p.confirmed(Some(alarm));
    arm(&mut p);
    p.confirmed(Some(alarm));
    assert!(p.boat.commands.is_empty());
    p.visit("a");
    assert_eq!(p.boat.served, ["a"]);
}

#[test]
fn consent_expires_during_backup_or_alarm_confirmation() {
    let mut p = Probe::new(10);
    let id = accept(&mut p, None);
    p.advance(20);
    p.backup(id, true);
    assert!(p.boat.commands.is_empty());

    let mut p = Probe::new(10);
    let alarm = arm(&mut p);
    p.advance(20);
    p.confirmed(Some(alarm));
    assert!(p.boat.commands.is_empty());
}

#[test]
fn wake_already_due_prevents_stop() {
    let mut p = Probe::new(10);
    let id = accept(&mut p, Some(5));
    assert_eq!(p.backup(id, true), None);
    assert!(p.boat.commands.is_empty());
}

#[test]
fn visit_cancels_before_dispatch_and_waits_after_dispatch() {
    let mut p = Probe::new(10);
    let alarm = arm(&mut p);
    p.visit("a");
    p.confirmed(Some(alarm));
    assert!(p.boat.commands.is_empty());
    assert_eq!(p.boat.served, ["a"]);

    let alarm = arm(&mut p);
    p.confirmed(Some(alarm));
    p.visit("b");
    assert_eq!(p.boat.commands, [Stop]);
    assert_eq!(p.boat.served, ["a"]);
    p.reconcile(Off);
    p.resumed();
    assert_eq!(p.boat.commands, [Stop, Inspect(Off), Resume]);
    assert_eq!(p.boat.served, ["a", "b"]);
}

#[test]
fn restart_reconciles_unknown_stop_before_acting() {
    for outcome in [Running, Off] {
        let mut p = Probe::new(10);
        let alarm = arm(&mut p);
        p.confirmed(Some(alarm));
        p.visit("a");
        let mut p = p.restart(Pending);
        p.visit("b");
        assert_eq!(p.report(IDLE), None);
        assert_eq!(p.boat.commands, [Stop, Inspect(Pending)]);
        assert!(p.boat.served.is_empty());
        p.reconcile(outcome);
        if outcome == Off {
            assert_eq!(
                p.boat.commands,
                [Stop, Inspect(Pending), Inspect(Off), Resume]
            );
            p.resumed();
        } else {
            assert_eq!(p.boat.commands, [Stop, Inspect(Pending), Inspect(Running)]);
        }
        assert_eq!(p.boat.served, ["a", "b"]);
    }
}

#[test]
fn alarm_during_unresolved_stop_survives_another_restart() {
    let mut p = Probe::new(10);
    let alarm = arm(&mut p);
    p.confirmed(Some(alarm));
    let mut p = p.restart(Pending);
    p.advance(90);
    p.fire(alarm);
    let mut p = p.restart(Off);
    p.fire(alarm);
    assert_eq!(
        p.boat.commands,
        [Stop, Inspect(Pending), Inspect(Off), Resume]
    );
}
