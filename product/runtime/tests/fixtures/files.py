#!/usr/bin/env python3
"""Synthetic sudo/helper boundary. Never contacts Docker, FUSE or rclone."""
import json
import sys
import time
from pathlib import Path

root = Path(__file__).parent
if sys.argv[1:] == ["-n", "/usr/local/libexec/omb-sandbox-check"]:
    with (root / "sandbox-checks").open("a") as log:
        log.write("check\n")
    if (root / "sandbox-fails").exists():
        sys.exit(1)
    if (root / "sandbox-fails-after-create").exists() and (root / "docker.json").exists():
        sys.exit(1)
    (root / "sandbox-loaded").touch()
    sys.exit(0)
cold_wake = (root / "cold-wake").exists()
assert sys.argv[1:3] == ["-n", "/usr/local/libexec/omb-files-check"]
state = root / "docker.json"
phase = "create"
if state.exists():
    home = json.loads(state.read_text())["state"]
    phase = "paused" if home["Paused"] else "running" if home["Running"] else "start"
if len(sys.argv) > 3:
    assert phase in ("running", "paused") and sys.argv[3:] == [str(home["Pid"])]
elif phase in ("running", "paused"):
    phase = "host"
with (root / "checks").open("a") as log:
    log.write(phase + "\n")
control = root / phase
if phase == "paused" and (root / "after-capture").exists() and (root / "capture-attempts").exists():
    control = root / "after-capture"
mode = control.read_text() if control.exists() else ""
if mode == "slow":
    (root / "helper-waiting").touch()
    time.sleep(20)
if mode == "unavailable":
    sys.exit(1)
if mode == "malformed":
    print("{}")
    sys.exit(0)
print(json.dumps({
    "mounts": {"fuse": {"id": 13 if mode == "changed" else 20 if cold_wake else 10,
                        "device": [0, 56 if cold_wake else 55]},
               "cache": {"id": 21 if cold_wake else 11, "device": [7, 1]}},
    "clean": mode != "pending"
}))
