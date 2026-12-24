#!/usr/bin/env python3
"""Sets up one of the two mail servers of scripts/test-move-engine.sh.

init NAME            completes bootstrap mode
setup NAME ADDRESS   limits, routes for moved domains to the other server at
                     ADDRESS, and the keys, printed as NAME=secret lines
"""

import os
import secrets
import subprocess
import sys

import stalwart_bootstrap as bootstrap
from stalwart_bootstrap import call

# What the permanent key of the moving process needs, on every server: what its
# short-lived keys get (crates/mail-engine/src/moving/keys.rs), and these three.
MOVE_KEY = """
authenticate impersonate unlimitedRequests unlimitedUploads
sysApiKeyGet sysApiKeyCreate sysApiKeyDestroy
sysSystemSettingsUpdate sysActionCreate actionReloadSettings actionReloadLookupStores
sysDomainGet sysAccountGet sysDkimSignatureGet sysDkimSignatureQuery
sysMemoryLookupKeyValueGet sysMemoryLookupKeyValueQuery sysMemoryLookupKeyValueCreate
sysMemoryLookupKeyValueDestroy
sysQueuedMessageGet sysQueuedMessageQuery
sysMtaRouteGet sysMtaOutboundStrategyGet sysMtaStageRcptGet
sysMaskedEmailGet sysPublicKeyGet sysPublicKeyCreate
sysAccountSettingsGet sysAccountSettingsUpdate
jmapBlobGet jmapEmailGet jmapEmailQuery jmapEmailImport jmapEmailUpdate jmapEmailDestroy
jmapMailboxGet jmapMailboxCreate jmapMailboxUpdate jmapMailboxDestroy
jmapAddressBookGet jmapAddressBookCreate jmapAddressBookUpdate jmapAddressBookDestroy
jmapContactCardGet jmapContactCardQuery jmapContactCardCreate jmapContactCardUpdate
jmapContactCardDestroy
jmapCalendarGet jmapCalendarCreate jmapCalendarUpdate jmapCalendarDestroy
jmapCalendarEventGet jmapCalendarEventQuery jmapCalendarEventCreate jmapCalendarEventUpdate
jmapCalendarEventDestroy
jmapFileNodeGet jmapFileNodeQuery jmapFileNodeCreate jmapFileNodeUpdate jmapFileNodeDestroy
jmapIdentityGet jmapIdentityCreate jmapIdentityUpdate jmapIdentityDestroy
jmapSieveScriptGet jmapSieveScriptCreate jmapSieveScriptDestroy
jmapVacationResponseGet jmapVacationResponseUpdate
sysMailRuleGet sysMailRuleCreate sysMailRuleDestroy
sysBlockedSenderGet sysBlockedSenderCreate sysBlockedSenderDestroy
sysSafeSenderGet sysSafeSenderCreate sysSafeSenderDestroy
sysCalendarSettingsGet sysCalendarSettingsUpdate
""".split()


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


def create(kind, value):
    return call(f"x:{kind}/set", {"create": {"new": value}})["created"]["new"]


def single(kind, value):
    call(f"x:{kind}/set", {"update": {"singleton": value}})


def setup(name, address):
    other = {"source": "target", "target": "source"}[name]
    environment = {**os.environ, "STALWART_PLATFORM_DOMAIN": f"{name}.test"}

    def run(*command):
        done = subprocess.run(
            [sys.executable, bootstrap.__file__, *command],
            env=environment,
            check=True,
            capture_output=True,
            text=True,
        )
        return done.stdout

    run("limits")
    run("bans", os.environ["MOVE_NETWORK"])
    run("relay", "outside:1025")
    for line in run("create-keys").splitlines():
        if line.startswith("STALWART_API_KEY="):
            print(f"MOVE_{name.upper()}_PROVISIONING_KEY={line.split('=', 1)[1]}")

    # As scripts/add-node.sh does it on real servers.
    route = {
        "@type": "Relay",
        "name": other,
        "description": "ResellerMail: other mail server",
        "host": address,
        "port": 25,
        "implicitTls": False,
        "allowInvalidCerts": True,
    }
    create("MtaRoute", route)
    moved = {"if": "key_exists('moved', rcpt_domain)", "then": "key_get('moved', rcpt_domain)"}
    local = {"if": "is_local_domain(rcpt_domain)", "then": "'local'"}
    single(
        "MtaOutboundStrategy",
        {
            "route": {"match": {"0": moved, "1": local}, "else": "'relay'"},
            "tls": {"match": {}, "else": "'invalid-tls'"},
        },
    )
    relaying = {"match": {"0": {**moved, "then": "true"}}, "else": "!is_empty(authenticated_as)"}
    single("MtaStageRcpt", {"allowRelaying": relaying})
    # The first entry creates the list, which the rules need to exist.
    create(
        "MemoryLookupKeyValue",
        {"namespace": "moved", "key": "placeholder.invalid", "value": other, "isGlobPattern": False},
    )

    domain = call("x:Domain/query", {"filter": {"name": f"{name}.test"}})["ids"][0]
    account = create(
        "Account",
        {
            "@type": "User",
            "name": "svc-move",
            "domainId": domain,
            "description": "ResellerMail moving process",
            "roles": {"@type": "Admin"},
            "credentials": {"0": {"@type": "Password", "secret": secrets.token_urlsafe(48)}},
            # The default of 5 is not enough for several moves at a time.
            "quotas": {"maxApiKeys": 50},
        },
    )["id"]
    key = {
        "description": "ResellerMail moving process",
        "permissions": {"@type": "Replace", "permissions": dict.fromkeys(MOVE_KEY, True)},
    }
    created = call("x:ApiKey/set", {"accountId": account, "create": {"new": key}})
    print(f"MOVE_{name.upper()}_KEY={created['created']['new']['secret']}")


if __name__ == "__main__":
    {"init": init, "setup": setup}[sys.argv[1]](*sys.argv[2:])
