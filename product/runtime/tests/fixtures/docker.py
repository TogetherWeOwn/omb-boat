#!/usr/bin/env python3
"""Synthetic Docker state for loopback runtime tests."""
import json
import sys
import time
from pathlib import Path

root = Path(__file__).parent
state_file = root / "docker.json"
args = sys.argv[1:]
assert args[:1] == ["--config"]
assert not any(Path(args[1]).iterdir())
assert args[2:4] == ["--host", "unix:///var/run/docker.sock"]
kind, action = args[4:6]
args = args[6:]
cold = (root / "cold-daemon").exists()
image = root / "image-ready"
expected_image = (
    "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:"
    "34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767"
)
container_id = "f" * 64
state = json.loads(state_file.read_text()) if state_file.exists() else None


def save():
    state_file.write_text(json.dumps(state))


def flag(name):
    return args[args.index(name) + 1]


def record(file, value):
    with (root / file).open("a") as log:
        log.write(value + "\n")


if kind == "image":
    assert args[-1] == expected_image
    if action == "inspect":
        sys.exit(0 if not cold or image.exists() else 1)
    assert action == "pull"
    record("pull-actions", "pull")
    if (root / "pull-failed").exists():
        image.touch()
    else:
        (root / "pull-failed").touch()
    sys.exit(1)

assert kind == "container"
if action == "ls":
    blocked = root / "block-list"
    if blocked.exists():
        (root / "list-entered").touch()
        while blocked.exists():
            time.sleep(0.02)
    if cold and not (root / "daemon-seen").exists():
        (root / "daemon-seen").touch()
        sys.exit(125)
    assert args[args.index("--filter") + 1] == "name=^/omb-boat-runtime-home$"
    if state:
        print(container_id)
elif action == "create":
    assert state is None
    assert flag("--name") == "omb-boat-runtime-home"
    assert flag("--label") == "org.togetherweown.omb-runtime=home-v1"
    assert flag("--network") == "bridge"
    assert flag("--publish") == "127.0.0.1:8080:8080"
    assert flag("--mount") == f"type=bind,source={root / 'data'},target=/data"
    files = (root / "files-enabled").exists()
    assert args.count("--mount") == (2 if files else 1)
    assert flag("--restart") == ("no" if files else "unless-stopped")
    if files:
        assert args[args.index("--mount", args.index("--mount") + 1) + 1] == (
            "type=bind,source=/srv/omb-files,target=/mnt/omb-files"
        )
    assert flag("--env-file") == str(root / "home.env")
    assert args[-1] == expected_image
    if cold:
        record("docker-actions", "create")
        assert image.exists()
        assert flag("--pull") == "never"
    state = {
        "id": container_id, "image": args[-1], "label": "home-v1", "network": "bridge",
        "mounts": [{"Type": "bind", "Source": str(root / "data"), "Destination": "/data", "RW": True}],
        "ports": {"8080/tcp": [{"HostIp": "127.0.0.1", "HostPort": "8080"}]},
        "env": Path(flag("--env-file")).read_text().splitlines(),
        "state": {"Running": False, "Paused": False, "Pid": 0, "StartedAt": "synthetic"},
    }
    state["restart"] = flag("--restart")
    if files:
        state["mounts"].append({"Type": "bind", "Source": "/srv/omb-files",
                                "Destination": "/mnt/omb-files", "RW": True})
    save()
    if cold:
        sys.exit(1)
    print(container_id)
elif action == "inspect":
    assert args[-1] == container_id
    print(json.dumps(state))
elif action in ("start", "pause", "unpause"):
    assert args == [container_id]
    record("docker-actions", action)
    current = state["state"]
    if action == "start":
        assert not current["Running"]
        if (root / "cold-wake").exists():
            current.update(Running=True, Pid=84, StartedAt="new-boot")
        else:
            current.update(Running=True, Pid=42)
    if action == "pause":
        assert current["Running"] and not current["Paused"]
        current["Paused"] = True
    if action == "unpause":
        assert current["Paused"]
        current["Paused"] = False
    save()
    if cold and action == "start":
        sys.exit(1)
else:
    sys.exit(1)
