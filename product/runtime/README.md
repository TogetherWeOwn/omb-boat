# Private Boat runtime

To back all of `/data` with JuiceFS and R2, follow the [opt-in data mount guide](../../docs/data-mount/README.md). The default is local storage.

For a separate, bounded R2 working folder, follow the [optional files mount guide](../../docs/files.md) before starting Home.

`omb-runtime` starts the pinned stock Cloud Home image and serves one private origin. It validates Worker traffic before forwarding to Home. When Home consents to sleep, the runtime holds local writers still while Vault creates an encrypted backup. The Worker owns the external backup pin, wake alarm and Boat stop.

## Provision a dedicated machine

1. Build on a compatible Linux system with `cargo build --release --locked --manifest-path product/runtime/Cargo.toml`.
2. Install the trusted `omb-runtime` and `omb-vault` binaries in `/home/user/omb/bin`. Install Docker with the local Unix socket available to the Boat user.
3. Create `/home/user/omb`, `/home/user/omb/data` and `/home/user/omb/runtime-state` with mode 0700. On a replacement, restore to the absent data path before starting. Stage the independently verified ciphertext chain as `runtime-state/chain/1.ombv` through the pinned generation. Use mode 0700 for the chain directory and mode 0600 for its files. The Boat runtime user owns the chain.
4. Grant the installed Vault binary read and directory-search access with `sudo -n setcap cap_dac_read_search=ep /home/user/omb/bin/omb-vault`. Stock Home assigns its data tree to its service UID. The capability lets the Boat user capture that tree while keeping its permissions and ownership intact. Reapply it when replacing the binary. Verify the trusted binary and the capability on the dedicated machine before enabling sleep. [Stock volume ownership](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home-start.ts#L419-L437)
5. Use `boat-only` inbound and keep outbound networking enabled. Publish only port 8787 with the official CLI from outside the VM. Use `"$BOAT_CLI" host "$SANDBOX_ID" 8787 --private --localhost`. Record the HTTPS origin and port-auth value privately. [Boat port hosting](https://docs.boat.dev/hosting/host-cli#boat-host-sandbox-id-port), [Boat inbound policy](https://docs.boat.dev/network-policy/inbound#publish-a-port)
6. Install the protected configuration and run `/home/user/omb/bin/omb-runtime start`. Probe `GET /api/health` through the private origin with the Boat cookie and runtime header. Check Home's stock readiness response before admitting browser traffic.

The runtime binds `127.0.0.1:8787`. It publishes Home on `127.0.0.1:8080` with bridge networking and one writable `/data` mount. The managed container name is `omb-boat-runtime-home`. Its image is `ghcr.io/milind-soni/openmausbot-cloud-home@sha256:34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767`. Only the five stock bootstrap variables cross the container configuration boundary. Keep other writers off the data directory.

## Configuration reference

Write `/home/user/omb/runtime.json` as a mode-0600 file owned by the runtime user. Both origins must be canonical HTTPS origins without a trailing slash. This example uses synthetic origins.

```json
{
  "publicOrigin": "https://home.example.test",
  "boatOrigin": "https://origin.example.test",
  "dataDir": "/home/user/omb/data",
  "stateDir": "/home/user/omb/runtime-state",
  "runtimeTokenFile": "/home/user/omb/runtime.token",
  "homeEnvFile": "/home/user/omb/home.env",
  "vaultKeyFile": "/home/user/omb/vault.key",
  "vaultBin": "/home/user/omb/bin/omb-vault"
}
```

Keep these files outside the data mount. Use mode 0600 for the token, Home environment and Vault key. The token file contains the Worker's 43-character base64url runtime token and may end with one newline. Generate the Vault key with `omb-vault keygen --key PATH` and keep an independently recoverable copy.

Use literal `KEY=value` lines in `home.env`. Supply `OMB_CLOUD_ROLE=home`, `OMB_CLOUD_MACHINE_ID` as the stock Home UUID, `OMB_CLOUD_ADMIN_URL` as an HTTPS origin, `OMB_CLOUD_BOOTSTRAP_SECRET` as a 43-character base64url secret, and `OMB_PUBLIC_URL` equal to `publicOrigin`. Preserve the stock Home UUID across a restore of that Home's volume. Keep the Boat ID separate.

`omb-runtime [--config FILE] start` detaches the supervisor and waits for a startup receipt. The supervisor gives Docker up to five minutes to become available, pull the pinned image if missing, and reconcile the container. It checks observed state before retrying an unconfirmed pull, create or start. It uses the existing data bind mount when the VM resumes without a Docker cache. Concurrent invocations share startup and return a receipt only after the supervisor is ready. A startup failure returns a nonzero exit status. `omb-runtime [--config FILE] serve` runs the same supervisor in the foreground. Detached diagnostics go in `stateDir/runtime.log`. The start receipt establishes supervisor startup. Application readiness comes from the authenticated stock health endpoint. Submit the startup command through Boat as detached work and probe health separately. Budget for Boat resume and Home readiness outside the supervisor's five-minute window. [Docker pull cancellation](https://docs.docker.com/reference/cli/docker/image/pull/#cancel-a-pull)

## Container sandbox

Set `"sandbox": true` in `runtime.json` after provisioning the host.
Omitting the field or setting it to false retains legacy Docker behavior.
New operator installs and recoveries enable it. Existing Homes can opt in
during the [same-Boat upgrade](../operator/README.md#enable-the-container-sandbox-on-an-existing-boat).

Sandboxed Home uses the [pinned upstream profiles](sandbox/README.md),
Docker init, 512 MiB of shared memory and no new privileges. It drops all
Docker capabilities and adds `CHOWN`, `DAC_OVERRIDE`, `SETUID`, `SETGID`,
`KILL` and `SYS_CHROOT`. Docker evaluates the seccomp profile's `chroot` rule
against that initial capability set, and stock `cloud-home-start` checks the
volume marker via `access(2)` as `ruid=0` on the owner-only `0700` `/data`
bind mount before dropping to unprivileged `maus` children (which run with an
empty capability set; `seccomp-omb-home.json` unlocks no extra syscalls for
`DAC_OVERRIDE`). The profile pair permits nested user namespaces
for stock Chrome and bubblewrap. The AppArmor policy supplies restrictions
for the paths exposed by Docker's `systempaths=unconfined`.

The supervisor checks Docker's AppArmor and seccomp support and calls
`sudo -n /usr/local/libexec/omb-sandbox-check` before Docker create or start.
The host helper verifies both files by SHA-256, loads the verified AppArmor
policy and confirms enforce mode. A cold Boat resume can restore the files
after the boot-time AppArmor service has already run. The managed container
uses restart policy `no` so the runtime owns that startup sequence. The
supervisor refuses a container whose inspected settings differ from the
pinned configuration. Diagnose host-check failures by running the same
helper as the Boat user and inspecting `stateDir/runtime.log`.

`"filesMount": true` can be used together with `"sandbox": true`. The
supervisor requires both host checks around the applicable Docker effects.
A live freeze lease keeps app admission closed after cold wake until thaw
or expiry starts the verified Home.

## Origin requests

For each app request, the Worker supplies the Boat `_port_auth` cookie and `X-Omb-Runtime` with the runtime token. It validates the browser Origin against the public origin and replaces a present Origin with the Boat origin for the private hop. The runtime validates Origin, removes both origin credentials, and sets Home's Host and HTTPS forwarding headers. It restores a present Origin to the public origin and preserves the signed request target and body. Home response bodies stream back to the Worker. WebSockets use the same authorization and forwarding rules.

The [owner-page grant transport](../edge/README.md#open-owner-only-published-pages)
also supplies `X-Omb-Page-Origin` on its authenticated private hop. The
runtime requires that value to match its configured app origin and accepts
only GET and HEAD on the stock page routes. It strips the marker before
forwarding and echoes the validated origin to the Worker. Only
`/api/owner-page-files/<token>/<file>` can carry the literal
`Origin: null` past this check. On this hop the runtime strips Cookie and
Authorization from file reads, and maintains its normal sleep admission
guard while the response streams. The Worker and runtime changes are both
required for owner-page grant reads.

For an approved upgrade, install the runtime that understands the page hop
before switching the Worker. For rollback, switch back the Worker first.
The updated runtime accepts ordinary traffic from the previous Worker. An
updated Worker only delivers a page-hop reply after the runtime returns the
validated origin. If a browser loses a reply during a mixed-version
interval, have Home issue a fresh code after both components match.

Use the native signed `POST /api/cloud/power/sleep` route immediately before preparing a backup. The runtime returns 409 while a proxied response or tunnel is active. It grants one prepare attempt when Home returns 200 with `ok: true`. The grant expires after ten seconds. App admission returns 503 during the grant and freeze. A refusal reopens admission. The Worker can thaw to cancel unused consent.

All `/_omb/*` runtime requests require `Authorization: Bearer RUNTIME_TOKEN` and use the Boat cookie. These routes stay private to the Worker. Treat any status besides 200 as a failed operation.

| Request | Successful reply |
| --- | --- |
| `POST /_omb/prepare` with `{lease,generation,parentSha256,expiresAt}` | `{lease,generation,sha256,bytes,expiresAt}` |
| `GET /_omb/archive` with `X-Omb-Lease` | Streams the leased encrypted artifact |
| `HEAD /_omb/archive` with `X-Omb-Lease` | Confirms the same live Docker pause and artifact size |
| `POST /_omb/thaw` with `{lease}` | `{"ok":true}` |

Use a fresh 32-character lowercase hex lease, positive generation and expiry in Unix milliseconds. The expiry must be within 90 seconds and fit within native consent. Use a null parent for generation 1 and the independently committed preceding SHA-256 digest for later generations. The runtime links the committed local candidate into its parent chain by digest. Vault validates the chain before publishing the new artifact.

The runtime journals the lease before it pauses Docker. It runs Vault with the confirmed pause and records the receipt before returning success. A restarted supervisor preserves the lease and checks the Docker pause again before returning the receipt or archive. A repeat with identical fields returns the same committed capture receipt while the lease is live. A new attempt after thaw uses fresh consent and a new lease, even for the same uncommitted generation. Candidate files stay under protected runtime state.

Before dispatching stop, the Worker verifies ciphertext readback, commits the external pin, confirms the exact alarm, applies visit fencing and makes the final `HEAD` check with enough lease time left for Boat to accept the operation. If any step is unconfirmed, thaw and reconcile while Home is awake. Send matching thaw on resumed machines before admitting app traffic. Thaw cancels capture, closes archive streams and releases the Docker pause. It succeeds after an earlier release and refuses a different active lease. The watchdog also thaws on elapsed lease time. If the whole supervisor process exits, `start` resumes lease reconciliation from the on-disk journal.

## Synthetic checks

```sh
cargo fmt --manifest-path product/runtime/Cargo.toml -- --check
cargo clippy --workspace --locked --all-targets --manifest-path product/runtime/Cargo.toml -- -D warnings
cargo test --workspace --locked --manifest-path product/runtime/Cargo.toml
```

The tests use loopback Home traffic and Python 3 fixtures for Docker and Vault. They exercise the HTTP server and native CLI without a Boat machine, real Home or recovery key.
