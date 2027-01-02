# Owner sign-in and Manage Home dashboard

Owner sign-in lets the owner authenticate with `OWNER_KEY`, return directly to a requested page, inspect Home status and storage on `/_omb/manage` without waking a sleeping machine, persist power settings, and sign out cleanly.

## Sub-features

- `signin-prompt-and-toggle` opens the sign-in form for an unauthenticated `/_omb/manage` visit and toggles key visibility.
- `signin-return-path` signs in with `OWNER_KEY` and returns to `/_omb/manage` without waking Boat.
- `dashboard-zero-wake-read` displays asleep status, R2 storage totals, and controller counters with zero Boat calls.
- `dashboard-power-settings` persists idle sleep threshold changes and the 2-hour stay-awake hold across a full page reload.
- `signin-logout` signs out via `Sign Out` and restores the unauthenticated sign-in prompt.

## How to get to it (user POV)

- Open `https://bookmark.example.com/_omb/manage` or `https://fixture.example.workers.dev/_omb/manage` directly in a browser.
- Open `https://bookmark.example.com/_omb/login?next=%2F_omb%2Fmanage` in a browser.
- Submit the **Owner key** form, adjust **Idle sleep** or **Stay awake 2h**, and choose **Sign Out** in the dashboard header.

## Driving it with control-omb-boat

Preconditions:

- `control-omb-boat doctor` reports `"ok": true` with `boatMachineId: "bx_23456789"` and `boatCallsDelta: 0`.
- Home is in its baseline `asleep` state (`machineState: "archived"`).
- `OMB_VERIFY_EVIDENCE_DIR` points to an output directory outside `OMB_VERIFY_RUN_DIR`.

- **Open protected page.** Visit `/_omb/manage` while signed out. Run `control-omb-boat browser goto https://bookmark.example.com/_omb/manage` and `control-omb-boat browser wait --text "Sign in to Home"`. The login heading appears and `secure: true` holds.
- **Toggle key visibility.** Enter the owner key and toggle visibility. Run `control-omb-boat browser fill --label "Owner key" --owner-key` and `control-omb-boat browser click --role button --name "Show"`. The toggle button label changes to `Hide`.
- **Sign in and return to Manage Home.** Submit the login form. Run `control-omb-boat browser click --role button --name "Open Home"` and `control-omb-boat browser wait --text "Manage Home"`. The browser lands on `https://bookmark.example.com/_omb/manage`, displays `asleep` and `bx_23456789`, and shows `256 B · 1 objects` under **Storage**.
- **Confirm zero Boat wakes.** Check observed outbound Boat calls. Run `control-omb-boat boundary calls --target boat --out "$OMB_VERIFY_EVIDENCE_DIR/owner-signin-dashboard/boat-calls-after-login.json"`. The `calls` array is empty (`[]`).
- **Update power settings.** Change idle sleep to 5 minutes and enable the 2-hour stay-awake override. Run `control-omb-boat browser select --label "Idle sleep" --value "5"`, `control-omb-boat browser wait --text "Power settings saved."`, `control-omb-boat browser click --role button --name "Stay awake 2h"`, and `control-omb-boat browser wait --role button --name "Allow sleep"`. The button reads `Allow sleep` and the status reads `Idle sleep paused until`.
- **Confirm persistence after reload.** Reload the dashboard from scratch. Run `control-omb-boat browser reload` and `control-omb-boat browser wait --role button --name "Allow sleep"`. Run `control-omb-boat browser value --label "Idle sleep"`. The value remains `"5"`, the button still reads `Allow sleep`, and `control-omb-boat boundary calls --target boat` still shows `[]`.
- **Capture dashboard proof.** Save the ARIA tree and screenshot. Run `control-omb-boat browser snapshot --out "$OMB_VERIFY_EVIDENCE_DIR/owner-signin-dashboard/manage-asleep.aria.txt"` and `control-omb-boat browser screenshot --out "$OMB_VERIFY_EVIDENCE_DIR/owner-signin-dashboard/manage-asleep.png"`. Both artifacts show `Manage Home`, `asleep`, `bx_23456789`, `Allow sleep`, and `256 B · 1 objects`.
- **Clear stay-awake and sign out.** Restore default sleep permission and sign out. Run `control-omb-boat browser click --role button --name "Allow sleep"`, `control-omb-boat browser wait --role button --name "Stay awake 2h"`, `control-omb-boat browser click --role button --name "Sign Out"`, and `control-omb-boat browser wait --text "Sign in to Home"`. The browser returns to `/` with the sign-in form and zero `__Host-omb-edge` cookies in `control-omb-boat browser state`.

## Gotchas

- Opening `/` while signed in counts as a real visit and wakes Home. Stay on `/_omb/manage` when testing zero-wake reads.
- Each origin (`bookmark.example.com` and `fixture.example.workers.dev`) issues its own host-bound `__Host-omb-edge` cookie. Signing in on one host does not sign in on the other.
- Never pass unsafe or external `next` paths expecting them to redirect off-host; the Worker falls back to `/` for external, credential-bearing, or `/_omb/login` targets.
- Clicking **Refresh** updates the status timestamp without contacting Boat while Home is asleep.
