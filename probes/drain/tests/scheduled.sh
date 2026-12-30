#!/bin/sh
# Exercise scheduled delivery and recovery with a disposable receiver home.
set -eu
cd "$(dirname "$0")/../../.."
d=$(mktemp -d)
pid=
stop() {
    if test -n "$pid"; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        pid=
    fi
}
trap 'stop; rm -rf "$d"' EXIT
trap 'exit 1' HUP INT TERM
for probe in alarm timer receiver drain; do
    cargo build --quiet --locked --offline --target-dir "$d/build" \
        --manifest-path "probes/$probe/Cargo.toml"
done

cd "$d"
bin="$d/build/debug"
export WAKE="$bin/receiver" WAKE_HOME="$d/queue"
mkdir -m 700 state queue
alarm() { timeout 5 "$bin/alarm" "$d/state" "$@"; }
start_timer() {
    "$bin/timer" "$bin/alarm" "$d/state" "$WAKE" &
    pid=$!
}
start_drain() {
    "$bin/drain" "$d/adapter" &
    pid=$!
}
wait_for() {
    for _ in $(seq 1 200); do
        kill -0 "$pid"
        if "$@"; then return; fi
        sleep 0.05
    done
    echo "timed out waiting for $*" >&2
    exit 1
}
now() { date +%s%3N; }
past() { test "$(now)" -ge "$1"; }
delivered() { test "$(alarm status)" = "delivered 4 $at"; }
# A pending key would run /bin/false and fail the scan.
expect_idle() { timeout 5 "$WAKE" drain /bin/false; }

cat > adapter <<'SH'
#!/bin/sh
set -eu
echo "$WAKE_KEY" >> attempts
if mkdir "awake-$WAKE_KEY" 2>/dev/null; then
    echo "$WAKE_KEY" >> effects
    # Crash the receiver before it can record this successful wake.
    kill -KILL "$PPID"
    touch interrupted
else
    test -d "awake-$WAKE_KEY"
    touch reconciled
fi
SH
chmod 700 adapter

old=$(($(now) + 1200))
alarm accept 1 "$old" 0
start_timer
sleep 0.6
alarm accept 2 null 0
wait_for past "$((old + 500))"
test "$(alarm status)" = "cancelled 2"
expect_idle
echo "cancelled deadline passed without delivery"

old=$(($(now) + 1200))
at=$((old + 1500))
alarm accept 3 "$old" 0
sleep 0.6
alarm accept 4 "$((at + 100))" 100
wait_for past "$((old + 500))"
test "$(alarm status)" = "armed 4 $at"
expect_idle
stop
start_timer
wait_for delivered
past "$at"
stop
key="alarm-4-$at"
echo "timer restart delivered only $key"

start_drain
wait_for test -f interrupted
stop
test "$(cat effects)" = "$key"
test "$(cat attempts)" = "$key"
echo "receiver crashed after wake and before acknowledgement"

# The pending receipt alone must drive recovery, with the timer still off.
start_drain
wait_for test -f reconciled
stop
# This scan takes the same lock, so it waits for the retry to finish.
expect_idle
timeout 5 "$WAKE" "$key"
expect_idle
test "$(cat attempts)" = "$(printf '%s\n' "$key" "$key")"
test "$(cat effects)" = "$key"
echo "drain restart and replay confirmed two attempts and one effective wake for $key"
