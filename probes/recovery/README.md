# Offline recovery drill

Run from the repository root on Linux with Rust, SQLite development files
(SQLite 3.27 or newer for `VACUUM INTO`) and GNU `sha256sum`.

```sh
cargo test --workspace --offline --locked --manifest-path probes/recovery/Cargo.toml
cargo run --quiet --offline --locked --manifest-path probes/recovery/Cargo.toml
```

Each run creates disposable directories under the system temporary directory.
The single writer acknowledges a sequence after writing its synthetic attachment
and committing its SQLite row in WAL mode. With automatic checkpoints disabled,
`VACUUM INTO` takes a consistent snapshot including committed WAL entries.

The drill verifies each generation by restoring it into empty staging space.
It recalculates the manifest (generation, last sequence and SHA-256 checksums), runs
`PRAGMA integrity_check`, and checks every row in order against its expected
filename and bytes. Only a complete restore becomes visible. Checksums detect
accidental damage. They do not authenticate a backup.

* A clean stop requires a verified generation covering the latest acknowledgment.
  The drill closes the writer and removes the live directory before restoring.
* Disk loss removes the directory with SQLite still open after one more commit.
  The extra write exists only on the lost disk. This models total disk loss,
  not a power failure on a surviving filesystem.
* A damaged candidate blocks the stop. The writer accepts another write and the
  prior generation remains independently restorable.

## Sleep controller receipt

Use a fresh positive generation for each sleep attempt. Keep the latest
acknowledged sequence independently of the snapshot. A generation identifies
the attempt even when two snapshots cover the same writes.

`Store::create` creates a dedicated backup directory. One controller calls
`store.stage(&home, generation)` and then `store.publish(&home, generation)`.
The store selects both paths. Publication verifies a trial restore against the
writer's latest acknowledgment and moves the snapshot into a fresh generation.
Renaming the pending manifest commits it. Only then can publication return a
`RecoveryReceipt`. At handoff require
`receipt.covers(current_generation, latest_acknowledged)`. A missing receipt,
a new write or a changed generation means stay awake.

After restart, use `Store::open` on the same root. Call
`store.restore_for_sleep(&destination, generation, latest)` with an absent or
empty replacement directory outside the store. It checks the committed manifest,
rows and attachments before exposing the replacement. Interrupted attempts stay
unusable. Use a fresh generation to retry.

Run just the restart drills with

```sh
cargo test --offline --locked --manifest-path probes/recovery/Cargo.toml restart::
```

One drill reopens the replacement, writes sequence 3 and restores all three
writes again. The other exits a child process after staging generation 42
but before publishing it. With the live disk removed, generation 41 still
recovers writes 1 and 2. It cannot cover write 3. This tests process exit
on a surviving backup filesystem. It does not test power loss or remote storage.

## Where to pause a real home

After native sleep consent, block new writes and drain in-flight transactions,
attachment uploads, background jobs and file deletions **before** taking the
SQLite snapshot. Hold that pause across the attachment copy, manifest creation,
durable transfer to independent storage, restore verification and stop handoff.
SQLite alone cannot freeze external files. If verification fails or new work
cancels sleep, keep the prior backup, release the pause and stay awake. Take a
fresh snapshot before trying to stop again.

## Offline dependencies

The verifier starts without a Cargo registry. The `vendor` directories contain
the Rust sources, licenses and READMEs from the following crates.io archives.

| Archive | SHA-256 |
| --- | --- |
| sqlite-0.37.4.crate | 8476345c13758cba61c217dab46663ebf75fd90db694cf6648c390e0c7d004b8 |
| sqlite3-sys-0.18.2.crate | 14dbf3ab4cbad14cc5516d2f9cb2d5941938eb12a33dc16fbbb8fa6919da748a |

The manifests use local paths and omit development dependencies and optional
SQLite source builds. The sys crate omits the corresponding `sqlite3_src`
import and unused R-Tree and FTS5 extension bindings.
The probe's build script links system SQLite.

The [sleep and recovery drill](../sleep-recovery/README.md) runs this store
through the coordinator's foreground command interface.
