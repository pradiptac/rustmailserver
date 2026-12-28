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


def own_filter(address, script):
    """Sets it as the owner of the mailbox does in the webmail."""
    login = base64.b64encode(f"{address}:{PASSWORD}".encode()).decode()

    def ask(path, body=None, kind="application/json"):
        request = urllib.request.Request(f"http://127.0.0.1:{port('stalwart', 8080)}/jmap/{path}", body and body.encode(),
                                         {"authorization": f"Basic {login}", "content-type": kind})
        with NO_PROXY.open(request, timeout=15) as reply:
            return json.load(reply)

    using = [f"urn:ietf:params:jmap:{part}" for part in ("core", "mail", "sieve")]
    account = ask("session")["primaryAccounts"][using[1]]
    blob = ask(f"upload/{account}/", script, "application/sieve")["blobId"]
    new = {"accountId": account, "create": {"n": {"name": uuid.uuid4().hex, "blobId": blob}}, "onSuccessActivateScript": "#n"}
    done = ask("", json.dumps({"using": using, "methodCalls": [["SieveScript/set", new, "0"]]}))
    expect("the filter is there", "n" in (done["methodResponses"][0][1].get("created") or {}), True)


def groups(people):
    """A shared mailbox and lists, with 40 people of the import."""
    anna, first, second = f"anna@{ONE}", f"n0@{ONE}", f"n1@{ONE}"
    box = {person["address"]: person["id"] for person in people}
    body = {"address": f"support@{ONE}", "kind": "shared", "members": list(box.values())[:20]}
    shared = call("POST", "/mailboxes", body, 202)["id"]
    # Between the mailbox and its members as well.
    interrupted(lambda: call("GET", f"/mailboxes/{shared}")["pending"] is False)
    support = f"support@{ONE}"
    folder = f"Shared Folders/{support}/INBOX"
    expect("sending", send(anna, support, "a question"), True)
    arrives(first, "a question", folder=folder)
    expect("a member reads", reads(first, shared), (True, True))
    expect("somebody else reads", reads(anna, shared), (False, False))
    expect("a member writes as it", send(support, anna, "an answer", login=first), True)
    arrives(anna, "an answer")
    expect("somebody else writes as it", send(support, anna, "no", login=anna), False)
    call("PUT", f"/mailboxes/{shared}/members", {"members": [box[second]]})
    settled(shared)
    expect("one who was taken out reads", reads(first, shared), (False, False))
    expect("one who was taken out writes", send(support, anna, "no", login=first), False)
    act(box[second], "suspend", {"reason": "admin"})
    settled(shared)
    act(box[second], "restore")
    settled(shared)
    expect("a member who came back reads", reads(second, shared), (True, True))
    act(shared, "suspend", {"reason": "admin"})
    expect("a member of a suspended one", reads(second, shared), (False, False))
    act(shared, "restore")
    ok("a shared mailbox is open for its members only, also after the worker was killed")

    body = {"address": f"everybody@{ONE}", "everyone": True, "internal_only": False}
    everybody = call("POST", "/lists", body, 202)["id"]
    path = f"/lists/{everybody}"
    interrupted(lambda: call("GET", path)["pending"] is False)
    expect("members", call("GET", path)["members"], 41)
    expect("sending", send(anna, f"everybody@{ONE}", "to everybody"), True)
    for address in (first, f"n39@{ONE}", anna):
        arrives(address, "to everybody")
    call("PATCH", path, {"everyone": False, "members": [box[first], shared]})
    until("the list", lambda: call("GET", path)["pending"] is False)
    expect("sending", send(anna, f"everybody@{ONE}", "to two"), True)
    arrives(first, "to two")
    expect("mail for others", "to two" in inbox(second), False)
    ok("a list reaches everybody, and then only those who were chosen")

    # Former staff know the ID of a list, but not its name on the mail server, and they cannot
    # lead mail to either past the question who may write to the list.
    call("PATCH", path, {"internal_only": True})
    until("the list", lambda: call("GET", path)["pending"] is False)
    secret = sql(f"SELECT hidden_name FROM mail.mail_forwarders WHERE id = '{everybody}'")
    shown = json.dumps([call("GET", part) for part in (path, f"{path}/members", "/lists", "/audit-logs?limit=200")])
    expect("the secret name is shown", any(name in shown for name in (secret, secret.replace("-", ""))), False)
    # Both of this domain: what the filter sends to others goes to their old provider.
    colleague = f"n39@{ONE}"
    known = [f"resellermail-list-{name}@{ONE}" for name in (everybody, everybody.replace("-", ""))]
    for number, name in enumerate([*known, f"resellermail-list-{secret}@{ONE}"]):
        call("POST", "/forwarders", {"address": f"way{number}@{ONE}", "destinations": [name]}, 422)
    # A filter passes on one copy only. The last one shows that this way works at all.
    for number, name in enumerate([*known, colleague]):
        own_filter(anna, f'require ["copy"]; redirect :copy "{name}";')
        expect("sending", send(second, anna, f"around the rule {number}"), True)
        arrives(anna, f"around the rule {number}")
    arrives(colleague, f"around the rule {len(known)}")
    time.sleep(5)
    expect("the list got it", any("around the rule" in subject for subject in inbox(first)), False)
    expect("sending", send(anna, f"everybody@{ONE}", "to two again"), True)
    arrives(first, "to two again")
    call("DELETE", path, status=204)
    call("DELETE", f"/mailboxes/{shared}?permanent=true", status=202)
    ok("nobody can write to a list past its rule by what its page shows")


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

    server = imaplib.IMAP4_SSL("127.0.0.1", port("stalwart", 993), ssl_context=TLS, timeout=15)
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

    def allow(**uses):
        call("PATCH", f"/mailboxes/{a}", {"allowed": uses})
        settled(a)

    before = inbox(anna)
    allow(sending=False)
    expect("sending while it is off", send(anna, ben, "no"), False)
    expect("reading meanwhile", inbox(anna), before)
    act(a, "suspend", {"reason": "admin"})
    act(a, "restore")
    expect("sending after a suspension", send(anna, ben, "no"), False)
    allow(sending=True, imap=False)
    expect("IMAP while it is off", inbox(anna), None)
    expect("sending meanwhile", send(anna, ben, "without IMAP"), True)
    arrives(ben, "without IMAP")
    allow(imap=True)
    expect("IMAP again", inbox(anna), before)
    ok("IMAP and sending are switched off and on, also around a suspension")

    path = f"/mailboxes/{a}/app-passwords"
    made = jmap(anna, "x:AppPassword/set", {"create": {"n": {"description": "phone"}}})
    app = made["created"]["n"]["secret"]
    expect("sign-in with the app password", inbox(anna, app), before)
    sql(f"UPDATE mail.mailboxes SET checked_at = now() - interval '1 hour' WHERE id = '{a}'")
    found = until("the list", lambda: call("GET", path)["items"])
    expect("the list", [i["description"] for i in found], ["phone"])
    expect("its secret in the list", app in json.dumps(found), False)
    call("DELETE", path, status=202)
    settled(a)
    expect("the revoked app password", inbox(anna, app), None)
    expect("the password", inbox(anna), before)
    expect("the list", call("GET", path)["items"], [])
    ok("app passwords are listed and revoked")

    def own_password(new, current):
        change = {"singleton": {"currentSecret": current, "secret": new}}
        done = jmap(anna, "x:AccountPassword/set", {"update": change}, password=current)
        return "singleton" in (done.get("updated") or {})

    expect("eleven characters, set by the owner", own_password("k7#Qz9!xWp2", PASSWORD), False)
    expect("twelve characters", own_password("k7#Qz9!xWp2m", PASSWORD), True)
    expect("the way back", own_password(PASSWORD, "k7#Qz9!xWp2m"), True)
    ok("a password set in the webmail is as long as one set in our portals")

    key = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP"
    url = f"otpauth://totp/Mail:{anna}?secret={key}&issuer=Mail&algorithm=SHA1&digits=6&period=30"
    otp = {"otpUrl": url, "otpCode": totp(key)}
    change = {"singleton": {"currentSecret": PASSWORD, "otpAuth": otp}}
    done = jmap(anna, "x:AccountPassword/set", {"update": change})
    expect("two-step sign-in", "singleton" in (done.get("updated") or {}), True)
    expect("sign-in without a code", inbox(anna), None)
    act(a, "password", {"password": OTHER}, 202)
    expect("the same after a new password", inbox(anna, OTHER), None)
    expect("two-step sign-in is shown", call("GET", f"/mailboxes/{a}")["two_step"], True)
    act(a, "password", {"password": PASSWORD, "remove_two_step": True}, 202)
    expect("sign-in after its removal", inbox(anna), before)
    ok("a new password keeps two-step sign-in, or removes it if asked")

    call("DELETE", f"/mailboxes/{a}", status=202)
    settled(a)
    expect("sign-in", inbox(anna), None)
    act(a, "restore")
    expect("mail after restoring", inbox(anna), before)
    call("DELETE", f"/mailboxes/{a}", status=202)
    sql(f"UPDATE mail.mailboxes SET purge_at = now(), next_run_at = now() WHERE id = '{a}'")
    gone = lambda box: sql(f"SELECT status FROM mail.mailboxes WHERE id = '{box}'") == "deleted"
    until("the end of 30 days", lambda: names_rested(customer) and gone(a))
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
    groups(made["mailboxes"])
    before = inbox(anna)
    for box in made["mailboxes"]:
        call("DELETE", f"/mailboxes/{box['id']}?permanent=true", status=202)
    left = f"SELECT count(*) FROM mail.mailboxes WHERE import_id = '{made['id']}' AND status <> 'deleted'"
    interrupted(lambda: names_rested(customer) and sql(left) == "0")
    expect("deleted mailboxes", [inbox(f"n{n}@{ONE}") for n in (0, 13, 27, 39)], [None] * 4)
    expect("other mailboxes", inbox(anna), before)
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
