# Replace a lost synthetic home

Run from the repository root on Linux with Rust 1.89 or newer, SQLite development
files (3.27 or newer), and GNU `sha256sum`. Both binaries run locally. Use an
empty disposable directory for each drill. Keep the two executables together.

## Recover all six acknowledged writes

Run this example in Bash from the repository root.

```bash
(
  set -eu
  work=$(mktemp -d)
  trap 'rm -rf -- "$work"' EXIT
  cargo build --offline --locked --bins --manifest-path probes/replacement/Cargo.toml --target-dir "$work/build"
  bin="$work/build/debug"
  cd "$work"
  echo 1 > bookmark
  printf 'one\talpha\ntwo\tbeta\nthree\tgamma\nfour\tdelta\nfive\tepsilon\nsix\tzeta\n' |
    "$bin/fake-machine" capture 1 7 5
  rm -r -- generations/7/primary
  echo lost > status-1
  "$bin/replacement" --replay . 1 7
  "$bin/replacement" --replay . 1 7
  cat bookmark
  test "$(cat machines/2/disk/attachment-6.txt)" = zeta
)
```

Expect six acknowledgements, one cutover and the same receipt on both runs.
The bookmark reads `2 1 7 replay:<SHA-256 of ack-1> 6`.

`fake-machine capture EXPECTED GENERATION BASE` reads the
[disk-replay input format](../disk-replay/README.md). Use one capture per
machine and a fresh generation. The writer snapshots the first `BASE`
writes and journals every write under `generations/GENERATION/backup`.
Before reporting an acknowledgement it syncs a separate `ack-EXPECTED`
file and its directory. The file records the machine, generation, snapshot
size, last acknowledged sequence and SHA-256 digests of the snapshot database
and journal. Keep it outside the primary and backup. All directories share
one host, so this drill only simulates independent storage.

`replacement --replay ROOT EXPECTED GENERATION` checks this evidence before
provisioning. It refuses missing or extra records, including an uncertain
commit between journal and acknowledgement publication. It pins the digest
of the evidence, restores the snapshot and applies the journal tail with
disk-replay. Health reopens the evidence and compares every installed SQLite
row, filename and attachment byte with the acknowledged records before cutover.

Create `interrupt-restore` in the root to stop the adapter after staging the
snapshot. Create `interrupt-reply` to stop it after disk installation. Remove
the marker and retry the same command. A retry ignores abandoned staging
directories and checks any installed disk again.

## Reproduce the snapshot-only gap

Use a separate disposable root. The original command omits `--replay` and
requires a snapshot from `seed`. It refuses machines with journal evidence.

```sh
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo build --offline --locked --bins --manifest-path probes/replacement/Cargo.toml --target-dir "$work/build"
bin="$work/build/debug"
mkdir "$work/home"
(
  cd "$work/home"
  echo 1 > bookmark
  "$bin/fake-machine" seed 7 2
  echo missing > status-1
  if "$bin/replacement" . 1 7; then exit 1; fi
  echo lost > status-1
  "$bin/replacement" . 1 7
  "$bin/replacement" . 1 7
  cat bookmark calls
)
```

`seed 7 2` uses the [recovery probe](../recovery/README.md) to publish
generation 7 with two writes. It acknowledges write 3 on the disposable
disk and discards that disk. The first replacement attempt fails because
`missing` is temporary. After confirmed loss, expect one `cutover 1 -> 2`
on stderr. Both successful runs print the same bookmark record on stdout.

```text
2 1 7 <SHA-256 of the verified manifest> 2
```

The fields are the current target, previous target, generation, manifest
digest and last recovered write. The gap is one write. Read the bookmark
after a restart to see the durable result.

## Retry a snapshot-only replacement

Run `replacement ROOT EXPECTED GENERATION` with numeric IDs. Select an
explicit generation from `ROOT/generations`. Keep that directory available
until cutover. The coordinator only calls the sibling `fake-machine`.
The adapter logs requests to `ROOT/calls`.

* Set `status-EXPECTED` to `lost` to confirm permanent loss. A command error
  (`error`), `missing`, `present`, and unknown replies leave the bookmark alone.
* The coordinator verifies the generation by trial restore. It pins the
  generation, digest and write number in `replacement-EXPECTED` before
  provisioning. A retry with different bytes or a different ID fails.
* The fake reserves machine ID `EXPECTED + 1` for this loss. The adapter stages
  a verified restore under that machine and renames it into place. Retries
  reuse the reservation and verify any already installed disk.
* Create `fail-restore` or `fail-health` under the root to force a failure.
  Remove the file and rerun the same command. After a successful restore,
  retries skip provisioning and installation. Health checks verify SQLite,
  attachments, generation identity and the last write on the replacement.
* A completed retry reads the receipt without calling the adapter.

## What protects cutover

The coordinator holds `coordinator.lock` for the whole replacement. Capture
takes the same lock, so it cannot change the journal or acknowledgement
during replacement. After health and a second loss check, the coordinator
takes `bookmark.lock` and compares the bookmark with its original value.
Other bookmark writers must take this lock too.

Before switching, the coordinator takes `data.lock` and checks the installed
disk again against the pinned generation, digest and write count. Replay
reopens the acknowledgement and backup and verifies every row and attachment.
The adapter takes `data.lock` for seed, create and restore. The coordinator
holds all three locks through the bookmark rename and directory sync.
If verification fails, the bookmark stays unchanged and no receipt is printed.

These locks are advisory. External writers that ignore them and hardware
faults can still change bytes after the final check. A saved receipt records
a past cutover and gives no guarantee of current disk health.

This drill assumes trusted local files and unique machine IDs. It tests
process crashes. It does not simulate power loss, authenticate backups, or
connect to a provider, network, or running home.

```sh
cargo test --locked --all-targets --manifest-path probes/replacement/Cargo.toml
```
