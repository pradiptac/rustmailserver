#!/usr/bin/env python3
"""The mail rules of a company through our own programs: from the API to two running mail servers,
with the worker killed, a mail server away and rules that got lost there.

    python3 scripts/test-rules-platform.py    starts all, tests, removes all
    KEEP=yes ...                              they stay, `down` removes them

Uses the parts of scripts/test-phones.py, with the same settings. What each rule does on the mail
server is tested by scripts/test-rules.py."""

import imaplib, importlib.util, os, random, signal, smtplib, socketserver, subprocess, sys, tempfile, threading, time, uuid

os.environ.setdefault("PHONES_PREFIX", "rules-platform-")
os.environ.setdefault("PHONES_SUBNET", "10.220.0")
# These servers sign their certificates themselves.
os.environ["STALWART_PEER_CERTIFICATES"] = "any"
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("phones", f"{HERE}/test-phones.py")
p = importlib.util.module_from_spec(spec)
spec.loader.exec_module(p)
check, until, sql, ask, call, MAIL, PASSWORD = p.check, p.until, p.sql, p.ask, p.call, p.MAIL, p.PASSWORD
outside = []
WHOLE = {"footer": None, "attachments": None, "names": None, "spam": "normal"}


class Outside(socketserver.StreamRequestHandler):
    """All mail servers of the world."""

    def handle(self):
        say = lambda line: self.wfile.write(line + b"\r\n")
        say(b"220 outside.test")
        while line := self.rfile.readline():
            word = line[:4].upper()
            if word == b"DATA":
                say(b"354 go on")
                lines = []
                while (line := self.rfile.readline()) not in (b".\r\n", b""):
                    lines.append(line)
                outside.append(b"".join(lines).decode("utf-8", "replace"))
            say(b"221 bye" if word == b"QUIT" else b"250 outside.test")
            if word == b"QUIT":
                return


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address, daemon_threads = True, True


def second_domain(name, customer, node):
    """Of the same company, on the other mail server."""
    ours = str(uuid.uuid4())
    at = call(node, "x:Domain/set", {"create": {"new": {"name": name, "description": f"resellermail:{ours}"}}})["created"]["new"]["id"]
    sql(f"""INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, next_run_at, sending_since)
        SELECT '{ours}', '{customer}', '{name}', 'active', now(), id, '{at}', true, 'infinity', now()
        FROM infrastructure.mail_nodes WHERE name = '{node}'""")


def direct(node, domain, other):
    """From one server to the other. In real life the MX says where a domain is."""
    call(node, "x:MemoryLookupKeyValue/set", {"create": {"new": {"namespace": "moved", "key": domain, "value": other, "isGlobPattern": False}}})
    call(node, "x:Action/set", {"create": {"new": {"@type": "ReloadLookupStores"}}})


def administrator_of(customer, address):
    """With the password of the administrator of the platform. Invitations have tests of their own."""
    sql(f"""WITH new AS (INSERT INTO identity.users (id, tenant_kind, customer_id, email, display_name, status, password_hash)
            SELECT uuidv7(), 'customer', '{customer}', '{address}', 'Her', 'active', password_hash FROM identity.users LIMIT 1 RETURNING id)
        INSERT INTO identity.user_roles (user_id, tenant_kind, role) SELECT id, 'customer', 'CUSTOMER_ADMIN' FROM new""")
    return ask("POST", "/auth/login", {"email": address, "password": PASSWORD})["access_token"]


def send(sender, to, subject, node, shown=None):
    """What the server says: "sent", or the text of its refusal."""
    try:
        with smtplib.SMTP_SSL(MAIL[node], 465, context=p.TLS, timeout=20) as server:
            server.login(sender, PASSWORD)
            server.sendmail(sender, [to], f"From: {shown or sender}\r\nTo: {to}\r\nSubject: {subject}\r\n\r\nHello\r\n")
        return "sent"
    except smtplib.SMTPDataError as error:
        return error.smtp_error.decode()
    except smtplib.SMTPRecipientsRefused as error:
        return next(iter(error.recipients.values()))[1].decode()


def arrived(subject):
    return until(f"{subject} arrives outside", lambda: next((raw for raw in list(outside) if f"Subject: {subject}\r\n" in raw), None), 40) or ""


def reads(address, subject, node, seconds=90):
    end = time.monotonic() + seconds
    while True:
        with imaplib.IMAP4_SSL(MAIL[node], 993, ssl_context=p.TLS) as box:
            box.login(address, PASSWORD)
            box.select("INBOX", readonly=True)
            found = box.search(None, "SUBJECT", f'"{subject}"')[1][0].split()
        if found or time.monotonic() > end:
            took = time.monotonic() - end + seconds
            if took > 10:
                print(f"      {subject}: after {took:.0f} s")
            return len(found)
        time.sleep(0.5)


def rules(**parts):
    ask("PUT", f"/customers/{one}/mail-rules", {**WHOLE, **parts}, hers)


def state():
    return ask("GET", f"/customers/{one}/mail-rules", token=hers)["state"]


def active(seconds=40):
    return until("every mail server has the rules", lambda: state() == "active", seconds)


def kill_worker():
    worker = p.programs[p.WORKER]
    worker.send_signal(signal.SIGKILL)
    worker.wait()


def footer_everywhere(text, what):
    for sender, node in ((ANNA, "node01"), (GINA, "node02")):
        subject = f"{what} {node} {uuid.uuid4().hex[:6]}"
        check(f"{what}: {node} takes it", send(sender, "x@outside.test", subject, node), "sent")
        raw = arrived(subject)
        check(f"{what}: with the footer, once", raw.count(text), 1)
        check(f"{what}: and no other", raw.count("Footer "), 1)


def nobody_forges(what):
    for sender, node in ((ANNA, "node01"), (GINA, "node02")):
        said = send(sender, "x@outside.test", f"forged {what}", node, shown="ben@one.test")
        check(f"{what}: nobody writes as somebody else on {node}", said != "sent" and "forged" not in "".join(outside))


def both_servers():
    print("\nFrom the API to both servers")
    rules(footer={"text": "Footer one", "everywhere": False}, attachments={"blocked": ["exe"]})
    active()
    footer_everywhere("Footer one", "first rules")
    subject = f"inside {uuid.uuid4().hex[:6]}"
    check("from one server to the other, inside the company", send(ANNA, GINA, subject, "node01"), "sent")
    check("it is there", reads(GINA, subject, "node02"), 1)
    nobody_forges("with rules")
    check("another company has no footer", send(EMIL, "x@outside.test", "emil writes", "node01"), "sent")
    check(" really", "Footer" in arrived("emil writes"), False)


def worker_dies():
    print("\nThe worker is killed while it writes")
    for number in range(8):
        rules(footer={"text": f"Footer {number}", "everywhere": False})
        time.sleep(random.random() * 1.5)
        kill_worker()
        nobody_forges(f"killed, {number}")
        p.start(p.WORKER, 8002)
    rules(footer={"text": "Footer last", "everywhere": False})
    active(90)
    footer_everywhere("Footer last", "after eight times")


def server_away():
    print("\nA mail server is away")
    p.docker("stop", "-t", "2", f"{p.P}node02")
    rules(footer={"text": "Footer late", "everywhere": False})
    time.sleep(8)
    check("people see that it waits", state() in ("waiting", "pending"))
    nobody_forged = send(ANNA, "x@outside.test", "forged away", "node01", shown="ben@one.test")
    check("the other server still refuses a forged sender", nobody_forged != "sent")
    p.docker("start", f"{p.P}node02")
    p.server_ready("node02")
    active(330)
    footer_everywhere("Footer late", "the server is back")


def lost():
    print("\nA mail server lost the rules, as after a restore")
    for entry in call("node01", "x:MemoryLookupKeyValue/get", {"ids": None, "properties": ["id", "namespace"]})["list"]:
        if entry["namespace"] in ("footers", "company"):
            call("node01", "x:MemoryLookupKeyValue/set", {"destroy": [entry["id"]]})
    call("node01", "x:Action/set", {"create": {"new": {"@type": "ReloadLookupStores"}}})
    check("without them mail still goes", send(ANNA, "x@outside.test", "without rules", "node01"), "sent")
    check("without a footer", "Footer" in arrived("without rules"), False)
    nobody_forges("lost rules")
    kill_worker()
    p.start(p.WORKER, 8002)
    until("the comparison found it", lambda: any(entry["namespace"] == "footers" for entry in
          call("node01", "x:MemoryLookupKeyValue/get", {"ids": None, "properties": ["id", "namespace"]})["list"]), 120)
    active()
    time.sleep(2)
    footer_everywhere("Footer late", "after the comparison")


def inside_and_copies():
    print("\nOnly inside, and copies")
    ask("PATCH", f"/mailboxes/{ben}", {"inside_only": True}, hers)
    until("the mailbox is settled", lambda: not ask("GET", f"/mailboxes/{ben}", token=hers)["pending"])
    active()
    check("he cannot write to outside", send(BEN, "x@outside.test", "ben out", "node01") != "sent")
    check("but to the other server of the company", send(BEN, GINA, "basil", "node01"), "sent")
    check(" and it arrives", reads(GINA, "basil", "node02"), 1)
    check("another company cannot write to him", send(EMIL, BEN, "emil to ben", "node01") != "sent")
    until("her own password once more", lambda: ask("PUT", f"/mailboxes/{anna}/copies", {"to": [boss], "incoming": True, "outgoing": True, "staff_told": True,
          "confirm": {"password": PASSWORD}}, hers) or True)
    active()
    check("gina writes to anna from the other server", send(GINA, ANNA, "parsley", "node02"), "sent")
    check("anna writes to outside", send(ANNA, "x@outside.test", "rosemary", "node01"), "sent")
    check("anna has hers", reads(ANNA, "parsley", "node01"), 1)
    check("the supervisor has one of each", [reads(BOSS, "parsley", "node01"), reads(BOSS, "rosemary", "node01")], [1, 1])
    ask("POST", f"/mailboxes/{boss}/suspend", {"reason": "admin"}, hers)
    until("the supervisor is closed", lambda: not ask("GET", f"/mailboxes/{boss}", token=hers)["pending"])
    check("mail to anna goes on", send(GINA, ANNA, "thyme", "node02"), "sent")
    check("and arrives", reads(ANNA, "thyme", "node01"), 1)
    ask("PUT", f"/mailboxes/{anna}/copies", {"to": [], "incoming": False, "outgoing": False, "confirm": {"password": PASSWORD}}, hers)
    active()


def off():
    print("\nOff, by the platform")
    ask("POST", f"/customers/{one}/mail-rules/off", {"part": "footer"}, p.token)
    active()
    check("mail goes", send(ANNA, "x@outside.test", "no footer", "node01"), "sent")
    check("without a footer", "Footer" in arrived("no footer"), False)


if __name__ == "__main__":
    if sys.argv[1:] == ["down"]:
        p.down()
        sys.exit()
    began, p.folder = time.monotonic(), tempfile.mkdtemp(prefix="rules-")
    key = subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-outform", "DER"], check=True, capture_output=True).stdout
    p.SIGNING = p.base64.b64encode(key).decode()
    subprocess.run(["cargo", "build", "--locked", *(word for name in (p.API, p.WORKER, p.USAGE) for word in ("-p", name))],
                   check=True, env={**os.environ, "SQLX_OFFLINE": "true"})
    try:
        p.up()
        threading.Thread(target=Server((p.HOST, 2525), Outside).serve_forever, daemon=True).start()
        p.token = p.administrator()
        (_, one), (_, two) = p.make_domain("one.test"), p.make_domain("two.test")
        second_domain("one-too.test", one, "node02")
        direct("node01", "one-too.test", "node02")
        direct("node02", "one.test", "node01")
        p.start(p.WORKER, 8002)
        ANNA, BEN, BOSS, GINA, EMIL = "anna@one.test", "ben@one.test", "boss@one.test", "gina@one-too.test", "emil@two.test"
        anna, ben, boss, gina, emil = (p.make_mailbox(address) for address in (ANNA, BEN, BOSS, GINA, EMIL))
        hers = administrator_of(one, "her@elsewhere.test")
        for part in (both_servers, worker_dies, server_away, lost, inside_and_copies, off):
            if not sys.argv[1:] or part.__name__ in sys.argv[1:]:
                part()
    finally:
        for each in p.programs.values():
            each.kill()
        if not os.environ.get("KEEP"):
            p.down()
            subprocess.run(["rm", "-rf", p.folder])
        else:
            print("kept:", p.folder)
    print(f"\n{time.monotonic() - began:.0f} s")
    if p.failed:
        sys.exit(f"{len(p.failed)} failed: " + "; ".join(p.failed))
