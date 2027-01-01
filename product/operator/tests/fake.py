#!/usr/bin/env python3
"""Boat, HTTPS and Vault subprocess fixtures for the native operator tests."""

from contextlib import redirect_stderr, redirect_stdout
from datetime import datetime, timedelta, timezone
import base64
import hashlib
import hmac
import io
import json
import os
from pathlib import Path
import shutil
import sys
import time
from urllib.parse import urlparse

ROOT = Path(os.environ["OMB_OPERATOR_FIXTURE"])
STATE = ROOT / "provider.json"
STOCK = "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:"
OLD_IMAGE = STOCK + "34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767"
NEW_IMAGE = STOCK + "a" * 64


def load():
    return json.loads(STATE.read_text())


def save(state):
    STATE.write_text(json.dumps(state))


def log(event):
    with (ROOT / "calls").open("a") as out:
        print(event, file=out)


def die():
    sys.exit(1)


def reply(value):
    print(json.dumps(value))


def fixture_bearer(serial):
    return f"boat_live_synthetic_key_{serial:04}"


def public_key_metadata(record):
    public = {
        field: record[field]
        for field in (
            "id", "name", "keyPrefix", "keyLastFour", "expired", "createdAt",
            "expiresAt", "credentialLane", "teamId", "sandboxId",
        )
        if field in record
    }
    for section, fields in (
        ("resources", ("total", "sandboxes", "agents")),
        ("scope", ("sandboxes", "restriction", "environments", "actions", "expiresAt")),
    ):
        if section in record:
            public[section] = {
                field: record[section][field] for field in fields if field in record[section]
            }
    return public


def key_inventory(state):
    scenario = state.get("keyInventoryScenario", "personal")
    if scenario not in ("personal", "empty-with-catalog", "team", "incomplete-page"):
        die()
    if state.get("restrictedKeyInventory"):
        return {"apiKeys": []}
    if scenario == "empty-with-catalog":
        return {"apiKeys": [], "catalog": {"scopeResources": {"sandboxes": [], "environments": []}}}
    inventory = {"apiKeys": [
        public_key_metadata(key["metadata"])
        for key in state["keys"]
        if not key.get("revoked") and not key.get("hiddenFromInventory")
    ]}
    if scenario == "team":
        inventory["teamId"] = "team_fixture"
    elif scenario == "incomplete-page":
        inventory["pageInfo"] = {"hasMore": True}
    return inventory


def sandbox_path(machine, remote):
    if remote.startswith(("/etc/mausbot", "/etc/apparmor.d/", "/etc/sudoers.d/", "/usr/local/libexec")):
        return ROOT / machine / remote.lstrip("/")
    assert remote.startswith("/home/user/omb")
    return ROOT / machine / remote.removeprefix("/home/user/")


def sudo_exec(machine, params, state):
    assert params[0] == "-n"
    command, *args = params[1:]
    def remote(path):
        return sandbox_path(machine, path)

    if command == "setcap":
        assert args == ["cap_dac_read_search=ep", "/home/user/omb/bin/omb-vault"]
    elif command == "install":
        if args[0] == "-d":
            assert args[2:7] in [["700", "-o", "0", "-g", "0"], ["755", "-o", "0", "-g", "0"]]
            for path in args[7:]:
                assert path.startswith(("/home/user/omb/restore-stage", "/etc/mausbot", "/usr/local/libexec"))
                remote(path).mkdir(mode=int(args[2], 8), parents=True, exist_ok=True)
        else:
            assert args[:1] == ["-m"] and args[2:6] == ["-o", "0", "-g", "0"]
            source, target = args[6:]
            assert target.startswith(("/home/user/omb/restore-stage/", "/etc/", "/usr/local/libexec/"))
            destination = remote(target)
            if target.startswith(("/etc/apparmor.d/", "/etc/sudoers.d/")):
                destination.parent.mkdir(exist_ok=True)
            destination.unlink(missing_ok=True)
            shutil.copyfile(remote(source), destination)
            if target.endswith("/omb-vault") and state.get("corruptStagedVault"):
                with destination.open("ab") as vault:
                    vault.write(b"changed after copying")
            if target == "/etc/mausbot/.omb-sandbox-stage/seccomp-omb-home.json" and state.get("corruptStagedSandbox"):
                with destination.open("ab") as profile:
                    profile.write(b"changed after copying")
            destination.chmod(int(args[1], 8))
    elif command == "/usr/local/libexec/omb-files-check":
        assert not args
        log("files:checked")
        if state.get("failNewFiles") and state.get("newImage"):
            die()
    elif command == "/usr/local/libexec/omb-data-check":
        assert not args
        log("data:checked")
        if state.get("failNewData") and state.get("newImage"):
            die()
    elif command == "/usr/sbin/visudo":
        assert args == ["-cf", "/etc/mausbot/.omb-sandbox-stage/omb-sandbox-sudoers"]
        rule = remote(args[1]).read_text()
        assert rule == 'user ALL=(root) NOPASSWD: /usr/local/libexec/omb-sandbox-check ""\n'
    elif command == "/usr/local/libexec/omb-sandbox-check":
        assert not args
        assert not next(m for m in state["machines"] if m["id"] == machine).get("inboundAllow")
        for path, digest in [
                ("/etc/apparmor.d/omb-home-narrow", "ac9c78c9e570856ee53ed86e6bdcf1c23d54fc8d8227e7423ba2b143a84b55ae"),
                ("/etc/mausbot/seccomp-omb-home.json", "18ff83942a77d1dd6c460a91c2e024af6b1a008e0a097d8e2541e6d729adb61d")]:
            assert hashlib.sha256(remote(path).read_bytes()).hexdigest() == digest
        log("sandbox:load:" + machine)
        if state.get("failSandboxLoad"):
            die()
    elif command == "test":
        if args[0] == "-d":
            if not remote(args[1]).is_dir():
                die()
        else:
            assert args[:2] in [["!", "-e"], ["!", "-L"]]
            path = remote(args[2])
            if (path.exists() if args[1] == "-e" else path.is_symlink()):
                die()
    elif command == "sha256sum":
        assert args[0] == "--"
        print(hashlib.sha256(remote(args[1]).read_bytes()).hexdigest() + "  " + args[1])
    elif command == "stat":
        assert args[:2] == ["--format=%d:%i", "--"]
        path = remote(args[2])
        if not path.exists() or (state.get("hideRestoredTree") and path.parent.name == "restore-stage" and path.name == "data"):
            die()
        stat = path.stat()
        print(f"{stat.st_dev}:{stat.st_ino}")
    elif command == "mv":
        assert args[:4] == ["--no-copy", "--no-clobber", "-T", "--"]
        source, target = map(remote, args[4:])
        assert source.parent.name == "restore-stage" and target.name == "data"
        if target.exists() or state.get("failPublish"):
            return
        source.rename(target)
        log("vault:publish:" + machine)
        if state.get("lostPublishReply"):
            die()
    elif command == "sync":
        assert args[:2] == ["-f", "--"]
        assert args[2] in {"/home/user/omb", "/home/user/omb/restore-stage"}
    elif command == "/home/user/omb/restore-stage/omb-vault":
        assert args[0] == "restore"
        assert not next(m for m in state["machines"] if m["id"] == machine).get("inboundAllow")
        assert remote(command).stat().st_mode & 0o777 == 0o700
        assert remote("/home/user/omb/restore-stage/vault.key").stat().st_mode & 0o777 == 0o600
        assert remote("/home/user/omb/restore-stage/chain").stat().st_mode & 0o777 == 0o700
        assert args[-1] == "/home/user/omb/restore-stage/data"
        log("vault:restore:" + machine)
        if state.get("failRestore"):
            die()
        vault_command([remote(p) if p.startswith("/home/user/") else p for p in args])
        if state.get("lostRestoreReply"):
            state["hideRestoredTree"] = True
            save(state)
            die()
    else:
        die()


def run_exec(machine, timeout, command, params, state):
    def remote(path):
        return sandbox_path(machine, path)

    if command == "mkdir":
        assert params[:3] == ["-p", "-m", "700"]
        for path in params[3:]:
            remote(path).mkdir(mode=0o700, exist_ok=True)
    elif command == "chmod":
        mode, *paths = params
        for path in paths:
            remote(path).chmod(int(mode, 8))
    elif command == "sha256sum":
        if params[0] == "--":
            assert params[1:] == [
                "/home/user/omb/bin/omb-runtime",
                "/home/user/omb/bin/omb-vault",
                "/home/user/omb/binaries.sha256",
            ]
            log("runtime:confirm-read")
            for path in params[1:]:
                print(hashlib.sha256(remote(path).read_bytes()).hexdigest() + "  " + path)
            if state.get("replacePauseDuringRuntimeRead"):
                state["pauseId"] = "f" * 32
                save(state)
        else:
            assert params[:2] == ["--check", "--strict"]
            for check in remote(params[-1]).read_text().splitlines():
                sha, path = check.split("  ")
                assert hashlib.sha256(remote(path).read_bytes()).hexdigest() == sha
                print(f"{path}: OK")
    elif command == "sudo":
        sudo_exec(machine, params, state)
    elif command == "docker":
        assert params[:4] == ["--config", "/home/user/omb/runtime-state/docker-cli",
                              "--host", "unix:///var/run/docker.sock"]
        args = params[4:]
        if args[:2] == ["pull", "--quiet"]:
            assert not state.get("paused") and (ROOT / machine / "healthy").exists()
            log("image:pull")
            if state.get("failPull"):
                die()
            if state.get("stopDuringPull"):
                state["machines"][0]["state"] = "stopped"
                save(state)
        elif args[:3] == ["image", "inspect", "--format"]:
            if args[3] == "{{index .RepoDigests 0}}":
                print(state.get("digest", NEW_IMAGE))
            else:
                assert args[3] == "{{.Id}}" and args[4] in (OLD_IMAGE,NEW_IMAGE)
                print("sha256:" + "c"*64)
        else:
            assert args[:3] == ["container", "inspect", "--format"]
            assert args[-1] == "omb-boat-runtime-home"
            assert (ROOT / machine / "healthy").exists()
            print((NEW_IMAGE if state.get("newImage") else OLD_IMAGE) + " true false")
    elif command.endswith("/omb-runtime"):
        path = remote("/home/user/omb/runtime.json")
        config = json.loads(path.read_text())
        if params == ["image-info"]:
            reply({"image":config.get("image", OLD_IMAGE), "sandbox":config.get("sandbox",False),
                   "filesMount":config.get("filesMount",False),
                   **({"dataMount":config["dataMount"]} if "dataMount" in config else {})})
            return
        if params[0] in ("switch-image","rollback-image"):
            assert params[1:] == [OLD_IMAGE,NEW_IMAGE]
            assert state["paused"] and not state.get("lease")
            saved = path.with_suffix(".json.pre-upgrade")
            if params[0] == "switch-image":
                log("image:switch")
                shutil.copyfile(path,saved)
                config["image"] = NEW_IMAGE
                path.write_text(json.dumps(config))
                state["newImage"] = True
            else:
                log("image:rollback")
                if state.get("failRollback"):
                    die()
                shutil.copyfile(saved,path)
                state["newImage"] = False
            (ROOT / machine / "healthy").unlink(missing_ok=True)
            save(state)
            if state.get("lostSwitchReply") and state["newImage"]:
                die()
            return
        if state.get("newImage") and state.get("failNewStart"):
            die()
        assert timeout == "420"
        assert params == ["start"]
        assert not next(m for m in state["machines"] if m["id"] == machine).get("inboundAllow")
        assert remote("/home/user/omb/data").is_dir()
        assert remote("/home/user/omb/home.env").stat().st_mode & 0o777 == 0o600
        log("runtime:start:" + machine)
        (ROOT / machine / "healthy").touch()
        print("runtime ready")
        print("fixture runtime startup diagnostic", file=sys.stderr)
    else:
        die()


def boat_exec(args, state):
    machine = args[1]
    assert args[2] == "--timeout" and args[4:6] == ["--json", "--"]
    command, *params = args[6:]
    started = datetime.now(timezone.utc)
    stdout, stderr = io.StringIO(), io.StringIO()
    exit_code = 0
    with redirect_stdout(stdout), redirect_stderr(stderr):
        try:
            run_exec(machine, args[3], command, params, state)
        except SystemExit as error:
            exit_code = error.code
    finished = datetime.now(timezone.utc)
    receipt = {
        "commandId": "fixture-command", "cwd": "/home/user", "exitCode": exit_code,
        "finishedAt": finished.isoformat(), "launcherFailed": False,
        "noticedMs": int(finished.timestamp() * 1000), "oomKilled": False,
        "signal": None, "startMs": int(started.timestamp() * 1000),
        "startedAt": started.isoformat(), "stderr": stderr.getvalue(),
        "stderrTruncated": False, "stdout": stdout.getvalue(), "stdoutTruncated": False,
        "success": exit_code == 0, "timedOut": False,
    }
    key = f"sudo {params[1]}" if command == "sudo" else Path(command).name
    if key == "sudo sha256sum" and not params[-1].startswith("/home/user/omb/restore-stage/"):
        key = "sudo sandbox sha256sum"
    override = state.get("execReceipts", {}).get(key, {})
    receipt.update(override.get("fields", {}))
    for field in override.get("omit", []):
        del receipt[field]
    if "raw" in override:
        print(override["raw"])
    else:
        reply(receipt)
    sys.exit(override.get("status", exit_code))


def boat():
    args = sys.argv[1:]
    assert args[:3] == ["--org", "personal", "--no-update"]
    args = args[3:]
    state = load()
    kind = args[0]
    log("boat:" + kind)
    if kind in {"new", "resume"}:
        assert (ROOT / "calls").read_text().splitlines()[-2] == "boat:limits"
    if kind == "list":
        assert "--all" in args
        if state.get("failList"):
            die()
        labels = dict(args[i + 1].split("=", 1) for i, a in enumerate(args) if a == "--label")
        assert labels.keys() == {"project", "task", "omb-incarnation"}
        assert labels["task"] == "personal-home"
        matches = [
            m for m in state["machines"]
            if not m.get("missing") and all(m["labels"][k] == v for k, v in labels.items())
        ]
        if state.get("hideStopReadback"):
            matches = [
                {**m, "state": "ready", "stop": None, "snapshotAvailable": False, "stoppedAt": None}
                if m.get("stop") else m for m in matches
            ]
        if state.get("duplicate") and matches:
            matches.append(matches[0])
        reply({"ok": True, "sandboxes": matches})
    elif kind == "limits":
        if "quoteDelaySeconds" in state:
            time.sleep(state["quoteDelaySeconds"])
        if "periodSeconds" in state:
            period = datetime.now(timezone.utc) + timedelta(seconds=state["periodSeconds"])
            state["limits"]["planIncluded"]["periodEnd"] = period.isoformat()
        reply(state["limits"])
    elif kind == "data-retention":
        assert args[1] == "status"
        reply({"ok": True, "enabled": state.get("deleteOnStop", False), "snapshotsOff": False})
    elif kind == "new":
        assert not any(m["state"] == "ready" for m in state["machines"])
        assert {"--personal", "--no-env", "--fail-fast"} <= set(args)
        assert args[args.index("--network") + 1] == "open"
        assert args[args.index("--inbound") + 1] == "boat-only"
        assert args[args.index("--ttl") + 1] == "1800"
        if state.get("noCreate"):
            if state.get("createError"):
                reply(state["createError"])
            die()
        labels = dict(args[i + 1].split("=", 1) for i, a in enumerate(args) if a == "--label")
        machine = f"bx_sample{len(state['machines']) + 1}"
        state["machines"].append({
            "id": machine, "state": "ready", "access": "owner", "type": "default", "snapshots": True,
            "labels": labels, "team": None, "billingMultiplier": 1,
            "subdomain": machine.removeprefix("bx_"),
        })
        (ROOT / machine).mkdir()
        save(state)
        if state.get("lostCreateReply"):
            die()
        reply({"event": "ready", "id": machine})
    elif kind in {"resume", "stop"}:
        machine = next(m for m in state["machines"] if m["id"] == args[1])
        if kind == "resume":
            assert "--no-env" in args and "--fail-fast" in args
            if state.get("resumeUnresolved"):
                die()
            if state.get("resumeRefused"):
                print(json.dumps({"ok": False, "error": "no_ready_machine"}), file=sys.stderr)
                die()
            machine["state"] = "ready"
            machine["stoppedAt"] = None
        else:
            assert "--force" not in args
            if state.get("denyStop"):
                die()
            state["stopSerial"] = state.get("stopSerial", 0) + 1
            machine["state"] = "stopped"
            machine["stop"] = {
                "id": f"stop_{state['stopSerial']:016x}",
                "status": "pending" if state.get("pendingStop") else "completed",
            }
            machine["snapshotAvailable"] = not state.get("pendingStop")
            machine["stoppedAt"] = "2026-03-01T04:30:00Z"
            machine["archiveAfter"] = None
        save(state)
        if kind == "stop" and state.get("lostStopReply"):
            die()
    elif kind == "network":
        machine = next(m for m in state["machines"] if m["id"] == args[2])
        if args[1] == "get":
            reply({"ok": True, "network": {
                "mode": "open", "inbound": "boat-only", "status": "enforced",
                "inboundAllow": machine.get("inboundAllow", []),
            }})
        elif "--allow-from" in args:
            assert not machine.get("inboundAllow")
            source = args[args.index("--allow-from") + 1]
            machine["inboundAllow"] = [source + "/32"]
            save(state)
            log("network:open")
        else:
            assert args[1] == "set" and args[3:5] == ["--inbound", "boat-only"]
            if state.get("denyClose"):
                die()
            machine["inboundAllow"] = []
            save(state)
            log("network:close")
    elif kind == "host":
        assert args[2:5] == ["8787", "--private", "--localhost"]
        subdomain = "other" if state.get("wrongOrigin") else args[1].removeprefix("bx_")
        reply({"ok": True, "port": 8787, "access": "private", "isProtected": True,
               "localhost": True, "sandboxId": args[1],
               "url": f"https://{subdomain}-8787.on.boat.dev/?_token=synthetic-port&_generation=17"})
    elif kind in {"files", "scp"}:
        if kind == "files":
            assert args[1] == "put"
            if state.get("denyFilePut"):
                reply({"ok": False, "status": 403, "code": "inbound_closed"})
                die()
            machine, local, remote = args[2:5]
        else:
            _, local, destination, _ = args
            machine, remote = destination.split(":", 1)
            assert len(next(m for m in state["machines"] if m["id"] == machine)["inboundAllow"]) == 1
            if state.get("denyScp"):
                die()
        target = sandbox_path(machine, remote)
        assert (ROOT / machine / "omb").stat().st_mode & 0o777 == 0o700
        shutil.copyfile(local, target)
    elif kind == "api-key":
        action = args[1]
        log("key:" + action)
        if action == "list":
            if state.get("failKeyInventory"):
                die()
            reply(key_inventory(state))
        elif action == "usage":
            if state.get("restrictedKeyInventory"):
                die()
            key = next(k for k in state["keys"] if args[2] == k["metadata"]["id"])
            if state.get("failKeyInventoryAfterUsage"):
                state["failKeyInventory"] = True
                save(state)
            reply({"ok": True, **public_key_metadata(key["metadata"])})
        elif action == "create":
            if state.get("denyKeyCreate"):
                die()
            name = args[2]
            machine = args[args.index("--sandbox") + 1]
            actions = args[args.index("--actions") + 1].split(",")
            serial = len(state["keys"]) + 1
            key_id = f"sak_fixture{serial}" if state.get("legacyKeyIds") else f"00000000-0000-4000-8000-{serial:012x}"
            assert args[args.index("--ttl") + 1] == "30d"
            created = datetime.now(timezone.utc)
            expires = (created + timedelta(days=30)).isoformat()
            metadata = {
                "id": key_id, "name": name, "keyPrefix": "boat_live",
                "keyLastFour": f"{serial:04}", "expired": False,
                "createdAt": created.isoformat(), "expiresAt": expires,
                "credentialLane": "scoped-v1", "teamId": None, "sandboxId": None,
                "resources": {"total": 0, "sandboxes": 0, "agents": 0},
                "scope": {"sandboxes": [machine], "restriction": "limited", "environments": [],
                          "actions": actions, "expiresAt": expires},
            }
            state["keys"].append({"metadata": metadata})
            save(state)
            if state.get("lostKeyCreateReply"):
                die()
            reply({"ok": True, "apiKey": public_key_metadata(metadata), "secret": fixture_bearer(serial)})
        elif action == "revoke":
            key = next(k for k in state["keys"] if args[2] == k["metadata"]["id"])
            if state.get("denyRevokeAndHideId") == args[2]:
                key["hiddenFromInventory"] = True
                save(state)
                die()
            if state.get("denyKeyRevoke"):
                if state.get("hideInventoryAfterDeniedRevoke"):
                    state["restrictedKeyInventory"] = True
                    save(state)
                die()
            if state.get("ambiguousRevokeId") == args[2]:
                reply({})
                return
            key["revoked"] = True
            if state.get("failKeyInventoryAfterRevokeId") == args[2]:
                state["failKeyInventory"] = True
            save(state)
            if state.get("lostKeyRevokeReply"):
                die()
            reply({"ok": True})
        else:
            die()
    elif kind == "exec":
        boat_exec(args, state)
    else:
        die()


def signed_report(url, headers, config, state):
    kind = url.path.removeprefix("/api/cloud/")
    assert kind in ("health", "box", "diagnose","power/sleep")
    if kind == "power/sleep":
        assert state["paused"] and config["request"] == '"POST"'
        assert json.loads(config["data-binary"]) == "{}"
    else:
        assert "request" not in config and "data-binary" not in config
        assert int(config["max-time"]) == (20 if kind == "diagnose" else 10)
    assert int(config["max-filesize"]) == 128 * 1024
    assert "--proto" in sys.argv and "=https" in sys.argv
    assert "SSLKEYLOGFILE" not in os.environ
    machine = state.get("boundMachine", state["workerMachine"])
    assert url.hostname == f'{machine.removeprefix("bx_")}-8787.on.boat.dev'
    assert headers["Cookie"] == "_port_auth=synthetic-cookie:gen17"
    assert headers["X-Omb-Runtime"] == sandbox_path(machine, "/home/user/omb/runtime.token").read_text()
    assert headers["accept"] == "application/json"
    env = dict(line.split("=", 1) for line in sandbox_path(
        machine, "/home/user/omb/home.env"
    ).read_text().splitlines())
    secret = env["OMB_CLOUD_BOOTSTRAP_SECRET"]
    timestamp = headers["x-omb-cloud-timestamp"]
    nonce = headers["x-omb-cloud-nonce"]
    assert abs(int(timestamp) - time.time()) < 30 and len(nonce) == 43

    def base64url(value):
        return base64.urlsafe_b64encode(value).rstrip(b"=").decode()

    method, body = ("POST", b"{}") if kind == "power/sleep" else ("GET", b"")
    digest = base64url(hashlib.sha256(body).digest())
    canonical = f"v1\n{timestamp}\n{nonce}\n{method}\n{url.path}\n{digest}".encode()
    signature = base64url(hmac.digest(secret.encode(), canonical, "sha256"))
    assert headers["x-omb-cloud-signature"] == f"v1={signature}"
    nonce_file = ROOT / "report-nonces"
    seen = nonce_file.read_text().splitlines() if nonce_file.exists() else []
    assert nonce not in seen
    with nonce_file.open("a") as out:
        print(nonce, file=out)

    if kind == "power/sleep":
        reply({"ok": True, "nextDueAt": None})
        return 200
    response = state["signedReports"][kind]
    if state.get("newImage") and state.get("failNewHealth") and kind == "health":
        return 503
    if state.get("newImage") and state.get("failNewIsolation") and kind == "box":
        response["body"]["hardening"]["seccomp"] = "off"
    if response.get("wait"):
        log("signed:waiting:" + kind)
        deadline = time.monotonic() + 5
        while not (ROOT / "release-report").exists():
            if time.monotonic() >= deadline:
                die()
            time.sleep(0.01)
    if "raw" in response:
        print(response["raw"], flush=True)
    else:
        reply(response["body"])
        sys.stdout.flush()
    if response.get("interrupted"):
        print("synthetic transport detail must stay private", file=sys.stderr)
        die()
    return response.get("status", 200)


def curl():
    assert "--disable" in sys.argv and "--noproxy" in sys.argv and "--location" not in sys.argv
    config = [line.split(" = ", 1) for line in sys.stdin.read().splitlines()]
    headers = dict(json.loads(value).split(": ", 1) for name, value in config if name == "header")
    url = urlparse(json.loads(dict(config)["url"]))
    assert url.scheme == "https" and not url.username
    assert not any(value in sys.argv for value in headers.values())
    state = load()
    log("https:" + url.path)
    status = 200
    if url.query:
        assert url.path == "/" and url.hostname.endswith("-8787.on.boat.dev")
        assert url.query == "_token=synthetic-port&_generation=17"
        assert not any(url.query in arg for arg in sys.argv)
        header_file = Path(json.loads(dict(config)["dump-header"]))
        assert header_file.stat().st_mode & 0o777 == 0o600
        cookie = b"" if state.get("cookieMissing") else (
            b"set-cookie: _port_auth=synthetic-cookie:gen17; Path=/; Secure\r\n"
        )
        header_file.write_bytes(b"HTTP/2 302\r\n" + cookie + b"location: /\r\n\r\n")
        status = 302
    elif url.path.startswith("/api/cloud/"):
        status = signed_report(url, headers, dict(config), state)
    elif url.path == "/api/health":
        machine = "bx_" + url.hostname.removesuffix("-8787.on.boat.dev")
        assert headers["Cookie"] == "_port_auth=synthetic-cookie:gen17"
        assert headers["X-Omb-Runtime"] == sandbox_path(machine, "/home/user/omb/runtime.token").read_text()
        assert (ROOT / machine / "healthy").exists()
        if state.get("healthFailures", 0):
            state["healthFailures"] -= 1
            save(state)
            status = 503
            reply({"ok": False})
        else:
            reply({"app": "openmausbot"})
    elif url.hostname.endswith("-8787.on.boat.dev"):
        assert state["paused"]
        machine = state["workerMachine"]
        assert headers["Cookie"] == "_port_auth=synthetic-cookie:gen17"
        assert headers["Authorization"] == "Bearer " + sandbox_path(machine,"/home/user/omb/runtime.token").read_text()
        if url.path == "/_omb/prepare":
            request = json.loads(json.loads(dict(config)["data-binary"]))
            assert request["generation"] == state["head"]["generation"] + 1
            assert request["parentSha256"] == state["head"]["sha256"]
            state["lease"] = request["lease"]
            save(state)
            payload = json.dumps({"generation": request["generation"], "parent": request["parentSha256"],
                                  "marker": "fresh"}).encode()
            (ROOT / "candidate").write_bytes(payload)
            reply({**request,"bytes":len(payload),"sha256":hashlib.sha256(payload).hexdigest()})
        elif url.path == "/_omb/archive":
            assert headers["X-Omb-Lease"] == state["lease"]
            sys.stdout.buffer.write(b"bad" if state.get("badCapture") else (ROOT / "candidate").read_bytes())
        elif url.path == "/_omb/thaw":
            assert json.loads(json.loads(dict(config)["data-binary"]))["lease"] == state.pop("lease")
            save(state)
            reply({"ok":True})
        else:
            die()
    elif url.hostname == "boat.dev":
        assert headers["X-Boat-Org"] == "personal"
        machine = url.path.rsplit("/", 1)[-1]
        matching = next((
            key for serial, key in enumerate(state["keys"], start=1)
            if headers["Authorization"] == "Bearer " + fixture_bearer(serial)
        ), None)
        if url.path == "/api/v1/api-keys":
            keys = state["keys"] if state.get("broadImportedSecret") else []
            reply({"ok": True, "apiKeys": [public_key_metadata(k["metadata"]) for k in keys]})
        elif (
            matching and not matching.get("revoked") and not matching["metadata"].get("expired")
            and [machine] == matching["metadata"]["scope"]["sandboxes"]
        ):
            reply({"ok": True, "sandbox": {"id": machine}})
        elif matching and not matching.get("revoked") and matching["metadata"].get("expired"):
            status = 403
            reply({"error": "api_key_expired"})
        else:
            status = 401
            reply({"ok": False})
    else:
        assert url.hostname == "home.example.workers.dev" and "Origin" not in headers
        assert headers["Authorization"] == "Bearer " + state["exportKey"]
        if url.path == "/_omb/pause":
            assert dict(config)["request"] == '"POST"'
            if state.get("draining"):
                status = 409
                reply({"paused": False})
            else:
                state["paused"] = True
                state["pauseRevision"] = state.get("pauseRevision", 0) + 1
                state["pauseId"] = f'{state["pauseRevision"]:032x}'
                save(state)
                if state.get("lostPauseReply"):
                    die()
                pause_id = "INVALID" if state.get("invalidPauseId") else state["pauseId"]
                reply({"paused": True, "pauseId": pause_id})
        elif url.path == "/_omb/status":
            paused = bool(state.get("paused"))
            receipt = state.get("acceptedActivation")
            if (paused or not receipt or receipt["boatMachineId"] != state.get("workerMachine")
                    or receipt["boatMachineId"] != state.get("boundMachine")):
                receipt = None
            result = {
                "paused": paused,
                "resumeRequests": 3, "resumeAccepted": 2, "stopRequests": 1,
                "lastHomeWake": {"wokeAt": 123, "receivedAt": 456, "private": "private-marker"},
                "lastExternalWake": 789,
                "generation": state.get("statusGeneration", state.get("head", {}).get("generation", 0)),
            }
            if not state.get("omitStatusReceipt"):
                result["lastActivation"] = state.get("statusReceipt", receipt)
            if not state.get("omitStatusBoatMachineId"):
                result["boatMachineId"] = state.get("statusBoatMachineId", state.get("boundMachine", state.get("workerMachine")))
            if paused and state.get("reportCurrentPauseId"):
                result["pauseId"] = state["pauseId"]
            reply(result)
        elif url.path == "/_omb/activate":
            body = json.loads(json.loads(dict(config)["data-binary"]))
            target = body["boatMachineId"]
            if state.get("dropActivationRequest"):
                die()
            if target != state["workerMachine"]:
                status = 409
                reply({"paused": state["paused"]})
            elif any(body[k] != state["head"][k] for k in ("generation", "sha256")):
                status = 503
                reply({"paused": state["paused"]})
            elif not state["paused"] and body == state.get("acceptedActivation"):
                reply({"paused": False, "boatMachineId": target})
            elif (not state["paused"]
                  or ((not state.get("allowMissingPauseId") or "pauseId" in body)
                      and body.get("pauseId") != state.get("pauseId"))):
                status = 503
                reply({"paused": state["paused"]})
            else:
                assert all(m["state"] != "ready" for m in state["machines"] if m["id"] != target)
                state["paused"] = False
                state["boundMachine"] = target
                state["acceptedActivation"] = body
                save(state)
                log("worker:activated")
                if state.get("lostActivationReply"):
                    die()
                reply({"paused": False, "boatMachineId": target})
        elif url.path == "/_omb/export/head":
            reply(state["head"])
        elif url.path.startswith("/_omb/export/"):
            generation = int(url.path.rsplit("/", 1)[-1])
            sys.stdout.buffer.write((ROOT / f"worker-{generation}").read_bytes())
        else:
            die()
    print(status, file=sys.stderr, end="")


def vault_command(args):
    action = args[0]
    params = dict(zip(args[1::2], args[2::2]))
    key = Path(params["--key"])
    if action == "keygen":
        with key.open("x") as out:
            os.fchmod(out.fileno(), 0o600)
            out.write("synthetic-vault-key")
        return
    assert key.read_text() == "synthetic-vault-key"
    chain = Path(params["--vault"])
    previous = None
    for generation in range(1, int(params["--generation"]) + 1):
        content = (chain / f"{generation}.ombv").read_bytes()
        record = json.loads(content)
        assert record["generation"] == generation and record["parent"] == previous
        previous = hashlib.sha256(content).hexdigest()
    assert previous == params["--sha256"]
    if action == "restore":
        dest = Path(params["--destination"])
        dest.mkdir(mode=0o700)
        (dest / "marker").write_text(record["marker"])
    else:
        assert action == "verify"


name = Path(sys.argv[0]).name
if name == "boat":
    boat()
elif name == "curl":
    curl()
elif name == "vault":
    log("vault:" + sys.argv[1])
    vault_command(sys.argv[1:])
else:
    die()
