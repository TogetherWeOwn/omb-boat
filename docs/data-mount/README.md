# Put the whole Home on JuiceFS and R2

`dataMount` defaults to false. Enable it per Home to bind
`/srv/omb-data/data` into the stock container at `/data`. This includes the
Home databases, attachments and workspaces. The optional [files mount](../files.md)
and [container sandbox](../../product/runtime/README.md#container-sandbox)
remain independent. The image and bootstrap variables stay unchanged.

**Choose the recovery point deliberately.** Writeback acknowledges local
writes before all blocks reach R2. Losing the machine during a write can
lose acknowledged changes. Protect the SQLite metadata database, its WAL
and the entire cache together. Keep one writer. Never clear a dirty cache,
run JuiceFS garbage collection against a restored copy, or let two metadata
databases write to the same bucket.

Vault generations contain a compressed metadata dump. They stay small
relative to a 1 PB volume because the blocks remain in R2. Size and dump
time grow with the number of files and chunks. A generation only works
while its referenced blocks still exist. Keep independent, recoverable
copies of those objects for the entire restore window, including objects
later deleted or compacted by JuiceFS. Test recovery from those copies.
A Vault export alone cannot recover a lost bucket.

## Prepare a dedicated machine

Use Ubuntu with systemd, Linux FUSE 3, loop and ext4 support, curl, gzip,
util-linux, sudo 1.9.10 or newer, jq and rsync. Reserve loopback TCP port
9567 for JuiceFS and keep it private. Build the runtime and Vault from
the same reviewed revision with their committed lockfiles. Install both
according to the [runtime instructions](../../product/runtime/README.md),
including Vault's read capability. Update the operator's trusted Vault
binary too. Older Vault binaries reject metadata generations.

Install a verified JuiceFS Community Edition v1.4.2 binary as root at
`/usr/local/bin/omb-juicefs`. Keep its parent and all helper paths under
root control. Run the following in Bash as root from the repository root with
`RUNTIME_BIN` pointing to the release binary directory. Use a fresh cache
image only on a new host. Allow at least 15 GiB for it plus space for
metadata, temporary dumps, the Vault chain, Docker and system operations.

```sh
set -euo pipefail
umask 077
test -c /dev/fuse
losetup -f >/dev/null
test -x /usr/local/bin/omb-juicefs
install -d -m 0700 /var/lib/omb-data /var/cache/ombdata
test ! -e /srv/omb-data
test ! -L /srv/omb-data
install -d -m 000 /srv/omb-data
image=/var/lib/omb-data/cache.img
(set -C; : > "$image")
fallocate -l 15G "$image"
mkfs.ext4 -q -m 0 "$image"
units=product/runtime/data
install -d -m 0755 /usr/local/libexec
install -o root -g root -m 0755 "$RUNTIME_BIN/omb-data-check" \
  "$units/omb-data-snapshot" /usr/local/libexec/
visudo -cf "$units/omb-data-sudoers"
install -o root -g root -m 0440 "$units/omb-data-sudoers" /etc/sudoers.d/omb-data
install -m 0644 "$units/var-cache-ombdata.mount" "$units/omb-data.service" /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now var-cache-ombdata.mount
chmod 0700 /var/cache/ombdata
```

If interrupted, inspect the existing files before continuing. Never repeat
the format steps on an existing image or volume. For disaster recovery,
skip volume creation and go to [Restore](#restore).

## Format a new volume

Create an empty private Standard R2 bucket named `omb-boat-data`. Use a
[bucket-scoped Object Read & Write token](https://developers.cloudflare.com/r2/api/tokens/).
Keep recovery credentials off the machine. Populate `ACCESS_KEY` and
`SECRET_KEY` in a private root shell from protected storage with tracing
disabled. Set `R2_ENDPOINT` to the account's HTTPS S3 endpoint without a
trailing slash. The [JuiceFS capacity](https://juicefs.com/docs/community/command_reference/)
is in GiB, so 1048576 gives 1 PiB of logical capacity. Storage and requests
are billed separately.

```sh
set -euo pipefail
umask 077
meta=sqlite3:///var/lib/omb-data/meta.db
test ! -e /var/lib/omb-data/meta.db
export ACCESS_KEY SECRET_KEY
: "${ACCESS_KEY:?}" "${SECRET_KEY:?}" "${R2_ENDPOINT:?}"
omb-juicefs format --storage s3 --bucket "$R2_ENDPOINT/omb-boat-data" \
  --compress zstd --capacity 1048576 "$meta" omb-boat-data
unset ACCESS_KEY SECRET_KEY
systemctl enable --now omb-data.service
findmnt --mountpoint /var/cache/ombdata
findmnt --mountpoint /srv/omb-data
/usr/local/libexec/omb-data-check --sync | jq -e '.clean == true'
```

The service mounts in the foreground with `--writeback`, a 12288 MiB
cache target and a 10% free-space threshold. It uses `--allow-other` where
supported and [the FUSE option `-o allow_other`](https://github.com/juicedata/juicefs/blob/v1.4.2/cmd/mount_unix.go)
on v1.4.2. The helper requires a dedicated writable ext4 cache, a live
`fuse.juicefs` volume named `JuiceFS:omb-boat-data`, and no nested mounts.
Stop here on any failure. Never populate the underlying mountpoint.

## Migrate and enable

1. Drain ingress under [operator maintenance](../operations.md). Verify
   the current encrypted export, preserve the pin, and wait for any active
   lease to finish. Stop the supervisor and Home. Retain the old config,
   binaries, checksum manifest and stopped container with automatic restart
   disabled. Rename the stopped container so the runtime can create a new
   `omb-boat-runtime-home`. Keep the old data untouched.
2. As root, confirm the verified mount and copy the quiesced data, including
   hidden files, numeric ownership, modes and hard links. For a fresh Home
   create only the empty data directory and let stock Home bootstrap it.

   ```sh
   set -euo pipefail
   /usr/local/libexec/omb-data-check | jq -e '.clean == true'
   mkdir -m 0700 /srv/omb-data/data
   rsync -aH --numeric-ids /home/user/omb/data/ /srv/omb-data/data/
   rsync -aHnci --numeric-ids /home/user/omb/data/ /srv/omb-data/data/
   /usr/local/libexec/omb-data-check --sync | jq -e '.clean == true'
   ```

   Investigate differences. Wait for a clean flush before switching.
3. In the protected `/home/user/omb/runtime.json`, keep the existing
   origins, keys and other settings. Set the following fields.

   ```json
   {
     "dataMount": true,
     "dataDir": "/srv/omb-data/data",
     "stateDir": "/home/user/omb/runtime-state"
   }
   ```

4. Follow the [runtime switch procedure](../../product/operator/README.md#confirm-a-runtime-switch-on-the-same-boat)
   to verify the binaries and start the supervisor behind the ingress
   fence. Docker must report restart policy `no` and exactly one writable
   bind, plus the files bind if enabled. Verify the running PID and
   authenticated health before reopening ingress.

   ```sh
   pid=$(docker inspect -f '{{.State.Pid}}' omb-boat-runtime-home)
   sudo -n /usr/local/libexec/omb-data-check "$pid"
   /home/user/omb/bin/omb-runtime image-info
   ```

   Exercise a sleep, wake and isolated recovery drill before retiring the
   previous data. Keep plaintext dumps and all verification evidence private.

## Sleep and wake

After native consent the runtime journals a lease, pauses Home, then calls
`omb-data-check --sync PID` every 200 ms. Each check calls `syncfs`, reads
loopback metrics and walks `rawstaging` directly and under volume UUIDs.
All reported stage blocks and bytes must be zero. The helper supports
`juicefs_blockcache_stage_blocks` with optional `juicefs_blockcache_stage_bytes`
and [v1.4.2's three staging gauges](https://github.com/juicedata/juicefs/blob/v1.4.2/pkg/chunk/metrics.go).
An unconfirmed check, cancellation or lease expiry prevents a receipt.
Keep Home awake and resolve a persistent backlog or cache space problem.

The root helper uses [JuiceFS dump](https://juicefs.com/docs/community/command_reference/#juicefs-dump)
with default secret removal. The R2 secret is recorded as `removed`.
It publishes `dump/meta.json.gz` and a root-read copy of
`marker/.omb-cloud-home.json` into a private lease directory (since Linux
FUSE does not forward `CAP_DAC_READ_SEARCH` to the userspace JuiceFS
daemon). Vault captures `dump/` with `--juicefs-data <lease>/marker` and
checks the Home marker against its parent generation. The runtime removes
the staged directory, checks the same paused process and mounts, and rechecks on
archive retrieval and final confirmation. Vault authenticates the dump
and chain. It cannot run SQLite integrity checks on remote blocks.

A matching thaw or lease expiry releases the freeze. A changed mount
closes admission. Keep the cache intact, fence traffic, reconcile any
lease and verify the host mount. Recreate a stale Docker bind under the
fence and restart the supervisor to establish a new mount identity.
Confirm the PID check before reopening traffic.

## Restore

Fence the former writer and confirm it cannot resume. Use an isolated
replacement with fresh local storage and a consistent copy of the bucket
for a drill. Preserve the pinned generation, SHA-256, full chain and key
as described in the [Vault guide](../../product/vault/README.md). The normal
operator restore expects a full Home tree and rejects metadata generations.
Use the explicit metadata restore below in a private directory with an
absent destination, as the owner of the ciphertext and key.

```sh
omb-vault verify --vault "$chain" --key "$key" --generation "$generation" --sha256 "$sha256"
omb-vault restore --juicefs --vault "$chain" --key "$key" \
  --generation "$generation" --sha256 "$sha256" --destination "$private/metadata"
gzip -t "$private/metadata/meta.json.gz"
```

On the replacement, keep Docker and JuiceFS stopped. Transfer the verified
dump privately to root. Load into an empty metadata database as root.

```sh
set -euo pipefail
umask 077
meta=sqlite3:///var/lib/omb-data/meta.db
test ! -e /var/lib/omb-data/meta.db
omb-juicefs load "$meta" "$private/metadata/meta.json.gz"
```

Use [JuiceFS config](https://juicefs.com/docs/community/command_reference/#juicefs-config)
on the isolated host to set the correct bucket, access key and secret key
before mounting. Protect command arguments, process listings and logs.
For a drill use credentials scoped solely to the copied bucket. Never
format the restored volume. Run `systemctl enable --now omb-data.service`,
verify the mount and flush, and check the Home marker, database integrity
and sample attachments against the expected generation. Restore the
runtime configuration and chain, apply the normal replacement fencing
and activation checks, then start Home and verify health under the fence.
Remove temporary plaintext after validation.

## Roll back

Drain and fence again. Stop the supervisor and Home, confirm a clean
`omb-data-check --sync`, and preserve the metadata, cache and bucket.
If writes occurred since migration, copy the quiesced mounted data into
a fresh local directory with sufficient room and verify it before switching.
Use the retained local tree only if it is still current. Restore the local
`dataDir`, remove `dataMount`, and recreate the container with its original
mounts and restart policy. Keep the updated Vault binary for chains that
include metadata generations. Verify health and a new full-volume backup
before disabling the JuiceFS service and cache mount in that order.
