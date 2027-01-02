# Owner passkeys

Owner passkeys let a signed-in owner enroll a WebAuthn credential on `/_omb/manage`, sign back in from `/_omb/login` without entering `OWNER_KEY`, observe the updated last-used timestamp, and remove the passkey without waking a sleeping Home.

## Sub-features

- `passkey-enroll` registers a named passkey on the current origin and displays it under **Passkeys**.
- `passkey-login-prompt` reveals **Sign in with Passkey** after sign-out on the host where the passkey was enrolled.
- `passkey-login-verify` authenticates with the passkey, preserves the `next` destination, and updates `Last used`.
- `passkey-remove` deletes the passkey after confirming the browser prompt and hides **Sign in with Passkey** again.

## How to get to it (user POV)

- Sign in with `OWNER_KEY` on `https://bookmark.example.com/_omb/manage` (or `https://fixture.example.workers.dev/_omb/manage`) and use the **Passkeys** card.
- Sign out and open `https://bookmark.example.com/_omb/login?next=%2F_omb%2Fmanage` to use **Sign in with Passkey**.

## Driving it with control-omb-boat

Preconditions:

- `control-omb-boat doctor` reports `"ok": true` and Home is asleep (`machineState: "archived"`).
- No passkeys are currently enrolled on `https://bookmark.example.com`.

- **Attach virtual authenticator and sign in.** Enable WebAuthn in Chromium and sign in to `/_omb/manage`. Run `control-omb-boat browser passkey enable`, `control-omb-boat browser goto https://bookmark.example.com/_omb/manage`, `control-omb-boat browser fill --label "Owner key" --owner-key`, `control-omb-boat browser click --role button --name "Open Home"`, and `control-omb-boat browser wait --text "Manage Home"`. The **Passkeys** form is visible with **Add passkey** enabled.
- **Enroll a passkey.** Enter a label and register the credential. Run `control-omb-boat browser fill --label "Passkey label (optional)" --value "Verify laptop"`, `control-omb-boat browser click --role button --name "Add passkey"`, and `control-omb-boat browser wait --text "Passkey added."`. The **Passkeys** list displays `Verify laptop` with `Last used Never` and a `Remove Verify laptop` button.
- **Sign out and verify passkey prompt.** Sign out and navigate to the login page with a saved destination. Run `control-omb-boat browser click --role button --name "Sign Out"`, `control-omb-boat browser wait --text "Sign in to Home"`, `control-omb-boat browser goto "https://bookmark.example.com/_omb/login?next=%2F_omb%2Fmanage"`, and `control-omb-boat browser wait --role button --name "Sign in with Passkey"`. The **Sign in with Passkey** button is visible and the status hint reads `Use a passkey or enter your owner key.`.
- **Capture passkey sign-in proof.** Save the login prompt before authenticating. Run `control-omb-boat browser snapshot --out "$OMB_VERIFY_EVIDENCE_DIR/owner-passkeys/login-with-passkey.aria.txt"` and `control-omb-boat browser screenshot --out "$OMB_VERIFY_EVIDENCE_DIR/owner-passkeys/login-with-passkey.png"`. Both show `Sign in to Home` and `Sign in with Passkey`.
- **Sign in with passkey.** Trigger WebAuthn assertion. Run `control-omb-boat browser click --role button --name "Sign in with Passkey"` and `control-omb-boat browser wait --text "Manage Home"`. The browser lands on `https://bookmark.example.com/_omb/manage`, shows `Verify laptop` with a concrete timestamp instead of `Last used Never`, and `control-omb-boat browser state` reports a `Secure`, `HttpOnly` `__Host-omb-edge` cookie.
- **Remove the passkey.** Delete the enrolled passkey and confirm the dialog. Run `control-omb-boat browser click --role button --name "Remove Verify laptop" --accept-dialog` and `control-omb-boat browser wait --text "Passkey removed."`. The JSON output records the confirmation dialog text (`Remove “Verify laptop” from this Home?`), and `Verify laptop` disappears from the list.
- **Capture post-removal proof and confirm zero wakes.** Save post-removal evidence and inspect outbound Boat calls. Run `control-omb-boat browser snapshot --out "$OMB_VERIFY_EVIDENCE_DIR/owner-passkeys/manage-after-remove.aria.txt"`, `control-omb-boat browser screenshot --out "$OMB_VERIFY_EVIDENCE_DIR/owner-passkeys/manage-after-remove.png"`, and `control-omb-boat boundary calls --target boat --out "$OMB_VERIFY_EVIDENCE_DIR/owner-passkeys/boat-calls.json"`. The `calls` array is empty (`[]`).

## Gotchas

- `control-omb-boat browser passkey enable` must run before enrollment and sign-in; without an attached virtual authenticator, `navigator.credentials.create` fails with `Couldn’t confirm the change.`.
- Passkeys are bound to the exact origin where they were registered. Enrolling on `https://bookmark.example.com` does not show **Sign in with Passkey** on `https://fixture.example.workers.dev`.
- Removing a passkey triggers a native browser `confirm()` dialog; pass `--accept-dialog` on the click command or the driver dismisses the confirmation and leaves the passkey intact.
- Removing a passkey does not sign out an existing `__Host-omb-edge` cookie; sign out separately to confirm **Sign in with Passkey** is hidden again.
