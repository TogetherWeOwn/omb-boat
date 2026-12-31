# Visit a bookmark during shutdown

Run this disposable Linux probe from the repository root with Rust 1.89 or
later and a POSIX shell with GNU coreutils.

```sh
cargo test --locked --all-targets --manifest-path probes/visit-stop/Cargo.toml
```

The tests launch separate coordinator processes and a local command adapter.
They count resume attempts, accepted resumes, and deliveries to `home.test`.
They use synthetic state in temporary directories. No sockets, Home, Boat,
account, or real backup are involved.

## Try a committed stop

Use an empty directory for each experiment. The example runs the same fake
adapter as the tests. The writes to `machine` simulate provider events.

```sh
set -eu
cd probes/visit-stop
lab=$(mktemp -d)
trap 'rm -rf "$lab"' EXIT
install -m 700 tests/adapter.sh "$lab/adapter"
echo 100 > "$lab/clock"
echo 'running original' > "$lab/machine"
coordinate() {
    cargo run --quiet --locked --offline -- "$lab" "$lab/adapter" "$@"
}
coordinate sleep
coordinate visit a &
first=$!
coordinate visit b &
second=$!
echo off > "$lab/next"
mv "$lab/next" "$lab/machine"
until grep -q '^pending$' "$lab/machine"; do sleep 0.02; done
echo 'running replacement' > "$lab/next"
mv "$lab/next" "$lab/machine"
wait "$first"
wait "$second"
if test -f "$lab/resumes"; then cat "$lab/resumes"; fi
cat "$lab/deliveries"
```

Expect generation `1` once and both visit IDs at `home.test` on
`replacement`. For the cancellation case, replace the block from `echo off`
through the second `mv` with an atomic update to `cancelable`. Both visits
then reach `original` and the adapter creates no `resumes` file.

## Coordinator commands

Run `visit-stop DIR ADAPTER ACTION`. All processes for one synthetic Home
must share the same local directory and adapter. The coordinator resolves
the executable before changing to `DIR`.

* `sleep` negotiates one shutdown. The [power model](../power/tests/support/mod.rs)
  checks fresh consent, verified backup, and the exact alarm receipt.
  Its diagnostic output describes a proposed stop. Check the adapter's
  `calls` for actual dispatch. A visit can invalidate the plan before dispatch.
* `visit ID` prints `queued ID` after saving a new request. Success prints
  `served ID home.test TARGET`. Reusing an ID returns the saved receipt.
  Use a new ID for each distinct visit.
* `alarm GEN AT` wakes only for a matching, due alarm. Alarm and visitor
  demand share the same wake.
* `reconcile` resumes outstanding work after a restart or command failure.
  It can deliver queued visits even if both visitor processes died.
  Pending operations poll up to 200 times with 20 ms pauses. An error
  or exhausted polling budget exits nonzero. Fix the adapter and retry
  `reconcile` or the same visit.

## Adapter contract

Each invocation receives the words below as arguments. Return one UTF-8
reply on stdout and exit zero. Use nonzero for failure. IDs and targets
use ASCII letters, digits, dot, underscore, or hyphen. Times are unsigned
epoch seconds. `GEN` is the durable generation. `DUE` is the native
`nextDueAt` in seconds or `-` for null.

| Arguments | Reply |
| --- | --- |
| `now` | Current time |
| `power` | `200 idle DUE` or `200 busy DUE` |
| `sleep` | `200 true DUE` or `409 busy` |
| `backup GEN` | `verified` |
| `arm GEN AT` | `armed GEN AT` |
| `stop GEN`, `cancel GEN`, `resume GEN` | `accepted` |
| `inspect GEN` | `GEN pending`, `GEN cancelable`, `GEN off`, or `GEN running TARGET` |
| `health TARGET` | `starting` or `healthy` |
| `serve home.test ID TARGET` | `served` |
| `receipt home.test ID` | Exact saved line `home.test ID TARGET` with one trailing newline |

The coordinator reads the delivery receipt before recording success and
whenever a visitor retries a completed ID. The adapter must read the original
delivery without issuing another `serve` or consulting the current machine.
Missing, unreadable or conflicting evidence blocks success. Restore the
original evidence before retrying.

The adapter translates the [native power contract](../../docs/compatibility.md#power-is-a-negotiation).
Only idle, nonbusy reports qualify. Only the sleep response supplies the
alarm deadline. The probe subtracts ten seconds and limits consent to 120
seconds from the start of the sleep request. The fake replaces signed HTTP,
backup verification, scheduling, and bookmark forwarding with commands.

A file lock protects the journal across atomic replacements. A second lock
serializes dispatch and inspection while visits can queue during stop.
A preparation lock excludes overlapping sleep attempts. Effect commands
must keep stdin open until exit because it carries the dispatch lock.
Commands must finish promptly. The poll limit cannot interrupt a hung child.

Inspection must report pending while the outcome remains unknown. A final
running observation must identify the current target with no late stop
outstanding. After a lost reply, the provider must expose accepted work
before another inspection and deduplicate mutations by operation and
generation. Delivery must deduplicate by visit ID across lost acknowledgments.
The journal retains receipts for the lifetime of the experiment.

## Recover a truncated journal

If a command reports an invalid journal, stop the coordinators and preserve
the damaged directory. Restore the exact latest complete `journal` from a
trusted copy. Keep `journal.v2` and the adapter receipts. Run `reconcile` to
drain the queue without another client request. A later `visit ID` checks
the original receipt. Never promote `journal.tmp` or invent missing rows.

Each save keeps the generation, phase and visitor lines and appends
`# visits N`, where N counts pending visits and saved receipts together.
Every line must end in a newline. Under `state.lock`, the coordinator syncs
the temporary file, renames it over `journal`, and syncs the directory.
On the first save it then creates and syncs the empty `journal.v2` marker
and syncs the directory again before acknowledging the save. The marker
makes the footer mandatory even if a cut leaves a valid header or complete
rows. A missing journal or failed validation blocks adapter calls and saves.

On first read, the coordinator upgrades an intact legacy journal under the
same lock. If a crash leaves a complete journal with a footer but no marker,
the next reader checks the count and finishes the upgrade. Before the marker
exists, a clean cut that removes whole rows and leaves no footer looks
identical to a shorter legacy journal. No reader can infer the missing IDs.
Check suspect legacy data against an independent copy before migration.
