# Recover two visits after machine loss

Run this disposable Linux drill from the repository root. Use Rust 1.89 or newer,
system SQLite development files, GNU coreutils, and the Linux `kill` utility.
Cargo builds the supplied coordinators and fake machine together with the
`visit-recovery` command adapter. Keep the four binaries together.

```sh
cargo test --locked --all-targets --manifest-path probes/visit-recovery/Cargo.toml
```

The tests queue two visits during shutdown. They discard the synthetic primary
and check recovery of six acknowledged writes from a five-write snapshot.
They also kill the visitor process groups after restore, fail health checks,
damage the journal, and interrupt status checks. Each retry uses the same
directory. Tests inspect SQLite rows, attachment bytes, and delivery receipts.

## Try a health failure and retry

Run this Bash example in an offline checkout. Use a fresh directory for each
run. The adapter handles one shutdown of machine 1 with backup generation 7.

```bash
(
  set -eu
  work=$(mktemp -d)
  trap 'rm -rf -- "$work"' EXIT
  cargo build --offline --locked --bins --manifest-path probes/visit-recovery/Cargo.toml --target-dir "$work/build"
  bin="$work/build/debug"
  cd "$work"
  coordinate() {
    "$bin/visit-stop" . "$bin/visit-recovery" "$@"
  }
  echo 1 > bookmark
  echo present > status-1
  printf 'one\ta\ntwo\tb\nthree\tc\nfour\td\nfive\te\nsix\tf\n' |
    "$bin/fake-machine" capture 1 7 5
  coordinate sleep
  touch fail-health
  coordinate visit a > a.out &
  first=$!
  coordinate visit b > b.out &
  second=$!
  for i in {1..200}; do
    if grep -qx 'queued a' a.out && grep -qx 'queued b' b.out; then break; fi
    sleep 0.01
  done
  grep -qx 'queued a' a.out
  grep -qx 'queued b' b.out
  rm -r -- generations/7/primary
  echo lost > next
  mv next status-1
  if wait "$first"; then exit 1; fi
  if wait "$second"; then exit 1; fi
  test "$(cat bookmark)" = 1
  test ! -e delivery-a
  test ! -e delivery-b
  rm fail-health
  coordinate reconcile
  coordinate visit a
  coordinate visit b
  cat bookmark delivery-a delivery-b
  grep '^cutover ' events
  test "$(cat machines/2/disk/attachment-6.txt)" = f
)
```

Expect two failed resume commands before retry. After retry, both visits
report `home.test 2` and the log shows one `cutover 1 -> 2`.
The bookmark includes the acknowledgement digest and last write 6.

While machine 1 is present, visits wait. A missing status or command failure
leaves requests queued. Only `lost` starts [replacement](../replacement/README.md)
with `--replay`. Repair failed checks and run `reconcile` again. The adapter
checks the installed disk against the acknowledged generation before each
delivery. On a completed retry, `visit-stop` compares the target in the root
`journal` with the adapter's `delivery-ID` file. A missing, malformed or
conflicting record makes the command exit nonzero without another delivery.

All files share one trusted host. The drill simulates process and directory
loss. It uses no sockets, live services, or real Home data.
