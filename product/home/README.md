# Stock Cloud Home protocol (`omb-home`)

Pure Rust library (native and `wasm32-unknown-unknown`) that builds canonical signed requests for stock OpenMausBot Cloud Home (`UPSTREAM_REVISION` / `CLOUD_HOME_IMAGE` in [src/lib.rs](src/lib.rs)) and strictly parses replies. See [compatibility notes](../../docs/compatibility.md).

## Surfaces

- **Readiness & browser sessions**: `readiness`/`parse_readiness` (`GET /api/health`), `Signer::browser_pairing`, `redeem_browser`, `browser_session`, and `SessionCookie` parsing/verification.
- **Signed reports**: `Signer::health`, `Signer::box_report`, and `Signer::diagnose` (`v: 1` parsers in `health`). See [operator health check](../operator/README.md#check-the-active-home).
- **Power & sleep**: `Signer::power` (`GET /api/cloud/power`) and `Signer::sleep` (`POST /api/cloud/power/sleep`). Only `SleepDecision::Consent` permits the controller to proceed with backup, alarm confirmation, and stop.

## Checks

```sh
cargo test --workspace --locked --manifest-path product/home/Cargo.toml
cargo check --locked --target wasm32-unknown-unknown --lib --manifest-path product/home/Cargo.toml
cargo clippy --workspace --locked --all-targets --manifest-path product/home/Cargo.toml -- -D warnings
```
