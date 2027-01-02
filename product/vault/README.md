# Encrypted backup CLI (`omb-vault`)

Creates, verifies, and restores encrypted incremental generations of a stock Cloud Home volume on Linux (`openat2` and `RENAME_NOREPLACE` required; bundles SQLite). For JuiceFS metadata generations, see [metadata restore](../../docs/data-mount/README.md#restore) (`restore --juicefs`).

## Build and usage

```sh
cargo build --release --locked --manifest-path product/vault/Cargo.toml
vault="$PWD/product/vault/target/release/omb-vault"
```

Keep key, vault, and restore parent directories outside `--source`, owned by the CLI user, with mode `0700` and no symlinked ancestors:

```sh
"$vault" keygen --key "$key_dir/home.key"
"$vault" snapshot --source /data --quiesced --vault "$lease_dir" \
	--key "$key_dir/home.key" --generation 1
"$vault" snapshot --source /data --quiesced --vault "$lease_dir" \
	--key "$key_dir/home.key" --generation "$next" \
	--parent-sha256 "$parent_sha" --parent-vault "$chain_dir"
"$vault" verify --vault "$chain_dir" --key "$key_dir/home.key" \
	--generation "$gen" --sha256 "$sha"
"$vault" restore --vault "$chain_dir" --key "$key_dir/home.key" \
	--generation "$gen" --sha256 "$sha" --destination "$parent/data"
```

## Format and safety guarantees

- **Encryption**: Orion XChaCha20-Poly1305 secretstream authenticates the manifest, parent SHA-256, and delta payloads under the mode-0600 Home key. `verify` and `restore` replay and validate the full ancestry back to generation 1; `restore` refuses any existing destination.
- **SQLite integrity**: copies WAL and rollback journals alongside stock DBs, omits `-shm`, and runs `PRAGMA integrity_check` (`trusted_schema=false`) on recovery copies.
- **Filesystem safety**: preserves regular files, directories, symlink text (never followed), modes, numeric UID/GID, and contained non-DB hard links. Refuses DB/external hard links, special files, nested mounts, set-ID files, and non-UTF-8 paths.

## Checks

```sh
cargo test --locked --manifest-path product/vault/Cargo.toml --test cli
```
