# Stock Cloud Home protocol

`omb-home` builds requests for one stock personal OpenMausBot Cloud Home
and validates the replies. The library runs on native Rust and
`wasm32-unknown-unknown`. The caller supplies HTTP transport, trusted origins,
Unix time and fresh random nonces. The same library drives the Linux pilot.

The source pin and image digest are `UPSTREAM_REVISION` and
`CLOUD_HOME_IMAGE` in [src/lib.rs](src/lib.rs). Review the stock boot and
licensing prerequisites in [the compatibility notes](../../docs/compatibility.md)
before operating a Home. The pilot uses the stock image under upstream's
development and test terms, without a license key, account or model.
[Upstream licensing](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/LICENSING.md)

## Readiness and browser sessions

1. Authorize the requested visit at the edge before waking the configured
   machine. Wait for HTTP 200 with exactly `{"app":"openmausbot"}` on
   `/api/health`. Use the same monotonic deadline for the wait, final body
   read and validation. Machine status describes infrastructure readiness.
2. Use `Signer::browser_pairing` with the configured owner's address. Use
   a fresh base64url nonce from a cryptographically secure random source
   and seconds since the Unix epoch for every signed request and retry.
3. Parse a browser-purpose response and redeem it server-side with
   `redeem_browser` before expiration. Send the builder's target, body and
   headers verbatim. Keep redirects and caching disabled for controller
   traffic.
4. Send the configured Home public Host to stock Caddy over the private
   origin. If you proxy the Home app, preserve its public HTTPS origin at
   the trusted proxy and overwrite forwarding headers supplied by clients.
   Stock uses the Host and forwarded scheme for its origin checks and
   Secure cookie.
5. Pass distinct Set-Cookie fields to `parse_browser_redemption`. Verify
   the returned session with `browser_session` and `parse_browser_session`.
   Confirm it is the same owner session with `same_session`. Relay the
   validated Set-Cookie header on a no-store response under the authorized
   HTTPS app origin. Use that origin for app pages, APIs and WebSocket
   upgrades. Forward Home's cookie and cookie renewals through the app
   proxy. Reserve controller paths for the edge and keep the bootstrap
   secret and pairing credential out of URLs, logs and browser code.

[Browser pairing and signing](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#pairing-the-admins-signed-request)

## Signed Home reports

`Signer::health`, `Signer::box_report`, and `Signer::diagnose` sign empty GETs
with separate fresh nonces. Send them only to the authenticated private
runtime for the current Home. The `health` module parses the version 1
response shapes from stock 0.1.227. It exposes clock and volume
measurements, isolation and self-check status, and a small set of
diagnostic counts. The diagnostic walk is for explicit on-demand use.
See the [operator health check](../operator/README.md#check-the-active-home)
for the command, output, and stock cache behavior.

## Power and sleep

Use `Signer::power` to read native activity, work and the next deadline.
A signed read hashes an empty body and includes its query in the signed
target. Use `Signer::sleep` with the same idle window for the final
negotiation. Only `SleepDecision::Consent` from the current exchange
permits the controller to proceed. Take the next deadline from this
response. It is a Unix millisecond timestamp, or an explicit null when
there is no known deadline.

A refusal or an invalid, missing or ambiguous response keeps Home
running. The controller must also confirm the backup and external alarm
under its visit and shutdown coordination before stopping the machine.
Home may cancel pending sleep on use or after two minutes. Reconcile
with a new native power read after wake. Upstream's optional wake callback
is a best-effort notice. The external alarm starts the machine.

[Native power contract](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#sleeping-homes-the-power-read-and-the-sleep-handshake)

## Run the checks

From the repository root, run the native tests, Wasm check, and Clippy
with the committed lockfile.

```sh
cargo test --workspace --locked --manifest-path product/home/Cargo.toml
cargo check --locked --target wasm32-unknown-unknown --lib --manifest-path product/home/Cargo.toml
cargo clippy --workspace --locked --all-targets --manifest-path product/home/Cargo.toml -- -D warnings
```

The protocol tests use synthetic requests and replies. The signing test
verifies each signature against the pinned canonical format using an
independently calculated body hash and a fresh OS-generated nonce.
Run the [source-only probe](../../docs/compatibility.md#reproduce-the-source-check)
against the public pin to check the cited ranges as data.

## Run the isolated pilot

Use a fresh Boat sandbox with included starts and runtime, default size,
networking enabled and inbound set to `boat-only`. Use
`project=omb-boat` and `task=4-home-pilot` labels for this experiment and
check for an existing pilot and holds before starting. Set `--no-env`
with an environment that forwards zero credentials and clones zero repos.
Leave ports unpublished. The sandbox needs Linux, Docker, the pinned image,
Rust, systemd and non-interactive sudo for a transient timer. Run the entire
pilot in that sandbox.

1. Clone the public repository inside the sandbox and check out the candidate
   commit. Pull the digest in `CLOUD_HOME_IMAGE` inside the same sandbox.
2. From the repository root, run the command below with an absent state
   directory. Allow at least 12 minutes of sandbox TTL before the run.
   The pilot generates its own machine ID and bootstrap seed, creates a new
   data volume, and binds stock Caddy to sandbox loopback. Keep the state
   directory private. Docker records the bootstrap seed in the container's
   launch configuration. Use only a disposable seed and keep container
   inspection and diagnostic logs private.

   ```sh
   cargo run --locked --manifest-path product/home/Cargo.toml --example pilot -- /home/user/new-home-pilot
   ```

3. Expect the wake guard to refuse sleep with HTTP 409, an anonymous
   session read to receive HTTP 403, and pairing, redemption and cookie
   session readback to receive HTTP 200. The fixture uses a reserved
   `.test` admin origin and switches off stock Connected Apps registration
   for the synthetic identity. That switch applies to this pilot only.
4. The example schedules a stock one-shot script that stores a string in
   its own routine state. It uses no app, shell or model and sends no
   messages. The pilot waits for native idle consent, confirms the
   matching deadline and arms a transient sandbox timer before stopping
   the Home container. The timer starts it three minutes before the due
   time so the stock script's two-minute boot guard can expire. After the
   due time the example verifies a newer boot and reads back one
   persisted quiet receipt created before the pilot's first HTTP request
   after wake.
5. If a run fails, keep its state and confirm the named synthetic container
   and timer status before retrying. Reuse the same Boat VM. Stop the
   failed synthetic container if you need to release port 8080, then choose
   a new state directory for a fresh container and volume. Never retry
   against a production Home. After the last run, set the Boat VM TTL to
   600 seconds under the host's sandbox rules.

The pilot timer runs outside the stopped container, inside the still-running
Boat VM. This exercises the stock Home after a cold container boot.
Cloudflare bookmark delivery, real browser storage, Boat VM suspend and
resume, external alarm delivery and recovery from disk loss require the
integrated checks.
