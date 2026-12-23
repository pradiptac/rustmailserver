#!/usr/bin/env python3
"""Lifecycle of mailboxes through the API of the running development
environment, checked with real SMTP and IMAP, also while the worker is killed.

    python3 scripts/test-mailboxes.py

Only the proof of ownership and the DNS results are written to the database,
because the domains do not exist. Removes its domains and blocks its
administrator at the end."""

import time

from live_tests import *

ONE, TWO = f"a{RUN}.example", f"b{RUN}.example"


def interrupted(work):
    """Kills the worker again and again while it works, then lets it finish."""
    for pause in (0.3, 0.6, 1.0):
        time.sleep(pause)
        compose("kill", "provisioning-worker")
        # A dead worker keeps its work for two minutes. That need not be waited for.
        for table in ("mailboxes", "mail_forwarders"):
            sql(f"UPDATE mail.{table} SET leased_until = NULL WHERE leased_until IS NOT NULL")
        compose("start", "provisioning-worker")
    until("the interrupted work", work, 90)


def main(customer):
    make_domain(customer, ONE)
    make_domain(customer, TWO)
    sql(f"UPDATE mail.domains SET sending_since = now() WHERE name = '{TWO}'")
    anna, ben = f"anna@{ONE}", f"ben@{TWO}"
    a = make_mailbox(anna, aliases=["info"], display_name="Anna Berg")
    b = make_mailbox(ben, quota_bytes=10 * MIB)
    expect("inbox", inbox(anna), [])
    expect("sending before DNS is right", send(anna, ben, "early"), False)
    sql(f"UPDATE mail.domains SET sending_since = now() WHERE name = '{ONE}'")
    settled(a)
    expect("sending", send(anna, ben, "first"), True)
    arrives(ben, "first")
    ok("create, sign in, send once DNS is right, receive")

    expect("sending", send(ben, f"info@{ONE}", "to alias"), True)
    arrives(anna, "to alias")
    expect("sending as alias", send(f"info@{ONE}", ben, "as alias", login=anna), True)
    arrives(ben, "as alias")
    call("PUT", f"/mailboxes/{a}/aliases", {"aliases": ["sales"]})
    settled(a)
    send(ben, f"info@{ONE}", "to old alias")
    expect("sending", send(ben, f"sales@{ONE}", "to new alias"), True)
    arrives(anna, "to new alias")
    expect("mail to the old alias", "to old alias" in inbox(anna), False)
    ok("aliases receive and send, and end")

    body = {"address": f"team@{ONE}", "destinations": [ben]}
    team = call("POST", "/forwarders", body, 202)["id"]
    path = f"/forwarders/{team}"
    until("forwarding address", lambda: call("GET", path)["pending"] is False)
    expect("sending", send(anna, f"team@{ONE}", "to team"), True)
    arrives(ben, "to team")
    ok("a forwarding address passes mail on")

    for number in range(3):
        send(anna, ben, f"big {number}", size=4 * MIB)
    until("two big messages", lambda: sum("big" in s for s in inbox(ben)) == 2)
    time.sleep(3)
    expect("big messages in a full mailbox", sum("big" in s for s in inbox(ben)), 2)
    sql(f"UPDATE mail.mailboxes SET next_run_at = now() WHERE id = '{b}'")
    until("usage", lambda: (call("GET", f"/mailboxes/{b}")["used_bytes"] or 0) > 8 * MIB)
    call("PATCH", f"/mailboxes/{b}", {"quota_bytes": 5 * MIB}, 422)
    call("PATCH", f"/mailboxes/{b}", {"quota_bytes": 20 * MIB})
    settled(b)
    ok("a full mailbox takes no more, and its usage is known")

    for reason, stored in (("admin", True), ("abuse", False)):
        act(a, "suspend", {"reason": reason})
        expect(f"sign-in while suspended ({reason})", inbox(anna), None)
        expect(f"sending while suspended ({reason})", send(anna, ben, "no"), False)
        send(ben, anna, f"during {reason}")
        time.sleep(2)
        act(a, "restore")
        if stored:
            arrives(anna, f"during {reason}")
        else:
            expect("mail during abuse", f"during {reason}" in inbox(anna), False)
    ok("suspension of a mailbox by each reason")

    for reason, stored in (("billing", True), ("abuse", False)):
        call("POST", f"/customers/{customer}/suspend", {"reason": reason})
        settled(a)
        settled(b)
        until("forwarding address", lambda: call("GET", path)["pending"] is False)
        expect("sign-in", (inbox(anna), inbox(ben)), (None, None))
        call("POST", f"/customers/{customer}/restore")
        settled(a)
        settled(b)
        until("forwarding address", lambda: call("GET", path)["pending"] is False)
        send(anna, f"team@{ONE}", f"team after {reason}")
        arrives(ben, f"team after {reason}")
    ok("suspension of the customer and back, with everything as before")

    server = imaplib.IMAP4_SSL("127.0.0.1", IMAP, ssl_context=TLS, timeout=15)
    server.login(anna, PASSWORD)
    act(a, "password", {"password": OTHER}, 202)
    try:
        alive = server.noop()[0] == "OK"
    except (imaplib.IMAP4.error, OSError):
        alive = False
    server.shutdown()
    expect("the open connection", alive, False)
    expect("old and new password", (inbox(anna), inbox(anna, OTHER) is None), (None, False))
    act(a, "password", {"password": PASSWORD}, 202)
    ok("a new password ends the old one and open connections")

    before = inbox(anna)
    call("DELETE", f"/mailboxes/{a}", status=202)
    settled(a)
    expect("sign-in", inbox(anna), None)
    act(a, "restore")
    expect("mail after restoring", inbox(anna), before)
    call("DELETE", f"/mailboxes/{a}", status=202)
    sql(f"UPDATE mail.mailboxes SET purge_at = now(), next_run_at = now() WHERE id = '{a}'")
    gone = lambda box: sql(f"SELECT status FROM mail.mailboxes WHERE id = '{box}'") == "deleted"
    until("the end of 30 days", lambda: gone(a))
    a = make_mailbox(anna)
    expect("mail in a new mailbox", inbox(anna), [])
    ok("delete, restore with all mail, destroy after the time, and create anew")

    rows = "".join(f"n{n}@{ONE},{PASSWORD}\n" for n in range(40))
    made = call("POST", "/mailboxes/import", {"csv": f"address,password\n{rows}"}, 202)
    call("POST", "/forwarders", {"address": f"all@{ONE}", "destinations": [ben]}, 202)
    path = f"/mailboxes/imports/{made['id']}"
    call("POST", f"/mailboxes/{b}/suspend", {"reason": "admin"})
    interrupted(lambda: call("GET", path)["done"] == 40)
    settled(b)
    expect("the suspension", inbox(ben), None)
    act(b, "restore")
    for n in (0, 13, 27, 39):
        expect(f"imported mailbox {n}", inbox(f"n{n}@{ONE}"), [])
    for box in made["mailboxes"]:
        call("DELETE", f"/mailboxes/{box['id']}?permanent=true", status=202)
    left = f"SELECT count(*) FROM mail.mailboxes WHERE import_id = '{made['id']}' AND status <> 'deleted'"
    interrupted(lambda: sql(left) == "0")
    expect("deleted mailboxes", [inbox(f"n{n}@{ONE}") for n in (0, 13, 27, 39)], [None] * 4)
    expect("other mailboxes", inbox(anna), [])
    ok("create 40, suspend, and destroy 40 while the worker is killed six times")


admin = f"mailboxes-{RUN}@platform.test"
sign_in(admin)
try:
    customer = call("POST", "/customers", {"name": f"Mailboxes {RUN}"}, 201)["id"]
    # This is not about subscriptions.
    sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
    try:
        main(customer)
    finally:
        compose("up", "-d", "--no-deps", "provisioning-worker")
        clean(customer)
    ok("everything removed")
finally:
    sql(f"UPDATE identity.users SET status = 'blocked' WHERE email = '{admin}'")
