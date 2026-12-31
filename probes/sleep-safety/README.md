# Replay one pre-sleep decision offline

Use Linux, Rust 1.89 or newer, and a POSIX shell. Build all three binaries
together. The driver invokes the sibling [deadline](../deadline/README.md)
and [keepalive](../keepalive/README.md) binaries built from the supplied sources.
Use only the disposable scripts below. This probe makes no network requests
and never stops a machine.

## Recover from a failed wake confirmation

Run from the repository root. The first call simulates an alarm status failure.
The second starts a fresh process with the same journal and fake machine.

```sh
(
set -eu
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
cargo build --offline --locked --bins --manifest-path probes/sleep-safety/Cargo.toml --target-dir "$d/build"
bin="$d/build/debug"
mkdir "$d/alarm"
install -m 700 probes/deadline/tests/alarm.sh "$d/mock"
export FAKE_DIR="$d"
echo 60 > "$d/expiry"
g=$("$bin/deadline" "$d/state" "$d/mock" "$d/alarm" begin)
decide() {
    "$bin/sleep-safety" "$d/state" "$d/mock" "$d/alarm" \
        --disposable test-one --fake "$PWD/probes/keepalive/tests/fake.sh" \
        "$g" verified true false "$@"
}
touch "$d/alarm/fail-status"
printf '%s\n' 0 30 60 90 | decide reply 200 true 4102444800000 700
rm "$d/alarm/fail-status"
echo 120 | decide retry
cat "$d/calls"
)
```

Expect an alarm error, `stay-awake 1`, and confirmed expiries of 60, 90,
120, and 150. The retry prints `sleep 1`. The last machine command is
`info test-one 90`. There is no extension at tick 120.

## Supply evidence and interpret the decision

```text
sleep-safety STATE ALARM DIR --disposable test-ID --fake FAKE G BACKUP IDLE BUSY [reply HTTP OK DUE LEAD | retry]
```

Use absolute executable paths for ALARM and FAKE. Run `deadline begin` before
each synthetic native request. Pass its generation G with the matching reply.
Use Unix milliseconds for DUE, or `null` for cancellation. LEAD is in
milliseconds. Use `retry` for a pending handoff. Omit the action to check
an already confirmed generation. Keep the same state and alarm directories
across restarts. A new begin supersedes earlier generations.

* Only `sleep G` with exit 0 permits a simulated stop. It requires
  `verified true false` for BACKUP, IDLE, BUSY and a successful final
  deadline check. Treat permission as valid only at that instant.
* On refusal, activity, missing verification, or failed or stale confirmation,
  `stay-awake G` starts keepalive. Supply one monotonic integer second per
  line on stdin through each printed renewal time. The fake clock advances
  only with ticks after the decision. EOF ends observation. Exit 0 here
  confirms only the reported ticks.
* Exit 1 with `unsafe` means protection could not be established or continued.
  Exit 2 indicates invalid arguments. Neither permits sleep.

Use bounded foreground fixtures. Serialize a simulated stop with new activity
and invalidate old consent with a new begin. Use one keepalive writer per
machine. The probe does not run a background timer during alarm commands.

Run the process tests from the repository root.

```sh
cargo test --locked --all-targets --manifest-path probes/sleep-safety/Cargo.toml
cargo test --locked --all-targets --manifest-path probes/deadline/Cargo.toml
cargo test --locked --all-targets --manifest-path probes/keepalive/Cargo.toml
```
