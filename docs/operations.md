# Operate a personal OpenMausBot Home on Boat

**Live deployment is held.** This runbook is for a new, dedicated personal
Home. Use it to prepare an independently reviewed candidate and, under
separate approval, exercise it with disposable data. Keep existing installs
out of the exercise. The [release checks](#release-checks) describe the
evidence still required before opening a real Home.

Your permanent bookmark is a Cloudflare Worker. It admits the owner, wakes
one Boat sandbox, and sends requests to a private supervisor on that sandbox.
The supervisor runs the stock OpenMausBot Cloud Home image. A SQLite Durable
Object behind the Worker stores wake alarms and encrypted backup generations.
The operator CLI runs on a separate Linux control host and keeps its own
verified backup chain.

## Check the versions and accounts

- Use the stock OpenMausBot source and immutable image digest pinned by the
  reviewed Home adapter and runtime. Record both for the candidate.
  The compatibility scope is personal browser access and native Home power
  and routine behavior. Treat managed desktop pairing, team Homes, model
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
- Use the intended personal Boat wallet. Check `boat limits` in that scope,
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
"$boat_cli" --org personal --no-update limits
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

Once the specific disposable run is approved, run from a private terminal.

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

The reviewed edge caps each encrypted generation at 32 MiB. It reserves
under 800 million bytes of SQLite storage and up to 16,384 archive chunk
writes per UTC day, including attempted transfers. It keeps committed
generations. Watch both account quotas and local storage. A failed export
leaves the previous local pin in place. The independent backup covers the
supported contents of the stock data volume. External mounts and services,
ACLs and extended attributes are outside the format.
[Vault format and verification](../product/vault/README.md)

## Restore service after machine loss or a planned replacement

For a planned replacement, finish app writes and let the normal signed
sleep flow capture them. Verify the resulting external pin and keep clients
off the bookmark through cutover. For an unexpected loss, start with the
last available verified generation and account for writes it missed.

1. Run `op pause`. On HTTP 409, let in-flight control drain and retry.
   The operator saves the returned `pauseId` in its private journal.
   Confirm the exact Worker and namespace. Pause blocks new Worker traffic.
   Account for existing streams and any other writers or control clients.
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
4. Run `op recover --runtime "$runtime_bin" --vault "$vault_bin"`. It
   verifies the independent pin, records the identity of root-only staging
   before restore, and publishes the verified data tree with the original
   numeric ownership. Keep the replacement offline while staging or
   publication is unresolved.
   The clean replacement keeps the stock Home UUID, bootstrap secret and
   data. It gets a different Boat ID, new private port and runtime token.
   After fencing, keep the old writer offline and retain its data and the
   accepted evidence.
5. Run `op start` and use the same `bindings` workflow to issue and export
   the replacement's scoped key. Deploy those bindings to the **same paused
   Worker**. Run `op activate --vault "$vault_bin"`. Activation requires
   the latest acknowledged pause ID, exact pinned generation and SHA-256,
   and deployed replacement Boat ID. Confirm authenticated access at the
   old bookmark, read back a known restored
   write, and verify a new durable write and the resumed sleep/wake schedule.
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
Committed activation switches the reported ID.

## Change credentials, update or roll back

Record exact code revisions, version output, the current verified pin,
active machine and current binding-file reference privately. Pause and drain
the Worker for a lifecycle change. Keep the bookmark and namespace stable
and use the current machine's complete bindings when deploying compatible
Worker code. Check compatibility with the newest stored archive format and
operator state. A deployment keeps omitted Cloudflare secrets. Supply the
intended values explicitly and retire superseded credentials at their issuer
under the approved change.

Rotating `OWNER_KEY` invalidates the edge login cookie. A changed
`EXPORT_KEY` must match operator maintenance and export access. Treat the
runtime token and Boat port credential as paired with their live origin.
Preserve the stock bootstrap identity across a restore and retain the Vault
key for old generations. The reviewed operator preserves owner and export
keys across replacement and exposes no same-machine scoped-key rotation
or in-place binary upgrade. `bindings` will refuse a second key import for
that incarnation, and `install` refuses changed binary hashes. Plan a
reviewed credential-change procedure before expiry. A controlled replacement
issues a new machine-scoped key and is the supported path for new runtime
or Vault binaries, after old chain compatibility is proven.

If aborting before old-key revocation, with the original writer verified,
retain its bindings. Use `POST /_omb/pause` through the authenticated
maintenance client and keep the latest successful reply's `pauseId`.
Send it with the original `boatMachineId` and exact final `generation`
and `sha256` to `POST /_omb/activate`. Keep the bearer credential and
request file private. Use the export credential with no `Origin` header for
`/_omb/status`, exports and maintenance. After fencing, the old machine
stays offline. If the replacement has served writes, pause it and repeat
export, fencing and restore on a clean machine using its latest pin.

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
| Create or resume reply lost | Run `op status` and inspect the same machine and exact labels using the official Boat CLI in the personal wallet. A failed lookup gives no evidence that the machine is absent. Preserve the journal and reconcile with Boat before retrying the same step. A definite `no_ready_machine` refusal with matching provider state allows an explicit retry and a fresh quote. An ambiguous outcome stays blocked. |
| `inbound_closed` on file upload | For an approved retry of the same `install` or `recover`, use `--transfer-source-ipv4` with the single IPv4 address Boat sees for the control host. This temporary SCP exception requires fully enforced Boat-only inbound with an empty direct allowlist first. After interruption, rerun with the same journal and binaries. Confirm the exception is closed before restore or startup. If unrelated entries appear, retain them and reconcile the policy before proceeding. |
| SSH reports a ControlPath too long | Use a shorter private path to the same dedicated CLI home and hold file, preserving permissions and credentials. Retry the same install on the same recorded sandbox. A dedicated CLI home whose SSH socket path exceeded the 108-byte Unix socket limit caused a transfer failure that was resolved this way. |
| Boat is ready but the bookmark is waiting | Allow the cold Docker budget. Inspect the protected `/home/user/omb/runtime-state/runtime.log`, the pinned image pull and authenticated health privately. The bookmark refreshes HTML every three seconds while starting and shares a seven-minute readiness window. Check Boat and scoped-key validity before issuing any new operation. |
| App returns 503 during capture, or never thaws | Check the freeze lease and Boat state. The runtime watchdog thaws on expiry. A supervisor restart reconciles its on-disk lease. The Worker thaws the matching lease on cancellation or wake. Before sending traffic, verify that the runtime and stock power are ready. Never force a stop or manually unpause during an in-flight backup decision. |
| No alarm, missed wake or rejected stop | Compare the alarm and UTC clock with the final consent deadline, the Worker's stored state and provider wake and stop receipts. A null deadline has no scheduled workload wake. Check account limits and any paused state, then let the control loop reconcile. Keep the release hold if the unattended workload has no persisted receipt. |
| Archive too large, interrupted transfer, or restore reply lost | Keep earlier pins, ciphertext, private staging and the journal. Retry an export in the same operator directory. Retry a lost restore or publication reply with the same journal and binaries. The operator can reconcile a completed tree against the recorded staging identity and final device and inode. Keep the target offline until that readback succeeds. |
| Worker rejects a key or the port | Check the exact current bindings, expiry, scoped key rights and the issued private-port cookie. The Boat cookie alone is expected to reach the runtime and still receive 401 without the runtime credential. For a lost key-creation reply, an owner can inspect the exact key name and retire a confirmed orphan before reissuing. Never substitute an account-wide key. |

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

For a separately authorized live drill on a disposable Home, prepare
the exact config described in the acceptance README at the revision below.
Use an owner-only file and independent state with the read-only Boat key,
exact sandbox ID, project and task labels, and `boatIncarnationLabel` from
the machine's `omb-incarnation` label. Include the local hold file, owner
address, bookmark, and active owner and export credentials. The first
capacity check needs an hour of included headroom. Start with one default
bot, no routines, no external messaging or model credentials, no pending
workload alarm and a confirmed normal stop with a retained snapshot.

```sh
product/acceptance/target/release/omb-acceptance exercise \
  "$drill_config" "$drill_state" --confirm-owned-synthetic
product/acceptance/target/release/omb-acceptance recovery \
  "$replacement_config" "$drill_state" --confirm-owned-synthetic
```

Run `exercise` with empty private state and allow about 55 minutes. Two
concurrent authenticated visits must share one cold resume. The drill
checks a native once-only routine during an unattended interval, with a
persisted effect before the first post-wake app read. For each wake,
match one Boat period to the Worker's dispatch and acceptance counters.
For each shutdown, capture the exact stop ID from CLI info while the
machine is off and verify its distinct completed, unforced provider
receipt. The stop request must follow the write acknowledgement and be
at or after the last pre-dispatch observation. Stop completion must be
at or before the off observation. A period can omit the stop ID. The separate receipt and edge
counter are still required, and any stop metadata present in the period
must agree. The drill allows the billed period to close up to 250 ms before
the stop request. That tolerance applies only to billing order.

Verify the reported backup pin off-Boat. Between the two commands, fence
and replace the machine through this runbook. For `recovery`, reuse the original
checkpoint with a new protected config for the already active replacement
and its new Boat ID, incarnation and read-only key. Keep the same project,
task, and active owner and export credentials. Confirm the same bookmark,
old receipt and a distinct new write. If the recovery write reply is lost, repeat
the readback against that same replacement. An interrupted exercise needs
a fresh disposable target and empty state. `INCOMPLETE` leaves the drill
unproven. Separately test a real browser session and WebSocket traffic,
active-work sleep refusal, delayed alarms, and the recovery loss window.

**Integration checks.** Read authenticated `GET /_omb/status` before and
after cutover. Check the exact `boatMachineId` and the saved activation
receipt. For wakes, the Worker records dispatch separately from acceptance.
It records `lastResumeHttpStatus` when headers arrive and increments
`resumeAccepted` only for HTTP 202. A null status means no HTTP status
was recorded for the last dispatch or no dispatch was made. A lost
response can leave a provider start uncounted. Reconcile with Boat periods
before retrying. Keep the acceptance check and private evidence intact.

**Observed scope.** The pilot recorded native busy refusal, pairing and
owner readback, three encrypted generations with off-VM digest checks, and
a completed normal Boat stop. The corrected runtime reached authenticated
owner access 45 seconds after a CLI resume on the same sandbox ID without
a manual pull. The routine pilot used a timer inside a running VM, and
the restore used a separate directory on the same VM. The operator
installed a separate disposable Home, reached private authenticated
health after the SCP path fix, and imported Boat's scoped UUID key with
the corrected operator. Two real cold login sessions reached that Home
through Cloudflare. The initial Worker revision lacked the expected rise
in `resumeAccepted` during that exercise. Its cause and verification on
the corrected revision are still open. There is no live acceptance PASS.
Keep deployment held until the exact integrated release has independent
evidence for the shared wake, unattended routine, and recovery on a
replacement using the separately held key and verified chain.

### Source revisions used for this runbook

| Remote branch | Revision | Source |
| --- | --- | --- |
| `origin/t3/operator` | `de1d200` | `product/operator` |
| `origin/t3/home-bridge` | `6089660` | `product/home` |
| `origin/t3/edge-lifecycle` | `354eee8` | `product/edge` |
| `origin/t3/runtime` | `be947b9` | `product/runtime` |
| `origin/t3/acceptance` | `e2ce66f` | `product/acceptance` |
| `origin/main` | `4c465e3` | `product/vault` |
| `origin/docs/operational-evidence` | `666ddd8` | `docs/boat-pilot.md` |
