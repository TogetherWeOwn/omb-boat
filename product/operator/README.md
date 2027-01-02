# Operator CLI (`omb-operator`)

Control-host CLI for provisioning, monitoring, upgrading, key-rotating, fencing, and recovering one independent personal Home on Boat. Requires `curl` 8.4+ and the official `boat` CLI signed into your personal account (`--org personal --no-update`).

## Setup and first install

Create a mode-0700 state directory and a mode-0600 `config.json`:

```json
{
	"publicOrigin": "https://home.example.workers.dev",
	"appOrigin": "https://bookmark.example.com",
	"cloudAdminUrl": "https://home.example.workers.dev",
	"ownerEmail": "owner@example.test"
}
```

`appOrigin` is optional and follows the [custom bookmark rules](../edge/README.md#custom-bookmark). Run:

```sh
op() { omb-operator --state-dir "$operator_dir" --boat "$boat_cli" "$@"; }

op init --config "$config_file" --vault "$vault_bin"
op install --runtime "$runtime_bin" --vault "$vault_bin"
op start
op bindings --approved-private-deployment [--issue-key | --key-file "$issued_key_file"]
```

- `init` creates `state.json`, Home UUID, independent credentials, and the Vault key.
- `install` checks personal included capacity (35 min headroom, 3 starts/window, `$0` next start), creates one `boat-only` VM (`project=omb-boat`, `task=personal-home`), hosts private port `8787`, uploads binaries/config/sandbox profiles, sets `cap_dac_read_search` on `omb-vault`, and enables `"sandbox": true`. Pass `--transfer-source-ipv4 YOUR_IP` if `boat files put` returns `inbound_closed`.
- `start` runs `omb-runtime start` and waits for authenticated `/api/health`.
- `bindings` writes `key-request.json` or verifies an issued 30-day scoped Boat key and writes mode-0600 `bindings-<incarnation>.json`.

## Monitor without waking Home

```sh
op check [--warn-key-days 7] [--verify-backup --vault "$vault_bin"]
```

Prints one `v: 1` JSON report and exits `0` iff `ok: true`. Never wakes Boat or mutates pins. Checks Worker reachability/pause/generation, Boat state and `boat-only` network, scoped key expiry days, signed Home health/isolation when awake, and (with `--verify-backup`) isolated full-chain Vault verification. See the [systemd user timer](../../docs/operations.md#schedule-a-read-only-check).

## Check the active Home

```sh
op health [--diagnose]
```

Opens the operator lock read-only, verifies the active Worker and Boat binding, and queries stock Home's signed `/api/cloud/health`, `/api/cloud/box`, and (with `--diagnose`) `/api/cloud/diagnose` directly via the private runtime. Prints a `v: 1` sanitized JSON summary (clock, disk, `box`, checks, seccomp, optional diagnose counts) and exits `0`. See [troubleshooting](../../docs/operations.md#troubleshoot-a-failed-step).

## Renew the Worker key on the same Home

Rotate the 30-day scoped Boat key in place without changing the VM or Worker namespace:

1. `op renew-key prepare`. writes `renewal-request.json` with a unique key name and target bindings file.
2. Issue the key once with `boat --org personal --no-update api-key create ... > "$issued_key_file"`.
3. `op renew-key stage --key-file "$issued_key_file"`. verifies scope/expiry/access and writes candidate bindings.
4. Deploy the candidate bindings to the Worker and verify bookmark traffic and readiness.
5. `op renew-key commit --deployed-key-id "$candidate_key_id"`. records confirmation and retires the previous key (or writes `key-retirement.json` for manual revocation).

Before commit, abort with `op renew-key abort --current-deployment-confirmed` (staged) or `op renew-key abort [--confirm-create-never-attempted NAME]` (unstaged).

## Export and verify backups

```sh
op export --vault "$vault_bin"
```

Downloads encrypted generations `1..head` from the Worker, verifies the full chain with `omb-vault`, and atomically advances local `head.json` and `pins/`.

## Upgrade the stock Home image

```sh
op upgrade-image --image "$image_ref" --vault "$vault_bin"
op upgrade-image --image "$image_ref" --vault "$vault_bin" --confirm-upgrade
```

Without `--confirm-upgrade`, validates the image reference (`ghcr.io/milind-soni/openmausbot-cloud-home(:TAG|@sha256:...)`) and prints a dry-run plan. With `--confirm-upgrade`, pulls the image, pauses the Worker, exports and captures a fresh pre-upgrade Vault generation under `pre-upgrade/`, runs `omb-runtime switch-image`, verifies health/mounts/sandbox, and reactivates. Automatically rolls back on failure (and still exits `1`). If interrupted, see [pause cancellation and reconciliation](../../docs/operations.md#cancel-a-planned-pause-or-roll-back-code).

## Confirm a runtime switch on the same Boat

Record a manually performed `omb-runtime` (and optional `omb-vault`) binary switch or rollback while the Worker is paused:

1. Run `op pause` (or `op pause --refresh`) and `op export --vault "$vault_bin"`.
2. Manually stage the replacement binary under `/home/user/omb/bin/` and update `/home/user/omb/binaries.sha256`.
3. Verify and record the switch while the same pause holds:

```sh
op confirm-runtime --previous "$prev_runtime" --runtime "$next_runtime" \
	[--previous-vault "$prev_vault"] --vault "$vault_bin" --confirm-switch
```

4. Verify readiness and resume the Worker via `POST /_omb/activate` + `op pause --reconcile`.

## Enable the container sandbox on an existing Boat

Under a verified pause (`op pause` + `op export`), copy the four files from `product/runtime/sandbox/` to a root-owned mode-0700 staging directory on the Boat VM, install them:

```sh
sudo -n install -d -m 755 -o root -g root /etc/mausbot /usr/local/libexec
sudo -n install -m 644 -o root -g root omb-home-narrow.apparmor /etc/apparmor.d/omb-home-narrow
sudo -n install -m 644 -o root -g root seccomp-omb-home.json /etc/mausbot/seccomp-omb-home.json
sudo -n install -m 755 -o root -g root omb-sandbox-check /usr/local/libexec/omb-sandbox-check
sudo -n /usr/sbin/visudo -cf omb-sandbox-sudoers
sudo -n install -m 440 -o root -g root omb-sandbox-sudoers /etc/sudoers.d/omb-sandbox
sudo -n /usr/local/libexec/omb-sandbox-check
```

Stop `omb-runtime`, stop and remove `omb-boat-runtime-home`, set `"sandbox": true` in `runtime.json`, stage the updated runtime binary, run `omb-runtime start`, confirm with `op confirm-runtime`, resume the Worker, and run the [live sandbox checks](../../docs/operations.md#verify-the-container-sandbox-on-boat).

## Fence, recover, and activate

1. `op pause` and `op export --vault "$vault_bin"`.
2. `op fence --vault "$vault_bin"` (pass `--loss-proof FILE` if Boat confirmed permanent writer loss). revokes old Boat keys and confirms a terminal retained stop.
3. `op recover --runtime "$runtime_bin" --vault "$vault_bin"` (optional `--app-origin "$app_origin"` to adopt a [custom bookmark](../../docs/operations.md#add-a-custom-bookmark), optional `--transfer-source-ipv4`).
4. `op start`, `op bindings --approved-private-deployment ...`, deploy bindings to the same paused Worker, and `op activate --vault "$vault_bin"`.

Run `op status` to inspect local phase, pending replacement, retired writers, and key renewal state. Repeat interrupted `install`, `export`, `fence`, `recover`, `pause`, or `activate` commands with the same journal to reconcile safely.

## Run synthetic checks

```sh
cargo fmt --manifest-path product/operator/Cargo.toml --all -- --check
cargo clippy --locked --manifest-path product/operator/Cargo.toml --all-targets -- -D warnings
cargo test --locked --workspace --manifest-path product/operator/Cargo.toml
```
