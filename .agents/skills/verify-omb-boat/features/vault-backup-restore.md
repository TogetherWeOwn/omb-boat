# Vault backup and restore

`omb-vault` generates an owner-only encryption key, captures quiesced multi-generation backups of a real stock Home directory containing a SQLite WAL database and attachments, verifies the full ciphertext chain, restores into an absent destination, and refuses unsafe destinations or tampered pins.

## Sub-features

- `vault-keygen` creates a mode-0600 key file outside the source tree.
- `vault-snapshot-chain` captures generation 1 and incremental generation 2 with parent digest linking while preserving SQLite WAL transactions, attachments, and `.omb-cloud-home.json`.
- `vault-verify` decrypts and validates the entire pinned ancestry back to generation 1 without installing a directory.
- `vault-restore-readback` restores generation 2 into an absent destination and matches both SQLite rows and attachment bytes.
- `vault-refusals` rejects an existing restore destination and rejects a mismatched SHA-256 pin with non-zero exit codes.

## How to get to it (user POV)

- Run `omb-vault keygen`, `omb-vault snapshot`, `omb-vault verify`, and `omb-vault restore` from a Linux shell using mode-0700 key, staging, and restore parent directories.

## Driving it with control-omb-boat

Preconditions:

- `control-omb-boat doctor` reports `"ok": true` with `vaultVersion: "omb-vault 0.1.0"` (or `omb-vault` is built at `product/vault`).
- Create a disposable mode-0700 workspace under `$OMB_VERIFY_RUN_DIR/vault-lab` (cleaned up automatically by `cleanup`), keeping proof files under `$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore`.

- **Create disposable source tree with SQLite WAL data.** Populate a mode-0700 source tree with `.omb-cloud-home.json` (`{"version":1,"machine":"00000000-0000-4000-8000-000000000001"}`), an attachment under `.openmausbot/attachments/a1.txt`, and a real SQLite database at `.openmausbot/messages.db` in WAL mode containing row `gen1-note` (using Python's `sqlite3` module).
- **Generate Vault key.** Run `control-omb-boat vault --proof-out "$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore/keygen.json" -- keygen --key "$LAB/keys/home.key"`. Exit code is `0` and stdout is `{"created":true}`.
- **Capture generation 1.** Run `control-omb-boat vault --proof-out "$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore/snapshot-1.json" -- snapshot --source "$LAB/source" --quiesced --vault "$LAB/chain" --key "$LAB/keys/home.key" --generation 1`. Exit code is `0` and stdout returns `generation: 1`, `sha256` (`$SHA1`), and `artifact: "1.ombv"`.
- **Write generation 2 WAL transaction and capture incremental snapshot.** Insert row `gen2-wal-note` (without checkpointing the WAL) and a second attachment file, then run `control-omb-boat vault --proof-out "$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore/snapshot-2.json" -- snapshot --source "$LAB/source" --quiesced --vault "$LAB/chain" --key "$LAB/keys/home.key" --generation 2 --parent-sha256 "$SHA1"`. Exit code is `0` and stdout returns `generation: 2` and `sha256` (`$SHA2`).
- **Verify full chain.** Run `control-omb-boat vault --proof-out "$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore/verify-2.json" -- verify --vault "$LAB/chain" --key "$LAB/keys/home.key" --generation 2 --sha256 "$SHA2"`. Exit code is `0` and stdout echoes generation `2` and `$SHA2`.
- **Restore into absent destination and confirm data readback.** Run `control-omb-boat vault --proof-out "$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore/restore-2.json" -- restore --vault "$LAB/chain" --key "$LAB/keys/home.key" --generation 2 --sha256 "$SHA2" --destination "$LAB/restore-parent/data"`. Independently query `$LAB/restore-parent/data/.openmausbot/messages.db` with Python `sqlite3` (running `PRAGMA integrity_check` and `SELECT`) and read back both attachment files and `.omb-cloud-home.json`. Both rows (`gen1-note`, `gen2-wal-note`) and exact attachment bytes match; save the readback JSON to `$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore/readback.json`.
- **Confirm refusal on existing destination and wrong pin.** Re-run restore against the now-existing `$LAB/restore-parent/data` (`--proof-out "$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore/refuse-existing.json"`) and run verify with `$SHA1` as the digest for generation `2` (`--proof-out "$OMB_VERIFY_EVIDENCE_DIR/vault-backup-restore/refuse-bad-pin.json"`). Both commands exit non-zero and write explicit errors to stderr.

## Gotchas

- `omb-vault` enforces mode `0700` on the vault directory, key parent directory, and restore parent directory, and refuses symlinked ancestors (avoid `/tmp` aliases on systems where `/tmp` is a symlink by resolving paths with `realpath`).
- `--quiesced` asserts external write fencing; close all SQLite connections before calling `snapshot`.
- Never place keys or vault directories inside `--source`; `omb-vault` refuses overlapping paths.
- Keep disposable lab data under `$OMB_VERIFY_RUN_DIR` so `cleanup` deletes it while preserving proof transcripts in `$OMB_VERIFY_EVIDENCE_DIR`.
