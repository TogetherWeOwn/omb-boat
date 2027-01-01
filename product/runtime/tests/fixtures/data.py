#!/usr/bin/env python3
"""Synthetic JuiceFS helper for the runtime tests."""
import json
import sys
import time
from pathlib import Path

root = Path(__file__).parent
state = root / "docker.json"
home = json.loads(state.read_text())["state"] if state.exists() else None
args = sys.argv[1:]
if Path(__file__).name == "omb-data-snapshot":
    lease, dest = args
    dest = Path(dest)
    assert dest == root / "state/meta-snapshots" / lease
    assert home["Paused"] and (root / "data-flushed").exists()
    for path in [dest.parent, dest]:
        assert path.stat().st_mode & 0o777 == 0o700 and not path.is_symlink()
    with (root / "data-dumps").open("a") as log:
        log.write(lease + "\n")
    dump_dir = dest / "dump"
    marker_dir = dest / "marker"
    control = root / "dump-mode"
    mode = control.read_text() if control.exists() else ""
    if mode == "fail":
        sys.exit(1)
    if mode == "stall":
        time.sleep(20)
    dump_dir.mkdir(mode=0o700)
    marker_dir.mkdir(mode=0o700)
    output = dump_dir / "meta.json.gz"
    marker = marker_dir / ".omb-cloud-home.json"
    marker.write_bytes(b'{"machineId":"synthetic"}')
    marker.chmod(0o600)
    if mode == "link":
        output.symlink_to(root / "runtime.token")
    else:
        output.write_bytes(b"" if mode == "empty" else b"synthetic dump")
        output.chmod(0o600)
    sys.exit(0)

sync = args[:1] == ["--sync"]
if sync:
    assert home["Paused"]
    args.pop(0)
phase = "host"
if args:
    assert home["Running"] and args == [str(home["Pid"])]
    phase = "paused" if home["Paused"] else "running"
with (root / "data-checks").open("a") as log:
    log.write(("sync " if sync else "") + phase + "\n")
control = root / ("data-" + phase)
mode = control.read_text() if control.exists() else ""
if mode == "unavailable":
    sys.exit(1)
if mode == "malformed":
    print("{}")
    sys.exit(0)
if sync:
    (root / "sync-entered").touch()
    if mode == "drain":
        control.unlink()
        mode = "dirty"
    if mode != "dirty":
        (root / "data-flushed").touch()
print(json.dumps({
    "mounts": {"fuse": {"id": 33 if mode == "changed" else 30, "device": [0, 65]},
               "cache": {"id": 31, "device": [7, 2]}},
    "clean": mode not in ("dirty", "drain")
}))
