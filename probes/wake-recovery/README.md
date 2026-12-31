# Recover a scheduled wake after simulated disk loss

Run from the repository root on Linux with Rust 1.89 or newer, system SQLite
development files, GNU coreutils, and a local filesystem with advisory locks
and directory sync. The crate builds the supplied probes as sibling binaries.
Keep them together. Use a fresh private directory for one synthetic shutdown.

```sh
cargo test --locked --all-targets --manifest-path probes/wake-recovery/Cargo.toml
```

## Run without a visitor

This Bash example captures six acknowledged writes, discards the synthetic
primary, and stops the timer after enqueue. The drain starts with only the
saved request. The example removes its temporary directory on exit.

```bash
(
  set -eu
  work=$(mktemp -d)
  pid=
  stop() {
    if test -n "$pid"; then
      kill "$pid" 2>/dev/null || true
      wait "$pid" || true
      pid=
    fi
  }
  trap 'stop; rm -rf -- "$work"' EXIT
  cargo build --offline --locked --bins --manifest-path probes/wake-recovery/Cargo.toml --target-dir "$work/build"
  bin="$work/build/debug"
  cd "$work"
  mkdir -m 700 state queue
  export WAKE="$bin/receiver" WAKE_HOME="$work/queue"
  echo 1 > bookmark
  echo present > status-1
  printf 'one\ta\ntwo\tb\nthree\tc\nfour\td\nfive\te\nsix\tf\n' |
    "$bin/fake-machine" capture 1 7 5
  at=$(($(date +%s) + 3))
  key="alarm-1-${at}000"
  "$bin/wake-recovery" sleep "$at"
  rm -r -- generations/7/primary
  echo lost > status-1
  "$bin/timer" "$bin/alarm" state "$WAKE" &
  pid=$!
  for i in {1..200}; do
    test "$("$bin/alarm" state status)" = "delivered 1 ${at}000" && break
    sleep 0.05
  done
  test "$("$bin/alarm" state status)" = "delivered 1 ${at}000"
  stop
  "$bin/drain" "$bin/wake-recovery" wake &
  pid=$!
  for i in {1..200}; do
    test -f "queue/$key/done" && break
    sleep 0.05
  done
  test -f "queue/$key/done"
  stop
  "$WAKE" drain /bin/false
  cat bookmark "delivery-$key"
  test "$(cat machines/2/disk/attachment-6.txt)" = f
)
```

Expect one cutover to machine 2. The bookmark ends in `6`. The delivery
receipt reads `home.test alarm-1-<milliseconds> 2`.

## Retry the same operation

* `wake-recovery sleep AT_SECONDS` accepts a future Unix second. The simulated
  sleep reply sets the deadline ten seconds later. [visit-stop](../visit-stop)
  subtracts the lead and checks the alarm receipt before dispatching stop.
  The timer and alarm use milliseconds. Backup generation 7 is independent
  of shutdown generation 1.
* Run `wake-recovery visit ID` from the same directory to join the wake.
  Reserve IDs starting with `alarm-` for scheduled work. Keep each visitor's
  ID across retries.
* Alarm status `delivered` confirms enqueue. The [receiver](../receiver)
  calls `wake-recovery wake` with `WAKE_KEY`. The controller reconciles any
  interrupted wake through the same visit coordinator. Only confirmed loss
  starts [replacement --replay](../replacement). It restores five snapshot
  writes and replays the sixth from the journal.
* Keep the receiver queue, acknowledgement evidence, backup, journal, and
  delivery receipts across restarts. A failed drain leaves the key pending.
  Repair damaged data and restart the drain in the same directory. It checks
  health and receipts before acknowledging the key. A repeat can run the
  controller again. The saved receipt identifies one logical delivery.

The process tests race a visitor with the alarm and kill the receiver after
delivery but before completion. They also damage the journal and the installed
disk. All state shares one trusted host. The drill covers process crashes and
synthetic directory loss. It uses no OMB instance, network, or provider.
