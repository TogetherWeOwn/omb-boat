# Durable alarm probe

One Linux directory holds one home's latest accepted alarm. Each command
runs once and exits. A caller supplies the clock and invokes `due` even
when nobody visits. The probe needs no OpenMausBot installation or service.

## Run with disposable data

From the repository root, use Rust 1.89 or newer. The example uses a
directory as the wake effect. Repeating the same key creates no second
directory.

```sh
cargo test --offline --locked --manifest-path probes/alarm/Cargo.toml
(
	set -eu
	d=$(mktemp -d)
	trap 'rm -rf "$d"' EXIT
	mkdir "$d/state"
	printf '%s\n' '#!/bin/sh' 'mkdir -p "$(dirname "$0")/$1"' > "$d/wake"
	chmod +x "$d/wake"
	alarm_probe() {
		cargo run --quiet --offline --locked --manifest-path probes/alarm/Cargo.toml -- "$d/state" "$@"
	}
	alarm_probe accept 1 100 7
	alarm_probe status
	alarm_probe due 1 93 92 "$d/wake"  # early
	alarm_probe due 1 93 93 "$d/wake"  # delivered 1 93
	test -d "$d/alarm-1-93"
	alarm_probe accept 2 null 7
	alarm_probe due 1 93 100 "$d/wake" # stale
)
```

## Input and receipts

Use the [native sleep reply](../../docs/compatibility.md#power-is-a-negotiation)
as modeled by [the power probe](../power/tests/support/mod.rs). The caller
passes the fresh `nextDueAt` from HTTP 200 with `ok: true`. Ignore the
earlier power snapshot. A refusal, missing field, or unknown result gives
no consent. Never convert one to `null` or calculate a routine schedule.

```text
alarm DIR accept GENERATION nextDueAt|null LEAD
alarm DIR status
alarm DIR due GENERATION AT NOW WAKE
ALARM_SHOW_RECOVERY=1 alarm DIR status
alarm DIR recover GENERATION AT NOW WAKE
```

Use unsigned 64-bit integers. Times are milliseconds on the same timeline.
Assign increasing generations per home in request order and preserve them
across restarts. A higher accepted generation replaces any previous state,
even if the deadline moves later. The alarm identity is the generation and
`AT = max(0, nextDueAt - LEAD)`. Repeating that identity returns its current
receipt. Older generations and conflicting identities fail. An accepted
`null` cancels the alarm and retains the generation.

`status` prints `empty` or the saved receipt. After restart, use the saved
generation and AT for the next callback.

| Receipt | Meaning |
| --- | --- |
| `armed G AT` | Call `due` at or after AT. |
| `cancelled G` | No wake is scheduled. |
| `retry G AT COUNT AFTER` | COUNT attempts charged. Call `due` again at or after AFTER with the original AT. |
| `delivered G AT` | The receiver acknowledged the wake. Replays return this receipt. |
| `exhausted G AT` | The immediate attempts ran out. Check status with `ALARM_SHOW_RECOVERY=1`. |
| `recovery G AT STEP AFTER` | Call `recover` at or after AFTER with the original AT. |

`due` returns `stale` for a mismatched or absent alarm and `early` before
the eligible time. Both exit successfully without dispatch. Invalid input,
storage errors, failed delivery, and exhausted delivery attempts exit
nonzero. Read `status` after an interrupted command or delivery failure.

The controller owns consent expiry, backup, and machine state. Keep the
machine awake unless consent still holds, backup succeeded, and the receipt
matches the expected future alarm or explicit cancellation.

## Delivery and recovery

Use a dedicated existing directory on a local filesystem with advisory
locks, atomic rename, and directory sync. The CLI locks the directory
through delivery. It syncs `alarm.tmp`, replaces `alarm`, then syncs the
directory before confirmation. A crash releases the lock. The next writer
discards abandoned staging data. Preserve the directory and its record
even after cancellation or delivery.

Each eligible call charges one attempt durably before invoking
`WAKE alarm-G-AT` directly. Exit zero acknowledges delivery. The CLI kills
the direct child after five seconds. Use a foreground receiver that does
not call back into the same store. Retry delays are 1 and 2 seconds from
the supplied NOW. A retry deadline of `u64::MAX` is valid. If the full
delay would exceed that limit, the current attempt is the last one.

Before the third attempt, the CLI saves a recovery deadline four seconds
after NOW. Plain status and repeated acceptance report `exhausted` and
`due` refuses further attempts. The timer sets `ALARM_SHOW_RECOVERY=1`
on status to read the saved deadline. If that still reports `exhausted`,
the delay overflowed or the record predates recovery. Reconcile those
records with the receiver.

Each eligible `recover` saves the next deadline before sending the same
key. The delay doubles from 4 seconds at step 0 to 64 seconds at step 4
and stays there. The same overflow rule applies. A successful send stores
`delivered`. Both commands check the current generation, AT, phase and
deadline under the directory lock.

The receiver must durably deduplicate the key within the home and return
success for repeats. A crash can leave a receiver running or lose its
acknowledgement. Cancellation prevents future claims but cannot retract a
dispatched wake. The tests kill the sender before and after a synthetic
effect and check delivery across separate CLI processes.
