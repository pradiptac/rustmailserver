#!/usr/bin/env python3
"""First-time setup of a mail node through Stalwart's management API.

init        completes bootstrap mode: PostgreSQL store, host name, log output
relay       development only: sends all outside mail to the host given as
            HOST:PORT, so that test mail never leaves the machine
create-keys creates the control-plane service account and its API keys, and
            prints them as NAME=secret lines; everything that gave access to
            the account before stops working

All can be repeated. Reads STALWART_URL and STALWART_RECOVERY_PASSWORD.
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
ACCOUNT_DESCRIPTION = "ResellerMail control plane"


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


def relay(target):
    """Takes effect when the server restarts."""
    host, port = target.rsplit(":", 1)
    route = {
        "description": "Development: outside mail goes to a mail catcher",
        "host": host,
        "port": int(port),
        "implicitTls": False,
        "allowInvalidCerts": True,
    }
    known = call("x:MtaRoute/get", {"ids": None})["list"]
    found = [r["id"] for r in known if r["name"] == "relay"]
    if found:
        call("x:MtaRoute/set", {"update": {found[0]: route}})
    else:
        new = {"@type": "Relay", "name": "relay", **route}
        call("x:MtaRoute/set", {"create": {"new": new}})
    call(
        "x:MtaOutboundStrategy/set",
        {"update": {"singleton": {"route/else": "'relay'"}}},
    )
    print("outside mail goes to", target)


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
                    "description": ACCOUNT_DESCRIPTION,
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


def permissions(objects, operations):
    return {f"sys{name}{operation}": True for name in objects for operation in operations}


def create_keys():
    account = service_account()
    # Stalwart lets a caller manage only accounts whose permissions it holds
    # itself. The provisioning key therefore gets the User role plus the objects
    # we manage, which also means it cannot create or change administrators.
    roles = call("x:Role/get", {"ids": None})["list"]
    user = next(r for r in roles if r["description"] == "User")["enabledPermissions"]
    keys = {
        "STALWART_API_KEY": (
            "ResellerMail control plane",
            {
                **user,
                **permissions(
                    ("Domain", "Account", "DkimSignature", "MailingList"),
                    ("Get", "Query", "Create", "Update", "Destroy"),
                ),
            },
        ),
        # Whoever may "get" a queued message may also download its content;
        # Stalwart has no separate permission. Only the API gets this key.
        "STALWART_QUEUE_KEY": (
            "ResellerMail queue",
            {
                "authenticate": True,
                **permissions(("QueuedMessage",), ("Get", "Query", "Update", "Destroy")),
            },
        ),
        # Can count waiting messages, also by sender or recipient, but not read
        # them. Stalwart has no narrower permission.
        "STALWART_MONITOR_KEY": (
            "ResellerMail monitoring",
            {"authenticate": True, **permissions(("QueuedMessage",), ("Query",))},
        ),
    }
    # Secrets are shown only once, so new keys are needed each time. All old
    # access goes, not only our own keys: whoever stole the provisioning key may
    # have made further ones with it.
    for kind in ("ApiKey", "AppPassword"):
        old = call(f"x:{kind}/get", {"accountId": account, "ids": None})["list"]
        if old:
            stale = [entry["id"] for entry in old]
            call(f"x:{kind}/set", {"accountId": account, "destroy": stale})
    for name, (description, allowed) in keys.items():
        created = call(
            "x:ApiKey/set",
            {
                "accountId": account,
                "create": {
                    "new": {
                        "description": description,
                        "permissions": {"@type": "Replace", "permissions": allowed},
                    }
                },
            },
        )
        print(f"{name}={created['created']['new']['secret']}")


if __name__ == "__main__":
    commands = {
        "init": (init, 0),
        "relay": (relay, 1),
        "create-keys": (create_keys, 0),
    }
    command, count = commands.get("".join(sys.argv[1:2]), (None, 0))
    if command is None or len(sys.argv) != 2 + count:
        sys.exit(__doc__)
    command(*sys.argv[2:])
