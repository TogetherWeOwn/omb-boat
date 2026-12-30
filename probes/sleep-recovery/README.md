# Planned sleep and recovery

Run from the repository root on Linux with Rust 1.89 or newer, SQLite
development files (3.27 or newer) and GNU sha256sum.

```sh
cargo test --workspace --locked --offline --manifest-path probes/sleep-recovery/Cargo.toml
```

The tests install the adapter under three command names in each private
temporary directory. The [coordinator](../sleep/README.md) drives a synthetic
grant expiring at tick 20 and a confirmed alarm at tick 90 for deadline 100.
No service, account or real machine participates.

The writer records its latest acknowledgment outside the live disk and
[recovery store](../recovery/README.md). Backup stages and publishes a real
snapshot. Its receipt ID binds the generation and recovered sequence. Commit
holds the same lock as writes while checking the live rows, grant, alarm and
receipt. It restores the committed generation again before marking the writer
off.

Prepare binds the grant to the latest acknowledged write under the writer
lock. Any later write invalidates consent, even if the backup includes it.
Each generation allows one prepare. Commit consumes the grant before sleep,
so replaying the command after resume cannot stop the writer again.
After cancellation, prepare a fresh generation.

After a successful stop the test removes the live disk, reopens the coordinator
and fires the alarm. Resume restores into the absent live directory. The test
reads every SQLite row and attachment and continues the sequence.

Failure cases check cancellation and another acknowledged write. The
interruption case moves the staged files into a reserved generation and exits
the child before the manifest rename. The old generation remains recoverable.
This models process exit on a surviving filesystem. It makes no power loss
or remote durability claim.
