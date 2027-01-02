# Private Home bookmark

This Worker wakes one preconfigured small or default Boat sandbox.
It has no provisioning route. Use disposable fixtures for all drills.
A deployment needs a separately approved personal account, an independent
restore drill and the [release checks](../../docs/operations.md#release-checks).
Keep all existing hosting and release protections.

## Run locally

Use stable Rust with Clippy, rustfmt, the wasm32-unknown-unknown target,
wasm-bindgen-cli 0.2.130 and Node 24. From this directory run

```sh
cargo fmt --all --check
cargo test --workspace --locked
cargo clippy --workspace --locked --all-targets -- -D warnings
./build.sh
npm ci --ignore-scripts
npm test
```

The tests run the compiled Wasm on workerd via Miniflare with synthetic
bindings and outbound services. They need no account or browser. Wrangler
runs the same build script. The JavaScript module binds Wasm to Workers
fetch, WebSocket upgrades, streaming bodies, timers, secrets, SQLite-backed
Durable Object storage and alarms. Rust owns the session signature,
admission checks, Boat requests and lifecycle.

## Sign in and manage Home

Open `/_omb/manage` on the bookmark or the primary workers.dev address.
Sign in with your owner key or a registered passkey. Each host has a separate sign-in.
Opening the form, signing in and loading the dashboard leave a sleeping
Home asleep. Bookmark this page to check on Home without starting it.

- **Refresh** reads the controller phase, next alarm, wake history, resume
  and stop counters, backup generation and size, SQLite usage and daily
  archive chunk budget. Times display in your local time zone. Before the
  first visit the controller shows the configured machine as asleep.
- **Live health** requires an awake, bound Home outside a drain or pause.
  A read-only Boat check confirms it is still running. Signed power,
  health and sandbox requests share a four-second deadline with that
  check. The Worker reads the signed `GET /api/cloud/box` report directly
  on stock OpenMausBot 0.1.227.
  Unavailable readings leave the controller data visible. **Power** shows
  why Home is busy, for example `Busy (maintenance, recent-activity)`.
  The dashboard keeps the full count in `home.power.busy`. Its
  `home.power.reasons` list includes each of these codes at most once
  and drops all other text to keep task details private.
  - Active or imminent work includes `turn`, `run`, `handoff`, `live-call`,
    `computer` and `due-soon`.
  - Other reasons include `maintenance`, `recent-activity`, `recent-work`
    and `just-woke`.
  - When no code is recognized, the row shows the count instead.
- **Idle sleep** sets the idle threshold to 5, 10 (default) or 30 minutes.
  **Stay awake 2h** suspends idle sleep for two hours. **Allow sleep**
  clears that override immediately. Neither action wakes a stopped Home.
  Keeping Home awake uses Boat time. Maintenance pauses and the existing
  billing and capacity checks still apply.
- **Awake Time & Sleep Efficiency** shows hours awake over the last 24
  hours, 7 days and 30 days. Sleep efficiency is the percentage of tracked
  time outside the awake phase over the last 30 days. A dash means no
  elapsed time has been tracked yet.
- **Connected devices & grants** counts unexpired browser sessions,
  phone and desktop grants and bot links. Invitations are excluded.
  Earlier device records have no type and appear under **Older devices**
  until expiry or re-pairing. These counts do not measure online presence.
- **Wake Home Now** sends a same-origin `POST /_omb/manage/wake`. It
  counts as a visit and uses the ordinary pause, binding, billing and
  capacity checks. A wake can use a Boat start. Refresh to check progress.
  **Back to Home** also makes an ordinary visit. **Pair Android** uses
  the configured custom bookmark and may ask you to sign in there.
- **Sign Out** sends a same-origin `POST /_omb/logout`, clears the host's
  edge owner cookie and returns to `/`. Paired devices and Home's own
  sessions remain separate. Use Devices to revoke a pairing.

The uncached `GET /_omb/manage/data` requires the same owner cookie.
Keep the response private. It omits recovery credentials and device
identifiers. The optional R2 binding `FILES_BUCKET` should point to the
dedicated Files bucket if you want usage totals. Leave it unbound to
skip R2 entirely. Each refresh lists up to five pages of 1,000 objects,
returning only count and bytes. A partial result has `truncated: true`.
An unbound or unavailable bucket returns `available: false`. No R2
binding is required by the checked-in Worker configuration.

### Owner passkeys

1. Sign in with your owner key on the host you intend to use. Open
   `/_omb/manage`, enter an optional label under **Passkeys**, and choose
   **Add passkey**. Complete the device prompt with Touch ID, Face ID,
   Windows Hello or a compatible device PIN. Keep `OWNER_KEY` for recovery.
2. On your next visit, choose **Sign in with Passkey**. The button appears
   when the browser supports WebAuthn and this host has a registration.
   If a prompt expires or you lose the device, use the owner key form.
   Both methods issue the same seven-day, host-bound, HttpOnly cookie
   and use the same validated return path.
3. To stop accepting a passkey, choose **Remove** next to its label and
   confirm. This removes its registration on this host. Existing cookies
   remain valid until sign-out, expiry or owner key rotation. Remove the
   saved passkey from your device or password manager separately.

The controller stores up to eight registrations in total under
`passkeys/v1`. Each belongs to the exact origin where it was added.
Register separately on the bookmark and primary workers.dev address.
The dashboard returns only this host's credential IDs, labels, creation
times and last-use times. The Worker never receives a private key or
biometric data. Rotating `OWNER_KEY` invalidates cookies but leaves
passkey registrations in place.

The same-origin `POST /_omb/passkeys/register/{options,verify}` and
`DELETE /_omb/passkeys/<credential-id>` routes require the owner cookie.
The public, same-origin `POST /_omb/passkeys/login/{options,verify}`
routes work while Home sleeps. A login request gets only availability
and the WebAuthn options needed to select a credential. Challenges are
single-use, expire after two minutes and share a 16-entry queue.
The Worker requests ES256, user verification and no identifying
attestation. It checks the origin, hostname, presence and verification
flags, verifies assertions with WebCrypto, and requires advancing
counters unless both values are zero. No external provider is involved.

### Authenticated static assets

The Worker checks the owner cookie or exact paired desktop grant before
looking in Cloudflare's default cache. Only canonical GETs for flat,
hash-named UI files such as `/assets/app-B8c_0-Kz.js` qualify. The key
contains the HTTPS origin and path. Queries, ranges, upgrades, HTML,
API responses, owner page files and edge controls bypass this cache.

A miss follows the normal Home visit path. The Worker copies at most
10 MiB of a complete 200 response with a matching JavaScript, CSS, WOFF2,
SVG, PNG, WebP or ICO media type. Home must mark the file `immutable` or
give it a `max-age` of at least one day. Cookies, private or no-store
policies, and personalized variants prevent storage. Publish only shared
UI files at these paths and change the filename hash whenever bytes change.

A hit returns `x-omb-edge-cache: hit` and
`Cache-Control: private, max-age=31536000, immutable`. It makes no Boat
or Home request and does not count as a wake. Browsers can reuse these
static bytes locally after sign-out. Missing cache support or a failed
cache write leaves the ordinary proxy path available.

### Power settings and usage

Send a same-origin owner-cookie `POST /_omb/manage/settings` with
`Content-Type: application/json` on either host. For example,
`{"idleMinutes":5,"stayAwakeMinutes":120}` sets both preferences.
Supply one or both fields. Omitted fields keep their values. Only
`5`, `10` and `30` are accepted for `idleMinutes`, and only `120` (start or
renew) or `0` (clear) for `stayAwakeMinutes`. Success returns 204.
Invalid JSON or settings return 400, and a pause or stop in progress
returns 409. Refresh before retrying. The controller stores `powerPrefs/v1`
in Durable Object KV. Dashboard data includes `powerPrefs.idleMinutes`
and `powerPrefs.stayAwakeUntil` (Unix milliseconds or `null`).

The controller records the first confirmed awake observation and closes
the interval on stop, archival, pause or replacement. The `ledger/v1`
history spans replacements and retains up to 512 intervals for 30 days.
If the cap removes intervals within 30 days, tracking starts after the last evicted
interval. The dashboard's `usage` object contains numeric `awakeMs24h`,
`awakeMs7d`, `awakeMs30d`, `trackedMs30d`, `sleepPercent30d` and
`intervals` (a count). The totals include the open interval and clip
each interval to the reporting window. These are controller observations.
Startup, maintenance and delayed detection of provider stops can make the
totals differ from Boat billing.

### Return to a saved page

Open an app link directly in the browser or use `/_omb/login` with a
URL-encoded `next` parameter, such as `/_omb/login?next=%2F_omb%2Fmanage`.
Submit the key only in the form. The Worker validates the return path on
both GET and POST. It must start with one slash and stay on this host.
Unsafe, ambiguous, credential-bearing and login destinations fall back
to `/`. During startup the waiting page polls `GET /_omb/ready` once a
second and returns to the saved destination as soon as `ready` is true.
This uncached endpoint requires the host's owner cookie on either origin
and returns 403 without it. It reports only `ready` and `phase`. A poll
can finish a pending wake and start the runtime on a running Boat. It
never records a visit, requests a Boat resume or negotiates sleep.
The five-second HTTP refresh also retries the document if JavaScript
is disabled or startup takes longer. **Try now** retries immediately.

## Pair an Android phone

Use the custom HTTPS bookmark for both devices. The phone needs an
internet connection. It can use the same address on or off a VPN.
The operator address on workers.dev remains browser-only.

1. Sign in at the bookmark on another screen. Choose **Settings → Devices
   → Add device → Phone**. Keep the panel open. Rust renders the stock
   `openmausbot://pair` invitation locally in the same card. **Copy link**
   uses that same invitation. No external image service sees the code.
2. Scan the QR inside the Android app.
   If the app has address and code fields, enter the HTTPS bookmark and
   the 12-character code from the same invitation. Keep the invitation,
   device token and owner key private. Never enter the browser owner key as
   a pairing code. Personal Cloud Home grants owner access, so pair only
   devices you control.
3. Check that the phone appears in Devices. Read a conversation on the
   phone, switch networks and reopen the same Home. If it is sleeping,
   allow time for Boat to resume and retry the read. The browser bookmark
   can also wake it. Revoke a lost phone in Devices.

## Connect the Windows desktop app

1. On the signed-in bookmark, choose **Settings → Devices → Add device
   → Computer → Create computer link**. Keep that panel open. Copy the
   private link. It grants owner access and expires in two minutes.
2. In the desktop app select **＋ → Connect to another computer**. Paste
   the full link, including the code after the hash. Alternatively, enter
   the bookmark hostname and the new code in the separate fields. A code
   used for a phone cannot also connect a computer.
3. If prompted, select **Connect**. Confirm that Home opens, that the
   computer appears under Devices and that reopening the app returns to
   the same Home. This connects the app to Home. Sharing the computer's
   screen, files or terminal is a separate choice.

If the saved desktop originally signed in through the bookmark's **Owner
key** form, open **This computer → Settings → This app → Your computers**
and choose **Pair again** for that entry. Enter a fresh computer invitation
from Home. This registers a desktop session for the saved entry, even
when the earlier bookmark sign-in is still in the app profile.

## How bookmark pairing works

In Cloud Home mode the pinned app assumes the vendor account connects
computers automatically. Its stock phone QR may encode a web link while
the native scanner requires the app invitation. The Worker adds a small
browser adapter only to the authenticated bookmark's root HTML. It uses
the existing Devices panels, copies the native QR only for the matching
displayed invitation and adds the computer action to the Cloud card.
The installed server, desktop and app bundles stay unchanged. Recheck
these panels after upstream upgrades. The old owner-only `/_omb/android`
page remains available as a fallback.

The desktop opens Home's standard `/pair#code=…` link. The fragment
stays in the app until it submits a same-origin JSON request. A browser
asks for confirmation. The landing page itself never wakes Boat. Only a
valid pending invitation can reach Home for exchange. The Worker checks
the single Secure, HttpOnly cookie from Home and records a fingerprint
of its exact name and value. Later desktop visits forward that cookie
without using signed owner bootstrap. A revoked desktop cannot obtain a
new session by refreshing. Revoke lost devices in Settings → Devices.

Home still creates and redeems the single-use invitation. The Worker
observes only successful owner invitation responses on the custom origin.
It accepts native JSON at `/api/pair` or `/api/auth/pair` without cookies
or an Origin header. It checks the code or QR credential against the
open invitations **before** asking Boat to wake. Home must still accept
the exchange. A matching retry ID can repeat the same exchange for up to
one minute, subject to Home's own retry window. A phone cannot request a
browser cookie there. Its stock session bearer is passed to the Home API.
Home checks the credential and permissions on each request. The browser
sign-in, maintenance endpoints and signed Cloud requests remain separate.

The public health probe names the app without contacting Boat. While an
invitation or device session is valid, a saved connection can check Home's
identity using the cached public environment ID, version and basic
capabilities. Neither probe wakes the machine. The descriptor omits the
server name and operating system and labels the connection with the bookmark host.
Anonymous app data and unrecognized device credentials remain
blocked. A stream ticket is short-lived and usable only once for events.
The object keeps keyed fingerprints, IDs and deadlines in a bounded record.
It retains up to 16 invitation pairs, 32 device sessions and 64 stream
tickets. Replacing the machine, changing the custom host or owner key, or
reaching the original session expiry or 30-day admission limit requires a fresh pairing.

If a code fails, confirm that both devices use the exact custom origin and
create a new invitation. Closing the panel can cancel it. Reload an old
bookmark tab once after an upgrade. If the desktop reports a session
error, allow site cookies. Retry a delayed exchange in the same window.

## Open owner-only published pages

Publish with **Only you** in the stock app or select `visibility: "owner"`
when using the page publishing tool. Home stores the page and its files
inside its data volume. Sign in at Home's canonical app address and open
the card or its stable address. Wake a sleeping Home with the signed-in
bookmark or paired app before opening a page in a separate browser.

The pinned 0.1.227 protocol is defined by upstream
`server/routes/published-pages.ts`, `server/pages/owner-links.ts` and
`src/lib/app-links.ts`.

| Request | Authority |
| --- | --- |
| `GET` or `HEAD /api/published-pages/<pageId>/[file]` | Home checks an owner/admin session or a live Home page cookie for that page. |
| `POST /api/published-pages/<pageId>/open` | Home checks the signed-in owner/admin and returns a URL with a one-use `omb_page_code`. The app requests this for its preview and the desktop requests it before opening the system browser. The paired device API can request it using its authorized session. |
| `GET` or `HEAD /api/published-pages/<pageId>/?omb_page_code=…` | Home spends the code within two minutes and responds with a 303 to the clean URL and a Secure, HttpOnly, SameSite=Lax cookie scoped to that page. |
| `GET` or `HEAD /api/owner-page-files/<token>/<file>` | Home validates its file token and reads the named file from that page. The viewer's relative URLs use the token folder in the stock HTML `<base>`. A document navigation to a file token redirects to its stable page address. |
| `POST /api/published-pages/<pageId>/unpublish` | The stock authenticated Home route removes the owner-only page and its stored files. |

Home checks the page's owner visibility and the issuing session or device
when it uses a grant. Unpublishing the page, ending the issuing session or
removing the issuing companion pairing closes access. Page cookies and
file tokens expire after a day without use. An authenticated page view
can refresh its file token. The browser's cookie also has a one-day maximum
age from issuance. The grant tables are in Home's memory. After a Home
process restart, reopen the page from the signed-in app. If an open code
was spent before the browser received the cookie, ask the app for a
fresh link.

Code exchanges and page-only reads use the current, already-awake
binding. They do not start or extend a Boat period or count as owner
visits. The Worker holds admission until the response body finishes or
is cancelled, with a six-second deadline covering headers and body. A
new page read during a power decision receives 503. The runtime binds
this transport to the canonical app origin. An
[alias-only bookmark](../../docs/operations.md#add-a-custom-bookmark)
can mint a link at the canonical address. Its embedded preview requires
the bookmark to be the configured app origin. A mobile client needs to
support the grant exchange itself to open an unsigned system browser.
The paired device API and desktop exchange are covered by the local
protocol fixtures. Native app UI and real browser behavior require live
verification.

The Worker passes only the page cookie on the page-only view, and
passes no browser cookies or bearer credentials to the file handler.
The page's stock Content Security Policy (CSP) and opaque sandbox stay
in place. Only the exact owner-page file route can pass `Origin: null`
through both proxies. Home sends `Access-Control-Allow-Origin: null`
for file reads from that sandbox. The ordinary app API, in-chat
`/api/page-files/` capabilities, and managed public publishing use
different protocols and are outside this feature. Keep the one-use URL
and file URLs private.

## Share a paired desktop with Home

Open the custom bookmark to wake Home. In the paired stock desktop app,
go to **This computer → Settings → This app → Your computers**. Allow
about 30 seconds for an existing pairing to refresh. Turning on **Let
…’s bots use this computer** for your bookmark shares the screen and
apps when local computer control is ready. To change access, open
**Choose what it can use**. Review **Computer control**, the folders and
**Allow edits**, and **Unrestricted terminal**, which runs as your local
user beyond the chosen folders. Select **Save access → Allow access** to
confirm changes. Turn off the switch to withdraw this Home’s access.
**Pause** affects every server this computer lends to until you resume.

Check that the row says **On** and that Home lists the computer as
online in **Settings → Devices**. Keep the desktop app open. If the
row reports a problem with local control, open the desktop’s **Screen**
panel and check the local driver. Pairing alone grants no control.
This switch does not migrate any local bots, sign-ins or conversations.

The Worker supports this opt-in for the pinned 0.1.227 personal Cloud
Home. It presents an own-server session only to the same-origin desktop
lending probe. It checks the exact registered invitation cookie, the
live admin session and its expiry, and the Home identity in both saved
and live discovery. Shared, guest, hosted and team sessions are
ineligible. The stock app still stores and enforces your consent, and
Home still authorizes each operation. If an older pairing has no
discovery snapshot, open a fresh invitation in Home to refresh it.

Only the desktop lending POSTs forward the computer secret. Lending,
the saved-server status check and the background inbox count use Home
only while it is awake. If the profile also has a bookmark owner login,
the Worker uses the exact registered desktop cookie for these calls.
During planned sleep the Worker lets polls finish before asking the
runtime for consent. Opening Home in the foreground can wake it using
the paired session. Browser owner sign-in still works on its own.

## Link bots across your own places

Use the same HTTPS Home address for pairing and for the link's traffic.
Open Home first if it is asleep. On the pinned OpenMausBot 0.1.227 personal
Home, the signed-in browser or paired desktop can issue a link through
the stock `POST /api/bot-link/pair`. The desktop can also obtain a one-time
invite for a server of its own. Its marked, anonymous environment probe
returns the awake Home's environment ID and bot-link capabilities.

| Credential | Requests admitted by the Worker |
| --- | --- |
| Owner browser or registered desktop cookie | `POST /api/bot-link/pair` to issue a link or invite, and `DELETE /api/bot-link/pair` to unlink a peer or all peers. Home checks ownership. |
| Server invite bearer | One `POST /api/bot-link/pair` for the named server, within the upstream invite window of up to ten minutes. |
| Link bearer | `POST /api/bot-link/sync` and `GET` or `PUT /api/bot-link/file`, including the stock file presence probe. |

The Durable Object keeps up to 32 keyed fingerprints for links and invites
together. Each is bound to the exact public origin used for pairing and
to the active Home binding. The oldest entry is evicted when the registry
fills. A link has a 30-day edge term that active exchanges can renew up
to 180 days from issuance. Home enforces its own session expiration on
every request. Pair again after expiry, eviction or a binding change.
Re-pairing replaces that peer's prior link. Unlinking, a successful goodbye,
signing out the issuing cookie, or an upstream 401 or 403 on a link request
withdraws the corresponding edge grant.

The Worker marks every admitted sync and file request as background.
These requests leave the visit count unchanged and only reach a confirmed
awake Home. If the stock dialer sends unmarked sync to wake Home for work,
open Home in the foreground to wake it. Standing sync requests are
cancelled when the controller begins a sleep drain or receives a maintenance
pause. A file transfer already admitted may finish before sleep or pause.
Files stream in both directions with a 100 MiB cap. Oversized declared
lengths and uploads receive 413. A download that crosses the limit after
headers have been sent ends with a stream error.

## Event streams and browser previews

For signed-in browsers and paired desktops, `GET /api/events` and
`GET /api/bots/<id>/browser/stream` stream only while the controller
shows Home as awake. Reconnecting neither starts Boat nor counts as a
visit. When the controller starts a sleep drain or maintenance pause, it
closes open `/api/events` streams cleanly (including paired phone event
streams) so `omb-runtime` releases its proxy read guards before sleep
negotiation, and retries an empty proxy `409` conflict while upstream
cancellation finishes. While Home is asleep, paused, starting or
stopping, passive stream requests return `503` with
`x-omb-cloud-power: asleep`. An ordinary navigation or an unmarked
browser `GET /api/auth/session` on interaction can still wake Home.
Native phone event tickets keep their existing single-use wake behavior.

## MCP OAuth callbacks and client metadata

On the configured bookmark origin only, the Worker serves OpenMausBot's
public Client ID Metadata Document at `GET /mcp-oauth/client-metadata.json`
directly at the edge without touching the Durable Object or waking Boat,
and relays top-level `GET /mcp-oauth/callback?state=...` redirects to an
already-awake Home. Callbacks require a single bounded `state` parameter,
strip client cookies and `Authorization` headers, never wake a sleeping
Home or count as a visit, and fail closed unless Home replies with a small
`text/plain` response.

An open Browser preview can keep stock Home busy even after you leave
the tab. On a scheduled check, the Worker closes all such previews if
the selected idle time has elapsed without a foreground browser or
desktop request, Home reports busy with no active or imminent work
listed above, and **Stay awake** is off. The Worker checks power again
about 130 seconds later. Sleep still requires a fresh idle report,
Home's consent and the usual protected backup.

Preview retries receive the same asleep response until a foreground
request, **Wake Home Now** or a successful power settings change
allows previews again. The block survives controller restarts. Passive
streams, background polls and dashboard refreshes leave it in place.
The preview idle timer starts fresh when the controller starts or Home
wakes.

## Background Home reads

The Worker relays selected stock `GET` polls with `x-omb-background: 1`
only while the personal Home is confirmed awake. The poll leaves the
edge visit count, alarm and backup state alone. Home receives the same
stock session credential and skips its idle activity timer. A sleeping,
paused or transitioning Home answers `503` with
`x-omb-cloud-power: asleep`. A temporary failure to confirm readiness
can answer `503` with `x-omb-cloud-power: unconfirmed`. The unmarked
session check on user activity can still wake Home.

The owner browser needs its bookmark sign-in and the exact stock
session verified on a foreground Home load. Signing out of Home in
one tab removes the Home cookie in other tabs too. If a valid owner
login remains, a marked poll with no Home cookie or one well-formed
cookie that the edge can no longer verify receives `503 unconfirmed`.
This avoids the stock app's unmarked session check after an
authentication refusal. The poll cannot sign the user back in or
return Home data. Open Home in the foreground to sign in again or
register an already-open tab after an upgrade, rollback or browser
grant expiry or eviction.

A paired desktop or a phone sending the marker uses its existing
registered cookie or bearer on the custom origin. The edge keeps
bounded, origin-bound browser fingerprints through their verified
expiry and checks them again before returning poll results. Home still
checks the scope and visibility of each read.

See the pinned [Home sender contract](../../docs/compatibility.md#personal-home-background-reads)
for the supported paths and local verification limits.

## Rollback and browser checks

To roll back, restore the previous Worker with the same bindings and
namespace. A phone-only release will deny desktop access and retain its
original Android fallback. Keep a reader compatible with stored backups.

To exercise the browser adapter in an isolated disposable environment,
build the Worker and install its locked test dependencies as above.
Install Playwright 1.58.2, pngjs 7.0.0 and jsQR 1.4.0 in a separate
parent test directory and install Playwright's Chromium. From the edge
crate run `OMB_EDGE_BROWSER_TEST=1 node --test --test-name-pattern="Devices browser" test/worker.mjs`.
This uses synthetic Home responses, the pinned panel structure and the
desktop bridge marker. It decodes the rendered QR, checks Copy link and
exercises a desktop reload and browser replay. The actual Windows binary
and a physical phone still require device verification.

## Bindings

Use one Worker and one SQLite Durable Object named `home` in the `HOME`
namespace. Keep that namespace across releases. Keep all values below in
Worker secrets and out of Git, logs and build output.

| Name | Value |
| --- | --- |
| PUBLIC_ORIGIN | Exact HTTPS workers.dev origin, without a trailing slash |
| BOAT_MACHINE_ID | Fixed sandbox ID |
| BOAT_ORIGIN | Exact private HTTPS origin for hosted port 8787 on that sandbox |
| BOAT_PORT_AUTH | Raw private port token for the Boat cookie |
| BOAT_API_KEY | Key restricted to that sandbox, with sandbox.read, sandbox.update, sandbox.resume, sandbox.stop, exec and account.read for limits |
| RUNTIME_TOKEN | Separate supervisor key |
| OWNER_KEY | Separate personal bookmark key |
| EXPORT_KEY | Administrator key for maintenance, status and encrypted exports |
| OWNER_EMAIL | Personal Home owner address |
| OMB_CLOUD_MACHINE_ID | Stable stock Home identity across Boat replacements |
| OMB_CLOUD_BOOTSTRAP_SECRET | Stock Home signing secret, separate from the other keys |
| BOOKMARK_ORIGIN | Optional exact HTTPS browser origin, such as `https://bookmark.example.com` |

Generate each personal, administrator and supervisor key from 32 random bytes, encoded as
unpadded base64url. Authenticate at the root with a form POST. The signed
host-only cookie lasts seven days. Rotate OWNER_KEY to invalidate it.
The private supervisor must strip the port cookie and runtime header,
restore the public Host and Origin, and protect all upstream paths.
Expose only its loopback listener through Boat private hosting. Never
publish the port token in a link.

### Custom bookmark

Keep `PUBLIC_ORIGIN` at the deployed workers.dev origin for the runtime,
operator status, exports, pause and activation. Attach one custom hostname
to the same Worker and keep the same `HOME` namespace, controller and
cron. The [operations guide](../../docs/operations.md#add-a-custom-bookmark)
covers Cloudflare setup, preserving the binding and rolling it back.

`BOOKMARK_ORIGIN` takes a lowercase ASCII DNS hostname with `https://` and
no port, path, trailing slash, credentials, query, fragment or wildcard.
Boat, workers.dev and private-use hostnames such as `.invalid` are refused.
An unset or invalid binding leaves only the workers.dev origin available.

Open the custom bookmark directly and enter the same owner key there.
Each hostname gets its own host-only edge and stock session cookies.
Keep existing workers.dev sessions on that host. The same-origin checks
apply on both hosts, including login, writes and WebSockets.

The proxy serves approved relative redirects and redirects to the
canonical or private Boat origin on the visitor's host. A redirect to the
custom hostname is allowed for visitors already on that hostname.
Destinations with user info, authorities that require normalization or
a `_token` parameter are refused. The runtime still sends the canonical
Host and rewrites a supplied Origin to the canonical origin.

## Wake behavior

Every cold check verifies the sandbox ID, subdomain, size, state and TTL.
[Boat bills an existing sandbox to its own wallet](https://docs.boat.dev/organizations/active-wallet).
Both resume and TTL extension require an explicit null `sandbox.team`.
A team ID, team role, organization visibility or non-owner access
disqualifies it. The [limits response](https://docs.boat.dev/api/reference/account/get-boat-limits)
must independently describe the personal wallet. A team role alone
blocks both writes, as do an organization seat offer or positive
linearSeats. Personal wallets can also have hasSeatPlan enabled.
The [sandbox endpoint](https://docs.boat.dev/api/reference/sandboxes/get-sandbox)
uses archived for a stopped snapshot. The Worker also recognizes
stopped with a completed stop, owner access and no active TTL. Both
require a retained snapshot and a valid stop timestamp.
A resume requires a restorable archive, fresh personal wallet limits,
an available concurrent slot, at least three remaining starts in each
rolling window and a zero next start charge. A TTL renewal spends no
start. Both operations require explicit keepGoing.enabled=false and
at least 20 minutes of included time in the current period, covering
the 15-minute TTL plus five minutes. A lower subscription time balance
also blocks the write. Wallet funds never count toward either check.
The limits read and mutation are separate calls. Other account users
can spend the margin between them. Disable paid starts and overage at
the account before live use.

A lost resume reply leaves the archive timestamp in durable storage.
Repeated visits inspect the sandbox. The next attempt needs a definite rejection or two matching archived
observations at least five seconds apart after 90 seconds of uncertainty.
That delay covers a crash before dispatch. Boat has no resume idempotency
key, so a provider that hides a pending resume past this window can still
receive a second request. There is no automatic replacement.

Read `GET /_omb/status` on the primary origin using
`Authorization: Bearer EXPORT_KEY` without an Origin header.
The private, uncached JSON includes `boatMachineId`,
`paused`, `generation`, `wakeAt` (Unix milliseconds or null),
`resumeRequests`, `resumeAccepted`, `lastResumeHttpStatus`, `lastActivation`
and `stopRequests`. A confirmed pause also includes the current `pauseId`,
the 32-character ID acknowledged by the pause request. Status omits it
while active or draining and for legacy or malformed pause markers.
`lastActivation` describes a committed activation while active. Reading
status makes no Boat or app request, schedules no alarm and writes no state.
Keep the entire response private.

When `OMB_CLOUD_ADMIN_URL` points at the primary Worker or its configured
bookmark, stock Home v0.1.227 sends `POST /api/cloud/machines/woke` once
per wake. The Worker and Durable Object each limit the body to 256 bytes
and check the configured Home ID and v1 HMAC. The signing time must be
within 300 seconds of Worker admission. The Worker replaces any supplied
arrival time before dispatch, so a delay inside the controller cannot age
out a valid notice.

Private status includes `lastHomeWake` once the current binding has a
receipt. Its `wokeAt` and `receivedAt` are Unix milliseconds. Home captures
`wokeAt` before checking its clock. The Worker sets `receivedAt` when it
admits the request. The signature identifies the logical Home. A replacement
can share its ID and secret, so a receipt alone cannot establish which
physical machine sent it or whether Home is still awake.

- **204** acknowledges a recorded notice or a duplicate. Within a binding,
  older or equal signed seconds also get 204 and leave the receipt alone.
  A new binding accepts a distinct notice even if its signing clock moved
  back. The controller checks hashes of previously recorded signatures
  across replacements. For a legacy receipt it compares the signed second
  and `wokeAt`.
- **409** means the controller skipped the write. It may be paused,
  draining, unbound, or bound to another machine. It also refuses new
  entries when all 64 replay records are still valid. Each write removes
  expired entries. A refusal leaves the alarm, visits and binding intact.
- **503** means the Worker could not confirm storage. On an internal error
  it retries the same authenticated notice at most once in five seconds.
  A persistent failure logs only `Home wake receipt storage unavailable`.
  Home itself sends no retry.

The receipt handler only updates the observation and its replay records.
Readiness checks and the sleep alarm still govern access and lifecycle.
The managed desktop gets `cloud.power` from its own Admin session.

The Worker records each resume dispatch before sending it. Boat's documented
HTTP 202 increments the acceptance count immediately. A quick resume in the
live pilot returned HTTP 200. For that response the Worker requires a
separate Boat read confirming the same machine is ready with a future
expiry. It counts that dispatch once even when Home takes longer to start
or the controller restarts. Neither status establishes application readiness.
The Worker records the status as soon as headers arrive and discards the
unused body. A null status means
no response was recorded for the last dispatch or no resume was issued.
Compare the counters with Boat's periods before assuming the machine is
still off. A lost reply can leave an accepted start uncounted.
Before the first authenticated visit the ID is the configured
`BOAT_MACHINE_ID`. That visit records the binding. While paused, status
continues to identify the recorded machine even after replacement
bindings are deployed. Only a committed activation switches the ID.
An unpaused mismatch fails closed. Counters span replacements. A crash
or lost reply can separate a dispatch from a provider receipt. Check
Boat independently before inferring how many starts it billed.

A running machine needs a valid stock health response. A failed check
allows only the fixed supervisor start command. After acceptance or an
ambiguous response the object waits five minutes before another command.
A definite rejection allows retry after a minute. Independent probes
continue while Docker starts. Only health and signed power confirm
readiness. An HTML visit receives the waiting page described above.
Other requests receive 503 and Retry-After. Visits share a seven-minute
readiness window across restarts, with up to 15 seconds per check.
A timeout shows a retry link. A confirmed ready result can
serve concurrent requests for ten seconds. An alarm checks the TTL every
minute. A five-minute cron reconciles a missed alarm. The Worker requests
only an extension within included time and verifies the new expiry. It
cannot prevent provider auto-stop if quota or connectivity runs out.

## External app-event wake

Set the optional Worker secret `CLOUD_GRANT_SECRET` to the same value as
the Composio broker's `CLOUD_GRANT_SECRET` to let a queued app event wake
an established Home. Use a randomly generated secret with at least 32
visible ASCII characters, such as 32 random bytes encoded as base64url.
The broker's `CLOUD_ADMIN_URL` must point at the Worker's `PUBLIC_ORIGIN`,
the primary Admin origin used by `OMB_CLOUD_ADMIN_URL`. The broker must
use the logical `OMB_CLOUD_MACHINE_ID` for that installation. Omit the
Worker secret to leave the feature off.

The server-to-server request is `POST /api/cloud/machines/wake` with
`Content-Type: application/json` (an optional charset is accepted). Send
a JSON object containing only `machineId` and at most 4,096 bytes.
The `x-omb-wake-timestamp` header is a canonical Unix second within 300
seconds of the Worker clock. The `x-omb-wake-signature` header is `v1=`
followed by the unpadded base64url HMAC-SHA256 of
`omb-cloud-wake:v1\n{timestamp}\n{machineId}`, with literal LF separators
and the secret used as text. The primary origin rejects the query string,
browser credentials, `Origin`, cross-site fetches, upgrades and content
encodings.

A verified request uses the controller's existing Boat resume and runtime
start checks, including the personal sandbox, billing and capacity guards.
The controller requires the stored Boat binding and checks maintenance pause
again before dispatch. It records `lastExternalWake` in private
`/_omb/status` as the Unix millisecond when the last attempt started for
the current binding. The attempt survives restarts and gates subsequent
requests for 60 seconds. A previously attempted signed second or an older
one cannot dispatch again while the timestamp is still fresh.

- **200** with `{"ok":true,"woke":true}` acknowledges an accepted resume
  or runtime start. `woke:false` acknowledges an awake or starting Home
  or a request coalesced with a recent attempt.
- **400** rejects an authenticated request with an invalid body.
  **403** rejects an inadmissible or unauthenticated request, including
  requests to a disabled endpoint.
- **409** refuses a paused, unbound or mismatched controller.
  **503** reports provider refusal or temporary controller unavailability.
  Failed reconciliation logs a fixed structured warning at most once
  per attempt.

The request creates no visit or session. The broker supplies the wake
request and keeps the event queued for Home to collect.

## Signed access and sleep

The Worker uses `omb-home` to validate the public health response and
sign a fresh power read. Opening the root with an authenticated owner
cookie also checks the stock session. Top-level browser navigations to
deep-linked app documents use the same check. For a new session the Worker
redeems a signed pairing window and confirms the owner, scopes and
session ID before sending the stock cookie to the browser.

The signed `GET /api/cloud/power?idleMinutes=N` and the JSON body
`{"idleMinutes":N}` of `POST /api/cloud/power/sleep` use the selected
threshold. While the stay-awake override is active, alarms continue
normal TTL checks and skip sleep negotiation. The first check at or
after expiry can request sleep again.

On an idle power report, an alarm requests native consent. A refusal,
a malformed reply or a clock difference greater than 30 seconds keeps
Home running. Only the consent deadline determines wake time. The
Worker wakes seven minutes before it, allowing five minutes for runtime
startup and two for Boat resume, hydration and readiness checks. It
declines sleep if that alarm would fall within the 85-second lease plus
30 seconds from the consent request. This keeps Home awake even with
valid consent when the deadline is at most 535 seconds away. A null
deadline has no scheduled wake. An early alarm rechecks the durable plan. A late alarm or cron
delivery acts on the current plan. A missed alarm can delay work until
the next five-minute cron. Each visit increments a durable counter.
A change during freeze cancels stop. A visit after dispatch requests a
wake as soon as Boat confirms archival. The Worker never retries a stop
from an earlier consent.

The runtime must fence writers on consent and support prepare, archive,
HEAD verification and thaw. The lease lasts at most 85 seconds.
One authenticated GET streams the encrypted archive into the object.
It reads 64 KiB at a time, requires an exact byte count and EOF, and
compares SHA-256 with the supervisor receipt. It syncs every 16 chunks
and at completion, then verifies each stored chunk and the full digest.
The object checks the freeze and commits the pin, head and end of the
immutable chunk range in one transaction. A retry can reuse only space
after that range. Earlier lease-keyed backups remain readable.
Before stopping, it rechecks the alarm, pause, freeze and visit counter.
A failed transfer or verification prevents a stop. A sudden disk loss
can lose all changes since the last accepted snapshot.

## Backup limits

The cap is 128 MiB per encrypted generation, or 2,048 SQLite values
of 64 KiB each. Transfer, hashing and readback run one chunk at a time
inside the [Durable Object](https://developers.cloudflare.com/durable-objects/platform/limits/).
The [outer Worker](https://developers.cloudflare.com/workers/platform/limits/)
passes the export response through. The object checks the digest before
sending headers and reads the immutable chunks again as the client
consumes the fixed-length response.

Before transfer the object reserves space under 800 million bytes of
SQLite storage, allowing 4 KiB per chunk for overhead plus 64 KiB for
metadata. It checks actual usage during transfer. It reserves up to
16,384 chunk writes per UTC day across all attempts, including failures.
That write budget allows eight full-sized attempts, subject to remaining
storage and the freeze deadline. These are local safety limits. Check
[account usage and pricing](https://developers.cloudflare.com/durable-objects/platform/pricing/)
separately.
These local checks cannot reserve account capacity against other users.
Allow for prior generations and SQLite overhead when planning retention.
No committed generations are deleted. Insufficient capacity prevents
further protected stops. Keep an independent verified export of the
whole chain before changing storage. Once a generation exceeds 32 MiB,
retain the larger reader limit in any rollback build. A previous Worker
can report the head yet fail to export that generation. Revert unrelated
changes on a compatible build and verify the full export after rollback.

## Maintenance and recovery

Send the administrator bearer token only in the Authorization header,
without an Origin header. Use a private client and keep all output
private. Use the same Worker name and SQLite namespace after replacement.

1. POST `/_omb/pause`. Retry HTTP 409 until 200. The response has
   `paused` true and a fresh `pauseId` of 32 lowercase hexadecimal
   characters. Save it privately. Every completed pause replaces the
   previous ID, including a pause during fencing. If a pause reply was
   lost or an older Worker left no ID, pause again. This blocks new
   Worker traffic. Cron and alarm deliveries skip reconciliation during
   a confirmed pause, including after replacement bindings are deployed.
   Existing streams and writers require external fencing.
2. GET `/_omb/export/head` for generation, sha256 and bytes. Download
   `/_omb/export/N` for every generation from 1 through that pin. Keep
   the independently held key and pin apart from the old disk. Verify
   the complete chain with `omb-vault` before retiring the old writer.
3. Fence the old VM and revoke its control. Restore with `omb-vault`
   and stage the accepted chain on the replacement. Keep the same Home
   identity and update the Boat bindings.
4. POST `/_omb/activate` with JSON fields `generation`, `sha256`,
   `boatMachineId` and the latest `pauseId`. Every activation requires
   that ID, including the first replacement. The current head and
   committed pin must agree and the target must match the deployed
   bindings. Activation confirms the reconciliation alarm and commits
   the binding, receipt and unpause together. HTTP 200 returns `paused`
   false and the exact `boatMachineId`. Verify status and signed Home power.

If the activation reply is lost, repeat the same request with the same
pause ID. While the binding and pin are still current, an exact retry
reads the receipt without scheduling another alarm or resetting lifecycle
state. A newer pin, another pause or a retired machine invalidates that
retry. If a backup advanced the pin, read `lastActivation` from status.
The receipt identifies the committed machine, pause ID, generation and
SHA-256. Require all four to match the saved request and verify that the
current generation is at least the restored generation. A paused or
unactivated Home has no active receipt. If a pause races activation,
confirm a fresh pause and verify the pin and target again before proceeding.

For an intentional cancellation **before fencing**, retain the current
bindings and use the latest pause ID and verified pin to reactivate the
original machine. Never reopen a fenced writer.

For rollback, disable the public entry point and cron, preserve the
namespace, and reconcile the VM and alarm before reverting the code.
Disabling HTTP alone leaves Durable Object alarms active.
