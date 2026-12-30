#!/bin/sh
# Exercise the three standalone CLIs with a disposable home.
set -eu
cd "$(dirname "$0")/../../.."
d=$(mktemp -d)
pid=
unset ALARM_SHOW_RECOVERY
stop_timer() {
    if test -n "${pid:-}"; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" || true
        pid=
    fi
}
trap 'stop_timer; rm -rf "$d"' EXIT
for probe in alarm receiver timer; do
    cargo build --quiet --locked --offline --target-dir "$d/build" --manifest-path "probes/$probe/Cargo.toml"
done
cd "$d"
bin="$d/build/debug"
export WAKE_HOME="$d/queue"
mkdir -m 700 queue state
alarm() { "$bin/alarm" "$d/state" "$@"; }
start_timer() {
    "$bin/timer" "$bin/alarm" "$d/state" "$1" &
    pid=$!
}
wait_for() {
    for i in $(seq 1 200); do
        if test "$(alarm status)" = "$1"; then return; fi
        sleep 0.05
    done
    echo "expected $1, got $(alarm status)" >&2
    exit 1
}
cat > interrupt <<'SH'
#!/bin/sh
echo "$1" >> calls
kill -KILL "$PPID"
exit 1
SH
chmod 700 interrupt
alarm accept 7 100 7
start_timer "$d/interrupt"
wait_for "exhausted 7 93"
stop_timer
test "$(cat calls)" = "$(printf 'alarm-7-93\n%.0s' 1 2 3)"
test ! -e queue/alarm-7-93
echo "three interruptions before enqueue"
start_timer "$bin/receiver"
wait_for "delivered 7 93"
stop_timer
drain() { "$bin/receiver" drain /bin/sh -ec 'echo "$WAKE_KEY" >> effects'; }
drain
"$bin/receiver" alarm-7-93
drain
test "$(cat effects)" = "alarm-7-93"
echo "one effect after restart and replay"
