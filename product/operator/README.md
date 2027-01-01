# Install and recover one personal Home on Boat

Build `omb-operator`, `omb-runtime`, and `omb-vault` from trusted, compatible
revisions for Linux. Use the independent Worker with its durable Home namespace.
The operator runs on your control host. Install the two runtime binaries on a
dedicated new Boat with the operator.

## Prepare private operator storage

Use a persistent filesystem independent of the Boat and the Worker. Keep the
operator directory, its journal, accepted pins and archives, and a recoverable
copy of the Vault key. Store a separate protected copy of the key, away from the
archives. A recovery needs the most recent accepted pin and its full ancestry.
Restoring an older copy of operator storage can lose knowledge of a newer pin.

Use curl 8.4 or newer with its standard certificate store and the official Boat CLI. Set
`--boat` to the approved absolute path to the CLI on the control host. With the
option omitted the operator resolves `boat` from the process's trusted PATH.
The CLI needs an existing personal sign-in with access to the sandbox operations
and key list. An account owner can create and revoke scoped keys separately.
Keep paid continuation disabled and normal disk retention and snapshots
enabled. Immediately before a create or resume, the operator requires a
fresh personal quote with a zero-dollar next start, available default
capacity, and at least three included starts in each rolling window.
It requires 35 minutes of included time and 35 minutes before the current
period ends. The sandbox TTL is 30 minutes. A wallet balance can coexist
with this included capacity.

Boat documents an account setting that refuses extra starts. The CLI and
API expose no per-request no-spend reservation. With wallet mode, a
concurrent start can consume included starts after a zero-dollar quote.
Other workloads can also consume included VM time after the quote. The
operator checks headroom and reconciles ambiguous replies. It leaves
account policy and wallet settings untouched. Use an account with controlled
concurrent usage when operating under a strict no-spend requirement.
[Boat extra starts](https://docs.boat.dev/limits#extra-starts)
[Boat VM overage and wallet](https://docs.boat.dev/billing#wallet)

Create an empty directory with mode 0700. Put the configuration file alongside
the directory, with mode 0600. Set both origins to exact HTTPS origins
without a port or trailing slash. Supply your independent Worker's
`workers.dev` origin and an operator-controlled Admin origin for stock Home.

```json
{
  "publicOrigin": "https://home.example.workers.dev",
  "cloudAdminUrl": "https://admin.example.test",
  "ownerEmail": "owner@example.test"
}
```

For a new Home, optionally set `"appOrigin": "https://bookmark.example.com"`
to the reviewed custom domain on the same Worker. The value follows the
[Worker's custom bookmark rules](../edge/README.md#custom-bookmark) and must be
one exact HTTPS origin with a lowercase ASCII DNS hostname. Use an alias-capable
Worker.

The operator uses `appOrigin` for `runtime.json`'s `publicOrigin` and for
`OMB_PUBLIC_URL` in stock Home's five-key `home.env`. Stock Home uses that
origin for callbacks. Use the generated `BOOKMARK_ORIGIN` for Worker
deployments during installation, key renewal, and recovery. Worker control
requests, including pause and activation, use the operator's `publicOrigin`
as `PUBLIC_ORIGIN`. Omit `appOrigin` to use the Worker origin for stock Home.

Keep the operator journal for recovery. An existing Home can adopt an app
origin when planning a fenced replacement with `recover --app-origin`. An
opted-in journal requires an operator version that supports `appOrigin`.

The commands below assume `operator_dir`, `config_file`, `boat_cli`,
`runtime_bin`, and `vault_bin` contain absolute paths. Run them in a private
terminal. The files created by the commands include secret material.

```sh
op() { omb-operator --state-dir "$operator_dir" --boat "$boat_cli" "$@"; }

op init --config "$config_file" --vault "$vault_bin"
op install --runtime "$runtime_bin" --vault "$vault_bin"
op start
```

`init` generates the personal Home UUID and independent bootstrap, owner,
export, runtime, and Vault credentials. `install` reserves unique labels
before it creates a machine. The task label is `personal-home` so this
persistent VM stays outside issue-based build sandbox cleanup. The VM gets
no account environment secrets, open
outbound networking, Boat-only inbound access, and token-gated HTTPS on
localhost port 8787. It exchanges the token URL privately for Boat's issued
port cookie. The operator installs both binaries under
`/home/user/omb/bin`, verifies their uploaded hashes, and stages the private
configuration under `/home/user/omb`. The sandbox needs the stock runtime's
Docker prerequisites, active AppArmor with `apparmor_parser`, and the Boat
provisioning sudo commands. The trusted Vault
binary receives `cap_dac_read_search` to read stock-owned data during backup.
New installs and recoveries stage root-owned, digest-verified sandbox
profiles and a no-argument sudo helper, verify that AppArmor loads the
profile, and write `"sandbox": true` to `runtime.json`. Use a runtime
version that supports that setting.

Some Boat deployments refuse `boat files put` with `inbound_closed`.
For an approved transfer from the control host, add
`--transfer-source-ipv4 YOUR_HOST_IPV4` to `install` or `recover`. Use the
one IPv4 address that Boat sees for the control host's SSH connection. This
option opens a single-host SSH exception for SCP and checks that Boat clears
it before restore or startup. The operator preserves unrelated allowlist
entries. If the process is interrupted or closure fails, retry the same
installation to reconcile the recorded exception before proceeding.
[Boat network policy and SCP](https://docs.boat.dev/cli-reference#boat-network)

`start` allows up to seven minutes for Docker bootstrap and two more minutes
for the stock app health response through the authenticated private port.
Allow the Worker to manage normal wake, stop, and alarms once its key has
been issued.
[Stock health response](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/index.ts#L12412-L12415)

## Monitor without waking Home

Run these commands from the same private control host and Boat owner account
used for installation.

```sh
op check
op check --warn-key-days 14
op check --verify-backup --vault "$vault_bin"
```

Each check writes one version-1 JSON object. Exit 0 means `ok: true`.
Treat exit 1 as an alert and inspect `warnings` and `errors`. A busy or
unavailable journal also fails the check. The operator uses the existing
lock and never issues a wake, exec, pause, key change or pin update.

- `worker` includes reachability, `machineMatches`, pause status, backup
  generation, resume and stop counters, and the last Home and external wake
  times when available. A pause needs attention.
- `boat` shows the owner-labeled machine state and whether Boat-only inbound
  with no allow rules was verified. For a stopped or archived machine,
  `home.status` is `asleep` and the check skips the private runtime entirely.
- For an active Home, `home` includes signed health, disk free percentage,
  clock and isolation. Missing reports or missing bwrap or seccomp fail the check.
- `key` uses the scoped record matching the journaled key and machine in
  the personal Boat API key inventory. Positive fractions of a day round
  up. The default warning is `expiring_soon` at seven days or less.
  An expired or unverifiable key is an error. Follow the
  [renewal procedure](#renew-the-worker-key-on-the-same-home).
- `--verify-backup` requires the recorded Vault executable and an independent
  pin from `op export`. It downloads the entire Worker chain, including
  previously pinned generations, to an owner-only temporary directory.
  Vault decrypts, replays and verifies the tree there. The check removes
  the temporary copy and leaves the independent store unchanged. Ensure
  trusted temporary storage has room for the chain and decoded contents.
  A valid newer head reports `backup.localPin: behind` and warns
  `pin_behind`. Run a separate export to advance the pin. A changed ancestor,
  regressed or moving head, or failed verification is an error.

For a scheduled check, see the [user timer](../../docs/operations.md#schedule-a-read-only-check).

## Check the active Home

After deploying the current Home's private bindings, run `op health` from
the owner's control host. It checks the existing operator journal, the
running owner-labeled Boat, and the active Worker binding. It then uses
the saved private-port cookie and runtime credential to send separate
signed GETs for stock Home's health and isolation reports. The command
checks the binding again between reports and before displaying results.

```sh
op health
op health --diagnose
```

The second command also asks stock Home for a bounded diagnostic scan.
Use it when the basic report calls for a closer look. Each basic report
has a 10-second HTTPS budget, and the diagnostic report has 20 seconds.
Each body is capped at 128 KiB. Binding and Boat checks take additional
time. Each report request is attempted once against its original origin.

The command prints one JSON object with summary version `v: 1`. Use its
`status` field for automation. Exit zero means the summary was printed,
including when Home is offline.

```json
{
  "v": 1,
  "status": "ok",
  "health": {
    "status": "ok",
    "clock": {"errorMs": 12},
    "disk": {"totalBytes": 10737418240, "freeBytes": 6442450944}
  },
  "isolation": {
    "status": "ok",
    "box": "bwrap",
    "checks": {"passed": 5, "total": 5, "warnings": 0},
    "hardening": {"seccomp": "on", "hidepid": true}
  }
}
```

`ok` means the requested reports were read. Check the fields themselves
for skew, low disk space, isolation set to `off`, or failed self-checks.
A positive clock error means Home is behind. A null clock, disk or
self-check count means the corresponding reading is unavailable. A clock
with a null `errorMs` has no trusted measurement. With `--diagnose`, a
successful response also includes available memory and aggregate disk-walk
counts, plus whether stock marked the scan incomplete or reused a recent
result. `partial` means some requested data was unavailable or stock
marked the diagnostic scan incomplete.

When isolation is off, check `isolation.reason`. For example,
`userns-refused` means the stock Home could not start its sandbox with
unprivileged user namespaces. A new or unrecognized reason becomes
`unknown`. The output never includes free-form provider or process messages.

`checks.warnings` counts failures that the
[pinned upstream policy](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/shared/bot-sandbox.ts#L30-L40)
treats as warnings. A null count means Home supplied too little or
inconsistent information to classify every failure. Compare `passed` and
`total` even if the request succeeded. Investigate every failed check
before changing process isolation or routing work to Home.

The command opens the existing operator lock read-only and buffers replies
in memory. Home report traffic goes directly to the private runtime. The
Worker receives only its existing protected binding status read. Stock
Home 0.1.227 can write its local storage-history cache while answering
health or diagnose, and a skewed signed request can trigger its clock
check.

The summary contains only fixed statuses, measurement fields and counts.
Disallowed fields such as identifiers, URLs, paths, credentials, names,
and event records stay out of both success and error output. The binding
checks can detect a change during a read and discard its result. An
external lifecycle operation can still begin while a request is in
flight.

See the [operations troubleshooting table](../../docs/operations.md#troubleshoot-a-failed-step)
for unavailable or partial results.

## Export Worker bindings privately

```sh
op bindings --approved-private-deployment
```

Read `key-request.json` in the operator directory. Use its name, sandbox ID,
actions, and expiry when you create the key. Run the following in a personal
Boat owner session. Set `key_name`, `machine_id`, and `key_actions` from the
protected request. Save the response directly to a new owner-only file.

```sh
(
	umask 077
	set -C
	"$boat_cli" --org personal api-key create "$key_name" \
		--sandbox "$machine_id" --actions "$key_actions" --ttl 30d --json \
		> "$issued_key_file"
)
op bindings --approved-private-deployment --key-file "$issued_key_file"
```

If the operator CLI itself has a Boat owner sign-in, you can pass `--issue-key`
in place of `--key-file`. When a creation reply is lost, inspect the exact
key name with the owner. Revoke a confirmed orphan before issuing another key
with that name. Import the new protected response. An account without permission
to create the key can use the import procedure once the owner issues it.

Keep the owner-created response protected until import and the live readback
are complete. Import compares the key ID, metadata, scope and actions with
Boat's live key list. It accepts both the scoped key UUID and legacy key ID
format. It then uses the supplied secret to read the assigned machine and
confirms the key cannot list account credentials. The
binding file `bindings-<incarnation>.json` has mode 0600. Supply it only to
the approved private Worker deployment. Keep the owner session and any
account-wide credential on the control host. Track the scoped key's 30-day
expiry before relying on unattended wake.

## Renew the Worker key on the same Home

Schedule renewal before expiry so the previous key stays available for rollback.
Renewal also works after the previous key expires. The Home can be running or
asleep. Keep the same Worker, durable namespace, hostname, sandbox, and Home
configuration. Use one operator and finish each owner CLI command and deployment
before starting another renewal or invoking fencing.
Use the official CLI's personal owner login for renewal and subsequent fencing.
The operator confirms inventory visibility by matching the journaled Worker's
exact key ID, name and scope on this sandbox. An expired current key can still
appear in that inventory. If the current key is missing, a validated live
candidate for the same sandbox can establish visibility. Boat CLI JSON can
contain just `apiKeys`. A restricted key can receive an empty inventory.

1. Run `op renew-key prepare`. Read the owner-only `renewal-request.json`.
   It contains a unique key name, the current sandbox ID, the existing set of
   actions, the 30-day TTL, and the candidate bindings filename. Repeating
   `prepare` returns the same request while it is pending.
2. With the official Boat CLI signed in as the personal owner, clear any
   `BOAT_API_KEY`, `BOAT_API_URL`, and `BOAT_ORG` overrides. Check the exact
   requested name with `boat --org personal --no-update api-key list --json`.
   Check that the list also contains the known key for this sandbox. Issue the
   key once using the protected create command above, with the renewal request's
   name, sandbox ID, actions, and a fresh `issued_key_file`. If creation's outcome is
   ambiguous, settle it with Boat before continuing. When a key exists but its
   one-time secret was lost, run `op renew-key abort` to retire the exact
   undeployed candidate, then prepare a fresh request.
3. Run `op renew-key stage --key-file "$issued_key_file"`. The operator verifies
   the exact sandbox, actions, expiry, and live key access. It saves the new
   bindings in the separate file named by `bindingsFile`. Keep the old bindings
   and the protected create response available through deployment and
   retirement. If staging is interrupted, repeat it with the same response.
4. Through the approved private deployment flow, deploy the candidate bindings
   to the same Worker and namespace. Verify in the deployment system that the
   exact revision populated from the candidate file serves all bookmark traffic
   and handles alarms and cron. Test the private bookmark and normal Home
   readiness. A Worker status response alone only identifies its sandbox. If
   the deploy result is ambiguous, reconcile the active revision before
   confirming deployment.
5. Set `candidate_key_id` to `apiKey.id` in the protected create response. Run
   `op renew-key commit --deployed-key-id "$candidate_key_id"`. This confirms
   deployment of that exact candidate. The operator checks the persisted
   candidate bindings, the key's live access, and the authenticated Worker's
   active sandbox. It then records the confirmation before retiring the old
   key. Retry the same commit after an interruption. Once the journal records
   the confirmation, a retry recreates a missing candidate bindings file from
   the recorded key after checking live key access and the Worker's sandbox.
   If the owner needs to revoke separately, use the exact ID in
   `key-retirement.json` with the personal Boat owner CLI, then rerun the
   commit. The operator checks the old key against the inventory and verifies
   Boat rejects its secret. After success, use the new
   bindings file for later deployments.

Before confirming a deployment, you can abort. If the candidate might be
serving, restore the previous bindings through the private deployment flow and
verify the active revision and bookmark first. Then run
`op renew-key abort --current-deployment-confirmed`. The flag also applies when
you have verified a staged candidate was never deployed. For an unstaged key
that Boat lists, use `op renew-key abort` to retire the exact ID. An unresolved
create keeps the renewal pending even when the candidate is absent from inventory.
If the owner independently confirms that creation was never attempted, run
`op renew-key abort --confirm-create-never-attempted NAME` with the exact name
from `renewal-request.json`. This also works while fencing is blocked on that
request. If the old key has expired and the candidate is serving, finish the
renewal. Once the journal records the commit, retry retirement or use normal
fencing. A completed rotation requires the current key for a compatible Worker
code rollback. Use the upgraded operator with a journal that has begun renewal.
After canceling a recorded Home pause, reconcile the rollback before starting
or resuming renewal.
[Boat scoped key creation and listing](https://docs.boat.dev/api-keys/create-and-list)

## Export and verify backups

```sh
op export --vault "$vault_bin"
```

The operator downloads ciphertext from the Worker's authenticated export
routes. It checks the returned head receipt, verifies the full ancestry and
materialized contents with local Vault, and syncs verified artifacts before
publishing the new local pin. Repeat before a planned replacement and on a
schedule appropriate for your recovery window. Confirm that independent
storage has enough room for both the accepted chain and the next export.
Each download is limited to 1 GiB. Generations already pinned stay available
for verification. An accepted pin can only protect writes captured by that
generation.

## Upgrade the stock Home image

Use a reviewed, backwards-compatible stock release on an awake, idle Home.
The runtime must support pinned image configuration and be running that
version of the supervisor. On older installations, complete the
[same-Boat runtime switch](#confirm-a-runtime-switch-on-the-same-boat)
and reconcile the pause first. Keep other operators and writers idle.
Check remaining Boat time and independent storage. A committed Worker
generation is required before planned maintenance.

Set `image_ref` to `ghcr.io/milind-soni/openmausbot-cloud-home` followed
by `:TAG` or `@sha256:` and 64 lowercase hex digits. Prefer the approved
digest. A tag selects whatever it resolves to during the confirmed pull.

```sh
op upgrade-image --image "$image_ref" --vault "$vault_bin"
op upgrade-image --image "$image_ref" --vault "$vault_bin" --confirm-upgrade
op check --verify-backup --vault "$vault_bin"
```

The first command validates the reference and prints a plan with no external
calls. With confirmation the operator checks the active binding, fences,
network, key, binaries and Home. It verifies the current export, confirms
the rollback image is cached, pulls the candidate while Home runs and
inspects its immutable digest. An already-current image skips the switch.

After pause, the operator exports and verifies the Worker's final pin.
It requests signed sleep consent, prepares a fresh encrypted generation,
downloads it off Boat, thaws Home and verifies the chain with Vault.
The independent copy and its `receipt.json` live under
`pre-upgrade/<generation>-<uuid>/` in the operator directory. Keep it
private. Only the Worker's committed head authorizes reactivation. Never
promote the maintenance copy into Worker pins. Files on R2 require their
own backup.

The supervisor saves `runtime.json.pre-upgrade`, drains admission and exits.
The runtime validates the managed container before stopping and removing
it by ID. It changes only `image` in the private configuration. Startup
reuses the existing data bind, ports, Files and sandbox settings and runs
the applicable host checks. The operator checks app readiness, the running
image, Files when enabled, and signed health and isolation on the same
boot. Sandboxed Home requires bwrap and seccomp. It records the digest,
activates with the exact pause and Worker pin, and reconciles the receipt.

A failed switch or failed verification triggers rollback while the original
pause and target still match. The operator restores the old configuration,
starts and verifies the prior image, then reactivates the Worker. It exits
1 even after a verified rollback. Check `stage`, `rollback`, `paused`,
`machineMatches` and `pauseMatches`. A null pause status is unknown.
Reverting the image retains the live data tree, including any migrations.
Choose a release that allows the previous version to read that tree.

If interrupted or unconfirmed, keep traffic out, preserve the journal,
both configs and backups, and reconcile the actual image, supervisor,
lease, Worker pause and activation receipt before further changes. A
failed capture, changed binding or unverified rollback can leave the
Worker paused. Never refresh a pause to override an ambiguous activation.
Use the [same-machine reconciliation procedure](../../docs/operations.md#cancel-a-planned-pause-or-roll-back-code)
only after independently verifying readiness and the exact pin.

## Confirm a runtime switch on the same Boat

`op confirm-runtime` records a separately approved and independently
reviewed runtime switch, including a rollback, on an existing Home. Use
one operator for the maintenance window. Keep the original Boat, Worker
bindings, durable namespace, Home data and identity, and installed Vault
executable.

The Worker must report its current `pauseId` in authenticated
`GET /_omb/status` for the confirmed pause on the bound machine. Use a
Worker revision that provides this field and check it before staging a
binary. The operator requires the live ID to match the journaled pause
both before and after the Boat readback.

1. Retain trusted local copies of the previous and reviewed replacement
   runtime binaries and the unchanged Vault binary. Use the official
   Boat CLI in the personal owner context. Finish any pending operations
   for that machine.
2. Record the approved pause with `op pause`. If starting fresh after a
   completed activation, use the deliberate `op pause --refresh`.
   Run `op export --vault "$vault_bin"` while paused and keep the verified
   nonzero pin and archives on independent storage. The pin covers writes
   captured in that generation. Drain existing sessions and coordinate
   any remaining writers before switching files.
3. During the approved manual maintenance, stage the replacement as the
   executable at `/home/user/omb/bin/omb-runtime`. Update
   `/home/user/omb/binaries.sha256` to the canonical two-line
   `sha256sum` format with the runtime first and the unchanged Vault
   second. Use their installed absolute paths, two spaces after each
   digest, and a newline after each entry. Finish the file changes and
   close any separately approved transfer before verification. Keep the
   files and pause stable until the command returns.
4. From the control host, confirm the switch while the same Boat is running
   and the same Worker pause is still current.

   ```sh
   op confirm-runtime --previous "$previous_runtime_bin" \
     --runtime "$next_runtime_bin" --vault "$vault_bin" --confirm-switch
   ```

   The command re-verifies the backup pin, reads the installed files and
   checksum manifest through Boat, and records the verified switch in the
   private operator journal. Supervisor lifecycle, readiness and checking
   the original peer identity are manual steps in the approved maintenance.
   Verify readiness and identity before resuming the Worker with the
   same-machine activation and reconciliation procedure below.
5. If confirmation is interrupted, keep the same files and pause in
   place and repeat the exact command. An already recorded switch still
   requires current evidence. If any evidence changed, reconcile the
   actual state before proceeding. Keep the upgraded operator for retry.
   To roll back a recorded switch under an approved pause, restore the
   prior executable and its manifest manually, then run the same command
   with the two runtime arguments reversed. If the forward switch never
   reached the journal, restore the executable and manifest that still
   match the journal. Keep the journal intact throughout.

## Enable the container sandbox on an existing Boat

Use the [same-Boat runtime switch](#confirm-a-runtime-switch-on-the-same-boat)
with the approved Worker pause, independent backup pin and reviewed runtime.
Finish any active runtime freeze or thaw lease and drain Home writers before
taking the container down. This is a maintenance operation on one dedicated
Boat. The new operator's `install` is idempotent on an installed deployment.

1. Stage the four files from [the runtime sandbox directory](../runtime/sandbox)
   in a root-owned mode-0700 directory on the Boat using the approved transfer
   procedure. Verify this copy against the reviewed checkout. Check the two
   [profile digests](../runtime/sandbox/README.md) and compare the helper and
   sudoers bytes to the reviewed versions. Close the transfer exception.
2. On the Boat, from that root-owned staging directory, provision the host.
   The sudoers entry is for the standard Boat account `user`.

   ```sh
   sudo -n install -d -m 755 -o root -g root /etc/mausbot /usr/local/libexec
   sudo -n install -m 644 -o root -g root omb-home-narrow.apparmor /etc/apparmor.d/omb-home-narrow
   sudo -n install -m 644 -o root -g root seccomp-omb-home.json /etc/mausbot/seccomp-omb-home.json
   sudo -n install -m 755 -o root -g root omb-sandbox-check /usr/local/libexec/omb-sandbox-check
   sudo -n /usr/sbin/visudo -cf omb-sandbox-sudoers
   sudo -n install -m 440 -o root -g root omb-sandbox-sudoers /etc/sudoers.d/omb-sandbox
   sudo -n /usr/local/libexec/omb-sandbox-check
   ```

3. Stop the identified `omb-runtime` supervisor and confirm it has exited.
   Inspect `omb-boat-runtime-home`, confirm the managed label and the expected
   `/data` bind source, then stop and remove only that container.

   ```sh
   docker stop --time 60 omb-boat-runtime-home
   docker rm omb-boat-runtime-home
   ```

   Keep the host data directory, runtime state, Files configuration and
   cache, `home.env`, and Vault inputs. Save an owner-only rollback copy of
   `runtime.json` outside the data directory. Publish a mode-0600 replacement
   `runtime.json` with `"sandbox": true` and the existing settings. Stage
   and verify the runtime and binary
   manifest as in the same-Boat switch procedure.
4. Run `/home/user/omb/bin/omb-runtime start`. It recreates the container
   with the same `/data` bind. Check stock readiness and Home identity.
   Confirm the runtime switch, then reconcile and resume the Worker using
   the same-machine procedure. Run the
   [live checks](../../docs/operations.md#verify-the-container-sandbox-on-boat).
5. To roll back, keep or re-establish the Worker pause and verified pin.
   Stop the supervisor and stop and remove the sandboxed container. Restore
   the previous config, runtime and manifest, then start and verify Home
   on the same host data before resuming the Worker. Reconcile the runtime
   switch receipt using the rollback procedure above.

## Recover after disk loss or retire the primary

1. Run `op pause`. If the Worker reports HTTP 409, let in-flight control
   drain and repeat. A successful response records the Worker-issued pause ID
   in the private operator journal. Keep the same Worker and its durable namespace.
2. Run `op export --vault "$vault_bin"` against the paused Worker. The local
   head must match its final committed generation and SHA-256 digest.
3. Run `op fence --vault "$vault_bin"`. The operator confirms pause,
   verifies the final pin, retires the exact old scoped key and any outstanding
   renewal candidate, and requests a normal Boat stop when the machine is still
   running. Re-run after Boat reports a terminal stop and an available snapshot.
   A pending, failed, or forced stop does not confirm the fence. Honor holds
   and keep other control clients idle. The operator journals a stop request
   before sending it. If the reply is ambiguous, verify the exact sandbox in
   Boat and wait for its stop status. The operator can send another retained
   stop after Boat shows a different stop ID with a failed or superseded
   status and the sandbox is running. If Boat confirms the journaled request
   was never accepted, the owner can verify retention and holds, request a
   normal stop for that exact sandbox through the Boat CLI, then retry `fence`.
4. If the owner session must perform key revocation, read
   `key-retirement.json`. Revoke the exact key shown there with
   `boat --org personal --no-update api-key revoke ID` in the personal owner
   session. Repeat `fence`. Keep other owner key commands idle during fencing.
   The operator checks the key inventory before revoking the last known key
   and requires Boat to reject each retired secret it recorded. When the last
   key disappears after an interrupted revoke, the operator requires an
   authentication rejection. An empty inventory or an expiry response alone
   leaves retirement unresolved. A candidate whose secret was lost requires
   a successful revoke response for the exact ID. Keep the retirement record
   if that response is unavailable. The operator can retry that exact ID
   while it can verify a known key for this sandbox.
   [Boat key revocation](https://docs.boat.dev/api-keys/store-rotate-revoke#revoke-a-key)
   For an interrupted fence from an older operator with no renewal pending,
   the operator matches the saved retirement record against the owner's exact
   key usage readback and checks that Boat rejects the recorded secret. It can
   then request a retained stop if the old writer is still running and Boat
   shows no unresolved stop. It reuses existing proof when a retained stop has
   already completed.
   [Boat key usage](https://docs.boat.dev/api/reference/account/get-api-key-usage)
5. If Boat confirms permanent writer loss, place its evidence reference in
   an owner-only JSON file with `machineId`, `providerReference`, and
   `writerPermanentlyUnavailable: true`. Pass `--loss-proof FILE` to
   `fence`. A timeout, temporary error, or omitted sandbox from a lookup
   cannot establish permanent loss on its own. A running or starting old
   machine contradicts the loss claim.
6. Run `op recover --runtime "$runtime_bin" --vault "$vault_bin"`.
   Recovery verifies the pin off-Boat, copies its ciphertext ancestry to
   the replacement, and verifies the root-owned staging executable against
   the trusted binary digest. Vault restores with numeric UID and GID
   preservation inside root-only staging. GNU `mv --no-copy --no-clobber`
   publishes the verified directory on the same filesystem. The operator
   checks the published device and inode before permitting startup.
   The original Home UUID and bootstrap secret remain bound to the restored
   data. The replacement gets a new VM, private port and runtime token.

   To adopt an app origin for an existing Home, add `--app-origin "$app_origin"`
   to the first recovery invocation that plans its replacement. Use the
   reviewed custom origin on the same Worker. The operator records the
   origin with the replacement after verifying the fence and pin. Retries
   can omit the flag or repeat the recorded origin. For deployment and
   rollback, follow the [custom bookmark runbook](../../docs/operations.md#add-a-custom-bookmark).

7. Run `op start` and export replacement bindings using a new scoped key.
   Deploy them through the approved private flow to the same paused Worker.
   Then run `op activate --vault "$vault_bin"`. The Worker must confirm
   the recorded pause ID, exact pinned generation and digest, and deployed
   replacement machine ID before accepting traffic and alarms. Verify the private bookmark and the
   Worker's resumed wake schedule under the deployment approval.

If you cancel maintenance before starting `op fence`, activate the original
bindings through the Worker's authenticated maintenance endpoint with the
original Boat ID, latest acknowledged pause ID, and final verified pin.
Keep those values and the bearer credential in a protected request file. Run
`op pause --reconcile`. This reads the authenticated Worker's activation receipt
for the exact recorded pause and sandbox, and records the successful rollback
locally. Repeat the command if reconciliation is interrupted. The journal
requires the upgraded operator after reconciliation. After fencing, leave the
old VM offline. For a control code regression, restore the previous compatible
Worker revision with the **current** machine bindings and durable state. If the replacement has
served new writes, pause it and repeat export, verification, and fencing
before restoring to another clean machine. The old VM's disk may be stale.

## Reconcile a failed step

Run `op status` for the local phase. Create and resume can succeed before a
reply arrives. Re-run the same command after Boat reports the actual outcome.
The operator reconciles exact labels and owner identity. It blocks a second
request when the first outcome remains unresolved or the labels match multiple
machines. When Boat returns a definite fail-fast `no_ready_machine` refusal
and the sandbox lookup agrees, a later explicit invocation can try again with
a fresh capacity quote. Preserve the journal and use Boat's provider records
for unresolved outcomes. [Boat fail-fast results](https://docs.boat.dev/machines/fail-fast)

A failed backup transfer leaves the prior pin in place. Retry the export with
the same operator directory. The operator records the protected staging
directory identity before dispatching restore. If Vault commits the verified
tree and its reply is lost, the operator can reconcile that tree in the same
staging directory. Startup stays blocked while the staging readback is
unresolved. A lost publication reply can be reconciled by matching the final
directory's device and inode. Keep every accepted archive and pin. Root-only
staging retains its encrypted inputs and protected key.

If a pause reply is lost and the Worker still reports paused, repeat
`op pause` to obtain a fresh pause ID. If it reports active, the operator
leaves the Worker active. Use `op pause --refresh` only when deliberately
starting new maintenance. Journals that predate pause IDs require a new
pause before recovery or activation. If a legacy activation is already
recorded, use the deliberate refresh command.

If the activation reply is lost, rerun `op activate` with the same operator
directory. The operator reads the authenticated Worker's stored
`lastActivation` receipt. It confirms activation when the Worker is active
and the receipt matches the journaled Boat ID, pause ID, generation and
digest. The Worker's current backup generation may have advanced. The
readback confirms the saved activation without sending an older write.

If the Worker still reports paused and the activation is pending, the
operator submits the same request. The Worker refuses it if a newer pause
or backup generation has superseded it. An active Worker with a missing or
different receipt leaves activation unresolved. A deliberate refresh begins
a new maintenance pause. If the backup head advanced, a separate maintenance
activation requires the current binding, acknowledged pause ID and current
verified pin.

## Run the synthetic checks

```sh
cargo fmt --manifest-path product/operator/Cargo.toml --all -- --check
cargo clippy --locked --manifest-path product/operator/Cargo.toml --all-targets -- -D warnings
cargo test --locked --workspace --manifest-path product/operator/Cargo.toml
```

The process tests use fake Boat, curl, and Vault commands on Linux with
Python 3. They exercise interrupted creation, holds, admission refusal,
scoped key import, pin verification, runtime-switch readback and replay,
writer fencing, clean restore, and cutover.
Live provider access, scoped owner credentials, and deployment approval are
prerequisites for an integration run.
