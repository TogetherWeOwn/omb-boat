# Exercise a disposable Home on Boat

Use `omb-acceptance` on the operator's Linux machine after independent review
of the integrated release. Prepare a dedicated, disposable stock personal Home
with one default bot and no model or external messaging credentials. Its
routine list can be empty or contain only the unmodified stock starter,
`Keep an eye on my day`. The drill checks the starter's configuration and
keeps it untouched. Start with the exact Boat sandbox stopped after a completed
normal stop. The stopped sandbox must have a snapshot.
Reserve included Boat capacity for the drill and keep other clients off the
bookmark. Use an operator clock synchronized to UTC. The deployed edge must
enforce zero-cost admission on each real resume.

## Set up the operator files

Build with Rust 1.89 or newer, a C toolchain, and CMake for the TLS dependency.
Use the official Boat CLI and its normal operator authentication for read-only
machine and limit checks. Set the CLI's wallet scope to the one used by the edge.
Install a separate Boat key scoped to `sandbox.read` on the dedicated sandbox.
The drill uses that key only for the [wake ledger](https://docs.boat.dev/api/reference/sandboxes/list-sandbox-periods)
and [stop receipts](https://docs.boat.dev/api/reference/sandboxes/get-stop).

```sh
cargo build --release --workspace --locked --manifest-path product/acceptance/Cargo.toml
install -d -m 700 /private/drill-state
```

Create `/private/drill.json` with mode 0600 in the operator's private directory.
Set these keys in that file. Keep the file, the state directory and their
parent directories on operator storage independent of Boat and outside Git.

| Key | Value |
| --- | --- |
| `syntheticTarget` | `true` for the reviewed, disposable stock Home |
| `publicOrigin` | The deployed bookmark's exact HTTPS origin, with no trailing slash |
| `ownerEmail` | The synthetic Home's configured owner address |
| `ownerKey`, `exportKey` | The edge login key and the separate private export key |
| `boatCli` | Absolute path to the verified official Boat executable |
| `boatMachineId` | Exact dedicated Boat sandbox ID |
| `boatProjectLabel`, `boatTaskLabel` | Exact values of the sandbox's `project` and `task` labels. The operator uses `omb-boat` and `personal-home` |
| `boatIncarnationLabel` | The operator-assigned UUID from the exact sandbox's `omb-incarnation` label |
| `boatHoldFile` | The absolute path to the operator host's Boat hold list. On the shared host this is `~/.local/state/boat-clean/keep` with the home directory expanded |
| `boatReadKey` | A scoped, read-only key for the exact Boat sandbox |

## Exercise the bookmark and unattended routine

Use an empty state directory for each exercise. Allow about 55 minutes. The
drill fixes a 65-minute deadline at startup.

```sh
product/acceptance/target/release/omb-acceptance exercise /private/drill.json /private/drill-state --confirm-owned-synthetic
```

The three Boat labels must resolve to exactly one owned personal sandbox.
The Boat info reply must confirm the same ID and labels. The export-key-only
status must identify the exact active `boatMachineId`. Before visiting the
bookmark, the drill checks holds and an included-capacity quote. The quote
must show paid continuation disabled, three included starts per rolling
window, and at least 35 minutes left in the current billing period. The
first exercise preflight also requires a free slot, a zero-dollar start,
and an hour of headroom. Once Boat confirms the target is ready, that
target can occupy the last slot. Its quote can report an explicit null
next-start price when starts are refused at full capacity. A positive
price still fails. The quote is observational. The edge checks capacity
again before every resume. The drill verifies anonymous admission while the sandbox is off.
Two concurrent login clients each load the bookmark and read their own stock
Home owner session.

The drill saves a once-only native routine due 28 minutes after creation. Its script
returns a unique state value. The drill watches the exact Boat sandbox and the
read-only edge status through sleep and alarm wake. The armed alarm must match
the routine's deadline minus the edge's seven-minute wake lead. Before
the cold visit and after the final stop, a stock background alarm is valid
only if it is absent or strictly later than the fixed 65-minute deadline.
The drill reads
the app after the due time and after Boat reports the sandbox ready. The
routine's persisted run timestamp must fall before that first app read. The
routine must record one quiet execution and disable itself. The drill waits
for the next stop and saves the committed backup pin. Each wake must appear once in the Boat ledger and the edge counters.

For each shutdown the drill reads the exact stop ID from Boat CLI info while
the sandbox is off. It independently reads the stop receipt for that machine
and saves both observations in the private drill state. A completed, unforced
receipt must start after the write acknowledgement and the last pre-dispatch
sample, and finish before the off observation. A ledger period may omit its
stop ID. In that case the drill still requires the separate stop receipt and
the matching edge counter. If the period includes a stop ID or request time,
it must agree with the receipt. Stop IDs must differ between the two shutdowns.

Official Boat samples closed the billed period 35 and 121 milliseconds before
the corresponding stop request. The drill allows a period to close up to 250
milliseconds before the request. The closed period must still precede stop
completion. That tolerance does not apply to the write acknowledgement or
off observation.

On success the output begins `PASS exercise`. The private checkpoint contains
the accepted pin and exact routine receipt. `INCOMPLETE` identifies where the
drill lost or rejected evidence. Keep the private state for diagnosis. An
interrupted exercise requires a new disposable target and empty state directory
because a routine write may already have reached the app.

A verified pre-write rejection is a separate case. Preserve the old directory
and its output. The original `the synthetic Home already has routines` failure
from the older drill, or an `exercise.prewrite-rejected` record from this
version, identifies a baseline rejection before any acceptance routine POST.
When the exact prior run and target are verified, a new exercise can start on
that same disposable target after it returns to a fresh cold baseline with zero
acceptance routines. Use a new empty state directory. A timeout, lost response,
or unknown prior outcome cannot establish a pre-write rejection.

## Verify the controlled replacement

Give the accepted pin to the operator through the private handoff. The
operator independently exports and verifies that pin, fences the original,
restores a clean replacement, and activates it at the same origin. Use a new
protected config with the replacement's exact Boat ID, its new
`boatIncarnationLabel`, and its scoped read-only key. Keep the project and task
labels, owner and export credentials, and original state directory. The retired
sandbox can keep its own incarnation label and remain on Boat.

Configurations and exercise receipts created before incarnation tracking
need a fresh exercise on an empty state directory for this version.

```sh
product/acceptance/target/release/omb-acceptance recovery /private/replacement.json /private/drill-state --confirm-owned-synthetic
```

The drill checks the replacement and the original pin before logging in.
Recovery has its own fixed ten-minute window. A background alarm inside
that window blocks recovery. The drill
reads the exact restored receipt through the bookmark, including confirming the
stock starter is still present in its original configuration if the exercise
recorded one. It writes and reads back a new disabled routine on the replacement. If the write reply was lost,
rerun the same command against that replacement. The drill can confirm the
existing exact write by reading it. If the replacement has gone idle, wait
for the operator to confirm it is ready again before retrying. An absent,
duplicate, or changed write leaves the result incomplete.

The caller supplies the controlled replacement and independent fencing evidence.
This drill verifies the app data present in the accepted backup and one new
app write. It does not measure loss between backups, test WebSockets, or
exercise active-work shutdown refusal. It relies on the operator to keep the
bookmark free of outside traffic during the unattended interval. Use separate
release checks for the remaining behavior.

## Check the CLI with synthetic fixtures

```sh
cargo fmt --all --check --manifest-path product/acceptance/Cargo.toml
cargo test --workspace --locked --all-targets --manifest-path product/acceptance/Cargo.toml
cargo clippy --workspace --locked --all-targets --manifest-path product/acceptance/Cargo.toml -- -D warnings
```

The fixtures cover old and replacement state, interrupted writes, and
impossible successes including duplicated resumes, missing normal stops,
reused or guest sessions, and a receipt produced at the first app read.
They use no Boat account, deployment, browser, or stock Home.
