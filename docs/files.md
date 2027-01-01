# Optional Home files mount

Set `"filesMount": true` in `runtime.json` only after [provisioning the host](files/README.md).
Omitting it or setting it to false preserves the single Home data bind.
Docker uses `unless-stopped` when Files, the [JuiceFS data mount](data-mount/README.md) and the
[container sandbox](../product/runtime/README.md#container-sandbox) are off.
Files-enabled Homes require exactly two writable binds, the usual
`/data` and `/srv/omb-files` at `/mnt/omb-files`, with Docker restart policy
`no`. Vault captures local `/data` or the JuiceFS metadata dump. The runtime refuses mismatched
containers. Changing modes requires a controlled container replacement.

## Host contract

Use a dedicated writable ext4 mount at `/var/cache/ombfiles`, including
`vfs` and `vfsMeta`, and a live writable `fuse.rclone` mount with source
`omb-boat-files` at `/srv/omb-files`. Keep the RC Unix socket
`/run/omb-files/rc.sock` accessible only to root and the service user. The
remote must report `files{HASH}:omb-boat-files` and matching cache paths.
Home must be the sole application writer. Keep other writers off the mount
throughout freeze and stop.

Build both binaries with the [runtime instructions](../product/runtime/README.md).
Install the helper and its parent directories under root control, outside
runtime-writable storage. Permit only these noninteractive sudo invocations
for the supervisor, restricting PID to one positive decimal integer.

```text
/usr/bin/sudo -n /usr/local/libexec/omb-files-check
/usr/bin/sudo -n /usr/local/libexec/omb-files-check PID
```

The first checks the host. The second also checks the running bind's source,
filesystem, mount root and device in `/proc/PID/mountinfo`. PID must have no
sign or leading zeros. The helper uses Linux `openat2`, `statx` mount IDs and
`/usr/bin/curl` for local RC only. It writes no files. Exit 0 returns one JSON
line with `mounts.fuse` and `mounts.cache` (each has `id` and `device` as a
major/minor pair) and boolean `clean`. Nonzero exit, invalid output or a
2.5-second runtime timeout denies the check. Pending writes return
`clean=false` and allow startup and thaw so uploads can drain.

## Planned sleep

The runtime checks files before granting sleep consent, before and after
Docker pause, after capture, on receipt replay and on every archive GET or
HEAD, including the final stop check. Sleep requires stable RC stats, no
queued, active or errored uploads, adequate cache space and explicit
`Dirty: false` for every metadata file, including old remote directories.
Missing metadata, symlinks, malformed records and uncertain checks block
sleep. An open writer can leave dirty metadata even with an empty queue.

A failed capture triggers thaw. If the mount cannot be verified, the
watchdog retries without unpausing onto an unverified bind. After a remount,
reconcile the Home bind and restart the supervisor before admitting traffic.
Keep the cache intact. A stale container bind cannot be repaired by
restarting the supervisor alone.

On a cold wake with a live freeze lease, the supervisor verifies the host
mounts and can recreate a stopped container. It serves thaw while keeping
Home stopped and app traffic blocked. Matching thaw or lease expiry starts
Home and verifies the new bind before admitting traffic. A quick resume can
reuse a receipt only for the same paused process and mounts. Starting thaw
invalidates that receipt even if the supervisor restarts before thaw finishes.
