#!/usr/bin/env python3
"""Boat, HTTPS and Vault subprocess fixtures for the native operator tests."""

import base64, hashlib, hmac, io, json, os, shutil, sys, time
from contextlib import redirect_stderr, redirect_stdout
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import urlparse

ROOT = Path(os.environ["OMB_OPERATOR_FIXTURE"])
STATE = ROOT / "provider.json"
STOCK = "ghcr.io/milind-soni/openmausbot-cloud-home@sha256:"
OLD_IMAGE, NEW_IMAGE = STOCK + "34cb29d2950ffb674a9a154d42986e7bede1a7cfddf909281fe158c59ae7b767", STOCK + "a" * 64
SANDBOX_DIGESTS = (
    ("/etc/apparmor.d/omb-home-narrow", "ac9c78c9e570856ee53ed86e6bdcf1c23d54fc8d8227e7423ba2b143a84b55ae"),
    ("/etc/mausbot/seccomp-omb-home.json", "18ff83942a77d1dd6c460a91c2e024af6b1a008e0a097d8e2541e6d729adb61d"),
)
KEY_FIELDS = ("id", "name", "keyPrefix", "keyLastFour", "expired", "createdAt", "expiresAt", "credentialLane", "teamId", "sandboxId")
KEY_SECTIONS = (("resources", ("total", "sandboxes", "agents")), ("scope", ("sandboxes", "restriction", "environments", "actions", "expiresAt")))

load, save, die, reply = lambda: json.loads(STATE.read_text()), lambda s: STATE.write_text(json.dumps(s)), lambda: sys.exit(1), lambda v: print(json.dumps(v))
sha256, bearer, opt = lambda p: hashlib.sha256(p.read_bytes()).hexdigest(), lambda i: f"boat_live_synthetic_key_{i:04}", lambda a, f: a[a.index(f) + 1]
machine_by_id = lambda s, mid: next(m for m in s["machines"] if m["id"] == mid)
key_by_id = lambda s, kid: next(k for k in s["keys"] if kid == k["metadata"]["id"])
parse_labels = lambda a: dict(a[i + 1].split("=", 1) for i, x in enumerate(a) if x == "--label")
token_of = lambda m: sandbox_path(m, "/home/user/omb/runtime.token").read_text()
fail_if = lambda cond: die() if cond else None


def persist(state, fail=False):
    save(state)
    fail_if(fail)


def log(event):
    with (ROOT / "calls").open("a") as out:
        print(event, file=out)


def public_key_metadata(rec):
    pub = {f: rec[f] for f in KEY_FIELDS if f in rec}
    for sec, fields in KEY_SECTIONS:
        if sec in rec:
            pub[sec] = {f: rec[sec][f] for f in fields if f in rec[sec]}
    return pub


def key_inventory(state):
    sc = state.get("keyInventoryScenario", "personal")
    fail_if(sc not in ("personal", "empty-with-catalog", "team", "incomplete-page"))
    if state.get("restrictedKeyInventory"):
        return {"apiKeys": []}
    if sc == "empty-with-catalog":
        return {"apiKeys": [], "catalog": {"scopeResources": {"sandboxes": [], "environments": []}}}
    inv = {"apiKeys": [public_key_metadata(k["metadata"]) for k in state["keys"] if not k.get("revoked") and not k.get("hiddenFromInventory")]}
    if sc == "team":
        inv["teamId"] = "team_fixture"
    elif sc == "incomplete-page":
        inv["pageInfo"] = {"hasMore": True}
    return inv


def sandbox_path(machine, remote):
    if remote.startswith(("/etc/mausbot", "/etc/apparmor.d/", "/etc/sudoers.d/", "/usr/local/libexec")):
        return ROOT / machine / remote.lstrip("/")
    assert remote.startswith("/home/user/omb")
    return ROOT / machine / remote.removeprefix("/home/user/")


def sudo_exec(machine, params, state):
    assert params[0] == "-n"
    cmd, *args = params[1:]
    remote = lambda p: sandbox_path(machine, p)
    if cmd == "setcap":
        assert args == ["cap_dac_read_search=ep", "/home/user/omb/bin/omb-vault"]
    elif cmd == "install" and args[0] == "-d":
        assert args[2:7] in (["700", "-o", "0", "-g", "0"], ["755", "-o", "0", "-g", "0"])
        for p in args[7:]:
            assert p.startswith(("/home/user/omb/restore-stage", "/etc/mausbot", "/usr/local/libexec"))
            remote(p).mkdir(mode=int(args[2], 8), parents=True, exist_ok=True)
    elif cmd == "install":
        assert args[:1] == ["-m"] and args[2:6] == ["-o", "0", "-g", "0"]
        src, tgt = args[6:]
        assert tgt.startswith(("/home/user/omb/restore-stage/", "/etc/", "/usr/local/libexec/"))
        dst = remote(tgt)
        if tgt.startswith(("/etc/apparmor.d/", "/etc/sudoers.d/")):
            dst.parent.mkdir(exist_ok=True)
        dst.unlink(missing_ok=True)
        shutil.copyfile(remote(src), dst)
        if (tgt.endswith("/omb-vault") and state.get("corruptStagedVault")) or (tgt == "/etc/mausbot/.omb-sandbox-stage/seccomp-omb-home.json" and state.get("corruptStagedSandbox")):
            with dst.open("ab") as out:
                out.write(b"changed after copying")
        dst.chmod(int(args[1], 8))
    elif cmd in ("/usr/local/libexec/omb-files-check", "/usr/local/libexec/omb-data-check"):
        assert not args
        kind = "files" if cmd.endswith("files-check") else "data"
        log(f"{kind}:checked")
        fail_if(state.get("failNewFiles" if kind == "files" else "failNewData") and state.get("newImage"))
    elif cmd == "/usr/sbin/visudo":
        assert args == ["-cf", "/etc/mausbot/.omb-sandbox-stage/omb-sandbox-sudoers"] and remote(args[1]).read_text() == 'user ALL=(root) NOPASSWD: /usr/local/libexec/omb-sandbox-check ""\n'
    elif cmd == "/usr/local/libexec/omb-sandbox-check":
        assert not args and not machine_by_id(state, machine).get("inboundAllow") and all(sha256(remote(p)) == d for p, d in SANDBOX_DIGESTS)
        log("sandbox:load:" + machine)
        fail_if(state.get("failSandboxLoad"))
    elif cmd == "test" and args[0] == "-d":
        fail_if(not remote(args[1]).is_dir())
    elif cmd == "test":
        assert args[:2] in (["!", "-e"], ["!", "-L"])
        fail_if(remote(args[2]).exists() if args[1] == "-e" else remote(args[2]).is_symlink())
    elif cmd == "sha256sum":
        assert args[0] == "--"
        print(f"{sha256(remote(args[1]))}  {args[1]}")
    elif cmd == "stat":
        assert args[:2] == ["--format=%d:%i", "--"]
        p = remote(args[2])
        fail_if(not p.exists() or (state.get("hideRestoredTree") and p.parent.name == "restore-stage" and p.name == "data"))
        print(f"{p.stat().st_dev}:{p.stat().st_ino}")
    elif cmd == "mv":
        assert args[:4] == ["--no-copy", "--no-clobber", "-T", "--"]
        src, tgt = map(remote, args[4:])
        assert src.parent.name == "restore-stage" and tgt.name == "data"
        if not tgt.exists() and not state.get("failPublish"):
            src.rename(tgt)
            log("vault:publish:" + machine)
            fail_if(state.get("lostPublishReply"))
    elif cmd == "sync":
        assert args[:2] == ["-f", "--"] and args[2] in {"/home/user/omb", "/home/user/omb/restore-stage"}
    elif cmd == "/home/user/omb/restore-stage/omb-vault":
        assert args[0] == "restore" and args[-1] == "/home/user/omb/restore-stage/data" and not machine_by_id(state, machine).get("inboundAllow")
        assert all(remote(p).stat().st_mode & 0o777 == m for p, m in ((cmd, 0o700), ("/home/user/omb/restore-stage/vault.key", 0o600), ("/home/user/omb/restore-stage/chain", 0o700)))
        log("vault:restore:" + machine)
        fail_if(state.get("failRestore"))
        vault_command([remote(p) if p.startswith("/home/user/") else p for p in args])
        if state.get("lostRestoreReply"):
            state["hideRestoredTree"] = True
            persist(state, True)
    else:
        die()


def run_exec(machine, timeout, command, params, state):
    remote = lambda p: sandbox_path(machine, p)
    if command == "mkdir":
        assert params[:3] == ["-p", "-m", "700"]
        for p in params[3:]:
            remote(p).mkdir(mode=0o700, exist_ok=True)
    elif command == "chmod":
        for p in params[1:]:
            remote(p).chmod(int(params[0], 8))
    elif command == "sha256sum" and params[0] == "--":
        assert params[1:] == ["/home/user/omb/bin/omb-runtime", "/home/user/omb/bin/omb-vault", "/home/user/omb/binaries.sha256"]
        log("runtime:confirm-read")
        for p in params[1:]:
            print(f"{sha256(remote(p))}  {p}")
        if state.get("replacePauseDuringRuntimeRead"):
            state["pauseId"] = "f" * 32
            save(state)
    elif command == "sha256sum":
        assert params[:2] == ["--check", "--strict"]
        for line in remote(params[-1]).read_text().splitlines():
            digest, p = line.split("  ")
            assert sha256(remote(p)) == digest
            print(f"{p}: OK")
    elif command == "sudo":
        sudo_exec(machine, params, state)
    elif command == "docker":
        assert params[:4] == ["--config", "/home/user/omb/runtime-state/docker-cli", "--host", "unix:///var/run/docker.sock"]
        args = params[4:]
        if args[:2] == ["pull", "--quiet"]:
            assert not state.get("paused") and (ROOT / machine / "healthy").exists()
            log("image:pull")
            fail_if(state.get("failPull"))
            if state.get("stopDuringPull"):
                state["machines"][0]["state"] = "stopped"
                save(state)
        elif args[:3] == ["image", "inspect", "--format"]:
            if args[3] == "{{index .RepoDigests 0}}":
                print(state.get("digest", NEW_IMAGE))
            else:
                assert args[3] == "{{.Id}}" and args[4] in (OLD_IMAGE, NEW_IMAGE)
                print("sha256:" + "c" * 64)
        else:
            assert args[:3] == ["container", "inspect", "--format"] and args[-1] == "omb-boat-runtime-home" and (ROOT / machine / "healthy").exists()
            print((NEW_IMAGE if state.get("newImage") else OLD_IMAGE) + " true false")
    elif command.endswith("/omb-runtime"):
        path = remote("/home/user/omb/runtime.json")
        cfg = json.loads(path.read_text())
        if params == ["image-info"]:
            return reply({"image": cfg.get("image", OLD_IMAGE), "sandbox": cfg.get("sandbox", False), "filesMount": cfg.get("filesMount", False), **({"dataMount": cfg["dataMount"]} if "dataMount" in cfg else {})})
        if params[0] in ("switch-image", "rollback-image"):
            assert params[1:] == [OLD_IMAGE, NEW_IMAGE] and state["paused"] and not state.get("lease")
            saved, sw = path.with_suffix(".json.pre-upgrade"), params[0] == "switch-image"
            log("image:switch" if sw else "image:rollback")
            if sw:
                shutil.copyfile(path, saved)
                cfg["image"] = NEW_IMAGE
                path.write_text(json.dumps(cfg))
            else:
                fail_if(state.get("failRollback"))
                shutil.copyfile(saved, path)
            state["newImage"] = sw
            (ROOT / machine / "healthy").unlink(missing_ok=True)
            return persist(state, sw and state.get("lostSwitchReply"))
        fail_if(state.get("newImage") and state.get("failNewStart"))
        assert timeout == "420" and params == ["start"] and not machine_by_id(state, machine).get("inboundAllow")
        assert remote("/home/user/omb/data").is_dir() and remote("/home/user/omb/home.env").stat().st_mode & 0o777 == 0o600
        log("runtime:start:" + machine)
        (ROOT / machine / "healthy").touch()
        print("runtime ready")
        print("fixture runtime startup diagnostic", file=sys.stderr)
    else:
        die()


def boat_exec(args, state):
    assert args[2] == "--timeout" and args[4:6] == ["--json", "--"]
    machine, command, params = args[1], args[6], args[7:]
    started, out, err, code = datetime.now(timezone.utc), io.StringIO(), io.StringIO(), 0
    with redirect_stdout(out), redirect_stderr(err):
        try:
            run_exec(machine, args[3], command, params, state)
        except SystemExit as e:
            code = e.code
    finished = datetime.now(timezone.utc)
    receipt = {
        "commandId": "fixture-command", "cwd": "/home/user", "exitCode": code, "finishedAt": finished.isoformat(),
        "launcherFailed": False, "noticedMs": int(finished.timestamp() * 1000), "oomKilled": False, "signal": None,
        "startMs": int(started.timestamp() * 1000), "startedAt": started.isoformat(), "stderr": err.getvalue(),
        "stderrTruncated": False, "stdout": out.getvalue(), "stdoutTruncated": False, "success": code == 0, "timedOut": False,
    }
    key = f"sudo {params[1]}" if command == "sudo" else Path(command).name
    if key == "sudo sha256sum" and not params[-1].startswith("/home/user/omb/restore-stage/"):
        key = "sudo sandbox sha256sum"
    ov = state.get("execReceipts", {}).get(key, {})
    receipt.update(ov.get("fields", {}))
    for field in ov.get("omit", []):
        del receipt[field]
    print(ov["raw"]) if "raw" in ov else reply(receipt)
    sys.exit(ov.get("status", code))


def boat_api_key(args, state):
    action = args[1]
    log("key:" + action)
    if action == "list":
        fail_if(state.get("failKeyInventory"))
        reply(key_inventory(state))
    elif action == "usage":
        fail_if(state.get("restrictedKeyInventory"))
        key = key_by_id(state, args[2])
        if state.get("failKeyInventoryAfterUsage"):
            state["failKeyInventory"] = True
            save(state)
        reply({"ok": True, **public_key_metadata(key["metadata"])})
    elif action == "create":
        fail_if(state.get("denyKeyCreate"))
        assert opt(args, "--ttl") == "30d"
        serial = len(state["keys"]) + 1
        kid = f"sak_fixture{serial}" if state.get("legacyKeyIds") else f"00000000-0000-4000-8000-{serial:012x}"
        now = datetime.now(timezone.utc)
        exp = (now + timedelta(days=30)).isoformat()
        meta = {
            "id": kid, "name": args[2], "keyPrefix": "boat_live", "keyLastFour": f"{serial:04}", "expired": False,
            "createdAt": now.isoformat(), "expiresAt": exp, "credentialLane": "scoped-v1", "teamId": None, "sandboxId": None,
            "resources": {"total": 0, "sandboxes": 0, "agents": 0},
            "scope": {"sandboxes": [opt(args, "--sandbox")], "restriction": "limited", "environments": [], "actions": opt(args, "--actions").split(","), "expiresAt": exp},
        }
        state["keys"].append({"metadata": meta})
        persist(state, state.get("lostKeyCreateReply"))
        reply({"ok": True, "apiKey": public_key_metadata(meta), "secret": bearer(serial)})
    elif action == "revoke":
        key = key_by_id(state, args[2])
        if state.get("denyRevokeAndHideId") == args[2]:
            key["hiddenFromInventory"] = True
            persist(state, True)
        if state.get("denyKeyRevoke"):
            if state.get("hideInventoryAfterDeniedRevoke"):
                state["restrictedKeyInventory"] = True
                save(state)
            die()
        if state.get("ambiguousRevokeId") == args[2]:
            return reply({})
        key["revoked"] = True
        if state.get("failKeyInventoryAfterRevokeId") == args[2]:
            state["failKeyInventory"] = True
        persist(state, state.get("lostKeyRevokeReply"))
        reply({"ok": True})
    else:
        die()


def boat():
    assert sys.argv[1:4] == ["--org", "personal", "--no-update"]
    args, state = sys.argv[4:], load()
    kind = args[0]
    log("boat:" + kind)
    if kind in {"new", "resume"}:
        assert (ROOT / "calls").read_text().splitlines()[-2] == "boat:limits"
    if kind == "list":
        assert "--all" in args
        fail_if(state.get("failList"))
        labels = parse_labels(args)
        assert labels.keys() == {"project", "task", "omb-incarnation"} and labels["task"] == "personal-home"
        matches = [m for m in state["machines"] if not m.get("missing") and all(m["labels"][k] == v for k, v in labels.items())]
        if state.get("hideStopReadback"):
            matches = [{**m, "state": "ready", "stop": None, "snapshotAvailable": False, "stoppedAt": None} if m.get("stop") else m for m in matches]
        if state.get("duplicate") and matches:
            matches.append(matches[0])
        reply({"ok": True, "sandboxes": matches})
    elif kind == "limits":
        if "quoteDelaySeconds" in state:
            time.sleep(state["quoteDelaySeconds"])
        if "periodSeconds" in state:
            state["limits"]["planIncluded"]["periodEnd"] = (datetime.now(timezone.utc) + timedelta(seconds=state["periodSeconds"])).isoformat()
        reply(state["limits"])
    elif kind == "data-retention":
        assert args[1] == "status"
        reply({"ok": True, "enabled": state.get("deleteOnStop", False), "snapshotsOff": False})
    elif kind == "new":
        assert not any(m["state"] == "ready" for m in state["machines"]) and {"--personal", "--no-env", "--fail-fast"} <= set(args)
        assert opt(args, "--network") == "open" and opt(args, "--inbound") == "boat-only" and opt(args, "--ttl") == "1800"
        if state.get("noCreate"):
            if state.get("createError"):
                reply(state["createError"])
            die()
        machine = f"bx_sample{len(state['machines']) + 1}"
        state["machines"].append({"id": machine, "state": "ready", "access": "owner", "type": "default", "snapshots": True, "labels": parse_labels(args), "team": None, "billingMultiplier": 1, "subdomain": machine.removeprefix("bx_")})
        (ROOT / machine).mkdir()
        persist(state, state.get("lostCreateReply"))
        reply({"event": "ready", "id": machine})
    elif kind in {"resume", "stop"}:
        machine = machine_by_id(state, args[1])
        if kind == "resume":
            assert "--no-env" in args and "--fail-fast" in args
            fail_if(state.get("resumeUnresolved"))
            if state.get("resumeRefused"):
                print(json.dumps({"ok": False, "error": "no_ready_machine"}), file=sys.stderr)
                die()
            machine.update(state="ready", stoppedAt=None)
        else:
            assert "--force" not in args
            fail_if(state.get("denyStop"))
            state["stopSerial"] = state.get("stopSerial", 0) + 1
            pending = bool(state.get("pendingStop"))
            machine.update(state="stopped", snapshotAvailable=not pending, stoppedAt="2026-03-01T04:30:00Z", archiveAfter=None, stop={"id": f"stop_{state['stopSerial']:016x}", "status": "pending" if pending else "completed"})
        persist(state, kind == "stop" and state.get("lostStopReply"))
    elif kind == "network":
        machine = machine_by_id(state, args[2])
        if args[1] == "get":
            reply({"ok": True, "network": {"mode": "open", "inbound": "boat-only", "status": "enforced", "inboundAllow": machine.get("inboundAllow", [])}})
        elif "--allow-from" in args:
            assert not machine.get("inboundAllow")
            machine["inboundAllow"] = [opt(args, "--allow-from") + "/32"]
            save(state)
            log("network:open")
        else:
            assert args[1] == "set" and args[3:5] == ["--inbound", "boat-only"]
            fail_if(state.get("denyClose"))
            machine["inboundAllow"] = []
            save(state)
            log("network:close")
    elif kind == "host":
        assert args[2:5] == ["8787", "--private", "--localhost"]
        sub = "other" if state.get("wrongOrigin") else args[1].removeprefix("bx_")
        reply({"ok": True, "port": 8787, "access": "private", "isProtected": True, "localhost": True, "sandboxId": args[1], "url": f"https://{sub}-8787.on.boat.dev/?_token=synthetic-port&_generation=17"})
    elif kind in {"files", "scp"}:
        if kind == "files":
            assert args[1] == "put"
            if state.get("denyFilePut"):
                reply({"ok": False, "status": 403, "code": "inbound_closed"})
                die()
            machine, local, remote = args[2:5]
        else:
            machine, remote = args[2].split(":", 1)
            local = args[1]
            assert len(machine_by_id(state, machine)["inboundAllow"]) == 1
            fail_if(state.get("denyScp"))
        assert (ROOT / machine / "omb").stat().st_mode & 0o777 == 0o700
        shutil.copyfile(local, sandbox_path(machine, remote))
    elif kind == "api-key":
        boat_api_key(args, state)
    elif kind == "exec":
        boat_exec(args, state)
    else:
        die()


def signed_report(url, headers, config, state):
    kind = url.path.removeprefix("/api/cloud/")
    assert kind in ("health", "box", "diagnose", "power/sleep")
    if kind == "power/sleep":
        assert state["paused"] and config["request"] == '"POST"' and json.loads(config["data-binary"]) == "{}"
    else:
        assert "request" not in config and "data-binary" not in config and int(config["max-time"]) == (20 if kind == "diagnose" else 10)
    assert int(config["max-filesize"]) == 128 * 1024 and "--proto" in sys.argv and "=https" in sys.argv and "SSLKEYLOGFILE" not in os.environ
    machine = state.get("boundMachine", state["workerMachine"])
    assert url.hostname == f'{machine.removeprefix("bx_")}-8787.on.boat.dev' and headers["Cookie"] == "_port_auth=synthetic-cookie:gen17"
    assert headers["X-Omb-Runtime"] == token_of(machine) and headers["accept"] == "application/json"
    secret = dict(l.split("=", 1) for l in sandbox_path(machine, "/home/user/omb/home.env").read_text().splitlines())["OMB_CLOUD_BOOTSTRAP_SECRET"]
    ts, nonce = headers["x-omb-cloud-timestamp"], headers["x-omb-cloud-nonce"]
    assert abs(int(ts) - time.time()) < 30 and len(nonce) == 43
    b64u = lambda v: base64.urlsafe_b64encode(v).rstrip(b"=").decode()
    method, body = ("POST", b"{}") if kind == "power/sleep" else ("GET", b"")
    canon = f"v1\n{ts}\n{nonce}\n{method}\n{url.path}\n{b64u(hashlib.sha256(body).digest())}".encode()
    assert headers["x-omb-cloud-signature"] == f"v1={b64u(hmac.digest(secret.encode(), canon, 'sha256'))}"
    nf = ROOT / "report-nonces"
    assert nonce not in (nf.read_text().splitlines() if nf.exists() else [])
    with nf.open("a") as out:
        print(nonce, file=out)
    if kind == "power/sleep":
        reply({"ok": True, "nextDueAt": None})
        return 200
    resp = state["signedReports"][kind]
    if state.get("newImage") and state.get("failNewHealth") and kind == "health":
        return 503
    if state.get("newImage") and state.get("failNewIsolation") and kind == "box":
        resp["body"]["hardening"]["seccomp"] = "off"
    if resp.get("wait"):
        log("signed:waiting:" + kind)
        deadline = time.monotonic() + 5
        while not (ROOT / "release-report").exists():
            fail_if(time.monotonic() >= deadline)
            time.sleep(0.01)
    print(resp["raw"], flush=True) if "raw" in resp else (reply(resp["body"]), sys.stdout.flush())
    if resp.get("interrupted"):
        print("synthetic transport detail must stay private", file=sys.stderr)
        die()
    return resp.get("status", 200)


def curl():
    assert "--disable" in sys.argv and "--noproxy" in sys.argv and "--location" not in sys.argv
    cfg_rows = [l.split(" = ", 1) for l in sys.stdin.read().splitlines()]
    cfg, headers = dict(cfg_rows), dict(json.loads(v).split(": ", 1) for k, v in cfg_rows if k == "header")
    url = urlparse(json.loads(cfg["url"]))
    assert url.scheme == "https" and not url.username and not any(v in sys.argv for v in headers.values())
    state, status = load(), 200
    log("https:" + url.path)
    if url.query:
        assert url.path == "/" and url.hostname.endswith("-8787.on.boat.dev") and url.query == "_token=synthetic-port&_generation=17" and not any(url.query in a for a in sys.argv)
        hf = Path(json.loads(cfg["dump-header"]))
        assert hf.stat().st_mode & 0o777 == 0o600
        cookie = b"" if state.get("cookieMissing") else b"set-cookie: _port_auth=synthetic-cookie:gen17; Path=/; Secure\r\n"
        hf.write_bytes(b"HTTP/2 302\r\n" + cookie + b"location: /\r\n\r\n")
        status = 302
    elif url.path.startswith("/api/cloud/"):
        status = signed_report(url, headers, cfg, state)
    elif url.path == "/api/health":
        machine = "bx_" + url.hostname.removesuffix("-8787.on.boat.dev")
        assert headers["Cookie"] == "_port_auth=synthetic-cookie:gen17" and headers["X-Omb-Runtime"] == token_of(machine) and (ROOT / machine / "healthy").exists()
        if state.get("healthFailures", 0):
            state["healthFailures"] -= 1
            save(state)
            status, _ = 503, reply({"ok": False})
        else:
            reply({"app": "openmausbot"})
    elif url.hostname.endswith("-8787.on.boat.dev"):
        assert state["paused"] and headers["Cookie"] == "_port_auth=synthetic-cookie:gen17" and headers["Authorization"] == "Bearer " + token_of(state["workerMachine"])
        if url.path == "/_omb/prepare":
            req = json.loads(json.loads(cfg["data-binary"]))
            assert req["generation"] == state["head"]["generation"] + 1 and req["parentSha256"] == state["head"]["sha256"]
            state["lease"] = req["lease"]
            save(state)
            payload = json.dumps({"generation": req["generation"], "parent": req["parentSha256"], "marker": "fresh"}).encode()
            (ROOT / "candidate").write_bytes(payload)
            reply({**req, "bytes": len(payload), "sha256": hashlib.sha256(payload).hexdigest()})
        elif url.path == "/_omb/archive":
            assert headers["X-Omb-Lease"] == state["lease"]
            sys.stdout.buffer.write(b"bad" if state.get("badCapture") else (ROOT / "candidate").read_bytes())
        elif url.path == "/_omb/thaw":
            assert json.loads(json.loads(cfg["data-binary"]))["lease"] == state.pop("lease")
            save(state)
            reply({"ok": True})
        else:
            die()
    elif url.hostname == "boat.dev":
        assert headers["X-Boat-Org"] == "personal"
        machine = url.path.rsplit("/", 1)[-1]
        match = next((k for i, k in enumerate(state["keys"], 1) if headers["Authorization"] == "Bearer " + bearer(i)), None)
        if url.path == "/api/v1/api-keys":
            reply({"ok": True, "apiKeys": [public_key_metadata(k["metadata"]) for k in (state["keys"] if state.get("broadImportedSecret") else [])]})
        elif match and not match.get("revoked") and not match["metadata"].get("expired") and [machine] == match["metadata"]["scope"]["sandboxes"]:
            reply({"ok": True, "sandbox": {"id": machine}})
        elif match and not match.get("revoked") and match["metadata"].get("expired"):
            status, _ = 403, reply({"error": "api_key_expired"})
        else:
            status, _ = 401, reply({"ok": False})
    else:
        assert url.hostname == "home.example.workers.dev" and "Origin" not in headers and headers["Authorization"] == "Bearer " + state["exportKey"]
        if url.path == "/_omb/pause":
            assert cfg["request"] == '"POST"'
            if state.get("draining"):
                status, _ = 409, reply({"paused": False})
            else:
                state["pauseRevision"] = state.get("pauseRevision", 0) + 1
                state.update(paused=True, pauseId=f'{state["pauseRevision"]:032x}')
                persist(state, state.get("lostPauseReply"))
                reply({"paused": True, "pauseId": "INVALID" if state.get("invalidPauseId") else state["pauseId"]})
        elif url.path == "/_omb/status":
            paused, receipt = bool(state.get("paused")), state.get("acceptedActivation")
            if paused or not receipt or receipt["boatMachineId"] != state.get("workerMachine") or receipt["boatMachineId"] != state.get("boundMachine"):
                receipt = None
            res = {"paused": paused, "lastHomeWake": {"wokeAt": 123, "receivedAt": 456, "private": "private-marker"}, "lastExternalWake": 789}
            if not state.get("omitStatusCounters"):
                res.update(resumeRequests=3, resumeAccepted=2, stopRequests=1, generation=state.get("statusGeneration", state.get("head", {}).get("generation", 0)))
            if not state.get("omitStatusReceipt"):
                res["lastActivation"] = state.get("statusReceipt", receipt)
            if not state.get("omitStatusBoatMachineId"):
                res["boatMachineId"] = state.get("statusBoatMachineId", state.get("boundMachine", state.get("workerMachine")))
            if paused and state.get("reportCurrentPauseId"):
                res["pauseId"] = state["pauseId"]
            reply(res)
        elif url.path == "/_omb/activate":
            body, target = json.loads(json.loads(cfg["data-binary"])), None
            target = body["boatMachineId"]
            fail_if(state.get("dropActivationRequest"))
            if target != state["workerMachine"]:
                status, out = 409, {"paused": state["paused"]}
            elif any(body[k] != state["head"][k] for k in ("generation", "sha256")):
                status, out = 503, {"paused": state["paused"]}
            elif not state["paused"] and body == state.get("acceptedActivation"):
                out = {"paused": False, "boatMachineId": target}
            elif not state["paused"] or ((not state.get("allowMissingPauseId") or "pauseId" in body) and body.get("pauseId") != state.get("pauseId")):
                status, out = 503, {"paused": state["paused"]}
            else:
                assert all(m["state"] != "ready" for m in state["machines"] if m["id"] != target)
                state.update(paused=False, boundMachine=target, acceptedActivation=body)
                save(state)
                log("worker:activated")
                fail_if(state.get("lostActivationReply"))
                out = {"paused": False, "boatMachineId": target}
            reply(out)
        elif url.path == "/_omb/export/head":
            reply(state["head"])
        elif url.path.startswith("/_omb/export/"):
            sys.stdout.buffer.write((ROOT / f"worker-{int(url.path.rsplit('/', 1)[-1])}").read_bytes())
        else:
            die()
    print(status, file=sys.stderr, end="")


def vault_command(args):
    action, params = args[0], dict(zip(args[1::2], args[2::2]))
    key = Path(params["--key"])
    if action == "keygen":
        with key.open("x") as out:
            os.fchmod(out.fileno(), 0o600)
            out.write("synthetic-vault-key")
        return
    assert key.read_text() == "synthetic-vault-key"
    chain, prev = Path(params["--vault"]), None
    for gen in range(1, int(params["--generation"]) + 1):
        content = (chain / f"{gen}.ombv").read_bytes()
        rec = json.loads(content)
        assert rec["generation"] == gen and rec["parent"] == prev
        prev = hashlib.sha256(content).hexdigest()
    assert prev == params["--sha256"]
    if action == "restore":
        dest = Path(params["--destination"])
        dest.mkdir(mode=0o700)
        (dest / "marker").write_text(rec["marker"])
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
