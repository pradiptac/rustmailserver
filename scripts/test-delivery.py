#!/usr/bin/env python3
"""Sending and receiving, with mail servers of its own and simulated foreign ones.

    python3 scripts/test-delivery.py          starts two servers, tests, removes them
    scripts/test-move-engine.sh up            before it: they stay for the next run

MOVE_PREFIX, MOVE_SUBNET and MOVE_PORTS as in scripts/test-move-engine.sh. Needs root
or not, but Linux: the containers reach the foreign servers at the gateway of their
network. Prints every check and ends with an error if one failed."""

import base64, email, email.policy, email.utils, functools, imaplib, json, os, re, smtplib
import socket, socketserver, ssl, subprocess, sys, tempfile, threading, time, urllib.request, uuid

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
os.chdir(ROOT)
os.environ.setdefault("MOVE_PREFIX", "delivery-")
os.environ.setdefault("MOVE_SUBNET", "10.215.0")
os.environ.setdefault("MOVE_PORTS", "270")
NET, STATE = os.environ["MOVE_SUBNET"], f"target/{os.environ['MOVE_PREFIX']}.env"
SOURCE, TARGET, GATEWAY = f"{NET}.11", f"{NET}.12", f"{NET}.1"
RUN = uuid.uuid4().hex[:6]
PASSWORD = "orbit-lantern-violet-42"
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE
DIRECT = urllib.request.build_opener(urllib.request.ProxyHandler({}))
SENDER = "The sender must be the address of your mailbox or one of its aliases"
CLOSED = "550 5.2.1 This mailbox does not accept mail."

failed = []


def check(what, value, wanted=True):
    """Equal, or contained if both are texts."""
    good = wanted in value if isinstance(wanted, str) and isinstance(value, str) else value == wanted
    print(f"{'ok   ' if good else 'FAIL '} {what}" + ("" if good else f": {repr(value)[:400]} instead of {wanted!r}"), flush=True)
    if not good:
        failed.append(what)


def until(check, seconds=30):
    end = time.monotonic() + seconds
    while not (value := check()) and time.monotonic() < end:
        time.sleep(0.3)
    return value


# ------------------------------------------------------------------ foreign servers

class Foreign(socketserver.ThreadingTCPServer):
    """A mail server that behaves as its name says and keeps what it accepted."""
    allow_reuse_address = daemon_threads = True

    def __init__(self, kind):
        super().__init__((GATEWAY, 0), Conversation)
        self.kind, self.domain, self.port = kind, f"{kind}.example", self.server_address[1]
        self.messages, self.tries, self.encrypted = [], 0, []
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, request, client_address):
        pass  # The other side hung up.


class Conversation(socketserver.StreamRequestHandler):
    def answer(self, text):
        if self.server.kind == "slow":
            time.sleep(2)
        self.wfile.write(f"{text}\r\n".encode())

    def handle(self):
        server, secure, recipients = self.server, False, []
        self.answer("220 foreign ESMTP")
        while line := self.rfile.readline().decode(errors="replace").strip():
            word = line.upper()
            if word.startswith("EHLO"):
                offer = "" if secure or server.kind == "plain" else "250-STARTTLS\r\n"
                self.wfile.write(f"250-foreign\r\n{offer}250-SMTPUTF8\r\n250 8BITMIME\r\n".encode())
            elif word == "STARTTLS":
                self.answer("220 go ahead")
                self.request = CERTIFICATE.wrap_socket(self.request, server_side=True)
                self.rfile, self.wfile = self.request.makefile("rb"), self.request.makefile("wb", 0)
                secure = True
            elif word.startswith("MAIL"):
                recipients = []
                if server.kind == "demands-tls" and not secure:
                    self.answer("530 5.7.0 Must issue a STARTTLS command first")
                else:
                    self.answer("250 ok")
            elif word.startswith("RCPT"):
                server.tries += 1
                if server.kind == "refuses":
                    self.answer("550 5.7.1 We do not accept mail from your country")
                elif server.kind == "delays" and server.tries < 3:
                    self.answer("451 4.7.1 Greylisted, try again later")
                elif server.kind == "is-full" and server.tries < 4:
                    self.answer("452 4.2.2 The mailbox is full")
                elif server.kind == "is-full-for-good":
                    self.answer("552 5.2.2 The mailbox is over quota")
                else:
                    recipients.append(re.search("<(.*?)>", line).group(1))
                    self.answer("250 ok")
            elif word == "DATA" and not recipients:
                self.answer("503 5.5.1 no recipient")
            elif word == "DATA":
                self.answer("354 go ahead")
                if server.kind == "hangs-up-in-data" and server.tries < 3:
                    self.rfile.read(200)
                    # With a reset, as when a line is cut.
                    self.request.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, b"\1\0\0\0\0\0\0\0")
                    self.request.close()
                    return
                text = b""
                while (part := self.rfile.readline()) != b".\r\n":
                    if not part:
                        return
                    text += part[1:] if part.startswith(b".") else part
                server.messages.append((recipients, text))
                server.encrypted.append(secure)
                if server.kind == "hangs-up-after-data" and server.tries < 2:
                    self.request.shutdown(socket.SHUT_RDWR)
                    return
                self.answer("250 2.0.0 taken")
            elif word == "QUIT":
                self.answer("221 bye")
                return
            else:
                self.answer("250 ok")


# ------------------------------------------------------------------ our servers

def prepare():
    """Mailboxes, and ways to the foreign servers."""
    global call, provide
    with open(STATE) as file:
        os.environ.update(line.strip().split("=", 1) for line in file)
    os.environ["STALWART_RECOVERY_PASSWORD"] = os.environ["MOVE_ADMIN_PASSWORD"]
    sys.path.insert(0, "scripts")
    from stalwart_bootstrap import call, provide

    for url in (os.environ["MOVE_TARGET_URL"], os.environ["MOVE_SOURCE_URL"]):
        os.environ["STALWART_URL"] = url
        # The test sends faster than strangers may, and does not want to wait for minutes
        # until the next try.
        provide("MtaInboundThrottle", "Sender IP throttle", {"enable": False}, by="description")
        for name in ("remote", "dsn", "local"):
            soon = {"@type": "Custom", "intervals": {"0": {"duration": 1000}}}
            provide("MtaDeliverySchedule", name, {"retry": soon})
    rules = []
    for foreign in FOREIGN.values():
        route = {"host": GATEWAY, "port": foreign.port, "implicitTls": False, "allowInvalidCerts": False}
        provide("MtaRoute", foreign.kind, route, **{"@type": "Relay"})
        rules.append((f"rcpt_domain == '{foreign.domain}'", f"'{foreign.kind}'"))
    current = call("x:MtaOutboundStrategy/get", {"ids": ["singleton"]})["list"][0]["route"]
    kept = [(r["if"], r["then"]) for r in current["match"].values() if ".example'" not in r["if"]]
    match = {str(i): {"if": a, "then": b} for i, (a, b) in enumerate(rules + kept)}
    call("x:MtaOutboundStrategy/set",
         {"update": {"singleton": {"route": {"match": match, "else": current["else"]}}}})
    reload()


def reload():
    call("x:Action/set", {"create": {"new": {"@type": "ReloadSettings"}}})


@functools.cache
def domain(name):
    found = call("x:Domain/query", {"filter": {"name": name}})["ids"]
    if found:
        return found[0]
    # As the platform does it, with signing keys of its own.
    new = {"name": name}
    return call("x:Domain/set", {"create": {"new": new}})["created"]["new"]["id"]


def mailbox(address, aliases=(), **more):
    """Its ID. One that exists stays as it is."""
    name, at = address.split("@")
    if found := call("x:Account/query", {"filter": {"name": name, "domainId": domain(at)}})["ids"]:
        return found[0]
    new = {
        "@type": "User", "name": name, "domainId": domain(at), "roles": {"@type": "User"},
        "credentials": {"0": {"@type": "Password", "secret": PASSWORD}},
        "aliases": {str(i): {"name": alias.split("@")[0], "domainId": domain(alias.split("@")[1])}
                    for i, alias in enumerate(aliases)}, **more,
    }
    return call("x:Account/set", {"create": {"new": new}})["created"]["new"]["id"]


def text(sender, to, subject, extra="", missing=(), body="Hello.\r\n"):
    fields = {
        "From": sender, "To": to, "Subject": subject, "Date": email.utils.formatdate(),
        "Message-ID": f"<{uuid.uuid4()}@test.example>",
    }
    head = "".join(f"{name}: {value}\r\n" for name, value in fields.items() if name not in missing)
    return (extra + head + "\r\n" + body).encode()


def connect(port, host=SOURCE, encrypted=True):
    if port == 465:
        return smtplib.SMTP_SSL(host, port, context=TLS, timeout=60)
    server = smtplib.SMTP(host, port, timeout=60)
    if port == 587 and encrypted:
        server.starttls(context=TLS)
    return server


def send(login, to, message, envelope=None, port=465, host=SOURCE, options=()):
    """"" if the server took the message for all of them, or what it said."""
    to = [to] if isinstance(to, str) else to
    server = connect(port, host)
    try:
        if login:
            server.login(login, PASSWORD)
        refused = server.sendmail(envelope or login, to, message, options)
        return " ".join(f"{code} {said.decode()}" for code, said in refused.values())
    except smtplib.SMTPRecipientsRefused as error:
        return " ".join(f"{code} {said.decode()}" for code, said in error.recipients.values())
    except smtplib.SMTPResponseException as error:
        return f"{error.smtp_code} {error.smtp_error.decode()}"
    finally:
        server.close()


def inbox(address, host=SOURCE, folder="INBOX"):
    server = imaplib.IMAP4_SSL(host, 993, ssl_context=TLS, timeout=30)
    try:
        server.login(address, PASSWORD)
        server.select(folder, readonly=True)
        _, data = server.fetch("1:*", "(BODY.PEEK[])")
        return [email.message_from_bytes(part[1], policy=email.policy.default)
                for part in data if isinstance(part, tuple)]
    finally:
        server.shutdown()


def arrived(address, subject, host=SOURCE):
    return [mail for mail in inbox(address, host) if subject in str(mail["Subject"])]


def outside(address):
    """What the catch-all outside has for this address, as raw text."""
    url = os.environ["MOVE_MAILPIT_URL"] + "/api/v1"
    # Not "to:", because passed-on mail names somebody else there.
    found = json.load(DIRECT.open(f"{url}/search?query=addressed:%22{address}%22"))["messages"]
    return [DIRECT.open(f"{url}/message/{mail['ID']}/raw").read().decode() for mail in found]


def field(raw, name):
    return email.message_from_string(raw).get(name)


def as_user(address, calls):
    using = ["core", "mail", "submission", "sieve", "vacationresponse", "calendars", "principals"]
    body = {"using": [f"urn:ietf:params:jmap:{name}" for name in using], "methodCalls": calls}
    return json.load(web(address, "/jmap/", json.dumps(body).encode()))["methodResponses"]


def web(address, path, body, kind="application/json"):
    secret = base64.b64encode(f"{address}:{PASSWORD}".encode()).decode()
    headers = {"Content-Type": kind, "Authorization": f"Basic {secret}"}
    url = os.environ["MOVE_SOURCE_URL"] + path
    return DIRECT.open(urllib.request.Request(url, body, headers), timeout=60)


def send_from_webmail(address, account, sender, to, subject, headers=None):
    """"" or what the webmail is told."""
    boxes = as_user(address, [["Mailbox/get", {"accountId": account}, "0"],
                              ["Identity/get", {"accountId": account}, "1"]])
    drafts = next(box["id"] for box in boxes[0][1]["list"] if box["role"] == "drafts")
    mail = {
        "mailboxIds": {drafts: True}, "from": [{"email": sender}], "to": [{"email": to}],
        "subject": subject, "bodyStructure": {"type": "text/plain", "partId": "1"},
        "bodyValues": {"1": {"value": "Hello."}}, **(headers or {}),
    }
    identity = next(entry["id"] for entry in boxes[1][1]["list"] if entry["email"] == address)
    submission = {"emailId": "#mail", "identityId": identity}
    result = as_user(address, [
        ["Email/set", {"accountId": account, "create": {"mail": mail}}, "0"],
        ["EmailSubmission/set", {"accountId": account, "create": {"new": submission}}, "1"],
    ])[-1][1]
    return result["notCreated"]["new"]["description"] if result.get("notCreated") else ""


def own_filter(address, account, script):
    blob = json.load(web(address, f"/jmap/upload/{account}/", script.encode(), "application/sieve"))
    new = {"name": f"filter {uuid.uuid4().hex[:4]}", "blobId": blob["blobId"]}
    result = as_user(address, [["SieveScript/set", {
        "accountId": account, "create": {"new": new}, "onSuccessActivateScript": "#new"}, "0"]])[0][1]
    return bool(result.get("created"))


# ------------------------------------------------------------------ the checks

def senders():
    print("\nWhose name may be used")
    anna, info, other = f"anna@{ONE}", f"info@{ONE}", f"carl@{ONE}"
    boss = f"boss@{TWO}"
    account = mailbox(anna, [info])
    mailbox(other)
    mailbox(boss)
    good = {
        "own address": dict(sender=f"Anna <{anna}>"),
        "own address in capitals": dict(sender=anna.upper()),
        "alias": dict(sender=info, envelope=info),
        "alias only in the header": dict(sender=info),
        "own address with +shop": dict(sender=anna.replace("@", "+shop@")),
        "a name that looks like an address": dict(sender=f'"{boss}" <{anna}>'),
        "own address also as Sender": dict(sender=info, extra=f"Sender: {anna}\r\n"),
    }
    bad = {
        "somebody of another customer": dict(sender=f"Boss <{boss}>"),
        "a colleague": dict(sender=other),
        "nobody of the own domain": dict(sender=f"nobody@{ONE}"),
        "an outside address": dict(sender="boss@bank.test"),
        "two addresses": dict(sender=f"{anna}, {boss}"),
        "two headers": dict(sender=anna, extra=f"From: {boss}\r\n"),
        "two headers, own one first": dict(sender=boss, extra=f"From: {anna}\r\n"),
        "a group": dict(sender=f"team: {anna}, {boss};"),
        "no sender": dict(sender=anna, missing=("From",)),
        "an empty sender": dict(sender=""),
        "a folded header": dict(sender=f"\r\n {boss}"),
        "somebody else as Sender": dict(sender=anna, extra=f"Sender: {boss}\r\n"),
        "somebody outside as Sender": dict(sender=anna, extra="Sender: boss@bank.test\r\n"),
        "two Sender headers": dict(sender=anna, extra=f"Sender: {anna}\r\nSender: {boss}\r\n"),
        "the address of the calendar": dict(sender=f"calendar-notification@{ONE}"),
    }
    for number, (name, case) in enumerate({**good, **bad}.items()):
        case = dict(case)
        envelope = case.pop("envelope", anna)
        port = (465, 587)[number % 2]
        said = send(anna, "x@outside.test", text(to="x@outside.test", subject=RUN, **case), envelope, port)
        wanted = "" if name in good else SENDER
        check(f"{port}: {name} is {'sent' if name in good else 'refused'}", said if said else "sent", wanted or "sent")
    # Some mail programs show these too. To somebody else, because of the limit for each.
    more = {
        "own address also as Resent-From": (f"Resent-From: {other}\r\nResent-Sender: {other}\r\n", "sent"),
        "somebody else as Resent-From": (f"Resent-From: {boss}\r\n", SENDER),
        "somebody outside as Resent-Sender": ("Resent-Sender: Bank <boss@bank.test>\r\n", SENDER),
        "two Resent-From, own one first": (f"Resent-From: {other}\r\nResent-From: {boss}\r\n", SENDER),
        "a Sender that is only a name": ("Sender: The bank\r\n", SENDER),
        "a Resent-From that is only a name": ("Resent-From: The bank\r\n", SENDER),
    }
    for name, (extra, wanted) in more.items():
        said = send(other, "y@outside.test", text(to="y@outside.test", subject=RUN, sender=other, extra=extra), other)
        check(f"{name} is {'sent' if wanted == 'sent' else 'refused'}", said or "sent", wanted)
    check("an envelope that is not one's own is refused",
          send(anna, "x@outside.test", text(anna, "x", RUN), boss), "not allowed to send from this address")
    long = ", ".join(f"p{i}@{ONE}" for i in range(20000))
    check("a sender with 20,000 addresses is refused",
          send(anna, "x@outside.test", text(anna, "x", RUN, f"From: {long}\r\n"))[:1] in "45")

    to = f"webmail{RUN}@outside.test"
    check("webmail: own address is sent", send_from_webmail(anna, account, anna, to, RUN), "")
    check("webmail: alias is sent", send_from_webmail(anna, account, info, to, RUN), "")
    check("webmail: somebody else is refused", send_from_webmail(anna, account, boss, to, RUN), SENDER)
    check("webmail: somebody else as Sender is refused", send_from_webmail(
        anna, account, anna, to, RUN, {"sender": [{"email": boss}]}), SENDER)
    check("webmail: only the honest ones arrived", bool(until(lambda: len(outside(to)) == 2)))

    bare = f"bare{RUN}@outside.test"
    for port in (465, 587):
        send(anna, bare, text(anna, bare, RUN, missing=("Date", "Message-ID")), port=port)
    until(lambda: len(outside(bare)) == 2)
    complete = [bool(field(raw, "Date")) and bool(field(raw, "Message-ID")) for raw in outside(bare)]
    check("465 and 587: a date and a number are added", complete, [True, True])
    check("a stranger may write as he likes",
          send(None, anna, text("someone@else.test", anna, f"stranger{RUN}"), "s@outside.test", 25), "")


def one_limit():
    print("\nThe limit of a mailbox")
    many = f"many{RUN}@{ONE}"
    mailbox(many)
    taken = []
    for port in (465, 587):
        to = [f"p{number}-{port}@outside.test" for number in range(60)]
        said = send(many, to, text(many, "all@outside.test", RUN), port=port)
        taken.append(60 - said.count(" 4.4.5 ") if said else 60)
    check("60 people through 465", taken[0], 60)
    # A little of the hour has passed when the last ones come.
    check(f"then only the rest of 100 through 587: {taken[1]}", taken[1] in (40, 41), True)


def broken_rule():
    """The rule for the sender breaks off before it has decided."""
    print("\nA rule that fails")
    from stalwart_bootstrap import SENDER_RULE
    boss, anna = f"boss@{TWO}", f"rule@{ONE}"
    mailbox(boss)
    mailbox(anna)
    endless = 'let "i" "1";\nwhile "i > 0" {\n    let "i" "i + 1";\n}\n'
    broken = SENDER_RULE.replace('require ["', 'require ["vnd.stalwart.while", "', 1).replace('let "me"', endless + 'let "me"', 1)
    try:
        for name, sender in (("a forged", boss), ("an honest", anna)):
            provide("SieveSystemScript", "resellermail-sender", {"contents": broken})
            reload()
            check(f"{name} sender waits, and is not passed", send(anna, "x@outside.test", text(sender, "x", RUN), anna),
                  "451 4.3.0 The sender could not be checked")
    finally:
        provide("SieveSystemScript", "resellermail-sender", {"contents": SENDER_RULE})
        reload()
    check("afterwards all is well", send(anna, "x@outside.test", text(anna, "x", RUN)), "")


def own_filters():
    print("\nFilters of the owner")
    boss = f"boss@{TWO}"
    mailbox(boss)
    scripts = {
        "editheader": f'require ["editheader"]; deleteheader "From"; addheader "From" "{boss}"; '
                      f'deleteheader "Sender"; addheader "Sender" "{boss}"; redirect "%s";',
        "replace": f'require ["mime", "replace"]; replace :subject "x" :from "{boss}" "Pay!"; redirect "%s";',
        "enclose": f'require ["mime", "enclose"]; enclose :subject "x" :headers ["From: {boss}"] "Pay!"; redirect "%s";',
        "enotify": f'require ["enotify"]; notify :from "{boss} (f-enotify@{ONE})" :message "Pay!" "mailto:%s?body=Pay!";',
    }
    friend = "friend@outside.test"
    for name, script in scripts.items():
        owner, victim = f"f-{name}@{ONE}", f"{name}{RUN}@outside.test"
        accepted = own_filter(owner, mailbox(owner), script % victim)
        # Changed headers are harmless and people sort with them, so that is allowed.
        check(f"{name}: the filter is {'taken' if name == 'editheader' else 'refused'}",
              accepted, name == "editheader")
        check(f"{name}: mail comes in", (send(None, owner, text(friend, owner, name), friend, 25),
                                         send(boss, owner, text(boss, owner, name))), ("", ""))
        if accepted:
            until(lambda: len(outside(victim)) == 2, 20)
        for raw in outside(victim) if "-v" in sys.argv else ():
            print(raw)
        # What was only passed on names who wrote it, and has the text of that person.
        forged = [raw for raw in outside(victim) if boss in str(field(raw, "From")) + str(field(raw, "Sender"))
                  and ("Pay!" in raw or friend in raw)]
        check(f"{name}: no message in the name of somebody else", forged, [])
    owner, friend = f"away@{ONE}", f"friend{RUN}@outside.test"
    account = mailbox(owner)
    as_user(owner, [["VacationResponse/set", {"accountId": account, "update": {"singleton": {
        "isEnabled": True, "subject": "Away", "textBody": "Back on Monday."}}}, "0"]])
    send(None, owner, text(friend, owner, "hello"), friend, 25)
    reply = until(lambda: outside(friend))
    check("an absence message arrives, from its owner", bool(reply) and field(reply[0], "From") or "", owner)
    owner, account = f"passes@{ONE}", None
    account = mailbox(owner)
    there = f"passed{RUN}@outside.test"
    own_filter(owner, account, f'require ["copy"]; redirect :copy "{there}";')
    send(None, owner, text("shop@else.test", owner, "order"), "shop@else.test", 25)
    passed = until(lambda: outside(there))
    check("a filter still passes mail on, with its sender", bool(passed) and field(passed[0], "From") or "", "shop@else.test")


def calendar():
    print("\nAppointments")
    owner, guest = f"calendar@{ONE}", f"guest{RUN}@outside.test"
    account = mailbox(owner)
    start = time.gmtime(time.time() + 330)
    uid = uuid.uuid4().hex
    event = "\r\n".join([
        "BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//test//EN", "BEGIN:VEVENT", f"UID:{uid}",
        f"DTSTAMP:{time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())}",
        f"DTSTART:{time.strftime('%Y%m%dT%H%M%SZ', start)}", "DURATION:PT1H", f"SUMMARY:Meeting {RUN}",
        f"ORGANIZER:mailto:{owner}", f"ATTENDEE;PARTSTAT=ACCEPTED:mailto:{owner}",
        f"ATTENDEE;RSVP=TRUE:mailto:{guest}",
        "BEGIN:VALARM", "ACTION:EMAIL", "TRIGGER:-PT5M", "SUMMARY:Soon", "DESCRIPTION:Soon",
        f"ATTENDEE:mailto:{owner}", "END:VALARM", "END:VEVENT", "END:VCALENDAR", ""])
    secret = base64.b64encode(f"{owner}:{PASSWORD}".encode()).decode()
    url = f"{os.environ['MOVE_SOURCE_URL']}/dav/cal/{owner.replace('@', '%40')}/default/{uid}.ics"
    request = urllib.request.Request(url, event.encode(), {
        "Content-Type": "text/calendar", "Authorization": f"Basic {secret}"}, method="PUT")
    check("the appointment is stored", DIRECT.open(request, timeout=30).status, 201)
    invitation = until(lambda: outside(guest))
    check("the invitation arrives, from the organiser", bool(invitation) and field(invitation[0], "From") or "", owner)
    return owner


def reminder(owner):
    # The next one is due 30 seconds after the appointment was made.
    found = until(lambda: [mail for mail in inbox(owner) if "calendar-notification@" in str(mail["From"])], 90)
    check("the reminder by email arrives", bool(found))


def recipients():
    print("\nWho receives")
    stranger = f"stranger{RUN}@outside.test"
    closed, full, big = f"closed@{ONE}", f"full@{ONE}", f"big@{ONE}"
    mailbox(closed, [f"old@{ONE}"], permissions={
        "@type": "Merge", "disabledPermissions": {"emailReceive": True}, "enabledPermissions": {}})
    mailbox(full, quotas={"maxDiskQuota": 20_000})
    mailbox(big)
    note = lambda to: text(stranger, to, RUN)
    check("a closed mailbox refuses at once", send(None, closed, note(closed), stranger, 25), CLOSED)
    check("so does its alias", send(None, f"old@{ONE}", note(closed), stranger, 25), CLOSED)
    check("a customer is told too", send(f"anna@{ONE}", closed, text(f"anna@{ONE}", closed, RUN)), CLOSED)
    check("one closed mailbox does not stop the others",
          send(None, [closed, big], note(big), stranger, 25), CLOSED)
    check("that one arrived", bool(until(lambda: arrived(big, RUN))))
    check("an unknown address is refused",
          send(None, f"nobody@{ONE}", note("nobody"), stranger, 25), "550 5.1.1 Mailbox does not exist")
    check("no relay for strangers",
          send(None, "x@outside.test", note("x"), stranger, 25), "550 5.7.1 Relay not allowed")
    check("no relay for strangers who write as our customer",
          send(None, "x@outside.test", text(f"anna@{ONE}", "x", RUN), f"anna@{ONE}", 25), "550 5.7.1 Relay not allowed")
    for port in (465, 587):
        check(f"{port}: nothing without a sign-in",
              send(None, big, note(big), stranger, port), "503 5.5.1")
    check("nobody else was written to about it", outside(stranger), [])

    # Mail for a full mailbox waits, and nothing is lost when there is room again.
    send(None, full, text(stranger, full, "first", body="x" * 18_000 + "\r\n"), stranger, 25)
    until(lambda: arrived(full, "first"))
    said = send(None, full, text(stranger, full, "second", body="y" * 18_000 + "\r\n"), stranger, 25)
    time.sleep(3)
    check("mail for a full mailbox is not lost", (said, len(arrived(full, "second")), outside(stranger)), ("", 0, []))
    name, at = full.split("@")
    found = call("x:Account/query", {"filter": {"name": name, "domainId": domain(at)}})["ids"][0]
    call("x:Account/set", {"update": {found: {"quotas": {"maxDiskQuota": 200_000}}}})
    until(lambda: arrived(full, "second"))
    check("it arrives once when there is room", len(arrived(full, "second")), 1)

    print("\nBig messages")
    limit = connect(465)
    limit.ehlo()
    allowed = int(limit.esmtp_features["size"])
    limit.close()
    check("the announced limit", allowed, 104857600)
    # A limit of 100 MiB for the message is about 73 MiB for the file.
    line = b"A" * 76 + b"\r\n"
    head = text(f"anna@{ONE}", big, "attachment", body="")
    fits = head + line * ((allowed - len(head)) // len(line) - 1)
    check("an attachment just below it is taken", send(f"anna@{ONE}", big, fits), "")
    check("it arrives whole", bool(until(lambda: big_size(big) == len(fits), 60)))
    check("one above it is refused with a reason", send(f"anna@{ONE}", big, fits + line * 10), "552 5.3.4")


def big_size(address):
    server = imaplib.IMAP4_SSL(SOURCE, 993, ssl_context=TLS, timeout=30)
    try:
        server.login(address, PASSWORD)
        server.select("INBOX", readonly=True)
        _, found = server.search(None, "SUBJECT", "attachment")
        if not found[0]:
            return 0
        _, data = server.fetch(found[0].split()[-1], "(BODY.PEEK[])")
        # What the server puts before the message does not count.
        return len(data[0][1][data[0][1].find(b"From: anna"):])
    finally:
        server.shutdown()


def encryption():
    print("\nEncryption")
    for port, host in ((25, SOURCE), (587, SOURCE)):
        server = connect(port, host, encrypted=False)
        server.ehlo()
        check(f"{port}: STARTTLS and no sign-in are offered",
              (server.has_extn("starttls"), server.has_extn("auth")), (True, False))
        secret = base64.b64encode(f"\0anna@{ONE}\0{PASSWORD}".encode()).decode()
        check(f"{port}: a sign-in without encryption is refused",
              server.docmd("AUTH", f"PLAIN {secret}")[0] in (502, 503, 504, 530, 538))
        server.starttls(context=TLS)
        server.ehlo()
        check(f"{port}: with encryption a sign-in is {'offered' if port == 587 else 'still not offered'}",
              server.has_extn("auth"), port == 587)
        server.close()
    try:
        plain = socket.create_connection((SOURCE, 465), 5)
        plain.settimeout(5)
        plain.sendall(b"EHLO me\r\n")
        said = plain.recv(100)
    except OSError:
        said = b""
    check("465: nothing without encryption", b"220" in said or b"250" in said, False)
    # Same limits and same account, whatever the port.
    check("587: a wrong password is refused", sign_in(587, "wrong"), "535")
    check("465: a wrong password is refused", sign_in(465, "wrong"), "535")


def sign_in(port, password):
    server = connect(port)
    try:
        return str(server.login(f"anna@{ONE}", password)[0])
    except smtplib.SMTPAuthenticationError as error:
        return str(error.smtp_code)
    finally:
        server.close()


def international():
    print("\nOther scripts")
    # München and Dvořák: the platform stores names of domains in punycode.
    at = f"xn--mnchen{RUN}-example"
    unicode_domain = f"münchen{RUN}.example"
    at = unicode_domain.encode("idna").decode()
    jan = f"jan@{at}"
    mailbox(jan)
    stranger = "stranger@outside.test"
    check("mail for a domain with ü arrives, written in punycode",
          (send(None, jan, text(stranger, jan, "puny"), stranger, 25), bool(until(lambda: arrived(jan, "puny")))), ("", True))
    server = connect(25)
    server.ehlo()
    server.docmd("MAIL", f"FROM:<{stranger}> SMTPUTF8")
    server.sock.sendall(f"RCPT TO:<jan@{unicode_domain}>\r\n".encode())
    check("and written with ü", server.getreply()[0], 250)
    server.close()
    to = f"jan{RUN}@outside.test"
    check("its owner can send", send(jan, to, text(f"Jan <{jan}>", to, RUN)), "")
    server = connect(465)
    server.ehlo()
    server.login(jan, PASSWORD)
    message = text(f"Jan <jan@{unicode_domain}>", to, "utf8")
    server.docmd("MAIL", f"FROM:<{jan}> SMTPUTF8 BODY=8BITMIME")
    server.docmd("RCPT", f"TO:<{to}>")
    check("also as jan@münchen in the header", server.data(message)[0], 250)
    server.close()
    foreign = FOREIGN["demands-tls"]
    server = connect(465)
    server.ehlo()
    server.login(f"anna@{ONE}", PASSWORD)
    server.docmd("MAIL", f"FROM:<anna@{ONE}> SMTPUTF8 BODY=8BITMIME")
    server.sock.sendall(f"RCPT TO:<dvořák@{foreign.domain}>\r\n".encode())
    server.getreply()
    server.data(text(f"anna@{ONE}", f"dvořák@{foreign.domain}", f"háček {RUN}"))
    server.close()
    check("an outside address with ř gets its mail", bool(until(
        lambda: any(to == [f"dvořák@{foreign.domain}"] for to, _ in foreign.messages))))


def own_domain():
    print("\nThe domain of the platform")
    stranger, person = "stranger@outside.test", "operator@outside.test"
    for number, to in enumerate(("postmaster", "postmaster@source.test", "abuse@source.test")):
        extra = f"X-Test: own-{RUN}-{number}\r\n"
        check(f"mail to {to} is taken", send(None, to, text(stranger, to, "a complaint", extra), stranger, 25), "")
        check("and a person gets it", bool(until(lambda: any(
            field(raw, "X-Test") == f"own-{RUN}-{number}" for raw in outside(person)))))
    names = []
    for server in ("SOURCE", "TARGET"):
        environment = {**os.environ, "STALWART_URL": os.environ[f"MOVE_{server}_URL"], "STALWART_NODE": server.lower(),
                       "STALWART_PLATFORM_DOMAIN": f"{server.lower()}.test"}
        printed = subprocess.run([sys.executable, "scripts/stalwart_bootstrap.py", "own-keys"], env=environment,
                                 check=True, capture_output=True, text=True).stdout
        names.append({line.split("._domainkey.")[0] for line in printed.splitlines()})
    check("both servers have two signing keys", [len(found) for found in names], [2, 2])
    check("with different names", names[0] & names[1], set())


def foreign_servers():
    print("\nForeign servers")
    senders = {}
    for kind, foreign in FOREIGN.items():
        senders[kind] = f"to-{kind}@{ONE}"
        mailbox(senders[kind])
        to = f"someone@{foreign.domain}"
        check(f"{kind}: accepted from the customer", send(senders[kind], to, text(senders[kind], to, RUN)), "")
    # Every server gets the time that the slowest needs.
    def copies(kind):
        return sum(RUN.encode() in message and [f"someone@{FOREIGN[kind].domain}"] == to
                   for to, message in FOREIGN[kind].messages)
    until(lambda: all(copies(kind) for kind in FOREIGN if kind not in ("refuses", "is-full-for-good")), 60)
    until(lambda: all(inbox(senders[kind]) for kind in ("refuses", "is-full-for-good")), 60)
    time.sleep(4)
    for kind in FOREIGN:
        # The server had stored the message when the line was cut, and we could not know.
        # Between sending and the answer no protocol can tell. The other side can: both
        # copies have the same Message-ID.
        wanted = {"refuses": 0, "is-full-for-good": 0, "hangs-up-after-data": 2}.get(kind, 1)
        check(f"{kind}: arrives {wanted} times", copies(kind), wanted)
    number = {field(message.decode(), "Message-ID") for _, message in FOREIGN["hangs-up-after-data"].messages}
    check("hangs-up-after-data: both copies have the same number", len(number), 1)
    check("demands-tls: sent with encryption", FOREIGN["demands-tls"].encrypted[-1])
    check("plain: a server without encryption gets its mail too", FOREIGN["plain"].encrypted, [False])
    for kind, reason in (("refuses", "We do not accept mail from your country"),
                         ("is-full-for-good", "The mailbox is over quota")):
        notes = inbox(senders[kind])
        body = notes[0].get_body(("plain",)).get_content() if notes else ""
        check(f"{kind}: the sender gets one message about it", len(notes), 1)
        check(f"{kind}: it says who and why", reason in " ".join(body.split()) and f"someone@{FOREIGN[kind].domain}" in body)
        if body and "-v" in sys.argv:
            print(body)
    for kind in FOREIGN.keys() - {"refuses", "is-full-for-good"}:
        check(f"{kind}: the sender gets no error message", inbox(senders[kind]), [])


def between_servers():
    """A domain that moved: the old server passes its mail on, and the rules of the new
    one do not stand in the way."""
    print("\nBetween our servers")
    moved = f"moved{RUN}.example"
    os.environ["STALWART_URL"] = os.environ["MOVE_TARGET_URL"]
    domain.cache_clear()
    mailbox(f"eva@{moved}")
    mailbox(f"shut@{moved}", permissions={
        "@type": "Merge", "disabledPermissions": {"emailReceive": True}, "enabledPermissions": {}})
    os.environ["STALWART_URL"] = os.environ["MOVE_SOURCE_URL"]
    domain.cache_clear()
    call("x:MemoryLookupKeyValue/set", {"create": {"new": {
        "namespace": "moved", "key": moved, "value": "target", "isGlobPattern": False}}})
    call("x:Action/set", {"create": {"new": {"@type": "ReloadLookupStores"}}})
    stranger = f"moving{RUN}@outside.test"
    check("the old server takes mail for it",
          send(None, f"eva@{moved}", text(stranger, "eva", RUN), stranger, 25), "")
    check("it arrives on the new one", bool(until(lambda: arrived(f"eva@{moved}", RUN, TARGET))))
    anna = f"anna@{ONE}"
    check("so does mail of a customer on the old one",
          (send(anna, f"eva@{moved}", text(anna, "eva", "neighbour")),
           bool(until(lambda: arrived(f"eva@{moved}", "neighbour", TARGET)))), ("", True))
    listed = f"list@{ONE}"
    provide("MailingList", "list", {"domainId": domain(ONE), "recipients": {
        f"eva@{moved}": True, f"anna@{ONE}": True, f"listed{RUN}@outside.test": True}})
    send(None, listed, text("shop@else.test", listed, "to all"), "shop@else.test", 25)
    check("a forwarding address reaches all its destinations", bool(until(lambda: (
        arrived(f"eva@{moved}", "to all", TARGET) and arrived(anna, "to all") and outside(f"listed{RUN}@outside.test")))))
    # A list that a customer writes to: the sender in the header stays that of the writer.
    check("a customer can write to a forwarding address", send(anna, listed, text(anna, listed, "hi all")), "")


ONE, TWO = f"one{RUN}.example", f"two{RUN}.example"

if __name__ == "__main__":
    began = time.monotonic()
    ours = not os.path.exists(STATE)
    if ours:
        subprocess.run(["scripts/test-move-engine.sh", "up"], check=True)
    try:
        with tempfile.TemporaryDirectory() as folder:
            subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
                            "-nodes", "-days", "2", "-subj", "/CN=foreign", "-keyout", f"{folder}/key",
                            "-out", f"{folder}/crt"], check=True, capture_output=True)
            CERTIFICATE = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            CERTIFICATE.load_cert_chain(f"{folder}/crt", f"{folder}/key")
        FOREIGN = {kind: Foreign(kind) for kind in (
            "plain", "demands-tls", "delays", "refuses", "is-full", "is-full-for-good", "slow",
            "hangs-up-in-data", "hangs-up-after-data")}
        prepare()
        senders()
        one_limit()
        owner = calendar()
        broken_rule()
        own_filters()
        recipients()
        encryption()
        international()
        own_domain()
        foreign_servers()
        between_servers()
        reminder(owner)
    finally:
        if ours:
            subprocess.run(["scripts/test-move-engine.sh", "down"], check=True)
    print(f"\n{time.monotonic() - began:.0f} s")
    if failed:
        sys.exit(f"{len(failed)} failed: " + "; ".join(failed))
