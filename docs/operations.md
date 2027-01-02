# Operate a personal OpenMausBot Home on Boat

Your permanent bookmark is a Cloudflare Worker with a SQLite Durable Object (`HOME` / `home`). It authenticates the owner, wakes one Boat sandbox, proxies to `omb-runtime` on private loopback port `8787`, and stores encrypted `omb-vault` generations and wake alarms. `omb-operator` runs on a separate Linux control host with its own verified backup chain.

Related guides: [optional R2 files mount](files.md), [opt-in JuiceFS data mount](data-mount/README.md), [compatibility notes](compatibility.md), [operator reference](../product/operator/README.md), and [Worker reference](../product/edge/README.md).

## Prerequisites and build

- **Control host**: Linux, Rust stable, Cargo, `curl` 8.4+, official `boat` CLI signed into your personal account (`--org personal --no-update`), and a synchronized clock.
- **Boat account**: personal wallet, extra starts disabled, paid continuation off, snapshots and disk retention on. Honor `~/.local/state/boat-clean/keep` holds. The operator requires 35 min included time/headroom and 3 starts per window for a 30 min TTL; the Worker requires 20 min for its 15 min TTL.
- **Cloudflare**: Workers Free or paid account with SQLite Durable Objects, Node 24, `wasm32-unknown-unknown`, `wasm-bindgen-cli 0.2.130`, and Wrangler. Preserve the Worker name and `HOME` namespace across deployments.
- **Boat VM**: Docker with local socket access, passwordless `sudo -n` for `setcap`, sandbox setup, and root-staged restore (`install`, `test`, `stat`, `sha256sum`, `sync`, GNU `mv --no-copy --no-clobber -T`), plus Linux `openat2` and `RENAME_NOREPLACE`.

```sh
cargo build --release --locked --manifest-path product/operator/Cargo.toml
cargo build --release --locked --manifest-path product/runtime/Cargo.toml
cargo build --release --locked --manifest-path product/vault/Cargo.toml
```

Create a mode-0700 operator directory and a mode-0600 `config.json` outside Git:

```json
{
	"publicOrigin": "https://home.example.workers.dev",
	"cloudAdminUrl": "https://home.example.workers.dev",
	"ownerEmail": "owner@example.test"
}
```

## First start and private bookmark

```sh
op() { "$operator_bin" --state-dir "$operator_dir" --boat "$boat_cli" "$@"; }

op init --config "$config_file" --vault "$vault_bin"
op install --runtime "$runtime_bin" --vault "$vault_bin"
op start
op bindings --approved-private-deployment
```

Read `key-request.json`, issue the 30-day sandbox-scoped Boat key (actions: `sandbox.read,sandbox.resume,sandbox.update,sandbox.stop,exec,account.read`), and import it (or pass `--issue-key` if the operator CLI has owner access):

```sh
(
	umask 077
	set -C
	"$boat_cli" --org personal --no-update api-key create "$key_name" \
		--sandbox "$machine_id" --actions "$key_actions" --ttl 30d --json \
		> "$issued_key_file"
)
op bindings --approved-private-deployment --key-file "$issued_key_file"
```

Deploy the Worker with the mode-0600 `bindings-<incarnation>.json`:

```sh
(
	cd product/edge || exit
	wrangler deploy --name "$worker_name" --secrets-file "$bindings_file"
)
```

Open the bookmark and sign in with `OWNER_KEY` (or enroll a passkey on `/_omb/manage`). Run `op health` to verify signed Home health and isolation. See [operator health check](../product/operator/README.md#check-the-active-home) and [phone/desktop pairing](../product/edge/README.md#pair-an-android-phone).

### Add a custom bookmark

Keep `PUBLIC_ORIGIN` on `workers.dev` for operator endpoints (`/_omb/{status,export,pause,activate}`). Attach one Custom Domain in Cloudflare Workers settings and set `BOOKMARK_ORIGIN` (lowercase HTTPS DNS origin, no port, path, or `.workers.dev`/`.boat.dev`/private TLDs).

- **Explicit app origin**: set `appOrigin` at `init` or pass `recover --app-origin "$app_origin"` on a fenced replacement. Generated `bindings-*.json` includes `BOOKMARK_ORIGIN`.
- **Alias-only bookmark**: merge a mode-0600 `bookmark_file` (`{"BOOKMARK_ORIGIN":"https://..."}`) with `bindings_file` into a fresh mode-0600 `deploy_bindings` before `wrangler deploy`:

```sh
(
	umask 077
	set -C
	jq -se 'select(.[0] | has("BOOKMARK_ORIGIN") | not)
		| .[0] + {BOOKMARK_ORIGIN: (.[1].BOOKMARK_ORIGIN | strings | select(length > 0))}' \
		"$bindings_file" "$bookmark_file" > "$deploy_bindings"
)
```

To roll back an alias-only bookmark, detach the Custom Domain and delete `BOOKMARK_ORIGIN` from Worker secrets. After an explicit app-origin cutover, keep an alias-capable Worker build and the custom domain attached.

## Schedule a read-only check

Run `op check` (or `op check --verify-backup --vault "$vault_bin"`) without waking a sleeping Home. See [JSON fields and thresholds](../product/operator/README.md#monitor-without-waking-home). Install user systemd units under `~/.config/systemd/user/`:

```ini
# omb-check.service
[Unit]
Description=Read-only Home health check

[Service]
Type=oneshot
UMask=0077
ExecStart=/opt/omb/omb-operator --state-dir %h/.local/state/omb/private --boat /usr/local/bin/boat check --warn-key-days 7
```

```ini
# omb-check.timer
[Unit]
Description=Check Home every hour

[Timer]
OnCalendar=hourly
Persistent=true
RandomizedDelaySec=3m

[Install]
WantedBy=timers.target
```

```sh
systemctl --user daemon-reload
systemctl --user enable --now omb-check.timer
```

## Sleep, alarms, and independent backups

When stock Home reports idle, the Worker requests signed sleep consent, freezes writers under an 85-second lease, streams and verifies an encrypted `omb-vault` generation (cap 128 MiB per generation, 800 MB SQLite reserve, 16,384 chunks/UTC day; see [backup limits](../product/edge/README.md#backup-limits)), confirms the Durable Object alarm (7 minutes before `nextDueAt`), and requests a normal Boat stop. Any failure, refusal, or new visit keeps Home awake.

Run `op export --vault "$vault_bin"` regularly and before maintenance or replacement. Keep `archives/`, `pins/`, `head.json`, and a separate copy of `vault.key` off Boat. Wait for generation 1 before any planned pause you intend to reverse (activation requires a committed pin).

## Restore service after machine loss or a planned replacement

Verify replacement Boat prerequisites (non-interactive `sudo -n`, GNU `mv --no-copy --no-clobber -T`, Linux `openat2`) before fencing the old writer.

### Fence and restore

1. `op pause`. records `pauseId`, blocks new Worker traffic, and suppresses cron/alarm reconciliation. Retry HTTP 409 while in-flight control drains.
2. `op export --vault "$vault_bin"`. downloads and verifies the final committed pin.
3. `op fence --vault "$vault_bin"`. verifies the pin, revokes the old Boat key (and any pending renewal candidate; if manual revocation is required, revoke the ID in `key-retirement.json` and retry), and confirms a terminal retained Boat stop. For permanent machine loss, pass `--loss-proof FILE` (`machineId`, `providerReference`, `writerPermanentlyUnavailable: true`).
4. `op recover --runtime "$runtime_bin" --vault "$vault_bin"` (add `--app-origin "$app_origin"` on the first invocation to adopt a custom app origin). provisions a clean Boat VM, restores the verified tree with numeric ownership in root staging, and atomically publishes it.
5. `op start`, issue and deploy replacement bindings to the **same paused Worker**, then run `op activate --vault "$vault_bin"`. Verify access at the bookmark and read back a known restored write.

If `op pause` or `op activate` loses its reply, repeat the same command with the same journal; `op activate` reconciles against `lastActivation` in `/_omb/status`.

## Change credentials, update, or roll back

- **Key renewal**: follow [same-machine key renewal](../product/operator/README.md#renew-the-worker-key-on-the-same-home) (`op renew-key prepare|stage|commit|abort`).
- **Runtime or Vault binary switch**: follow [same-Boat runtime switch](../product/operator/README.md#confirm-a-runtime-switch-on-the-same-boat) (`op confirm-runtime`).
- **Stock Home image upgrade**: follow [image upgrade](../product/operator/README.md#upgrade-the-stock-home-image) (`op upgrade-image --confirm-upgrade`).

### Verify the container sandbox on Boat

Follow [enable the container sandbox](../product/operator/README.md#enable-the-container-sandbox-on-an-existing-boat) with `"sandbox": true` (and [Files setup](files/README.md#enable-and-verify) if testing `"filesMount": true`). On the target sandbox (`$id`), verify warm enforcement, Chrome sandbox, signed isolation, and cold-resume AppArmor hydration:

```sh
home=omb-boat-runtime-home
boat exec "$id" -- sudo -n grep -Fx 'omb-home-narrow (enforce)' /sys/kernel/security/apparmor/profiles
boat exec "$id" -- docker inspect --format '{{.AppArmorProfile}} {{.HostConfig.Privileged}} {{.HostConfig.Init}} {{.HostConfig.ShmSize}}' "$home"
boat exec "$id" --timeout 120 -- docker exec --user maus "$home" \
	/opt/openmausbot-browser/chrome --headless=new --disable-dev-shm-usage --no-first-run --dump-dom about:blank
op health --diagnose
```

Expect `omb-home-narrow false true 536870912`, `isolation.box: "bwrap"`, and `isolation.hardening.seccomp: "on"`. To test cold resume, stop `omb-runtime` first so its crash watchdog does not restart Home, stop the container cleanly, run `boat stop "$id"` and `boat resume "$id" --fresh-machine --ttl 1800`, run `/home/user/omb/bin/omb-runtime start`, and repeat the checks.

### Cancel a planned pause or roll back code

Before `op fence`, cancel maintenance by posting the saved `{generation, sha256, boatMachineId, pauseId}` to `POST /_omb/activate` with `Authorization: Bearer EXPORT_KEY`, then run `op pause --reconcile`. Use `op pause --refresh` only to deliberately start a new maintenance pause.

For code rollback, confirm pause, verify the rollback build understands the current backup size/format and journal, preserve current bindings and namespace, and verify readiness and alarms before reopening traffic.

## Troubleshoot a failed step

| Symptom | What to check |
| --- | --- |
| Vault mismatch or bad Boat exec receipt | Keep paused; compare local binary SHA-256 with staged copy; retry `recover` only if no data was published. |
| Lost create or resume reply | Run `op status` and inspect Boat labels/state before retrying. Definite `no_ready_machine` allows an explicit retry. |
| `inbound_closed` on upload | Pass `--transfer-source-ipv4 YOUR_IP` to `install` or `recover` for a temporary single-host SCP rule; confirm closure before startup. |
| SSH `ControlPath` too long | Use a shorter private path for the Boat CLI home directory. |
| Boat ready but bookmark waiting | Allow the 5-minute cold Docker pull budget and inspect `/home/user/omb/runtime-state/runtime.log`. |
| `op health` returns `offline`, `busy`, `paused`, `changed`, or `unavailable` | Reconcile Boat state, pending maintenance, credentials, clock skew, or runtime connectivity. |
| App returns 503 during capture | Check the freeze lease; the watchdog thaws on expiry and `omb-runtime start` reconciles on-disk leases. |
| Owner form returns 403 on submit | Check the Worker revision and exact bookmark origin (`Referrer-Policy: same-origin` is required on the login form). |

## Release checks

Run local product and edge runtime checks plus the browser and Vault verification skill before deploying:

```sh
scripts/test-check-product
scripts/check-product
scripts/check-edge-runtime
```

Check `GET /_omb/status` with `EXPORT_KEY` before and after cutover. The Worker records `resumeRequests` on dispatch, increments `resumeAccepted` immediately on HTTP 202 (or after a confirming ready Boat read on HTTP 200), and stores the last HTTP status in `lastResumeHttpStatus`. Reconcile Boat periods and authenticated Home readiness alongside controller counters.
