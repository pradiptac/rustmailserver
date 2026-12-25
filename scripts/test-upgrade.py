#!/usr/bin/env python3
"""That an upgrade keeps everything. On an environment of the old version with the
demo data, then again after `scripts/dev-up.sh --build` of the new one:

    python3 scripts/test-upgrade.py before
    python3 scripts/test-upgrade.py after

Looks at every mailbox on every mail server, also at those that nobody may open, so
make some first: suspended, deleted, not allowed to send. Works with the live tests of
both versions; copy it into the old one."""

from live_tests import *

FILE = ".upgrade-test.json"
# What a person or the books would miss. Only columns that both versions have.
KEPT = {
    "users": "SELECT id, email, status FROM identity.users",
    "resellers": "SELECT id, name, status FROM reseller.resellers",
    "customers": "SELECT id, name, status, reseller_id FROM customer.customers",
    "domains": "SELECT id, name, state, engine_id, mail_node_id, mail_code, sending_since FROM mail.domains",
    "DNS entries": "SELECT domain_id, purpose, name, value FROM mail.domain_dns_records",
    "mailboxes": """SELECT id, engine_id, state, suspension_reason, purge_at, quota_bytes, allow_imap,
        allow_pop3, allow_manage_sieve, allow_sending FROM mail.mailboxes""",
    "addresses": "SELECT * FROM mail.addresses",
    "forwarders": "SELECT id, engine_id, status FROM mail.mail_forwarders",
    "ledger": "SELECT * FROM reseller.wallet_ledger",
    "wallets": "SELECT * FROM reseller.reseller_wallets",
    "subscriptions": """SELECT id, status, plan_id, period_start, period_end, next_plan_id, next_interval,
        next_extra_mailboxes, cancel_at_period_end FROM billing.subscriptions""",
    "charges": "SELECT * FROM billing.charges",
    "documents": "SELECT * FROM billing.documents",
}
MAILBOXES = """SELECT a.local_part || '@' || d.name || ' ' || n.name || ' '
        || (m.state = 'active' AND d.state = 'active' AND m.allow_sending AND d.sending_since IS NOT NULL)
    FROM mail.mailboxes m JOIN mail.addresses a ON a.mailbox_id = m.id AND NOT a.alias
    JOIN mail.domains d ON d.id = m.domain_id JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
    ORDER BY 1"""


def mail(address, node):
    """Folder by folder what a mail program remembers, or None if it is refused. With
    another UIDVALIDITY or other numbers it would load everything again."""
    server = imaplib.IMAP4_SSL("127.0.0.1", port(SERVERS[node], 993), ssl_context=TLS, timeout=30)
    try:
        try:
            server.login(address, PASSWORD)
        except (imaplib.IMAP4.error, OSError):
            return None
        folders = {}
        for line in server.list()[1]:
            folder = re.search(rb'"([^"]*)"$|(\S+)$', line)
            folder = (folder[1] or folder[2]).decode()
            server.select(f'"{folder}"', readonly=True)
            found = server.uid("FETCH", "1:*", "(FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (SUBJECT)])")[1]
            folders[folder] = {
                "numbers": server.response("UIDVALIDITY")[1][0].decode(),
                # Without the number in the folder, which the server gives anew.
                "messages": sorted([item[0].decode().split(" ", 1)[1], item[1].decode().strip()]
                                   for item in found if isinstance(item, tuple))}
        return folders
    finally:
        server.shutdown()


def everything(node, key, kind):
    """All objects of a kind on a mail server."""
    prefix = "STALWART" if node == "node01" else f"STALWART_{node.upper()}"
    with open(".env") as file:
        secret = re.search(f"^{prefix}_{key}=(.*)$", file.read(), re.M)[1]
    body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [[f"x:{kind}/get", {"ids": None}, "0"]]}
    request = urllib.request.Request(
        f"http://127.0.0.1:{port(SERVERS[node], 8080)}/jmap/", json.dumps(body).encode(),
        {"authorization": f"Bearer {secret}", "content-type": "application/json"})
    with NO_PROXY.open(request, timeout=30) as reply:
        return json.load(reply)["methodResponses"][0][1]["list"]


def keys(node):
    """What the mail server signs with."""
    found = everything(node, "API_KEY", "DkimSignature")
    if not found:
        sys.exit(f"FAIL  {node} has no key for signing")
    return sorted(json.dumps(key, sort_keys=True) for key in found)


def outside(path, body=None):
    """Mailpit takes all mail to the outside."""
    request = urllib.request.Request(f"http://127.0.0.1:{port('mailpit', 8025)}/api/v1/{path}",
                                     body and json.dumps(body).encode(), method="PUT" if body else "GET")
    with NO_PROXY.open(request) as reply:
        return json.load(reply)


def refuse_for_now(percent):
    outside("chaos", {"Recipient": {"ErrorCode": 451, "Probability": percent}})


def waiting(node):
    return f"waits-at-{node}@outside.test"


def state():
    rows = {name: sql(f"SELECT to_jsonb(q) FROM ({query}) q ORDER BY to_jsonb(q)::text").splitlines()
            for name, query in KEPT.items()}
    boxes = {address: [node, mail(address, node), may == "true"]
             for address, node, may in (line.split() for line in sql(MAILBOXES).splitlines())}
    nodes = sql("SELECT name FROM infrastructure.mail_nodes ORDER BY 1").splitlines()
    return {"rows": rows, "mail": boxes, "keys": {node: keys(node) for node in nodes}}


def exchange(boxes, subject):
    """Everybody writes to the next one, so nothing leaves the machine."""
    writers = [(address, node) for address, (node, folders, may) in boxes.items() if may and folders is not None]
    if len(writers) < 3:
        sys.exit("Fill the environment first: python3 scripts/demo-data.py")
    for (sender, node), (to, there) in zip(writers, writers[1:] + writers[:1]):
        expect(f"sending from {sender}", send(sender, to, subject, node=node), True)
        arrives(to, subject, node=there)
        time.sleep(0.5)  # the mail server takes 5 connections a second from one address


if sys.argv[1:] == ["before"]:
    boxes = state()["mail"]
    exchange(boxes, "before the upgrade")
    refuse_for_now(100)
    for node in {node: address for address, (node, _, may) in boxes.items() if may}:
        sender = next(address for address, (at, _, may) in boxes.items() if at == node and may)
        expect("sending", send(sender, waiting(node), waiting(node), node=node), True)
        until("mail that waits", lambda: waiting(node) in json.dumps(everything(node, "QUEUE_KEY", "QueuedMessage")))
    noted = state()
    with open(FILE, "w") as file:
        json.dump(noted, file)
    closed = [address for address, (_, folders, _) in noted["mail"].items() if folders is None]
    ok(f"{len(noted['mail'])} mailboxes, {len(closed)} of them closed, and the books are noted in {FILE}. "
       "Mail to the outside waits now. Upgrade.")
elif sys.argv[1:] == ["after"]:
    with open(FILE) as file:
        before = json.load(file)
    now = state()
    for name, rows in before["rows"].items():
        lost = set(rows) - set(now["rows"][name])
        if lost:
            sys.exit(f"FAIL  {len(lost)} of {len(rows)} rows of {name} are gone or changed: {sorted(lost)[0]}")
    ok("people, domains, mailboxes and books are as before")
    for node, known in before["keys"].items():
        expect(f"keys for signing of {node}", now["keys"].get(node), known)
    ok("every mail server signs with the same keys")
    # One list tells more than the first difference.
    changed = [address for address, (_, folders, _) in before["mail"].items()
               if now["mail"].get(address, [None, None])[1] != folders]
    if changed:
        address = changed[0]
        expect(f"{len(changed)} mailboxes changed, first {address}", now["mail"].get(address), before["mail"][address])
    closed = [address for address, (_, folders, _) in before["mail"].items() if folders is None]
    ok(f"{len(before['mail']) - len(closed)} people sign in with their old password and find their mail, with the "
       f"same numbers for mail programs; {len(closed)} mailboxes are closed as before")
    # What had to go back to its sender would be a message more in the inbox, above.
    refuse_for_now(0)
    for node in before["keys"]:
        queued = waiting(node) in json.dumps(everything(node, "QUEUE_KEY", "QueuedMessage"))
        if not queued and outside(f"search?query=to:{waiting(node)}")["messages_count"] != 1:
            sys.exit(f"FAIL  the message that waited at {node} is gone")
    ok("mail that waited to be sent waits on, or has been delivered")
    exchange(before["mail"], f"after the upgrade {RUN}")
    ok("they send and receive")
    for address, (node, folders, may) in before["mail"].items():
        if folders is not None and not may:
            expect(f"sending from {address}", send(address, address, "no", node=node), False)
    ok("who could not send still cannot")
    homeless = "SELECT count(*) FROM mail.domains WHERE status = 'active' AND mail_node_id IS NULL"
    expect("active domains without a mail server", sql(homeless), "0")
    ok("every domain has its mail server")
else:
    sys.exit(__doc__)
