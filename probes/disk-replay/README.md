# Recover write three after losing the primary

This single-writer Linux experiment uses system SQLite, GNU `sha256sum`, and the
Rust bindings vendored in `../recovery`. It needs no registry, OMB instance,
or network access. Use only disposable synthetic input.

Run this example from the repository root in Bash. It creates a private
temporary directory, discards only the synthetic primary before replay, and
cleans up the experiment on exit.

```bash
(
  set -eu
  scratch=$(mktemp -d)
  trap 'rm -rf -- "$scratch"' EXIT
  probe() {
    cargo run --quiet --locked --manifest-path probes/disk-replay/Cargo.toml -- "$@"
  }
  printf 'one\talpha\ntwo\tbeta\nthree\tgamma\n' | probe capture "$scratch/run"
  rm -r -- "$scratch/run/primary"
  probe replay "$scratch/run/backup" 3 "$scratch/first"
  probe replay "$scratch/run/backup" 3 "$scratch/second"
  diff -r "$scratch/first" "$scratch/second"
  cat "$scratch/first/attachment-3.txt"
)
```

Expect three acknowledgments, two reports of
`snapshot=2 last_recovered=3 verified_attachments=3`, an empty diff, and
`gamma` from the recovered file.

## Run the fault cases

```sh
cargo test --locked --all-targets --manifest-path probes/disk-replay/Cargo.toml
```

* `capture NEW_ROOT [--interrupt SEQ]` reads at least two UTF-8 lines.
  Separate each nonempty row body from its nonempty attachment text with a
  tab. The writer numbers lines from one and derives filenames from that number.
  Add `--interrupt 3` to exit with code 75 halfway through the third journal
  append. Only writes one and two receive acknowledgments.
* `replay BACKUP LAST_ACK NEW_TARGET` takes the last acknowledgment observed by
  the caller. Keep that number outside the primary. Deriving it from the journal
  would hide a missing tail. Use a fresh target outside the backup each time.
  A count mismatch in either direction stops recovery, including a crash between
  publication and acknowledgment. This drill does not resolve uncertain commits.

## What survives

The writer commits the attachment and SQLite row on the primary. It copies the
small journal prefix and appends one checksummed sequence, row, and attachment
to a pending file in the backup directory. It syncs the file, renames it over
the journal, and syncs the directory before acknowledging. It holds the first
two acknowledgments until it has copied, checked, and synced a snapshot of the
closed database and both attachments. Rewriting the log costs quadratic total
I/O, so keep the input small.

Recovery ignores the unpublished pending file. It checks every published frame
in order, including the snapshot prefix, and rejects all duplicates. It checks
the database digest and compares the snapshot rows and files with the first two
records. It applies later records to a fresh copy. SQLite integrity checks and
exact row, filename, and attachment comparisons must pass before the directory
becomes visible. SHA-256 detects accidental damage and provides no authentication.

The primary and backup directories simulate separate failure domains on one
host. Removing the primary tests directory loss. Real disk or host loss can
destroy both directories. Remote durability would require an independent store
to confirm durable receipt before acknowledgment. This experiment measures
neither remote persistence nor hardware power loss.
