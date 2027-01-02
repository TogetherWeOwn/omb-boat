# Wake, readiness, and immutable asset cache

Waking a sleeping Home transitions the controller from `asleep` to `awake`, shows the auto-polling waiting page while Home starts, renders live signed health and sanitized busy reasons on `/_omb/manage`, proxies the Home app, and caches authenticated immutable UI assets at the edge.

## Sub-features

- `wake-waiting-page-ready` serves the `Waking your Home…` waiting page while Home health is 503 and navigates automatically once `/_omb/ready` turns true.
- `wake-live-health-projection` wakes Home from `/_omb/manage` or `/` and displays sandbox, seccomp, disk free, and sanitized busy codes without leaking private busy text.
- `wake-status-counters` increments durable `resumeRequests` and `resumeAccepted` in `/_omb/status` once per cold wake.
- `immutable-asset-edge-cache` caches authenticated `GET /assets/<name>-<hash>.js` responses so a second authenticated fetch returns `x-omb-edge-cache: hit` with zero upstream Home calls.

## How to get to it (user POV)

- Sign in on `https://bookmark.example.com/` (or click **Back to Home** from `/_omb/manage`) while Home is asleep to trigger a visit wake and waiting page.
- Click **Wake Home Now** on `https://bookmark.example.com/_omb/manage` and refresh to observe live health.
- Load hashed UI scripts under `/assets/<name>-<hash>.js` while signed in.

## Driving it with control-omb-boat

Preconditions:

- `control-omb-boat doctor` reports `"ok": true` and Home is asleep (`machineState: "archived"`).
- No prior wake has occurred in this disposable run (`resumeRequests: 0`).

- **Hold Home health unready to exercise the waiting page.** Configure the synthetic Home boundary to return 503 on `/api/health` while Boat resumes. Run `control-omb-boat boundary scenario --home-ready false --busy "maintenance,recent-activity,private-task-should-drop"`.
- **Sign in at the bookmark root.** Visit `/` and submit the owner key. Run `control-omb-boat browser goto https://bookmark.example.com/`, `control-omb-boat browser fill --label "Owner key" --owner-key`, `control-omb-boat browser click --role button --name "Open Home"`, and `control-omb-boat browser wait --text "Waking your Home…"`. The waiting page renders with `Try now` and starts polling `GET /_omb/ready`.
- **Capture waiting-page proof.** Save the waking screen before Home becomes ready. Run `control-omb-boat browser snapshot --out "$OMB_VERIFY_EVIDENCE_DIR/wake-readiness-cache/waking.aria.txt"` and `control-omb-boat browser screenshot --out "$OMB_VERIFY_EVIDENCE_DIR/wake-readiness-cache/waking.png"`. Both show `Waking your Home…`.
- **Transition Home ready and observe automatic redirect.** Allow `/api/health` to succeed. Run `control-omb-boat boundary scenario --home-ready true` and `control-omb-boat browser wait --text "OpenMausBot Home" --timeout 15000`. The waiting page detects `ready: true` and navigates automatically to `https://bookmark.example.com/` with heading `OpenMausBot Home`.
- **Inspect live health and sanitized busy reasons on Manage Home.** Navigate to `/_omb/manage`. Run `control-omb-boat browser goto https://bookmark.example.com/_omb/manage` and `control-omb-boat browser wait --text "Busy (maintenance, recent-activity)"`. **Live health & sandbox** shows `bwrap`, `on`, `5 / 5 passed`, `12 ms`, and `Busy (maintenance, recent-activity)` while omitting `private-task-should-drop`.
- **Capture awake dashboard and status proof.** Save UI evidence, `/_omb/status`, and Boat call logs. Run `control-omb-boat browser snapshot --out "$OMB_VERIFY_EVIDENCE_DIR/wake-readiness-cache/manage-awake.aria.txt"`, `control-omb-boat browser screenshot --out "$OMB_VERIFY_EVIDENCE_DIR/wake-readiness-cache/manage-awake.png"`, `control-omb-boat http GET https://fixture.example.workers.dev/_omb/status --auth export --out "$OMB_VERIFY_EVIDENCE_DIR/wake-readiness-cache/status.json"`, and `control-omb-boat boundary calls --target boat --out "$OMB_VERIFY_EVIDENCE_DIR/wake-readiness-cache/boat-calls.json"`. Status shows `resumeRequests: 1` and `resumeAccepted: 1`.
- **Verify authenticated immutable asset cache hit.** Fetch `/assets/app-B8c_0-Kz.js` twice with an owner cookie while counting upstream Home calls. Run `control-omb-boat boundary calls --target home` to record `total` (`N`), then run `control-omb-boat http GET https://bookmark.example.com/assets/app-B8c_0-Kz.js --login-cookie --out "$OMB_VERIFY_EVIDENCE_DIR/wake-readiness-cache/asset-miss.json"`, wait one second for `ctx.waitUntil` cache storage, record home call count (`M`), and run `control-omb-boat http GET https://bookmark.example.com/assets/app-B8c_0-Kz.js --login-cookie --out "$OMB_VERIFY_EVIDENCE_DIR/wake-readiness-cache/asset-hit.json"`. The second response returns HTTP 200 with header `x-omb-edge-cache: hit`, `cache-control: private, max-age=31536000, immutable`, and zero additional Home calls (`control-omb-boat boundary calls --target home --since "$M"` returns `[]`).

## Gotchas

- `storeAsset` writes to the edge cache inside `ctx.waitUntil`; firing the second asset request in the same millisecond as the first can race the cache write.
- A non-canonical asset path, query string, or unhashed filename (such as `/assets/app.js`) bypasses the immutable asset cache by design.
- `POST /_omb/manage/wake` wakes Home asynchronously; use **Refresh** on `/_omb/manage` after clicking **Wake Home Now** to see the updated `awake` phase.
- If a prior step already woke Home in the same run, `resumeRequests` starts non-zero; launch a fresh `OMB_VERIFY_RUN_DIR` to test a clean cold wake.
