# Back up and restore a stock Cloud Home

For a JuiceFS Home, see [metadata snapshots and restore](../../docs/data-mount/README.md#restore). A metadata generation requires `restore --juicefs`, the retained R2 blocks and a JuiceFS load before startup.

Build `omb-vault` on Linux with stable Rust, a C compiler, and Cargo.
The lockfile is local to this crate. The build bundles SQLite.

```sh
cargo build --release --locked --manifest-path product/vault/Cargo.toml
vault_cli="$PWD/product/vault/target/release/omb-vault"
```

Set `vault_cli` to the release binary in your Cargo target directory if you
use a custom target directory. The kernel and filesystem must support
`openat2` and an atomic no-replace rename.

## Prepare a fresh Home

Use the new Home's volume root as `--source`. Stock Home sets
`OMB_DATA_DIR=/data/.openmausbot`, stores attachments under
`.openmausbot/attachments`, and binds the root to its Home identity with
`.omb-cloud-home.json`. Keep that identity when configuring a replacement.
The vault CLI preserves the marker and leaves identity and boot configuration
to the controller. [Stock image](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/Dockerfile#L132-L136)
[Volume marker](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L301-L323)
[Message database](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/message-db.ts#L50-L60)
[Attachment path](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/attachments.ts#L33).

Create the key and staging directories outside the source. They must be
owned by the CLI user with mode `0700`. Use trusted directories and keep
their ancestors stable for the whole command. Use paths without bind-mount aliases. Run with the privilege
needed to read the entire source and restore the original numeric owners.
Give each Home a dedicated key. Keep a recoverable copy of the key outside
both the Home disk and the artifact store. On a replacement, recover the
same key into a protected directory and set its mode to `0600`.

```sh
"$vault_cli" keygen --key "$key_dir/home.key"
```

## Capture, transfer, and pin a generation

1. Fence new writes and drain all volume writers, including background jobs
   and attachment operations. Keep them quiesced through transfer and the
   controller's stop decision. `--quiesced` records the caller's assertion.
   A power response or lack of traffic alone gives no write fence.
2. Capture the base generation in a protected staging directory.

   ```sh
   "$vault_cli" snapshot --source /data --quiesced --vault "$lease_dir" \
     --key "$key_dir/home.key" --generation 1
   ```

3. Transfer only the receipt's encrypted `artifact` to independent storage.
   The receipt also gives `generation` and `sha256`. Compare the receipt
   with the SHA-256 of the bytes actually received, for example with
   `sha256sum -- "$received_artifact"`. Keep receipts and paths private.
   Have the controller confirm durable receipt before atomically advancing
   its accepted pin. The controller must keep the Home awake if capture,
   transfer, or pin acceptance fails.
4. For the next capture, make encrypted files for generations 1 through
   the accepted head available in an owner-only directory. Supply the
   prior accepted SHA-256 from the controller. The input chain may sit in
   `--vault` or in a separate `--parent-vault` when you stage each candidate
   in a fresh directory.

   ```sh
   "$vault_cli" snapshot --source /data --quiesced --vault "$lease_dir" \
     --key "$key_dir/home.key" --generation "$next_generation" \
     --parent-sha256 "$accepted_sha256" --parent-vault "$chain_dir"
   ```

Keep the previous accepted pins and all artifacts required to restore them.
An existing generation in a staging directory can return its original
receipt after a retry only if it verifies and matches the new capture and
parent. For a changed capture or a distinct controller attempt, create a
fresh staging directory. The controller must serialize acceptance by Home
and commit at most one digest per generation.

## Restore a pinned generation

Fence the former writer and confirm the replacement has never served
this Home. Get the expected generation and digest from the controller's
durable record. Stage `1.ombv` through the pinned generation in a private
directory with the original names and owner-only permissions. The vault
authenticates the pinned generation and walks its ancestry back to
generation 1. It never picks a generation from a directory listing.

```sh
"$vault_cli" verify --vault "$chain_dir" --key "$key_dir/home.key" \
  --generation "$expected_generation" --sha256 "$expected_sha256"

"$vault_cli" restore --vault "$chain_dir" --key "$key_dir/home.key" \
  --generation "$expected_generation" --sha256 "$expected_sha256" \
  --destination "$replacement_parent/data"
```

`verify` and `restore` each replay and verify the pin. Use `verify` for
a drill without installing a tree. Run it on a protected working copy
when the independent store must contain ciphertext only.

Give `restore` an absent child path in an owner-only parent. It refuses
an existing path, including an empty directory or a dangling link.
Treat exit zero as the completion signal. If the process or its caller
loses the result, keep startup fenced. An existing destination has an
unknown completion status. Use a different absent path for a fresh
restore. After success, mount the recovered tree as `/data` with the
original Home identity and run the controller's startup and cutover checks.

## Run the synthetic operator drill

From the repository root, run the exact CLI drill with disposable inputs.

```sh
cargo test --locked --manifest-path product/vault/Cargo.toml --test cli \
  operator_restore_drill -- --exact
```

The drill commits a SQLite row and its attachment, captures the base,
then commits a second write in WAL mode. It copies only encrypted
artifacts into a second directory and compares both receipt digests.
It removes the primary path from service and restores both pinned
generations. It verifies the real SQLite rows and attachment bytes in each
restore. It then writes and recovers a third row from the replacement.

Run all fault cases with the same command without
`operator_restore_drill -- --exact`. The cases force write failures during publication and restore. They also
race different captures, corrupt SQLite, truncate and alter ciphertext, and
try a wrong key, a stale pin, a missing parent, and a nonempty destination.
They restore an uploaded SQLite document linked into a boxed conversation,
along with linked files that only resemble SQLite. A live database hard
link blocks publication and the previous generation remains usable.

## Format and recovery limits

- Each encrypted generation has a full tree manifest and the new file
  contents relative to its immediate predecessor. A removal or permission
  change lives in the manifest. Orion's XChaCha20-Poly1305 secretstream
  authenticates the manifest version, parent digest, and payloads under
  the Home key. Readers require the authenticated final frame. The
  controller's independent ciphertext digest pins the chosen history.
  [Orion streaming API](https://docs.rs/orion/0.18.2/orion/aead/streaming/index.html)
- The stock Home database paths cover messages, runtime, bursts, registry,
  automation queues, platform runs, speech devices, sync, team direct
  messages, and workspace backup jobs. The tool copies their WAL or rollback
  journal alongside the database, omits rebuildable shared-memory indexes,
  and runs `PRAGMA integrity_check` on disposable recovery copies. An
  external write receipt is needed to establish which writes had been
  acknowledged before loss. [SQLite WAL recovery](https://www.sqlite.org/wal.html)
- Other files are captured by path and bytes. Stored uploads under
  `.openmausbot/attachments` and their boxed copies under
  `.openmausbot/box-uploads` keep their contents and contained hard links,
  including uploads with SQLite headers. [Stock upload storage](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/attachments.ts#L157-L159)
  [Stock boxed links](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/box-attachments.ts#L18-L35)
- Staging has plaintext and may remain after a forced process stop. Keep it
  private. A snapshot can need two trees' worth of plaintext staging plus
  the new artifact. A restore needs the file contents and the staged tree.
  Verification reads the entire selected history. Retain the complete
  chain and allow time for verification in the quiescence window.
- The format preserves regular files, directories, symlink text, Unix modes,
  and numeric owners. It never follows a stored symlink. A link to an
  external path still needs its target on the replacement. The tool preserves
  regular-file hard links contained in the volume. It refuses database hard
  links, hard links to paths outside the volume, special files, nested
  filesystems, set-ID regular files, and non-UTF-8 names or link targets.
  ACLs, extended attributes, modification times, and external mounts are
  outside the format.
- Writes after the last accepted generation remain exposed to disk loss.
  The CLI provides generation replay. The controller owns capture cadence,
  storage, freshness, fencing, and cutover. The synthetic drill covers
  those file operations, with no Boat instance or real Home involved.
