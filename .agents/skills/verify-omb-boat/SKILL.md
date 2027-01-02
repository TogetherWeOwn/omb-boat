---
name: verify-omb-boat
description: "Verify OpenMausBot on Boat (omb-boat) by driving the compiled Cloudflare Worker bookmark web app in real headless Chromium on workerd and running the real omb-vault CLI. Use whenever proving user-facing changes to product/edge, product/home, or product/vault, or checking regressions before opening or merging a PR."
---

# Verify OpenMausBot on Boat

This skill drives the real user-facing behavior of `omb-boat` without touching live Cloudflare or Boat accounts.

Primary target: the private Home bookmark web app (`product/edge` Rust/Wasm Worker and SQLite Durable Object `Home` running unmodified on local `workerd` via Miniflare) driven through a local HTTPS proxy in headless Chromium.
Secondary target: the real `omb-vault` CLI running on local disposable directories and SQLite WAL databases.
Other CLIs (`omb-operator`, `omb-runtime`, `omb-acceptance`) manage remote Boat VMs and Docker; their local contract checks live in `scripts/check-product` and their live VM procedures live in [docs/operations.md](../../../docs/operations.md) and [product/acceptance/README.md](../../../product/acceptance/README.md).

Read [features/README.md](features/README.md) before driving the app, then follow the matching feature recipe.

## Launch

Prerequisites: Node 24, Rust with the `wasm32-unknown-unknown` target, `wasm-bindgen-cli` matching `product/edge/Cargo.lock`, `openssl`, `jq`, `python3`, and Chromium (Playwright's cached Chromium or a system binary via `OMB_VERIFY_CHROME`).

Put `control-omb-boat` on `PATH` and start an isolated verification instance with its own scratch directory and a separate evidence directory:

```sh
export PATH="$PWD/.agents/skills/verify-omb-boat/scripts:$PATH"
export RUN_ID="verify-$(date -u +%Y%m%dT%H%M%S)-$$"
export OMB_VERIFY_RUN_DIR="/tmp/omb-boat-verify-$RUN_ID"
export OMB_VERIFY_EVIDENCE_DIR="/tmp/omb-boat-evidence-$RUN_ID"
control-omb-boat launch \
	--run-dir "$OMB_VERIFY_RUN_DIR" \
	--evidence-dir "$OMB_VERIFY_EVIDENCE_DIR"
```

What `launch` does from an empty directory:

1. Runs `npm ci --ignore-scripts` in `product/edge` if `node_modules/miniflare` is missing.
2. Runs `product/edge/build.sh` if `product/edge/pkg/omb_edge_bg.wasm` is missing, stale relative to `product/edge/src`, `product/edge/Cargo.toml`, `product/home/src`, or `product/home/Cargo.toml`, or `--rebuild` is passed.
3. Builds `omb-vault` with `cargo build --locked --manifest-path product/vault/Cargo.toml` if the binary is missing or stale.
4. Generates a per-run self-signed TLS certificate for `fixture.example.workers.dev` and `bookmark.example.com`, fresh per-run synthetic keys, and a mode-0700 disposable run directory containing Miniflare SQLite persistence and a Chrome profile.
5. Starts the unmodified `product/edge/worker.mjs` and `pkg/omb_edge_bg.wasm` on `workerd`, seeds `FILES_BUCKET` R2 with one 256-byte `welcome.txt` object, binds an ephemeral local HTTPS CONNECT proxy that refuses all external hosts, and launches headless Chromium trusting only this run's certificate SPKI hash.
6. Runs `doctor` before returning JSON with `ok: true`, origins, proxy port, PIDs, and build digests.

Isolation: each run uses its own ephemeral ports, persistence directory, Chrome profile, TLS certificate, and random keys. Concurrent runs work side by side when each sets a distinct `OMB_VERIFY_RUN_DIR` and `OMB_VERIFY_EVIDENCE_DIR`. Never reuse another run's directory.

Always finish with `cleanup` (including after a failed run).

## Doctor

Run this read-only check before the first drive and after any unexpected failure:

```sh
.agents/skills/verify-omb-boat/scripts/control-omb-boat doctor
```

`doctor` verifies all six conditions without waking Boat or mutating Worker state:

1. Both `serverPid` and `chromePid` from `state.json` are alive and belong to `OMB_VERIFY_RUN_DIR`.
2. The repository `HEAD`, `product/edge/pkg/omb_edge_bg.wasm`, and `product/edge/worker.mjs` digests match the running instance.
3. The local control health check reports both processes alive.
4. `GET https://fixture.example.workers.dev/_omb/status` with the run's `EXPORT_KEY` returns HTTP 200 for `boatMachineId: "bx_23456789"` through the HTTPS proxy.
5. Outbound Boat call count increases by `0` during the check (`boatCallsDelta: 0`).
6. The `omb-vault` executable responds to `--version`.

Exit code `0` and `"ok": true` mean the instance is ready to drive. A non-zero exit means stop, clean up, and relaunch with `--rebuild` if code changed.

## Drive

Drive the app through `control-omb-boat` using stable user-facing handles (ARIA roles, accessible names, form labels, and route paths). Never rely on coordinates or CSS class selectors.

Browser actions operate on the persistent headless Chromium instance (`--tab default` unless another tab is named):

- Navigate and reload: `control-omb-boat browser goto https://bookmark.example.com/_omb/manage` and `control-omb-boat browser reload`.
- Fill form fields by label: `control-omb-boat browser fill --label "Owner key" --owner-key` or `control-omb-boat browser fill --label "Passkey label (optional)" --value "Verify laptop"`.
- Click buttons and links by ARIA role and accessible name: `control-omb-boat browser click --role button --name "Open Home"`, or add `--accept-dialog` when the UI opens a browser confirmation dialog (such as removing a passkey).
- Choose dropdown options by label: `control-omb-boat browser select --label "Idle sleep" --value "5"`.
- Wait on visible outcomes instead of fixed sleeps: `control-omb-boat browser wait --text "Passkey added."` or `--url "/_omb/manage"` or `--role button --name "Sign in with Passkey"`.
- Enable a CTAP2 virtual WebAuthn authenticator for passkey flows: `control-omb-boat browser passkey enable`.
- Open an isolated second browser context (separate cookie jar) for pairing flows: `control-omb-boat browser tab new desktop --isolated --desktop-bridge` or `control-omb-boat browser tab new browser2 --isolated`.
- Inspect rendered state and cookies (names and flags only, never values): `control-omb-boat browser state` and `control-omb-boat browser value --label "Private pairing link"`.
- Capture ARIA trees and PNG screenshots: `control-omb-boat browser snapshot --out "$OMB_VERIFY_EVIDENCE_DIR/<feature>/page.aria.txt"` and `control-omb-boat browser screenshot --out "$OMB_VERIFY_EVIDENCE_DIR/<feature>/page.png"`.

Direct HTTPS requests through the same proxy (redacting credentials in saved transcripts):

- Public bookmark route: `control-omb-boat http GET https://bookmark.example.com/mcp-oauth/client-metadata.json --out "$OMB_VERIFY_EVIDENCE_DIR/oauth/metadata.json"`.
- Authenticated operator route: `control-omb-boat http GET https://fixture.example.workers.dev/_omb/status --auth export --out "$OMB_VERIFY_EVIDENCE_DIR/status.json"`.
- Authenticated owner route (logs in via `POST /_omb/login` on that origin): `control-omb-boat http GET https://bookmark.example.com/assets/app-B8c_0-Kz.js --login-cookie --out "$OMB_VERIFY_EVIDENCE_DIR/cache/miss.json"`.

Boundary observation and scenario setup (strictly outside the Worker across its production HTTP boundary):

- Inspect observed outbound calls: `control-omb-boat boundary calls --target boat --out "$OMB_VERIFY_EVIDENCE_DIR/<feature>/boat-calls.json"`.
- Set synthetic external Boat or Home conditions (for example, holding `/api/health` at 503 to observe the waking page): `control-omb-boat boundary scenario --home-ready false` and `control-omb-boat boundary scenario --home-ready true`.

Real `omb-vault` CLI execution:

- Run any subcommand and capture structured proof: `control-omb-boat vault --proof-out "$OMB_VERIFY_EVIDENCE_DIR/vault/verify.json" -- verify --vault "$CHAIN_DIR" --key "$KEY_FILE" --generation 2 --sha256 "$SHA"`.

## Evidence

Write all proof artifacts under `$OMB_VERIFY_EVIDENCE_DIR/<feature-slug>/`. Keep `$OMB_VERIFY_EVIDENCE_DIR` outside `$OMB_VERIFY_RUN_DIR` so cleanup cannot delete proof.

Proof standards:

- Exercise the real user path through browser forms, buttons, links, HTTPS requests, or `omb-vault` commands. Never use internal setters or test-only endpoints.
- Capture both the action and the resulting state, not only a final screen.
- For UI flows, capture an ARIA snapshot (`*.aria.txt`) and a PNG screenshot (`*.png`) showing the app title or heading and resulting state.
- For mutations (power settings, passkeys, wakes, vault snapshots), verify persistence from a second view (a page reload, a fresh sign-in, `/_omb/status`, outbound boundary call logs, or an independent restore readback).
- For CLI and HTTP proofs, save the structured JSON transcript showing command or request, status or exit code, stdout, and stderr.
- Never write `state.json` or raw keys into evidence directories.

### Stand-in boundaries vs live deployment

The local verification stack runs the real unmodified `product/edge` Rust/Wasm Worker, real `workerd` SQLite Durable Object storage, real local R2, real Chromium TLS and CSP enforcement, real WebAuthn verification, and the real `omb-vault` binary.
It uses a local stand-in only across the Worker's external HTTP boundaries. The following live-target steps stay unverified by this skill and require a live Boat VM, deployed Cloudflare Worker, or physical client device:

- Live Cloudflare edge routing, custom DNS TLS termination, and real Cloudflare Cache API behavior across data centers.
- Real Boat control plane APIs (`boat.dev` wallet limits, billing period closure, VM suspend/resume, and real `boat host` private port hosting).
- Real `omb-runtime` Docker container lifecycle, AppArmor/seccomp host enforcement, and JuiceFS or rclone FUSE mounts on Linux.
- Real stock OpenMausBot Cloud Home 0.1.227 server UI, real WebSocket streaming under load, and physical Android or Windows Electron apps.

For live VM acceptance and controlled replacement drills, run `omb-acceptance` per [product/acceptance/README.md](../../../product/acceptance/README.md).

## Cleanup

Tear down every verification instance when finished, including after any failed step:

```sh
.agents/skills/verify-omb-boat/scripts/control-omb-boat cleanup
```

`cleanup` stops only the exact `chromePid` and `serverPid` recorded in `$OMB_VERIFY_RUN_DIR/state.json` after verifying `/proc/<pid>/cmdline` matches `$OMB_VERIFY_RUN_DIR`. It never kills processes by name. It deletes `$OMB_VERIFY_RUN_DIR` and confirms `$OMB_VERIFY_EVIDENCE_DIR` still exists.

After `cleanup`, verify your proof files are still readable under `$OMB_VERIFY_EVIDENCE_DIR`.

## Helpers

Executable script: `.agents/skills/verify-omb-boat/scripts/control-omb-boat` (Node 24 ESM, no extra npm packages beyond `product/edge`'s locked `miniflare`). Internal modules live in `scripts/lib/server.mjs` and `scripts/lib/cdp.mjs`.

| Command | Purpose |
| --- | --- |
| `control-omb-boat launch [--run-dir DIR] [--evidence-dir DIR] [--rebuild]` | Build stale artifacts, start isolated `workerd` + HTTPS proxy + headless Chromium, run `doctor`. |
| `control-omb-boat doctor [--run-dir DIR]` | Read-only check of PIDs, build digests, `/_omb/status`, zero Boat wakes, and `omb-vault`. |
| `control-omb-boat browser <action> [flags]` | Drive Chromium via CDP (`goto`, `reload`, `click`, `fill`, `select`, `wait`, `value`, `snapshot`, `screenshot`, `passkey enable`, `tab new`, `state`). |
| `control-omb-boat http <METHOD> <URL> [flags]` | Send an HTTPS request through the local proxy with `--auth export`, `--login-cookie`, `--header K:V`, `--body TEXT`, and `--out PATH`. |
| `control-omb-boat boundary calls [--target boat\|home\|runtime] [--since N] [--out PATH]` | Inspect outbound requests observed at the Worker's external boundary. |
| `control-omb-boat boundary scenario [--home-ready bool] [--idle bool] [--busy csv] [--machine-state archived\|idle] [--reset-calls]` | Read or adjust synthetic external Boat/Home boundary conditions. |
| `control-omb-boat vault [--proof-out PATH] -- <omb-vault args>` | Run the compiled `omb-vault` CLI and optionally save command, exit code, stdout, and stderr. |
| `control-omb-boat cleanup [--run-dir DIR]` | Terminate only this run's PIDs, remove `$OMB_VERIFY_RUN_DIR`, and preserve `$OMB_VERIFY_EVIDENCE_DIR`. |
