# OpenMausBot on Boat

Open one private Cloudflare bookmark to reach a personal OpenMausBot Home.
The Worker authenticates the owner and wakes the same networked Boat machine
when it is asleep. Stock Home decides when work is due and whether it is
safe to sleep. The controller confirms an external alarm and an encrypted
backup before requesting a normal stop.

Start with the [installation and operations guide](docs/operations.md).
It covers prerequisites, the first deployment, credential renewal, monitoring,
[recovery](docs/operations.md#restore-service-after-machine-loss-or-a-planned-replacement)
and [rollback](docs/operations.md#cancel-a-planned-pause-or-roll-back-code).
Use a new Home with its own keys and storage. The [compatibility notes](docs/compatibility.md)
explain the pinned image and which features need separate service accounts.

## Integrated pilot status

The [live acceptance record](docs/live-acceptance.md) traces a single cold
resume for two clients, a scheduled run without a visitor, and a clean
replacement that recovered the run receipt at the same bookmark. Two
browser tabs received WebSocket frames. Home refused sleep during activity.
The [live rotation](docs/live-acceptance.md#live-renewal-and-release-candidate)
kept the same bookmark, machine and backup history. The owner could sign
in both before and after the operator retired the previous Boat key.
The [initial pilot](docs/boat-pilot.md), [handoff](docs/t3-handoff.md) and
[decision log](docs/progress.tsv) preserve earlier results. Check the exact
revision, CI and independent release evidence before using a new build.

**Recovery is limited to the last verified backup.** Changes made while
Home is active can be lost if the machine disappears. Check for effects
that may have already happened before replaying a routine. Keep an
independent copy of the operator state, keys and verified backup chain.

## Components

| Component | Responsibility |
| --- | --- |
| [Worker](product/edge/README.md) | Rust/Wasm access control, serialized wake and sleep, alarms, encrypted generation storage and proxying |
| [Home adapter](product/home/README.md) | Stock pairing, signed power reports and sleep consent |
| [Runtime](product/runtime/README.md) | Private supervisor and pinned, unmodified upstream image on Boat |
| [Vault](product/vault/README.md) | Consistent encrypted backup, verification and isolated restore |
| [Operator](product/operator/README.md) | Installation, key rotation, export, fencing, recovery and activation |
| [Acceptance suite](product/acceptance/README.md) | Disposable live checks with independent provider receipts |

## Expected behavior

| Event | Expected behavior |
| --- | --- |
| Two visits arrive while the machine is off | One resume serves both visits at the same address. |
| A routine changes before sleep | The alarm follows the latest accepted native deadline. |
| Work begins after an idle report | A refused sleep request keeps the machine running. |
| A visit arrives during shutdown | Cancel the stop if possible. Otherwise wake once and serve the visitor. |
| A backup fails or the alarm cannot be confirmed | Keep the machine awake. |
| The machine disappears | Restore onto a clean replacement and report the last recovered write. |

## Public repository boundary

Keep this repo limited to controller code, synthetic examples, and reproducible checks. Keep configuration from real homes, messages, credentials, backups, and private addresses outside Git and CI logs. This project provides no commercial hosting.

## Run the checks

From the repository root, run `scripts/test-check-probes` to exercise the CI script with two disposable offline Rust crates.

Run `scripts/check-probes` to test the experiments. Each entry under `probes/` must be a separate crate directory with its own committed `Cargo.toml` and `Cargo.lock`. Each probe must be a package at its own workspace root. The checker uses jq to inspect Cargo metadata and tests every workspace member, including the root package regardless of workspace defaults. CI lists the directories it tests and fails if any test fails.

### Product checks

Put each Rust product crate under `product/<name>/`. Commit a `Cargo.toml` that
declares the root package and a `Cargo.lock` owned by that workspace. The
Cloudflare Worker crate goes in `product/edge/`.

The **Rust product** workflow runs on pull requests and pushes to main. It
lists each crate, checks formatting, runs locked workspace tests, and runs
Clippy on all native targets with warnings treated as errors. It also builds
the edge workspace for `wasm32-unknown-unknown`.
The workflow uses Node 24 and the matching wasm-bindgen CLI to build the
Worker module and run the edge tests on workerd. Run `scripts/check-edge-runtime`
to run the same suite locally with those tools installed.

To run the same checks, install Git, jq, and the Rust components below. The
first script uses temporary offline crates and covers empty discovery, invalid
files, and Rust check failures.

```sh
rustup component add rustfmt clippy
rustup target add wasm32-unknown-unknown
scripts/test-check-product
scripts/check-product
```

Run the [independent review procedure](docs/ci-review.md) after the checks.
The probe crates preserve the early experiments. They run separately from
the product and never need a live account.
