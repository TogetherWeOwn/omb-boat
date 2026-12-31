# What the Boat pilot proved

This report covers the early pilot. The [later acceptance record](live-acceptance.md)
includes the unattended run, recovery and new writes on the replacement.

The December 31, 2026 pilot used a dedicated personal sandbox and synthetic
data. The corrected runtime restored owner access in 45 seconds after a
fresh-machine resume. A disposable Cloudflare Worker now fronts a second
Home. At this point both live drills and independent verification were pending.

## What ran

The pilot used the stock image from the [compatibility record](compatibility.md)
at digest `sha256:34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767`.
It had a new volume and identity, outbound networking and no inherited
environment. Boat CLI 1.0.210 managed the machine. Times below are UTC.

| Time | Observation | Scope |
| --- | --- | --- |
| 03:45 | A signed idle request returned 200 with the deadline of a one-time routine. Home had earlier refused sleep with 409 during the wake guard. | [Stock pilot at c112a61](https://github.com/TogetherWeOwn/omb-boat/commit/c112a61b01398d9e11520ec213bdff42c7793dd7) |
| 03:47:47 | A timer on the running VM restarted the stopped container. Home persisted one quiet receipt before the first post-wake HTTP request. | The timer exercised the stock scheduler while the VM stayed on. |
| 03:58 | A second fresh Home behind the runtime refused an anonymous session with 403. Signed browser pairing, cookie redemption and session readback returned 200. The owner read the default bot. | [Home adapter at 483ff8a](https://github.com/TogetherWeOwn/omb-boat/commit/483ff8a4605b6a848fead577f89a0622176b43c1) and [runtime at a4dd9be](https://github.com/TogetherWeOwn/omb-boat/commit/a4dd9be310b983b36fe800c760cca5f15e9296ab) |
| 04:00 | Native consent changed the deadline from the earlier power read. The runtime paused Docker, captured 13,408,459 encrypted bytes, confirmed the lease and thawed Home. | [Vault at 72bd1fe](https://github.com/TogetherWeOwn/omb-boat/commit/72bd1feecb1862d30b4df91cd36dea17b4456193). See the later correction in [#13](https://github.com/TogetherWeOwn/omb-boat/pull/13). |
| 04:00:58 | The first restore failed because the staging directory belonged to the runtime user. With private root-owned staging the restore recovered 334 files, the same identity marker bytes and data directory owner 1001 with mode 0700. | This was a separate destination on the same VM. |
| 04:01 | The managed HTTPS port returned 404 without a port cookie. Boat issued a cookie on a 302. A request with only that cookie reached the runtime and returned 401. | The runtime requires its own credential. Use Boat's issued cookie. |
| 04:04:37 | The second generation contained 96,401 encrypted bytes. Both generations verified as a chain. Both ciphertexts matched their digests after transfer to another machine. The lease was still valid at the last check before stop. | Only ciphertext and receipts went off the VM in this test. The pilot key stayed on the VM. |
| 04:04:46 | Boat completed the stop with a verified snapshot. The CLI showed `stopped`, a completed stop operation and an available snapshot. | This stop used the CLI after signed consent. |
| 04:06:30–04:07:06 | A fresh-machine resume reached provider readiness in 36 seconds. The Docker daemon was still starting. The first container lookup timed out and a second attempt failed to create the container. | The bind-mounted data survived. The image was absent. |
| 04:08:43–04:09:50 | A manual pull of the pinned digest followed by runtime start restored signed owner access and the default bot. | This was an assisted recovery on the same sandbox ID. |
| 04:16–04:17 | The third encrypted generation contained 535,532 bytes. The pilot checked the lease before stopping. Boat completed the snapshot and reported the sandbox as archived. | The CLI described this state as `stopped`. All three encrypted generations matched their recorded digests outside the VM before resume. |
| 04:23:59–04:24:44 | A second fresh-machine resume reached provider readiness in 4 seconds. The runtime started without a manual pull. Signed pairing, redemption and the owner session returned 200. The owner read the default bot 45 seconds after dispatch. | [Runtime at be947b9](https://github.com/TogetherWeOwn/omb-boat/commit/be947b9a6a5f24cba3959b13679156817d8f2192). The CLI initiated the resume and runtime start on the same sandbox ID. |
| 04:27 | All three generations verified after resume. The data directory retained owner 1001 and mode 0700. The previously issued port cookie still reached the runtime, which refused the request without its own credential with 401. | [Vault at cf79e5d](https://github.com/TogetherWeOwn/omb-boat/commit/cf79e5d86833752a494b41954a0e571dbff3a77a). The key was still on the same disk. |

## An installation on a second sandbox

The second sandbox started from an empty operator journal. It had a new
synthetic identity. This tested the installer separately from disk recovery.

The official CLI returned a successful limits document without the HTTP
API's `ok` field. The first operator rejected it. The [corrected operator](https://github.com/TogetherWeOwn/omb-boat/commit/32e1fdca31256696da224ac722e4bbb82c428480)
accepted that shape and still rejected a positive next-start charge, an
explicit failure and malformed success values.

| Time | Observation |
| --- | --- |
| 04:35:39 | The operator created a dedicated machine. SCP failed because the SSH control socket path exceeded the local platform limit. The temporary single-host transfer exception closed. |
| 04:36:41–04:36:48 | A shorter local path to the same signed-in CLI profile preserved the original hold list. The installer reused the machine, staged the binaries and verified Boat-only inbound access. |
| 04:37:03–04:38:32 | Operator start pulled the pinned stock image and verified Home health through the private port in 89 seconds. Docker reported a running, unpaused container. The Home data directory had owner 1001 and mode 0700. |
| 04:39–04:40 | Boat issued a scoped key for that machine. The operator refused the provider's UUID key record ID because it expected a different format. The provider's read-only periods endpoint returned HTTP 200 and one period. |

The [operator correction](https://github.com/TogetherWeOwn/omb-boat/commit/9cc12467c4ea066cf67e4bccb5f4f7f9177e2b83)
accepted that same key after checking its scope and the provider record.
The test Home received no model or messaging credentials.

## Worker integration

| Time | Observation |
| --- | --- |
| 04:42 and 04:46 | Two concurrent requests through local workerd reached the real Boat Home. Each signed owner login obtained a different stock session. Both loaded the app and read the same default bot. Neither required a resume. |
| 04:47 | A non-author reproduced an old activation clearing a newer maintenance pause. The [Worker](https://github.com/TogetherWeOwn/omb-boat/commit/cae5e93918ad0eed05e173ced049e57d78a86393) and [operator](https://github.com/TogetherWeOwn/omb-boat/commit/2783f8983cc24d1302ae56111421cada7c40b3d7) now require the current pause ID. |
| 04:52 | The Boat periods API listed two intervals closed by manual stops but omitted the stop IDs. Both operations had separate completed, non-forced receipts. The meter closed 121 ms and 35 ms before the respective request timestamps. Capture the individual operation before the next wake. |
| 04:54:29 | Cloudflare accepted the test Worker with the [Home adapter](https://github.com/TogetherWeOwn/omb-boat/commit/6089660f691dfaee3554eed0ecf9c4167e0758e0) and a new SQLite Durable Object. The Wasm matched the local package. All 43 workerd tests passed. |
| 04:54:36 | The deployed root returned 401 with the owner form. Anonymous status returned 403. Authenticated status returned 200, identified the correct test machine and reported zero resumes and stops. |

## First deployed cold visit

| Time | Observation |
| --- | --- |
| 04:57:07 | Boat stopped the pilot at its expiry time and retained a snapshot. The CLI did not expose a completed stop operation for this expiry. |
| 04:58:02–04:58:08 | Two concurrent owner logins through the same Cloudflare bookmark obtained distinct stock sessions and loaded Home. Boat recorded one new period starting at 04:58:04.444. |
| 04:58:08 | The Worker had recorded one resume request and zero acknowledgements. The trial stopped before creating a routine. |
| 05:06:39 | The Worker extended the machine deadline to 05:21:39 while Home was still awake. |

The two sessions and the provider period establish one shared wake. The
missing acknowledgement keeps this trial incomplete. A controlled test
showed that the Worker could discard a successful HTTP status while reading
an oversized response body. The first deployment did not record the status,
so the cause of the live discrepancy remains unknown.

The [next Worker](https://github.com/TogetherWeOwn/omb-boat/commit/354eee878e8edbc81d243906b08851c0d272d21a)
reads the resume status directly and reports it through the authenticated
operator endpoint. All 45 workerd tests passed, including a large unused
body and a retry after an activation reply was lost.

## First automatic sleep through Cloudflare

| Time | Observation |
| --- | --- |
| 05:08:42.057 | With both clients gone, the controller reported generation 1 and one stop request. It had scheduled a wake at 10:47:33.883. |
| 05:08:52.105 | Boat completed a normal stop with a snapshot. CLI state was `stopped` and API state was `archived`. The info summary omitted the request time. The separate operation receipt supplied both timestamps and confirmed the stop was unforced. |
| 05:08:58 | The operator exported 13,746,421 encrypted bytes. Vault verified the independent pin and contents on the control machine. |
| 05:09:42 | Cloudflare sent all test traffic to the new Worker. The same Durable Object retained the generation, machine binding, counters and exact alarm. Anonymous access left the machine off. |
| 05:10:35 | Vault restored 345 files totaling 13,678,263 bytes on a separate temporary filesystem. The volume root had owner and group 1001 and mode 0700. |

Two ordinary-user restore attempts failed while restoring ownership.
The successful test used a private mount namespace, a temporary in-memory
filesystem and sufficient privileges to restore numeric owners. Keep the
verified encrypted files, independent pin and key outside that filesystem.
This check establishes file recovery. A replacement must still open Home
and serve the restored state.

## Cold return and the stock starter

The [next controller](https://github.com/TogetherWeOwn/omb-boat/commit/03bf88f0d085d79d8dd6c5869b7bf1a60928238c)
retained the same generation and alarm. An independent upgrade test had
found that a legacy activation without a pause ID could make status
unavailable. The reader now handles that earlier format. New activation
requests still require an exact current pause ID.

| Time | Observation |
| --- | --- |
| 05:18:58 | After more than ten minutes off, the acceptance runner verified the stopped snapshot, anonymous admission and a fresh included-capacity quote. |
| 05:19:01.980 | Boat recorded a single new period for two concurrent clients. The Worker recorded one additional request, HTTP 202 and one additional acceptance. Both clients reached the stock Home with distinct current owner sessions. |
| 05:20 | The runner rejected the baseline before submitting its routine. It had expected an empty routine list. |
| 05:20–05:21 | A separate read found a single unmodified starter routine on the default bot. Its creation and update timestamps matched. Its interval did not predict the signed power deadline. |
| 05:28:07 | A read-only check with the [updated acceptance code](https://github.com/TogetherWeOwn/omb-boat/commit/7171d1fac82c0b19e8a13ba436097d8abaa789c8) matched exactly that starter and no other routines. |

Preserve the starter, the failed run and its original files. The explicit
baseline rejection occurred before the only routine write. A timeout or
an unknown write outcome does not establish that fact. A new cold exercise
must still demonstrate an exact alarm for its test routine and an unattended
execution before the first application read.

## Real browser login

The operator used the same separate, private Boat machine with sandboxed
Chrome 151 for both attempts. The first client saw the login page at 05:25:35.
Submitting the form returned 403. The original form document sent a
`no-referrer` policy. A browser can send an opaque Origin in that case.
The HTTP client had explicitly supplied the expected Origin.

The [form correction](https://github.com/TogetherWeOwn/omb-boat/commit/d3dda0ab8b4e8ccfc4d21efdc6167cd9fe0cd340)
sets `same-origin` on that page. Requests with missing, null or other
origins still fail. All 47 workerd tests passed. Cloudflare accepted the
test build at 05:27:37 without changing the saved controller state.

At 05:27:47 the browser repeated the test. The owner form returned 303.
The first tab and a fresh tab each loaded the app script, read the session
and bots, and received a WebSocket frame after a 101 upgrade. Both secure
cookies and the same stock session survived the second navigation. The
test took 13.14 seconds. It used a warm Home and restricted browser
requests. It did not exercise external integrations or a paid model.

## Metering evidence

From 04:54:00 through 05:16:01 UTC, Cloudflare analytics attributed 59
Worker requests and 147 CPU-ms to the pilot. Its Durable Object reported
29 requests, 798 CPU-ms, 0.731 GB-s, 720 SQLite rows read and 243 rows
written. Neither reported invocation errors. The query did not isolate
stored bytes. The sample predates the browser test. Analytics can lag,
and this interval establishes neither a charge nor a spending limit.

## Checks for the next run

1. Repeat the cold start and shared wake with the final release candidate.
2. Compare independent Boat wake periods with controller receipts. Keep the
   browser closed through the next scheduled wake. Prove a scheduled effect
   existed before the first application read.
3. Use the deadline in the final signed consent. A changed deadline is normal.
   Never dispatch a stop without a verified external generation and alarm.
   The initial 8 MiB archive limit rejected the first real generation.
4. Recover a separately held key and pinned chain on a different sandbox ID.
   Fence the old writer first. Verify the last accepted write, the observed
   loss window and a new durable write through the same bookmark.
5. Have a non-author repeat the release checks against the deployed revision.
   Keep identifiers, credentials, contents and the bookmark out of public logs.
