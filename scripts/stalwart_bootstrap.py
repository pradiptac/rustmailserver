#!/usr/bin/env python3
"""First-time setup of a mail node through Stalwart's management API.

init        completes bootstrap mode: PostgreSQL store, host name, log output
create-key  creates the control-plane service account and prints its API key

Both can be repeated. Reads STALWART_URL and STALWART_RECOVERY_PASSWORD.
"""

import base64
import json
import os
import secrets
import sys
import urllib.request

DOMAIN = os.environ.get("STALWART_PLATFORM_DOMAIN", "platform.test")
HOSTNAME = os.environ.get("STALWART_HOSTNAME", f"mail.{DOMAIN}")
SERVICE_ACCOUNT = "svc-control-plane"
KEY_DESCRIPTION = "ResellerMail control plane"
MANAGED_OBJECTS = ("Domain", "Account", "DkimSignature")


def call(method, arguments):
    """One JMAP method call as the recovery administrator."""
    user = f"recovery:{os.environ['STALWART_RECOVERY_PASSWORD']}".encode()
    request = urllib.request.Request(
        os.environ["STALWART_URL"].rstrip("/") + "/jmap/",
        json.dumps(
            {
                "using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
                "methodCalls": [[method, arguments, "0"]],
            }
        ).encode(),
        {
            "Content-Type": "application/json",
            "Authorization": "Basic " + base64.b64encode(user).decode(),
        },
    )
    # The node is always local or on a private network: never use a proxy.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(request, timeout=90) as response:
        name, result, _ = json.load(response)["methodResponses"][0]
    failures = [
        result[k] for k in ("notCreated", "notUpdated", "notDestroyed") if result.get(k)
    ]
    if name == "error" or failures:
        sys.exit(f"{method} failed: {json.dumps(failures or result)}")
    return result


def init():
    if call("x:Bootstrap/get", {"ids": ["singleton"]})["notFound"]:
        print("already bootstrapped")
        return
    call(
        "x:Bootstrap/set",
        {
            "update": {
                "singleton": {
                    "defaultHostname": HOSTNAME,
                    "defaultDomain": DOMAIN,
                    "requestTlsCertificate": False,
                    "generateDkimKeys": True,
                    "dataStore": {
                        "@type": "PostgreSql",
                        "host": "postgres",
                        "port": 5432,
                        "database": "stalwart_mail_node01",
                        "authUsername": "stalwart_node01",
                        "authSecret": {
                            "@type": "EnvironmentVariable",
                            "variableName": "STALWART_DB_PASSWORD",
                        },
                    },
                    "tracer": {
                        "@type": "Stdout",
                        "enable": True,
                        "level": "info",
                        "ansi": False,
                    },
                }
            }
        },
    )
    print("bootstrapped")


def service_account():
    domain = call("x:Domain/query", {"filter": {"name": DOMAIN}})["ids"][0]
    found = call(
        "x:Account/query", {"filter": {"name": SERVICE_ACCOUNT, "domainId": domain}}
    )["ids"]
    if found:
        return found[0]
    created = call(
        "x:Account/set",
        {
            "create": {
                "new": {
                    "@type": "User",
                    "name": SERVICE_ACCOUNT,
                    "domainId": domain,
                    "description": KEY_DESCRIPTION,
                    "roles": {"@type": "Admin"},
                    # Nobody keeps this password; only the API key is used.
                    "credentials": {
                        "0": {"@type": "Password", "secret": secrets.token_urlsafe(48)}
                    },
                }
            }
        },
    )
    return created["created"]["new"]["id"]


def create_key():
    account = service_account()
    # Stalwart lets a caller manage only accounts whose permissions it holds
    # itself. The key therefore gets the User role plus the objects we manage,
    # which also means it cannot create or change administrators.
    roles = call("x:Role/get", {"ids": None})["list"]
    permissions = dict(
        next(r for r in roles if r["description"] == "User")["enabledPermissions"]
    )
    for name in MANAGED_OBJECTS:
        for operation in ("Get", "Query", "Create", "Update", "Destroy"):
            permissions[f"sys{name}{operation}"] = True

    # A key left over from an interrupted run is useless: its secret is gone.
    existing = call("x:ApiKey/get", {"accountId": account, "ids": None})["list"]
    stale = [k["id"] for k in existing if k["description"] == KEY_DESCRIPTION]
    if stale:
        call("x:ApiKey/set", {"accountId": account, "destroy": stale})
    created = call(
        "x:ApiKey/set",
        {
            "accountId": account,
            "create": {
                "new": {
                    "description": KEY_DESCRIPTION,
                    "permissions": {"@type": "Replace", "permissions": permissions},
                }
            },
        },
    )
    print(created["created"]["new"]["secret"])


if __name__ == "__main__":
    commands = {"init": init, "create-key": create_key}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        sys.exit(__doc__)
    commands[sys.argv[1]]()
