#!/usr/bin/env python3
"""Stolen mailboxes in the running development environment, with real mail: a thief who
sends by SMTP and one who uses the webmail's protocol are stopped, their waiting mail
does not leave, and a busy mailbox goes on. Also forged reports and complaints.

    python3 scripts/test-abuse.py

Mailpit plays the outside world: it refuses all recipients for some seconds. Takes about
five minutes, because delayed mail has to come due. With MAIL_FORWARDED_PER_HOUR of 20 or
less in .env before dev-up.sh, it also shows the limit on forwarded mail. Removes its
customers and blocks its administrator at the end."""

import gzip, threading

from live_tests import *

OUTSIDE = f"o{RUN}.example"
MAILPIT = f"http://127.0.0.1:{port('mailpit', 8025)}/api/v1"
HOOK = "http://127.0.0.1:8000/hooks/mail-events/node01"
# Until the detection has seen it and the mail server refuses.
SOON = 120
JMAP = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", "urn:ietf:params:jmap:submission"]


def env(name):
    with open(".env") as file:
        return next((l.strip().split("=", 1)[1] for l in file if l.startswith(f"{name}=")), "")


def mailpit(method, path, body=None):
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(MAILPIT + path, data, method=method)
    with NO_PROXY.open(request, timeout=15) as reply:
        return json.loads(reply.read())


def refuse(probability):
    mailpit("PUT", "/chaos", {"Recipient": {"ErrorCode": 550, "Probability": probability}})


def left(subject):
    """How many messages with this subject reached the outside world."""
    query = urllib.parse.quote(f'subject:"{subject}"')
    return mailpit("GET", f"/search?query={query}&limit=1")["messages_count"]


# The server takes five connections in a second from one address.
BETWEEN = 0.3


def smtp_session(address):
    time.sleep(BETWEEN)
    server = smtplib.SMTP_SSL("127.0.0.1", port("stalwart", 465), context=TLS, timeout=30)
    server.login(address, PASSWORD)
    return server


def spam(login, sender, count, subject, name="victim"):
    """One message for each recipient, ten in a session, which is all that the server
    allows. Returns the last session, still open and with room for more, and how many
    messages were taken: a block can come in between."""
    server = None
    for number in range(count):
        if number % 9 == 0:
            try:
                server = smtp_session(login)
            except smtplib.SMTPException:
                return server, number
        to = f"{name}{number}@{OUTSIDE}"
        text = f"From: {sender}\r\nTo: {to}\r\nSubject: {subject}\r\n\r\nBuy now.\r\n"
        try:
            server.sendmail(sender, [to], text)
        except smtplib.SMTPException:
            return server, number
    return server, count


def takes(server, sender):
    try:
        server.sendmail(sender, [f"x@{OUTSIDE}"], f"From: {sender}\r\nSubject: spam {RUN}\r\n\r\nBuy.\r\n")
    except smtplib.SMTPException:
        return False
    return True


def jmap_calls(address, calls):
    login = base64.b64encode(f"{address}:{PASSWORD}".encode()).decode()
    headers = {"authorization": f"Basic {login}", "content-type": "application/json"}
    body = {"using": JMAP, "methodCalls": [[m, a, str(i)] for i, (m, a) in enumerate(calls)]}
    url = f"http://127.0.0.1:{port('stalwart', 8080)}/jmap/"
    request = urllib.request.Request(url, json.dumps(body).encode(), headers)
    with NO_PROXY.open(request, timeout=30) as reply:
        return [answer[:2] for answer in json.load(reply)["methodResponses"]]


def jmap_send(address, to, subject, hold=None):
    """As the webmail sends, optionally only after some seconds. True if it was taken."""
    login = base64.b64encode(f"{address}:{PASSWORD}".encode()).decode()
    url = f"http://127.0.0.1:{port('stalwart', 8080)}/jmap/session"
    request = urllib.request.Request(url, headers={"authorization": f"Basic {login}"})
    with NO_PROXY.open(request, timeout=15) as reply:
        account = json.load(reply)["primaryAccounts"][JMAP[1]]
    found = jmap_calls(address, [("Mailbox/get", {"accountId": account, "ids": None}),
                                 ("Identity/get", {"accountId": account, "ids": None})])
    if any(name == "error" for name, _ in found):
        return False
    drafts = next(b["id"] for b in found[0][1]["list"] if b["role"] == "drafts")
    parameters = {"HOLDFOR": str(hold)} if hold else None
    envelope = {"mailFrom": {"email": address, "parameters": parameters}, "rcptTo": [{"email": to}]}
    email = {"mailboxIds": {drafts: True}, "from": [{"email": address}], "to": [{"email": to}],
             "subject": subject, "bodyValues": {"b": {"value": "Buy now."}},
             "textBody": [{"partId": "b", "type": "text/plain"}]}
    submission = {"emailId": "#e", "identityId": found[1][1]["list"][0]["id"], "envelope": envelope}
    sent = jmap_calls(address, [("Email/set", {"accountId": account, "create": {"e": email}}),
                                ("EmailSubmission/set", {"accountId": account, "create": {"s": submission}})])
    return bool(sent[1][1].get("created"))


def from_outside(sender, to, text):
    """A message from a stranger, to port 25 of the server itself."""
    host = env("DOCKER_SUBNET") or "10.213"
    time.sleep(BETWEEN)
    with smtplib.SMTP(f"{host}.2.11", 25, local_hostname="mx.stranger.example", timeout=30) as server:
        server.sendmail(sender, [to], text.replace("\n", "\r\n").encode())


def report(body, secret, forged=False):
    """Hands a batch of events to the monitoring worker, as a mail server does."""
    if not isinstance(body, bytes):
        body = json.dumps(body).encode()
    key = b"somebody else" if forged else secret.encode()
    signature = base64.b64encode(hmac.new(key, body, hashlib.sha256).digest()).decode()
    curl = ["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", "-H", f"X-Signature: {signature}",
            "-H", "Expect:", "--data-binary", "@-", HOOK]
    done = subprocess.run([*COMPOSE, "exec", "-T", "monitoring-worker", *curl],
                          input=body, capture_output=True)
    return int(done.stdout or b"0")


def case_of(mailbox, state):
    cases = call("GET", f"/abuse-cases?state={state}&limit=200")
    return next((c for c in cases if c["mailbox"] and c["mailbox"]["id"] == mailbox), None)


def blocked(mailbox):
    """The case, as soon as the block is complete on the server."""
    done = lambda: (m := call("GET", f"/mailboxes/{mailbox}"))["sending_block"] and not m["pending"]
    until("block", done, SOON)
    return case_of(mailbox, "blocked")


def counted(mailbox, what="messages"):
    return int(sql(f"SELECT coalesce(sum({what}), 0) FROM abuse.sending_counts WHERE mailbox_id = '{mailbox}'"))


def owner_of(customer):
    """Signs in as an administrator of the customer and returns the token."""
    address = f"owner-{RUN}@platform.test"
    confirm_all()
    call("POST", "/users", {"email": address, "display_name": "Owner", "role": "CUSTOMER_ADMIN",
                            "tenant": {"kind": "customer", "id": customer}}, 201)
    find = lambda: mailpit("GET", f"/search?query=to:{address}")["messages"]
    text = mailpit("GET", f"/message/{until('invitation', find)[0]['ID']}")["Text"]
    link = re.search(r"#token=(\S+)", text)[1]
    call("POST", "/auth/invitation/accept", {"token": link, "password": PASSWORD}, 204)
    return call("POST", "/auth/login", {"email": address, "password": PASSWORD})["access_token"]


class as_owner:
    def __init__(self, own):
        self.own = own

    def __enter__(self):
        global_token(self.own)

    def __exit__(self, *_):
        global_token(administrator)


def global_token(value):
    import live_tests
    live_tests.token = value


def main(customer):
    domain = f"a{RUN}.example"
    make_domain(customer, domain)
    # Otherwise mail to unknown colleagues goes to the old provider.
    mail_comes_here(domain)
    sql(f"UPDATE mail.domains SET sending_since = now() WHERE customer_id = '{customer}'")
    anna, bert, busy, friend = (f"{name}@{domain}" for name in ("anna", "bert", "busy", "friend"))
    ids = {address: make_mailbox(address) for address in (anna, bert, busy, friend)}
    call("PUT", f"/mailboxes/{ids[anna]}/aliases", {"aliases": ["office"]})
    settled(ids[anna])
    office = f"office@{domain}"
    owner = owner_of(customer)

    # Everything at once: the thieves, their delayed mail, and those who do nothing wrong.
    for address in (anna, friend):
        expect("delayed message", jmap_send(address, f"later@{OUTSIDE}", f"held {address}", 170), True)
    held = time.time()
    expect("a newsletter", spam(busy, busy, 90, f"news {RUN}", "reader")[1], 90)
    # Refused by the server itself, as with an old list.
    server = smtp_session(anna)
    for number in range(3):
        server.mail(anna)
        expect("a colleague who does not exist", server.rcpt(f"nobody{number}@{domain}")[0], 550)
        server.rset()
    server.close()
    until("the newsletter", lambda: left(f"news {RUN}") == 90, 90)
    # Mailpit also takes the emails of the platform, and what it refuses is not sent again.
    compose("stop", "notification-worker")
    refuse(100)
    start = time.time()
    try:
        # The session stays open, as with a program that sends all day.
        server, by_smtp = spam(anna, office, 40, f"spam {RUN}")
        by_jmap = 0
        while by_jmap < 30 and jmap_send(bert, f"victim{by_jmap}@{OUTSIDE}", f"spam {RUN}"):
            by_jmap += 1
        case = blocked(ids[anna])
        other = blocked(ids[bert])
    finally:
        refuse(0)
        compose("start", "notification-worker")
    ok(f"both thieves were stopped {time.time() - start:.0f} s after their first message, "
       f"with {by_smtp} and {by_jmap} messages")
    print("      signs:", json.dumps(case["signs"]), json.dumps(other["signs"]))

    expect("more in the open session", takes(server, office), False)
    server.close()
    expect("a new session", send(anna, f"x@{OUTSIDE}", f"spam {RUN}"), False)
    expect("sending in the webmail", jmap_send(bert, f"x@{OUTSIDE}", f"spam {RUN}"), False)
    expect("a letter to a blocked mailbox", send(friend, anna, "still welcome"), True)
    arrives(anna, "still welcome")
    expect("access of the busy mailbox", call("GET", f"/mailboxes/{ids[busy]}")["access"], "full")
    expect("another letter of the busy mailbox", send(busy, f"x@{OUTSIDE}", f"after {RUN}"), True)
    ok("SMTP and JMAP are closed, mail still arrives, and the busy mailbox goes on")

    figures = call("GET", f"/mailboxes/{ids[anna]}/sending")["days"][-1]
    expect("messages of the thief", figures["messages"], by_smtp + 1)
    expect("unknown colleagues", counted(ids[anna], "unknown"), 3)
    expect("messages in the webmail", counted(ids[bert]), by_jmap)
    expect("messages of the busy mailbox", until("count", lambda: counted(ids[busy]) == 91 and 91), 91)
    find = lambda: mailpit("GET", f"/search?query=to:owner-{RUN}@platform.test")["messages"]
    until("emails about blocks", lambda: sum("Sending stopped" in e["Subject"] for e in find()) == 2, 90)
    ok("counted exactly, and the customer has one email for each")

    with as_owner(owner):
        seen = call("GET", f"/mailboxes/{ids[anna]}")
        expect("access", seen["access"], "no_sending")
        call("GET", "/abuse-cases", status=403)
        call("DELETE", f"/mailboxes/{ids[anna]}/sending-block", status=403)
        for allowed in (False, True):
            call("PATCH", f"/mailboxes/{ids[anna]}", {"allowed": {"sending": allowed}})
            settled(ids[anna])
        act(ids[anna], "suspend", {"reason": "admin"})
        act(ids[anna], "restore")
        expect("sending after all that", send(anna, f"x@{OUTSIDE}", f"spam {RUN}"), False)
    ok("the customer cannot open it, neither by a setting nor by suspending and restoring")

    events_are_checked(ids[friend], friend)
    complaints(anna, ids[anna], domain)
    forwarded(customer, domain)

    until("the delayed letter of the friend", lambda: left(f"held {friend}") == 1, 170 - (time.time() - held) + 90)
    expect("delayed mail of the thief", left(f"held {anna}"), 0)
    # Those that were refused for good came back to the thief; nothing of it left.
    expect("spam that left", left(f"spam {RUN}"), 0)
    ok("delayed mail of the thief was cancelled, that of others left in time")

    call("DELETE", f"/mailboxes/{ids[anna]}/sending-block", status=409)
    confirm_all()
    call("POST", f"/mailboxes/{ids[anna]}/password", {"password": OTHER}, 202)
    settled(ids[anna])
    expect("sending with the new password", send(anna, f"x@{OUTSIDE}", "no", OTHER), False)
    call("DELETE", f"/mailboxes/{ids[anna]}/sending-block", status=204)
    settled(ids[anna])
    expect("sending again", send(anna, f"x@{OUTSIDE}", f"thanks {RUN}", OTHER), True)
    expect("the case", call("GET", f"/abuse-cases/{case['id']}")["state"], "closed")
    # Two more rounds of the detection, with the same figures.
    time.sleep(125)
    expect("access afterwards", call("GET", f"/mailboxes/{ids[anna]}")["access"], "full")
    ok("open again only after a new password and a decision, and it stays open")
    whole_customer(customer, domain, ids[friend])


def whole_customer(customer, domain, friend):
    """A third stolen mailbox of five stops all of them, and only the platform ends that."""
    cora, dina, busy = f"cora@{domain}", f"dina@{domain}", f"busy@{domain}"
    third = make_mailbox(cora)
    make_mailbox(dina)
    body = {"address": f"pass-on@{domain}", "destinations": [f"away@f{RUN}.example"]}
    forwarder = call("POST", "/forwarders", body, 202)["id"]
    until("forwarder", lambda: call("GET", f"/forwarders/{forwarder}")["pending"] is False)
    compose("stop", "notification-worker")
    refuse(100)
    try:
        spam(cora, cora, 40, f"spam {RUN}")
        blocked(third)
        stopped = lambda: call("GET", f"/customers/{customer}")["sending_blocked_at"]
        until("block of the customer", stopped, SOON)
        settled(friend)
        until("forwarder", lambda: call("GET", f"/forwarders/{forwarder}")["pending"] is False)
    finally:
        refuse(0)
        compose("start", "notification-worker")
    for address in (busy, dina):
        expect(f"sending as {address}", send(address, f"x@{OUTSIDE}", "no"), False)
    from_outside("stranger@stranger.example", dina,
                 f"From: stranger@stranger.example\nTo: {dina}\nSubject: still arrives\n"
                 f"Date: {email.utils.formatdate()}\nMessage-ID: <{uuid.uuid4()}@stranger.example>\n\nHello\n")
    arrives(dina, "still arrives")
    try:
        from_outside("stranger@stranger.example", f"pass-on@{domain}", "From: stranger@stranger.example\n\nHello\n")
        sys.exit("FAIL  the forwarding address still takes mail")
    except smtplib.SMTPRecipientsRefused:
        pass
    call("DELETE", f"/customers/{customer}/sending-block", status=204)
    settled(friend)
    until("mail of the busy mailbox", lambda: send(busy, f"x@{OUTSIDE}", f"after all {RUN}"), 60)
    expect("sending of the third thief", send(cora, f"x@{OUTSIDE}", "no"), False)
    ok("three stolen mailboxes stop the whole customer until the platform allows it again")


def events_are_checked(mailbox, address):
    secret = env("STALWART_EVENT_SECRET")
    before = counted(mailbox)
    now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    event = {"id": str(time.time_ns()), "createdAt": now, "type": "queue.authenticated-message-queued",
             "data": {"from": address, "to": [f"a@{OUTSIDE}"], "queueId": time.time_ns(), "spanId": 0}}
    expect("a forged report", report({"events": [event]}, secret, forged=True), 401)
    expect("a report that is too large", report(b" " * (32 * MIB + 1), secret), 413)
    expect("messages after both", counted(mailbox), before)
    answers = []
    together = [threading.Thread(target=lambda: answers.append(report({"events": [event]}, secret)))
                for _ in range(3)]
    for thread in together:
        thread.start()
    for thread in together:
        thread.join()
    expect("the same report three times at once", answers, [204] * 3)
    expect("messages after a repeated report", counted(mailbox), before + 1)
    ok("a forged or too large report counts nothing, a repeated one once")


def complaints(address, mailbox, domain):
    to = env("MAIL_REPORTS_TO")
    text = f"""From: feedback@big.example
To: {to}
Subject: complaint
Message-ID: <{uuid.uuid4()}@big.example>
Date: {email.utils.formatdate()}
MIME-Version: 1.0
Content-Type: multipart/report; report-type=feedback-report; boundary="B"

--B
Content-Type: text/plain

This is an abuse report.
--B
Content-Type: message/feedback-report

Feedback-Type: abuse
User-Agent: Big/1.0
Version: 1
Original-Mail-From: <{address}>
Original-Rcpt-To: <someone@big.example>
Reported-Domain: {domain}

--B
Content-Type: message/rfc822

From: {address}
To: someone@big.example
Subject: PRIVATE{RUN}

PRIVATE{RUN}
--B--
"""
    from_outside("feedback@big.example", to, text)
    day = int(time.time()) // 86400 * 86400 - 86400
    xml = f"""<?xml version="1.0"?><feedback><version>1.0</version><report_metadata><org_name>Big</org_name>
<email>d@big.example</email><report_id>{RUN}</report_id><date_range><begin>{day}</begin><end>{day + 86399}</end>
</date_range></report_metadata><policy_published><domain>{domain}</domain><adkim>r</adkim><aspf>r</aspf><p>none</p>
<sp>none</sp><pct>100</pct></policy_published><record><row><source_ip>192.0.2.1</source_ip><count>7</count>
<policy_evaluated><disposition>none</disposition><dkim>fail</dkim><spf>fail</spf></policy_evaluated></row>
<identifiers><header_from>{domain}</header_from></identifiers><auth_results><spf><domain>{domain}</domain>
<result>fail</result></spf></auth_results></record></feedback>"""
    packed = base64.encodebytes(gzip.compress(xml.encode())).decode()
    name = f"big.example!{domain}!{day}!{day + 86399}.xml.gz"
    text = f"""From: d@big.example
To: {to}
Subject: Report Domain: {domain}
Message-ID: <{uuid.uuid4()}@big.example>
Date: {email.utils.formatdate()}
MIME-Version: 1.0
Content-Type: application/gzip; name="{name}"
Content-Transfer-Encoding: base64
Content-Disposition: attachment; filename="{name}"

{packed}"""
    from_outside("d@big.example", to, text)
    # It asks every five minutes, and once when it starts.
    compose("restart", "monitoring-worker")
    until("complaint", lambda: (c := case_of(mailbox, "open")) and c["kind"] == "complaint" and c, 90)
    where = f"FROM abuse.dmarc_days d JOIN mail.domains m ON m.id = d.domain_id WHERE m.name = '{domain}'"
    until("DMARC report", lambda: sql(f"SELECT others_failed {where}") == "7", 90)
    kept = compose("exec", "-T", "postgres", "pg_dump", "-U", "postgres", "--data-only", "resellermail_platform")
    expect("the original message in our database", f"PRIVATE{RUN}" in kept, False)
    until("empty server", lambda: waiting_reports() == 0)
    ok("a complaint became a case and a DMARC report a daily figure; both are deleted on the server")


def waiting_reports():
    headers = {"authorization": f"Bearer {env('STALWART_REPORTS_KEY')}", "content-type": "application/json"}
    body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [["x:ArfExternalReport/query", {}, "0"], ["x:DmarcExternalReport/query", {}, "1"]]}
    url = f"http://127.0.0.1:{port('stalwart', 8080)}/jmap/"
    request = urllib.request.Request(url, json.dumps(body).encode(), headers)
    with NO_PROXY.open(request, timeout=15) as reply:
        return sum(len(answer[1]["ids"]) for answer in json.load(reply)["methodResponses"])


def forwarded(customer, domain):
    limit = int(env("MAIL_FORWARDED_PER_HOUR") or 0)
    if not 0 < limit <= 20:
        print("skip  forwarded mail: MAIL_FORWARDED_PER_HOUR in .env is not small")
        return
    # The limit counts by the hour of the clock.
    if time.localtime().tm_min >= 58:
        time.sleep(130)
    body = {"address": f"list@{domain}", "destinations": [f"away@f{RUN}.example"]}
    forwarder = call("POST", "/forwarders", body, 202)["id"]
    settled_forwarder = lambda: call("GET", f"/forwarders/{forwarder}")["pending"] is False
    until("forwarder", settled_forwarder)
    subject = f"forward {RUN}"
    for number in range(limit + 4):
        text = (f"From: s{number}@stranger.example\nTo: list@{domain}\nSubject: {subject}\n"
                f"Date: {email.utils.formatdate()}\nMessage-ID: <{uuid.uuid4()}@stranger.example>\n\nHello\n")
        from_outside(f"s{number}@stranger.example", f"list@{domain}", text)
    until("forwarded mail up to the limit", lambda: left(subject) == limit, 60)
    time.sleep(20)
    expect("forwarded mail", left(subject), limit)
    ok(f"{limit} of {limit + 4} forwarded messages left, the others wait")


admin = f"abuse-{RUN}@platform.test"
sign_in(admin)
import live_tests
administrator = live_tests.token
try:
    customer = call("POST", "/customers", {"name": f"Abuse {RUN}"}, 201)["id"]
    sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
    try:
        main(customer)
    finally:
        global_token(administrator)
        refuse(0)
        clean(customer)
    ok("everything removed")
finally:
    sql(f"UPDATE identity.users SET status = 'blocked' WHERE email LIKE '%-{RUN}@platform.test'")
