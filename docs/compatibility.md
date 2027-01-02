# Can a personal Cloud Home use an independent controller?

**Yes for the tested personal browser session.** The [live pilot](boat-pilot.md)
verified stock pairing, the signed power contract and browser access.
The source checks below describe the pinned upstream revision.
At OpenMausBot `4e0eaa556301a05f2711eba6f79ff804c23f114c`, a personal
Home accepts a configurable HTTPS Admin origin and a per-machine secret.
The server wires that secret directly into its signed routes. I found no
vendor account or enterprise entitlement check on that path.
[cloud-home.ts L89–107](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L89-L107) [cloud-signed-host.ts L44–57](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/host/cloud-signed-host.ts#L44-L57) [enterprise.ts L186–201](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/enterprise.ts#L186-L201)

This covers a controller for a new, disposable Home. It does not establish
drop-in support for the managed desktop experience. The published system
assigns provisioning and Cloud sessions to the separate `openmaus-cloud`
Admin. The desktop expects a device token and a session endpoint there.
[cloud-pro.md L14–30](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L14-L30) [cloud-pro.md L2269–2282](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L2269-L2282)

## Stock Chrome and per-bot isolation on Boat

Docker's default policy prevented the stock Home image on the disposable
Boat from using unprivileged user namespaces. Chrome reported
`No usable sandbox!` and stock isolation reported `userns-refused`.
Stock Chrome defaults to its full sandbox, and the Cloud Home bootstrap
passes a fixed set of server environment names.
[Chrome host setup](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/browser/chrome/host-setup.ts)
[Cloud Home bootstrap](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home-start.ts)

The Boat profile trial used the [pinned policies](../product/runtime/sandbox/README.md),
Docker init, 512 MiB of shared memory, no new privileges and the six
capabilities listed in the [runtime reference](../product/runtime/README.md#container-sandbox).
Chrome as `maus` exited zero with the sandbox enabled. Stock reported
`box: "bwrap"`, `seccomp: "on"` and 33/34 checks (33/33 in live runtime
verification). Chrome's `chroot`
failed when the trial dropped `SYS_CHROOT`, which is a condition in the
pinned seccomp policy, and restarting against an existing `0700` `/data` bind
mount failed without `DAC_OVERRIDE` because `access(2)` checks `ruid=0` while
`cloud-home-start` prepares the volume under `seteuid(maus)`.

On a cold resume of that Boat, AppArmor's boot service ran before Boat
restored the custom profile file. Loading the profile repaired Docker
startup. The runtime now checks and loads the pinned host policy before
managed create and start. The earlier trial exercised the Docker settings
and the host boot behavior. Validation of the integrated operator,
runtime and optional R2 mount on the disposable Boat follows the
[live runbook](operations.md#verify-the-container-sandbox-on-boat).

## Reproduce the source check

From this repository, set `OMB_SOURCE` to the root of an unpacked copy of
the revision above. No Git metadata or installed upstream packages are needed.

```sh
cargo test --locked --manifest-path probes/home/Cargo.toml
cargo run --offline --locked --manifest-path probes/home/Cargo.toml -- "$OMB_SOURCE"
```

Observed on the README pin, using the GitHub source archive as data only:

```text
57/57 source ranges match. Runtime untested.
```

The dependency-free Rust probe compares the [listed ranges](../probes/home/src/evidence.rs)
with fixed FNV-1a fingerprints after normalizing line endings. Each result
names the subject, file and inclusive lines. Exit 0 means all match, 1 means
changed or unreadable evidence, and 2 means usage or output failure.
A line shift can require rechecking a citation even when behavior is unchanged.
This detects accidental changes within those ranges only. It cannot verify
provenance, detect changes elsewhere or prove the code runs. The tests use
synthetic inputs. No Home, controller, account, provider or deployment ran.

## From boot to pairing

1. **Launch.** The stock image starts a supervisor under tini. It requires
   a boot contract, filters the child environment and passes secrets by pipe.
   The server combines these inputs and selects personal mode for a non-team Home.
   [Dockerfile L232–243](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/Dockerfile#L232-L243) [cloud-home-start.ts L440–470](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home-start.ts#L440-L470) [cloud-home-start.ts L275–299](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home-start.ts#L275-L299) [index.ts L702–714](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/index.ts#L702-L714)
2. **Configure.** Any of the four Cloud keys activates validation. Supply
   `OMB_CLOUD_ROLE=home`, `OMB_CLOUD_MACHINE_ID`, `OMB_CLOUD_ADMIN_URL`,
   `OMB_CLOUD_BOOTSTRAP_SECRET` and `OMB_PUBLIC_URL`. Both URLs must be
   exact HTTPS origins. The validator checks syntax without pinning a vendor
   host. Desktop-parent and hosted-workspace modes conflict with Home.
   Use the documented UUID and 43-character base64url secret even though
   the parser accepts broader IDs (3–128 characters) and secrets (43–128).
   [cloud-pro.md L1476–1498](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L1476-L1498) [cloud-home.ts L20–21](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L20-L21) [cloud-home.ts L57–75](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L57-L75) [cloud-home.ts L89–107](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L89-L107)
3. **Keep identity stable.** The supervisor locks the volume before binding
   it. A fresh `/data` may contain only the listed system entries. Home writes
   `.omb-cloud-home.json` with the machine ID. An unreadable marker, a
   different ID or an unmarked data-filled volume stops startup. The personal
   owner key derives from that ID across pairings. Ownership records from
   another machine do not establish ownership here.
   [cloud-home-start.ts L269–272](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home-start.ts#L269-L272) [cloud-home.ts L37](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L37-L37) [cloud-home.ts L301–323](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L301-L323) [index.ts L967–968](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/index.ts#L967-L968) [cloud-owner.ts L85–95](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-owner.ts#L85-L95)
4. **Authenticate the controller.** The three request headers are
   `x-omb-cloud-timestamp`, `x-omb-cloud-nonce` and `x-omb-cloud-signature`.
   The v1 HMAC-SHA256 covers newline-separated version, seconds, nonce,
   method, target and base64url SHA-256 of the raw body. The verifier
   checks the signature, time (±300 seconds) and a route-local in-memory
   nonce history (10 minutes). Invalid, stale and repeated requests get
   401. A full nonce cache gives 503.
   [cloud-home.ts L24–36](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L24-L36) [cloud-home.ts L149–157](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L149-L157) [cloud-home.ts L174–198](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L174-L198) [cloud-signed.ts L74–79](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/routes/cloud-signed.ts#L74-L79) [cloud-signed.ts L94–113](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/routes/cloud-signed.ts#L94-L113)
5. **Pair.** Signed JSON `POST /api/cloud/pairing` opens a local single-use
   admin/client window after rate, signature and body checks. Personal mode
   rejects team claims. The ordinary code and credential share one expiry
   (default 300 seconds, cap 600). Redeem through `POST /api/auth/pair`.
   Browser pairing requires an owner address, lasts at most 120 seconds
   and uses the credential with browser and cookie flags. Issuing this
   window grants access, so the controller must authenticate its own user.
   [cloud-signed.ts L220–231](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/routes/cloud-signed.ts#L220-L231) [cloud-home.ts L225–280](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L225-L280) [cloud-pro.md L1751–1767](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L1751-L1767) [index.ts L12326–12355](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/index.ts#L12326-L12355)

## Power is a negotiation

**Read.** Home registers its native probes for Cloud mode. Signed
`GET /api/cloud/power` includes the query in the target and hashes an empty
body. The optional `idleMinutes` window accepts 1–1440, otherwise defaults
to ten minutes. The v1 snapshot includes activity, work, boot and wake times,
`idle`, `busy`, `sleeping`, `wokeBy` and nullable `nextDueAt`. The deadline
takes the minimum across routines, briefs, waits and other work. A controller
that reconstructs only routines can miss a wake.
[cloud-power.ts L73–74](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L73-L74) [cloud-signed.ts L94–113](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/routes/cloud-signed.ts#L94-L113) [cloud-power.ts L17–29](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L17-L29) [index.ts L14146–14150](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/index.ts#L14146-L14150)

**Ask again before stopping.** Signed JSON `POST /api/cloud/power/sleep`
covers the actual body and query. An invalid supplied window gets 400.
Home checks again for active work, in-flight requests, recent activity,
work or wake within two minutes and deadlines less than five minutes away.
A 409 with busy reasons cancels the stop. Only a 200 with `ok: true` gives
consent. Use its fresh `nextDueAt` for the alarm. Keep running if the backup
or alarm cannot be confirmed. The controller owns the machine stop and wake.
[cloud-signed.ts L114–127](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/routes/cloud-signed.ts#L114-L127) [cloud-power.ts L47–58](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L47-L58) [cloud-power.ts L146–165](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L146-L165) [cloud-power.ts L189–204](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L189-L204) [cloud-power.ts L232–248](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L232-L248) [cloud-pro.md L2126–2132](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L2126-L2132) [cloud-pro.md L2173–2178](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L2173-L2178)

**Consent can lapse.** Home signals sleeping to clients and interrupts held
polls. Use, resume or the 120-second timeout ends pending sleep. Writing
`cloud-sleep.json` can fail with only a log message. A successful response
therefore cannot guarantee that a cold restart will suppress startup routines.
[cloud-pro.md L2198–2222](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L2198-L2222) [cloud-power.ts L232–248](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L232-L248) [cloud-power.ts L103–114](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L103-L114) [index.ts L8506](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/index.ts#L8506-L8506)

**Observe wake.** A detected clock jump or boot with the sleep marker triggers
a notice. After clock measurement settles, Home posts version and wake time
to the configured Admin at `/api/cloud/machines/woke`. Its separate
`omb-power-woke-v1` signature binds machine ID, timestamp, nonce and a
hex body digest. The request times out after five seconds, tolerates 404 and
has no retry. Reconcile with a fresh power read. This callback cannot start
a stopped machine.
[cloud-power.ts L133–138](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L133-L138) [cloud-power.ts L167–178](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L167-L178) [index.ts L14146–14150](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/index.ts#L14146-L14150) [cloud-woke.ts L8–36](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-woke.ts#L8-L36)

The Worker checks freshness at admission and records the logical Home's
notice in private operator status. It retries an internal storage failure
at most once. A paused or unbound controller returns 409. Signed power
reads and provider readiness still determine the controller's lifecycle.
[Worker wake behavior](../product/edge/README.md#wake-behavior)

**Wake for a queued app event.** The stock v0.1.227 Composio broker
requests a wake at most once a minute for a Cloud installation whose
poll lease has expired. It signs the Unix second and logical machine ID
with `CLOUD_GRANT_SECRET` under `omb-cloud-wake:v1` and posts to
`/api/cloud/machines/wake`. The broker accepts a successful HTTP response
within 20 seconds and retains the queued event for Home to collect.
[Stock broker sender](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/cloudflare/composio-broker/src/app-events.ts#L210-L250)

The edge Worker supports this request on the primary Admin origin with
the optional shared secret. It uses the current Boat binding and
existing lifecycle checks. An accepted request can start Home without
a browser visit or session, and private status records the last attempt
for that binding. [External app-event wake](../product/edge/README.md#external-app-event-wake)

## Bot-to-Bot Linking on a personal Home

OpenMausBot 0.1.227 issues the same `omb_sess_` token format for links and
other sessions. Its link session restrictions admit only sync and file
requests. The one-time invite has a separate scope for server redemption.
The Worker observes successful owner-cookie issuance and invite redemption,
then admits only recorded credentials bound to that origin and the active
Home. The stock app still authorizes each operation and negotiates the
`x-omb-bot-link` protocol level.
[Bot-link routes](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/routes/bot-link.ts)
[Desktop pairing](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/bot-link-main.mjs)
[Server invite discovery](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/server-cloud-links.mjs)

Stock sync can hold for 25 seconds. Home excludes it from its workspace
maintenance count and its sleep signal releases the poll. The edge cancels
the upstream exchange on sleep drain or maintenance pause. A short retry
window covers the runtime proxy's read guard releasing after cancellation.
Stock also sends unmarked sync for user work or a wake attempt. The
Worker handles those exchanges in background mode and requires a separate
foreground Home visit to wake Boat. File transfers use the stock 100 MiB
limit and hold maintenance admission while the body streams.
[Stock dialer](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/bot-link/dial.ts)
[Worker bot-link behavior](../product/edge/README.md#link-bots-across-your-own-places)

The compiled Worker suite uses synthetic Home and Boat replies. It
exercises browser and desktop pairing, server invites, quiet sync, streamed
file bounds, cancellation, revocation and binding changes. A desktop
session against a running stock Home remains unverified for this feature.

## Other parity gaps in v0.1.227

The private browser flow uses Home's signed pairing and its stock session.
Native phone pairing uses a Home invitation and bearer session. A paired
desktop uses its registered Home cookie for quiet status and lending calls.
The local Worker suite covers these paths, including discovery, pairing,
session revocation and background admission. The Worker tests use synthetic
notices based on the pinned sender. Check the separate [progress record](progress.tsv)
for stock Home delivery after a stop or resume and for browser and native
acceptance on specific revisions.
[Worker pairing and lending](../product/edge/README.md#how-bookmark-pairing-works)

- **Quiet private Home traffic.** See the [personal Home read contract](#personal-home-background-reads).
- **Managed desktop power.** The session response can carry `cloud.power`,
  and opening a sleeping managed Cloud uses `POST /api/cloud/desktop/wake`.
  A Worker can produce the power fields from confirmed controller state.
  The pinned Electron app selects a fixed production or staging Admin and
  requires its device bearer. Connecting a stock managed session to this
  Worker would also need a supported client origin and an account and device
  grant flow. Private bookmark pairing uses Home's separate protocol.
  [cloud-account.mjs L11–22](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/cloud-account.mjs#L11-L22) [cloud-pro.md L2585–2601](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L2585-L2601)
- **Service callbacks.** The Connected Apps broker can request a start at
  `POST /api/cloud/machines/wake`, using its own grant secret, a queued event
  and a non-polling Home. Adding it would require an authorized broker and
  admission through the existing capacity and pause checks. Closed-app phone
  push uses separately scoped `/api/cloud/machines/push/*` requests. A Worker
  could validate and forward them, but delivery requires a configured control
  plane with its own relay credential and phone push infrastructure.
  [Broker wake contract](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/cloudflare/composio-broker/README.md#waking-a-sleeping-cloud) [Phone push L315–357](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/phone-push.md#L315-L357)

## Personal Home background reads

The v0.1.227 renderer and Electron call sites below were checked against
the `4e0eaa556301a05f2711eba6f79ff804c23f114c` source archive.

| Sender | What goes over the wire |
| --- | --- |
| Browser or Electron renderer | `api(path, { background: true })` sends `x-omb-background: 1` on its ordinary same-origin fetch. A hidden tab or minimized renderer holds those requests until visible. Identical held GETs without their own abort signal share one promise. A canceled held read can end without a request. [api.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/state/api.ts) [api-background.test.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/state/api-background.test.ts) |
| Inbox and conversation renderer | `GET /api/inbox` refreshes with its inbox version and on focus. Preview requests use `/api/threads/<id>/messages?limit=8` or `limit=80`, with the Inbox using `limit=1&around=<id>` or `limit=8&before=<id>`. The job read can include `since` and hold with `wait=25000&version=<version>`. Inbox read, unread, done and read-all use POST and also carry the marker. [inbox.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/state/inbox.ts) [use-ask-context.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/components/inbox/use-ask-context.ts) [use-thread-prefetch.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/state/use-thread-prefetch.ts) [use-bot-exchanges.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/lib/use-bot-exchanges.ts) |
| Desktop main process | The saved-place badge sends marked `GET /api/inbox/count` about every two minutes with included cookies and no explicit Origin. Saved-server reachability (`server-status.mjs`) polls unmarked `GET /api/auth/session` every 60 seconds, and Chromium/Electron strips `Origin` on same-origin GETs; the Worker routes originless same-origin paired-desktop `GET /api/auth/session` and `GET /.well-known/openmausbot/environment` checks as plain quiet `DesktopStatus` (stamping `x-omb-background: 1` while awake and returning `503 asleep` without waking while asleep, while keeping `DesktopBackground` lending views gated on exact `Origin`). Two Places sends marked `GET /api/bots?messages=3` and `GET /api/instances` with the same credential mode. The updater can send marked `GET /api/live/call`. Computer sharing has its own explicit same-origin cookie checks and marked POST protocol. [server-status.mjs](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/server-status.mjs) [place-inbox-watch.mjs](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/place-inbox-watch.mjs) [places-together.mjs](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/places-together.mjs) [update-when-quiet-main.mjs](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/update-when-quiet-main.mjs) [computer-sharing.mjs](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/computer-sharing.mjs) |
| Sleep and user activity | Stock clients recognize HTTP `503` with `x-omb-cloud-power: asleep`. Renderers also receive a live `{ "kind": "power", "state": "sleeping" }` event. A pointer, key, focus or touch after that sends unmarked `GET /api/auth/session`. A separate renderer session lookup for the default bot is marked. Electron's `wakes: true` for opening a window is local to its fetch wrapper. Both forms of that health probe carry the same header on the wire. [cloud-power.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/lib/cloud-power.ts) [default-bot.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/lib/default-bot.ts) [home-ask.mjs](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/home-ask.mjs) [cloud-quiet-fetch.mjs](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/electron/cloud-quiet-fetch.mjs) |
| Native and relayed clients | The server's place proxy can send the marker with a bearer on reads such as `GET /api/instances`. The supplied archive documents Android event streaming and contains the Home-side session and ticket handling. It supplies no Android app sender that verifies this marker on Android polls. The edge tests a marked read with a registered phone bearer and tests the stock foreground pairing, read, event and logout shapes separately. [place-proxy.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/places/place-proxy.ts) [phone-push.md](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/phone-push.md) |

On a 401 or a 403 that the renderer treats as a session refusal,
`noteRefusedRequest` can issue `GET /api/auth/session` with
`credentials: "same-origin"` and no background marker. The app
coalesces overlapping diagnostics. A later refusal can trigger
another when the first reports Home as unreachable. [api.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/state/api.ts) [session-ended.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/lib/session-ended.ts) [session.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/src/lib/session.ts)

### Edge scope

The [Rust allowlist](../product/edge/src/quiet.rs) matches the observed
GETs above and the personal renderer's periodic background polls
(`/api/diagnostics/storage`, `/api/needs-you`, `/api/me`,
`/api/computers/browsing`, `/api/license`, `/api/usb-phones`,
`/api/bots/<id>/bot-api`, queryless `/api/limit-resets`, and the
device, pending, time-zone and custom-domain reads). Bot previews can
use `/api/bots/<id>?messages=80`.
The fixed paths use an empty query. Queryless `GET /api/limit-resets`
uses a dedicated quiet path because every open stock v0.1.227 browser
tab polls it every minute with `x-omb-background: 1`, while stock Home's
queryless handler can start an unawaited `LimitResetClock.ensureFresh()`
refresh that outlives the HTTP response and reschedules routines after
sleep consent. The Worker only forwards marked `/api/limit-resets` when
Home is awake and not idle, at most once every five minutes per awake
session (persisted in an independent controller key and clamped against
clock rollback, with concurrent polls serialized before Boat/Home
checks), and rewrites the upstream target to
`GET /api/limit-resets?refresh=1` with `x-omb-background: 1` so stock
Home awaits refresh completion inside the Worker's 23-second background
drain (30-second upstream read timeout) and runtime read guard without
resetting `lastActivityAt`. Polls while Home is idle, within the
five-minute cooldown, or while another refresh is in flight return
`503 unconfirmed` without contacting Home; polls while Home is asleep
return `503 asleep`. The Worker writes a 90-second sleep fence in its
own independent controller key at admission and clears it only when Home
finishes replying (excluding 502/504). If a forwarded refresh aborts,
times out, receives a 502/504, or the controller object restarts before
cleanup, the fence remains active and is rechecked unconditionally
immediately before sleep negotiation so concurrent reconciliation cannot
overwrite it or race delayed completion. Explicit `?refresh=1` requests from clients stay outside quiet admission. The Worker validates the exact marker,
origin, method and target before checking the origin-bound browser owner
grant or the custom-origin desktop or phone grant. The desktop's own
explicit lending checks still use their dedicated path. Ordinary reads
send a single stock credential and preserve Home's session response.
No lending session view or discovery lookup is needed.

For a valid owner login on the exact origin, the edge defers a marked
poll with `503 unconfirmed` if its stock cookie is absent after logout
or a single well-formed stock cookie has no current local grant.
Neither case looks up Home or its power. Malformed or duplicate stock
cookies, known cross-origin cookies and callers with no valid grant or
owner login retain their denial. An admitted
renderer cookie read that loses its grant or gets a stock 401/403 also
receives `503 unconfirmed` with no Home data. The owner profile's
marked desktop session and discovery reads defer when their desktop
grant ends. Foreground sign-in and native bearer authentication still
report auth refusals directly.

Other routes keep their normal admission. This includes inbox writes,
pairing and invitations, team APIs, file or event streams, stream
tickets, and operator routes. Marked GETs that can mutate state or
perform extra work, such as plan usage, forced limit refresh
(`?refresh=1`), connected-app inventory, browser-site listing,
published-app workspace scans, automation-folder listing, computer
recovery status, framing checks and workspace export, fall outside this
read allowance. The public identity and cached
discovery checks retain their existing handling. Unmarked phone reads
and renderer event reconnects keep their foreground routing. Home's
power header is a response signal. The edge strips incoming special
headers and supplies the marker itself only after admission.

The read path checks existing stored lifecycle state, provider readiness
and a signed Home power read. It skips visit registration and writes no
edge storage, renewals, lease changes or alarms. It admits no new read
during a power decision, backup, pause or transition. Admitted reads
hold the existing drain until their body finishes, times out or aborts.
The edge suppresses redirects and cookie changes. It limits a read to
4 MiB and 10 seconds, or 30 seconds for the stock held job read. An
already stopped Home answers without contacting the provider once the
edge has recorded the stop.

Stock Home still runs its own session authentication while awake.
`countsAsActivity` ignores the marker for its sleep clock. Stock
authentication can persist last-seen data and can renew eligible
sessions. The edge neither invokes a separate session check for these
reads nor uses a quiet reply to extend its grant. Existing owner tabs
register during a foreground reload after upgrade, rollback or loss of
the browser grant. Home still has to verify the stock session. [cloud-power.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts) [sessions.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/sessions.ts) [request-auth.ts](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/request-auth.ts)

Home remembers up to 32 verified browser sessions for background reads.
After expiry or replacement of the oldest entry, an otherwise eligible
owner browser receives `503 unconfirmed` with `action: "reload_home"`
and a reload instruction. Stock clients need a manual foreground reload
to register again. This limit leaves the Home login and paired devices
intact. The Worker never redirects a poll or reloads a tab automatically.

The Worker logs `quiet_read_failed` with a fixed stage of `provider`,
`power`, `home`, `response` or `timeout`. Each isolate emits at most
one warning per stage per minute. These warnings help locate a failure.
They omit request details and are unsuitable for counting failed reads.
An expected sleep, pause, power decision or cancelled client request
needs no warning.

### Local evidence

Against `34d295a61d8fc7b8dabba65460427966f906914a`, the compiled Worker
dropped the marker and a sleeping Home dispatched one resume on marked
polls. The same sleep regression now observes zero resumes and zero
upstream calls before an unmarked session check dispatches one resume.
The compiled checks also cover idle activity, a write-blocked object
after restart, pause, power decisions, pending backup, stopping and
resuming, failed grants, revocation during a read, request cancellation
delivered inside the Durable Object and defensive routing. These are
workerd fixtures with synthetic Home and provider replies. Windows and
Android binaries, a browser and the deployed lifecycle were outside this
local verification.

The stock refusal sequence also reproduced one resume on
`757171f17f1fb3d15ae7dd6e913cfabf388fb1c8`, starting from a verified
owner cookie with a stock session missing from the edge registry. The
follow-up regressions observe zero resumes through repeated polls after
an upgrade or simulated rollback. They also cover expiration,
eviction, revocation during a read and upstream auth refusals. A second
tab after logout reproduced one resume on `f2cff35` when only the
edge owner cookie remained. The regression exercises both origins and
the renderer's refusal follow-up. An explicit foreground reload still
resumes Home once and restores quiet access after stock verification.

## Dependencies and limits

- **Infrastructure.** Provide persistent storage, a reachable HTTPS Home,
  an HTTPS Admin and machine lifecycle control. Fly is the published example.
  The same image also documents external TLS termination on port 8080,
  optional edge ACME and an optional Cloudflare tunnel.
  [cloud-pro.md L14–30](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L14-L30) [cloud-pro.md L1392–1406](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L1392-L1406) [cloud-pro.md L1476–1498](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L1476-L1498)
- **Clock.** Home probes the Admin and fixed `accounts.openmausbot.com`
  and `relay1.openmausbot.com` hosts with HTTPS HEAD. Agreement requires
  the Admin plus at least one other source. With no trusted measurement
  the local clock decides. If measured skew is significant, power reads
  can use measured time alone, while pairing and sleep must also fit
  local time. Blocked egress can therefore matter after suspension.
  [cloud-home-start.ts L510–511](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home-start.ts#L510-L511) [cloud-clock.ts L21](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-clock.ts#L21-L21) [cloud-clock.ts L48–68](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-clock.ts#L48-L68) [cloud-clock.ts L83–104](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-clock.ts#L83-L104) [cloud-clock.ts L153–159](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-clock.ts#L153-L159) [cloud-clock.ts L180–194](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-clock.ts#L180-L194) [cloud-home.ts L174–198](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L174-L198) [cloud-signed.ts L74–79](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/routes/cloud-signed.ts#L74-L79)
- **Other services.** Connected Apps attempts managed registration at
  startup and retries without blocking boot. The broker is configurable.
  A paid grant changes limits. Model access, trial credit and plan relays
  for Boat computers, voice and decisions are separate from the five
  boot inputs. Do not assume the stock image stays offline.
  [cloud-pro.md L1631–1649](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L1631-L1649) [cloud-pro.md L14–30](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L14-L30) [cloud-pro.md L1516–1526](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#L1516-L1526) [cloud-home.ts L89–107](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-home.ts#L89-L107)
- **License boundary.** Upstream describes the core as Apache-2.0.
  Cloud Home selects environment-only licensing and the loader falls back
  to OSS without a key for this configuration. Hosted workspace sign-in
  is a separate adapter. The enterprise directory has its own terms for
  evaluation, production keys, redistribution and partner hosting. Bundled
  software and trademarks retain separate terms. This finding does not
  grant rights to operate the vendor Admin or offer hosting.
  [index.ts L14076–14079](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/index.ts#L14076-L14079) [license-source.ts L33–43](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/license-source.ts#L33-L43) [enterprise.ts L186–201](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/enterprise.ts#L186-L201) [LICENSING.md L3–23](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/LICENSING.md#L3-L23) [LICENSE L5–26](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/enterprise/LICENSE#L5-L26) [LICENSING.md L41–49](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/LICENSING.md#L41-L49)

## Separate offline compatibility question

The deployed personal Home keeps outbound networking enabled. The following
proposal concerns a separate offline experiment. It does not describe the
network settings for the deployed service.

In a separately authorized isolated lab, use one stock image, a fresh
disposable volume and two private test HTTPS names for Home and a stub Admin.
Deny all external egress. Use synthetic identity and ephemeral local keys.
Does Home become ready with clock peers and the broker unreachable?
Check one ordinary pairing and redemption, then a signed power read.
Request sleep during the wake guard and expect 409. After idle, check for
200 and record the returned deadline. Restart on that same volume and see
whether the stub receives the signed wake notice. Keep only statuses and
timing. This would test cold wake. Resume clock drift and the race between
consent and a new visit would still need separate experiments.
