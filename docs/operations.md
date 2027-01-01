# Operate a personal OpenMausBot Home on Boat

The [optional R2 files guide](files.md) covers separate file storage, its additional sleep checks and separate recovery requirements.

**Hold deployment until the release checks pass.** This runbook covers
a new, dedicated personal Home. Keep existing installs out of the exercise.
Complete the [release checks](#release-checks) on a disposable Home and
obtain independent verification and owner authorization before opening
a real Home. Retain the previous working build and its
verified backups. See the [live acceptance record](live-acceptance.md)
for the scope, failure cases and limitations of the December 31 trials.

Use an integrated release that includes the quick resume fix in PR #23,
key renewal in PR #24, structured Boat execution receipts in PR #26 and
the confirmed maintenance pause behavior in PR #28. For Boat CLI 1.0.210
use the compatible inventory reader described under
[same-machine key renewal](#same-machine-key-renewal).

Your permanent bookmark is a Cloudflare Worker. It admits the owner, wakes
one Boat sandbox, and sends requests to a private supervisor on that sandbox.
The supervisor runs the stock OpenMausBot Cloud Home image. A SQLite Durable
Object behind the Worker stores wake alarms and encrypted backup generations.
The operator CLI runs on a separate Linux control host and keeps its own
verified backup chain.

## Check the versions and accounts

- Use the stock OpenMausBot source and immutable image digest pinned by the
  reviewed Home adapter and runtime. Record both for the candidate.
  The compatibility scope includes personal browser access, [phone pairing
  on the custom bookmark](../product/edge/README.md#pair-an-android-phone),
  [desktop invitations](../product/edge/README.md#connect-the-windows-desktop-app)
  and native Home power and routine behavior. Treat managed desktop pairing, team Homes, model
  access, credits, Connected Apps, and other vendor services as separate
  features with their own dependencies and terms. The stock image can
  contact upstream services. The pilot used synthetic data without model
  or messaging credentials. See the [source compatibility notes](compatibility.md).
- On the control host use the official Boat CLI executable, curl 8.4 or newer
  with its normal certificate store, and a synchronized clock. Record the
  actual CLI version. The operator invokes the executable with
  `--org personal --no-update` and uses the CLI's existing sign-in. Keep owner
  access available privately for scoped key issuance and retirement.
  [Official Boat CLI](https://docs.boat.dev/cli-reference)
- Use the intended personal Boat wallet. Check `boat limits --all` in that scope,
  your current reservations and the sandbox list before any start. For the
  included-only run, configure extra starts to fail and keep paid continuation
  disabled under your approved account settings. Keep disk retention and
  snapshots enabled. Honor the local hold list at
  `~/.local/state/boat-clean/keep` and other applicable holds. The deployed
  Worker cannot see the host's hold file. For a live hold, coordinate a
  confirmed Worker pause and provider controls before leaving automation
  unattended. [Boat limits and extra starts](https://docs.boat.dev/limits#extra-starts)
- The operator requires available default-size capacity, a zero-dollar next
  start, three included starts remaining in each minute, hour and day window,
  and 35 minutes of included time with more than 35 minutes before the period
  ends. It asks for a 30-minute machine lifetime (TTL). The Worker checks
  personal scope and 20 minutes of included time and period headroom for its
  15-minute TTL. Resume also needs a verified stopped snapshot, a free slot,
  the same three-start margin and a zero-dollar quote. A TTL extension uses
  no start. Quotes and mutations are separate calls, so competing workloads
  can consume the margin. Keep other account activity out of the window.
  Wallet funds do not supply included time. If limits or ownership cannot
  be confirmed, wait and recheck. [Boat billing](https://docs.boat.dev/billing#wallet)
- For a Free deployment, use **Cloudflare Workers Free** with a SQLite
  Durable Object. Use MFA and a `workers.dev` subdomain. Verify the account
  and Worker name in your local
  Wrangler session. Keep deployment access scoped to that account and off
  the Boat machine. The supplied `wrangler.toml` binds `HOME` to the `Home`
  class with the `v1` SQLite migration. The instance is named `home`.
  Preserve the name, account and namespace after first deploy. Free quotas
  are shared and can interrupt availability.
  [SQLite Durable Objects on Free](https://developers.cloudflare.com/durable-objects/platform/pricing/)

### Monitor Cloudflare usage

On an approved metered plan, check Worker requests and CPU time, Durable
Object requests and duration, SQLite rows read and written, and stored
bytes. Check usage during both idle and active periods. Cron, alarms and
retained archives can consume resources even without bookmark visits.
Same-machine key renewal preserves the namespace, alarms and stored
generations. It does not reset usage or create a separate allowance.
The pilot's calendar-window analytics showed low usage. Those windows
are operational measurements. Reconcile them against billing for the
actual subscription period and the posted invoice. No bill ceiling was
confirmed. Cloudflare's usage controls cover selected estimated charges.
Check the exclusions for stored data and subscription fees before
relying on a spending limit.
[Cloudflare spend management](https://developers.cloudflare.com/billing/manage/spend-management)

## Prepare the control host

Use the reviewed integrated checkout for these commands. On Linux, build
with current stable Rust and Cargo, a C toolchain and CMake for the acceptance
CLI's TLS dependency. The Boat VM needs Docker with the local socket available
to its runtime user, passwordless `sudo -n setcap` for install, and support for
root-only restore staging. Vault needs Linux `openat2` and an atomic no-replace
rename. Test the restore prerequisites on the disposable target.

```sh
cargo build --release --locked --manifest-path product/operator/Cargo.toml
cargo build --release --locked --manifest-path product/runtime/Cargo.toml
cargo build --release --locked --manifest-path product/vault/Cargo.toml
cargo build --release --workspace --locked --manifest-path product/acceptance/Cargo.toml
```

Set `operator_bin`, `runtime_bin` and `vault_bin` to the absolute paths of
the corresponding `omb-operator`, `omb-runtime` and `omb-vault` release
binaries. Set `boat_cli` to the absolute path of the official executable.
Build the runtime and Vault binaries for the target Boat Linux system.

Run the operator and the official CLI in the same dedicated local sign-in
profile. Use a short private path to the CLI home so OpenSSH can create its
control socket. Keep the existing hold file visible from that profile.
Check the personal wallet and existing Home reservations privately before
starting.

```sh
"$boat_cli" --org personal --no-update limits --all
"$boat_cli" --org personal --no-update data-retention status
"$boat_cli" --org personal --no-update list --all \
  --label project=omb-boat --label task=personal-home
```

Make an empty, persistent directory at `operator_dir` with mode 0700,
outside the checkout and independent of Boat and Cloudflare. Put a mode-0600
config at the absolute path `config_file`. Use exact HTTPS origins without a
port, path or trailing slash. The example is a placeholder. For deployment,
`publicOrigin` must be the exact `workers.dev` origin of the selected Worker.
Use that same origin for `cloudAdminUrl` in this setup.

```json
{
  "publicOrigin": "https://home.example.test",
  "cloudAdminUrl": "https://home.example.test",
  "ownerEmail": "owner@example.test"
}
```

Store sign-in files, key material, operator state, private URLs and evidence
outside Git, shell tracing and shared logs. Use MFA for operator sign-ins
where the provider offers it. Keep any Boat customer-managed private key
on the control host, with a separate recoverable copy. The official CLI
can read it through its normal key store or a protected `BOAT_KEY_FILE`.
The Worker uses a scoped API key and has no customer-managed private-key
input. Compatibility with unattended resume of a sandbox locked with a
customer-managed key needs its own proof. Preserve any account key
protections. [Boat private-key handling](https://docs.boat.dev/cli-reference#boat-key)

## First start and private bookmark

Use a private terminal for the approved disposable run. For a first
personal deployment after the [release checks](#release-checks), use
a new operator directory, config, Worker name and namespace. Verify
the new owner address, bookmark and independent credentials before
issuing bindings. Keep the rehearsal machines, data and secrets separate.

```sh
op() { "$operator_bin" --state-dir "$operator_dir" --boat "$boat_cli" "$@"; }

op init --config "$config_file" --vault "$vault_bin"
op install --runtime "$runtime_bin" --vault "$vault_bin"
op start
op bindings --approved-private-deployment
```

`init` generates the stable Home UUID, its bootstrap signing secret, and
separate owner, export, runtime and Vault credentials. `install` reserves
unique labels (`project=omb-boat`, `task=personal-home` and
`omb-incarnation`) before creating the dedicated default sandbox.
It uses open outbound networking, Boat-only inbound access, and no inherited
environment secrets. The operator installs both binaries under
`/home/user/omb/bin`, verifies their hashes, grants only the trusted Vault
binary the additional read capability it needs, and creates the protected
config under `/home/user/omb`. The app's volume is `/home/user/omb/data`.
The supervisor listens on loopback port 8787 with Boat private hosting and a
separate runtime credential. The stock container listens on loopback port
8080 through Docker. Keep both out of public routing.

`start` budgets up to seven minutes for its Boat command and two more for
authenticated app health. The supervisor itself allows up to five minutes
for cold Docker and the digest-pinned pull. A Boat-ready state or the
supervisor start receipt alone does not establish app readiness. The app
must answer `GET /api/health` through the authenticated private hop with
`{"app":"openmausbot"}`.

After private bindings are deployed, the owner can run `op health` for a
minimal signed check of the active Home's clock, volume and isolation.
`op health --diagnose` also asks Home for its bounded diagnostic scan.
See the [operator health check](../product/operator/README.md#check-the-active-home)
for output, privacy, and the stock app's local cache behavior.

The first `bindings` command writes `key-request.json`. Read the name,
sandbox ID, actions and 30-day expiry privately. Use an owner-authorized
personal Boat session to issue exactly that key. Set the example variables
from the request and choose a new absolute path for `issued_key_file`.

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

The exact actions are `sandbox.read,sandbox.resume,sandbox.update,sandbox.stop,exec,account.read`.
The operator accepts Boat's scoped UUID key record and the supported legacy
record format. It checks the provider record, exact actions and one-machine
scope, reads the assigned sandbox with the key, and checks that it cannot
see account key records. Keep the owner-issued JSON protected through import
and readback. If the
local operator session can issue keys, `--issue-key` can replace the manual
owner issuance and import. Keep broad credentials and the owner session on
the control host. Save the expiry privately. For acceptance, issue a separate
key with the same official command using `--sandbox` for the drill's exact
machine and `--actions sandbox.read`. Use the read-only key only in the
protected drill configuration for provider periods and stop receipts.
It is separate from the Worker's control key and the CLI's sign-in.
[Boat key creation and revocation](https://docs.boat.dev/cli-reference#boat-api-key)

Prepare the edge build with the Node and Rust toolchain from the candidate's
edge README, the `wasm32-unknown-unknown` target, and the matching
`wasm-bindgen-cli`. Use a verified local Wrangler version that supports
both deploy flags, and record the versions with the release. Use
`wrangler login` locally as needed and verify
the intended account with `wrangler whoami`. For an approved deployment,
set `worker_name` to the name selected for the exact public origin and
`bindings_file` to the absolute path of the mode-0600
`bindings-<incarnation>.json` produced by the operator.

```sh
(
  cd product/edge || exit
  wrangler deploy --name "$worker_name" --secrets-file "$bindings_file"
)
```

Keep all credentials in that private JSON file as Worker secrets. Confirm
the deployed origin matches the configured origin. Save the Worker revision
and binding-file reference privately. Open the bookmark and enter the
`OWNER_KEY` in the login form. The Worker issues a seven-day host-only
cookie. At the bookmark, it checks any existing stock owner session and
uses signed native pairing when the stock cookie is missing, expired or
rejected. It verifies the new session before returning the stock cookie.
An anonymous request must be denied access to the
app and must leave a stopped sandbox off. Keep the bookmark, cookies and
private Boat port out of public output. After key issuance the Worker owns
normal resume and sleep.
[Wrangler deploy](https://developers.cloudflare.com/workers/wrangler/commands/workers/#deploy)
[Deploying a secrets file](https://developers.cloudflare.com/workers/configuration/secrets/#upload-secrets-alongside-code)

The owner-form fix from PR #22 is on main. The original form's
`no-referrer` policy could cause Chrome to send an opaque `Origin` and
receive HTTP 403. The current Worker sets `Referrer-Policy: same-origin`
on the owner form and keeps the exact same-origin POST check. Missing,
null and other origins are still refused.

### Add a custom bookmark

Keep the deployed workers.dev address in the operator's `publicOrigin` and
the Worker's `PUBLIC_ORIGIN` for keys, status, exports, pause and activation.
Plan one exact custom hostname within an active Cloudflare zone you control.
The hostname can appear in public certificate transparency logs. Keep its
value out of Git and public release evidence.

- An alias-only bookmark sets `BOOKMARK_ORIGIN` on the Worker. The runtime
  and stock Home still use workers.dev for app URLs. Existing installs can
  keep this setup through redeployments and replacement.
- An explicit app origin also sets the canonical URL that the runtime and
  stock Home use for app URLs and callbacks. Set `appOrigin` at initialization
  for a new Home, or use `recover --app-origin` when planning a fenced
  replacement for an existing Home. Use the exact HTTPS origin of the same
  Worker custom hostname. [Fence and restore](#fence-and-restore).

1. In Cloudflare, select the existing Worker under **Workers & Pages**.
   Open **Settings → Domains & Routes → Add → Custom Domain** and enter
   the hostname without its scheme. Cloudflare creates the DNS record
   and certificate. Confirm the hostname is available before attaching
   it. Keep the existing workers.dev route and Durable Object namespace.
2. Deploy approved alias-capable code to that same Worker with the
   operator-provided secrets and `BOOKMARK_ORIGIN`. The synthetic example
   `https://bookmark.example.com` shows the format, with no trailing slash.
   Use the protected file procedure below for this deployment and later
   renewals.
3. After DNS and TLS are active, verify anonymous access on the custom
   host. The owner form should load and app routes should return HTTP
   403. Open the custom bookmark directly and submit the real owner
   form to start a separate host-bound session. Check redirects, page
   loads and read-only APIs on the custom host. For an explicit app origin,
   start browser sign-in at the custom bookmark and verify the callback
   there. On both hosts the Worker blocks browser callbacks marked
   `Sec-Fetch-Site: cross-site`. Starting OAuth at the old address is
   unsupported because the hosts have separate sessions and a redirect
   from the old address to the custom app origin is blocked. If the
   provider supports manual completion, use the original Home tab and
   keep the full callback URL private. Check authenticated Worker status
   on workers.dev. Confirm the same request on the custom hostname
   returns HTTP 403. Record results privately.

Use disposable data for app write checks and full browser drills,
including WebSocket traffic.

[Cloudflare Custom Domains](https://developers.cloudflare.com/workers/configuration/routing/custom-domains/)

For every deployment, start with the current operator-generated
`bindings_file`, including the candidate file during renewal and the
replacement file after a restore. For an explicit app origin, use that
file directly as the private `--secrets-file`. It contains the journaled
`BOOKMARK_ORIGIN`.

For an alias-only bookmark, keep a mode-0600 JSON file `bookmark_file`
with the single `BOOKMARK_ORIGIN` property. In a private terminal, make a
fresh mode-0600 `deploy_bindings` file for Wrangler. This command requires
an operator file without a generated `BOOKMARK_ORIGIN`.

```sh
(
  umask 077
  set -C
  jq -se 'select(.[0] | has("BOOKMARK_ORIGIN") | not)
    | .[0] + {BOOKMARK_ORIGIN: (.[1].BOOKMARK_ORIGIN | strings | select(length > 0))}' \
    "$bindings_file" "$bookmark_file" > "$deploy_bindings"
)
```

After that command succeeds, use `deploy_bindings` as the
`--secrets-file` for the deployment. Keep the generated operator file
intact and retain the current binding-file reference privately. Deploying
with a secrets file preserves omitted secrets, so omission alone leaves
an existing alias binding in place.

To roll back an alias-only bookmark, detach its Custom Domain from the
Worker and remove `BOOKMARK_ORIGIN` from the active Worker secrets and
private deploy input. Keep the workers.dev route, current operator
bindings, active sandbox and namespace. Verify the canonical bookmark
and operator status after the change. If rolling back Worker code to a
revision without alias support, use the [code rollback checks](#cancel-a-planned-pause-or-roll-back-code)
and verify the custom hostname is no longer serving.

After an explicit app-origin cutover, a Worker code rollback must use an
alias-capable revision, the current machine's bindings, the same namespace,
and the attached custom domain. Removing the alias at that point would break
the configured app URL. If activation remains unresolved, follow the
recovery reconciliation below and keep the retired writer fenced. Taking
the app origin back to workers.dev requires a separate managed transition.

## Schedule a read-only check

Run `op check` once as the control-host owner. A normal sleeping Home
passes without a wake. Exit 1 flags warnings or errors, including the
seven-day Worker key warning. Review the [JSON fields and thresholds](../product/operator/README.md#monitor-without-waking-home).
For a separate decryption drill, run
`op check --verify-backup --vault "$vault_bin"` after an independent
export. It downloads the full chain without advancing the pin.

For unattended monitoring, install these two user units under
`~/.config/systemd/user/`. Replace the absolute paths with the installed
operator, official Boat CLI and private state directory. Use the same
personal sign-in and hold file as interactive maintenance.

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
systemctl --user start omb-check.service
systemctl --user enable --now omb-check.timer
journalctl --user -u omb-check.service -n 10
```

Keep the user manager running for unattended checks. Connect failed units
to your private alerting system. Review the owner journal after failures.
A check during another operator command may report `busy`.

## Sleep, alarms and independent backups

When native power reports idle, the Worker requests fresh, signed sleep
consent. Busy work, an active response or tunnel, invalid consent, or
clock skew can defer sleep. The final consent deadline can differ from
the earlier power report. With a deadline, the alarm targets seven minutes
before it. Very close deadlines keep Home running. Without a deadline there
is no scheduled workload wake. A five-minute cron helps reconcile missed
alarms, so a delayed alarm can delay the workload.

Before a stop, the runtime freezes writers under a short lease and captures
a Vault generation. The Worker verifies the stored ciphertext and digest,
commits its backup receipt (the **pin**), then checks the alarm, live freeze,
pause and whether a new visit arrived. A visit during the freeze cancels
the stop. A visit after stop dispatch requests wake once Boat confirms a
restorable snapshot. A failed transfer or alarm check prevents the planned
stop. Provider TTL expiration can still stop the machine when capacity or
connectivity runs out.

```sh
op export --vault "$vault_bin"
```

Export regularly and before changes or replacement. The operator verifies
the entire ancestry and restored contents with Vault before advancing its
local `head.json`. Preserve the journal, head, `pins/`, and all
`archives/<generation>.ombv` files on independent storage. Keep a separately
recoverable copy of `vault.key` apart from the archive store. Preserve the
protected Home UUID, bootstrap configuration and operator authentication
needed for recovery. An older copy of operator storage can miss newer pins.
Retain older known-good receipts and their chains. Only writes captured in
the selected verified generation are recoverable from that generation.

Before a planned pause you intend to reverse, export and independently
verify the current committed pin. On a new Home, wait for the first
backup. A fresh Worker can
acknowledge a pause at generation zero, when there is no backup head.
Activation requires a committed pin, so the operator has no supported
way to reopen that bookmark from a generation-zero pause. If an
emergency requires pausing before the first backup, apply the hold and
record that limitation. Preserve the Worker namespace, machine and
operator journal for recovery.

The edge caps each encrypted generation at 128 MiB. It reserves
under 800 million bytes of SQLite storage and up to 16,384 archive chunk
writes per UTC day, including attempted transfers. It keeps committed
generations. These controls remain in effect after a key change.
Allow enough independent storage for the existing verified chain and
the next export. The operator limits each export download to 1 GiB.
A failed export leaves the previous local pin in place. If a quiet Home
stays awake, compare the encrypted candidate size with the per-generation
cap, check available storage, and verify that the latest generation
actually advanced. Never force a stop to bypass a refused backup.
After committing a generation above 32 MiB, use only a Worker that can
read it, including during [rollback](../product/edge/README.md#backup-limits).
The independent
backup covers the supported contents of the stock data volume. External
mounts and services, ACLs and extended attributes are outside the format.
[Vault format and verification](../product/vault/README.md)

## Restore service after machine loss or a planned replacement

For a planned replacement, finish app writes and let the normal signed
sleep flow capture them. Verify the resulting external pin and keep clients
off the bookmark through cutover. For an unexpected loss, start with the
last available verified generation and account for writes it missed.

### Verify replacement prerequisites before fencing

Check the approved personal Boat profile for the replacement while the
old writer and its scoped key are still available. Confirm that the
profile can provision the owned default sandbox with snapshots and
retention, included capacity, the required private networking, Docker,
and sufficient disk space for staging and publication. Use the same
image, runtime user, sudo policy and filesystem layout in an approved
disposable recovery rehearsal. `op recover` provisions the real
replacement after fencing. Before fencing, confirm with Boat that the
profile for the next machine provides the permissions and tools exercised
in the rehearsal. Recheck them on the actual replacement before startup.

- Confirm the runtime user can run the exact noninteractive `sudo -n`
  operations recovery needs. These include root-owned staging and
  copying with `install`, path and inode checks with `test` and
  `stat`, `sha256sum`, execution of the root-staged trusted
  `omb-vault restore`, `sync -f`, and the final `mv`. Exercise a
  disposable encrypted restore with numeric ownership in the rehearsal.
  Successful `sudo -n setcap` during install only proves that one command
  is permitted.
- Verify GNU `mv --no-copy --no-clobber -T` works under that sudo policy
  on the target filesystem. Coreutils 9.4 supported it in the pilot.
  Check the effective binary on each replacement. The publication
  rehearsal must move the staged tree to an absent sibling on the
  same filesystem and preserve its device and inode. Vault also needs
  Linux `openat2` and atomic no-replace rename support.

If these prerequisites are unconfirmed, stop before retiring the old
key or fencing the writer. Keep existing provider and sudo protections
in place while resolving the gap.

### Fence and restore

1. Run `op pause`. On HTTP 409, let in-flight control drain and retry.
   The operator saves the returned `pauseId` in its private journal.
   Confirm the exact Worker and namespace. Pause blocks new Worker traffic.
   Account for existing streams and any other writers or control clients.
   During a confirmed pause, cron and alarm deliveries skip reconciliation.
   The status and backup endpoints remain available to the operator.
   A successful cron invocation during maintenance does not mean work
   ran on Home. Check for overdue work after activation.
2. Run `op export --vault "$vault_bin"` and verify that the independent
   pin matches the paused Worker's final generation and SHA-256. If either
   record or a required ancestor is unavailable, preserve the available
   evidence and retain the hold. This operator has no automated cutover
   for a lost Worker namespace and no way to recover uncaptured writes.
3. Run `op fence --vault "$vault_bin"`. This checks the pin again,
   retires the exact old Boat key and normally stops the old writer if it
   is still running. Confirm a terminal stopped or archived state and a
   retained snapshot. A pending, failed or forced stop is insufficient. If
   revocation needs the owner, use the exact key ID in
   `key-retirement.json` with `boat --org personal api-key revoke ID`,
   then repeat `fence`. If Boat confirms permanent writer loss, supply
   `--loss-proof FILE` with mode-0600 JSON containing `machineId`,
   `providerReference` and `writerPermanentlyUnavailable: true`. A timeout
   or missing list entry alone gives no such proof.
   After an ambiguous stop reply, check the exact sandbox's stop status in
   Boat. The operator keeps that attempt pending until it can reconcile it.
   Use the personal owner CLI session for fencing after renewal.
   The operator retires any outstanding renewal
   candidate as well as the current Worker key. If the owner must revoke
   separately, follow the current `key-retirement.json` for each exact key
   and retry fencing until the operator verifies retirement.
   If a candidate's one-time secret was lost, preserve that retirement
   record until Boat acknowledges revocation of the exact key ID.
4. Run `op recover --runtime "$runtime_bin" --vault "$vault_bin"`. It
   verifies the independent pin, records the identity of root-only staging
   before restore, and publishes the verified data tree with the original
   numeric ownership. Keep the replacement offline while staging or
   publication is unresolved.
   The clean replacement keeps the stock Home UUID, bootstrap secret and
   data. It gets a different Boat ID, new private port and runtime token.
   After fencing, keep the old writer offline and retain its data and the
   accepted evidence.

   To adopt a custom app origin on a Home without `appOrigin`, add
   `--app-origin "$app_origin"` to the first recovery invocation for this
   replacement. Use the reviewed exact origin on the same Worker. The
   operator verifies the fence and pin, then records the origin and the
   replacement together before installation. If installation fails, retry
   with the same origin or omit the flag to reuse the recorded value. Supply
   the flag before the replacement is planned. The operator refuses changes
   to an origin it has already recorded.

5. Run `op start` and use the same `bindings` workflow to issue and export
   the replacement's scoped key. Deploy those bindings to the **same paused
   Worker**. Run `op activate --vault "$vault_bin"`. Activation requires
   the latest acknowledged pause ID, exact pinned generation and SHA-256,
   and deployed replacement Boat ID. Confirm authenticated access at the
   selected bookmark and read back a known restored write. Complete the
   [post-replacement durability and scheduled wake checks](#post-replacement-durability-and-scheduled-wake).
   Record the last acknowledged write and the actual loss window.

If a pause reply is lost and the Worker still reports paused, repeat
`op pause` to obtain a fresh pause ID. If it reports active, resolve any
pending activation first. Use `op pause --refresh` only to deliberately
start new maintenance. A journal without a pause ID needs an acknowledged
pause before recovery or activation. Keep other control clients idle so
a separate pause cannot replace the ID during cutover.

If activation loses its reply, keep clients out and rerun `op activate`
with the same journal. On an active Worker, it matches the machine ID,
pause ID, generation and digest against `lastActivation` in authenticated
status. That receipt can confirm the saved activation even after backups
advance the current pin. If the Worker is still paused and the activation
is pending, it can replay the saved request. The Worker refuses a stale
request after a newer pause or pin. An active Worker with a missing or
different receipt leaves activation unresolved. While paused, status still
identifies the recorded writer after replacement bindings are deployed.
During a confirmed pause, authenticated status also includes the current
`pauseId`. A new pause replaces that value. Committed activation switches
the reported writer and omits the top-level pause ID.

## Change credentials, update or roll back

Record exact code revisions, version output, the current verified pin,
active machine and current binding-file reference privately. For a planned
lifecycle change, verify the committed pin before pausing and draining
the Worker. Keep the bookmark and namespace stable
and use the current machine's complete bindings when deploying compatible
Worker code. Check compatibility with the newest stored archive format and
operator state. A deployment keeps omitted Cloudflare secrets. Supply the
intended values explicitly and retire superseded credentials at their issuer
under the approved change. Preserve an active `BOOKMARK_ORIGIN` using the
[private deployment procedure for the bookmark](#add-a-custom-bookmark).

Rotating `OWNER_KEY` invalidates the edge login cookie. A changed
`EXPORT_KEY` must match operator maintenance and export access. Treat the
runtime token and Boat port credential as paired with their live origin.
Preserve the stock bootstrap identity across a restore and retain the Vault
key for old generations. Use `bindings` for initial key issuance and
`renew-key` for replacing that key on the same machine. A controlled
replacement preserves owner and export access and also supports runtime
or Vault upgrades after checking archive compatibility. `install`
refuses changed binary hashes for an existing incarnation.

### Confirm a runtime switch on the original Boat

Use the [operator runtime switch runbook](../product/operator/README.md#confirm-a-runtime-switch-on-the-same-boat)
for a separately approved upgrade or rollback with the same Home identity
and unchanged Vault. During the approved pause, confirm that authenticated
status on the primary origin reports the exact pause ID recorded by the
operator. Verify and pin the Worker's current backup before staging the
runtime. After the manual switch, `op confirm-runtime` checks the same
machine and pause, the verified pin, and the live executable and manifest
digests before recording the new runtime hash. Repeat the exact command
if its reply is lost. Verify readiness and identity before resuming the
Worker with the same-machine procedure below.

### Verify the container sandbox on Boat

Use the reviewed runtime and sandbox assets from the same commit on the
disposable `bx_w7t3t8xh` Home. Confirm ownership, the machine's hold status,
and authorization for the fresh-machine resume. Use its private test
Worker and operator state. Follow the [same-Boat sandbox upgrade](../product/operator/README.md#enable-the-container-sandbox-on-an-existing-boat)
with `"sandbox": true`. For the combined test, provision
[disposable R2 Files storage](files/README.md) and the
[Files helper](files.md) before creating the container with
`"filesMount": true`.

1. Establish a warm baseline. Run these commands from the control host.
   The AppArmor line should be in enforce mode, inspect should print
   `omb-home-narrow false true 536870912`, and Chrome should exit zero
   and print the empty HTML document. Exercise the built-in browser
   from a bot in the private test Home as well.

   ```sh
   id=bx_w7t3t8xh
   home=omb-boat-runtime-home
   boat exec "$id" -- sudo -n grep -Fx 'omb-home-narrow (enforce)' /sys/kernel/security/apparmor/profiles
   boat exec "$id" -- docker inspect --format '{{.AppArmorProfile}} {{.HostConfig.Privileged}} {{.HostConfig.Init}} {{.HostConfig.ShmSize}}' "$home"
   boat exec "$id" --timeout 120 -- docker exec --user maus "$home" \
     /opt/openmausbot-browser/chrome --headless=new --disable-dev-shm-usage \
     --no-first-run --dump-dom about:blank
   op health --diagnose
   ```

   Once the Worker is active, expect `isolation.box: "bwrap"`,
   `isolation.hardening.seccomp: "on"`, and 33 passed out of 34 stock
   self-checks on this test image. Record the remaining stock check from
   the owner diagnostic. Open an owner-only published page and verify
   that its authenticated asset reads work through the test Worker.
2. With Files enabled, write a marker through the mounted path as the
   Home user. Check the running PID and wait for the helper to report
   `clean: true`. Read the marker back independently from the test R2
   bucket using the [Files procedure](files/README.md#enable-and-verify).

   ```sh
   boat exec "$id" -- docker exec --user maus "$home" sh -c \
     'printf "%s\n" sandbox-files-smoke > /mnt/omb-files/sandbox-files-smoke.txt'
   pid=$(boat exec "$id" -- docker inspect --format '{{.State.Pid}}' "$home")
   boat exec "$id" -- sudo -n /usr/local/libexec/omb-files-check "$pid"
   ```

   Exercise the Worker-driven sleep path with dirty and clean Files.
   Verify that dirty Files refuse sleep, then that a clean freeze produces
   a committed backup and a wake thaws it. Keep the warm baseline commands
   and repeat the checks after the cold boot below.
3. Pause the test Worker, verify and export its backup, and drain Home.
   Record the boot ID. Stop the `omb-runtime` supervisor first and confirm it
   has exited so its crash-recovery watchdog does not restart Home during the
   deliberate stop. Then stop Home cleanly and, with Files enabled, use the
   no-PID Files helper to confirm the host is clean. Take a normal Boat
   stop and wait for its completed snapshot. Check `boat limits` before
   starting the fresh machine.

   ```sh
   before=$(boat exec "$id" -- cat /proc/sys/kernel/random/boot_id)
   boat exec "$id" -- sh -c 'pkill -x omb-runtime || true; ! pgrep -x omb-runtime'
   boat exec "$id" --timeout 90 -- docker stop --time 60 "$home"
   boat exec "$id" -- sudo -n /usr/local/libexec/omb-files-check  # Files-enabled Home
   boat stop "$id"
   boat limits
   boat resume "$id" --fresh-machine --ttl 1800
   after=$(boat exec "$id" -- cat /proc/sys/kernel/random/boot_id)
   test "$before" != "$after"
   ```

4. With the Worker still paused, check that the AppArmor file has hydrated.
   Record whether the profile is already present in the kernel. Leave the
   profile load to the runtime so the test covers late hydration.

   ```sh
   boat exec "$id" -- test -f /etc/apparmor.d/omb-home-narrow
   boat exec "$id" -- sudo -n grep -Fx 'omb-home-narrow (enforce)' /sys/kernel/security/apparmor/profiles
   boat exec "$id" -- sudo -n /usr/local/libexec/omb-files-check  # Files-enabled Home
   boat exec "$id" --timeout 420 -- /home/user/omb/bin/omb-runtime start
   ```

   If the first `grep` returns 1, the cold-resume ordering issue was
   reproduced. A subsequent successful runtime start must leave the
   profile in enforce mode. If the mount check fails, reconcile the
   [Files services and mount](files/README.md) before starting Home.
   For an outstanding local freeze lease, use the matching Worker thaw
   or wait for lease expiry before checking app health.
5. Verify the same Home identity and reconcile and resume the test Worker.
   Repeat the warm inspect, Chrome, browser, owner-page and signed
   isolation checks. For Files, repeat the PID check and read
   `/mnt/omb-files/sandbox-files-smoke.txt` as `maus`. Record the boot IDs,
   commit, profile status, Chrome exit code and stock isolation counts.

### Same-machine key renewal

Schedule renewal before the old key expires so rollback remains possible.
You can still renew after expiry. Until the replacement key is deployed,
the expired key cannot control the Home. The new key must be active with
a finite lifetime of at most 30 days from issuance.

Keep the original sandbox, Worker, bookmark, durable namespace and
Home settings. Home may be running or asleep. Finish any paused
maintenance first, including receipt reconciliation if you canceled
a recorded pause. Use one operator and the official CLI's personal
owner sign-in, with `BOAT_API_KEY`, `BOAT_API_URL` and `BOAT_ORG`
overrides cleared for manual owner commands. The operator confirms
inventory visibility by matching the exact ID, name and scope of the
journaled key for the sandbox. A validated live candidate on that sandbox
can establish visibility if the current key is missing. Boat CLI JSON can
contain just `apiKeys`, and restricted credentials can receive an empty
list. Finish each create or deploy operation before starting another
renewal or invoking fencing.

1. Run `op renew-key prepare`. Read the owner-only
   `renewal-request.json` for the unique key name, exact sandbox,
   actions, `30d` TTL and `bindingsFile`. A repeated prepare while
   pending returns the same request.
2. Check the exact requested name with
   `boat --org personal --no-update api-key list --json`.
   Check that the inventory also shows the known key for the same sandbox.
   Use the protected key-create command above with the requested
   values and a fresh `issued_key_file`. Create once. If the result is
   ambiguous, settle it with Boat first. If Boat confirms the
   undeployed key exists and its one-time secret was lost, run
   `op renew-key abort` to retire it, then prepare a fresh request.
3. Run `op renew-key stage --key-file "$issued_key_file"`. The operator
   validates the live key record, expiry, sandbox and exact scope. It
   writes separate candidate bindings. Keep the old bindings and the
   protected creation response. If staging is interrupted, repeat
   with the same response.
4. Deploy the candidate bindings through the approved private flow to
   the same Worker and namespace. Preserve any active `BOOKMARK_ORIGIN`
   using the [bookmark deployment procedure](#add-a-custom-bookmark). Verify in
   Cloudflare that the exact revision populated from the candidate file
   serves all bookmark traffic and handles alarms and cron. Test the
   private bookmark and Home readiness. Authenticated Worker status
   confirms the sandbox.
   Use deployment evidence to confirm the installed key. If the deploy
   reply is delayed or lost, resolve the active revision before committing.
5. Set `candidate_key_id` from `apiKey.id` in the protected creation
   response. Run `op renew-key commit --deployed-key-id "$candidate_key_id"`.
   The operator checks the bindings file, live key and active sandbox,
   then journals confirmation before retiring the previous key. If the
   reply is lost, check `op status` and retry the same commit with the
   same key ID. A `committed` renewal has recorded confirmation and
   may still be retiring the previous key. At that point the operator
   can regenerate a missing candidate file from the saved key after
   verifying live access. If the owner must revoke separately, use
   the exact ID in `key-retirement.json` and retry the commit. Once
   retirement is verified, use the new bindings for later deployments.

Before commit, abort a staged candidate with
`op renew-key abort --current-deployment-confirmed` only after verifying
it never served or restoring the still-valid previous bindings and
verifying that active revision and bookmark. For an unstaged candidate,
reconcile any outstanding create and use `op renew-key abort` once the
exact key is visible. An empty inventory keeps an unresolved create pending.
If the owner independently confirms creation was never attempted, run
`op renew-key abort --confirm-create-never-attempted NAME` with the exact
name from `renewal-request.json`. This confirmation also works while a
fence is blocked on that request. If the old key has expired and the
candidate is serving, finish the renewal.
After confirmation is journaled, retry retirement or use normal fencing.
Keep the upgraded operator once the journal has begun renewal. For
Worker code rollback after a completed renewal, keep the current key
and namespace.

### Upgrade an awake Home on the same Boat

Follow the [image upgrade procedure](../product/operator/README.md#upgrade-the-stock-home-image)
with a compatible runtime, approved stock image digest, independently
recoverable Vault key and at least one committed Worker backup. Confirm
the previous release can still read the data after the change. Drain
other writers and finish any key renewal or prior maintenance.

```sh
op upgrade-image --image "$image_ref" --vault "$vault_bin"
op upgrade-image --image "$image_ref" --vault "$vault_bin" --confirm-upgrade
op check --verify-backup --vault "$vault_bin"
```

The first invocation only prints the plan. Confirmation pulls the image
before pausing, verifies the final Worker export and a separate fresh
off-Boat Vault capture, then recreates Home with the existing mounts and
sandbox settings. Keep the independent `pre-upgrade/` chain and receipt.
The Worker pin stays authoritative for activation. After a successful
switch, check the next protected sleep and wake and export the new pin.

On failure, inspect `rollback` and `paused` in the JSON reply. A verified
rollback still exits 1. If pause or rollback is uncertain, keep clients
out and reconcile the exact container, configuration, freeze and Worker
receipt before using [same-machine activation](#cancel-a-planned-pause-or-roll-back-code).
Image rollback preserves the live data directory. It cannot undo data
migrations or R2 writes.

### Cancel a planned pause or roll back code

Cancel a planned pause only before starting `op fence`. Keep the
original writer and bindings. Use the pause ID acknowledged and saved
by `op pause`. Another pause request would replace that ID.
Send the recorded `pauseId`, original `boatMachineId` and verified final
`generation` and `sha256` to `POST /_omb/activate`. Keep the bearer
credential and request file private. Use the export credential with no
`Origin` header for `/_omb/status`, exports and maintenance. If the
activation reply is lost, check authenticated `lastActivation` for the
exact request and confirm the original binding is active. The current
generation may have advanced since the activation.

Finish the cancellation with `op pause --reconcile` using the same
journal. This reads the active
receipt for the same sandbox and exact acknowledged pause ID and records
the cancellation locally. It does not submit a new pause or activate
the Worker. Repeat reconciliation if interrupted and keep using the
upgraded operator once it records the result. `op pause --refresh`
starts new maintenance. Keep the old writer offline after fencing.
If the replacement has served writes, pause it and repeat export,
fencing and restore on a clean machine using its latest pin.

For Worker rollback, confirm pause and reconcile the VM, freeze and alarm.
Control public access and cron during the rollback. Turning off HTTP leaves
Durable Object alarms active. Keep a tested Worker and operator fallback
pair. Use it only if both versions understand the current backup format,
namespace, operator journal, pause IDs and activation receipts. Preserve
the current active machine's bindings and the newest verified pin. Keep
the system paused if the fallback cannot safely read current state.
Verify maintenance, app readiness, archive readback and the next alarm
before reopening access.

## Troubleshoot a failed step

| Symptom | What to check |
| --- | --- |
| Vault executable mismatch or invalid Boat execution receipt | Keep the Worker paused. Compare the locally trusted binary with the root-owned staging copy using the official CLI. Use the operator that checks the JSON execution status, truncation flags and decoded output from [#26](https://github.com/TogetherWeOwn/omb-boat/pull/26). A real digest mismatch or an unknown staging tree blocks publication. If the hashes agree and the same journal confirms no published data, retry `recover` with that journal, machine and trusted binaries. |
| Create or resume reply lost | Run `op status` and inspect the same machine and exact labels using the official Boat CLI in the personal wallet. A failed lookup gives no evidence that the machine is absent. Preserve the journal and reconcile with Boat before retrying the same step. A definite `no_ready_machine` refusal with matching provider state allows an explicit retry and a fresh quote. An ambiguous outcome stays blocked. |
| `inbound_closed` on file upload | For an approved retry of the same `install` or `recover`, use `--transfer-source-ipv4` with the single IPv4 address Boat sees for the control host. This temporary SCP exception requires fully enforced Boat-only inbound with an empty direct allowlist first. After interruption, rerun with the same journal and binaries. Confirm the exception is closed before restore or startup. If unrelated entries appear, retain them and reconcile the policy before proceeding. |
| SSH reports a ControlPath too long | Use a shorter private path to the same dedicated CLI home and hold file, preserving permissions and credentials. Retry the same install on the same recorded sandbox. A dedicated CLI home whose SSH socket path exceeded the 108-byte Unix socket limit caused a transfer failure that was resolved this way. |
| Boat is ready but the bookmark is waiting | Allow the cold Docker budget. Inspect the protected `/home/user/omb/runtime-state/runtime.log`, the pinned image pull and authenticated health privately. The bookmark refreshes HTML every three seconds while starting and shares a seven-minute readiness window. Check Boat and scoped-key validity before issuing any new operation. |
| `op health` says `offline`, `busy`, `paused`, or `changed` | `offline` means Boat reported a stopped or archived sandbox. For `busy`, let the operator command, Boat transition, or stock read limit clear before retrying. For `paused` or `changed`, reconcile the recorded maintenance or replacement privately before using the check again. |
| `op health` says `partial` or `unavailable` | If no report fields are present, verify the private journal, current binding, Boat-only inbound policy and running Home. For `refused`, check the saved private-port and runtime credentials and the current bootstrap configuration privately. For `clock_skew`, compare the control host and Home clocks. `unsupported` means an endpoint refused the method or was absent. `invalid_response` means an unexpected HTTP status or an invalid report. A generic timeout or 503 leaves availability unknown. |
| App returns 503 during capture, or never thaws | Check the freeze lease and Boat state. The runtime watchdog thaws on expiry. A supervisor restart reconciles its on-disk lease. The Worker thaws the matching lease on cancellation or wake. Before sending traffic, verify that the runtime and stock power are ready. Never force a stop or manually unpause during an in-flight backup decision. |
| No alarm, missed wake or rejected stop | Compare the alarm and UTC clock with the final consent deadline, the Worker's stored state and provider wake and stop receipts. A null deadline has no scheduled workload wake. Check account limits and any paused state, then let the control loop reconcile. Keep the release hold if the unattended workload has no persisted receipt. |
| Archive too large, interrupted transfer, or restore reply lost | Keep earlier pins, ciphertext, private staging and the journal. Retry an export in the same operator directory. Retry a lost restore or publication reply with the same journal and binaries. The operator can reconcile a completed tree against the recorded staging identity and final device and inode. Keep the target offline until that readback succeeds. |
| Worker rejects a key or the port | Check the exact current bindings, expiry, scoped key rights and the issued private-port cookie. The Boat cookie alone is expected to reach the runtime and still receive 401 without the runtime credential. For a lost key-creation reply, an owner can inspect the exact key name and retire a confirmed orphan before reissuing. Never substitute an account-wide key. |
| Owner form loads, but submitting it returns 403 | Check the Worker revision and the owner's actual bookmark origin. With the merged form fix, the login page sends `Referrer-Policy: same-origin` and a successful same-origin POST returns 303. An HTTP script with an explicit Origin header does not exercise browser form behavior. |

## Release checks

Build and exercise an integrated, independently reviewed revision against the
current base. Preserve required CI, release and deployment protections.
Record the candidate commits, dependency versions and check results privately.
Use synthetic fixtures to check rejected credentials, interrupted install and
restore, timeouts, duplicate requests, and failure to commit backup or alarm.
For the Worker run its compiled-Wasm tests from `product/edge`
(`./build.sh`, `npm ci --ignore-scripts`, then `npm test`). The native
component tests use `cargo test --locked --all-targets --manifest-path`
with their respective `Cargo.toml` paths. Local checks exercise fixtures.
For custom bookmark changes, check both hostnames, an unset or invalid
alias, cross-origin refusals, session isolation, redirect confinement and
one shared wake on workerd. For an approved live attachment, repeat the
browser and operator checks in [Add a custom bookmark](#add-a-custom-bookmark).

For a separately authorized live drill on a disposable Home, prepare
the exact config described in the acceptance README at the revision below.
Use an owner-only file and independent state with the read-only Boat key,
exact sandbox ID, project and task labels, and `boatIncarnationLabel` from
the machine's `omb-incarnation` label. Include the local hold file, owner
address, bookmark, and active owner and export credentials. Start with
one default bot, no external messaging or model credentials, and a
confirmed normal stop with a retained snapshot. The first capacity check
needs a free slot, a zero-dollar next start and an hour of included
headroom. The later check on a verified running target can accept a full
account with an explicit null price if Boat refuses new starts. A
positive price is rejected. This exception is for observing the
running target. The Worker still checks capacity on every actual resume.

The acceptance CLI allows an empty routine list or the single
unchanged stock starter, **Keep an eye on my day**, for the default bot.
It verifies the starter's configuration and preserves it through the
exercise and recovery. Leave it untouched. Changed or additional
routines fail the baseline check. Use the signed native power deadline
for wake planning. The starter's displayed interval alone does not
establish that deadline.

```sh
product/acceptance/target/release/omb-acceptance exercise \
  "$drill_config" "$drill_state" --confirm-owned-synthetic
product/acceptance/target/release/omb-acceptance recovery \
  "$replacement_config" "$drill_state" --confirm-owned-synthetic
```

Run `exercise` with empty private state and allow about 55 minutes.
The drill fixes a 65-minute deadline at startup. Before the cold visit
and after the final stop, a background alarm is allowed only if it is
absent or scheduled strictly after that deadline. Two concurrent
authenticated visits must share one cold resume. The drill checks a
native once-only routine during an unattended interval. It requires the
alarm for that routine at its due time minus the Worker's seven-minute
wake lead and a persisted effect before the first post-wake app read.
For each wake, match one Boat period to the Worker's dispatch and
acceptance counters.
For each shutdown, capture the exact stop ID from CLI info while the
machine is off and verify its distinct completed, unforced provider
receipt. The stop request must follow the write acknowledgement and be
at or after the last pre-dispatch observation. Stop completion must be
at or before the off observation. A period can omit the stop ID. The
separate receipt and edge counter are still required. Any stop metadata
present in the period must agree. The drill allows the billed period to
close up to 250 ms before the stop request. That tolerance applies only
to billing order.

Verify the reported backup pin off-Boat. Between the two commands, fence
and replace the machine through this runbook. For `recovery`, reuse the
successful exercise checkpoint with a new protected config for the
already active replacement and its new Boat ID, incarnation and
read-only key. Keep the same project, task, and active owner and export
credentials. Recovery has its own fixed ten-minute window and rejects
alarms due at or before its deadline. Confirm the same bookmark, old
receipt, unchanged starter if present, and a distinct new write.
If the recovery write reply is lost, repeat the readback against that
same replacement.

An interrupted exercise ordinarily needs a fresh disposable target and
empty state. The original `the synthetic Home already has routines`
failure and the new `exercise.prewrite-rejected` record explicitly show
baseline rejection before the first acceptance routine POST. Preserve
the failed run's output and state. If you have verified that specific
outcome on the exact target, you can reuse that disposable Home once it
returns to a cold baseline with zero acceptance routines. Start with a
new empty state directory. A timeout, lost response, or unknown result is
insufficient evidence for reuse. `INCOMPLETE` leaves acceptance unproven.
Separately test browser login and WebSocket traffic, active-work sleep
refusal, delayed alarms, and the recovery loss window.

### Post-replacement durability and scheduled wake

`omb-acceptance recovery` immediately reads back its new disabled routine.
For durability evidence, record that write's identity and acknowledgement
on the replacement. Let the signed sleep flow commit a subsequent backup,
then export and verify the newer pin off Boat. Use a disposable Vault
restore to confirm the write is in the backup. Read it again through the
bookmark after the replacement resumes.

Collect separate scheduled-wake evidence on that same disposable
replacement. After `recovery` finishes, schedule one approved synthetic
native routine with no external effects. Verify the alarm from the final
signed consent and a normal stop with its independent Boat receipt.
Leave the bookmark untouched through the wake. Check the exact replacement
ID, one new Boat period aligned with the alarm, and the Worker's dispatch
and acceptance counters. After the routine is due, confirm its persisted
effect predates the first app read and that the earlier recovery write
still matches. Record the backup and later readback alongside the wake
evidence before marking replacement verification complete.

The replacement may return to sleep before a delayed verification read.
If the test stops on a changed generation, keep its incomplete result.
Leave the app closed. First compare the provider periods, terminal stop
receipt, controller counters and alarm. Export the newer generation and
restore the pending and completed copies separately. Check the same
routine ID, bot, script, schedule, marker, run count and timestamp.
Only after saving that evidence, open a separate owner session and
compare the persisted result and earlier writes. Record the new period
as visitor activity. Never repeat a routine creation to obtain a readback.

### Interpret wake evidence

Read authenticated `GET /_omb/status` before and after cutover. Check the
exact `boatMachineId` and saved activation receipt. For wakes, the Worker
records dispatch separately from acceptance. It records
`lastResumeHttpStatus` when headers arrive. HTTP 202 acknowledges the
request and increments `resumeAccepted` immediately.

The Worker counts HTTP 200 only after a separate Boat read confirms
that the same sandbox is `ready`, `running` or
`idle`, with a future expiry and no pending stop. A delayed confirmation
can be picked up on a later check while that dispatch is still being
reconciled. The Worker stores the confirmed dispatch marker and the
updated acceptance count in one transaction so a retry or controller
restart cannot count that quick resume twice.

For either response, confirm one new Boat period and authenticated Home
readiness. Header status alone cannot prove application readiness. A
null status means no HTTP status was recorded for the last dispatch or
no dispatch was made. With an ambiguous edge resume and the same
stopped snapshot, the controller waits at least 90 seconds and then
needs two matching stopped-state observations at least five seconds
apart before redispatch. Reconcile Boat state and the period before any
operator retry. Keep both sources of evidence.
[Boat resume reference](https://docs.boat.dev/snapshots/resume-and-fork)

### Earlier pilot results

The [initial pilot](boat-pilot.md) covered installation, a normal stop,
an encrypted export, cold visits, and the same-origin form fix in PR #22.
The [later run](live-acceptance.md) exercised the scheduler and recovery
on a clean replacement. These results belong to the recorded revisions.
Repeat the release checks when changing code or the deployment environment.

### Source revisions used for this runbook

| Reference | Revision | Source |
| --- | --- | --- |
| Earlier integrated build | `0702015b5496ef6a409bba2727c9cf36134cd4bf` | Includes quick resume confirmation from #23 and key renewal from #24 |
| PR #16 merged head | `7171d1fa` | `product/acceptance` |
| PR #22 merged on main | `18f6788` | `product/edge/worker.mjs` |
| PR #24 | `3cb054647d2aa211153c1ec36c10530a2f0c2aa7` | Key renewal and pause reconciliation required by this guide |
| PR #26 merged on main | `27243ad0a1771928545dc3ec9762e8dd48f3f556` | Read official Boat execution receipts during restore |
| PR #27 merged on main | `068ce03d549666b869a1c0e805dfc1979960a68b` | Verify inventory and preserve unfinished rotation and fencing work |
| PR #28 merged on main | `3c79ae72160da79cab1b7d98634779aae0843847` | Suppress background reconciliation during a confirmed pause |
| `origin/docs/operational-evidence` | `3f242e0` | Redacted `docs/boat-pilot.md` |
