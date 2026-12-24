#!/usr/bin/env python3
"""That an upgrade keeps everything. On an environment of the old version with the
demo data, then again after `scripts/dev-up.sh --build` of the new one:

    python3 scripts/test-upgrade.py before
    python3 scripts/test-upgrade.py after

Works with the live tests of both versions; copy it into the old one."""

from live_tests import *

FILE = ".upgrade-test.json"
# What a person or the books would miss. Only columns that both versions have.
KEPT = {
    "users": "SELECT id, email, status FROM identity.users",
    "resellers": "SELECT id, name, status FROM reseller.resellers",
    "customers": "SELECT id, name, status, reseller_id FROM customer.customers",
    "domains": "SELECT id, name, status, engine_id FROM mail.domains",
    "mailboxes": "SELECT id, engine_id, status FROM mail.mailboxes",
    "addresses": "SELECT * FROM mail.addresses",
    "forwarders": "SELECT id, engine_id, status FROM mail.mail_forwarders",
    "ledger": "SELECT * FROM reseller.wallet_ledger",
    "wallets": "SELECT * FROM reseller.reseller_wallets",
    "subscriptions": "SELECT id, status, plan_id FROM billing.subscriptions",
    "charges": "SELECT * FROM billing.charges",
    "documents": "SELECT * FROM billing.documents",
}
MAILBOXES = """SELECT a.local_part || '@' || d.name FROM mail.mailboxes m
    JOIN mail.addresses a ON a.mailbox_id = m.id AND NOT a.alias
    JOIN mail.domains d ON d.id = m.domain_id WHERE m.status = 'active' ORDER BY 1"""


def state():
    rows = {name: sql(f"SELECT to_jsonb(q) FROM ({query}) q ORDER BY to_jsonb(q)::text").splitlines()
            for name, query in KEPT.items()}
    mail = {address: inbox(address) for address in sql(MAILBOXES).splitlines()}
    return {"rows": rows, "mail": mail}


def neighbours(addresses):
    """Pairs that write to each other, so that nothing leaves the machine."""
    return list(zip(addresses, addresses[1:] + addresses[:1]))


def exchange(addresses, subject):
    for sender, to in neighbours(addresses):
        expect(f"sending from {sender}", send(sender, to, subject), True)
        arrives(to, subject)
        time.sleep(0.5)  # the mail server takes 5 connections a second from one address


if sys.argv[1:] == ["before"]:
    addresses = sql(MAILBOXES).splitlines()
    if len(addresses) < 3:
        sys.exit("Fill the environment first: python3 scripts/demo-data.py")
    exchange(addresses, "before the upgrade")
    with open(FILE, "w") as file:
        json.dump(state(), file)
    ok(f"{len(addresses)} mailboxes and the books are noted in {FILE}")
elif sys.argv[1:] == ["after"]:
    with open(FILE) as file:
        before = json.load(file)
    now = state()
    for name, rows in before["rows"].items():
        lost = set(rows) - set(now["rows"][name])
        if lost:
            sys.exit(f"FAIL  {len(lost)} of {len(rows)} rows of {name} are gone or changed: {sorted(lost)[0]}")
    ok("people, domains, mailboxes and books are as before")
    for address, subjects in before["mail"].items():
        expect(f"mail of {address}", now["mail"].get(address), subjects)
    ok(f"{len(before['mail'])} people sign in with their old password and find their mail")
    exchange(list(before["mail"]), f"after the upgrade {RUN}")
    ok("they send and receive")
    homeless = "SELECT count(*) FROM mail.domains WHERE status = 'active' AND mail_node_id IS NULL"
    expect("active domains without a mail server", sql(homeless), "0")
    ok("every domain has its mail server")
else:
    sys.exit(__doc__)
