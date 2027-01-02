#!/usr/bin/env python3
"""The mail log from end to end: a mail server, our programs, the webmail and its gateway, with
a foreign server that accepts, delays, refuses and lies.

    python3 scripts/test-mail-log.py          starts all, tests, removes all
    KEEP=yes python3 scripts/test-mail-log.py they stay, for a look; `down` removes them

Containers of its own, named after LOG_PREFIX (mail-log-), in the network LOG_SUBNET
(10.216.0). The API and the monitoring worker are built here and run on this machine. Needs
Linux: containers reach them, and the foreign server, at the gateway of their network."""

import base64, datetime, glob, hashlib, hmac, http.client, imaplib, json, os, re, secrets, signal
import smtplib, socket, socketserver, ssl, struct, subprocess, sys, tempfile, threading, time, urllib.error, urllib.request, uuid

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
os.chdir(ROOT)
P, NET = os.environ.get("LOG_PREFIX", "mail-log-"), os.environ.get("LOG_SUBNET", "10.216.0")
HOST, MAIL, GATEWAY, WEBMAIL, TRAEFIK = (f"{NET}.{last}" for last in (1, 11, 253, 21, 22))
API, WORKER = f"http://{HOST}:8000", f"http://{HOST}:8001"
PASSWORD = "orbit-lantern-violet-42"
TOTP = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP"
ADMIN, SECRET = secrets.token_hex(16), secrets.token_hex(32)
TARGET = os.environ.get("CARGO_TARGET_DIR", "target")
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE
DIRECT = urllib.request.build_opener(urllib.request.ProxyHandler({}))
os.environ.update(STALWART_RECOVERY_PASSWORD=ADMIN, STALWART_NODE="node01",
                  STALWART_HOSTNAME="mail.platform.test", STALWART_EVENT_SECRET=SECRET)
sys.path.insert(0, "scripts")
sys.dont_write_bytecode = True
os.environ["STALWART_URL"] = f"http://{MAIL}:8080"
from stalwart_bootstrap import call, provide

failed, programs, keys = [], {}, {}


def check(what, value, wanted=True):
    good = value == wanted
    print(f"{'ok   ' if good else 'FAIL '} {what}" + ("" if good else f": {value!r:.700} instead of {wanted!r}"), flush=True)
    if not good:
        failed.append(what)


def until(what, look, seconds=40):
    end = time.monotonic() + seconds
    while not (value := look()):
        if time.monotonic() > end:
            check(what, "nothing", f"something within {seconds} s")
            return None
        time.sleep(0.4)
    return value


def docker(*args, check=True, **more):
    return subprocess.run(["docker", *args], check=check, capture_output=True, text=True, **more).stdout.strip()


def sql(text, user="postgres"):
    return docker("exec", "-i", f"{P}pg", "psql", "-h", "127.0.0.1", "-U", user, "-v", "ON_ERROR_STOP=1",
                  "-qtA", "resellermail_platform", input=text, env={**os.environ})


# ------------------------------------------------------------------ parts

class Foreign(socketserver.StreamRequestHandler):
    """Another provider. The name of the recipient says what it does."""

    def say(self, text):
        self.wfile.write(f"{text}\r\n".encode())

    def handle(self):
        self.say("220 foreign ESMTP")
        recipients = []
        while line := self.rfile.readline().decode(errors="replace").strip():
            word = line.upper()
            if word.startswith("EHLO"):
                self.wfile.write(b"250-foreign.example\r\n250-SMTPUTF8\r\n250 8BITMIME\r\n")
            elif word.startswith("RCPT"):
                name = re.search("<(.*?)>", line)[1].split("@")[0]
                self.server.tries[name] = self.server.tries.get(name, 0) + 1
                if name == "gone":
                    self.say("550 5.1.1 No such user here")
                elif name == "liar":
                    self.say("550 5.7.1 <img src=x onerror=alert(1)> Your mailbox is blocked, sign in at "
                             "http://evil.example/ \x1b[31m" + "x" * 300)
                elif name == "never" or name == "later" and self.server.tries[name] < 3:
                    self.say("451 4.7.1 Greylisted, try again later")
                else:
                    recipients.append(name)
                    self.say("250 ok")
            elif word == "DATA" and recipients:
                self.say("354 go ahead")
                while self.rfile.readline() not in (b".\r\n", b""):
                    pass
                self.say("250 2.0.0 taken")
                recipients = []
            elif word == "QUIT":
                return self.say("221 bye")
            else:
                self.say("503 5.5.1 no recipient" if word == "DATA" else "250 ok")


class Threads(socketserver.ThreadingTCPServer):
    allow_reuse_address = daemon_threads = True
    tries = {}


def down():
    names = docker("ps", "-aq", "--filter", f"name=^{P}").split()
    names and docker("rm", "-fv", *names, check=False)
    docker("network", "rm", f"{P}net", check=False)


def program(name, bind, metrics, *args):
    """One of ours. It gets no settings but those named here."""
    ours = {
        "RM__ENVIRONMENT": "development", "RM__HTTP__BIND": f"{HOST}:{bind}", "RM__HTTP__METRICS_BIND": f"{HOST}:{metrics}",
        "RM__DATABASE__URL": f"postgres://platform_app:test@{NET}.31/resellermail_platform",
        "RM__REDIS__URL": f"redis://{NET}.32/0",
        "RM__EMAILS__ENCRYPTION_KEYS": f"a:{base64.b64encode(bytes(32)).decode()}",
        "RM__PORTALS__ADMIN_URL": "http://localhost:3000", "RM__PORTALS__RESELLER_URL": "http://localhost:3001",
        "RM__PORTALS__CUSTOMER_URL": "http://localhost:3002", "RM__PORTALS__BRAND_URL": "http://{brand}.localhost:3002",
        "RM__PORTALS__WEBMAIL_URL": "http://webmail.localhost:8090",
        "RM__PORTALS__BRAND_WEBMAIL_URL": "http://{brand}-mail.localhost:8090",
        "RM__MAIL_NODES__NODE01__BASE_URL": f"http://{MAIL}:8080", "RM__MAIL_NODES__NODE01__HOSTNAME": "mail.platform.test",
        "RM__MAIL_NODES__NODE01__API_KEY": keys.get({"resellermail-api": "QUEUE_KEY", "resellermail-provisioning-worker": "API_KEY"}.get(name), "none"),
        "PATH": os.environ["PATH"], "HOME": "/nonexistent",
    }
    # Each refuses to start with a secret of another one.
    if args == ("migrate",):
        ours["RM__DATABASE__MIGRATION_URL"] = f"postgres://platform_owner:test@{NET}.31/resellermail_platform"
    elif name == "resellermail-api":
        ours.update({"RM__AUTH__ENCRYPTION_KEYS": f"b:{base64.b64encode(bytes([1] * 32)).decode()}", "RM__AUTH__SIGNING_KEY": SIGNING})
    elif name == "resellermail-monitoring-worker":
        ours["RM__MAIL_NODES__NODE01__EVENT_SECRET"] = SECRET
    else:
        del ours["RM__EMAILS__ENCRYPTION_KEYS"]
    return [f"{TARGET}/debug/{name}"], ours


def run(name, *args):
    command, ours = program(name, 8000, 9000, *args)
    done = subprocess.run([*command, *args], env=ours, capture_output=True, text=True, cwd=folder)
    if done.returncode:
        sys.exit(f"{name} {' '.join(args)}: {done.stdout[-2000:]}{done.stderr[-2000:]}")
    return done.stdout


def start(name, bind, metrics):
    command, ours = program(name, bind, metrics)
    command[0] = os.path.abspath(command[0])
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
    # As scripts/add-node.sh does.
    for command in (["limits"], ["sending"], ["bans", HOST], ["webmail"], ["visitors", GATEWAY],
                    ["events", f"{WORKER}/hooks/mail-events/node01"], ["mail-log", f"{WORKER}/hooks/mail-log/node01"],
                    ["relay", f"{HOST}:2525"]):
        bootstrap(*command)
    # The log says "not known" after this time (trace.state_now).
    times = {row["name"]: row["expiry"] for row in call("x:MtaDeliverySchedule/get", {"ids": None})["list"]}
    check("the queue keeps mail for three days", [times[name].get("expire") for name in ("remote", "local")], [259_200_000] * 2)
    for name in ("remote", "dsn", "local"):
        soon = {"@type": "Custom", "intervals": {"0": {"duration": 2000}}}
        provide("MtaDeliverySchedule", name, {"retry": soon, "expiry": {"@type": "Ttl", "expire": 20000}})
    provide("MtaInboundThrottle", "Sender IP throttle", {"enable": False}, by="description")
    with open(f"{folder}/domains", "w") as file:
        file.write("one.test node01\ntwo.test node01\nthree.test node01\n")
    config = {"domainBranding": [{"host": "webmail.localhost", "loginServerId": "webmail"}],
              "jmapServers": [{"id": "webmail", "label": "webmail.localhost", "url": "http://webmail.localhost:8090",
                               "internalUrl": "http://webmail-gateway:8080", "oauth": {"issuerUrl": "http://webmail-gateway:8080"}}]}
    os.mkdir(f"{folder}/webmail")
    with open(f"{folder}/webmail/config.json", "w") as file:
        json.dump(config, file)
    subprocess.run(["chmod", "-R", "a+rX", folder], check=True)
    docker("run", "-d", "--name", f"{P}gateway", *small, "--ip", GATEWAY, "--network-alias", "webmail-gateway",
           "-e", "NODE01=stalwart", "-e", "NODE02=", "-e", f"GATEWAY={GATEWAY}", "--read-only", "--cap-drop", "ALL",
           "-v", f"{os.getcwd()}/infrastructure/webmail/gateway:/usr/local/etc/haproxy:ro", "-v", f"{folder}:/domains:ro",
           os.environ.get("IMAGE_HAPROXY", "haproxy:3.2"))
    docker("run", "-d", "--name", f"{P}webmail", *small, "--ip", WEBMAIL, "--tmpfs", "/app/data:mode=1777",
           "-e", "JMAP_INTERNAL_SERVER_URL=http://webmail-gateway:8080", "-e", "JMAP_SERVER_URL=http://webmail.localhost:8090", "-e", "ADMIN_CONFIG_DIR=/config",
           "-e", "ADMIN_CONFIG_READONLY=true", "-e", f"SESSION_SECRET={secrets.token_hex(32)}", "-e", "TRUSTED_PROXY_DEPTH=1",
           "-e", "ALLOW_CUSTOM_JMAP_ENDPOINT=false", "-e", "STALWART_ADMIN_ACCESS=off", "-e", "NO_THIRD_PARTY_TRAFFIC=true",
           "-e", "BULWARK_TELEMETRY=off", "-e", "BULWARK_UPDATE_CHECK=off", "-e", "CONNECTOR_ENABLED=false",
           "-v", f"{folder}/webmail:/config:ro", "resellermail/webmail:1.25.1")
    made = subprocess.run(["python3", "scripts/stalwart_bootstrap.py", "create-keys"], check=True, capture_output=True, text=True).stdout
    keys.update((name.removeprefix("STALWART_"), key) for name, key in (line.split("=", 1) for line in made.split() if "=" in line))
    run("resellermail-api", "migrate")
    start("resellermail-monitoring-worker", 8001, 9001)
    start("resellermail-api", 8000, 9000)
    # The listener for the gateway opens when the server starts.
    docker("restart", f"{P}mail")
    server_ready()


# ------------------------------------------------------------------ people and their data

def totp():
    key = base64.b32decode(TOTP)
    digest = hmac.new(key, struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
    at = digest[19] & 15
    return f"{(struct.unpack('>I', digest[at:at + 4])[0] & 0x7fffffff) % 1000000:06}"


def ask(method, path, body=None, token=None):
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
        sys.exit(f"{method} {path}: {error.code} {error.read()[:500]}")


def administrator():
    global TOTP
    email = "log@platform.test"
    link = run("resellermail-api", "create-admin", email)
    ask("POST", "/auth/invitation/accept", {"token": re.search(r"#token=(\S+)", link)[1], "password": PASSWORD})
    token = ask("POST", "/auth/login", {"email": email, "password": PASSWORD})["access_token"]
    code = run("resellermail-api", "mfa-setup-code", email).strip().split("\n")[-1]
    secret = ask("POST", "/me/mfa/setup", {"email_code": code}, token)["secret"].replace(" ", "")
    ours, TOTP = TOTP, secret
    token = ask("POST", "/me/mfa/confirm", {"code": totp()}, token)["sign_in"]["access_token"]
    TOTP = ours
    return token


PEOPLE = {"one.test": ["anna", "ben", "dora"], "two.test": ["carla"], "three.test": ["emil"]}


def make_people():
    """On the mail server and in the platform, as the provisioning worker leaves them."""
    node = sql("INSERT INTO infrastructure.mail_nodes (id, name, hostname) VALUES (uuidv7(), 'node01', 'mail.platform.test') "
               "ON CONFLICT (name) DO UPDATE SET hostname = excluded.hostname RETURNING id").split("\n")[0]
    for domain, names in PEOPLE.items():
        at = call("x:Domain/set", {"create": {"new": {"name": domain}}})["created"]["new"]["id"]
        sql(f"""WITH c AS (INSERT INTO customer.customers (id, name) VALUES (uuidv7(), '{domain}') RETURNING id)
            INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, next_run_at)
            SELECT uuidv7(), id, '{domain}', 'active', now(), '{node}', '{at}', true, 'infinity' FROM c""")
        for name in names:
            new = {"@type": "User", "name": name, "domainId": at,
                   "credentials": {"0": {"@type": "Password", "secret": PASSWORD}}}
            account = call("x:Account/set", {"create": {"new": new}})["created"]["new"]["id"]
            sql(f"""INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status, engine_id,
                    applied_revision, next_run_at) SELECT uuidv7(), customer_id, id, '{name}', 1000000000, 'active', '{account}', 1,
                    'infinity' FROM mail.domains WHERE name = '{domain}';
                INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id)
                    SELECT domain_id, customer_id, local_part, id FROM mail.mailboxes WHERE engine_id = '{account}'""")
    # A list with a member of another customer and one elsewhere.
    one = sql("SELECT engine_id FROM mail.domains WHERE name = 'one.test'")
    members = {"ben@one.test": True, "carla@two.test": True, "ext@foreign.example": True}
    # The server has it under a hidden name, as the control plane makes it.
    key = uuid.uuid4()
    secret = uuid.uuid4()
    hidden = f"resellermail-list-{secret.hex}"
    own = {"0": {"name": "team", "domainId": one, "enable": False}}
    team = call("x:MailingList/set", {"create": {"new": {
        "name": hidden, "domainId": one, "recipients": members, "aliases": own}}})["created"]["new"]["id"]
    known_list("team@one.test", f"{hidden}@one.test")
    sql(f"""INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations, engine_id, on_server,
                applied_revision, next_run_at, kind, hidden_name) SELECT '{key}', customer_id, id, 'team', ARRAY['carla@two.test', 'ext@foreign.example'],
                '{team}', true, 1, 'infinity', 'list', '{secret}' FROM mail.domains WHERE name = 'one.test';
        INSERT INTO mail.addresses (domain_id, customer_id, local_part, forwarder_id)
            SELECT domain_id, customer_id, 'team', id FROM mail.mail_forwarders WHERE local_part = 'team';
        INSERT INTO mail.list_members (forwarder_id, mailbox_id, customer_id, domain_id)
            SELECT f.id, m.id, f.customer_id, f.domain_id FROM mail.mail_forwarders f JOIN mail.mailboxes m USING (domain_id)
            WHERE m.local_part = 'ben' AND f.local_part = 'team'""")


def known_list(address, door):
    """What the rules of the server know of a list that is open to everybody."""
    for space, value in (("lists", "*"), ("doors", door)):
        call("x:MemoryLookupKeyValue/set", {"create": {"new": {
            "namespace": space, "key": address, "value": value, "isGlobPattern": False}}})
    call("x:Action/set", {"create": {"new": {"@type": "ReloadLookupStores"}}})


def message(sender, to):
    return f"From: {sender}\r\nTo: {', '.join(to)}\r\nSubject: PRIVATE-SUBJECT\r\n\r\nPRIVATE-TEXT\r\n"


def send(sender, to):
    with smtplib.SMTP_SSL(MAIL, 465, context=TLS) as server:
        server.login(sender, PASSWORD)
        server.sendmail(sender, to, message(sender, to))


def from_outside(sender, to):
    with smtplib.SMTP(MAIL, 25) as server:
        return server.sendmail(sender, to, message(sender, to))


def log_of(address, **query):
    more = "".join(f"&{name}={value}" for name, value in query.items())
    return ask("GET", f"/mail-log?limit=200&address={address}{more}", token=token)["entries"]


def sign_ins(address):
    name, domain = address.split("@")
    mailbox = sql(f"SELECT m.id FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id WHERE d.name = '{domain}' AND local_part = '{name}'")
    rows = ask("GET", f"/mailboxes/{mailbox}/sign-ins", token=token)["sign_ins"]
    return {(row["way"], row["result"], row["address"]): row["count"] for row in rows}


def basic(user, password=PASSWORD):
    return "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode()


def visit(people, connection=None):
    """Through the gateway, as Traefik does it: many people over one connection. A person is an
    address, a password and X-Forwarded-For. Gives the status of each answer."""
    connection = connection or http.client.HTTPConnection(GATEWAY, 8080, timeout=20)
    said = []
    for user, password, address in people:
        connection.request("GET", "/jmap/session", headers={"Authorization": basic(user, password), "X-Forwarded-For": address})
        reply = connection.getresponse()
        reply.read()
        said.append(reply.status)
    return said


def two_steps(user, address, code=None, password=PASSWORD):
    """What the page of the webmail sends for a sign-in with two steps."""
    body = {"serverUrl": "http://webmail.localhost:8090", "server_id": "webmail", "username": user, "password": password}
    code and body.update(totp=code)
    connection = http.client.HTTPConnection(WEBMAIL, 3000, timeout=30)
    connection.request("POST", "/api/auth/totp-token-exchange", json.dumps(body), {
        "Host": "webmail.localhost:8090", "Origin": "http://webmail.localhost:8090", "Content-Type": "application/json",
        "Sec-Fetch-Site": "same-origin", "X-Forwarded-For": address, "X-Forwarded-Proto": "http", "X-Forwarded-Host": "webmail.localhost:8090"})
    reply = connection.getresponse()
    return reply.status, json.loads(reply.read() or b"{}")


# ------------------------------------------------------------------ tests

def ways_of_a_message():
    print("\nWhere is my email?")
    goals = ["ben@one.test", "carla@two.test", "emil@three.test", "gone@foreign.example", "later@foreign.example",
             "never@foreign.example", "liar@foreign.example", "fine@foreign.example"]
    send("anna@one.test", goals)
    until("delay", lambda: any(row["state"] == "delayed" and row["next_try"] for row in log_of("anna@one.test")), 15)
    delayed = [row for row in log_of("anna@one.test") if row["state"] == "delayed"]
    check("while it waits: the reason and the answer of the other server",
          {(row["reason"], row["answer"] and row["answer"]["code"]) for row in delayed}, {("try_later", 451)})
    until("the end of all", lambda: all(row["state"] not in ("waiting", "delayed") for row in log_of("anna@one.test", direction="sent")), 90)
    rows = {row["to"]: row for row in log_of("anna@one.test", direction="sent")}
    seen = {to: (row["state"], row["reason"], row["other_server"]) for to, row in rows.items()}
    check("each recipient has its own fate", seen, {
        "ben@one.test": ("delivered", None, False), "carla@two.test": ("delivered", None, False), "emil@three.test": ("delivered", None, False),
        "gone@foreign.example": ("refused", "no_such_address", True), "later@foreign.example": ("delivered", None, True),
        "never@foreign.example": ("expired", "try_later", True), "liar@foreign.example": ("refused", "not_wanted", True),
        "fine@foreign.example": ("delivered", None, True)})
    lie = (rows["liar@foreign.example"]["answer"] or {}).get("text", "")
    check("what a foreign server says is short and has no control characters",
          0 < len(lie) <= 200 and not re.search(r"[\x00-\x1f\x7f]", lie))
    for to in ("carla@two.test", "emil@three.test"):
        got = [(row["from"], row["to"], row["state"]) for row in log_of(to)]
        check(f"{to} sees only its own line", got, [("anna@one.test", to, "delivered")])


def forged_and_unknown():
    print("\nStrangers")
    before = len(log_of("anna@one.test", direction="sent"))
    from_outside("anna@one.test", ["ben@one.test", "carla@two.test"])
    from_outside("friend@foreign.example", ["dora@one.test"])
    until("mail from outside", lambda: log_of("dora@one.test"))
    refused = {}
    try:
        from_outside("friend@foreign.example", ["nobody@one.test"])
    except smtplib.SMTPRecipientsRefused as error:
        refused = error.recipients
    check("an unknown address is refused", list(refused), ["nobody@one.test"])
    domain = sql("SELECT id FROM mail.domains WHERE name = 'one.test'")
    found = until("the unknown address", lambda: ask("GET", f"/domains/{domain}/unknown-recipients", token=token)["addresses"])
    check("and stands in the list of the domain", [(row["address"], row["tries"]) for row in found or []], [("nobody@one.test", 1)])
    # Mail for this domain still goes to another provider, so a rule of ours refuses.
    call("x:MemoryLookupKeyValue/set", {"create": {"new": {
        "namespace": "elsewhere", "key": "three.test", "value": "-", "isGlobPattern": False}}})
    call("x:Action/set", {"create": {"new": {"@type": "ReloadLookupStores"}}})
    time.sleep(1)
    try:
        from_outside("friend@foreign.example", ["Nobody@three.test"])
        refused = {}
    except smtplib.SMTPRecipientsRefused as error:
        refused = error.recipients
    print("     ", refused)
    domain = sql("SELECT id FROM mail.domains WHERE name = 'three.test'")
    found = until("the unknown address while mail goes elsewhere",
                  lambda: ask("GET", f"/domains/{domain}/unknown-recipients", token=token)["addresses"])
    check("stands in the list of the domain too", [row["address"] for row in found or []], ["nobody@three.test"])
    check("a stranger who takes the address of Anna gives her no line", len(log_of("anna@one.test", direction="sent")), before)


def lists():
    print("\nLists")
    send("dora@one.test", ["team@one.test"])
    until("the list", lambda: len(log_of("team@one.test", direction="passed_on")) >= 3
          and all(row["state"] != "waiting" for row in log_of("team@one.test", direction="passed_on")))
    passed = {(row["to"], row["list"], row["state"]) for row in log_of("team@one.test", direction="passed_on")}
    check("the list shows to whom it passed a message on", passed, {(to, "team@one.test", "delivered") for to in (
        "ben@one.test", "carla@two.test", "ext@foreign.example")})
    sent = [(row["to"], row["state"]) for row in log_of("dora@one.test", direction="sent")]
    check("the sender sees the list and not who is behind it", sent, [("team@one.test", "to_list")])


def shared_and_second_names():
    print("\nShared mailboxes and second domains")
    one = sql("SELECT engine_id FROM mail.domains WHERE name = 'one.test'")
    other = call("x:Domain/set", {"create": {"new": {"name": "uno.test"}}})["created"]["new"]["id"]
    second = lambda name: {"0": {"name": name, "domainId": other, "enable": True}}
    ids = {name: sql(f"SELECT engine_id FROM mail.mailboxes WHERE local_part = '{name}'") for name in ("anna", "ben")}
    group = {"@type": "Group", "name": "support", "domainId": one, "aliases": second("support")}
    group = call("x:Account/set", {"create": {"new": group}})["created"]["new"]["id"]
    call("x:Account/set", {"update": {ids["ben"]: {f"memberGroupIds/{group}": True}}})
    call("x:Account/set", {"update": {ids["anna"]: {"aliases": second("anna")}}})
    team = sql("SELECT engine_id FROM mail.mail_forwarders WHERE local_part = 'team'")
    names = {str(i): {"name": "team", "domainId": at, "enable": False} for i, at in enumerate((one, other))}
    call("x:MailingList/set", {"update": {team: {"aliases": names}}})
    hidden = sql("SELECT 'resellermail-list-' || replace(hidden_name::text, '-', '') FROM mail.mail_forwarders WHERE local_part = 'team'")
    known_list("team@uno.test", f"{hidden}@one.test")
    sql(f"""INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status, engine_id, applied_revision,
                next_run_at, kind) SELECT uuidv7(), customer_id, id, 'support', 1000000000, 'active', '{group}', 1, 'infinity', 'shared'
                FROM mail.domains WHERE name = 'one.test';
        INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id)
            SELECT domain_id, customer_id, local_part, id FROM mail.mailboxes WHERE engine_id = '{group}';
        INSERT INTO mail.mailbox_members (mailbox_id, member_id, customer_id, domain_id)
            SELECT g.id, m.id, g.customer_id, g.domain_id FROM mail.mailboxes g JOIN mail.mailboxes m USING (domain_id)
            WHERE g.local_part = 'support' AND m.local_part = 'ben';
        INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, next_run_at,
                main_domain_id) SELECT uuidv7(), customer_id, 'uno.test', 'active', now(), mail_node_id, '{other}', true, 'infinity', id
                FROM mail.domains WHERE name = 'one.test'""")
    sql("SELECT mail.mirror_domain(id) FROM mail.domains WHERE name = 'uno.test'")
    check("the names of the second domain", sql("SELECT count(*) FROM mail.addresses WHERE mirrored"), "5")
    support, anna = (sql(f"SELECT id FROM mail.mailboxes WHERE local_part = '{name}'") for name in ("support", "anna"))
    names = ["support@one.test", "support@uno.test", "anna@uno.test", "team@uno.test"]
    for name in names:
        from_outside("client@foreign.example", [name])
    seen = lambda address, direction: {(row["mailbox"], row["to"], row["list"], row["state"])
                                       for row in log_of(address, direction=direction, other="client@foreign.example")}
    wanted = {(support, name, None, "delivered") for name in names[:2]}
    until("the shared mailbox", lambda: seen("support@one.test", "received") == wanted)
    check("mail to a shared mailbox is its own, by either name", seen("support@one.test", "received"), wanted)
    check("and by the second name the same is found", seen("support@uno.test", "received"), wanted)
    until("the second name of a person", lambda: seen("anna@one.test", "received") == {(anna, "anna@uno.test", None, "delivered")})
    check("the second name of a person", seen("anna@one.test", "received"), {(anna, "anna@uno.test", None, "delivered")})
    passed = lambda: {(row["to"], row["state"]) for row in log_of("team@uno.test", direction="passed_on") if row["from"] == "client@foreign.example"}
    wanted = {(to, "delivered") for to in ("ben@one.test", "carla@two.test", "ext@foreign.example")}
    until("the second name of a list", lambda: passed() == wanted)
    check("the second name of a list", passed(), wanted)
    with smtplib.SMTP_SSL(MAIL, 465, context=TLS) as server:
        server.login("ben@one.test", PASSWORD)
        server.sendmail("support@one.test", ["fine@foreign.example"], message("support@one.test", ["fine@foreign.example"]))
    mine = lambda address: [(row["mailbox"], row["from"], row["to"], row["state"]) for row in log_of(address, direction="sent", other="fine@foreign")
                            if row["from"] == "support@one.test"]
    wanted = [(support, "support@one.test", "fine@foreign.example", "delivered")]
    until("what a member writes", lambda: mine("support@one.test") == wanted)
    check("what a member writes as the shared mailbox stands there", mine("support@one.test"), wanted)
    check("and not with the member", mine("ben@one.test"), [])


def refused_by_rules():
    """What the provisioning worker writes for a company, here by hand."""
    print("\nRefused by a rule of the company")
    number = 0
    for letter in next(one["id"] for one in call("x:Account/get", {"ids": None})["list"] if one.get("emailAddress") == "ben@one.test"):
        number = number * 32 + "abcdefghijklmnopqrstuvwxyz792013".index(letter)
    rules = {"company": "|one.test|", "blocked": "|spam@foreign.example|"}

    def write(wanted):
        known = call("x:MemoryLookupKeyValue/get", {"ids": None, "properties": ["id", "key", "namespace"]})["list"]
        call("x:MemoryLookupKeyValue/set", {"destroy": [one["id"] for one in known if one["key"] == "one.test" and one["namespace"] in (*rules, "inside")]})
        call("x:MemoryLookupKeyValue/set", {"create": {name: {"namespace": name, "key": "one.test", "value": value, "isGlobPattern": False}
                                                       for name, value in wanted.items()}})
        call("x:Action/set", {"create": {"new": {"@type": "ReloadLookupStores"}}})

    def refuses(send):
        try:
            send()
        except (smtplib.SMTPDataError, smtplib.SMTPRecipientsRefused):
            return True
        return False

    def reasons(address, **query):
        return {(row["from"], row["to"], row["state"], row["reason"]) for row in log_of(address, **query)
                if (row["reason"] or "").startswith("rule_")}

    write(rules)
    check("a blocked sender is refused", refuses(lambda: from_outside("spam@foreign.example", ["ben@one.test"])))
    write({"company": "|one.test|", "inside": f"|{number}|ben@one.test|"})
    check("a mailbox for the inside refuses strangers", refuses(lambda: from_outside("friend@foreign.example", ["ben@one.test"])))
    check("and writes to none", refuses(lambda: send("ben@one.test", ["fine@foreign.example"])))
    write({})
    until("all three are in the log", lambda: len(reasons("ben@one.test")) == 3, 30)
    check("people read why", reasons("ben@one.test"), {
        ("spam@foreign.example", "ben@one.test", "refused", "rule_blocked_sender"),
        ("friend@foreign.example", "ben@one.test", "refused", "rule_inside_only"),
        ("ben@one.test", "fine@foreign.example", "refused", "rule_inside_only")})


def visitors():
    print("\nVisitors of the webmail")
    people = [("ben@one.test", PASSWORD, "203.0.113.20"), ("carla@two.test", PASSWORD, "6.6.6.6, 198.51.100.30"),
              ("emil@three.test", PASSWORD, "2001:db8::31"), ("anna@one.test", "wrong", "203.0.113.21")]
    check("three people sign in over one connection, one has a wrong password", visit(people), [200, 200, 200, 401])
    until("their sign-ins", lambda: ("webmail", "wrong_password", "203.0.113.21") in sign_ins("anna@one.test"))
    webmail = lambda address: {key[1:] for key in sign_ins(address) if key[0] == "webmail"}
    check("each has the own address", webmail("ben@one.test"), {("ok", "203.0.113.20")})
    check("what a visitor claims does not count", webmail("carla@two.test"), {("ok", "198.51.100.30")})
    check("also with IPv6", webmail("emil@three.test"), {("ok", "2001:db8::31")})

    # Nobody but the gateway may say who a visitor is.
    raw = b"PROXY TCP4 203.0.113.99 10.0.0.1 1 1\r\nGET /jmap/session HTTP/1.1\r\nHost: x\r\nAuthorization: " + \
        basic("dora@one.test").encode() + b"\r\nConnection: close\r\n\r\n"
    with socket.create_connection((MAIL, 8081), timeout=10) as line:
        line.sendall(raw)
        check("somebody else's word about an address is no request", line.recv(20).startswith(b"HTTP/1.1 200"), False)

    print("\nTwo steps")
    # As our page "Security of my mailbox" leaves it. That page is not part of this test.
    url = f"otpauth://totp/Mail:dora@one.test?secret={TOTP}&issuer=Mail&algorithm=SHA1&digits=6&period=30"
    dora = sql("SELECT engine_id FROM mail.mailboxes WHERE local_part = 'dora'")
    found = call("x:Account/get", {"ids": [dora]})["list"][0]["credentials"]
    slot = next(slot for slot, one in found.items() if one["@type"] == "Password")
    call("x:Account/set", {"update": {dora: {f"credentials/{slot}/otpUrl": url}}})
    check("without the code", two_steps("dora@one.test", "203.0.113.41"), (401, {"error": "totp_required"}))
    # The same code is not accepted twice.
    time.sleep(31 - time.time() % 30)
    status, tokens = two_steps("dora@one.test", "203.0.113.41", totp())
    check("with the code", (status, "access_token" in tokens), (200, True))
    connection = http.client.HTTPConnection(GATEWAY, 8080, timeout=20)
    connection.request("GET", "/jmap/session", headers={"Authorization": f"Bearer {tokens.get('access_token')}", "X-Forwarded-For": "203.0.113.41"})
    check("and then with the token", connection.getresponse().status, 200)
    until("the sign-in", lambda: ("webmail", "ok", "203.0.113.41") in sign_ins("dora@one.test"))
    try:
        imaplib.IMAP4_SSL(MAIL, 993, ssl_context=TLS).login("dora@one.test", PASSWORD)
    except imaplib.IMAP4.error:
        pass
    until("a mail program without an app password", lambda: any(key[:2] == ("imap", "code_missing") for key in sign_ins("dora@one.test")))
    print("     ", sign_ins("dora@one.test"))


def bans():
    print("\nA visitor who guesses")
    line = http.client.HTTPConnection(GATEWAY, 8080, timeout=30)
    said = []
    for n in range(108):
        try:
            said += visit([("ben@one.test", f"wrong{n}", "192.0.2.1, 203.0.113.66")], line)
        except (http.client.HTTPException, OSError) as error:
            said.append(type(error).__name__)
            line = http.client.HTTPConnection(GATEWAY, 8080, timeout=30)
    check("is only refused at first", said[:90], [401] * 90)
    new = lambda address: visit([("carla@two.test", PASSWORD, address)])[0]
    banned = until("the ban", lambda: (status := new("203.0.113.66")) != 200 and status)
    print("      a banned visitor gets", banned)
    check("the one who claimed his address does not matter", new("192.0.2.1"), 200)
    check("everybody else goes on", (new("203.0.113.67"), new("2001:db8::32")), (200, 200))
    check("over the same connection of the proxy as well",
          visit([("carla@two.test", PASSWORD, "203.0.113.68"), ("carla@two.test", PASSWORD, "203.0.113.66"),
                 ("carla@two.test", PASSWORD, "203.0.113.69")]), [200, banned, 200])
    blocked = {row["address"] for row in call("x:BlockedIp/get", {"ids": None})["list"]}
    check("one address is banned", blocked, {"203.0.113.66"})

    # A whole /64 is one visitor: it belongs to one home or one server. Emil's mailbox gets few of
    # the guesses: after a hundred at one mailbox each further address is banned by itself.
    said, line = [], http.client.HTTPConnection(GATEWAY, 8080, timeout=30)
    for n in range(108):
        guess = ("emil@three.test" if n < 9 else f"guess{n}@three.test", "wrong", f"2001:db8:0:66::{n % 9 + 1:x}")
        try:
            said += visit([guess], line)
        except (http.client.HTTPException, OSError) as error:
            said.append(type(error).__name__)
            line = http.client.HTTPConnection(GATEWAY, 8080, timeout=30)
    check("one with IPv6 is only refused at first, whatever address he takes", said[:90], [401] * 90)
    until("the ban", lambda: new("2001:db8:0:66::1") != 200)
    check("it covers all of his /64", new("2001:db8:0:66:ffff::7") != 200)
    check("and nobody else, not even next to it", [new(address) for address in ("2001:db8:0:67::1", "2001:db8:0:65::1", "203.0.113.67")], [200] * 3)
    until("his sign-ins with their addresses", lambda: ("webmail", "wrong_password", "2001:db8:0:66::9") in sign_ins("emil@three.test"))
    print("      banned:", [row["address"] for row in call("x:BlockedIp/get", {"ids": None})["list"]])

    # Through the page with two steps: Bulwark passes the address of the visitor on.
    answers = [two_steps("emil@three.test", "203.0.113.77", password=f"wrong{n}")[0] for n in range(30)]
    print("      thirty wrong passwords at the webmail:", {status: answers.count(status) for status in answers})
    check("the webmail slows down who guesses there", 429 in answers)
    check("and nobody else", two_steps("dora@one.test", "203.0.113.78"), (401, {"error": "totp_required"}))
    blocked = {row["address"] for row in call("x:BlockedIp/get", {"ids": None})["list"]}
    check("neither the webmail nor its gateway is ever banned", blocked & {GATEWAY, WEBMAIL}, set())


def protection():
    print("\nThe detection of stolen mailboxes")
    networks = until("the network of a visitor", lambda: sql(
        "SELECT network FROM abuse.sign_in_networks n JOIN mail.mailboxes m ON m.id = n.mailbox_id WHERE m.local_part = 'carla' ORDER BY 1"))
    check("sees where visitors of the webmail are", "198.51.100.0/24" in (networks or "").split("\n"))
    # Emil and Carla used only the webmail. The others also sent from this machine.
    check("and never our own gateway", sql("SELECT count(*) FROM abuse.sign_in_networks n JOIN mail.mailboxes m ON m.id = n.mailbox_id "
                                           f"WHERE network >>= '{GATEWAY}' AND local_part IN ('carla', 'emil')"), "0")


def away():
    print("\nThe monitoring worker is away")
    worker = programs["resellermail-monitoring-worker"]
    worker.send_signal(signal.SIGKILL)
    worker.wait()
    for n in range(5):
        send("ben@one.test", [f"fine{n}@foreign.example", "emil@three.test"])
    time.sleep(3)
    start("resellermail-monitoring-worker", 8001, 9001)
    done = until("what happened meanwhile", lambda: len(rows := log_of("ben@one.test", direction="sent")) == 10
                 and all(row["state"] == "delivered" for row in rows), 60)
    check("nothing of that time is missing", done, True)
    twice = sql("SELECT count(*) - count(DISTINCT (customer_id, holder_id, id)) FROM trace.deliveries")
    check("and nothing is there twice", twice, "0")


def restart():
    print("\nThe mail server starts again while the worker is away")
    before = sql("SELECT count(*) FROM trace.gaps")
    worker = programs["resellermail-monitoring-worker"]
    worker.send_signal(signal.SIGKILL)
    worker.wait()
    send("ben@one.test", ["emil@three.test"])
    docker("restart", f"{P}mail")
    server_ready()
    start("resellermail-monitoring-worker", 8001, 9001)
    until("a gap", lambda: int(sql("SELECT count(*) FROM trace.gaps")) == int(before) + 1, 60)
    print("     ", sql("SELECT from_at, to_at FROM trace.gaps ORDER BY to_at DESC LIMIT 1"))


def cancelled():
    print("\nMail that we take out of the queue")
    provide("MtaDeliverySchedule", "remote", {"retry": {"@type": "Custom", "intervals": {"0": {"duration": 3_600_000}}},
                                              "expiry": {"@type": "Ttl", "expire": 7_200_000}})
    time.sleep(2)
    state = lambda address: [(row["state"], row["reason"]) for row in log_of(address, direction="sent", other="never")]
    send("ben@one.test", ["never@foreign.example"])
    until("it is delayed", lambda: state("ben@one.test") == [("delayed", "try_later")])
    node = sql("SELECT id FROM infrastructure.mail_nodes")
    waiting = ask("GET", f"/mail-nodes/{node}/queue?address=never@foreign.example", token=token)["messages"]
    check("the platform sees it", len(waiting), 1)
    ask("DELETE", f"/mail-nodes/{node}/queue/{waiting[0]['id']}", token=token)
    check("and takes it out", state("ben@one.test"), [("cancelled", None)])

    # The provisioning worker does it for a mailbox that is stopped.
    # It touches only domains that carry the mark of the platform.
    for line in sql("SELECT engine_id, id FROM mail.domains").split("\n"):
        at, ours = line.split("|")
        call("x:Domain/set", {"update": {at: {"description": f"resellermail:{ours}"}}})
    send("ben@one.test", ["never@foreign.example", "carla@two.test"])
    until("the next is delayed", lambda: ("delayed", "try_later") in state("ben@one.test"))
    mailbox = sql("SELECT id FROM mail.mailboxes WHERE local_part = 'ben'")
    ask("POST", f"/mailboxes/{mailbox}/sending-block", {"reason": "A trial of the mail log"}, token)
    start("resellermail-provisioning-worker", 8002, 9002)
    until("its mail is cancelled", lambda: ("cancelled", "sending_stopped") in state("ben@one.test"))
    worker = programs.pop("resellermail-provisioning-worker")
    worker.terminate()
    worker.wait()
    left = ask("GET", f"/mail-nodes/{node}/queue?address=never@foreign.example", token=token)["messages"]
    check("and the queue has none of it", left, [])
    arrived = [row["state"] for row in log_of("carla@two.test", direction="received", other="ben@") if row["changed_at"] > waiting[0]["created_at"]]
    check("what had arrived before stays that way", arrived, ["delivered"])


def private():
    print("\nWhat must not be there")
    text = docker("exec", f"{P}pg", "pg_dump", "-h", "127.0.0.1", "-U", "postgres", "--schema=trace", "--schema=audit", "--data-only",
                  "resellermail_platform")
    check("no subject and no content in the database", [word for word in ("PRIVATE-SUBJECT", "PRIVATE-TEXT", PASSWORD) if word in text], [])
    said = "".join(open(file).read() for file in glob.glob(f"{folder}/*.log")) + docker("logs", f"{P}gateway")
    check("nobody's address or password in the logs of our programs",
          [word for word in (PASSWORD, SECRET, "anna@one.test", "gone@foreign.example", "evil.example") if word in said], [])


if __name__ == "__main__":
    if sys.argv[1:] == ["down"]:
        down()
        sys.exit()
    began = time.monotonic()
    subprocess.run(["cargo", "build", "-q", "-p", "resellermail-api", "-p", "resellermail-monitoring-worker", "-p", "resellermail-provisioning-worker"], check=True,
                   env={**os.environ, "SQLX_OFFLINE": "true"})
    TARGET = os.path.abspath(TARGET)
    folder = tempfile.mkdtemp(prefix="mail-log-")
    os.chmod(folder, 0o755)
    key = subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-outform", "DER"], check=True, capture_output=True).stdout
    SIGNING = base64.b64encode(key).decode()
    try:
        up()
        threading.Thread(target=Threads((HOST, 2525), Foreign).serve_forever, daemon=True).start()
        token = administrator()
        make_people()
        chosen = os.environ.get("ONLY", "").split(",")
        for part in (ways_of_a_message, forged_and_unknown, lists, shared_and_second_names, visitors, protection, away, restart, refused_by_rules, cancelled, bans, private):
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
