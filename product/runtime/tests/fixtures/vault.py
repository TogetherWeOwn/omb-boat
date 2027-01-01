#!/usr/bin/env python3
"""Synthetic Vault receipt and ciphertext for loopback runtime tests."""
import hashlib
import json
import os
import sys
import time
from pathlib import Path

root = Path(__file__).parent
args = sys.argv[1:]


def flag(name):
    return args[args.index(name) + 1]


def digest(contents):
    return hashlib.sha256(contents).hexdigest()


assert args[0] == "snapshot"
assert "--quiesced" in args
if (root / "data-enabled").exists():
    lease_dir = root / "state/meta-snapshots" / Path(flag("--vault")).name
    source = lease_dir / "dump"
    marker_dir = lease_dir / "marker"
    assert Path(flag("--juicefs-data")) == marker_dir
    assert Path(flag("--source")) == source
    assert list(source.iterdir()) == [source / "meta.json.gz"]
    assert (source / "meta.json.gz").read_bytes() == b"synthetic dump"
    assert list(marker_dir.iterdir()) == [marker_dir / ".omb-cloud-home.json"]
else:
    assert "--juicefs-data" not in args
    assert flag("--source") == str(root / "data")
assert flag("--key") == str(root / "vault.key")
assert json.loads((root / "docker.json").read_text())["state"]["Paused"]
generation = int(flag("--generation"))
output = Path(flag("--vault"))
assert not any(output.iterdir())
if generation > 1:
    chain = Path(flag("--parent-vault"))
    for number in range(1, generation):
        artifact = chain / f"{number}.ombv"
        contents = artifact.read_bytes()
        if number == generation - 1:
            assert digest(contents) == flag("--parent-sha256")
else:
    assert "--parent-vault" not in args and "--parent-sha256" not in args

with (root / "capture-attempts").open("a") as log:
    log.write(f"{generation} {output.name}\n")
if (root / "stall").exists():
    (root / "vault-pid").write_text(str(os.getpid()))
    time.sleep(60)

contents = f"synthetic ciphertext {generation} {output.name}".encode()
artifact = f"{generation}.ombv"
(output / artifact).write_bytes(contents)
(output / artifact).chmod(0o600)
print(json.dumps({"generation": generation, "artifact": artifact, "sha256": digest(contents)}))
