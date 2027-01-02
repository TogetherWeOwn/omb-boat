# Put the whole Home on JuiceFS and R2

`dataMount` defaults to `false`. Enable it per Home to bind `/srv/omb-data/data` into the container at `/data`. The [files mount](../files.md) and [container sandbox](../../product/runtime/README.md#container-sandbox) stay independent.

**Recovery point**: writeback acknowledges writes before blocks reach R2. Keep one writer, protect the SQLite metadata DB and cache together, and keep independent copies of R2 objects for the full restore window. Vault generations store compressed JuiceFS metadata dumps and require `omb-vault restore --juicefs` plus the retained R2 bucket.

## Prepare host and format volume

Install verified JuiceFS CE v1.4.2 at `/usr/local/bin/omb-juicefs` and build `omb-runtime`, `omb-data-check`, and `omb-vault` from the same revision. Run as root on a fresh host (allow >=15 GiB for the loop cache):

```sh
set -euo pipefail
umask 077
test -c /dev/fuse && losetup -f >/dev/null && test -x /usr/local/bin/omb-juicefs
install -d -m 0700 /var/lib/omb-data /var/cache/ombdata
test ! -e /srv/omb-data && test ! -L /srv/omb-data
install -d -m 000 /srv/omb-data
image=/var/lib/omb-data/cache.img
(set -C; : > "$image")
fallocate -l 15G "$image" && mkfs.ext4 -q -m 0 "$image"
units=product/runtime/data
install -d -m 0755 /usr/local/libexec
install -o root -g root -m 0755 "$RUNTIME_BIN/omb-data-check" "$units/omb-data-snapshot" /usr/local/libexec/
visudo -cf "$units/omb-data-sudoers"
install -o root -g root -m 0440 "$units/omb-data-sudoers" /etc/sudoers.d/omb-data
install -m 0644 "$units/var-cache-ombdata.mount" "$units/omb-data.service" /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now var-cache-ombdata.mount
chmod 0700 /var/cache/ombdata
```

Format a private Standard R2 bucket named `omb-boat-data` (skip on disaster recovery; go to [Restore](#restore)):

```sh
set -euo pipefail
umask 077
meta=sqlite3:///var/lib/omb-data/meta.db
test ! -e /var/lib/omb-data/meta.db
export ACCESS_KEY SECRET_KEY
omb-juicefs format --storage s3 --bucket "$R2_ENDPOINT/omb-boat-data" \
	--compress zstd --capacity 1048576 "$meta" omb-boat-data
unset ACCESS_KEY SECRET_KEY
systemctl enable --now omb-data.service
/usr/local/libexec/omb-data-check --sync | jq -e '.clean == true'
```

## Migrate, sleep, and roll back

1. Pause ingress ([operations](../operations.md)), export and verify the current backup, and stop `omb-runtime` and Home (renaming the old container).
2. Copy quiesced data with `mkdir -m 0700 /srv/omb-data/data && rsync -aH --numeric-ids /home/user/omb/data/ /srv/omb-data/data/` and wait for `/usr/local/libexec/omb-data-check --sync | jq -e '.clean == true'`.
3. Set `"dataMount": true` and `"dataDir": "/srv/omb-data/data"` in `/home/user/omb/runtime.json`.
4. Follow the [runtime switch procedure](../../product/operator/README.md#confirm-a-runtime-switch-on-the-same-boat), then verify the running mount PID (`sudo -n /usr/local/libexec/omb-data-check "$(docker inspect -f '{{.State.Pid}}' omb-boat-runtime-home)"`) and authenticated Home health before reopening ingress.

During sleep, `omb-runtime` pauses Docker, polls `omb-data-check --sync PID` until all staging blocks/bytes are zero, dumps metadata via `omb-data-snapshot`, and captures it with `omb-vault snapshot --juicefs-data`. To roll back, drain and flush (`omb-data-check --sync`), copy quiesced data back to local disk, restore the local `dataDir` and remove `dataMount` in `runtime.json`, recreate the container, and verify health and a full-volume backup before disabling JuiceFS.

## Restore

Fence the former writer. Ordinary `omb-operator recover` expects a full Home tree and rejects metadata generations; decrypt the pinned metadata generation explicitly with `--juicefs` into an absent directory on a clean host with Docker and JuiceFS stopped, and guard against overwriting an existing metadata database:

```sh
set -euo pipefail
umask 077
omb-vault verify --vault "$chain" --key "$key" --generation "$generation" --sha256 "$sha256"
omb-vault restore --juicefs --vault "$chain" --key "$key" \
	--generation "$generation" --sha256 "$sha256" --destination "$private/metadata"
gzip -t "$private/metadata/meta.json.gz"
test ! -e /var/lib/omb-data/meta.db
omb-juicefs load sqlite3:///var/lib/omb-data/meta.db "$private/metadata/meta.json.gz"
```

Configure the R2 bucket credentials with `omb-juicefs config`, start `omb-data.service`, verify the mount and data, then complete normal replacement activation.
