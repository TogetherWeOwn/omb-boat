# Provision the R2 files volume

Create a private Standard R2 bucket named `omb-boat-files` with a bucket-scoped Object Read & Write token stored in a root-only copy of [rclone.conf.example](rclone.conf.example) at `/etc/omb-files/rclone.conf` (0700 parent, 0600 file). Install signature-verified rclone at `/usr/local/bin/omb-rclone` (targets Ubuntu, FUSE 3, loop ext4, `maus` UID/GID `1001`).

## First install on an empty host

Run once as root from this directory (never reformat an existing `cache.img`):

```sh
set -eu
umask 077
omb-rclone size --config /etc/omb-files/rclone.conf files:omb-boat-files --json
test -c /dev/fuse && losetup -f >/dev/null
test "$(df -B1 --output=avail /var/lib | tail -1)" -gt 27917287424
test ! -e /srv/omb-files && test ! -L /srv/omb-files
install -d -m700 /var/lib/omb-files /var/cache/ombfiles
install -d -m000 /srv/omb-files
image=/var/lib/omb-files/cache.img
(set -C; : > "$image") && truncate -s 10G "$image" && mkfs.ext4 -q -m 0 "$image"
install -m644 var-cache-ombfiles.mount omb-files.service /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now omb-files.service
findmnt --mountpoint /var/cache/ombfiles && findmnt --mountpoint /srv/omb-files
```

## Enable and verify

Under a paused Worker ([operations](../operations.md)) and [runtime switch procedure](../../product/operator/README.md#confirm-a-runtime-switch-on-the-same-boat), stop the supervisor and container, set `"filesMount": true` in `runtime.json`, start the updated supervisor, and verify:

```sh
pid=$(docker inspect -f '{{.State.Pid}}' omb-boat-runtime-home)
/usr/local/libexec/omb-files-check "$pid"
docker exec -u 1001:1001 omb-boat-runtime-home test -w /mnt/omb-files
```

Keep SQLite databases, journals, and hard-linked attachments on local `/data`; use `/mnt/omb-files` only for ordinary files. Never clear dirty cache files (`vfs`/`vfsMeta`) while uploads are pending. On daemon restart, drain uploads and restart Home during maintenance to rebind FUSE.
