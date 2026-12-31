# Standalone wake receiver

Use this Linux probe with Rust 1.89 or newer and a local filesystem that
supports directory fsync and advisory locks. It has no service dependencies.

## Try a disposable wake

Run from `probes/receiver`. The fake controller prints the key once.
The second drain has no work.

```sh
cargo test --locked --offline
(
    set -eu
    export WAKE_HOME="$(mktemp -d)"
    trap 'rm -rf -- "$WAKE_HOME"' EXIT
    wake() { cargo run --quiet --locked --offline -- "$@"; }
    wake alarm-7-1700000000000
    wake drain /bin/sh -c 'echo "$WAKE_KEY"'
    wake alarm-7-1700000000000
    wake drain /bin/sh -c 'echo "$WAKE_KEY"'
)
```

## Configure Alarm

Set `WAKE` to the built receiver executable. Set `WAKE_HOME` in both
processes to the same absolute path. Provision a durable, empty directory
per home in advance. Use mode 0700, owned by the account running the probe.
Keep the path and its parents trusted and stable. The probe checks ownership
via Linux procfs. Reserve the directory for receiver state.

Alarm executes `"$WAKE" alarm-G-AT`. G is the generation and AT is the
Unix timestamp in milliseconds. Each field is a decimal u64 with no sign,
whitespace, or leading zeros except zero itself. The pair identifies a
request. The receiver neither schedules requests nor infers which generation
is current.

Exit zero acknowledges durable receipt, including duplicates. An atomic
directory creation records the whole key. Every sender syncs the key directory
and its parent before acknowledging. Enqueue never starts or waits for a
controller. Enforce the five-second timeout at the caller too. The receiver
fails if it observes the deadline after syncing, but stalled storage or
scheduling can prevent a timely exit. On timeout, crash, or nonzero exit,
retry the same key. The receipt may already exist.

## Drain pending requests

Run `"$WAKE" drain /absolute/controller [fixed arguments...]` periodically
and after restart. Supply the same trusted executable and literal arguments
each time. The receiver passes the key in `WAKE_KEY` and inherits the drain
environment and working directory. It adds no arguments or shell expansion.

Drains take an exclusive lock per home and scan in filesystem order.
New arrivals can wait for the next scan. The controller must run in the
foreground and keep standard input open until it exits. Standard input holds
a duplicate of the lock so a surviving controller still excludes other
drains if the drain dies. Closing it early defeats that protection. A hung
controller or a descendant retaining the descriptor can stall drains.

Return zero only after reconciling the desired state, including stale alarms.
On success the drain creates and syncs a permanent completion marker and
syncs its directory. Keep completed keys to suppress late replays. Storage
and scan cost grow with the number of distinct keys.

A launch failure, signal, or nonzero exit stops the drain with an error.
Retry the drain after correcting the failure. A crash after an external
effect but before durable completion can repeat the call. Use an idempotent
controller that checks actual state on every attempt. The receiver cannot
guarantee exactly one external effect.
