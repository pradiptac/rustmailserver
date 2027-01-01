#!/usr/bin/env python3
"""People and their mailboxes from end to end: a mail server, our API and our provisioning worker,
with real mail, while the worker is killed.

    python3 scripts/test-users.py          starts all, tests, removes all
    KEEP=yes python3 scripts/test-users.py they stay, for a look; `down` removes them
    ONLY=hand_over ...                     only this part

Containers of its own, named after USERS_PREFIX (users-), in the network USERS_SUBNET (10.217.0).
The API and the worker are built here and run on this machine. Needs Linux: containers reach them
at the gateway of their network."""

import base64, collections, hashlib, hmac, imaplib, json, os, re, secrets, smtplib, socket, ssl, struct, subprocess, sys
import tempfile, threading, time, urllib.error, urllib.request, uuid

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
os.chdir(ROOT)
P, NET = os.environ.get("USERS_PREFIX", "users-"), os.environ.get("USERS_SUBNET", "10.217.0")
HOST, MAIL, DOMAIN, SECOND = f"{NET}.1", f"{NET}.11", "one.test", "two.test"
API = f"http://{HOST}:8000"
WORKER = "resellermail-provisioning-worker"
PASSWORD, ANOTHER = "orbit-lantern-violet-42", "harbor-copper-meadow-19"
ADMIN = secrets.token_hex(16)
TARGET = os.environ.get("CARGO_TARGET_DIR", "target")
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE
DIRECT = urllib.request.build_opener(urllib.request.ProxyHandler({}))
os.environ.update(STALWART_RECOVERY_PASSWORD=ADMIN, STALWART_NODE="node01", STALWART_HOSTNAME="mail.platform.test",
                  STALWART_URL=f"http://{MAIL}:8080")
sys.path.insert(0, "scripts")
sys.dont_write_bytecode = True
from stalwart_bootstrap import call, provide

failed, programs, keys = [], {}, {}


def check(what, value, wanted=True):
    good = value == wanted
    print(f"{'ok   ' if good else 'FAIL '} {what}" + ("" if good else f": {value!r:.700} instead of {wanted!r:.700}"), flush=True)
    if not good:
        failed.append(what)


def until(what, look, seconds=40):
    end = time.monotonic() + seconds
    while not (value := look()):
        if time.monotonic() > end:
            check(what, "nothing", f"something within {seconds} s")
            return None
        time.sleep(0.2)
    return value


# ------------------------------------------------------------------ parts

def docker(*args, check=True, **more):
    return subprocess.run(["docker", *args], check=check, capture_output=True, text=True, **more).stdout.strip()


def sql(text):
    return docker("exec", "-i", f"{P}pg", "psql", "-h", "127.0.0.1", "-U", "postgres", "-v", "ON_ERROR_STOP=1",
                  "-qtA", "resellermail_platform", input=text)


def down():
    names = docker("ps", "-aq", "--filter", f"name=^{P}").split()
    names and docker("rm", "-fv", *names, check=False)
    docker("network", "rm", f"{P}net", check=False)


def program(name, bind, metrics, *args):
    """One of ours. It gets no settings but those named here, and refuses to start with a secret of another one."""
    ours = {
        "RM__ENVIRONMENT": "development", "RM__HTTP__BIND": f"{HOST}:{bind}", "RM__HTTP__METRICS_BIND": f"{HOST}:{metrics}",
        "RM__DATABASE__URL": f"postgres://platform_app:test@{NET}.31/resellermail_platform",
        "RM__REDIS__URL": f"redis://{NET}.32/0",
        "RM__PORTALS__ADMIN_URL": "http://localhost:3000", "RM__PORTALS__RESELLER_URL": "http://localhost:3001",
        "RM__PORTALS__CUSTOMER_URL": "http://localhost:3002", "RM__PORTALS__BRAND_URL": "http://{brand}.localhost:3002",
        "RM__PORTALS__WEBMAIL_URL": "http://webmail.localhost:8090",
        "RM__PORTALS__BRAND_WEBMAIL_URL": "http://{brand}-mail.localhost:8090",
        "RM__MAIL_NODES__NODE01__BASE_URL": f"http://{MAIL}:8080", "RM__MAIL_NODES__NODE01__HOSTNAME": "mail.platform.test",
        "RM__MAIL_NODES__NODE01__API_KEY": keys.get({"resellermail-api": "QUEUE_KEY", WORKER: "API_KEY"}[name], "none"),
        "PATH": os.environ["PATH"], "HOME": "/nonexistent",
    }
    if name == WORKER:
        ours["RM__ABSENCE_NODES__NODE01__API_KEY"] = keys.get("RM__ABSENCE_NODES__NODE01__API_KEY", "none")
    if name != WORKER:
        ours["RM__EMAILS__ENCRYPTION_KEYS"] = f"a:{base64.b64encode(bytes(32)).decode()}"
    if args == ("migrate",):
        ours["RM__DATABASE__MIGRATION_URL"] = f"postgres://platform_owner:test@{NET}.31/resellermail_platform"
    elif name != WORKER:
        ours.update({"RM__AUTH__ENCRYPTION_KEYS": f"b:{base64.b64encode(bytes([1] * 32)).decode()}", "RM__AUTH__SIGNING_KEY": SIGNING})
    return [f"{TARGET}/debug/{name}"], ours


def run(name, *args):
    command, ours = program(name, 8000, 9000, *args)
    done = subprocess.run([*command, *args], env=ours, capture_output=True, text=True, cwd=folder)
    if done.returncode:
        sys.exit(f"{name} {' '.join(args)}: {done.stdout[-2000:]}{done.stderr[-2000:]}")
    return done.stdout


def start(name, bind, metrics):
    command, ours = program(name, bind, metrics)
    log = open(f"{folder}/{name}.log", "a")
    programs[name] = subprocess.Popen(command, env=ours, stdout=log, stderr=log, cwd=folder)
    ready = until(name, lambda: open_page(f"http://{HOST}:{bind}/health/ready") or open_page(f"http://{HOST}:{bind}/health/live"), 30)
    if not ready:
        sys.exit(open(f"{folder}/{name}.log").read()[-3000:])


def open_page(url):
    try:
        with DIRECT.open(url, timeout=2) as reply:
            return reply.status == 200
    except OSError:
        return False


def server_ready():
    until("the mail server", lambda: open_page(f"http://{MAIL}:8080/healthz/live"), 90) or sys.exit(docker("logs", "--tail", "20", f"{P}mail"))


def bootstrap(*command):
    subprocess.run(["python3", "scripts/stalwart_bootstrap.py", *command], check=True, stdout=subprocess.DEVNULL)


def up():
    down()
    small = ("--cpus", "1", "--memory", "1g", "--network", f"{P}net")
    docker("network", "create", "--subnet", f"{NET}.0/24", f"{P}net")
    docker("run", "-d", "--name", f"{P}pg", *small, "--ip", f"{NET}.31", "--network-alias", "postgres",
           "--tmpfs", "/var/lib/postgresql", "-e", "POSTGRES_PASSWORD=test", "-e", "PLATFORM_OWNER_PASSWORD=test",
           "-e", "PLATFORM_APP_PASSWORD=test", "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
           "-v", f"{os.getcwd()}/infrastructure/postgres/init.sh:/docker-entrypoint-initdb.d/init.sh:ro",
           "postgres:18", "-c", "fsync=off", "-c", "max_connections=300")
    docker("run", "-d", "--name", f"{P}redis", *small, "--ip", f"{NET}.32", "redis:8")
    until("PostgreSQL", lambda: "accepting" in docker("exec", f"{P}pg", "pg_isready", "-h", "127.0.0.1", check=False))
    sql("CREATE ROLE stalwart_node01 LOGIN PASSWORD 'test'")
    sql("CREATE DATABASE stalwart_mail_node01 OWNER stalwart_node01")
    docker("run", "-d", "--name", f"{P}mail", *small, "--init", "--hostname", "mail.platform.test", "--ip", MAIL,
           "--network-alias", "stalwart", "-e", "STALWART_DB_PASSWORD=test", "-e", f"STALWART_RECOVERY_ADMIN=recovery:{ADMIN}",
           "resellermail/stalwart:1.3.2-agpl")
    server_ready()
    bootstrap("init")
    docker("restart", f"{P}mail")
    server_ready()
    # As scripts/add-node.sh does. Nothing leaves this machine: nobody listens at the relay.
    for command in (["limits"], ["sending"], ["bans", HOST], ["phones", "off", HOST], ["webmail"], ["relay", f"{HOST}:2525"], ["peers"]):
        bootstrap(*command)
    soon = {"@type": "Custom", "intervals": {"0": {"duration": 2000}}}
    provide("MtaDeliverySchedule", "local", {"retry": soon, "expiry": {"@type": "Ttl", "expire": 3_600_000}})
    provide("MtaInboundThrottle", "Sender IP throttle", {"enable": False}, by="description")
    made = subprocess.run(["python3", "scripts/stalwart_bootstrap.py", "create-keys"], check=True, capture_output=True, text=True).stdout
    made += subprocess.run(["python3", "scripts/stalwart_bootstrap.py", "create-absence-keys", HOST], check=True, capture_output=True, text=True).stdout
    keys.update((name.removeprefix("STALWART_"), key) for name, key in (line.split("=", 1) for line in made.split() if "=" in line))
    docker("restart", f"{P}mail")
    server_ready()
    run("resellermail-api", "migrate")
    start("resellermail-api", 8000, 9000)


# ------------------------------------------------------------------ people and their data

def totp(secret):
    digest = hmac.new(base64.b32decode(secret), struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
    at = digest[19] & 15
    return f"{(struct.unpack('>I', digest[at:at + 4])[0] & 0x7fffffff) % 1000000:06}"


def ask(method, path, body=None, token=None, status=None, again=True):
    # We look far more often than a person may.
    with socket.create_connection((f"{NET}.32", 6379), timeout=5) as redis:
        redis.sendall(b"FLUSHALL\r\n")
        redis.recv(10)
    request = urllib.request.Request(f"{API}/api/v1{path}", method=method, data=body and json.dumps(body).encode())
    request.add_header("content-type", "application/json")
    token and request.add_header("authorization", f"Bearer {token}")
    try:
        with DIRECT.open(request, timeout=20) as reply:
            text = reply.read()
            return json.loads(text)["data"] if text else None
    except urllib.error.HTTPError as error:
        if error.code == status:
            return json.loads(error.read())["error"]
        text = error.read()
        if again and b"CONFIRMATION_NEEDED" in text:
            confirm_all()
            return ask(method, path, body, token, status, again=False)
        sys.exit(f"{method} {path}: {error.code} {text[:500]}")


def confirm_all():
    """As if everybody who is signed in had just entered the own password again."""
    sql("UPDATE identity.user_sessions SET confirmed_at = now() WHERE revoked_at IS NULL")


def administrator():
    email = "users@platform.test"
    link = run("resellermail-api", "create-admin", email)
    ask("POST", "/auth/invitation/accept", {"token": re.search(r"#token=(\S+)", link)[1], "password": PASSWORD})
    token = ask("POST", "/auth/login", {"email": email, "password": PASSWORD})["access_token"]
    code = run("resellermail-api", "mfa-setup-code", email).strip().split("\n")[-1]
    secret = ask("POST", "/me/mfa/setup", {"email_code": code}, token)["secret"].replace(" ", "")
    return ask("POST", "/me/mfa/confirm", {"code": totp(secret)}, token)["sign_in"]["access_token"]


def make_domain():
    """The proof of ownership and the DNS are not what this is about."""
    node = sql("INSERT INTO infrastructure.mail_nodes (id, name, hostname) VALUES (uuidv7(), 'node01', 'mail.platform.test') "
               "ON CONFLICT (name) DO UPDATE SET hostname = excluded.hostname RETURNING id").split("\n")[0]
    customer = sql("INSERT INTO customer.customers (id, name, billing_exempt) VALUES (uuidv7(), 'One', true) RETURNING id").split("\n")[0]
    made = {}
    for name in (DOMAIN, SECOND):
        made[name] = ours = str(uuid.uuid4())
        at = call("x:Domain/set", {"create": {"new": {"name": name, "description": f"resellermail:{ours}"}}})["created"]["new"]["id"]
        sql(f"""INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, next_run_at, sending_since)
            VALUES ('{ours}', '{customer}', '{name}', 'active', now(), '{node}', '{at}', true, 'infinity', now())""")
    return made


def mailbox(id):
    return ask("GET", f"/mailboxes/{id}", token=token)


def settled(id):
    return until("the mail server has it", lambda: not (found := mailbox(id))["pending"] and found, 60)


def make_mailbox(name, **more):
    body = {"address": f"{name}@{DOMAIN}", "password": PASSWORD, "quota_bytes": 200 << 20, **more}
    id = ask("POST", "/mailboxes", {key: value for key, value in body.items() if value is not None}, token)["id"]
    settled(id)
    return id


def send(sender, to, subject, size=0):
    """`None` if the server took it, or what it said."""
    try:
        with smtplib.SMTP_SSL(MAIL, 465, context=TLS, timeout=15) as server:
            server.login(sender, PASSWORD)
            server.sendmail(sender, [to], f"From: {sender}\r\nTo: {to}\r\nSubject: {subject}\r\n\r\n{'x' * 70}\r\n" + ("y" * 70 + "\r\n") * (size // 72))
    except smtplib.SMTPRecipientsRefused as error:
        return error.recipients[to][0]
    return None


def is_taken(address):
    """What the server says to a stranger who has a letter for this address, without sending one."""
    with smtplib.SMTP(MAIL, 25, timeout=15) as server:
        server.ehlo("foreign.example")
        server.mail("stranger@foreign.example")
        return server.rcpt(address)[0]


def signs_in(address, password=PASSWORD):
    server = imaplib.IMAP4_SSL(MAIL, 993, ssl_context=TLS, timeout=15)
    try:
        server.login(address, password)
        return True
    except imaplib.IMAP4.error:
        return False
    finally:
        server.shutdown()


def folders(address, password=PASSWORD, below=""):
    """The subjects in each folder that the owner of a mailbox sees below this one, as a mail program shows them."""
    found = {}
    with imaplib.IMAP4_SSL(MAIL, 993, ssl_context=TLS, timeout=30) as server:
        server.login(address, password)
        for line in server.list()[1]:
            shown = re.search(rb'"/" "?(.*?)"?$', line) or sys.exit(f"{address} has the folder {line!r}")
            name = shown[1].decode()
            if not name.startswith(below) or rb"\NoSelect" in line:
                continue
            # We look more often than a mail program.
            for _ in range(20):
                state, said = server.select(f'"{name}"', readonly=True)
                if b"[LIMIT]" not in said[0]:
                    break
                time.sleep(2)
            if state != "OK":
                continue
            count = int(said[0])
            rows = server.fetch("1:*", "(INTERNALDATE FLAGS BODY.PEEK[HEADER.FIELDS (SUBJECT)])")[1] if count else []
            # The first folder of an own mailbox has this name in IMAP only.
            found[re.sub("^INBOX(?=/|$)", "Inbox", name[len(below):])] = sorted(
                (row[1].decode().split(":", 1)[1].strip(), re.search(rb'INTERNALDATE "(.*?)"', row[0])[1].decode(), rb"\Seen" in row[0])
                for row in rows if isinstance(row, tuple))
    return found


class Jmap:
    """What the owner of a mailbox can do in the webmail."""

    def __init__(self, address, password=PASSWORD):
        self.login = "Basic " + base64.b64encode(f"{address}:{password}".encode()).decode()
        self.own = self.get("session")["primaryAccounts"]["urn:ietf:params:jmap:mail"]

    def get(self, path, body=None, kind="application/json"):
        request = urllib.request.Request(f"http://{MAIL}:8080/jmap/{path}", body, {"authorization": self.login, "content-type": kind})
        for _ in range(60):
            try:
                with DIRECT.open(request, timeout=30) as reply:
                    return json.load(reply)
            except urllib.error.HTTPError as error:
                if error.code != 429:
                    raise
                time.sleep(0.5)

    def do(self, method, arguments, account=None):
        using = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", "urn:stalwart:jmap"]
        body = {"using": using, "methodCalls": [[method, {"accountId": account or self.own, **arguments}, "0"]]}
        return self.get("", json.dumps(body).encode())["methodResponses"][0][1]

    def roles(self, account=None):
        return {folder["role"]: folder["id"] for folder in self.do("Mailbox/get", {"ids": None}, account)["list"] if folder["role"]}

    def folder(self, name, parent=None):
        return self.do("Mailbox/set", {"create": {"f": {"name": name, "parentId": parent}}})["created"]["f"]["id"]

    def put(self, letters, account=None):
        """Letters are (folder, subject, second of the day, seen)."""
        emails = {}
        for number, (folder, subject, second, seen) in enumerate(letters):
            text = f"From: x@example.org\r\nSubject: {subject}\r\n\r\n{subject}\r\n".encode()
            blob = self.get(f"upload/{account or self.own}/", text, "message/rfc822")["blobId"]
            at = f"2025-03-01T{second // 3600:02}:{second // 60 % 60:02}:{second % 60:02}Z"
            emails[f"m{number}"] = {"blobId": blob, "mailboxIds": {folder: True}, "receivedAt": at, "keywords": {"$seen": True} if seen else {}}
        refused = self.do("Email/import", {"emails": emails}, account).get("notCreated")
        refused and sys.exit(f"no old mail: {refused}")


# ------------------------------------------------------------------ tests

class Watch(threading.Thread):
    """Looks all the time whether somebody can do what nobody may."""

    def __init__(self, look, pause=0.05):
        super().__init__(daemon=True)
        self.look, self.pause, self.seen, self.on = look, pause, [], True
        self.start()

    def run(self):
        while self.on:
            try:
                value = self.look()
            except (OSError, smtplib.SMTPException, imaplib.IMAP4.error) as error:
                value = f"error {type(error).__name__}"
            self.seen.append((time.monotonic(), value))
            time.sleep(self.pause)

    def end(self):
        self.on = False
        self.join()
        return self.seen


def kill_worker():
    worker = programs.pop(WORKER)
    worker.kill()
    worker.wait()


def rest(skip_locked=False):
    """A dead worker keeps its work for some minutes. That need not be waited for, but the few seconds in which the
    mail server ends its last request are part of the rule."""
    which = "id IN (SELECT id FROM mail.mailboxes WHERE leased_until IS NOT NULL FOR UPDATE SKIP LOCKED)"
    sql(f"UPDATE mail.mailboxes SET leased_until = NULL WHERE {which if skip_locked else 'leased_until IS NOT NULL'};"
        "UPDATE mail.domains SET leased_until = NULL WHERE leased_until IS NOT NULL;"
        "UPDATE mail.handovers SET leased_until = now() WHERE leased_until IS NOT NULL")


def hand_over():
    print("\nSomebody leaves, and colleagues go on")
    ben, carl = make_mailbox("ben"), make_mailbox("carl")
    dora = make_mailbox("dora")
    anna = make_mailbox("anna", aliases=["info"], display_name="Anna Berg")
    before = make_mailbox("before", kind="shared", password=None, members=[anna, carl])
    address, team = f"anna@{DOMAIN}", f"team@{DOMAIN}"
    owner, colleague = Jmap(address), Jmap(f"ben@{DOMAIN}")
    roles = owner.roles()
    work = owner.folder("Work", roles["inbox"])
    deep = owner.folder("2024", work)
    places = [roles["inbox"], work, deep, roles["sent"]]
    letters = [(places[number % 4], f"letter {number}", number // 5, number % 3 == 0) for number in range(900)]
    for at in range(0, len(letters), 100):
        owner.put(letters[at:at + 100])
    owner.put([(work, "twice", 7000, True)] * 2 + [(roles["junk"], "junk", 7001, False), (roles["trash"], "trash", 7002, False)])
    # What others have shared with her is not hers.
    theirs = colleague.folder("Private of Ben")
    colleague.put([(theirs, "private of Ben", 7003, False)])
    done = colleague.do("Mailbox/set", {"update": {theirs: {"shareWith": {owner.own: {"mayReadItems": True, "mayAddItems": True}}}}})
    check("a colleague has shared a folder with her", list(done.get("updated") or {}), [theirs])
    shared_before = settled(before)
    member = Jmap(f"carl@{DOMAIN}")
    group = next(id for id in member.get("session")["accounts"] if id != member.own)
    member.put([(member.roles(group)["inbox"], "of the other shared mailbox", 7004, False)], group)
    check("she can read both", {"private of Ben", "of the other shared mailbox"} <= {row[0] for rows in folders(address).values() for row in rows})
    old = folders(address)
    old = {name: rows for name, rows in old.items() if not name.startswith(("Shared Folders", "Junk", "Trash", "Deleted"))}
    check("her own mail", sum(map(len, old.values())), 902)

    # Her mailbox is full, so a letter waits in the queue.
    used = call("x:Account/get", {"ids": [owner.own], "properties": ["usedDiskQuota"]})["list"][0]["usedDiskQuota"]
    call("x:Account/set", {"update": {owner.own: {"quotas/maxDiskQuota": used + 1000}}})
    call("x:Action/set", {"create": {"new": {"@type": "InvalidateCaches"}}})
    check("a large letter is taken", send(f"dora@{DOMAIN}", address, "waited in the queue", 300_000), None)
    queue = lambda: call("x:QueuedMessage/query", {})["ids"]
    until("and waits", queue)

    kill_worker()
    body = {"members": [ben, carl], "old_mail": True, "reason": "Open orders of customers"}
    confirm_all()
    handed = ask("POST", f"/mailboxes/{anna}/handover", body, token)["handed_over"]
    check("the hand-over is accepted", (handed["address"], handed["old_mail"]), (address, "waiting"))
    # The server takes 100 letters an hour of a mailbox.
    letters_in = Watch(lambda: send(f"dora@{DOMAIN}", address, "to the address"), 3)
    # And a stranger may ask for 500 recipients.
    door = Watch(lambda: is_taken(address), 0.25)
    key = Watch(lambda: [name for name in (address, f"info@{DOMAIN}", f"resellermail-closed-{anna}@{DOMAIN}") if signs_in(name)])
    start(WORKER, 8002, 9002)
    until("the address is given over", lambda: sql("SELECT address_moved_at FROM mail.handovers"))
    copied = lambda: (mailbox(anna)["handed_over"]["copied"] or 0, mailbox(anna)["handed_over"]["old_mail"])
    is_open = lambda: sql("SELECT count(*) FROM mail.handovers WHERE open_there") == "1"
    kills, open_after = 0, 0
    # Each time a little later after the moment when the mailbox opens.
    while copied()[1] != "done" and kills < 12:
        until("it opens or is done", lambda: is_open() or copied()[1] == "done", 60)
        time.sleep(kills * 0.02)
        kill_worker()
        kills += 1
        open_after += is_open()
        rest()
        start(WORKER, 8002, 9002)
        time.sleep(6.2)
    until("the copy ends", lambda: copied()[1] == "done", 90)
    until("the shared mailbox is there", lambda: not mailbox(handed["to"])["pending"], 60)
    print(f"      worker killed {kills} times, {open_after} times with the mailbox open")
    check("the worker died while the mailbox was open", open_after > 2)
    time.sleep(3)
    answers, entries, letters_in = door.end(), key.end(), letters_in.end()
    gap = [at for at, value in answers if value != 250]
    check("the server never says anything but yes or no", {value for _, value in answers} <= {250, 550})
    first = next((at for at, value in entries if value == []), None)
    late = [value for at, value in entries if first and at > first and value != []]
    check("nobody signs in as her since it is closed", (late, len(entries) > 20), ([], True))
    print(f"      asked {len(answers)} times: {dict(collections.Counter(value for _, value in answers))}, "
          f"nobody had the address for {gap[-1] - gap[0] if gap else 0:.2f} s; "
          f"{len(letters_in)} letters: {dict(collections.Counter(str(value) for _, value in letters_in))}")
    found = mailbox(anna)["handed_over"]
    check("all is copied", (found["copied"], found["total"], found["unreadable"]), (902, 902, 0))

    folder = f"Shared Folders/{address}/"
    copies = folders(f"ben@{DOMAIN}", below=folder + "Anna Berg/")
    check("the same folders, times, marks, and each letter once", copies, old)
    until("the queue is empty", lambda: not queue(), 90)
    # The server refuses a letter whose next attempt falls into the moment when nobody has the address.
    new = lambda: collections.Counter(row[0] for row in folders(f"carl@{DOMAIN}", below=folder)["Inbox"])
    back = lambda: len(folders(f"dora@{DOMAIN}")["Inbox"])
    taken = sum(value is None for _, value in letters_in) + 1
    until("every letter that was taken comes to the colleagues or back to its sender", lambda: new().total() + back() >= taken)
    check("and only once", (new().total() + back(), set(new()) <= {"to the address", "waited in the queue"}), (taken, True))
    print(f"      {new()['to the address']} new letters and {new()['waited in the queue']} from the queue came, {back()} went back")
    check("nearly all of them come", back() <= 3)
    seen = {row[0] for rows in folders(f"dora@{DOMAIN}").values() for row in rows}
    check("somebody else sees nothing of it", any("letter" in text for text in seen), False)
    account = call("x:Account/get", {"ids": [owner.own], "properties": ["memberGroupIds", "permissions", "credentials"]})["list"][0]
    check("on the server she is in no shared mailbox", account["memberGroupIds"], {})
    check("and has one password, which nobody knows", len(account["credentials"]), 1)
    check("and may nothing", (account["permissions"]["@type"], "authenticate" in account["permissions"]["disabledPermissions"]), ("Merge", True))
    check("the other shared mailbox stays with its member", settled(before)["members"], shared_before["members"])

    print("\nTaken back")
    refused = ask("DELETE", f"/mailboxes/{anna}/handover", {"address_for_shared": f"ben@{DOMAIN}"}, token, 422)
    check("not under an address in use", list(refused["fields"]), ["address_for_shared"])
    ask("DELETE", f"/mailboxes/{anna}/handover", {"address_for_shared": team}, token)
    settled(handed["to"])
    settled(anna)
    check("her old password opens nothing", signs_in(address), False)
    confirm_all()
    ask("POST", f"/mailboxes/{anna}/password", {"password": ANOTHER}, token)
    until("a new one does", lambda: signs_in(address, ANOTHER))
    own = folders(address, ANOTHER)
    check("she has all her mail", {name: rows for name, rows in own.items() if name in old}, old)
    check("and none of the colleagues", any("to the address" in row[0] for rows in own.values() for row in rows), False)
    check("their mailbox stays", folders(f"ben@{DOMAIN}", below=f"Shared Folders/{team}/Anna Berg/"), old)
    check("mail to her", (send(f"dora@{DOMAIN}", f"info@{DOMAIN}", "to her again"), send(f"dora@{DOMAIN}", team, "to the team")), (None, None))
    until("reaches her", lambda: "to her again" in {row[0] for row in folders(address, ANOTHER)["Inbox"]})
    until("and them", lambda: "to the team" in {row[0] for row in folders(f"ben@{DOMAIN}", below=f"Shared Folders/{team}/")["Inbox"]})


def encrypted():
    print("\nA mailbox whose owner has it encrypted")
    fred, eva = make_mailbox("fred"), make_mailbox("eva")
    address = f"eva@{DOMAIN}"
    owner = Jmap(address)
    with open("crates/mail-engine/tests/importing-key.asc") as file:
        key = owner.do("x:PublicKey/set", {"create": {"new": {"description": "x", "key": file.read()}}})["created"]["new"]["id"]
    on = {"@type": "Enabled", "publicKey": key, "encryptOnAppend": True, "allowSpamTraining": False}
    done = owner.do("x:AccountSettings/set", {"update": {"singleton": {"encryptionAtRest": on}}})
    check("it is encrypted", bool(done.get("updated")))
    owner.put([(owner.roles()["inbox"], "secret of Eva", 100, False)])
    body = {"members": [fred], "old_mail": True, "reason": "Open orders of customers"}
    confirm_all()
    ask("POST", f"/mailboxes/{eva}/handover", body, token)
    state = lambda: mailbox(eva)["handed_over"]
    until("the copy ends", lambda: state()["old_mail"] in ("done", "failed"), 60)
    check("nothing is copied, and the reason is said", (state()["old_mail"], state()["old_mail_problem"]), ("failed", "encrypted"))
    check("the server never opened it", (sql("SELECT count(*) FROM mail.handovers WHERE open_there"), signs_in(address)), ("0", False))
    until("the colleague has the address", lambda: "Inbox" in folders(f"fred@{DOMAIN}", below=f"Shared Folders/{address}/"))
    check("mail to it", send(f"fred@{DOMAIN}", address, "to the colleagues"), None)
    inbox = lambda: [row[0] for row in folders(f"fred@{DOMAIN}", below=f"Shared Folders/{address}/")["Inbox"]]
    until("arrives", inbox)
    check("and nothing else is there", inbox(), ["to the colleagues"])


def replies():
    print("\nSomebody leaves with an automatic reply")
    gina, hans, ina = make_mailbox("gina"), make_mailbox("hans"), make_mailbox("ina")
    address = f"gina@{DOMAIN}"
    answers = lambda who: [row[0] for row in folders(f"{who}@{DOMAIN}")["Inbox"] if "Gone fishing" in row[0]]
    ask("PUT", f"/mailboxes/{gina}/absence", {"subject": "Gone fishing", "text": "Back soon"}, token)
    state = lambda: ask("GET", f"/mailboxes/{gina}/absence", token=token)["absence"]
    until("the reply is on", lambda: state()["state"] == "on")
    check("a letter", send(f"hans@{DOMAIN}", address, "before"), None)
    until("is answered", lambda: answers("hans"))
    ask("POST", f"/mailboxes/{gina}/handover", {"members": [hans], "old_mail": False}, token)
    check("the hand-over ends it", (state()["enabled"], state()["ended_by"]), (False, "person"))
    until("the mail server has it off", lambda: not state()["pending"], 60)
    until("the colleague has the address", lambda: "Inbox" in folders(f"hans@{DOMAIN}", below=f"Shared Folders/{address}/"))
    # The server answers each sender once, so this has to be somebody new.
    check("a letter from somebody else", send(f"ina@{DOMAIN}", address, "after"), None)
    until("comes to the colleague", lambda: folders(f"hans@{DOMAIN}", below=f"Shared Folders/{address}/")["Inbox"])
    time.sleep(8)
    check("and is not answered", answers("ina"), [])
    ask("DELETE", f"/mailboxes/{gina}/handover", {"address_for_shared": f"later@{DOMAIN}"}, token)
    until("she has the address again", lambda: signs_in(address), 60)
    check("another letter", send(f"ina@{DOMAIN}", address, "after taking it back"), None)
    until("comes to her", lambda: "after taking it back" in {row[0] for row in folders(address)["Inbox"]})
    time.sleep(8)
    check("and is not answered either", answers("ina"), [])
    check("the reply is off", state()["state"], "ended")


def on_its_way():
    """The server decides at the end of a transfer who gets the letter. Strangers get an address later than any transfer
    from before can end (mail.name_rest). Colleagues and the person herself are meant to get it, so they do not wait."""
    print("\nA letter whose transfer began before")
    ida, jan = make_mailbox("ida"), make_mailbox("jan")
    address, below = f"ida@{DOMAIN}", f"Shared Folders/ida@{DOMAIN}/"

    def begin(subject):
        server = smtplib.SMTP_SSL(MAIL, 465, context=TLS, timeout=60)
        server.login(f"jan@{DOMAIN}", PASSWORD)
        said = server.mail(f"jan@{DOMAIN}")[0], server.rcpt(address)[0], server.docmd("DATA")[0]
        check("a transfer begins", said, (250, 250, 354))
        server.send(f"From: jan@{DOMAIN}\r\nTo: {address}\r\nSubject: {subject}\r\n\r\nhello\r\n")
        return server

    def end(server):
        server.send(".\r\n")
        check("it ends after the change", server.getreply()[0], 250)
        server.close()

    early, began = begin("begun before the hand-over"), time.monotonic()
    ask("POST", f"/mailboxes/{ida}/handover", {"members": [jan], "old_mail": False}, token)
    until("the colleague has the address", lambda: "Inbox" in folders(f"jan@{DOMAIN}", below=below), 60)
    check("without the rest of 15 minutes", time.monotonic() - began < 120)
    end(early)
    until("the letter comes to the colleague", lambda: [row[0] for row in folders(f"jan@{DOMAIN}", below=below)["Inbox"]] == ["begun before the hand-over"])
    early, began = begin("begun before taking it back"), time.monotonic()
    ask("DELETE", f"/mailboxes/{ida}/handover", {"address_for_shared": f"ida-team@{DOMAIN}"}, token)
    until("she has the address again", lambda: signs_in(address), 60)
    check("without the rest of 15 minutes", time.monotonic() - began < 120)
    end(early)
    until("the letter comes to her", lambda: [row[0] for row in folders(address)["Inbox"]] == ["begun before taking it back"])


def letter(address, subject):
    """A letter from a stranger. What the server says to its recipient."""
    with smtplib.SMTP(MAIL, 25, timeout=15) as server:
        server.ehlo("foreign.example")
        server.mail("stranger@foreign.example")
        code = server.rcpt(address)[0]
        if code == 250:
            code = server.data(f"From: stranger@foreign.example\r\nTo: {address}\r\nSubject: {subject}\r\n\r\n{subject}\r\n")[0]
        return code


def unknown_names():
    print("\nSomebody gets the mail to names that nobody has, and somebody else leaves")
    kurt, lena, all_else = make_mailbox("kurt", aliases=["orders"]), make_mailbox("lena"), make_mailbox("rest")
    until("the worker knows the rules of the server", lambda: sql("SELECT rules_version FROM infrastructure.mail_nodes") == "3", 90)
    ask("PUT", f"/domains/{domains[SECOND]}/main", {"main": domains[DOMAIN]}, token)
    ask("PUT", f"/domains/{domains[DOMAIN]}/catch-all", {"mailbox": all_else}, token)
    wanted = {name: f"rest@{name}" for name in domains}
    unknown = lambda: {one["name"]: one["catchAllAddress"] for one in call("x:Domain/get", {"ids": None, "properties": ["name", "catchAllAddress"]})["list"]
                       if one["name"] in domains}
    until("the server has it for both domains", lambda: unknown() == wanted, 60)
    settled(kurt)
    names = [f"{name}@{domain}" for domain in domains for name in ("kurt", "orders")]
    stray = lambda who, below="": [row[0] for rows in folders(f"{who}@{DOMAIN}", below=below).values() for row in rows]
    check("letters to names that nobody has", [letter(f"nobody@{name}", f"unknown {name}") for name in domains], [250, 250])
    until("come to that mailbox", lambda: {f"unknown {name}" for name in domains} <= set(stray("rest")))

    counter = iter(range(10**6))

    def post():
        number = next(counter)
        to = names[number % len(names)]
        return to, letter(to, f"for {to} {number}")

    def nobody_has(address):
        """By the accounts: at the door the server would name the mailbox for unknown names."""
        found = call("x:Account/get", {"ids": None, "properties": ["emailAddress"]})["list"]
        return address not in {one["emailAddress"] for one in found}

    def changes(what, act, ended):
        """The worker dies in the moment when neither mailbox has the names, and later again."""
        kill_worker()
        said = Watch(post, 0.01)
        # Whoever gets the names cannot be claimed for some seconds, which makes the moment longer.
        held = subprocess.Popen(["docker", "exec", f"{P}pg", "psql", "-h", "127.0.0.1", "-U", "postgres", "resellermail_platform", "-c",
                                 f"BEGIN; SELECT id FROM mail.mailboxes WHERE id = '{act()}' FOR UPDATE; SELECT pg_sleep(12); COMMIT"],
                                stdout=subprocess.DEVNULL)
        time.sleep(1)
        rest(skip_locked=True)
        start(WORKER, 8002, 9002)
        until("neither has the address", lambda: nobody_has(names[0]), 10)
        time.sleep(1)
        kill_worker()
        time.sleep(1)
        gap, during = nobody_has(names[0]), unknown()
        held.wait()
        for pause in (0.1, 0.4, 0.8):
            rest()
            start(WORKER, 8002, 9002)
            time.sleep(pause)
            kill_worker()
        rest()
        start(WORKER, 8002, 9002)
        until("the names have arrived", ended, 60)
        until("names that nobody has go to their mailbox again", lambda: unknown() == wanted, 60)
        answers = collections.Counter(value[1] if isinstance(value, tuple) else value for _, value in said.end())
        print(f"      {what}: {dict(answers)}")
        check("the worker died in between, and mail was refused meanwhile", (gap, answers[550] > 0), (True, True))
        check("without a mailbox for unknown names in either domain", list(during.values()), [None, None])
        check("the server never says anything but yes or no", set(answers) <= {250, 550})
        return answers[250]

    def hand():
        body = {"members": [lena], "old_mail": False}
        return ask("POST", f"/mailboxes/{kurt}/handover", body, token)["handed_over"]["to"]

    def back():
        ask("DELETE", f"/mailboxes/{kurt}/handover", {"address_for_shared": f"orders-team@{DOMAIN}"}, token)
        return kurt

    taken = changes("handed over", hand, lambda: not mailbox(mailbox(kurt)["handed_over"]["to"])["pending"])
    shared = mailbox(kurt)["handed_over"]["to"]
    taken += changes("taken back", back, lambda: not mailbox(kurt)["pending"] and not mailbox(shared)["pending"])
    came = lambda: sum(one.startswith("for ") for one in stray("kurt") + stray("lena", "Shared Folders/"))
    # One on its way in the moment when nobody has the address goes back to its sender.
    until("the letters arrive", lambda: taken - came() <= 4, 30)
    print(f"      {came()} of {taken} letters came to those who had the address")
    check("nearly all of them", (taken > 20, 0 <= taken - came() <= 4), (True, True))
    check("no letter to the names went to the mailbox for unknown names", [one for one in stray("rest") if one.startswith("for ")], [])
    check("a name that nobody has, afterwards", [letter(f"nobody2@{name}", f"unknown again {name}") for name in domains], [250, 250])
    until("comes to that mailbox", lambda: {f"unknown again {name}" for name in domains} <= set(stray("rest")))


def private():
    print("\nWhat must not be there")
    said = "".join(open(f"{folder}/{name}").read() for name in os.listdir(folder) if name.endswith(".log"))
    words = (PASSWORD, ANOTHER, f"anna@{DOMAIN}", "Open orders", "letter 1", "secret of Eva")
    check("no address, password or reason in the logs of our programs", [word for word in words if word in said], [])


if __name__ == "__main__":
    if sys.argv[1:] == ["down"]:
        down()
        sys.exit()
    began = time.monotonic()
    subprocess.run(["cargo", "build", "-q", "-p", "resellermail-api", "-p", WORKER], check=True, env={**os.environ, "SQLX_OFFLINE": "true"})
    TARGET = os.path.abspath(TARGET)
    folder = tempfile.mkdtemp(prefix="users-")
    key = subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-outform", "DER"], check=True, capture_output=True).stdout
    SIGNING = base64.b64encode(key).decode()
    try:
        up()
        token = administrator()
        domains = make_domain()
        start(WORKER, 8002, 9002)
        chosen = os.environ.get("ONLY", "").split(",")
        for part in (hand_over, encrypted, replies, on_its_way, unknown_names, private):
            if chosen == [""] or part.__name__ in chosen:
                part()
    finally:
        for each in programs.values():
            each.kill()
        if not os.environ.get("KEEP"):
            down()
            subprocess.run(["rm", "-rf", folder])
        else:
            print("kept:", folder)
    print(f"\n{time.monotonic() - began:.0f} s")
    if failed:
        sys.exit(f"{len(failed)} failed: " + "; ".join(failed))
