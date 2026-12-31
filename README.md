# OpenMausBot on Boat

This personal experiment asks whether one bookmark can wake an unmodified OpenMausBot home on Boat. A scheduled routine should run even if nobody opens the page.

The [handoff](docs/t3-handoff.md) records the first pilot and the remaining work. The
[decision log](docs/progress.tsv) tracks milestones, review evidence, and blockers.
Use disposable data for the pilot.

## Integrated pilot status

The Rust [Worker](product/edge/README.md), [Home adapter](product/home/README.md),
[private runtime](product/runtime/README.md), [backup and restore tools](product/vault/README.md),
[operator CLI](product/operator/README.md), and [acceptance suite](product/acceptance/README.md)
are on main.

On December 31, 2026, the pilot completed a normal stop at **05:08:52 UTC**.
The generation 1 export verified in external storage, and an isolated restore
recovered **345 files**. A cold visit received HTTP 202 at **05:19:01.980 UTC**.
Two sessions opened. The earlier exercise detected the starter before
attempting any routine write.

An isolated Chrome session submitted the owner form with an opaque origin
under the page's referrer policy and received HTTP 403. With the owner form
policy changed to same-origin, the same browser returned HTTP 303 on sign-in.
Two tabs loaded the app, reused the secure cookies and stock owner session,
read both APIs, and each received a WebSocket frame. See the [browser fix](https://github.com/TogetherWeOwn/omb-boat/pull/22).

At **05:39:56.778 UTC**, the pilot received HTTP 200 on resume, but the
Worker missed the acknowledgement count. The runner verified that it stopped
before creating a routine. [PR #23](https://github.com/TogetherWeOwn/omb-boat/pull/23)
fixed the count by confirming the same ready machine and live expiry on a fresh
read and recording the confirmation once. At **05:53:49.637 UTC**, two cold
clients recorded one confirmed resume period with HTTP 200 and opened two sessions.

From **06:04:40.270 to 06:04:48.013 UTC**, the pilot completed a normal stop.
It committed generation 4 with a **108,212-byte** incremental archive. An
isolated restore of the external backup recovered **349 files**. The routine
was still pending, with an alarm set for **06:14:53.817 UTC**, exactly seven
minutes before the routine was due.

[PR #24](https://github.com/TogetherWeOwn/omb-boat/pull/24) added in-place
renewal of scoped Worker keys to the operator CLI.

The [Boat pilot report](docs/boat-pilot.md) records the stock scheduler and
fresh-machine recovery exercise. An unattended scheduled wake and recovery
on a replacement machine still need live proof. The pilot remains on hold.
Follow the [release verification and private handoff](docs/t3-handoff.md#release-and-prove-it).

## Language

Use Rust for the controller, Boat client, wake scheduling, backup and restore tools, and the experiments that test them. Target Rust compiled to WebAssembly for the Cloudflare Worker. Keep any required JavaScript bindings small and explain why they are needed. Keep OpenMausBot on its original upstream release.

Each experiment owns a separate Cargo crate under `probes/`. Run its tests with `cargo test --workspace --locked --manifest-path probes/<name>/Cargo.toml`.

## First experiment

Can a stock Cloud Home boot, pair, and report its power state to an independent controller? Start with the [upstream boot contract](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/docs/cloud-pro.md#boot-contract) and the [native power report](https://github.com/milind-soni/OpenMausBot/blob/4e0eaa556301a05f2711eba6f79ff804c23f114c/server/cloud-power.ts#L17-L29). Record any required hosted service or license before attempting integration. Leave upstream code and access controls intact.

OpenMausBot decides when it can sleep. The controller handles machine state, alarms, and recovery. The controller never infers idleness from a quiet browser or reconstructs the routine schedule.

## What the pilot must prove

| Event | Expected behavior |
| --- | --- |
| Two visits arrive while the machine is off | One resume serves both visits at the same address. |
| A routine changes before sleep | The alarm follows the latest accepted native deadline. |
| Work begins after an idle report | A refused sleep request keeps the machine running. |
| A visit arrives during shutdown | Cancel the stop if possible. Otherwise wake once and serve the visitor. |
| A backup fails or the alarm cannot be confirmed | Keep the machine awake. |
| The machine disappears | Restore onto a clean replacement and report the last recovered write. |

A verified backup before a planned stop cannot protect later writes from sudden disk loss. Measure that gap before considering real data.

## Public repository boundary

Keep this repo limited to controller code, synthetic examples, and reproducible checks. Keep configuration from real homes, messages, credentials, backups, and private addresses outside Git and CI logs. This experiment provides no commercial hosting.

## Run the checks

From the repository root, run `scripts/test-check-probes` to exercise the CI script with two disposable offline Rust crates. This check also runs before the first experiment lands.

Run `scripts/check-probes` to test the experiments. Each entry under `probes/` must be a separate crate directory with its own committed `Cargo.toml` and `Cargo.lock`. Each probe must be a package at its own workspace root. The checker uses jq to inspect Cargo metadata and tests every workspace member, including the root package regardless of workspace defaults. CI lists the directories it tests and fails if any test fails.

### Product checks

Put each Rust product crate under `product/<name>/`. Commit a `Cargo.toml` that
declares the root package and a `Cargo.lock` owned by that workspace. The
Cloudflare Worker crate goes in `product/edge/`.

The **Rust product** workflow runs on pull requests and pushes to main. It
lists each crate, checks formatting, runs locked workspace tests, and runs
Clippy on all native targets with warnings treated as errors. It also builds
the edge workspace for `wasm32-unknown-unknown` when the edge crate exists.
The workflow uses Node 24 and the matching wasm-bindgen CLI to build the
Worker module and run the edge tests on workerd. Run `scripts/check-edge-runtime`
to run the same suite locally with those tools installed.

To run the same checks, install Git, jq, and the Rust components below. The
first script uses temporary offline crates and covers empty discovery, invalid
files, and Rust check failures. It also runs before the first product crate lands.

```sh
rustup component add rustfmt clippy
rustup target add wasm32-unknown-unknown
scripts/test-check-product
scripts/check-product
```
