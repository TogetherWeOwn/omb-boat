# Replay a fixed Boat TTL offline

Run this synthetic probe from the repository root with Rust and a POSIX shell.
Use only the supplied foreground fake. It stores one disposable machine's
expiry and command log in a temporary directory. No Boat client, network
connection, or OpenMausBot installation is needed.

```sh
cargo test --locked --all-targets --manifest-path probes/keepalive/Cargo.toml
```

To simulate a lost extension reply, run this in a subshell.

```sh
(
cd probes/keepalive
export FAKE_DIR="$(mktemp -d)"
trap 'unlink "$FAKE_DIR/expiry"; unlink "$FAKE_DIR/calls"; unlink "$FAKE_DIR/attempted"; rmdir "$FAKE_DIR"' EXIT
echo 60 > "$FAKE_DIR/expiry"
FAULT=lost cargo run --locked --offline -- --disposable test-one --fake "$PWD/tests/fake.sh" <<'EOF'
0 100 false true -
30 15 true false 409
60 tick
90 committed
EOF
cat "$FAKE_DIR/calls"
)
```

Expect confirmed expiries of 60, 90, and 120 seconds. The log shows one
extension at 30 and one at 60. Each has a matching info readback.
The commit at 90 ends protection without issuing a machine command.

## Replay input

Use one event per line. Times are integer seconds.

* `T WALL IDLE BUSY PREPARE` supplies the synthetic native power fields
  `idle` and `busy` as booleans. Use `-` for no prepare or `409` for refusal.
  Refusal overrides an idle snapshot. Wall time can jump in either direction.
* `T tick` keeps the last report in effect. Supply monotonic T values at
  least as often as the printed `renew` deadline, even during report silence.
  Repeated ticks at the same time share one check.
* `T committed` ends the replay immediately. Only an external stop commitment
  releases protection. An idle report alone leaves it in place.

This is a driven simulation. Time advances with input. EOF ends observation.
The probe cannot protect a machine if its caller stops delivering ticks.
It never requests sleep, suspends, creates, or deletes machines.

## Command contract and failure handling

Specify one `test-` machine ID and an absolute path to the fake executable.
The probe calls it directly with `info ID T` or `extend ID T 60`. Commands
must run in the foreground without leaving children behind. Each gets
500 ms. Info must exit successfully and print `ID running T EXPIRY` in the
same monotonic clock domain. The fake resets the expiry to T + 60 on extend.
These are local fixture semantics, not a live Boat CLI specification.

Renew with 30 seconds remaining. Reserve 10 seconds for safety and 3 seconds
for up to five commands. With 13 seconds or less left the probe reports risk
immediately. A fresh info result must show the exact new expiry even when
extend exits successfully. Only an unchanged expiry permits one retry.
An uncertain readback, missed margin, or exhausted attempts prints
`at-risk` on stderr and exits 1. An invalid command line exits 2.
A confirmation applies only to its reported tick.
