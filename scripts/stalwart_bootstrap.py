#!/usr/bin/env python3
"""First-time setup of a mail node through Stalwart's management API.

init        completes bootstrap mode: PostgreSQL store, host name, log output
relay       development only: sends all outside mail to the host given as
            HOST:PORT, so that test mail never leaves the machine
limits      limits how many recipients a sender reaches
bans        takes the address of webmail users from the reverse proxy, gives
            bans an end, and never bans the given addresses and networks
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


HOUR = 60 * 60 * 1000
# Naming the recipient makes the server count each of them, not only messages.
SIGNED_IN = "!is_empty(authenticated_as) && !is_empty(rcpt)"
# Recipients: description, keys, condition, count, period in milliseconds.
# "authenticatedAs" is the account and not the address, so aliases share a limit.
LIMITS = (
    ("ResellerMail: mailbox per hour", ["authenticatedAs"], SIGNED_IN, 100, HOUR),
    ("ResellerMail: mailbox per day", ["authenticatedAs"], SIGNED_IN, 500, 24 * HOUR),
    ("ResellerMail: domain per hour", ["senderDomain"], SIGNED_IN, 1000, HOUR),
    # Stalwart's own rule, by its name. It also counts mail to our mailboxes,
    # where all senders at gmail.com together reach 25 an hour soon, and so do
    # the alerts and scanners of a company. There the next one applies.
    (
        "Sender address to recipient throttle",
        ["senderDomain", "rcpt"],
        "!is_local_domain(rcpt_domain)",
        25,
        HOUR,
    ),
    (
        "ResellerMail: domain to one mailbox per hour",
        ["senderDomain", "rcpt"],
        "is_local_domain(rcpt_domain)",
        500,
        HOUR,
    ),
)
# Failures of one address, or for one mailbox, before the address is banned, and
# for how long. Bans apply to all protocols and to everybody behind the address,
# so a phone that keeps trying an old password must not lock out its office.
BANS = {
    "authBan": (100, HOUR, HOUR),
    # Mail to addresses that do not exist.
    "abuseBan": (100, HOUR, HOUR),
    # Connections that do nothing.
    "loiterBan": (150, HOUR, HOUR),
    # Asking for paths like /wp-login.php bans at the first request.
    "scanBan": (30, HOUR, HOUR),
}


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


def limits():
    """Takes effect when the server restarts."""
    known = call("x:MtaInboundThrottle/get", {"ids": None})["list"]
    ids = {entry["description"]: entry["id"] for entry in known}
    for description, keys, condition, count, period in LIMITS:
        limit = {
            "enable": True,
            "description": description,
            "key": {key: True for key in keys},
            "match": {"else": condition},
            "rate": {"count": count, "period": period},
        }
        if description in ids:
            call("x:MtaInboundThrottle/set", {"update": {ids[description]: limit}})
        else:
            call("x:MtaInboundThrottle/set", {"create": {"new": limit}})
    print("sending is limited")


def bans(*trusted):
    """Takes effect when the server restarts."""
    # The last entry of X-Forwarded-For, which our proxy writes. Whoever reaches
    # the HTTP port without the proxy can claim any address: keep it private.
    source = {"clientIpSource": "xForwardedFor", "forwardedHops": 1}
    call("x:Http/set", {"update": {"singleton": source}})
    # Our own processes do not come through the proxy. Without this, the server
    # writes a warning for every request of theirs.
    for tracer in call("x:Tracer/get", {"ids": None})["list"]:
        quiet = {
            "events": {"http.x-forwarded-missing": True},
            "eventsPolicy": "exclude",
        }
        call("x:Tracer/set", {"update": {tracer["id"]: quiet}})
    rules = {}
    for name, (count, period, length) in BANS.items():
        rules[f"{name}Rate"] = {"count": count, "period": period}
        rules[f"{name}Period"] = length
    call("x:Security/set", {"update": {"singleton": rules}})

    reason = "ResellerMail: own processes"
    known = call("x:AllowedIp/get", {"ids": None})["list"]
    ours = {entry["address"]: entry["id"] for entry in known if entry["reason"] == reason}
    if stale := [ours[address] for address in ours if address not in trusted]:
        call("x:AllowedIp/set", {"destroy": stale})
    for address in set(trusted) - set(ours):
        new = {"address": address, "reason": reason}
        call("x:AllowedIp/set", {"create": {"new": new}})

    # From before bans had an end. Those that a person made stay.
    endless = [
        entry["id"]
        for entry in call("x:BlockedIp/get", {"ids": None})["list"]
        if not entry.get("expiresAt") and entry["reason"] != "manual"
    ]
    if endless:
        call("x:BlockedIp/set", {"destroy": endless})
    print(f"bans end; never banned: {' '.join(trusted)}")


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
        "limits": (limits, 0),
        "bans": (bans, None),
        "create-keys": (create_keys, 0),
    }
    command, count = commands.get("".join(sys.argv[1:2]), (None, 0))
    if command is None or count not in (None, len(sys.argv) - 2):
        sys.exit(__doc__)
    command(*sys.argv[2:])
