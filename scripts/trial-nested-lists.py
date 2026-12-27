#!/usr/bin/env python3
"""Security review of phase 12: who gets into a list through an address of somebody else.

Needs the servers of scripts/test-move-engine.sh up, and their settings in the environment:
    MOVE_PREFIX=p12-s- MOVE_SUBNET=10.229.7 MOVE_PORTS=297 scripts/test-move-engine.sh up
    set -a; . target/p12-s-.env; set +a; scripts/trial-nested-lists.py
Ends with 1 as long as a stranger reaches the members of a list that is closed to him, or more
than 30 times an hour.
"""

import os
import smtplib
import subprocess
import sys
import time

os.environ["STALWART_URL"] = os.environ["MOVE_SOURCE_URL"]
os.environ["STALWART_RECOVERY_PASSWORD"] = os.environ["MOVE_ADMIN_PASSWORD"]
from stalwart_bootstrap import call  # noqa: E402

RUN = str(int(time.time()))
A, B = f"a{RUN}.test", f"b{RUN}.test"
CLOSED, WAY = f"everyone@{A}", f"way@{B}"


def make(kind, value):
    return call(f"x:{kind}/set", {"create": {"new": value}})["created"]["new"]["id"]


def write(to, subject, sender="stranger@outside.test"):
    text = f"From: {sender}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <{subject}.{time.time()}@outside.test>\r\n\r\nHello\r\n"
    time.sleep(0.4)  # The server takes five connections a second from one address.
    with smtplib.SMTP("127.0.0.1", int(os.environ["MOVE_SOURCE_SMTP"]), "outside.test", timeout=60) as server:
        try:
            server.sendmail(sender, [to], text)
            return "accepted"
        except (smtplib.SMTPRecipientsRefused, smtplib.SMTPResponseException) as refused:
            return str(refused)


def arrived():
    command = ["docker", "logs", os.environ["MOVE_SOURCE_CONTAINER"]]
    log = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=True).stdout
    if "RCPT TO" not in log:
        sys.exit("the log of the mail server cannot be read")
    lines = [line for line in log.splitlines() if "Message ingested" in line and f"alice@{A}" in line]
    # One line for alice and one for bob.
    return lines[::2]


manual = {"dkimManagement": {"@type": "Manual"}}
domains = {name: make("Domain", {"name": name, **manual}) for name in (A, B)}
for name in ("alice", "bob"):
    make("Account", {"@type": "User", "name": name, "domainId": domains[A],
                     "roles": {"@type": "User"}, "quotas": {"maxDiskQuota": 10**8},
                     "credentials": {"0": {"@type": "Password", "secret": f"Horse-Battery-{RUN}"}}})
# As the control plane writes them: a list for its own people, and a forwarding address of B.
make("MailingList", {"name": "everyone", "domainId": domains[A], "recipients": {f"alice@{A}": True, f"bob@{A}": True}})
make("MailingList", {"name": "way", "domainId": domains[B], "recipients": {CLOSED: True}})
make("MemoryLookupKeyValue", {"namespace": "lists", "key": CLOSED, "value": f"|{A}|", "isGlobPattern": False})
make("Action", {"@type": "ReloadLookupStores"})

print("a stranger to the closed list:", write(CLOSED, "direct"))
first = write(WAY, "around")
print("a stranger to the address of B:", first)
time.sleep(5)
reached = len(arrived())
print("messages for alice:", reached)
more = [write(WAY, f"many{n}") for n in range(35)]
time.sleep(10)
total = len(arrived())
print("of 35 more accepted:", more.count("accepted"), "- messages for alice now:", total)
sys.exit(1 if total else 0)
