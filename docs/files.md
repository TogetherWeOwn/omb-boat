# Optional Home files mount

Set `"filesMount": true` in `runtime.json` only after [provisioning the host](files/README.md). Omitting it leaves the default single `/data` bind (Docker uses `unless-stopped` only when `filesMount`, [JuiceFS `dataMount`](data-mount/README.md), and the [container sandbox](../product/runtime/README.md#container-sandbox) are all off). Files-enabled containers require writable binds at `/data` and `/mnt/omb-files` (`/srv/omb-files`) with restart policy `no`.

## Host contract and planned sleep

Host requires a dedicated writable ext4 mount at `/var/cache/ombfiles`, a live writable `fuse.rclone` mount (`omb-boat-files`) at `/srv/omb-files`, and root-only RC socket `/run/omb-files/rc.sock`. Permit only passwordless sudo for `/usr/local/libexec/omb-files-check [PID]` (positive integer PID).

`omb-runtime` verifies the host mount and container bind before sleep consent, around Docker pause and Vault capture, and on archive reads. Dirty VFS metadata, queued/active/errored uploads, symlinks, or helper failures block sleep and trigger thaw rather than stopping with unflushed writes.
