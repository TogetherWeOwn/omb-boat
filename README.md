# OpenMausBot on Boat

This personal experiment asks whether one bookmark can wake an unmodified OpenMausBot home on Boat. A scheduled routine should run even if nobody opens the page.

This repository contains the experiment plan. It has no running service. Use disposable data only.

## Language

Use Rust for the controller, Boat client, wake scheduling, backup and restore tools, and the experiments that test them. Target Rust compiled to WebAssembly for the Cloudflare Worker. Keep any required JavaScript bindings small and explain why they are needed. Keep OpenMausBot on its original upstream release.

Each experiment owns a separate Cargo crate under `probes/`. Run its tests with `cargo test --workspace --locked --manifest-path probes/<name>/Cargo.toml`.

## Check scheduled wakes without a browser

On Linux with Rust 1.89 or newer, run these checks from the repository root.
Both build offline and remove their temporary homes on exit.

```sh
sh probes/timer/tests/recovery.sh
sh probes/drain/tests/scheduled.sh
```

The first check interrupts three sends before enqueue. The second cancels
one alarm, replaces another, and restarts the [timer](probes/timer).
The [alarm](probes/alarm) reports `delivered` when the [receiver](probes/receiver)
has saved the key. The wake itself can still be pending.

The [drain supervisor](probes/drain) runs the receiver with a fake adapter.
The adapter records the wake and kills the receiver before it can acknowledge
completion. With the timer stopped, the restarted supervisor must retry the
same key. Expect two attempts, one effective wake, and no work after replay.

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
