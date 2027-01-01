#!/usr/bin/env python3
"""Synthetic Docker state for loopback runtime tests."""
import json
import os
import sys
import time
from pathlib import Path

root = Path(__file__).parent
state_file = root / "docker.json"
args = sys.argv[1:]
assert args[:1] == ["--config"]
assert not any(Path(args[1]).iterdir())
assert args[2:4] == ["--host", "unix:///var/run/docker.sock"]
if args[4:] == ["info", "--format", "{{json .SecurityOptions}}"]:
    options = ["name=seccomp,profile=builtin", "name=cgroupns"]
    if not (root / "docker-no-apparmor").exists():
        options.append("name=apparmor")
    print(json.dumps(options))
    sys.exit(0)
kind, action = args[4:6]
args = args[6:]
cold = (root / "cold-daemon").exists()
image = root / "image-ready"
expected_image = (
    "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:"
    "34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767"
)
expected_image = json.loads((root / "runtime.json").read_text()).get("image", expected_image)
container_id = "f" * 64
state = json.loads(state_file.read_text()) if state_file.exists() else None


def save():
    tmp = state_file.with_suffix(f".tmp.{os.getpid()}")
    tmp.write_text(json.dumps(state))
    os.replace(tmp, state_file)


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
    sandbox = (root / "sandbox-enabled").exists()
    assert args.count("--mount") == (2 if files else 1)
    assert flag("--restart") == ("no" if files or sandbox or (root / "data-enabled").exists() else "unless-stopped")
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
    if sandbox:
        assert (root / "sandbox-loaded").exists()
        assert "--init" in args and flag("--shm-size") == "512m"
        assert [args[i+1] for i, v in enumerate(args) if v == "--security-opt"] == [
            "seccomp=/etc/mausbot/seccomp-omb-home.json", "apparmor=omb-home-narrow",
            "systempaths=unconfined", "no-new-privileges=true",
        ]
        assert flag("--cap-drop") == "ALL"
        caps = [args[i+1] for i, v in enumerate(args) if v == "--cap-add"]
        assert caps == ["CHOWN", "DAC_OVERRIDE", "SETUID", "SETGID", "KILL", "SYS_CHROOT"]
        assert "--privileged" not in args
        compact = json.dumps(json.loads((root / "pinned-seccomp.json").read_text()),
                             separators=(",", ":"), ensure_ascii=False)
        state["sandbox"] = {
            "apparmor": "omb-home-narrow", "options": [
                "seccomp=" + compact, "apparmor=omb-home-narrow", "no-new-privileges=true",
            ],
            "masked": [], "readonly": [], "privileged": False, "init": True,
            "shm": 512 * 1024 * 1024, "cap_add": caps, "cap_drop": ["ALL"],
        }
    if files:
        state["mounts"].append({"Type": "bind", "Source": "/srv/omb-files",
                                "Destination": "/mnt/omb-files", "RW": True})
    save()
    if cold:
        sys.exit(1)
    print(container_id)
elif action == "stop":
    assert args == ["--time", "60", container_id]
    assert not state["state"]["Paused"]
    state["state"].update(Running=False, Pid=0)
    save()
    record("docker-actions", action)
elif action == "rm":
    assert args == [container_id]
    assert not state["state"]["Running"]
    state_file.unlink()
    record("docker-actions", action)
elif action == "inspect":
    assert args[-1] == container_id
    print(json.dumps(state))
elif action in ("start", "pause", "unpause"):
    assert args == [container_id]
    current = state["state"]
    if action == "start":
        assert not current["Running"]
        if (root / "sandbox-enabled").exists():
            assert (root / "sandbox-loaded").exists()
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
    record("docker-actions", action)
    if cold and action == "start":
        sys.exit(1)
else:
    sys.exit(1)
