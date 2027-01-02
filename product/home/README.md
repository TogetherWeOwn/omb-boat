# Stock Cloud Home protocol

`omb-home` builds requests for one stock personal OpenMausBot Cloud Home
and validates the replies. The library runs on native Rust and
`wasm32-unknown-unknown`. The caller supplies HTTP transport, trusted origins,
Unix time and fresh random nonces.

The source pin and image digest are `UPSTREAM_REVISION` and
`CLOUD_HOME_IMAGE` in [src/lib.rs](src/lib.rs). Review the stock boot and
licensing prerequisites in [the compatibility notes](../../docs/compatibility.md)
before operating a Home.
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
