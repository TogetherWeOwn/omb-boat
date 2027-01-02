# OpenMausBot on Boat verification map

This directory is the maintained source for verifying the user-facing behavior of `omb-boat`. Read this index before driving the app, then run the matching feature file as the recipe.

## Baseline preconditions

- Put `control-omb-boat` on `PATH` with `export PATH="$PWD/.agents/skills/verify-omb-boat/scripts:$PATH"`.
- Launch an isolated verification instance with `control-omb-boat launch` and distinct `OMB_VERIFY_RUN_DIR` and `OMB_VERIFY_EVIDENCE_DIR` paths.
- Use `https://bookmark.example.com` as the custom bookmark origin and `https://fixture.example.workers.dev` as the primary Workers origin.
- Confirm `control-omb-boat doctor` returns `"ok": true` with `boatMachineId: "bx_23456789"`, `paused: false`, and `boatCallsDelta: 0`.
- Keep the seeded R2 object `welcome.txt` (256 bytes) intact in `FILES_BUCKET`.
- Never drive an instance that this verification run did not launch.

## Driving conventions

- Start each feature from the baseline asleep state unless its preconditions say otherwise. If a previous feature woke Home or altered boundary settings, launch a fresh isolated run directory or reset the scenario before continuing.
- Use stable ARIA roles, accessible names, form labels, and route paths. Never use coordinates or brittle DOM indices.
- Treat every command as literal and keep quoted names and flags unchanged.
- Run browser actions through `control-omb-boat browser`.
- Run HTTPS checks through `control-omb-boat http` and outbound call checks through `control-omb-boat boundary`.
- Run real vault commands through `control-omb-boat vault`.
- Do not remove proof artifacts during cleanup.

## Proof and skip reporting

- Capture both the user action and the resulting state, not only the final screen.
- UI proof includes an ARIA snapshot (`*.aria.txt`) and a PNG screenshot (`*.png`) showing the OpenMausBot identity and resulting state.
- HTTP and CLI proof includes the command or request, status or exit code, stdout or body, and stderr.
- Mutation proof includes a read-only second view of the persisted value (reload, re-login, `/_omb/status`, boundary log, or independent restore readback).
- Record the feature ID and entry point used alongside every artifact.
- Report an unreachable path with the attempted command and unmet precondition. Never report a skipped entry point as verified through another path.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior. It then uses exactly four H2 sections in this order.

1. `Sub-features` lists short IDs with one line for each behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with control-omb-boat` starts with `Preconditions:` and uses labeled bullets pairing each user action with an exact command and observable result.
4. `Gotchas` lists traps that can waste or invalidate a verification run.

Keep implementation details out of the map. Name only user paths, stable handles, required state, commands, and observable proof.

## Features

- [Owner sign-in and Manage Home dashboard](./owner-signin-dashboard.md) covers owner login, return-to-saved-page, zero-wake dashboard refresh, idle sleep and stay-awake controls, and sign-out.
- [Owner passkeys](./owner-passkeys.md) covers WebAuthn passkey enrollment, sign-in after logout, usage timestamp update, and removal without waking Home.
- [Wake, readiness, and immutable asset cache](./wake-readiness-cache.md) covers waking a sleeping Home, waiting page polling on slow startup, live health and busy-reason projection, and edge caching of authenticated static assets.
- [Device pairing and MCP OAuth](./device-pairing-and-oauth.md) covers Android QR generation, desktop computer-link creation and `/pair` redemption, replay rejection, and bookmark MCP OAuth metadata and callbacks.
- [Vault backup and restore](./vault-backup-restore.md) covers real `omb-vault` key generation, multi-generation SQLite WAL snapshots, chain verification, clean restore, and fault refusals.
