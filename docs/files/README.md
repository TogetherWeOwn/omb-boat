# Provision the R2 files volume

Use one private Standard R2 bucket named `omb-boat-files` in your own
account. Give the mount [Object Read & Write](https://developers.cloudflare.com/r2/api/tokens/)
on this bucket only. Keep public access off. Keep the S3 credentials in a
root-only copy of [rclone.conf.example](rclone.conf.example) at
`/etc/omb-files/rclone.conf` (0700 parent, 0600 file). Keep a recovery copy
away from the machine. Never pass the key on a command line or store it
inside Home, its backup, or the container.

The units below target Ubuntu with systemd, FUSE 3, loop support, and the
pinned image's `maus` UID and GID 1001. Verify those IDs when updating
the image. Install [signature-verified rclone](https://rclone.org/release_signing/)
as root at `/usr/local/bin/omb-rclone`. This layout was tested with
v1.76.1 on amd64. Validate a bucket listing before enabling the mount.

## First install on an empty host

Run the following as root from this directory. The cache filesystem is
created **once**. Never format an existing image. If interrupted, inspect the
image and any pending writes before resuming the install.

```sh
set -eu
umask 077
omb-rclone size --config /etc/omb-files/rclone.conf files:omb-boat-files --json
test -c /dev/fuse
losetup -f >/dev/null
test "$(df -B1 --output=avail /var/lib | tail -1)" -gt 27917287424
test ! -e /srv/omb-files
test ! -L /srv/omb-files
install -d -m700 /var/lib/omb-files /var/cache/ombfiles
install -d -m000 /srv/omb-files
image=/var/lib/omb-files/cache.img
(set -C; : > "$image")
truncate -s 10G "$image"
mkfs.ext4 -q -m 0 "$image"
install -m644 var-cache-ombfiles.mount omb-files.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now omb-files.service
findmnt --mountpoint /var/cache/ombfiles
findmnt --mountpoint /srv/omb-files
```

The sparse image sets a hard 10 GiB ceiling. The 26 GiB preflight leaves
more than 15 GiB outside it on a fresh install. Monitor actual host free space
as Home grows. rclone targets 8 GiB with at least 1 GiB free inside the
cache, polls every 10 seconds, and starts write-back five seconds after
close. Open files and pending uploads can exceed either soft target.
Writes can fail with ENOSPC. Use smaller batches or stream very large files
directly into a **separate** staging bucket. Budget for metered storage and
operations. See [R2 limits](https://developers.cloudflare.com/r2/platform/limits/)
and [VFS caching](https://rclone.org/commands/rclone_mount/#vfs-file-caching).

## Enable and verify

Follow the [runtime host contract](../files.md) and stage both release
binaries. Before switching an existing Home, drain it, pause ingress
using the [operator](../operations.md), and verify a current encrypted export.
Do not interrupt an active turn or an outstanding backup lease. Retain the
previous stopped container, runtime configuration, checksum manifest and
executable as a set. Keep automatic restart off on the retained container.
When changing the runtime binary on the same machine, follow the
[operator switch procedure](../../product/operator/README.md#confirm-a-runtime-switch-on-the-same-boat)
to verify the pause and record the changed digest. Stop the old supervisor
and free the container name before switching. Preserve the existing
origins and data directory when enabling `filesMount`. Start the new
supervisor and verify the running container before resuming ingress.

```sh
container=omb-boat-runtime-home
pid=$(docker inspect -f '{{.State.Pid}}' "$container")
/usr/local/libexec/omb-files-check "$pid"
docker exec -u 1001:1001 "$container" test -w /mnt/omb-files
```

Use a new subdirectory under `/mnt/omb-files` as a working folder for
large ordinary files. Keep live Git checkouts, internal bot memory, tool
state, chat attachments that require hard links, journals, and databases on
local disk. Never mount over the application state or cache directories.
Test a unique new file as the app user. While the writer is open or queued,
expect `clean: false` or a refusal. After closing, compare a direct
`omb-rclone cat --config /etc/omb-files/rclone.conf files:omb-boat-files/PATH`
hash to the original. Verify the next planned sleep and cold wake.

## Failure and recovery

- If the cache fills, close writers, let the queue drain and check the helper
  and systemd unit. Retain both `vfs` and `vfsMeta`. Never clear dirty cache
  files or change the remote while recovering uploads.
- On a daemon restart the original bind can point at a dead FUSE connection.
  Wait for uploads to drain, confirm the new host mount, and restart Home in
  a maintenance window to bind it again. A helper failure must block planned
  sleep. This cannot prevent power loss, provider TTL expiry or a forced stop.
- If the machine is lost, fence the former writer before attaching a new one.
  Provision a fresh cache, reattach the same bucket, install the helper, set
  `filesMount` before first Home start and restore the verified local-state
  generation. Check both stores separately before opening traffic. The operator
  generates a local-only runtime configuration by default.
- To roll back, first confirm uploads have reached R2 and retain a separate
  copy of anything needed locally. Pause and drain, stop the new supervisor
  and container, restore the previous set, confirm the reverse runtime switch
  if the upgrade was recorded, and check local readiness before resuming.
  Leave the bucket and cache intact. A rollback of the local state
  does not rewind R2. The live bucket is independent storage and provides no
  historical recovery of overwritten or deleted files by itself.
