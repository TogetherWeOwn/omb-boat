# Compatibility notes for stock OpenMausBot v0.1.227

Target upstream pin: OpenMausBot `4e0eaa556301a05f2711eba6f79ff804c23f114c` (`v0.1.227`, image digest in `product/home/src/lib.rs`).

A personal Cloud Home accepts a configurable HTTPS Admin origin and a per-machine bootstrap secret with no vendor account or enterprise entitlement check on that path. Managed desktop accounts, team Homes, model access, and vendor services remain separate.

## Stock Chrome and per-bot isolation on Boat

Docker's default policy blocked unprivileged user namespaces for stock Chrome (`No usable sandbox!`, `userns-refused`). The [pinned sandbox profiles](../product/runtime/sandbox/README.md) with Docker init, 512 MiB `/dev/shm`, `no-new-privileges`, and the six capabilities in the [runtime reference](../product/runtime/README.md#container-sandbox) allow `box: "bwrap"`, `seccomp: "on"`, and sandboxed Chrome (`SYS_CHROOT` for Chrome's chroot; `DAC_OVERRIDE` for `cloud-home-start` volume checks before dropping to `maus`). Because Boat cold resumes can hydrate `/etc/apparmor.d/omb-home-narrow` after AppArmor's boot unit runs, `omb-runtime` verifies and reloads the policy before Docker create/start. See [live sandbox verification](operations.md#verify-the-container-sandbox-on-boat).

## Upstream protocol contracts

- **Boot and pairing**: the image runs a supervisor under `tini`, filters env to the five bootstrap vars, and passes secrets by pipe. Signed `POST /api/cloud/pairing` mints a personal admin/client window (120s max for browser pairing); `POST /api/auth/pair` redeems it for a stock session cookie.
- **Power and sleep**: signed `GET /api/cloud/power?idleMinutes=N` reports `idle`, `busy`, `sleeping`, `wokeBy`, and `nextDueAt` (minimum across routines, briefs, waits, and other work). Signed `POST /api/cloud/power/sleep` returns `200 {ok: true, nextDueAt}` for consent or `409` with busy reasons. Pending sleep expires on activity or after 120s.
- **Wake notices and external wake**: stock Home posts best-effort `omb-power-woke-v1` notices to `/api/cloud/machines/woke`. The optional Composio broker posts `omb-cloud-wake:v1` requests to `/api/cloud/machines/wake` using `CLOUD_GRANT_SECRET`.
- **Bot-to-Bot Linking**: uses `omb_sess_` tokens restricted to `/api/bot-link/{pair,sync,file}` (100 MiB file cap, 25s sync polls). The Worker cancels standing syncs on sleep drain or pause and requires foreground visits to wake Boat.
- **Parity gaps**: managed desktop `cloud.power` / `/api/cloud/desktop/wake` targets fixed vendor Admin hosts and is separate from custom bookmark pairing; closed-app phone push (`/api/cloud/machines/push/*`) requires a separate push relay.

## Personal Home background reads

Checked against upstream `4e0eaa556301a05f2711eba6f79ff804c23f114c`:

| Sender | Wire behavior |
| --- | --- |
| Browser / Electron renderer | `api(path, { background: true })` sends `x-omb-background: 1` on same-origin GETs (`/api/inbox`, `/api/bots?messages=3`, `/api/bots/<id>?messages=80`, `/api/threads/<id>/messages`, `/api/threads/<id>/job`, `/api/limit-resets`, `/api/diagnostics/storage`, `/api/needs-you`, `/api/me`, etc.). |
| Desktop main process | Sends marked `GET /api/inbox/count`, `/api/bots?messages=3`, `/api/instances`, `/api/live/call`. `server-status.mjs` polls unmarked `GET /api/auth/session` every 60s without an `Origin` header; the Worker routes originless paired-desktop status checks as quiet `DesktopStatus` (stamping `x-omb-background: 1` while awake, returning `503 asleep` without waking while asleep). |
| Sleep and refusal handling | Clients treat `503` + `x-omb-cloud-power: asleep` as asleep; foreground input sends unmarked `GET /api/auth/session` to wake. Because `noteRefusedRequest` follows a cookie 401/403 with an unmarked session check, the edge returns `503 unconfirmed` (never 401/403) when a valid owner's stock cookie is absent or expired on a marked poll. |

### Edge quiet-read rules

- Only fixed read-only GETs in the edge allowlist qualify; side-effecting GETs (`?refresh=1`, `connectors/connected`, `browser-sites`, `published-apps`, `automation-folders`, `computer/recovery`, `plan-usage`) stay on foreground admission.
- Queryless `GET /api/limit-resets` is forwarded only while awake and non-idle, at most once per 5 minutes, rewritten to `GET /api/limit-resets?refresh=1` with `x-omb-background: 1`, and guarded by a durable 90-second sleep fence so stock `LimitResetClock.ensureFresh()` finishes inside the drain window before sleep consent.
- Quiet reads never increment visits, write alarms, or wake Boat; they are capped at 4 MiB and 10s (30s for `/job` and `/api/limit-resets`) and remember up to 32 browser sessions per origin.

## Runtime dependencies and licensing

- **Clock & egress**: Home probes the Admin plus `accounts.openmausbot.com` and `relay1.openmausbot.com` via HTTPS HEAD to measure clock skew; outbound egress remains enabled in production.
- **License boundary**: upstream core is Apache-2.0 and falls back to OSS without an enterprise license key in personal mode. Enterprise features, vendor Admin hosting, and bundled third-party software retain their own terms.
