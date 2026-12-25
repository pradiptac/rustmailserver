#!/usr/bin/env python3
"""Checks that no container of this environment has more rights than it needs, and that each
has limits. Looks at every service in the Compose files, and at the containers that run.

scripts/test-environment.sh runs it."""

import json
import subprocess
import sys

# What a container may have beyond nothing. Everything else is a mistake.
RIGHTS = {
    # Their files have this right and do not start without it.
    "stalwart": {"NET_BIND_SERVICE"},
    "stalwart2": {"NET_BIND_SERVICE"},
    "mail-dns": {"NET_BIND_SERVICE"},
    # Reads settings that only their owner can read.
    "backup-files": {"DAC_READ_SEARCH"},
    "backup-storage": {"DAC_READ_SEARCH"},
    **dict.fromkeys(
        ("restore-platform", "restore-node01", "restore-node02"),
        {"CHOWN", "DAC_OVERRIDE", "FOWNER", "SETGID", "SETUID"},
    ),
}
# Root inside the container, but with no rights except those above.
ROOT = {"backup-files", "backup-storage", "backup-storage-folders", "mail-dns-records",
        "restore-platform", "restore-node01", "restore-node02"}
# Compose writes their secrets into them at the start, which it cannot do in a read-only one.
WRITABLE = {"backup-platform", "backup-node01", "backup-node02", "backup-files", "backup-files-reports",
            "restore-platform", "restore-node01", "restore-node02"}
# They may use the whole machine if nobody else needs it.
SHARES = {"postgres", "mail-postgres", "mail-postgres2", "stalwart", "stalwart2"}
# On the network of the portals: the API believes everybody there about the address of a visitor.
BELIEVED = {"api", "proxy", "admin-portal", "reseller-portal", "customer-portal"}


def run(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def wrong(name, seen):
    """What is wrong with a service or container."""
    if not seen["read_only"] and name not in WRITABLE:
        yield "can write to its own file system"
    if seen["drop"] != ["ALL"] or seen["privileged"]:
        yield "keeps rights of root"
    more = {right.removeprefix("CAP_") for right in seen["add"]} - RIGHTS.get(name, set())
    if more:
        yield f"has the rights {sorted(more)}"
    if "no-new-privileges:true" not in seen["security"]:
        yield "can get new rights"
    if not seen["memory"]:
        yield "has no limit for memory"
    if not seen["processes"] or seen["processes"] < 0:
        yield "has no limit for processes"
    if not seen["processors"] and not (name in SHARES and seen["shares"]):
        yield "has no limit for processors"
    if any("docker.sock" in path for path in seen["mounts"]):
        yield "reaches Docker"
    if "edge" in seen["networks"] and name not in BELIEVED:
        yield "can tell the API a wrong address of a visitor"
    if name not in ROOT and seen["user"] in ("0", "root", "0:0"):
        yield "runs as root"


def user_of(image):
    """Of an image that is here. Otherwise nobody can say."""
    try:
        return run("docker", "image", "inspect", "-f", "{{.Config.User}}", image).strip() or "root"
    except subprocess.CalledProcessError:
        return ""


def configured():
    # `migrate` must have finished before others start, and has no container that runs.
    services = json.loads(run("docker", "compose", "--profile", "*", "config", "--format", "json"))["services"]
    for name, service in services.items():
        yield name, {
            "read_only": service.get("read_only"),
            "drop": service.get("cap_drop"),
            "add": service.get("cap_add") or [],
            "privileged": service.get("privileged"),
            "security": service.get("security_opt") or [],
            "memory": int(service.get("mem_limit") or 0),
            "processes": service.get("pids_limit"),
            "processors": service.get("cpus"),
            "shares": service.get("cpu_shares"),
            "networks": set(service.get("networks") or {}),
            "mounts": [volume.get("source") or "" for volume in service.get("volumes") or []],
            "user": service.get("user") or user_of(service["image"]),
        }


def running():
    ids = run("docker", "compose", "--profile", "*", "ps", "-q").split()
    for container in json.loads(run("docker", "inspect", *ids)) if ids else []:
        host = container["HostConfig"]
        yield container["Config"]["Labels"]["com.docker.compose.service"], {
            "read_only": host["ReadonlyRootfs"],
            "drop": host["CapDrop"],
            "add": host["CapAdd"] or [],
            "privileged": host["Privileged"],
            "security": host["SecurityOpt"] or [],
            "memory": host["Memory"],
            "processes": host["PidsLimit"],
            "processors": host["NanoCpus"],
            "shares": host["CpuShares"],
            "networks": {name.split("_", 1)[-1] for name in container["NetworkSettings"]["Networks"]},
            "mounts": [mount["Source"] for mount in container["Mounts"]],
            "user": container["Config"]["User"] or "root",
        }


def main():
    found, counted = set(), 0
    for name, seen in (*configured(), *running()):
        counted += 1
        found.update(f"{name} {what}" for what in wrong(name, seen))
    if found:
        sys.exit("\n".join(sorted(found)))
    print(f"{counted} services and containers looked at")


main()
