# Sleep coordinator probe

Run `cargo test --workspace --locked --offline --manifest-path probes/sleep/Cargo.toml`
from the repository root on Linux with Rust 1.89 or later. Each test creates
disposable command adapters and a private state directory. No service runs.

## Event loop

Open one `Coordinator` per home with an existing private directory, three
absolute executable paths and a wake lead in ticks. Reuse that directory
and those adapters after restart. The directory lock excludes other owners.

Supply monotonic synthetic ticks across restarts. Call `report` with native
eligibility. Only a positive report while awake can start preparation.
The report deadline is advisory. Prepare supplies the authoritative deadline,
including its removal. A new report before dispatch cancels the attempt.

While `needs_step()` is true, deliver queued events and call `step(now)`
with a fresh tick. Each step runs at most one foreground command. Continue
after adapter errors to drive cancellation or inspection. Retry pending
observations later. Reopen after a journal write failure.

A `visit` before dispatch cancels the attempt. Later visits wait for a
confirmed running machine. Read the cumulative visitor IDs with `served()`.
Deliver external alarms through `fire(generation, at, now)`. Only a matching
alarm at or after its scheduled tick can request a wake. Old alarms are inert.

## Fake command contract

Each row lists direct arguments and the required single LF-terminated stdout
line. Commands must exit successfully within five seconds with empty stderr.
They receive an empty environment and must leave stdin open, run in the
foreground and finish all work before returning.

| Adapter | Arguments | Reply |
| --- | --- | --- |
| Native | `prepare G` | `accepted G E D` |
| Backup | `backup G D` | `durable G D R` |
| Alarm | `arm G D A` | `confirmed G D A` |
| Native | `commit G E D R` | `committed G` or `refused G` |
| Native | `cancel G` | `cancelled G` |
| Native | `inspect G` | `pending G`, `running G` or `off G` |
| Native | `resume G` | `resumed G` |

G is the generation, E the exclusive expiry and D the deadline. Use canonical
unsigned decimal integers. A dash for D skips the alarm. Otherwise A is D
minus the lead and must still be in the future. R identifies a durable backup.
Receipt and visitor IDs use 1–256 ASCII letters, digits, dots, underscores or
hyphens. The values `-`, `.` and `..` are reserved.

The coordinator trusts the fake backup and alarm adapters to attest only
completed writes. Native commit is the stop boundary. It must atomically
refuse expired, revoked or changed grants, including intervening activity.
The probe cannot enforce those guarantees inside another program.

The journal records recovery actions before dispatch. Interrupted preparation
requires idempotent cancellation. An uncertain commit or resume requires
inspection. Report pending until the outcome is final. If an uncertain
commit left the machine off, the coordinator requests a wake even without
visitors. If it left the machine running, the coordinator cancels the grant.

## Verified backup integration

Run the [sleep and recovery drill](../sleep-recovery/README.md) to exercise
these commands against the SQLite writer and verified recovery store.
