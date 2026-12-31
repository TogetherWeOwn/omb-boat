# Private Home bookmark

This first stage wakes one preconfigured small or default Boat sandbox.
It has no provisioning route. Use disposable fixtures only. Do not deploy
this stage. Signed Home sessions and consent, backup and sleep still need
the Home protocol crate. Until then, the alarm keeps checking a running VM
and can keep extending its TTL.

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
| EXPORT_KEY | Separate administrator key for read-only evidence |

Generate each personal, administrator and supervisor key from 32 random bytes, encoded as
unpadded base64url. Authenticate at the root with a form POST. The signed
host-only cookie lasts seven days. Rotate OWNER_KEY to invalidate it.
The private supervisor must strip the port cookie and runtime header,
restore the public Host and Origin, and protect all upstream paths.
Expose only its loopback listener through Boat private hosting. Never
publish the port token in a link.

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
an available concurrent slot and start in every window, a zero next start
charge, and enough included time for the 15-minute TTL plus one minute.
The Worker refuses starts and renewals if Boat reports keepGoing.enabled.
Use only a personal sandbox billed to that same wallet. The API does
not reserve capacity against other users of a shared account. Disable
paid starts and overage at the account before live use.

A lost resume reply leaves the archive timestamp in durable storage.
Repeated visits inspect the sandbox. The next attempt needs a definite rejection or two matching archived
observations at least five seconds apart after 90 seconds of uncertainty.
That delay covers a crash before dispatch. Boat has no resume idempotency
key, so a provider that hides a pending resume past this window can still
receive a second request. There is no automatic replacement.

Read `GET /_omb/status` using `Authorization: Bearer EXPORT_KEY` without
an Origin header to compare resume dispatches and accepted replies.
This reads only the object's stored counters. A crash or transport failure
can separate a dispatch from a provider receipt. Check Boat independently
before inferring how many starts it billed.

A running machine needs a valid stock health response. A failed check
allows only the fixed supervisor start command, at most once per minute.
An HTML visit refreshes every three seconds while starting. Other requests
receive 503 and Retry-After. The readiness window is 90 seconds across
visits. Failed checks show a retry link. A confirmed ready result can
serve concurrent requests for ten seconds. An alarm checks the TTL every
minute. A five-minute cron reconciles a missed alarm. The Worker requests
only an extension within included time and verifies the new expiry. It
cannot prevent provider auto-stop if quota or connectivity runs out.

For rollback, disable the public entry point and cron, preserve the
namespace, and reconcile the VM and alarm before reverting the code.
Disabling HTTP alone leaves Durable Object alarms active.
