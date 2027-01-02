# Private Boat runtime (`omb-runtime`)

Supervises the pinned stock Cloud Home container (`omb-boat-runtime-home`), terminates authenticated Worker hops on loopback `127.0.0.1:8787`, and coordinates quiesced `omb-vault` captures during planned sleep. Optional storage modes: [JuiceFS data mount](../../docs/data-mount/README.md) and [R2 files mount](../../docs/files.md).

## Provisioning and config

Build with `cargo build --release --locked --manifest-path product/runtime/Cargo.toml`. Install `omb-runtime` and `omb-vault` under `/home/user/omb/bin` with `sudo -n setcap cap_dac_read_search=ep /home/user/omb/bin/omb-vault`, host port `8787` privately via `boat host "$SANDBOX_ID" 8787 --private --localhost`, and write mode-0600 `/home/user/omb/runtime.json`:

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

`home.env` (mode 0600) supplies the five stock bootstrap variables (`OMB_CLOUD_ROLE=home`, `OMB_CLOUD_MACHINE_ID`, `OMB_CLOUD_ADMIN_URL`, `OMB_CLOUD_BOOTSTRAP_SECRET`, `OMB_PUBLIC_URL`).

Commands: `omb-runtime [--config FILE] start` (detaches supervisor, 5-minute Docker pull/start budget), `serve` (foreground), `image-info`, `switch-image`, `rollback-image`.

## Container sandbox

Set `"sandbox": true` (default for new operator installs; see [existing-Boat upgrade](../operator/README.md#enable-the-container-sandbox-on-an-existing-boat)). Applies the [pinned AppArmor and seccomp profiles](sandbox/README.md), Docker init, 512 MiB `/dev/shm`, `no-new-privileges`, and only `CHOWN`, `DAC_OVERRIDE`, `SETUID`, `SETGID`, `KILL`, `SYS_CHROOT` with restart policy `no`. Before create/start, runs `sudo -n /usr/local/libexec/omb-sandbox-check` to verify SHA-256 digests and reload AppArmor in enforce mode.

## Proxy and backup lease API

Every Worker request carries `_port_auth` and `X-Omb-Runtime`. The runtime strips credentials, validates `Origin`, restores public `Host`/`Origin` forwarding headers, streams HTTP/WebSocket bodies, and relays [owner-only published pages](../edge/README.md#open-owner-only-published-pages) (`X-Omb-Page-Origin`, allowing `Origin: null` only on `/api/owner-page-files/`).

Sleep consent (`POST /api/cloud/power/sleep`) returns `409` while any proxied stream/request is active, otherwise grants a 10-second prepare window. Private `/_omb/*` routes require `Authorization: Bearer RUNTIME_TOKEN`:

| Route | Behavior |
| --- | --- |
| `POST /_omb/prepare` | Journals 32-hex lease (<=90s), pauses Docker, runs `omb-vault snapshot`, returns `{lease,generation,sha256,bytes,expiresAt}`. |
| `GET` / `HEAD /_omb/archive` (`X-Omb-Lease`) | Verifies live Docker pause (and mounts when enabled) and streams the leased ciphertext. |
| `POST /_omb/thaw` | Cancels capture, unpauses Docker, and clears the lease. Watchdog also thaws on expiry. |

## Checks

```sh
cargo fmt --manifest-path product/runtime/Cargo.toml -- --check
cargo clippy --workspace --locked --all-targets --manifest-path product/runtime/Cargo.toml -- -D warnings
cargo test --workspace --locked --manifest-path product/runtime/Cargo.toml
```
