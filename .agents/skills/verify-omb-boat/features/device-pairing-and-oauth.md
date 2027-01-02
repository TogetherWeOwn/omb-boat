# Device pairing and MCP OAuth

The custom bookmark lets a signed-in owner generate a locally rendered Android QR on `/_omb/android`, create a single-use computer link from the injected Devices adapter on `/`, connect a desktop client via `/pair#code=...` while rejecting code replay, and serve bookmark-only MCP OAuth metadata and callbacks.

## Sub-features

- `android-qr-fallback` renders a local SVG QR and 14-character code on `/_omb/android` without external image calls.
- `computer-link-create` injects **Create computer link** into the Devices computer card on bookmark `/` and exposes `/pair#code=...`.
- `pair-desktop-and-replay` auto-connects a desktop tab on `/pair#code=...`, strips the `#code=` fragment from the URL, persists the desktop session across reload, and rejects reusing that code in a second browser context.
- `mcp-oauth-metadata` serves `GET /mcp-oauth/client-metadata.json` at the bookmark edge without waking Boat and denies the route on the primary workers.dev origin.
- `mcp-oauth-callback` relays `GET /mcp-oauth/callback?state=...` to an awake Home with client cookies stripped.

## How to get to it (user POV)

- Open **Pair Android** (`https://bookmark.example.com/_omb/android`) from `/_omb/manage` or `/` and click **Create Android QR**.
- On `https://bookmark.example.com/`, open **Settings · Devices**, select **Add computer**, and click **Create computer link**.
- Open the generated `https://bookmark.example.com/pair#code=...` URL in the desktop app or a browser tab.
- Request `https://bookmark.example.com/mcp-oauth/client-metadata.json` or complete a redirect to `https://bookmark.example.com/mcp-oauth/callback?state=<state>`.

## Driving it with control-omb-boat

Preconditions:

- `control-omb-boat doctor` reports `"ok": true`.
- Start from a fresh asleep instance if proving zero-wake MCP metadata first; Home wakes during owner `/` login for pairing and callback checks.

- **Verify zero-wake MCP OAuth client metadata.** Fetch metadata on both origins while Home is asleep. Run `control-omb-boat http GET https://bookmark.example.com/mcp-oauth/client-metadata.json --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/mcp-metadata.json"` and `control-omb-boat http GET https://fixture.example.workers.dev/mcp-oauth/client-metadata.json --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/mcp-metadata-primary-denied.json"`. Bookmark returns HTTP 200 with `client_id: "https://bookmark.example.com/mcp-oauth/client-metadata.json"` and `redirect_uris` containing `https://bookmark.example.com/mcp-oauth/callback`; primary returns HTTP 403; `control-omb-boat boundary calls --target boat` remains `[]`.
- **Sign in at bookmark root and open Home.** Run `control-omb-boat browser goto https://bookmark.example.com/`, `control-omb-boat browser fill --label "Owner key" --owner-key`, `control-omb-boat browser click --role button --name "Open Home"`, and `control-omb-boat browser wait --text "OpenMausBot Home"`. Home wakes and loads with the injected Devices adapter.
- **Create a computer pairing link.** Open the computer panel and generate a link. Run `control-omb-boat browser click --role button --name "Add computer"`, `control-omb-boat browser wait --role button --name "Create computer link"`, `control-omb-boat browser click --role button --name "Create computer link"`, and `control-omb-boat browser wait --label "Private pairing link"`. Read the link via `PAIR_LINK=$(control-omb-boat browser value --label "Private pairing link" | jq -r .value)`. The link matches `https://bookmark.example.com/pair#code=XXXX-XXXX-XXXX`.
- **Capture computer-link proof.** Run `control-omb-boat browser snapshot --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/computer-link.aria.txt"` and `control-omb-boat browser screenshot --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/computer-link.png"`.
- **Connect an isolated desktop tab and verify reload persistence.** Open a fresh browser context with the desktop bridge and visit `$PAIR_LINK`. Run `control-omb-boat browser tab new desktop --isolated --desktop-bridge`, `control-omb-boat browser goto --tab desktop "$PAIR_LINK"`, `control-omb-boat browser wait --tab desktop --text "OpenMausBot Home"`, `control-omb-boat browser reload --tab desktop`, and `control-omb-boat browser wait --tab desktop --text "OpenMausBot Home"`. `control-omb-boat browser state --tab desktop` shows URL `https://bookmark.example.com/` and one `Secure`, `HttpOnly` stock session cookie (no `__Host-omb-edge`).
- **Reject replaying the spent code in a second browser.** Open another isolated context without the desktop bridge. Run `control-omb-boat browser tab new browser2 --isolated`, `control-omb-boat browser goto --tab browser2 "$PAIR_LINK"`, `control-omb-boat browser wait --tab browser2 --text "Connect to Home"`, `control-omb-boat browser click --tab browser2 --role button --name "Connect"`, and `control-omb-boat browser wait --tab browser2 --text "already used"`. The URL is stripped to `https://bookmark.example.com/pair` and the status refuses the reused code. Capture `control-omb-boat browser snapshot --tab browser2 --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/pair-replay-denied.aria.txt"` and `control-omb-boat browser screenshot --tab browser2 --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/pair-replay-denied.png"`.
- **Generate the fallback Android QR.** On the signed-in owner tab, visit `/_omb/android` and create a QR. Run `control-omb-boat browser goto https://bookmark.example.com/_omb/android`, `control-omb-boat browser click --role button --name "Create Android QR"`, and `control-omb-boat browser wait --text "Scan with OpenMausBot"`. Capture `control-omb-boat browser snapshot --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/android-qr.aria.txt"` and `control-omb-boat browser screenshot --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/android-qr.png"`. Both show `Scan with OpenMausBot` and `img "One-time Android invitation"`.
- **Verify MCP OAuth callback relay while awake.** Send a top-level cross-site navigation callback with a valid state and an unrelated cookie. Run `control-omb-boat http GET "https://bookmark.example.com/mcp-oauth/callback?state=verify_state_1234567890&code=abc" --header "Sec-Fetch-Site: cross-site" --header "Sec-Fetch-Mode: navigate" --header "Sec-Fetch-Dest: document" --header "Cookie: session=should-not-forward" --out "$OMB_VERIFY_EVIDENCE_DIR/device-pairing-and-oauth/mcp-callback.json"`. Response returns HTTP 200 `text/plain` (`MCP OAuth sign-in completed for state verify_state_1234567890.`), proving the Worker stripped client cookies and forwarded the callback to Home.

## Gotchas

- `pair.js` strips `#code=...` via `history.replaceState` immediately on load; read `$PAIR_LINK` from the owner tab's `Private pairing link` input before opening `/pair`.
- `/_omb/android`, `/pair`, and `/mcp-oauth/*` are custom-bookmark-only routes and return HTTP 403 on `fixture.example.workers.dev`.
- Desktop auto-connect only fires when `window.ogb.workspaces` exists (`--desktop-bridge`); ordinary browsers wait for the user to click **Connect**.
- Creating an Android QR requires both a valid `__Host-omb-edge` cookie and an active stock Home session from visiting `/` first.
