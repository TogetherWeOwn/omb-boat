# Check the alarm before planned sleep

Run this offline probe from the repository root with Rust 1.89 or newer on Linux.
The example uses a disposable alarm command and synthetic native responses.
It prints `armed 1 4102444799300` for the first deadline and `cancelled 2` after removal.

```sh
(
set -eu
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
mkdir "$d/alarm"
install -m 700 probes/deadline/tests/alarm.sh "$d/mock"
deadline() {
    cargo run -q --locked --manifest-path probes/deadline/Cargo.toml -- \
        "$d/state" "$d/mock" "$d/alarm" "$@"
}
g=$(deadline begin)
deadline reply "$g" 200 true 4102444800000 700
"$d/mock" "$d/alarm" status
deadline check "$g" verified
g=$(deadline begin)
deadline reply "$g" 200 true null 700
"$d/mock" "$d/alarm" status
deadline check "$g" verified
)
```

Run the process tests with `cargo test --locked --all-targets --manifest-path probes/deadline/Cargo.toml`.

## Controller contract

Use `deadline STATE ALARM DIR ACTION ...`. Keep one private, persistent STATE
directory per home and use the same alarm executable and separate alarm DIR
across restarts. The adapter owns only the request journal. It never schedules
work, contacts Home, checks backup contents, or stops a machine.

1. Call `begin` **before** sending the signed native sleep request. Keep the
   printed generation G with that request. Each begin supersedes all earlier
   requests, even if a response is still in flight.
2. Pass the decoded [native sleep response](../../docs/compatibility.md#power-is-a-negotiation)
   to `reply G HTTP OK DUE LEAD`. Only HTTP 200 and literal `true` qualify.
   DUE is that response's `nextDueAt` in Unix milliseconds or explicit `null`.
   Never substitute a missing field, a GET estimate, browser activity, or a
   routine calculation. Use unsigned decimal milliseconds for DUE and LEAD.
   A refusal or malformed reply closes the request.
3. Wait for `confirmed G`. The adapter saves pending intent before calling
   `ALARM DIR accept G DUE LEAD`. It then requires successful
   `ALARM DIR status` with exactly one line, `armed G AT` where
   `AT = max(0, DUE - LEAD)`, or `cancelled G` for null.
   After interruption, `retry` replays the pending intent from disk.
   Use `retry G` to restrict recovery to a known generation. The alarm must
   tolerate identical retries and reject older generations, including commands
   still running after a controller crash.
4. After verifying the backup for G, run `check G verified` immediately before
   the planned stop. Only a successful `sleep G` permits proceeding. This
   checks status again, rejects a wake already due, and checks the generation
   after readback. The 120-second window starts at begin and never extends
   on retry. Keep running on any error, timeout, or uncertainty.

The caller supplies trusted native and backup evidence. Discard permission
on activity, resume, or other loss of consent. Use a new begin to invalidate
the old generation. Serialize the final stop decision with those events.
A check reports a point in time and cannot guarantee continued consent.
