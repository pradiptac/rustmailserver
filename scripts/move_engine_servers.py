#!/usr/bin/env python3
"""Sets up one of the two mail servers of scripts/test-move-engine.sh.

init NAME            completes bootstrap mode
setup NAME ADDRESS   limits, routes for moved domains to the other server at
                     ADDRESS, and the keys, printed as NAME=secret lines
"""

import os
import subprocess
import sys

import stalwart_bootstrap as bootstrap
from stalwart_bootstrap import call


def init(name):
    store = {
        "@type": "PostgreSql",
        "host": "postgres",
        "port": 5432,
        "database": name,
        "authUsername": name,
        "authSecret": {
            "@type": "EnvironmentVariable",
            "variableName": "STALWART_DB_PASSWORD",
        },
    }
    settings = {
        "defaultHostname": f"mail.{name}.test",
        "defaultDomain": f"{name}.test",
        "requestTlsCertificate": False,
        "generateDkimKeys": True,
        "dataStore": store,
        "tracer": {"@type": "Stdout", "enable": True, "level": "info", "ansi": False},
    }
    call("x:Bootstrap/set", {"update": {"singleton": settings}})


def setup(name, address):
    """As scripts/add-node.sh does it on real servers."""
    other = {"source": "target", "target": "source"}[name]
    network = os.environ["MOVE_NETWORK"]
    environment = {
        **os.environ,
        "STALWART_NODE": name,
        "STALWART_PLATFORM_DOMAIN": f"{name}.test",
        "STALWART_PEER_CERTIFICATES": "any",
    }

    def run(*command):
        done = subprocess.run(
            [sys.executable, bootstrap.__file__, *command],
            env=environment,
            check=True,
            stdout=subprocess.PIPE,
            text=True,
        )
        return done.stdout

    run("limits")
    run("sending")
    run("own-domain", "operator@outside.test")
    run("bans", network)
    # Closes the addresses of Exchange. Without that the key for automatic replies is not used.
    run("phones", "off", network.rsplit(".", 1)[0] + ".253")
    run("relay", "outside:1025")
    run("peers", f"{other}={address}={address}")
    # STALWART_SOURCE_API_KEY, the one with which the provisioning worker works.
    made = dict(line.split("=", 1) for line in run("create-keys").splitlines())
    print(f"MOVE_{name.upper()}_PLATFORM_KEY={made[f'STALWART_{name.upper()}_API_KEY']}")
    for line in run("create-move-keys", network).splitlines():
        # RM__MOVE_NODES__SOURCE__API_KEY becomes MOVE_SOURCE_KEY.
        key, secret = line.split("=", 1)
        key = key.rsplit("__", 1)[1].replace("API_KEY", "KEY")
        print(f"MOVE_{name.upper()}_{key}={secret}")
    secret = run("create-import-keys", network).split("=", 1)[1].strip()
    print(f"MOVE_{name.upper()}_IMPORT_KEY={secret}")
    secret = run("create-absence-keys", network).split("=", 1)[1].strip()
    print(f"MOVE_{name.upper()}_ABSENCE_KEY={secret}")


if __name__ == "__main__":
    {"init": init, "setup": setup}[sys.argv[1]](*sys.argv[2:])
