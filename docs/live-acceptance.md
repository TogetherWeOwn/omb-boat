# Live verification on a disposable Home

This run used one Cloudflare Workers bookmark and an unmodified stock Home.
All times are UTC on December 31, 2026. All test data, owner credentials,
private addresses, machine IDs, deployment IDs and encrypted archives stay
outside the repository. The [first pilot](boat-pilot.md) covers the stock
image, browser login and manual recovery checks.

## One cold start for two clients

| Time | What happened |
| --- | --- |
| 05:38:40.519–05:38:47.327 | The second normal stop committed generation 2. A separate restore recovered 349 files. |
| 05:39:56.778 | Boat recorded one new period. A synchronous HTTP 200 response left the Worker acceptance count unchanged. |
| 05:40:00.612 | The acceptance runner rejected the counter difference before sending a routine. An independent replay confirmed that ordering. |
| 05:52:40.491–05:52:46.602 | The next normal stop committed generation 3. Restoring this chain in isolation showed the stock starter and zero test routines. |
| 05:53:20.512 | The pilot received the [corrected Worker](https://github.com/TogetherWeOwn/omb-boat/pull/23). It had passed all 50 workerd tests. |
| 05:53:48 | The unchanged [acceptance runner](https://github.com/TogetherWeOwn/omb-boat/pull/16) began with a stopped machine, a completed snapshot and an included capacity quote. Anonymous access left it asleep. |
| 05:53:49.637 | Two simultaneous owner visits started one Boat period. The Worker recorded one request and one confirmed HTTP 200. Both clients reached the app with distinct owner sessions. |
| 05:53:53.895 | Stock Home recorded the new one-time routine. The runner read back its identity, script, enabled state and deadline. |

HTTP 202 confirms the queued resume. For HTTP 200 the Worker verifies the
expected machine is ready with a future expiry. Saving the dispatch marker
and incrementing the counter now share one transaction. The independent
reviewer reproduced an interrupted write on an earlier revision, then
verified that eviction and a lost success reply could no longer lose or
duplicate this count. Compare **changes** in the counters against the
provider periods. Historical unconfirmed attempts remain in the totals.

## Unattended wake

| Time | Observation |
| --- | --- |
| 06:04:40.270–06:04:48.013 | Boat accepted and completed a normal stop with a snapshot. The independent stop receipt confirmed it was unforced. |
| 06:04:57 | Generation 4 added 108,212 encrypted bytes. The external pin and full chain restored 349 files in an isolated filesystem. The new routine was pending with a deadline of 06:21:53.817. |
| 06:14:53.817 | The saved alarm was due, exactly seven minutes before the routine deadline. |
| 06:14:55.534 | Boat recorded a new period 1.717 seconds after the alarm. One Worker dispatch received HTTP 202. The browser was closed and the runner had made no app requests since the pre-sleep readback. |
| 06:21:54.133 | The script persisted its unique marker exactly once with the quiet outcome, 316 ms after the deadline. The routine disabled itself. |
| 06:22:24.794 | The first application read began 30.661 seconds after the recorded effect. It confirmed the original bot and routine IDs, the marker, the run count and the unchanged stock starter. |
| 06:32:42.398–06:33:02.871 | Boat completed the second unforced stop with a snapshot. The ledger contained exactly two new periods over the exercise. |
| 06:33:05 | The acceptance command returned `PASS exercise` and saved the private checkpoint. |
| 06:33:11 | The operator verified generation 5 against that checkpoint. The 232,590-byte increment and its ancestry restored 351 files, including the identical one-run receipt. |

The browser stayed closed during the unattended interval. The runner read
Boat status and the authenticated Worker control endpoint. Those checks do
not open an application session. The timing comparison uses the service and
control host clocks, so its precision depends on clock synchronization.

## Recovery and write loss

Generation 3 had no test routine. Generation 4 held the acknowledged routine
and no execution receipt. Generation 5 held both. Losing the live disk after
the effect but before the next backup would leave generation 4 as the newest
recoverable state. That copy still had the routine pending. External effects
could repeat after such a restore. The test script changed only local state.
The backup was confirmed before the stop request at 06:32:42.398, within
648.265 seconds of the effect. This measures a window in this run. There is
no fixed upper bound on the loss window during continued activity.

At 06:33:18.824 the operator confirmed a maintenance pause and verified the
final pin again. At 06:33:23.034 the old writer was fenced with its scoped
key retired and the stopped disk retained. The next step allocated a clean,
independently labelled Boat machine. The operator refused to publish the
restored tree during its executable check. An independent SHA-256 comparison
confirmed that the root-owned Vault binary was correct. Boat CLI 1.0.210 had
returned the command output inside a JSON receipt. The operator had compared
the entire receipt to the expected checksum line. Both data paths remained
absent and the inbound transfer exception was closed.

[PR #26](https://github.com/TogetherWeOwn/omb-boat/pull/26) checks process
success and the structured command result before reading the bounded
standard output. It rejects timeouts, truncated streams, launch failures,
out-of-memory exits and signals. A read-only check at 06:41:35 used the
revised client on the same machine. The executable digest matched and the
operator decoded the staging device and inode. Both destinations were
still absent.

The original operator reviewer reproduced the mismatch and a contradictory
startup reply on the previous version. The corrected operator passed the
same checks, including an interruption after the directory move. All 87
product tests, 19 probe tests and 50 workerd tests passed. The deployed
operator was built from `731de6bf`, merged in `27243ad0`.

| Time | Replacement check |
| --- | --- |
| 06:49:29.969–06:49:47.563 | Retrying on the same machine and journal restored generation 5. The operator verified numeric ownership and the published directory identity and closed the source address exception. |
| 06:49:50.962–06:50:32.579 | The stock runtime started and passed authenticated health checks. |
| 06:51:00.918 | The same Worker and Durable Object received replacement bindings for the new incarnation. Status still reported the paused original writer and the accepted pin. |
| 06:51:11.870 | The operator verified the sole serving deployment and activated the replacement using the acknowledged pause ID and generation 5 digest. Status switched to the new machine. |
| 06:51:14.715 | The bookmark returned the original bot, starter and precise scheduled receipt. The replacement saved a new disabled routine under a distinct ID. Immediate readback matched. |
| 06:52:10–06:52:22 | Chrome 151 on a separate Boat submitted the owner form and reached the same session in two tabs. Both read session and bot data, upgraded a WebSocket with 101 and received a frame. |
| 06:52:17.249 | A separate signed sleep request returned HTTP 409 with the runtime's empty refusal body during browser activity. Signed power reads immediately before and after returned HTTP 200, active and awake. |

The pause lasted 17 minutes 53 seconds including diagnosis, correction,
CI and review. From the corrected recovery retry to application readback
and a new verified write took 104.746 seconds. These are measurements from
one controlled replacement. The original was isolated and retained.
No provider disk was destroyed. The browser test blocked external requests
and nonessential writes. It did not configure a model or a paid service.

The separate owner-access test client initially sent an empty string
body on a GET and received 503 at the landing page. Sending a bodyless
GET fixed the read. The client also had to recognize renewal of the same
secure stock cookie on authenticated JSON responses. It rejects a changed
cookie or a missing security attribute. The corrected client verified
owner access and one bot at 06:54:05 without submitting a routine.

## Second unattended run

All app clients stayed away from the restored Home after the immediate
readback. A separate Rust diagnostic retained the original exercise and
recovery receipts and used the same stock APIs. It made one routine write.

| Time | Observation |
| --- | --- |
| 06:54:15.144–06:54:15.268 | The replacement acknowledged the new one-time routine. A fresh read confirmed its ID and deadline. |
| 07:04:45.555 | A normal stop completed. The exported generation 6 contained the previous effect, the disabled post-recovery write and the new pending routine. |
| 07:09:14.895 | The alarm was due. |
| 07:09:15.440 | Boat opened one new period, 545 ms after the alarm. The Worker recorded one request and one confirmed HTTP 200. |
| 07:16:14.895 | The second scheduled routine was due. |
| 07:16:15.787 | The routine stored its quiet result 892 ms after the deadline and disabled itself. |
| 07:16:40.356–07:16:45.101 | A new unforced stop completed with a snapshot. |
| 07:16:55 | The operator verified generation 7. Its 101,579-byte increment and ancestry restored 349 files off Boat. Both one-run receipts and the disabled recovery write matched. |

The diagnostic waited 30 seconds after the deadline before attempting an
application read. By then the controller had advanced its stop count, alarm
and generation. The diagnostic returned `INCOMPLETE` before sending the
request. The separate restore used the two verified backup pins to compare
the pending routine with its stored result. This checks persistence without
a visitor. It leaves the original client timing assertion incomplete.

An independent reviewer checked all 16 files in the private evidence
bundle and the diagnostic's call order. The schedule, script, identifier
and digest matched across the two restores. The quiet run had zero
failures and the expected state. Both earlier writes were unchanged.
The stock starter advanced its next run by 15 minutes. The controller
still held the original generation 5 activation receipt. The evidence
establishes an unattended wake. It cannot distinguish an alarm callback
from the scheduled reconciliation path.

At 07:26:21.249 a separate authenticated test started a cold visit.
Boat opened a new period at 07:26:22.483. The owner check reached a
valid stock session and read one bot in 7.239 seconds. The Worker
confirmed one more HTTP 200 resume. At 07:26:30.359 a fresh session
read all four routines from the app. It verified the same generation 7
pin, activation, bot, original execution, disabled recovery write, stock
starter identity and second effect at 07:16:15.787. This later read made
no routine writes and left the timed result unchanged.

An independent reviewer then used a separate owner session at
07:28:25.286. This check made no extra resume or stop. All four routines
and the bot passed the same checks. The reviewer compared the effect
timestamp and generation 7 digest with the offline evidence. Both matched.
Boat recorded the next normal stop at 07:38:40.572–07:38:49.120 with
a retained snapshot. At 07:39:45 a new isolated restore through generation
8 recovered 349 files, including all three test records.

## Cloudflare measurements

The queries selected the test Worker and its bound SQLite Durable Object.
The first interval includes earlier failed attempts and browser tests.
The exercise interval includes all activity for these resources, including
the runner's control reads.

| Metric | 04:54:00–06:33:10 | Exercise 05:53:48–06:33:05 |
| --- | ---: | ---: |
| Worker requests | 880 | 303 |
| Worker CPU time in ms | 751 | 211 |
| Worker errors | 0 | 0 |
| Durable Object requests | 906 | 334 |
| Durable Object CPU time in ms | 2,730 | 961 |
| Durable Object duration in GB-s | 13.444 | 4.680 |
| Durable Object errors | 3 | 0 |
| SQLite rows read | 4,234 | 2,160 |
| SQLite rows written | 985 | 128 |

At 05:27 Cloudflare reported one response stream disconnect and one client
disconnect. It recorded one further client disconnect at 05:35. The
aggregate status buckets cannot explain why the connections dropped.
Analytics can lag or use estimates. The storage dataset did not offer an
exact namespace filter. The query did not establish stored bytes, invoice
amount, billing period or a spending cap. See the [usage checks](operations.md#monitor-cloudflare-usage).

From 06:33:10 to 07:25:00 the same resources recorded 603 Worker
requests, 787 ms of Worker CPU, 604 Durable Object requests, 1,009 ms of
object CPU, 2.222 GB-s and 2,689 SQLite rows read and 535 written.
There were four Worker and nine Durable Object errors. The intervals
below distinguish the maintenance period from unattended operation.

| UTC window | Worker | Durable Object |
| --- | --- | --- |
| 06:35, 06:40, 06:45 and 06:50 minute buckets | One cron exception per bucket | One exception per bucket |
| 06:52 and 06:53 minute buckets | Zero errors | Two exceptions and three disconnects |
| 07:04:46–07:16:47, scheduled wake and sleep | 43 requests, zero errors | 51 requests, zero errors |
| 07:25:00–07:29:30, later visitor and independent read | 33 requests, zero errors | 31 requests, zero errors |

The four cron exceptions occurred during an explicit pause. A later
pair of object exceptions coincided with the early owner-client checks.
The aggregate data does not link individual requests to exceptions.
The longer recovery interval includes the scheduled run. The later
visitor window starts at the end of that interval.

The [maintenance change](https://github.com/TogetherWeOwn/omb-boat/pull/28)
addresses the cron exceptions. An independent workerd fixture reproduced
four failing cron events and a failed alarm on the previous build.
With the change, all four cron events and the alarm completed during a
confirmed pause. The controller made zero upstream calls, left the
stored state unchanged and continued to refuse visitors with HTTP 503.
Invalid configuration, malformed pause markers and provider failures
still surfaced. A valid activation restarted normal reconciliation.
All 53 Worker tests passed. A private dry run at 07:41:39 matched the
tested JavaScript and Wasm byte for byte.

The change merged at `3c79ae72`. Cloudflare reported the new version
at 07:42:58.075. A second deployment query confirmed it served 100%
of traffic using the same bindings. Generation 8 and the scheduled
deadline were unchanged while the machine was off. An owner visit at
07:43:22.977 opened one Boat period at 07:43:24.024. The new Worker
confirmed the resume, reached an authenticated session and returned
one bot in 6.938 seconds.
At 07:53:40.695–07:53:48.802 Boat completed another unforced stop.
The generation 9 export added 131,842 encrypted bytes. An isolated
restore at 07:54:07 recovered 349 files and all three test records.

## Independent checks

The [missing lockfile](https://github.com/TogetherWeOwn/omb-boat/actions/runs/52913455881/job/163816176295)
failed in GitHub Actions before any independent review request. The
[corrected job](https://github.com/TogetherWeOwn/omb-boat/actions/runs/52913664428/job/163816858337)
ran all three repository probes. The reviewer separately reproduced the
failure, verified all four crates with the temporary fixture corrected and
checked the final documentation-only change. The manual review sequence is
described in the [review guide](ci-review.md).

The [product CI run](https://github.com/TogetherWeOwn/omb-boat/actions/runs/52913322833/job/163815752359)
exercised six Rust workspaces. Independent replay of the exact resulting
tree for [PR #11](https://github.com/TogetherWeOwn/omb-boat/pull/11)
passed 85 native, 19 probe and 50 workerd tests. The hosted merge reference
predated two documentation files. The final replay included both.

The operator initially rejected the personal inventory supplied by Boat
CLI 1.0.210 during key renewal. The command stopped before recording a
renewal request or issuing a new key. The CLI returned an `apiKeys`
list without the optional catalog.

For [PR #27](https://github.com/TogetherWeOwn/omb-boat/pull/27), the
original operator reviewer tested revision `81252d15` against `3c79ae72`.
The resulting tree was `deead56d51fd6649ff49093738199e541d4c987c`.
The independent offline suite passed 97 product tests, 19 probe tests
and 53 workerd tests. The fixtures covered the interrupted recovery and
incomplete inventory cases found in two earlier reviews. They also
exercised renewal, cancellation, restore, activation and rollback.
The reviewer left live key renewal and manual reconciliation as separate
operator checks.

## Live renewal and release candidate

The [product job](https://github.com/TogetherWeOwn/omb-boat/actions/runs/52926215088/job/163857840600)
and [probe job](https://github.com/TogetherWeOwn/omb-boat/actions/runs/52926215078/job/163857840513)
passed. The merged revision `068ce03d` matched the independently reviewed
tree. Before the live renewal, the operator checked the sources of all
six workspaces against that tree and verified the packaged executables,
Worker JavaScript and Wasm against their recorded digests.

| Time | Observation |
| --- | --- |
| 07:57:33 | The idle machine was off with a completed snapshot, the external generation 9 pin and an included capacity quote. |
| 07:57:38 | The official Boat CLI issued a 30-day key restricted to the same replacement. The operator staged it. The other ten bindings were identical. |
| 07:57:48.321 | Cloudflare recorded the new version. Readback matched the uploaded version and showed 100% of traffic assigned. |
| 07:57:56.179 | One new Boat period began. The Worker confirmed one HTTP 200 resume. The owner check reached a stock session and read one bot in 7.221 seconds. |
| 07:58:14.587 | The operator confirmed the serving version again and completed rotation. A separate inventory read showed the new key and no previous key. |
| 07:58:17 | A fresh owner check after retirement read the bot in 974 ms. The generation and stop and resume counters were unchanged. |

This was a planned rotation with both keys available during cutover.
The interrupted, expired and missing-key paths were tested with fixtures.
No live credential was deliberately lost. The old writer stayed fenced.

The first release candidate is **v0.1.0**. Its runtime and Worker use
the product code in `068ce03d`. The candidate keeps the upstream image
and controller interfaces fixed. The private release record carries the
final Git revision, operator state, deployment version and owner checks.
The measurements here apply only to the disposable Home.
