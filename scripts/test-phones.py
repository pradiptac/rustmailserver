#!/usr/bin/env python3
"""Phones from end to end: mail, calendar and contacts by CalDAV, CardDAV and ActiveSync, through
Traefik and the gateway, with two mail servers and our own programs.

    python3 scripts/test-phones.py          starts all, tests, removes all
    KEEP=yes python3 scripts/test-phones.py they stay, for a look; `down` removes them

The programs of a phone and of a calendar are small ones, written here: they are not real phones.
Containers of its own, named after PHONES_PREFIX (phones-), in the network PHONES_SUBNET (10.218.0).
Our programs are built here and run on this machine. Needs Linux: containers reach them at the
gateway of their network."""

import base64, datetime, hashlib, hmac, http.client, json, os, re, secrets, smtplib, socket, ssl, struct, subprocess, sys
import tempfile, threading, time, urllib.error, urllib.parse, urllib.request, uuid

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
os.chdir(ROOT)
P, NET = os.environ.get("PHONES_PREFIX", "phones-"), os.environ.get("PHONES_SUBNET", "10.218.0")
HOST, GATEWAY, TRAEFIK = (f"{NET}.{last}" for last in (1, 253, 22))
MAIL = {"node01": f"{NET}.11", "node02": f"{NET}.12"}
API, WORKER, USAGE, MOVER = "resellermail-api", "resellermail-provisioning-worker", "resellermail-usage-worker", "resellermail-move-worker"
PASSWORD, ANOTHER = "orbit-lantern-violet-42", "harbor-copper-meadow-19"
ADMIN = secrets.token_hex(16)
TARGET = os.path.abspath(os.environ.get("CARGO_TARGET_DIR", "target"))
WEBMAIL, PHONES = "webmail.brands.test", "phones.brands.test"
ACTIVE_SYNC = "/Microsoft-Server-ActiveSync"
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE
DIRECT = urllib.request.build_opener(urllib.request.ProxyHandler({}))
failed, programs, keys = [], {}, {}


def check(what, value, wanted=True):
    good = value == wanted
    print(f"{'ok   ' if good else 'FAIL '} {what}" + ("" if good else f": {value!r:.700} instead of {wanted!r:.700}"), flush=True)
    if not good:
        failed.append(what)
    return good


def until(what, look, seconds=40):
    end = time.monotonic() + seconds
    while not (value := look()):
        if time.monotonic() > end:
            check(what, "nothing", f"something within {seconds} s")
            return None
        time.sleep(0.3)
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
        "RM__PORTALS__CUSTOMER_URL": "http://localhost:3002", "RM__PORTALS__BRAND_URL": "http://{brand}.brands.test",
        "RM__PORTALS__WEBMAIL_URL": f"http://{WEBMAIL}", "RM__PORTALS__BRAND_WEBMAIL_URL": "http://{brand}-mail.brands.test",
        "RM__PHONES__ACTIVE_SYNC": "on",
        "PATH": os.environ["PATH"], "HOME": "/nonexistent",
    }
    for node in MAIL:
        way = f"RM__MAIL_NODES__{node.upper()}"
        ours |= {f"{way}__BASE_URL": f"http://{MAIL[node]}:8080", f"{way}__HOSTNAME": f"{node}.platform.test",
                 f"{way}__API_KEY": keys.get(f"{node} {'QUEUE_KEY' if name == API else 'API_KEY'}", "none")}
    if name in (API, WORKER):
        ours["RM__MAILBOXES__ENCRYPTION_KEYS"] = f"m:{base64.b64encode(bytes([2] * 32)).decode()}"
    if name in (API, WORKER, MOVER) and args != ("migrate",):
        ours["RM__MAIL_NAMES__ZONE"] = "names.test"
    if name in (API, MOVER):
        ours["RM__EMAILS__ENCRYPTION_KEYS"] = f"a:{base64.b64encode(bytes(32)).decode()}"
    if args == ("migrate",):
        ours["RM__DATABASE__MIGRATION_URL"] = f"postgres://platform_owner:test@{NET}.31/resellermail_platform"
        del ours["RM__MAILBOXES__ENCRYPTION_KEYS"]
    elif name == API:
        ours |= {"RM__AUTH__ENCRYPTION_KEYS": f"b:{base64.b64encode(bytes([1] * 32)).decode()}", "RM__AUTH__SIGNING_KEY": SIGNING}
    if name in (WORKER, MOVER):
        kind = "RM__ABSENCE_NODES" if name == WORKER else "RM__MOVE_NODES"
        ours |= {key: value for key, value in keys.items() if key.startswith(kind)}
    if name in (USAGE, MOVER):
        ours = {key: value for key, value in ours.items() if not key.startswith("RM__MAIL_NODES")}
    if name == MOVER:
        ours |= {f"RM__MOVE_NODES__{node.upper()}__BASE_URL": f"http://{MAIL[node]}:8080" for node in MAIL}
    if name == USAGE:
        ours |= {"RM__WEBMAIL__SERVER_URL": "http://webmail:3000", "RM__WEBMAIL__MAIL_URL": "http://webmail-gateway:8080",
                 **{f"RM__WEBMAIL__{part.upper()}_DIR": f"{folder}/{part}" for part in ("config", "proxy", "domains")}}
    return [f"{TARGET}/debug/{name}"], ours


def run(name, *args):
    command, ours = program(name, 8000, 9000, *args)
    done = subprocess.run([*command, *args], env=ours, capture_output=True, text=True, cwd=folder)
    if done.returncode:
        sys.exit(f"{name} {' '.join(args)}: {done.stdout[-2000:]}{done.stderr[-2000:]}")
    return done.stdout


def start(name, bind, *args):
    command, ours = program(name, bind, bind + 1000)
    log = open(f"{folder}/{name}.log", "a")
    programs[name] = subprocess.Popen([*command, *args], env=ours, stdout=log, stderr=log, cwd=folder)
    pages = [f"http://{HOST}:{port}/health/{kind}" for port in (bind, bind + 1000) for kind in ("ready", "live")]
    if not until(name, lambda: any(open_page(page) for page in pages), 30):
        sys.exit(open(f"{folder}/{name}.log").read()[-3000:])


def open_page(url):
    try:
        with DIRECT.open(url, timeout=2) as reply:
            return reply.status == 200
    except OSError:
        return False


def server_ready(node):
    until(f"the mail server {node}", lambda: open_page(f"http://{MAIL[node]}:8080/healthz/live"), 90) or \
        sys.exit(docker("logs", "--tail", "20", f"{P}{node}"))


def bootstrap(node, *command):
    done = subprocess.run(["python3", "scripts/stalwart_bootstrap.py", *command], capture_output=True, text=True, env={
        **os.environ, "STALWART_RECOVERY_PASSWORD": ADMIN, "STALWART_NODE": node, "STALWART_HOSTNAME": f"{node}.platform.test",
        "STALWART_URL": f"http://{MAIL[node]}:8080"})
    if done.returncode:
        sys.exit(f"{node}, {command}: {done.stdout[-1500:]}{done.stderr[-1500:]}")
    return done.stdout


def call(node, method, arguments):
    """As the administrator of a mail server."""
    body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"], "methodCalls": [[method, arguments, "0"]]}
    status, _, text = request(f"http://{MAIL[node]}:8080", "POST", "/jmap/", ("recovery", ADMIN), json.dumps(body), {"Content-Type": "application/json"})
    assert status == 200, text[:500]
    return json.loads(text)["methodResponses"][0][1]


def server_does(address, password, method, arguments, node="node01"):
    """Whether it did it, or at least would for other values. At the mail server itself: the
    gateway lets no app password come so far, and its rights have to be right without that."""
    said = webmail_says(address, password, method, arguments, whole=True, server=node)
    refused = [one["type"] for part in ("notCreated", "notUpdated", "notDestroyed") for one in (said[1].get(part) or {}).values()]
    return said[0] == method and not (refused and set(refused) == {"forbidden"})


def make_id(address):
    local, domain = address.split("@")
    return sql(f"SELECT m.id FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id WHERE m.local_part = '{local}' AND d.name = '{domain}'")


def webmail_says(address, password, method, arguments, whole=False, server=None):
    """What the interface of the webmail answers: the name of the method, or an error."""
    account = next(one["id"] for one in call(server or "node01", "x:Account/get", {"ids": None})["list"] if one.get("emailAddress") == address)
    body = {"using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", "urn:ietf:params:jmap:submission",
                      "urn:ietf:params:jmap:vacationresponse", "urn:ietf:params:jmap:sieve", "urn:ietf:params:jmap:calendars",
                      "urn:ietf:params:jmap:contacts", "urn:ietf:params:jmap:filenode", "urn:ietf:params:jmap:principals", "urn:stalwart:jmap"],
            "methodCalls": [[method, {"accountId": account, **arguments}, "0"]]}
    sent = ("POST", "/jmap/", (address, password), json.dumps(body))
    headers = {"Content-Type": "application/json"}
    status, _, text = request(f"http://{MAIL[server]}:8080", *sent, headers) if server else visit(WEBMAIL, *sent, headers=headers)
    if status != 200:
        return (str(status), {}) if whole else str(status)
    said = json.loads(text)["methodResponses"][0]
    return said if whole else said[0]


def mail_server(node, small):
    sql(f"CREATE ROLE stalwart_{node} LOGIN PASSWORD 'test'")
    sql(f"CREATE DATABASE stalwart_mail_{node} OWNER stalwart_{node}")
    docker("run", "-d", "--name", f"{P}{node}", *small, "--init", "--hostname", f"{node}.platform.test", "--ip", MAIL[node],
           "--network-alias", node, "-e", "STALWART_DB_PASSWORD=test", "-e", f"STALWART_RECOVERY_ADMIN=recovery:{ADMIN}",
           "resellermail/stalwart:1.3.2-agpl")
    server_ready(node)
    bootstrap(node, "init")
    docker("restart", f"{P}{node}")
    server_ready(node)
    other = next(name for name in MAIL if name != node)
    # As scripts/add-node.sh does. Nothing leaves this machine: nobody listens at the relay.
    for command in (["limits"], ["sending"], ["bans", HOST], ["webmail"], ["visitors", GATEWAY], ["phones", "on", GATEWAY],
                    ["own-domain"], ["relay", f"{HOST}:2525"], ["peers", f"{other}={MAIL[other]}={MAIL[other]}"]):
        bootstrap(node, *command)
    made = bootstrap(node, "create-keys") + bootstrap(node, "create-absence-keys", HOST) + bootstrap(node, "create-move-keys", HOST)
    made += bootstrap(node, "create-import-keys", HOST)
    for line in made.split():
        name, equals, key = line.partition("=")
        if equals:
            keys[name if name.startswith("RM__") else f"{node} " + re.sub("^STALWART_(NODE.._)?", "", name)] = key
    docker("restart", f"{P}{node}")
    server_ready(node)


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
    for node in MAIL:
        mail_server(node, small)
    run(API, "migrate")
    for part in ("config", "proxy", "domains"):
        os.mkdir(f"{folder}/{part}")
    os.chmod(folder, 0o755)
    start(API, 8000)
    start(USAGE, 8003)
    until("the lists of the gateway", lambda: os.path.exists(f"{folder}/domains/phones") and os.listdir(f"{folder}/proxy"))
    subprocess.run(["chmod", "-R", "a+rX", folder], check=True)
    docker("run", "-d", "--name", f"{P}gateway", *small, "--ip", GATEWAY, "--network-alias", "webmail-gateway",
           "-e", "NODE01=node01", "-e", "NODE02=node02", "-e", f"GATEWAY={GATEWAY}", "--read-only", "--cap-drop", "ALL",
           "-v", f"{os.getcwd()}/infrastructure/webmail/gateway:/usr/local/etc/haproxy:ro", "-v", f"{folder}/domains:/domains:ro",
           os.environ.get("IMAGE_HAPROXY", "haproxy:3.2"))
    docker("run", "-d", "--name", f"{P}traefik", *small, "--ip", TRAEFIK, "-v", f"{folder}/proxy:/etc/traefik/dynamic:ro",
           os.environ.get("IMAGE_TRAEFIK", "traefik:v3.6"), "--providers.file.directory=/etc/traefik/dynamic",
           "--entryPoints.web.address=:8080", "--entryPoints.web.transport.respondingTimeouts.readTimeout=15m",
           "--global.checkNewVersion=false", "--global.sendAnonymousUsage=false")


# ------------------------------------------------------------------ people and their data

def request(at, method, path, who=None, body=None, headers=None, timeout=60):
    """Status, headers and text. `who` is an address with a password, or a key."""
    url = urllib.parse.urlsplit(at)
    connection = http.client.HTTPConnection(url.hostname, url.port, timeout=timeout)
    headers = dict(headers or {})
    if who:
        word = f"Bearer {who}" if isinstance(who, str) else "Basic " + base64.b64encode(":".join(who).encode()).decode()
        headers["Authorization"] = word
    connection.request(method, path, body.encode() if isinstance(body, str) else body, headers)
    reply = connection.getresponse()
    text = reply.read()
    connection.close()
    return reply.status, {name.lower(): value for name, value in reply.getheaders()}, text


def visit(host, *args, headers=None, **more):
    """From the internet: through Traefik, which knows the host names."""
    return request(f"http://{TRAEFIK}:8080", *args, headers={"Host": host, **(headers or {})}, **more)


def totp(secret):
    digest = hmac.new(base64.b32decode(secret), struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
    at = digest[19] & 15
    return f"{(struct.unpack('>I', digest[at:at + 4])[0] & 0x7fffffff) % 1000000:06}"


def ask(method, path, body=None, token=None, status=None, cookie=None, again=True):
    # We look far more often than a person may.
    with socket.create_connection((f"{NET}.32", 6379), timeout=5) as redis:
        redis.sendall(b"FLUSHALL\r\n")
        redis.recv(10)
    headers = {"content-type": "application/json"} | ({"cookie": cookie} if cookie else {})
    got, more, text = request(f"http://{HOST}:8000", method, f"/api/v1{path}", token, body and json.dumps(body), headers)
    if got == status:
        return json.loads(text)["error"]
    if again and got == 403 and json.loads(text)["error"]["code"] == "CONFIRMATION_NEEDED":
        # As if everybody had just entered the own password again: that has tests of its own.
        sql("UPDATE identity.user_sessions SET confirmed_at = now() WHERE revoked_at IS NULL")
        return ask(method, path, body, token, status, cookie, again=False)
    if got >= 300:
        sys.exit(f"{method} {path}: {got} {text[:500]}")
    data = json.loads(text)["data"] if text else None
    return (data, more) if cookie == "" else data


def administrator():
    global secret_of_admin
    email = "phones@platform.test"
    link = run(API, "create-admin", email)
    ask("POST", "/auth/invitation/accept", {"token": re.search(r"#token=(\S+)", link)[1], "password": PASSWORD})
    token = ask("POST", "/auth/login", {"email": email, "password": PASSWORD})["access_token"]
    code = run(API, "mfa-setup-code", email).strip().split("\n")[-1]
    secret_of_admin = ask("POST", "/me/mfa/setup", {"email_code": code}, token)["secret"].replace(" ", "")
    return ask("POST", "/me/mfa/confirm", {"code": totp(secret_of_admin)}, token)["sign_in"]["access_token"]


def make_domain(name):
    """The proof of ownership and the DNS are not what this is about."""
    for node in MAIL:
        sql(f"INSERT INTO infrastructure.mail_nodes (id, name, hostname, status) VALUES (uuidv7(), '{node}', '{node}.platform.test', 'active') "
            "ON CONFLICT (name) DO UPDATE SET hostname = excluded.hostname, status = excluded.status")
    customer = sql(f"INSERT INTO customer.customers (id, name, billing_exempt) VALUES (uuidv7(), '{name}', true) RETURNING id").split("\n")[0]
    ours = str(uuid.uuid4())
    at = call("node01", "x:Domain/set", {"create": {"new": {"name": name, "description": f"resellermail:{ours}"}}})["created"]["new"]["id"]
    sql(f"""INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, next_run_at, sending_since)
        SELECT '{ours}', '{customer}', '{name}', 'active', now(), id, '{at}', true, 'infinity', now()
        FROM infrastructure.mail_nodes WHERE name = 'node01'""")
    return ours, customer


def settled(id):
    look = lambda: not (found := ask("GET", f"/mailboxes/{id}", token=token))["pending"] and found
    return until("the mail server has it", look, 60)


def make_mailbox(address, **more):
    body = {"address": address, "password": PASSWORD, "quota_bytes": 200 << 20, **more}
    id = ask("POST", "/mailboxes", {key: value for key, value in body.items() if value is not None}, token)["id"]
    settled(id)
    return id


def change(id, **body):
    ask("PATCH", f"/mailboxes/{id}", body, token)
    settled(id)


def rule(customer, name, **rules):
    """Needs the password of the administrator and a code that was not used before."""
    path = f"/customers/{customer}/sign-in-rules/{name}"
    for _ in range(4):
        said = ask("PUT", path, {**rules, "confirm": {"password": PASSWORD, "code": totp(secret_of_admin)}}, token, status=403)
        if not said or "code" not in said:
            return
        time.sleep(31 - time.time() % 30)
    sys.exit(f"{path}: {said}")


def company(customer, on):
    rule(customer, "phones", active_sync=on)


def letter(sender, to, subject, password=PASSWORD, node="node01"):
    with smtplib.SMTP_SSL(MAIL[node], 465, context=TLS, timeout=15) as server:
        server.login(sender, password)
        server.sendmail(sender, [to], f"From: {sender}\r\nTo: {to}\r\nSubject: {subject}\r\n\r\nHello\r\n")


# ------------------------------------------------------------------ a phone

# Names and numbers of the public documents MS-ASWBXML, as far as they are used here.
PAGES = {
    0: ("AirSync", "Sync=05 Responses=06 Add=07 Change=08 Delete=09 SyncKey=0b ClientId=0c ServerId=0d Status=0e Collection=0f "
        "CollectionId=12 GetChanges=13 MoreAvailable=14 WindowSize=15 Commands=16 Options=17 FilterType=18 Collections=1c ApplicationData=1d"),
    1: ("Contacts", "Email1Address=1b FileAs=1e FirstName=1f LastName=29"),
    2: ("Email", "Subject=14 To=16 From=18"),
    4: ("Calendar", "AllDayEvent=06 BusyStatus=0d EndTime=12 Subject=26 StartTime=27 UID=28"),
    7: ("Folders", "DisplayName=07 ServerId=08 ParentId=09 Type=0a Status=0c Changes=0e Add=0f SyncKey=12 FolderSync=16 Count=17"),
    13: ("Ping", "Ping=05 Status=07 HeartbeatInterval=08 Folders=09 Folder=0a Id=0b Class=0c"),
    14: ("Provision", "Provision=05 Policies=06 Policy=07 PolicyType=08 PolicyKey=09 Status=0b"),
    17: ("Body", "BodyPreference=05 Type=06 TruncationSize=07 Body=0a Data=0b"),
    18: ("Settings", "Settings=05 Status=06 Set=08 Oof=09 OofState=0a"),
    21: ("Compose", "SendMail=05 SaveInSentItems=08 Mime=10 ClientId=11 Status=12"),
}
CODES = {f"{page}:{name}": (number, int(code, 16)) for number, (page, names) in PAGES.items() for name, code in (one.split("=") for one in names.split())}
NAMES = {place: name.split(":")[1] for name, place in CODES.items()}


def packed(tree):
    """A tree is (name, text, bytes, list of trees or None)."""
    out, page = bytearray(b"\x03\x01\x6a\x00"), 0

    def write(node):
        nonlocal page
        (name, value), (at, code) = node, CODES[node[0]]
        if at != page:
            out.extend((0, at))
            page = at
        if value is None:
            return out.append(code)
        out.append(code | 0x40)
        if isinstance(value, list):
            for one in value:
                write(one)
        elif isinstance(value, bytes):
            size, left = [len(value) & 127], len(value) >> 7
            while left:
                size.insert(0, 128 | left & 127)
                left >>= 7
            out.extend(bytes([0xC3, *size]) + value)
        else:
            out.extend(b"\x03" + str(value).encode() + b"\0")
        out.append(1)

    write(tree)
    return bytes(out)


def unpacked(data):
    """The same as a list of (path, text)."""
    found, path, page, at = [], [], 0, 4
    while at < len(data):
        code, at = data[at], at + 1
        if code == 0:
            page, at = data[at], at + 1
        elif code == 1:
            path.pop()
        elif code == 3:
            end = data.index(0, at)
            found.append((tuple(path), data[at:end].decode()))
            at = end + 1
        elif code == 0xC3:
            size = 0
            while True:
                size, more, at = size << 7 | data[at] & 127, data[at] & 128, at + 1
                if not more:
                    break
            found.append((tuple(path), data[at:at + size].decode(errors="replace")))
            at += size
        else:
            name = NAMES.get((page, code & 63), f"{page}.{code & 63:02x}")
            found.append((tuple(path + [name]), None))
            if code & 64:
                path.append(name)
    return found


class Phone:
    """What an iPhone or an Android phone sends, much shorter."""

    def __init__(self, address, password=PASSWORD, device=None, kind="iPhone"):
        self.who, self.device, self.kind, self.policy, self.keys, self.places = (address, password), device or "T" + secrets.token_hex(7).upper(), kind, "0", {}, {}

    def raw(self, command, tree=None, timeout=60, method="POST", way=visit, path=ACTIVE_SYNC, who=None):
        query = urllib.parse.urlencode({"Cmd": command, "User": self.who[0], "DeviceId": self.device, "DeviceType": self.kind})
        headers = {"MS-ASProtocolVersion": "16.1", "X-MS-PolicyKey": self.policy, "User-Agent": "Test/1", "Content-Type": "application/vnd.ms-sync.wbxml"}
        return way(PHONES, method, f"{path}?{query}", who or self.who, packed(tree) if tree else b"", headers=headers, timeout=timeout)

    def ask(self, command, tree, **more):
        status, _, text = self.raw(command, tree, **more)
        return unpacked(text) if status == 200 else status

    def status(self):
        """Whether it gets in, without anything else."""
        return self.raw("FolderSync", ("Folders:FolderSync", [("Folders:SyncKey", "0")]))[0]

    def begin(self):
        policy = lambda more: ("Provision:Provision", [("Provision:Policies", [("Provision:Policy", [("Provision:PolicyType", "MS-EAS-Provisioning-WBXML"), *more])])])
        for more in ([], [("Provision:Status", "1")]):
            if self.policy != "0":
                more = [("Provision:PolicyKey", self.policy), *more]
            self.policy = only(self.ask("Provision", policy(more)), "PolicyKey")
        rows = self.ask("FolderSync", ("Folders:FolderSync", [("Folders:SyncKey", "0")]))
        numbers, kinds = texts(rows, "ServerId"), texts(rows, "Type")
        self.places = {"2": "inbox", "5": "sent", "8": "calendar", "9": "contacts"}
        self.places = {self.places[kind]: number for number, kind in zip(numbers, kinds) if kind in self.places}
        for place in self.places:
            self.keys[place] = "0"
            self.sync(place)
        return self

    def sync(self, place, new=None):
        """What is new there. `new` goes from the phone to the server."""
        found = []
        while True:
            more = []
            if self.keys[place] != "0":
                more = [("AirSync:GetChanges", "1"), ("AirSync:WindowSize", "50"),
                        ("AirSync:Options", [("AirSync:FilterType", "0"), ("Body:BodyPreference", [("Body:Type", "1"), ("Body:TruncationSize", "500")])])]
            if new:
                more.append(("AirSync:Commands", [("AirSync:Add", [("AirSync:ClientId", secrets.token_hex(4)), ("AirSync:ApplicationData", new)])]))
            rows = self.ask("Sync", ("AirSync:Sync", [("AirSync:Collections", [("AirSync:Collection", [
                ("AirSync:SyncKey", self.keys[place]), ("AirSync:CollectionId", self.places[place]), *more])])]))
            if isinstance(rows, int):
                return rows
            first, self.keys[place], new = self.keys[place] == "0", only(rows, "SyncKey") or self.keys[place], None
            found += rows
            if not first and not any(path[-1] == "MoreAvailable" for path, _ in rows):
                return found

    def wait(self, seconds, places=("inbox",)):
        """Until something is new, or for so long. Gives the answer: 1 nothing, 2 something."""
        folders = [("Ping:Folder", [("Ping:Id", self.places[place]), ("Ping:Class", {"inbox": "Email", "calendar": "Calendar"}[place])]) for place in places]
        rows = self.ask("Ping", ("Ping:Ping", [("Ping:HeartbeatInterval", str(seconds)), ("Ping:Folders", folders)]), timeout=seconds + 60)
        return rows if isinstance(rows, int) else only(rows, "Status")

    def send(self, to, subject, sender=None):
        mime = f"From: {sender or self.who[0]}\r\nTo: {to}\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nFrom my phone\r\n"
        status, _, text = self.raw("SendMail", ("Compose:SendMail", [("Compose:ClientId", secrets.token_hex(6)), ("Compose:SaveInSentItems", None), ("Compose:Mime", mime.encode())]))
        return status if status != 200 else only(unpacked(text), "Status") if text else "sent"


def texts(rows, name):
    return [text for path, text in rows if path[-1] == name and text is not None] if isinstance(rows, list) else []


# The first question of every phone.
POLICY = ("Provision:Provision", [("Provision:Policies", [("Provision:Policy", [("Provision:PolicyType", "MS-EAS-Provisioning-WBXML")])])])


def ask_server(node, method, address, device=None):
    """The phones of a mailbox as the mail server has them, with the key of the platform."""
    at, key = f"http://{MAIL[node]}:8080", keys[f"{node} API_KEY"]
    status, _, text = request(at, "GET", f"{ACTIVE_SYNC}/devices?account={address}", key)
    if status != 200:
        sys.exit(f"phones of {address}: {status} {text[:200]}")
    phones = json.loads(text)
    if method == "GET":
        return [one["deviceId"] for one in phones]
    for one in phones:
        if one["deviceId"] == device:
            status, _, _ = request(at, "DELETE", f"{ACTIVE_SYNC}/devices/{one['id']}?account={address}", key)
            if status not in (200, 204):
                sys.exit(f"removal of a phone of {address}: {status}")


def only(rows, name):
    return next(iter(texts(rows, name)), None)


# ------------------------------------------------------------------ a program for calendars and contacts

def event(id, title):
    return ("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//test//EN\r\nBEGIN:VEVENT\r\n"
            f"UID:{id}\r\nDTSTAMP:20261229T000000Z\r\nDTSTART:20270105T100000Z\r\nDTEND:20270105T110000Z\r\nSUMMARY:{title}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")


def card(id, name):
    return f"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{id}\r\nN:{name};;;;\r\nFN:{name}\r\nEMAIL:one@example.org\r\nEND:VCARD\r\n"


class Dav:
    """Finds everything from the address, the password and the name of the server, as a phone does."""
    KINDS = {"caldav": ("calendar-home-set", "calendar", "calendar-data", "calendar-query", "text/calendar"),
             "carddav": ("addressbook-home-set", "addressbook", "address-data", "addressbook-query", "text/vcard")}

    def __init__(self, kind, address, password=PASSWORD):
        self.kind, self.who = kind, (address, password)
        self.home, self.type, self.data, self.query, self.content = self.KINDS[kind]
        self.space = f"urn:ietf:params:xml:ns:{kind}"

    def go(self, method, path, body=None, depth="0", content="application/xml", **more):
        return visit(WEBMAIL, method, path, self.who, body, headers={"Depth": depth, "Content-Type": content, **more})

    def look(self, path, prop, depth="0"):
        return self.go("PROPFIND", path, f'<D:propfind xmlns:D="DAV:" xmlns:C="{self.space}"><D:prop>{prop}</D:prop></D:propfind>', depth)

    def begin(self):
        status, headers, _ = self.go("PROPFIND", f"/.well-known/{self.kind}")
        if status not in (301, 302, 307, 308):
            return status
        status, _, text = self.look(urllib.parse.urlsplit(headers["location"]).path, "<D:current-user-principal/>")
        if status != 207:
            return status
        principal = re.search(r"current-user-principal>\s*<[^>]*href>([^<]+)", text.decode())[1]
        status, _, text = self.look(principal, f"<C:{self.home}/>")
        if status != 207:
            return status
        home = re.search(rf"{self.home}[^>]*>\s*<[^>]*href>([^<]+)", text.decode())[1]
        status, _, text = self.look(home, "<D:resourcetype/>", "1")
        if status != 207:
            return status
        parts = re.split(r"<[^>/]*response>", text.decode())[1:]
        # A phone with ActiveSync makes a second one, for its tasks.
        self.places = [re.search(r"href>([^<]+)", part)[1] for part in parts if re.search(rf"<[^>]*:{self.type}\s*/>", part)]
        self.place = next(iter(sorted(self.places, key=lambda place: "/default/" not in place)), None)
        return self if self.place else "no collection"

    def put(self, id, title):
        body = event(id, title) if self.kind == "caldav" else card(id, title)
        return self.go("PUT", f"{self.place}{id}", body, content=self.content)[0]

    def all(self):
        body = f'<C:{self.query} xmlns:D="DAV:" xmlns:C="{self.space}"><D:prop><D:getetag/><C:{self.data}/></D:prop>'
        body += '<C:filter><C:comp-filter name="VCALENDAR"/></C:filter>' if self.kind == "caldav" else ""
        answers = [self.go("REPORT", place, body + f"</C:{self.query}>", "1") for place in self.places]
        if any(status != 207 for status, _, _ in answers):
            return [status for status, _, _ in answers]
        return sorted(name for _, _, text in answers for name in re.findall(r"(?:SUMMARY|FN)[^:\r\n]*:([^\r\n&]+)", text.decode()))


# ------------------------------------------------------------------ tests

def calendars_and_contacts():
    print("\nCalendar and contacts by CalDAV and CardDAV")
    for kind, id, title in (("caldav", "one.ics", "Meeting"), ("carddav", "one.vcf", "Berta")):
        mine = Dav(kind, ANNA).begin()
        if not check(f"{kind}: found from the address alone", isinstance(mine, Dav)):
            continue
        check(f"{kind}: something new goes to the server", mine.put(id, title), 201)
        check(f"{kind}: another device has it", Dav(kind, ANNA).begin().all(), [title])
        check(f"{kind}: a wrong password", Dav(kind, ANNA, "wrong").begin(), 401)
        there, not_there = (mine.go("PROPFIND", f"/dav/pal/{name}/") for name in (EMIL, "nobody@two.test"))
        check(f"{kind}: nobody learns whether an address exists", (there[0], there[1].keys(), there[2].replace(EMIL.encode(), b"")),
              (not_there[0], not_there[1].keys(), not_there[2].replace(b"nobody@two.test", b"")))
    change(anna, allowed={"dav": False})
    check("switched off for the mailbox", [Dav(kind, ANNA).begin() for kind in Dav.KINDS], [403, 403])
    change(anna, allowed={"dav": True})
    until("and on again", lambda: isinstance(Dav("caldav", ANNA).begin(), Dav))


def closed():
    """What the three switches do, and what nobody may."""
    print("\nWho gets in with ActiveSync")
    check("off for the company: the right password", Phone(ANNA).status(), 403)
    strange = [Phone(address, "wrong").raw("FolderSync") for address in (ANNA, EMIL, "nobody@one.test", "x@nowhere.test")]
    plain = lambda reply: (reply[0], {name: value for name, value in reply[1].items() if name != "date"}, reply[2])
    check("a wrong password gets one answer for every address", [plain(reply) for reply in strange], [plain(strange[0])] * 4)
    check("which is", strange[0][0], 401)
    company(one, True)
    began = time.monotonic()
    until("on for the company", lambda: Phone(ANNA).status() == 200, 20)
    check("within 10 seconds", time.monotonic() - began < 10)
    check("another company stays out", Phone(EMIL).status(), 403)
    check("a second name of the mailbox", Phone(f"info@one.test").status(), 200)
    check("a wrong password for a mailbox that may", Phone(ANNA, "wrong").status(), 401)
    phone = Phone(ANNA)
    check("odd ways lead nowhere", {(method, path): reply for method in ("GET", "POST", "PATCH", "DELETE", "PROPFIND") for path in (
        f"{ACTIVE_SYNC}/devices", f"{ACTIVE_SYNC}/devices/0", f"{ACTIVE_SYNC}%2fdevices", f"/x/..{ACTIVE_SYNC}/devices/0", "/ews/exchange.asmx", "//ews/exchange.asmx",
        "/%65ws/exchange.asmx", "/mapi/emsmdb", "/oab/oab.xml", "/autodiscover/autodiscover.xml", "/jmap/session", "/dav/cal/", "/api", "/")
        if (reply := phone.raw("x", method=method, path=path)[0]) not in (400, 403, 404)}, {})
    check("nor does the host of the webmail", visit(WEBMAIL, "OPTIONS", ACTIVE_SYNC, phone.who)[0] in (401, 403, 404, 502), True)
    check("other methods", [phone.raw("x", method=method)[0] for method in ("GET", "PUT", "PATCH", "DELETE")], [405] * 4)


def our_keys():
    print("\nOur own keys, while ActiveSync is on")
    envelope = ('<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types" '
                'xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages"><s:Header><t:ExchangeImpersonation><t:ConnectingSID>'
                f"<t:PrimarySmtpAddress>{ANNA}</t:PrimarySmtpAddress></t:ConnectingSID></t:ExchangeImpersonation></s:Header><s:Body><m:GetFolder>"
                '<m:FolderShape><t:BaseShape>Default</t:BaseShape></m:FolderShape><m:FolderIds><t:DistinguishedFolderId Id="inbox"/></m:FolderIds></m:GetFolder></s:Body></s:Envelope>')
    paths = ("/ews/exchange.asmx", "/EWS/Exchange.asmx", "//ews/exchange.asmx", "/./ews/exchange.asmx", "/%65ws/exchange.asmx", "/ews", "/mapi/emsmdb", "/mapi/nspi",
             "/oab/oab.xml", "/autodiscover/autodiscover.xml", "/autodiscover/autodiscover.json", ACTIVE_SYNC, f"{ACTIVE_SYNC}?Cmd=FolderSync&User=x&DeviceId=1&DeviceType=t")
    ours = {name: key for name, key in keys.items() if key.startswith("API_")}
    print(f"      {len(ours)} keys, {len(paths)} addresses")
    opened = {}
    for name, key in ours.items():
        for path in paths:
            for method in ("POST", "GET", "OPTIONS"):
                for node in MAIL:
                    if (status := request(f"http://{MAIL[node]}:8080", method, path, key, envelope, {"Content-Type": "text/xml"})[0]) != 404:
                        opened[name, method, path, node] = status
    check("none opens an address of Exchange at the mail servers", opened, {})
    phone, through = Phone(ANNA), {}
    for name, key in ours.items():
        for who in (key, (ANNA, key), (key, ""), ("", key)):
            if (status := phone.raw("FolderSync", ("Folders:FolderSync", [("Folders:SyncKey", "0")]), who=who)[0]) != 401:
                through[name, who[0][:3]] = status
    check("none gets through the gateway as a phone", through, {})


def both_ways():
    print("\nMail, calendar and contacts with ActiveSync, both ways")
    phone = Phone(ANNA).begin()
    check("it finds its folders", sorted(phone.places), ["calendar", "contacts", "inbox", "sent"])
    letter(BEN, ANNA, "to the phone")
    until("a letter arrives", lambda: "to the phone" in texts(phone.sync("inbox"), "Subject"))
    check("it sends one", phone.send(BEN, "from the phone"), "sent")
    other = Phone(BEN).begin()
    until("which arrives", lambda: "from the phone" in texts(all_of(other, "inbox"), "Subject"))
    check("never as somebody else", phone.send(BEN, "forged", sender=f"boss@one.test") != "sent")
    time.sleep(2)
    check("and nothing arrives", "forged" in texts(all_of(other, "inbox"), "Subject"), False)
    calendar, contacts = Dav("caldav", ANNA).begin(), Dav("carddav", ANNA).begin()
    phone.sync("calendar", [("Calendar:AllDayEvent", "0"), ("Calendar:BusyStatus", "2"), ("Calendar:EndTime", "20270106T110000Z"),
                            ("Calendar:Subject", "Dentist"), ("Calendar:StartTime", "20270106T100000Z")])
    check("an event of the phone is in the calendar", calendar.all(), ["Dentist", "Meeting"])
    calendar.put("two.ics", "Lunch")
    until("and one of the calendar on the phone", lambda: "Lunch" in texts(phone.sync("calendar"), "Subject"))
    phone.sync("contacts", [("Contacts:FileAs", "Carla"), ("Contacts:FirstName", "Carla"), ("Contacts:Email1Address", "carla@example.org")])
    check("a contact of the phone is in the address book", len(contacts.all()), 2)
    contacts.put("two.vcf", "Doris")
    until("and the other way round", lambda: "Doris" in str(phone.sync("contacts")))
    waits = []
    asleep = threading.Thread(target=lambda: waits.append((phone.wait(60), time.monotonic())))
    asleep.start()
    time.sleep(3)
    sent = time.monotonic()
    letter(BEN, ANNA, "wake up")
    asleep.join()
    check("a waiting phone hears of a new letter", waits[0][0], "2")
    check("within 5 seconds", waits[0][1] - sent < 5)


def all_of(phone, place):
    phone.keys[place] = "0"
    return phone.sync(place)


def never_erased():
    print("\nNobody erases a phone")
    phone = Phone(ANNA).begin()
    key, at = keys["node01 API_KEY"], f"{ACTIVE_SYNC}/devices"
    listed = json.loads(request(f"http://{MAIL['node01']}:8080", "GET", f"{at}?account={ANNA}", key)[2])
    slot = next(one["id"] for one in listed if one["deviceId"] == phone.device)
    path = f"{at}/{slot}?account={ANNA}"
    order = json.dumps({"wipe": "device"})
    check("not with our key", request(f"http://{MAIL['node01']}:8080", "PATCH", path, key, order)[0], 404)
    check("nor as its administrator", request(f"http://{MAIL['node01']}:8080", "PATCH", path, ("recovery", ADMIN), order)[0], 404)
    for how in ("device", "accountOnly"):
        # Only from inside of the mail server.
        done = docker("exec", f"{P}node01", "curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", "-X", "PATCH", "-H", f"Authorization: Bearer {key}",
                      "-d", json.dumps({"wipe": how}), f"http://127.0.0.1:8080{path}")
        check(f"an order inside of the mail server ({how})", done, "200")
        ask_policy = ("Provision:Provision", [("Provision:Policies", [("Provision:Policy", [("Provision:PolicyType", "MS-EAS-Provisioning-WBXML")])])])
        check("never reaches the phone", phone.raw("Provision", ask_policy)[0], 503)
    request(f"http://{MAIL['node01']}:8080", "DELETE", path, key)
    until("another one goes on", lambda: Phone(ANNA).status() == 200, 10)


def many_phones():
    print("\n50 phones wait for mail")
    # The server takes 16 of a mailbox, and some have signed in above.
    phones = [Phone(address).begin() for address, count in ((ANNA, 9), (BEN, 9), *((name, 8) for name in crowd)) for _ in range(count)]
    for _ in range(8):
        Phone(crowd[0]).begin()
    # 177: the largest number of phones.
    check("a mailbox has 16 phones at most", "177" in texts(Phone(crowd[0]).ask("Provision", POLICY), "Status"))
    said = []

    def wait(phone):
        began = time.monotonic()
        said.append((phone.wait(60), time.monotonic() - began))
    threads = [threading.Thread(target=wait, args=(phone,)) for phone in phones]
    for thread in threads:
        thread.start()
    time.sleep(5)
    check("all of them", (len(phones), len(said)), (50, 0))
    began = time.monotonic()
    check("the webmail and other programs work meanwhile", [visit(WEBMAIL, "GET", "/jmap/session", (address, PASSWORD))[0] for address in (ANNA, BEN)], [200, 200])
    check("at once", time.monotonic() - began < 2)
    letter(BEN, ANNA, "for all phones of Anna")
    for thread in threads:
        thread.join()
    hears = [phone for phone in phones if phone.who[0] == ANNA]
    check("those of one mailbox hear of its letter, the others wait", sorted(status for status, _ in said), ["1"] * (50 - len(hears)) + ["2"] * len(hears))
    check("until their time is over", max(took for _, took in said) < 70)
    # The other parts need places.
    for phone in phones:
        ask_server("node01", "DELETE", phone.who[0], phone.device)


def devices():
    print("\nThe list of phones")
    path = f"/mailboxes/{anna}/phones"
    phone = Phone(ANNA, device="LOSTPHONE0001").begin()

    def listed(wanted):
        sql(f"UPDATE mail.mailbox_phones SET checked_at = now() - interval '1 hour' WHERE mailbox_id = '{anna}' AND removing = '{{}}'")
        ask("GET", path, token=token)
        return until("the list", lambda: not (found := ask("GET", path, token=token))["checking"] and found, 40)["items"]
    seen = [one for one in listed(True) if one["device_id"].startswith("LOST")]
    check("the administrator sees it", [(one["name"], one["device_id"]) for one in seen], [("iPhone", "LOST…0001")])
    _, headers = ask("POST", "/mailbox-security/open", {"address": ANNA, "password": PASSWORD}, cookie="")
    cookie = headers["set-cookie"].split(";")[0]
    check("the owner too", seen[0]["id"] in [one["id"] for one in ask("GET", "/mailbox-security/phones", cookie=cookie)["items"]])
    ask("DELETE", f"/mailbox-security/phones/{seen[0]['id']}", cookie=cookie)
    until("and removes it", lambda: all(one["id"] != seen[0]["id"] for one in ask("GET", path, token=token)["items"]))
    names = [one["deviceId"] for one in json.loads(request(f"http://{MAIL['node01']}:8080", "GET", f"{ACTIVE_SYNC}/devices?account={ANNA}", keys["node01 API_KEY"])[2])]
    check("it is gone at the mail server, and the others are not", ("LOSTPHONE0001" in names, len(names) > 0), (False, True))
    phone.keys["inbox"] = "0"
    check("with the right password it comes back, as we say", isinstance(phone.begin(), Phone))

    link = ask("POST", "/mailbox-security/phone-profile", cookie=cookie)["url"]
    status, headers, text = request(f"http://{HOST}:8000", "GET", urllib.parse.urlsplit(link).path)
    check("the profile for an iPhone", (status, headers["content-type"], PASSWORD in text.decode()), (200, "application/x-apple-aspen-config", False))
    parts = re.findall(r"<string>(com\.apple\.\w+[\w.]*)</string>", text.decode())
    check("mail, calendar and contacts", sorted(set(parts)), ["com.apple.caldav.account", "com.apple.carddav.account", "com.apple.mail.managed"])


def page_of(address, code=None):
    _, headers = ask("POST", "/mailbox-security/open", {"address": address, "password": PASSWORD, **({"code": code} if code else {})}, cookie="")
    return headers["set-cookie"].split(";")[0]


def sieve(address, password):
    """What the server says to a program that wants to change filters."""
    with socket.create_connection((MAIL["node01"], 4190), 10) as plain:
        plain.recv(4000)
        plain.sendall(b"STARTTLS\r\n")
        plain.recv(4000)
        with ssl._create_unverified_context().wrap_socket(plain) as line:
            # It tells what it can once more.
            time.sleep(0.5)
            line.recv(4000)
            line.sendall(b'AUTHENTICATE "PLAIN" "' + base64.b64encode(f"\0{address}\0{password}".encode()) + b'"\r\n')
            return line.recv(4000).decode()


def password_for_a_phone():
    """Of Anna."""
    return ask("POST", "/mailbox-security/app-passwords", {"password": PASSWORD, "description": "Phone", "active_sync": True}, cookie=page_of(ANNA))["password"]


def opens(address, password, node):
    """Whether that mail server knows it, for anything at all."""
    return request(f"http://{MAIL[node]}:8080", "GET", "/jmap/session", (address, password))[0] == 200


# What somebody who has the app password of a phone must not be able to do.
CLOSED_TO_PHONES = [
    ("Email/query", {}), ("Email/set", {"create": {"n": {}}}), ("Email/import", {"emails": {}}), ("Mailbox/set", {"create": {"n": {"name": "x"}}}),
    ("Identity/get", {"ids": None}), ("Identity/set", {"create": {"n": {}}}), ("EmailSubmission/set", {"create": {"n": {}}}),
    ("VacationResponse/get", {"ids": None}), ("VacationResponse/set", {"update": {"singleton": {"isEnabled": True}}}),
    ("SieveScript/get", {"ids": None}), ("SieveScript/set", {"create": {"n": {}}}), ("Calendar/set", {"create": {"n": {"name": "x"}}}),
    ("AddressBook/set", {"create": {"n": {"name": "x"}}}), ("FileNode/get", {"ids": None}), ("Principal/get", {"ids": None}),
    *((f"x:{name}/get", {"ids": None}) for name in ("Account", "AppPassword", "ApiKey", "AccountSettings", "MailRule", "MaskedEmail", "PublicKey")),
    *((f"x:{name}/set", {"create": {"n": {"description": "x"}}, "update": {"singleton": {"description": "x"}}})
      for name in ("Account", "AccountPassword", "AppPassword", "ApiKey", "AccountSettings", "MailRule", "MaskedEmail", "PublicKey", "BlockedSender", "SafeSender")),
]


def credential(address, description, node="node01"):
    """Its place at the mail server, and what is there."""
    account = next(one for one in call(node, "x:Account/get", {"ids": None})["list"] if one.get("emailAddress") == address)
    return next((place, one) for place, one in account["credentials"].items() if one.get("description") == description)


def app_passwords():
    print("\nAn app password for a phone")
    twice, late = crowd[2], crowd[3]
    # Two-step sign-in, as its owner has it. How he gets it is the matter of other tests.
    secret = base64.b32encode(os.urandom(20)).decode()
    account = next(one for one in call("node01", "x:Account/get", {"ids": None})["list"] if one.get("emailAddress") == twice)
    slot = next(slot for slot, one in account["credentials"].items() if one["@type"] == "Password")
    done = call("node01", "x:Account/set", {"update": {account["id"]: {f"credentials/{slot}/otpUrl":
        f"otpauth://totp/x:y?secret={secret}&issuer=x&algorithm=SHA1&digits=6&period=30"}}})
    check("two-step sign-in is on", list(done.get("updated") or {}), [account["id"]])
    until("the password alone is not enough", lambda: Phone(twice).status() == 401)
    cookie = page_of(twice, totp(secret))
    new = lambda description, **more: {"password": PASSWORD, "description": description, **more}
    made = ask("POST", "/mailbox-security/app-passwords", new("Phone", active_sync=True, code=totp(secret)), cookie=cookie)
    usual = ask("POST", "/mailbox-security/app-passwords", new("Laptop", code=totp(secret)), cookie=cookie)
    check("only one is for Exchange", sorted((one["description"], one["active_sync"]) for one in usual["state"]["app_passwords"]), [("Laptop", False), ("Phone", True)])

    def does_everything(address, password):
        """Mail, calendar and contacts, both ways, with nothing but this password."""
        phone = Phone(address, password).begin()
        check("it finds its folders", sorted(phone.places), ["calendar", "contacts", "inbox", "sent"])
        check("it sends", phone.send(BEN, f"by the phone of {address}"), "sent")
        until("and there is a copy", lambda: f"by the phone of {address}" in texts(all_of(phone, "sent"), "Subject"))
        letter(BEN, address, "for the phone")
        until("it gets mail", lambda: "for the phone" in texts(phone.sync("inbox"), "Subject"))
        phone.sync("calendar", [("Calendar:AllDayEvent", "0"), ("Calendar:BusyStatus", "2"), ("Calendar:EndTime", "20270106T110000Z"),
                                ("Calendar:Subject", "Dentist"), ("Calendar:StartTime", "20270106T100000Z")])
        phone.sync("contacts", [("Contacts:FileAs", "Zoe"), ("Contacts:FirstName", "Zoe"), ("Contacts:Email1Address", "zoe@example.org")])
        calendar, contacts = Dav("caldav", address, password).begin(), Dav("carddav", address, password).begin()
        until("its event and its contact arrive", lambda: "Dentist" in calendar.all() and "Zoe" in str(contacts.all()))
        calendar.put("two.ics", "Lunch")
        contacts.put("two.vcf", "Doris")
        until("others come to it", lambda: "Lunch" in texts(phone.sync("calendar"), "Subject") and "Doris" in str(phone.sync("contacts")))
        return phone
    phone = does_everything(twice, made["password"])
    check("the usual one shows a phone nothing", Phone(twice, usual["password"]).begin().places, {})

    opened = [name for name, more in CLOSED_TO_PHONES if server_does(twice, made["password"], name, more)]
    check("it changes no filter, reply, password or setting", opened, [])
    check("the usual one nothing at all", [name for name in ("Mailbox/get", "Email/get", "ContactCard/get") if server_does(twice, usual["password"], name, {"ids": []})], [])
    check("not by ManageSieve either", [sieve(twice, one["password"])[:2] for one in (made, usual)], ["NO", "OK"])
    away = lambda one: texts(one.ask("Settings", ("Settings:Settings", [("Settings:Oof", [("Settings:Set", [("Settings:OofState", "0")])])])), "Status")
    with_main, with_its_own = away(Phone(ANNA).begin()), away(phone)
    check("nor the automatic reply from the phone", (with_main, with_its_own[1:] not in ([], ["1"])), (["1", "1"], True))
    print("     ", with_its_own)
    # The mail server takes more than one way to write it, so each has to end at the gateway.
    written = [made["password"], "app-" + made["password"][4:], "appX" + made["password"][4:], made["password"] + " ", usual["password"]]
    for path in ("/jmap/session", "/jmap/eventsource/", "/api/account", "/auth/userinfo"):
        check(f"the gateway lets none of them come to {path}", {request(f"http://{GATEWAY}:8080", "GET", path, (twice, one))[0] for one in written}, {401})
        check("nor without the end of the base64", request(f"http://{GATEWAY}:8080", "GET", path, headers={"Authorization":
            "Basic " + base64.b64encode(f"{twice}:{made['password']}".encode()).decode().rstrip("=")})[0], 401)
    for code in (None, totp(secret)):
        body = {"address": twice, "password": made["password"], **({"code": code} if code else {})}
        ask("POST", "/mailbox-security/open", body, cookie="", status=401)
        body = {"type": "authCode", "accountName": twice, "accountSecret": made["password"], "consent": True, **({"mfaToken": code} if code else {}),
                "query": "response_type=code&client_id=resellermail-owners&redirect_uri=http%3A%2F%2F127.0.0.1%2Fresellermail%2Fapp-password&state=-"
                "&scope=urn%3Aietf%3Aparams%3Aoauth%3Ascope%3Amail&code_challenge_method=S256&code_challenge=" + "A" * 43}
        sign_in = lambda secret: json.loads(request(f"http://{MAIL['node01']}:8080", "POST", "/api/auth", body=json.dumps({**body, "accountSecret": secret}), headers={"Content-Type": "application/json"})[2])["type"]
        check("it signs in neither to the page of owners nor to the webmail", (sign_in(made["password"]), sign_in(PASSWORD)), ("failure", "authenticated" if code else "mfaRequired"))

    # What is more than IMAP goes with ActiveSync, and the rest of the password goes on.
    reads = lambda: server_does(twice, made["password"], "Email/get", {"ids": []})
    mine = make_id(twice)
    check("it reads by JMAP", reads())
    place, before = credential(twice, "Phone")
    change(mine, allowed={"active_sync": False})
    until("not without ActiveSync for the mailbox", lambda: not reads())
    # A mail server that was restored has the rights of that time. after-restore then looks at
    # every mailbox again, with these words.
    call("node01", "x:Account/set", {"update": {account["id"]: {f"credentials/{place}/permissions": before["permissions"]}}})
    check("an old backup brings the rights back", reads())
    sql(f"UPDATE mail.mailboxes SET revision = revision + 1, urgent = true, next_run_at = now(), leased_until = NULL WHERE id = '{mine}'")
    until("and the look after a restore takes them away", lambda: not reads())
    check("calendar and contacts go on", isinstance(Dav("caldav", twice, made["password"]).begin(), Dav))
    change(mine, allowed={"active_sync": True})
    until("and again", reads)
    company(one, False)
    until("not without ActiveSync for the company", lambda: not reads())
    company(one, True)
    until("and again", lambda: reads() and phone.status() == 200)
    rule(one, "mailboxes", two_step_days=None, networks=["198.51.100.0/24"])
    until("only from the networks of the company", lambda: phone.status() in (401, 403) and not reads())
    check("not by CalDAV either", isinstance(Dav("caldav", twice, made["password"]).begin(), Dav), False)
    inside = lambda _host, *args, headers=None, **more: request(f"http://{GATEWAY}:8082", *args, headers={**headers, "X-Forwarded-For": "198.51.100.7"}, **more)
    check("and from there it works", phone.raw("FolderSync", ("Folders:FolderSync", [("Folders:SyncKey", "0")]), way=inside)[0], 200)
    rule(one, "mailboxes", two_step_days=None, networks=[])
    until("from everywhere again", lambda: phone.status() == 200 and reads())
    ask("DELETE", f"/mailbox-security/app-passwords/{made['id']}", cookie=page_of(twice, totp(secret)))
    until("without it that phone is out", lambda: phone.status() == 401, 20)

    made = ask("POST", "/mailbox-security/app-passwords", new("Phone", active_sync=True), cookie=page_of(late))
    rule(one, "mailboxes", two_step_days=3, networks=[])
    # As if the days had passed and the reminders had left: no trigger takes it for a new rule.
    sql(f"""SET session_replication_role = replica;
        UPDATE mail.mailboxes SET two_step_due_at = now() - interval '1 minute', two_step_told = 1,
        two_step_told_at = now() - interval '25 hours', next_run_at = now() WHERE id = '{make_id(late)}'""")
    until("whose time is over, is locked", lambda: Phone(late).status() == 401)
    does_everything(late, made["password"])
    rule(one, "mailboxes", two_step_days=None, networks=[])


def blocks():
    print("\nWhat an administrator closes")
    phone = Phone(BEN).begin()
    change(ben, allowed={"active_sync": False})
    until("the switch of the mailbox", lambda: phone.status() == 403, 15)
    change(ben, allowed={"active_sync": True})
    until("and on again", lambda: phone.status() == 200, 15)
    change(ben, allowed={"sending": False})
    letter(ANNA, BEN, "you may read")
    until("without the right to send it still reads", lambda: "you may read" in texts(phone.sync("inbox"), "Subject"))
    check("and sends nothing", phone.send(ANNA, "not allowed") != "sent")
    change(ben, allowed={"sending": True})
    ask("POST", f"/mailboxes/{ben}/suspend", {"reason": "admin"}, token)
    settled(ben)
    until("a suspended mailbox is out", lambda: phone.status() in (401, 403), 15)
    ask("POST", f"/mailboxes/{ben}/restore", {}, token)
    settled(ben)
    until("and back", lambda: phone.status() == 200, 15)
    rule(one, "mailboxes", two_step_days=None, networks=["198.51.100.0/24"])
    until("only from the networks of the company", lambda: phone.status() in (401, 403), 40)
    allowed = lambda _host, *args, headers=None, **more: request(f"http://{GATEWAY}:8082", *args, headers={**headers, "X-Forwarded-For": "198.51.100.7"}, **more)
    check("and from there it gets in", phone.raw("FolderSync", ("Folders:FolderSync", [("Folders:SyncKey", "0")]), way=allowed)[0], 200)
    rule(one, "mailboxes", two_step_days=None, networks=[])
    until("from everywhere again", lambda: phone.status() == 200, 40)


def new_name():
    print("\nAnother address")
    phone = Phone(BEN).begin()
    ask("POST", f"/mailboxes/{ben}/address", {"address": "benno@one.test"}, token)
    settled(ben)
    renamed = Phone("benno@one.test", device=phone.device)
    until("the phone goes on with the new one", lambda: renamed.status() == 200, 20)
    check("with all its mail", "from the phone" in texts(renamed.begin().sync("inbox") + all_of(renamed, "inbox"), "Subject"))


def moved():
    print("\nThe domain moves to the other mail server")
    phone, calendar = Phone(ANNA).begin(), Dav("caldav", ANNA).begin()
    made = password_for_a_phone()
    check("its app password reads by JMAP", server_does(ANNA, made, "Email/get", {"ids": []}))
    before = (sorted(texts(all_of(phone, "inbox"), "Subject")), calendar.all())
    # The names in the DNS and how they change are the matter of test-nodes.py.
    sql("""UPDATE infrastructure.mail_nodes SET ipv4 = CASE name WHEN 'node01' THEN '192.0.2.1' ELSE '192.0.2.2' END::inet;
        UPDATE infrastructure.mail_zone SET zone = 'names.test', next_run_at = 'infinity';
        INSERT INTO mail.domain_dns_records (domain_id, customer_id, purpose, name, value, state, checked_at)
        SELECT d.id, d.customer_id, r.purpose, 'one.test', r.value, 'verified', now() FROM mail.domains d,
            LATERAL (VALUES ('mx', '10 ' || d.mail_code || '.names.test'), ('spf', 'v=spf1 include:_spf.names.test ~all')) r (purpose, value)
        WHERE d.name = 'one.test';
        INSERT INTO infrastructure.mail_names (name, type, domain_id, value, state, next_check_at, publish_at)
        SELECT mail_code || '.names.test', 'A', id, '192.0.2.1', 'verified', 'infinity', 'infinity' FROM mail.domains WHERE name = 'one.test'""")
    sql(f"""INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id, target_node_id, close_at, short_notice, source_engine_id)
        SELECT uuidv7(), d.id, d.customer_id, d.mail_node_id, n.id, now(), true, d.engine_id
        FROM mail.domains d, infrastructure.mail_nodes n WHERE d.name = 'one.test' AND n.name = 'node02'""")
    start(MOVER, 8004, "--wait")
    state = lambda: sql("SELECT status FROM infrastructure.mail_moves")
    if not until("the mail server has changed", lambda: state() in ("opened", "finished"), 240):
        print(sql("SELECT status, last_error, comparison FROM infrastructure.mail_moves"))
        return
    until("the phone goes on", lambda: phone.status() == 200, 30)
    phone = Phone(ANNA, device=phone.device).begin()
    check("with the same mail and calendar", (sorted(texts(all_of(phone, "inbox"), "Subject")), calendar.all()), before)
    letter(ANNA, ANNA, "at the new server", node="node02")
    until("and gets new mail", lambda: "at the new server" in texts(phone.sync("inbox"), "Subject"))
    check("it is the other server", phone.device in [one["deviceId"] for one in json.loads(
        request(f"http://{MAIL['node02']}:8080", "GET", f"{ACTIVE_SYNC}/devices?account={ANNA}", keys["node02 API_KEY"])[2])])
    # App passwords do not move: the owner makes new ones.
    check("the old app password opens nothing at either server", (Phone(ANNA, made).status(), *(opens(ANNA, made, node) for node in MAIL)), (401, False, False))
    made = password_for_a_phone()
    reads = lambda: server_does(ANNA, made, "Email/get", {"ids": []}, "node02")
    check("a new one works", (Phone(ANNA, made).status(), reads()), (200, True))
    change(anna, allowed={"active_sync": False})
    until("and loses its rights with the switch", lambda: not reads())
    change(anna, allowed={"active_sync": True})
    until("and has them again", reads)
    # The gateway reads its list of phones every few seconds.
    until("and the gateway lets it in again", lambda: phone.status() == 200, 20)


def handed_over():
    print("\nAnna leaves, and colleagues get her mailbox")
    phone, made = Phone(ANNA).begin(), password_for_a_phone()
    node = sql("SELECT n.name FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id WHERE d.name = 'one.test'")
    check("her phone has an app password", opens(ANNA, made, node))
    ask("POST", f"/mailboxes/{anna}/handover", {"members": [ben], "old_mail": True, "reason": "Open orders of customers"}, token)
    until("her phone is out", lambda: phone.status() in (401, 403), 60)
    time.sleep(5)
    check("its app password opens nothing", (Phone(ANNA, made).status() in (401, 403), opens(ANNA, made, node)), (True, False))
    check("and stays out", (phone.status() in (401, 403), Phone(ANNA, "wrong").status()), (True, 401))


def switched_off():
    print("\nOff for the company")
    phone = Phone(crowd[0]).begin()
    company(one, False)
    until("nobody gets in", lambda: phone.status() == 403, 15)
    check("no phones are shown", ask("GET", f"/mailboxes/{ben}/phones", token=token)["items"], [])
    check("calendar and contacts go on", isinstance(Dav("caldav", crowd[0]).begin(), Dav))


if __name__ == "__main__":
    if sys.argv[1:] == ["down"]:
        down()
        sys.exit()
    began, folder = time.monotonic(), tempfile.mkdtemp(prefix="phones-")
    SIGNING = base64.b64encode(subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-outform", "DER"], check=True, capture_output=True).stdout).decode()
    subprocess.run(["cargo", "build", "--locked", *(word for name in (API, WORKER, USAGE, MOVER) for word in ("-p", name))],
                   check=True, env={**os.environ, "SQLX_OFFLINE": "true"})
    try:
        up()
        token = administrator()
        (_, one), (_, two) = make_domain("one.test"), make_domain("two.test")
        start(WORKER, 8002)
        ANNA, BEN, EMIL, crowd = "anna@one.test", "ben@one.test", "emil@two.test", [f"p{number}@one.test" for number in range(1, 5)]
        anna, ben, emil = make_mailbox(ANNA, aliases=["info"]), make_mailbox(BEN), make_mailbox(EMIL)
        for address in crowd:
            make_mailbox(address)
        # Only the parts that are named, to look at one. "closed" lets the company in, so it has to be among them.
        only_these = sys.argv[1:]
        for part in (calendars_and_contacts, closed, our_keys, both_ways, never_erased, many_phones, devices, app_passwords, blocks, new_name, moved, handed_over, switched_off):
            if not only_these or part.__name__ in only_these:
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
