#!/usr/bin/env python3
"""Lifecycle of mailboxes through the API of the running development
environment, checked with real SMTP and IMAP, also while the worker is killed.

    python3 scripts/test-mailboxes.py

Only the proof of ownership and the DNS results are written to the database,
because the domains do not exist. Removes its domains and blocks its
administrator at the end."""

import base64, hashlib, hmac, imaplib, json, os, re, smtplib, ssl, struct
import subprocess, sys, time, urllib.error, urllib.request, uuid

os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
COMPOSE = ["docker", "compose", "--env-file", ".env", "-f", "infrastructure/compose/dev.yml"]
PASSWORD, OTHER = "orbit-lantern-violet-42", "harbor-copper-meadow-19"
RUN = uuid.uuid4().hex[:8]
ONE, TWO = f"a{RUN}.example", f"b{RUN}.example"
MIB = 1024 * 1024


def compose(*args):
    return subprocess.run([*COMPOSE, *args], check=True, capture_output=True, text=True).stdout


def port(service, inside):
    return int(compose("port", service, str(inside)).strip().rsplit(":", 1)[1])


API = f"http://127.0.0.1:{port('api', 8000)}/api/v1"
SMTP, IMAP = port("stalwart", 465), port("stalwart", 993)
# The certificate of the development environment names another host.
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def sql(text):
    psql = ["psql", "-U", "postgres", "-d", "resellermail_platform", "-v", "ON_ERROR_STOP=1", "-tAc"]
    return compose("exec", "-T", "postgres", *psql, text).strip()


def ok(text):
    print(f"ok    {text}", flush=True)


def until(what, check, seconds=40):
    end = time.time() + seconds
    while time.time() < end:
        if value := check():
            return value
        time.sleep(0.25)
    sys.exit(f"FAIL  no result in {seconds} s: {what}")


def expect(what, value, wanted):
    if value != wanted:
        sys.exit(f"FAIL  {what}: {value!r} instead of {wanted!r}")


token = None


def call(method, path, body=None, status=200):
    headers = {"content-type": "application/json"} if body is not None else {}
    if token:
        headers["authorization"] = f"Bearer {token}"
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(API + path, data, headers, method=method)
    try:
        with NO_PROXY.open(request, timeout=35) as reply:
            code, text = reply.status, reply.read()
    except urllib.error.HTTPError as error:
        code, text = error.code, error.read()
    expect(f"{method} {path} {text[:300]}", code, status)
    return json.loads(text).get("data") if text else None


def totp(secret):
    key = base64.b32decode(secret.replace(" ", ""))
    digest = hmac.new(key, struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
    number = struct.unpack(">I", digest[digest[19] & 15 :][:4])[0] & 0x7FFFFFFF
    return f"{number % 1_000_000:06}"


def sign_in(email):
    global token
    output = compose("exec", "-T", "api", "resellermail-api", "create-admin", email)
    link = re.search(r"#token=(\S+)", output)[1]
    call("POST", "/auth/invitation/accept", {"token": link, "password": PASSWORD}, 204)
    token = call("POST", "/auth/login", {"email": email, "password": PASSWORD})["access_token"]
    secret = call("POST", "/me/mfa/setup", {})["secret"]
    token = call("POST", "/me/mfa/confirm", {"code": totp(secret)})["sign_in"]["access_token"]


def inbox(address, password=PASSWORD):
    """Subjects in the inbox, or None if the sign-in is refused."""
    server = imaplib.IMAP4_SSL("127.0.0.1", IMAP, ssl_context=TLS, timeout=15)
    try:
        try:
            server.login(address, password)
        except imaplib.IMAP4.error:
            return None
        server.select("INBOX", readonly=True)
        _, found = server.fetch("1:*", "(BODY.PEEK[HEADER.FIELDS (SUBJECT)])")
        texts = [part[1].decode() for part in found if isinstance(part, tuple)]
        return sorted(text.split(":", 1)[1].strip() for text in texts)
    finally:
        # Not a proper goodbye: the server hangs up after a refusal.
        server.shutdown()


def send(sender, to, subject, password=PASSWORD, login=None, size=0):
    """True if the server took the message for delivery."""
    text = f"From: {sender}\r\nTo: {to}\r\nSubject: {subject}\r\n\r\n" + "x" * 70 + "\r\n"
    text += ("y" * 70 + "\r\n") * (size // 72)
    with smtplib.SMTP_SSL("127.0.0.1", SMTP, context=TLS, timeout=30) as server:
        try:
            server.login(login or sender, password)
            server.sendmail(sender, [to], text)
        except smtplib.SMTPException:
            return False
    return True


def arrives(address, subject):
    until(f"{subject} at {address}", lambda: subject in (inbox(address) or []))


def make_domain(customer, name):
    domain = call("POST", "/domains", {"customer": customer, "name": name}, 201)["id"]
    sql(f"""UPDATE mail.domains SET status = 'verified', verified_at = now(), next_run_at = now(),
            leased_until = NULL, mail_node_id = (SELECT id FROM infrastructure.mail_nodes LIMIT 1)
            WHERE id = '{domain}'""")
    until("domain", lambda: call("GET", f"/domains/{domain}")["status"] == "active")
    return domain


def settled(mailbox):
    """Waits until the server has the latest change."""
    path = f"/mailboxes/{mailbox}"
    return until("change on the server", lambda: (m := call("GET", path))["pending"] is False and m)


def make_mailbox(address, **more):
    body = {"address": address, "password": PASSWORD, **more}
    mailbox = call("POST", "/mailboxes", body, 202)["id"]
    settled(mailbox)
    return mailbox


def act(mailbox, action, body=None, status=200):
    call("POST", f"/mailboxes/{mailbox}/{action}", body, status)
    return settled(mailbox)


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


def clean(customer):
    if sql(f"SELECT status FROM customer.customers WHERE id = '{customer}'") != "active":
        call("POST", f"/customers/{customer}/restore")
    for kind, query in (("mailboxes", "?permanent=true"), ("forwarders", "")):
        for item in call("GET", f"/{kind}?customer={customer}&limit=200"):
            call("DELETE", f"/{kind}/{item['id']}{query}", status=202 if query else 204)
    left = f"SELECT count(*) FROM mail.addresses WHERE customer_id = '{customer}'"
    until("removed addresses", lambda: sql(left) == "0", 90)
    for domain in call("GET", f"/domains?customer={customer}"):
        call("DELETE", f"/domains/{domain['id']}", status=204)
    until("removed domains", lambda: call("GET", f"/domains?customer={customer}") == [])
    call("POST", f"/customers/{customer}/close")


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
