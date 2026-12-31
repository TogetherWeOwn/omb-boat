# Run the timer on an always-on host

Use a separate Linux host with a synchronized clock. The timer runs in the
foreground without OMB or visitor traffic. It has no schedule database or
machine power controls.

1. Build on Linux with stable Rust. From the repository root, run

   ```sh
   cd probes/timer
   cargo build --release --offline --locked --target-dir target
   ```

2. Copy `target/release/timer` to `/opt/bin/timer` on the always-on host.
   Install the separate alarm CLI and wake receiver there. Give the service
   account permission to execute all three programs and access the same
   persistent alarm directory as the writer. Keep the executable paths
   outside that writable directory.

3. Configure your supervisor to start the following command at boot, restart
   it on failure, and capture stderr. Replace the example paths with your
   own. Both commands must be absolute executable paths.

   ```sh
   /opt/bin/timer /opt/bin/alarm /var/lib/alarm /opt/bin/wake
   ```

4. Check `/opt/bin/alarm /var/lib/alarm status` and monitor the timer's
   stderr for exhausted records, malformed output, timeouts, and command
   failures. Correct records through the alarm system. The timer continues
   polling and reports a repeated diagnostic once until it changes or clears.

The timer runs `alarm DIR status` on startup and after every wait. It sleeps
up to 500 ms between checks to pick up cancellations and atomic replacements.
An armed record shortens the wait to AT. A retry uses AFTER instead. When
due, the timer runs `alarm DIR due G AT NOW WAKE` with the original generation
and AT. All times are Unix milliseconds. Alarm owns claims, duplicate
suppression, and retry decisions, including races with a changed record.

The timer sets `ALARM_SHOW_RECOVERY=1` for status. After three attempts,
it waits until the saved recovery deadline and calls
`alarm DIR recover G AT NOW WAKE`. Alarm checks that the same request is
still current and saves the next delay before dispatch. Run the receiver
drain periodically to process queued keys.

From the repository root, run `sh probes/timer/tests/recovery.sh` to
interrupt all three sends before enqueue, restart the timer with the real
receiver, and check that replay produces one fake controller effect.

The timer allows two seconds for status and seven seconds for due, including
the receiver's five seconds. On timeout it kills the command's process group.
Keep the receiver in that group. Configure the supervisor to stop the whole
service, including children, on shutdown.
