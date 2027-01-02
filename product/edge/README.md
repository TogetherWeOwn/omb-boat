# Private Home bookmark

Cloudflare Worker and SQLite Durable Object (`HOME` / `home`) that authenticates the owner, wakes one preconfigured Boat sandbox, proxies to `omb-runtime`, and manages wake alarms and encrypted backup generations. See the [operations guide](../../docs/operations.md#release-checks) for deployment and release checks.

## Run locally

Requires stable Rust (`rustfmt`, `clippy`, `wasm32-unknown-unknown`), `wasm-bindgen-cli 0.2.130`, and Node 24:

```sh
cargo fmt --all --check
cargo test --workspace --locked
cargo clippy --workspace --locked --all-targets -- -D warnings
./build.sh
npm ci --ignore-scripts
npm test
```

## Sign in, Manage Home, and passkeys

Open `/_omb/manage` on `PUBLIC_ORIGIN` or `BOOKMARK_ORIGIN` to inspect status, storage, grants, and power settings without waking a sleeping Home. Each host issues its own 7-day `HttpOnly; Secure; SameSite=Strict` `__Host-omb-edge` cookie.

- **Dashboard (`GET /_omb/manage/data`)**: returns phase, alarm, wake receipts, counters, backup generation/bytes, SQLite usage, daily chunk budget, optional R2 `FILES_BUCKET` totals (capped at 5×1,000 objects), active grant counts, passkeys, and (when awake) live signed power/health/isolation reports with sanitized busy codes (`turn`, `run`, `handoff`, `live-call`, `computer`, `due-soon`, `maintenance`, `recent-activity`, `recent-work`, `just-woke`).
- **Power settings (`POST /_omb/manage/settings`)**: updates `idleMinutes` (`5`, `10`, `30`) and `stayAwakeMinutes` (`0` or `120`) in `powerPrefs/v1`. `ledger/v1` tracks 24h/7d/30d awake observations (up to 512 intervals).
- **Readiness (`GET /_omb/ready`)**: polled by the waiting page while waking; finishes pending wakes without recording visits or requesting new Boat resumes.
- **Passkeys (`/_omb/passkeys/*`)**: stores up to 8 origin-bound ES256 WebAuthn registrations in `passkeys/v1` (single-use 2-minute challenges, WebCrypto P-256 verification, advancing counters or 0/0). Keep `OWNER_KEY` for recovery.
- **Static asset cache**: authenticated canonical GETs for hashed `/assets/*-<hash>.{js,css,woff2,svg,png,webp,ico}` (<= 10 MiB, cacheable upstream) are cached in Cloudflare's default cache and served with `x-omb-edge-cache: hit` without waking Boat.

## Pair an Android phone

Sign in at the custom bookmark (`BOOKMARK_ORIGIN`) and open **Settings → Devices → Add device → Phone** (or visit `/_omb/android` as a fallback). The Worker renders the stock `openmausbot://pair` invitation locally as an SVG QR with zero external image calls. Scan in the Android app or enter the bookmark URL and 12-character code.

## Connect the Windows desktop app

On the custom bookmark, open **Settings → Devices → Add device → Computer → Create computer link** to mint a 2-minute `/pair#code=...` URL. Paste it into the desktop app under **+ → Connect to another computer**. The landing page strips `#code=` immediately, never wakes Boat on load, and registers a keyed fingerprint of the stock session cookie on exchange.

## How bookmark pairing works

On `BOOKMARK_ORIGIN` only, the Worker injects `devices.js` into authenticated root HTML to adapt the Devices panels and caches the public environment descriptor on invitation creation. Native `/api/pair`, `/api/auth/pair`, `/api/auth/stream-ticket`, and `/api/health` identity probes verify against the bounded `phone/v1` HMAC registry (16 invitations, 32 devices, 64 tickets, 32 browser sessions) before waking Boat. Desktop lending (`POST /api/shared-computers/*` and marked `GET /api/auth/session`) requires an exact registered desktop cookie and matching personal Home discovery.

## Open owner-only published pages

Relays stock owner-only pages (`GET`/`HEAD /api/published-pages/<id>/...` with `?omb_page_code=` or `omb_owner_page` cookie) and sandboxed file reads (`GET`/`HEAD /api/owner-page-files/<token>/...`, allowing `Origin: null`) to an already-awake Home with a 6-second deadline and no wake or visit increment. See [custom bookmark setup](../../docs/operations.md#add-a-custom-bookmark).

## Link bots across your own places

Supports stock `POST`/`DELETE /api/bot-link/pair`, `POST /api/bot-link/sync`, `GET`/`PUT /api/bot-link/file` (100 MiB streaming cap), and marked `/.well-known/openmausbot/environment` discovery. Stores up to 32 origin- and binding-scoped HMAC grants in `bot-link/v1` (30-day renewable up to 180 days; 10-minute single-use server invites). Standing syncs cancel on sleep drain or pause; in-progress file transfers drain first.

## Quiet reads, streams, and MCP OAuth

- **Background reads**: allows pinned stock `GET` polls with `x-omb-background: 1` (and originless paired-desktop `GET /api/auth/session` as `DesktopStatus`) only while awake, returning `503` with `x-omb-cloud-power: asleep|unconfirmed` otherwise. Queryless `/api/limit-resets` is rate-limited to once per 5 minutes with a 90-second write-ahead sleep fence and rewritten to `?refresh=1`. See [personal Home background reads](../../docs/compatibility.md#personal-home-background-reads).
- **Passive streams**: `GET /api/events` and `GET /api/bots/<id>/browser/stream` never wake Home and abort cleanly on sleep drain, pause, or idle preview quiesce.
- **MCP OAuth**: on `BOOKMARK_ORIGIN` only, serves `GET /mcp-oauth/client-metadata.json` at the edge (zero wake) and relays `GET /mcp-oauth/callback?state=...` to an awake Home with client cookies and auth stripped.

## Bindings

Store all values below as Worker secrets (never in Git or logs):

| Secret | Value |
| --- | --- |
| `PUBLIC_ORIGIN` | Exact `https://<name>.workers.dev` origin (operator/control origin) |
| `BOOKMARK_ORIGIN` | Optional custom HTTPS DNS origin for browser/device bookmark |
| `BOAT_MACHINE_ID` | Fixed `bx_...` sandbox ID |
| `BOAT_ORIGIN` | Private `https://<sub...>-8787.on.boat.dev` origin |
| `BOAT_PORT_AUTH` | Boat private port cookie token |
| `BOAT_API_KEY` | Sandbox-scoped Boat key (`sandbox.read,sandbox.update,sandbox.resume,sandbox.stop,exec,account.read`) |
| `RUNTIME_TOKEN` | 43-char base64url supervisor token |
| `OWNER_KEY` | 43-char base64url owner login key |
| `EXPORT_KEY` | 43-char base64url operator export/maintenance key |
| `OWNER_EMAIL` | Personal Home owner address |
| `OMB_CLOUD_MACHINE_ID` | Stable stock Home UUID |
| `OMB_CLOUD_BOOTSTRAP_SECRET` | Stock Home HMAC signing secret |
| `CLOUD_GRANT_SECRET` | Optional >=32-char secret enabling `POST /api/cloud/machines/wake` |

### Custom bookmark

`BOOKMARK_ORIGIN` must be a lowercase ASCII HTTPS DNS origin with no port, path, query, credentials, or `.workers.dev`/`.boat.dev`/private TLD. Operator routes (`/_omb/{status,export,pause,activate}`) and external wakes remain restricted to `PUBLIC_ORIGIN`. See [Add a custom bookmark](../../docs/operations.md#add-a-custom-bookmark).

## Wake, sleep, and backup limits

- **Personal wallet guard**: resumes and TTL extensions require `sandbox.team == null`, small/default size, `keepGoing.enabled == false`, >=20 min included time/headroom, and (on resume) `nextStartDollars == 0`, an open slot, and >=3 starts in minute/hour/day windows.
- **Wake notices**: accepts signed `POST /api/cloud/machines/woke` (`lastHomeWake` in status) and optional `POST /api/cloud/machines/wake` (`lastExternalWake`, 60s cooldown).
- **Sleep & backup**: requires signed `SleepDecision::Consent`, streams encrypted archive in 64 KiB chunks, verifies SHA-256 on transfer and readback, confirms DO alarm (`nextDueAt - 7m`), and rechecks freeze/visits/pause before `POST /stop`.

### Backup limits

Each generation is capped at 128 MiB (2,048 × 64 KiB chunks) with an 800 MB SQLite reserve and 16,384 chunk writes per UTC day. Committed generations are immutable.

## Maintenance and recovery

Authenticate to `PUBLIC_ORIGIN` with `Authorization: Bearer EXPORT_KEY` and no `Origin` header:

1. `POST /_omb/pause`. returns `{paused: true, pauseId}` (retry 409 while draining).
2. `GET /_omb/export/head` and `GET /_omb/export/<N>`. download and verify every generation with `omb-vault`.
3. Fence and restore the VM, deploy replacement bindings to the same Worker, then `POST /_omb/activate` with `{generation, sha256, boatMachineId, pauseId}`.
