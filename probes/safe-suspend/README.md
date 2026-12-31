# Exercise a planned shutdown offline

Use Linux, Rust 1.89 or newer, SQLite development files version 3.27 or newer,
GNU sha256sum, flock, and a POSIX shell. Run from the repository root.
Build all binaries together. The driver uses its sibling binaries and installs
the supplied alarm and TTL scripts in a new private fixture.

## Recover after a failed alarm and a lost live disk

Use only a disposable directory. This example moves the simulated live disk
aside after the simulated stop. No service or network connection is involved.

```sh
(
set -eu
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
cargo build --offline --locked --bins --manifest-path probes/safe-suspend/Cargo.toml --target-dir "$d/build"
root="$d/home"
probe() {
	"$d/build/debug/safe-suspend" "$root" "$@"
}
probe init
touch "$root/wake/fail-status"
if probe suspend; then exit 1; fi
probe tick 30
probe write
rm "$root/wake/fail-status"
probe suspend
mv "$root/live" "$d/disconnected"
read -r kind id at < "$root/wake/current"
test "$kind" = armed
probe fire "$id" "$at"
cat "$root/live/attachment-3.txt"
probe write
)
```

Expect a failed confirmation and a renewal to second 90. The writer
acknowledges write 3. The next attempt prints `sleep 2`. The alarm restores
the attachment for write 3. The next write prints `4`.

## Reconcile a lost acknowledgment

Exit 0 with `sleep G` acknowledges a stop. Exit 0 with a sequence number
acknowledges a write. **Exit 3 means committed but unacknowledged.** The
controller completed the action but could not write or flush its reply.
It leaves the commit intact. Diagnostics are best effort, so check the exit
code even when stderr is empty. Exit 1 reports an ordinary error. An error
or a killed process alone gives no guarantee that the action rolled back.

Pause other callers while you check the fixture. Run `safe-suspend ROOT recover`
to resolve any interrupted work. Then check the action that lost its reply.

* For `suspend`, read `ROOT/off`. It holds the stopped generation.
  Recovery leaves a confirmed stop in place. Run `safe-suspend ROOT resume`
  to wake the writer and restore the snapshot if the live disk is absent.
* For `write`, **do not repeat the write**. Compare `ROOT/latest` with the
  sequence you recorded before the command. From a fresh fixture, expect
  3 after one write. Check row 3 with
  `SELECT seq, file FROM writes WHERE seq = 3` in `ROOT/live/home.sqlite`
  and read `ROOT/live/attachment-3.txt`. A new write creates row 4.
  Serialize writers if you need to attribute a sequence to a specific call.
  The probe has no request IDs.

## Drive a race

Use `safe-suspend ROOT ACTION [ARGS]` from the same build throughout.
Keep the fixture private. Route all activity through this command.

1. Run `init` with an absent ROOT. It creates two SQLite writes and their attachments.
2. Create `ROOT/wake/hold`. Start `suspend` in the background.
3. When `ROOT/wake/captured` appears, run `resume`, `write`, `cancel`, or `advance 20`
   in a second process. Remove `ROOT/wake/captured` within five seconds.
4. Expect a nonzero exit from `suspend`. Run `write` to check the writer.
   After a controller crash, run `recover` to cancel incomplete preparation
   or inspect an uncertain commit. Use `resume` to simulate a visitor.

During readback, `resume` returns once the driver has saved the visit.
The controller delivers each saved visit before commit. If the controller
dies, `recover` delivers outstanding visits. Once commit starts, visitors
wait for the result and share one resume if the writer stopped.

Only `sleep G` with exit zero reports a confirmed stop. The coordinator
uses [sleep-recovery](../sleep-recovery/README.md) for prepare, publication,
native alarm, commit, inspection, and resume. The driver verifies the
publication by restoring it before calling [sleep-safety](../sleep-safety/README.md).
The final decision checks the grant, latest acknowledgment, restored receipt,
and alarm journal under locks. Native commit repeats the restore under the
writer lock. A retry takes a fresh snapshot with a new generation.

The native grant expires at synthetic tick 20. Its deadline is 100 with
a lead of 10. Each attempt maps its starting tick to the deadline journal's
Unix start time, with 1,000 milliseconds per tick. The wall clock also limits
wake consent to 120 seconds and rejects a wake already due. Cancellation
revokes the grant and reserves a newer alarm generation for removal.
Use the alarm's ID and Unix milliseconds for `fire ID AT`. This delivers the
event at its scheduled native tick. Use a new fixture after grant expiry.

The fake machine's TTL clock advances separately. Run `tick T` with monotonic
seconds through each printed renewal time while awake, including during
confirmation and after errors. The driver also checks protection when
starting an attempt and on failure. An at-risk report means renewal is
unconfirmed. There is no background timer. The drill assumes a surviving
local backup filesystem and trusted foreground fixtures.

Run the process tests with
`cargo test --locked --all-targets --manifest-path probes/safe-suspend/Cargo.toml`.
