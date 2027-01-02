#!/usr/bin/env python3
"""A portal that sells, from the first customer to the last, with real mail: scripts/selling-example.py
does the steps of docs/19-selling-portal.md, answers get lost, and our programs are killed.

    python3 scripts/test-selling.py             starts all, tests, removes all
    KEEP=yes python3 scripts/test-selling.py    they stay, for a look; `down` removes them
    ONLY=sells,messages python3 scripts/test-selling.py    parts: sells, money, lost, messages, reseller, nightly

Uses the images PLATFORM_IMAGE (resellermail/platform:dev) and, with BINARIES=<folder>, newer
programs from there. Containers of its own, named after SELLING_PREFIX (selling-), in a network
of their own, SELLING_NET (10.219.7). The other portal runs on this machine, outside of them."""

import base64, hashlib, hmac, http.client, http.server, imaplib, ipaddress, json, os, re, secrets, shutil, smtplib, socket, sqlite3, ssl
import struct, subprocess, sys, tempfile, threading, time, urllib.parse, urllib.request, uuid

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
os.chdir(ROOT)
P, NET = os.environ.get("SELLING_PREFIX", "selling-"), os.environ.get("SELLING_NET", "10.219.7")
IMAGE, BINARIES = os.environ.get("PLATFORM_IMAGE", "resellermail/platform:dev"), os.environ.get("BINARIES")
API, WORKER, NOTIFIER, BILLING = (f"resellermail-{name}" for name in ("api", "provisioning-worker", "notification-worker", "billing-worker"))
PLACES = {"mail": 11, "pg": 31, "redis": 32, "mailpit": 33, API: 40, WORKER: 41, NOTIFIER: 42, BILLING: 43, "dns": 53}
HOST, SHOP = f"{NET}.1", "shop.selling.test"
PASSWORD, ADMIN, GB = "orbit-lantern-violet-42", secrets.token_hex(16), 1 << 30
SIGNING = subprocess.run("openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A", shell=True, check=True, capture_output=True, text=True).stdout
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE
DIRECT = urllib.request.build_opener(urllib.request.ProxyHandler({}))
failed, keys, codes_used, hidden = [], {}, {}, []
os.environ |= {"STALWART_URL": f"http://{NET}.11:8080", "STALWART_RECOVERY_PASSWORD": ADMIN, "STALWART_NODE": "node01",
               "STALWART_HOSTNAME": "mail.platform.test"}
sys.path.insert(0, "scripts")
from stalwart_bootstrap import call, provide  # noqa: E402


def check(what, value, wanted=True):
    good = value == wanted
    print(f"{'ok   ' if good else 'FAIL '} {what}" + ("" if good else f": {value!r:.900} instead of {wanted!r:.700}"), flush=True)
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
    done = subprocess.run(["docker", *args], capture_output=True, text=True, **more)
    if check and done.returncode:
        sys.exit(f"docker {' '.join(args)[:300]}: {done.stderr[-1500:]}")
    return done.stdout.strip()


def short(name):
    return P + name.removeprefix("resellermail-")


def sql(text):
    return docker("exec", "-i", f"{P}pg", "psql", "-h", "127.0.0.1", "-U", "postgres", "-v", "ON_ERROR_STOP=1",
                  "-qtA", "resellermail_platform", input=text)


def rows(text):
    return json.loads(sql(f"SELECT coalesce(json_agg(r), '[]') FROM ({text}) r"))


def down():
    names = docker("ps", "-aq", "--filter", f"name=^{P}").split()
    names and docker("rm", "-fv", *names, check=False)
    docker("network", "rm", f"{P}net", check=False)


def container(name, *options, image, command=()):
    docker("run", "-d", "--name", short(name), "--cpus", "1", "--memory", "1g", "--network", f"{P}net",
           "--ip", f"{NET}.{PLACES[name]}", *options, image, *command)


def settings(name, *args):
    """Of one of ours. It refuses to start with a secret of another one."""
    ours = {
        "RM__ENVIRONMENT": "development", "RM__HTTP__METRICS_BIND": "0.0.0.0:9000",
        "RM__DATABASE__URL": f"postgres://platform_app:test@{NET}.31/resellermail_platform",
        "RM__PORTALS__ADMIN_URL": "http://admin.brands.test", "RM__PORTALS__RESELLER_URL": "http://reseller.brands.test",
        "RM__PORTALS__CUSTOMER_URL": "http://customer.brands.test", "RM__PORTALS__BRAND_URL": "http://{brand}.brands.test",
        "RM__PORTALS__WEBMAIL_URL": "http://webmail.platform.test", "RM__PORTALS__BRAND_WEBMAIL_URL": "http://{brand}-mail.brands.test",
        "RM__SELLING__ELSEWHERE": "true", "RM__SELLING__PORTAL_URL": "https://shop.example",
    }
    node = "RM__MAIL_NODES__NODE01__"
    if args == ("migrate",):
        return ours | {"RM__DATABASE__MIGRATION_URL": f"postgres://platform_owner:test@{NET}.31/resellermail_platform"}
    if name in (API, WORKER):
        ours |= {f"{node}BASE_URL": f"http://{NET}.11:8080", f"{node}HOSTNAME": "mail.platform.test",
                 f"{node}API_KEY": keys["QUEUE_KEY" if name == API else "API_KEY"],
                 "RM__MAILBOXES__ENCRYPTION_KEYS": f"m:{base64.b64encode(bytes([2] * 32)).decode()}"}
    if name in (API, NOTIFIER, BILLING):
        ours["RM__EMAILS__ENCRYPTION_KEYS"] = f"a:{base64.b64encode(bytes(32)).decode()}"
    if name == API:
        ours |= {"RM__REDIS__URL": f"redis://{NET}.32/0", "RM__AUTH__SIGNING_KEY": SIGNING,
                 "RM__AUTH__ENCRYPTION_KEYS": f"b:{base64.b64encode(bytes([1] * 32)).decode()}"}
    elif name == NOTIFIER:
        ours |= {"RM__SMTP__HOST": f"{NET}.33", "RM__SMTP__PORT": "1025", "RM__SMTP__TLS": "none",
                 "RM__SMTP__FROM": "ResellerMail <no-reply@platform.test>",
                 # The other portal of this test has no public address, and its certificate is its own.
                 "RM__SELLING__ALLOWED_NETWORKS": f"{NET}.0/24", "RM__SELLING__EXTRA_CA_PATH": "/shop/ca.crt"}
    return ours


def options(name, *args):
    given = [part for key, value in settings(name, *args).items() for part in ("-e", f"{key}={value}")]
    if BINARIES:
        given += ["-v", f"{os.path.abspath(BINARIES)}/{name}:/usr/local/bin/{name}:ro"]
    return given + (["-v", f"{folder}:/shop:ro", "--add-host", f"{SHOP}:{HOST}"] if name == NOTIFIER else [])


def open_page(url):
    try:
        with DIRECT.open(url, timeout=2) as reply:
            return reply.status == 200
    except OSError:
        return False


def ready(name):
    page = f"http://{NET}.{PLACES[name]}:8000/health/"
    if not until(name, lambda: open_page(page + "ready") or open_page(page + "live"), 40):
        sys.exit(docker("logs", "--tail", "20", short(name)))


def start(name):
    container(name, *options(name), image=IMAGE, command=[name])
    ready(name)


def kill(name):
    docker("kill", short(name), check=False)


def again(name):
    docker("start", short(name))
    ready(name)


def server_ready():
    until("the mail server", lambda: open_page(f"http://{NET}.11:8080/healthz/live"), 90) or sys.exit(docker("logs", "--tail", "20", f"{P}mail"))


def bootstrap(*command):
    done = subprocess.run(["python3", "scripts/stalwart_bootstrap.py", *command], capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"{command}: {done.stdout[-1500:]}{done.stderr[-1500:]}")
    return done.stdout


def certificates():
    done = subprocess.run(f"""set -e
        openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 -subj '/CN=Authority of the test' -keyout ca.key -out ca.crt
        openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 -subj '/CN={SHOP}' -addext 'subjectAltName=DNS:{SHOP}' \\
            -addext 'basicConstraints=critical,CA:FALSE' -CA ca.crt -CAkey ca.key -keyout shop.key -out shop.crt
        chmod 644 ca.crt""", shell=True, cwd=folder, capture_output=True, text=True)
    done.returncode and sys.exit(done.stderr)


def free():
    """Docker takes a network that this machine is in itself, and then nothing here reaches the internet."""
    ours = ipaddress.ip_network(f"{NET}.0/24")
    for line in subprocess.run(["ip", "-4", "route"], check=True, capture_output=True, text=True).stdout.splitlines():
        place = line.split()[0]
        if place != "default" and ipaddress.ip_network(place, strict=False).overlaps(ours):
            sys.exit(f"{ours} is in use here ({line.strip()}). Choose another one with SELLING_NET.")


def up():
    down()
    free()
    docker("network", "create", "--subnet", f"{NET}.0/24", f"{P}net")
    os.chmod(folder, 0o755)
    certificates()
    container("pg", "--network-alias", "postgres", "--tmpfs", "/var/lib/postgresql", "-e", "POSTGRES_PASSWORD=test",
              "-e", "PLATFORM_OWNER_PASSWORD=test", "-e", "PLATFORM_APP_PASSWORD=test", "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
              "-v", f"{os.getcwd()}/infrastructure/postgres/init.sh:/docker-entrypoint-initdb.d/init.sh:ro",
              image="postgres:18", command=["-c", "fsync=off", "-c", "max_connections=300"])
    container("redis", image="redis:8")
    container("mailpit", image="axllent/mailpit:v1.35.1")
    until("PostgreSQL", lambda: "accepting" in docker("exec", f"{P}pg", "pg_isready", "-h", "127.0.0.1", check=False))
    sql("CREATE ROLE stalwart_node01 LOGIN PASSWORD 'test'")
    sql("CREATE DATABASE stalwart_mail_node01 OWNER stalwart_node01")
    # Knows nobody. Otherwise the mail server waits for answers about each sender that never come.
    with open(f"{folder}/Corefile", "w") as file:
        file.write(". {\n  template ANY ANY {\n    rcode NXDOMAIN\n  }\n}\n")
    container("dns", "-v", f"{folder}/Corefile:/Corefile:ro", image="coredns/coredns:1.12.0", command=["-conf", "/Corefile"])
    container("mail", "--init", "--dns", f"{NET}.{PLACES['dns']}", "--hostname", "mail.platform.test", "-e", "STALWART_DB_PASSWORD=test",
              "-e", f"STALWART_RECOVERY_ADMIN=recovery:{ADMIN}", image="resellermail/stalwart:1.3.2-agpl")
    server_ready()
    bootstrap("init")
    docker("restart", f"{P}mail")
    server_ready()
    for command in (["limits"], ["sending"], ["bans", HOST, *(f"{NET}.{number}" for number in PLACES.values())], ["webmail"],
                    ["own-domain"], ["relay", f"{NET}.33:1025"], ["peers"]):
        bootstrap(*command)
    provide("MtaInboundThrottle", "Sender IP throttle", {"enable": False}, by="description")
    keys.update((name.removeprefix("STALWART_"), key) for name, key in (line.split("=", 1) for line in bootstrap("create-keys").split() if "=" in line))
    docker("restart", f"{P}mail")
    server_ready()
    docker("run", "--rm", "--network", f"{P}net", *options(API, "migrate"), IMAGE, API, "migrate")
    for name in (API, WORKER, NOTIFIER, BILLING):
        start(name)


# ------------------------------------------------------------------ people of our portals

def totp(secret):
    digest = hmac.new(base64.b32decode(secret), struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
    at = digest[19] & 15
    return f"{(struct.unpack('>I', digest[at:at + 4])[0] & 0x7fffffff) % 1000000:06}"


def new_code(secret):
    """Each works once. Waits for the next one if need be."""
    while codes_used.get(secret) == int(time.time()) // 30:
        time.sleep(0.5)
    codes_used[secret] = int(time.time()) // 30
    return totp(secret)


class Refused(Exception):
    def __init__(self, status, error):
        super().__init__(f"{status} {error.get('code')}: {error.get('message')} {error.get('fields')}")
        self.status, self.code = status, error.get("code")


def api(method, path, body=None, token=None):
    # We look far more often than a person may.
    with socket.create_connection((f"{NET}.32", 6379), timeout=5) as redis:
        redis.sendall(b"FLUSHALL\r\n")
        redis.recv(10)
    connection = http.client.HTTPConnection(f"{NET}.{PLACES[API]}", 8000, timeout=60)
    headers = {"content-type": "application/json"} | ({"authorization": f"Bearer {token}"} if token else {})
    connection.request(method, f"/api/v1{path}", json.dumps(body) if body is not None else None, headers)
    reply = connection.getresponse()
    text = reply.read()
    connection.close()
    answer = json.loads(text) if text else {}
    if reply.status >= 300:
        raise Refused(reply.status, answer.get("error", {}))
    return answer.get("data")


class Person:
    """Somebody with an account. Enters the password again when asked, as the portals do."""

    def __init__(self, email):
        self.email, self.secret, self.token = email, None, None

    def sign_in(self):
        answer = api("POST", "/auth/login", {"email": self.email, "password": PASSWORD})
        if answer["stage"] == "mfa_pending":
            answer = api("POST", "/auth/mfa/verify", {"code": new_code(self.secret)}, answer["access_token"])
        self.token = answer["access_token"]
        return self

    def set_up(self):
        code = docker("exec", f"{P}api", API, "mfa-setup-code", self.email).split()[-1]
        self.secret = self.ask("POST", "/me/mfa/setup", {"email_code": code, "password": PASSWORD})["secret"].replace(" ", "")
        self.token = self.ask("POST", "/me/mfa/confirm", {"code": new_code(self.secret)})["sign_in"]["access_token"]
        return self

    def ask(self, method, path, body=None, renew=True):
        try:
            return api(method, path, body, self.token)
        except Refused as error:
            if error.code == "CONFIRMATION_NEEDED":
                proof = {"password": PASSWORD} | ({"code": new_code(self.secret)} if self.secret else {})
                return api(method, path, {**(body or {}), "confirm": proof}, self.token)
            if error.status == 401 and renew:
                self.sign_in()
                return self.ask(method, path, body, renew=False)
            raise


def accepts(email):
    """The first administrator opens the link from the email and chooses a password. After a
    request that was repeated there are two, and only the newest counts."""
    page = f"http://{NET}.33:8025/api/v1/"

    def look():
        with DIRECT.open(page + "search?query=" + urllib.parse.quote(f'to:"{email}"')) as reply:
            newest = json.load(reply)["messages"][:1]
        if not newest:
            return False
        with DIRECT.open(page + f"message/{newest[0]['ID']}") as reply:
            link = re.search(r"#token=([A-Za-z0-9_-]+)", json.load(reply)["Text"])[1]
        try:
            api("POST", "/auth/invitation/accept", {"token": link, "password": PASSWORD})
            return True
        except Refused as error:
            if error.code != "INVALID_LINK":
                raise
            return False
    until(f"{email} accepts the invitation", look, 60) or sys.exit(1)
    return Person(email).sign_in()


def administrator():
    link = docker("exec", f"{P}api", API, "create-admin", "boss@platform.test")
    api("POST", "/auth/invitation/accept", {"token": re.search(r"#token=(\S+)", link)[1], "password": PASSWORD})
    return Person("boss@platform.test").sign_in().set_up()


# ------------------------------------------------------------------ real mail

def domain(customer, name):
    """The proof of ownership and the DNS are not what this is about."""
    node = sql("INSERT INTO infrastructure.mail_nodes (id, name, hostname) VALUES (uuidv7(), 'node01', 'mail.platform.test') "
               "ON CONFLICT (name) DO UPDATE SET hostname = excluded.hostname RETURNING id").split("\n")[0]
    ours = str(uuid.uuid4())
    at = call("x:Domain/set", {"create": {"new": {"name": name, "description": f"resellermail:{ours}"}}})["created"]["new"]["id"]
    sql(f"""INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, next_run_at, sending_since)
        VALUES ('{ours}', '{customer}', '{name}', 'active', now(), '{node}', '{at}', true, 'infinity', now())""")


def mailbox(boss, address, **more):
    made = boss.ask("POST", "/mailboxes", {"address": address, "password": PASSWORD, "quota_bytes": GB, **more})["id"]
    settled(address)
    return made


def settled(address):
    """The mail server has everything."""
    local, name = address.split("@")
    until(f"the mail server has {address}", lambda: sql(f"""SELECT 1 FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
        WHERE m.local_part = '{local}' AND d.name = '{name}' AND m.status = 'active' AND m.revision = m.applied_revision
          AND m.leased_until IS NULL AND m.password_hash IS NULL"""), 60)


def subjects(address):
    """What is in the inbox, or None if nobody may sign in."""
    server = imaplib.IMAP4_SSL(f"{NET}.11", 993, ssl_context=TLS, timeout=20)
    try:
        server.login(address, PASSWORD)
        count = int(server.select("INBOX", readonly=True)[1][0])
        if not count:
            return []
        parts = server.fetch(f"1:{count}", "(BODY[HEADER.FIELDS (SUBJECT)])")[1]
        return sorted(part[1].decode().split(":", 1)[1].strip() for part in parts if isinstance(part, tuple))
    except imaplib.IMAP4.error:
        return None
    finally:
        server.shutdown()


def send(sender, to, subject):
    """Whether our server takes it."""
    server = smtplib.SMTP_SSL(f"{NET}.11", 465, context=TLS, timeout=20)
    try:
        server.login(sender, PASSWORD)
        server.sendmail(sender, [to], f"From: {sender}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <{uuid.uuid4()}@selling.test>\r\n\r\nHello\r\n")
        return True
    except smtplib.SMTPException:
        return False
    finally:
        server.close()


def works(address, wanted=True, seconds=60):
    return until(f"{address} {'opens' if wanted else 'is closed'}", lambda: (subjects(address) is not None) == wanted, seconds)


# ------------------------------------------------------------------ the other portal

class Gate(http.server.ThreadingHTTPServer):
    """Between the other portal and our API. Loses an answer: the API has done it, and is killed."""
    daemon_threads = True

    def __init__(self):
        super().__init__((HOST, 0), Handing)
        self.port, self.lose, self.lost, self.lock = self.server_address[1], None, [], threading.Lock()
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, *_):
        pass


class Handing(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_POST(self):
        gate = self.server
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        name = f"{self.command} {re.sub(r'[0-9a-f-]{36}', 'ID', self.path)}"
        try:
            connection = http.client.HTTPConnection(f"{NET}.{PLACES[API]}", 8000, timeout=60)
            connection.request(self.command, self.path, body, {key: value for key, value in self.headers.items() if key.lower() not in ("host", "connection")})
            reply = connection.getresponse()
            text = reply.read()
        except OSError:
            self.close_connection = True
            return
        with gate.lock:
            mine = gate.lose == name
            if mine:
                gate.lose = None
                gate.lost.append((name, reply.status))
        if mine:
            kill(API)
            self.close_connection = True
            threading.Thread(target=again, args=(API,), daemon=True).start()
            return
        self.send_response_only(reply.status, reply.reason)
        for key, value in reply.getheaders():
            if key.lower() not in ("transfer-encoding", "content-length", "connection"):
                self.send_header(key, value)
        self.send_header("content-length", str(len(text)))
        self.end_headers()
        self.wfile.write(text)

    do_GET = do_PUT = do_DELETE = do_PATCH = do_POST

    def log_message(self, *_):
        pass


class Front:
    """The web server of the other portal, with its certificate. Hands each message on to the
    example. Can be away, or kill our worker before it gets the answer."""

    def __init__(self):
        self.at, self.victim, self.came = None, None, 0
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(f"{folder}/shop.crt", f"{folder}/shop.key")
        front = self

        class Hook(http.server.BaseHTTPRequestHandler):
            def setup(self):
                self.request = context.wrap_socket(self.request, server_side=True)
                super().setup()

            def do_POST(self):
                body = self.rfile.read(int(self.headers["content-length"]))
                front.came += 1
                status = 502
                if front.at:
                    request = urllib.request.Request(f"http://127.0.0.1:{front.at}{self.path}", body, dict(self.headers.items()))
                    try:
                        with DIRECT.open(request, timeout=10) as reply:
                            status = reply.status
                    except urllib.error.HTTPError as error:
                        status = error.code
                    except OSError:
                        pass
                if front.victim:
                    victim, front.victim = front.victim, None
                    kill(victim)
                    return
                self.send_response_only(status)
                self.send_header("content-length", "0")
                self.end_headers()

            def log_message(self, *_):
                pass

        class Quiet(http.server.ThreadingHTTPServer):
            daemon_threads = True

            def handle_error(self, *_):
                pass

        server = Quiet((HOST, 0), Hook)
        self.url = f"https://{SHOP}:{server.server_address[1]}/hooks/mail"
        threading.Thread(target=server.serve_forever, daemon=True).start()


class Shop:
    """The example, with a key and a secret."""

    def __init__(self, key):
        self.env = {"PATH": os.environ["PATH"], "SELLING_API": f"http://{HOST}:{gate.port}/api/v1", "SELLING_KEY": key,
                    "no_proxy": "*", "NO_PROXY": "*"}
        self.store, self.listener = f"{folder}/messages.db", None

    def run(self, *args, fails=False):
        done = subprocess.run(["python3", "scripts/selling-example.py", *args], env=self.env, capture_output=True, text=True, timeout=300)
        if bool(done.returncode) != fails:
            check(f"{' '.join(args)[:80]} {'is refused' if fails else 'works'}", done.stdout + done.stderr, "")
            sys.exit(1)  # nothing after this would say anything
        return (done.stderr if fails else done.stdout).strip()

    def listen(self, secret):
        self.listener = subprocess.Popen(["python3", "scripts/selling-example.py", "listen", "--port", "0", "--store", self.store],
                                         env=self.env | {"SELLING_SECRET": secret}, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        front.at = int(self.listener.stdout.readline().rsplit(":", 1)[1])

    def close(self):
        front.at = None
        if self.listener:
            self.listener.kill()
            self.listener.wait()

    def messages(self, kind=None):
        with sqlite3.connect(self.store, timeout=5) as store:
            found = [json.loads(body) for body, in store.execute("SELECT body FROM messages ORDER BY id")]
        store.close()
        return [one for one in found if kind in (None, one["kind"])]


# ------------------------------------------------------------------ what is tested

def sells():
    print("\nThe first customers")
    check("the example sees the plans", [line.split("\t")[1] for line in shop.run("plans").split("\n")], ["Large", "Small"])
    for number, name, first in (("K-1", "acme", "anna@acme.example.org"), ("K-2", "other", "otto@other.example.org")):
        id = shop.run("sell", "--number", number, "--name", name.title(), "--plan", plans["Small"], "--extra", "1", "--storage-gb", "5", "--administrator", first)
        companies[name] = {"id": id, "number": number, "boss": accepts(first)}
        domain(id, f"{name}.test")
    boss = companies["acme"]["boss"]
    mailbox(boss, "anna@acme.test")
    mailbox(boss, "ben@acme.test")
    mailbox(companies["other"]["boss"], "otto@other.test")
    check("its plan is what was bought", {name: value for name, value in json.loads(shop.run("show", "--number", "K-1")).items() if name in ("mailboxes", "storage_bytes", "from", "blocked", "use")},
          {"mailboxes": 3, "storage_bytes": 5 * GB, "from": "platform", "blocked": False, "use": {"mailboxes": 2, "storage_bytes": 2 * GB, "domains": 1}})
    mailbox(boss, "carl@acme.test")
    for name in ("dora", "emma"):
        try:
            boss.ask("POST", "/mailboxes", {"address": f"{name}@acme.test", "password": PASSWORD, "quota_bytes": GB})
            check(f"no place for {name}", "taken", "LIMIT_REACHED")
        except Refused as error:
            check(f"no place for {name}", error.code, "LIMIT_REACHED")
    check("real mail leaves", send("otto@other.test", "anna@acme.test", "first"))
    until("and arrives", lambda: subjects("anna@acme.test") == ["first"])
    again_id = shop.run("sell", "--number", "K-1", "--name", "Acme", "--plan", plans["Small"], "--extra", "1", "--storage-gb", "5", "--administrator", "anna@acme.example.org")
    check("the same order twice is one customer", (again_id, sql("SELECT count(*) FROM customer.customers WHERE external_id = 'K-1'")), (companies["acme"]["id"], "1"))


def money():
    print("\nNot paid, paid again, another plan")
    shop.run("block", "--number", "K-1")
    works("anna@acme.test", False)
    check("who has not paid sends nothing", send("anna@acme.test", "otto@other.test", "no"), False)
    check("mail to them is taken", send("otto@other.test", "anna@acme.test", "meanwhile"))
    answer = shop.run("change", "--number", "K-1", "--plan", plans["Large"])
    check("a change of the plan opens nothing", json.loads(answer)["blocked"])
    time.sleep(5)
    check("still closed", subjects("anna@acme.test"), None)
    shop.run("unblock", "--number", "K-1")
    works("anna@acme.test")
    until("everything is there, also of the time between", lambda: subjects("anna@acme.test") == ["first", "meanwhile"], 90)
    check("and sends again", send("anna@acme.test", "otto@other.test", "back"))

    before = shop.run("show", "--number", "K-1")
    answer = shop.run("change", "--number", "K-1", "--plan", plans["Small"], fails=True)
    check("a plan that is too small is refused with the reason", ("DOES_NOT_FIT" in answer, "mailboxes" in answer), (True, True))
    check("and nothing changed", shop.run("show", "--number", "K-1"), before)

    shop.run("end", "--number", "K-1")
    works("anna@acme.test", False)
    shop.run("end", "--number", "K-1")
    shop.run("change", "--number", "K-1", "--plan", plans["Small"], "--extra", "1", "--storage-gb", "5")
    works("anna@acme.test")
    check("after an end and a new plan the mail is there", subjects("anna@acme.test"), ["first", "meanwhile"])

    # Abuse is not a matter of money.
    id = companies["acme"]["id"]
    admin.ask("POST", f"/customers/{id}/suspend", {"reason": "abuse"})
    works("anna@acme.test", False)
    shop.run("block", "--number", "K-1")
    shop.run("unblock", "--number", "K-1")
    time.sleep(5)
    check("paying does not end a block for abuse", subjects("anna@acme.test"), None)
    admin.ask("POST", f"/customers/{id}/restore", {})
    works("anna@acme.test")


def lost():
    print("\nAnswers that get lost: our API has done it and is killed")
    for number, request in enumerate(("POST /api/v1/customers", "PUT /api/v1/customers/ID/plan", "POST /api/v1/customers/ID/first-administrator")):
        gate.lose, gate.lost = request, []
        name = f"L-{number}"
        id = shop.run("sell", "--number", name, "--name", name, "--plan", plans["Small"], "--administrator", f"p{number}@lost.example.org")
        ready(API)
        found = rows(f"SELECT c.id, (SELECT count(*) FROM billing.given_plans p WHERE p.customer_id = c.id) AS plans, "
                     f"(SELECT count(*) FROM identity.users u WHERE u.customer_id = c.id AND status <> 'deleted') AS people FROM customer.customers c WHERE external_id = '{name}'")
        check(f"{request}: lost, and there is one of each", (len(gate.lost), found), (1, [{"id": id, "plans": 1, "people": 1}]))
        accepts(f"p{number}@lost.example.org")
    for step, request in (("block", "PUT /api/v1/customers/ID/billing-block"), ("unblock", "DELETE /api/v1/customers/ID/billing-block"), ("end", "DELETE /api/v1/customers/ID/plan")):
        gate.lose, gate.lost = request, []
        shop.run(step, "--number", "L-0")
        ready(API)
        blocked = sql("SELECT billing_blocked_at IS NOT NULL FROM customer.customers WHERE external_id = 'L-0'")
        check(f"{request}: lost, and done", (len(gate.lost), blocked), (1, "f" if step == "unblock" else "t"))


def hear(kind, count=1, seconds=40):
    return until(f"{count} x {kind}", lambda: len(found := shop.messages(kind)) >= count and found, seconds)


def messages():
    print("\nMessages to the other portal")
    made = admin.ask("PUT", "/selling-webhook", {"url": front.url})
    secret = made["secret"]
    hidden.append(secret)
    shop.listen(secret)
    admin.ask("POST", "/selling-webhook/test", {})
    hear("test")
    id = companies["acme"]["id"]
    admin.ask("POST", f"/customers/{id}/suspend", {"reason": "abuse"})
    told = hear("customer.suspended")
    check("the example takes it with a right signature", (told[0]["customer"], told[0]["external_id"], told[0]["resource"]), (id, "K-1", {"kind": "customer", "id": id}))

    shop.close()
    admin.ask("POST", f"/customers/{id}/restore", {})
    box = mailbox(companies["other"]["boss"], "nina@other.test")
    until("they wait while the other portal is away", lambda: admin.ask("GET", "/selling-webhook")["receiver"]["waiting"] == 2)
    until("its problem is shown", lambda: [one["status"] for one in admin.ask("GET", "/selling-webhook/deliveries?state=waiting")] == [502, 502])
    began = time.monotonic()
    admin.ask("POST", "/auth/password/forgot", {"email": "otto@other.example.org"})
    until("emails leave meanwhile", lambda: sql("SELECT count(*) FROM identity.outgoing_emails WHERE status = 'queued'") == "0", 30)
    check("and do not wait for it", time.monotonic() - began < 15)
    shop.listen(secret)
    check("when it is back they come by themselves", bool(hear("customer.restored", seconds=100) and hear("mailbox.created", seconds=100)))
    check("the mailbox is named by its ID alone", [one["resource"] for one in shop.messages("mailbox.created")], [{"kind": "mailbox", "id": box}])

    print("      our worker is killed after the message has arrived and before it is noted")
    other, last = companies["other"]["id"], "SELECT state, attempts FROM infrastructure.webhook_messages ORDER BY id DESC LIMIT 1"
    front.victim, came = NOTIFIER, front.came
    admin.ask("POST", f"/customers/{other}/suspend", {"reason": "admin"})
    until("the worker is dead", lambda: docker("inspect", "-f", "{{.State.Running}}", short(NOTIFIER)) == "false")
    hear("customer.suspended", 2)
    check("nothing is noted", sql(last), "waiting|1")
    again(NOTIFIER)
    # It could still be on its way, so the next one waits two minutes.
    until("it goes out again", lambda: sql(last) == "delivered|2", 150)
    check("came twice, and the example has it once", (front.came - came, len([one for one in shop.messages("customer.suspended") if one["customer"] == other])), (2, 1))
    admin.ask("POST", f"/customers/{other}/restore", {})

    new = admin.ask("POST", "/selling-webhook/secret", {})["secret"]
    hidden.append(new)
    for which in (secret, new):
        shop.close()
        shop.listen(which)
        count = len(shop.messages("test"))
        admin.ask("POST", "/selling-webhook/test", {})
        hear("test", count + 1)
    check("for a day both secrets are right", True)
    shop.close()
    shop.listen("whsec_wrong")
    test = admin.ask("POST", "/selling-webhook/test", {})["id"]
    until("with a wrong one the example refuses it", lambda: [one["status"] for one in admin.ask("GET", "/selling-webhook/deliveries?limit=1") if one["id"] == test] == [400])
    shop.close()
    shop.listen(new)
    bodies = json.dumps(shop.messages())
    check("no name and no address in any message", re.findall(r"acme|other|anna|nina|@", bodies, re.I), [])


def reseller():
    print("\nA reseller")
    id = shop.run("sell-reseller", "--number", "R-1", "--name", "North", "--plan", plans["Small"], "--mailboxes", "10", "--storage-gb", "20", "--administrator", "nora@north.example.org")
    check("twice is one", shop.run("sell-reseller", "--number", "R-1", "--name", "North", "--plan", plans["Small"], "--mailboxes", "10", "--storage-gb", "20"), id)
    nora = accepts("nora@north.example.org")
    below = nora.ask("POST", "/customers", {"name": "Below"})["id"]
    share = nora.ask("PUT", f"/customers/{below}/share", {"mailboxes": 2, "storage_bytes": 4 * GB})
    check("the reseller gives a share", (share["from"], share["mailboxes"], nora.ask("GET", f"/resellers/{id}/total")["given"]), ("reseller", 2, {"mailboxes": 2, "storage_bytes": 4 * GB}))
    if front.at:
        check("the other portal hears of it", [one["customer"] for one in hear("customer.share_given") or []], [below])
        check("and not of the total, which it gave itself", shop.messages("reseller.total_given"), [])
    domain(below, "below.test")
    admin.ask("POST", "/users", {"email": "bea@below.example.org", "display_name": "Bea", "role": "CUSTOMER_ADMIN", "tenant": {"kind": "customer", "id": below}})
    mailbox(accepts("bea@below.example.org"), "bea@below.test")
    answer = shop.run("sell-reseller", "--number", "R-1", "--name", "North", "--plan", plans["Small"], "--mailboxes", "1", "--storage-gb", "20", fails=True)
    check("not less than was given away", "DOES_NOT_FIT" in answer)
    api("PUT", f"/resellers/{id}/billing-block", None, shop.env["SELLING_KEY"])
    try:
        nora.ask("PUT", f"/customers/{below}/share", {"mailboxes": 3, "storage_bytes": 4 * GB})
        check("a reseller that has not paid gives nothing more", "taken", "UNPAID")
    except Refused as error:
        check("a reseller that has not paid gives nothing more", error.code, "UNPAID")
    check("and its customers go on", subjects("bea@below.test"), [])
    api("DELETE", f"/resellers/{id}/billing-block", None, shop.env["SELLING_KEY"])


def nightly():
    print("\nThe comparison each night")
    small = {"plan": plans["Small"], "extra_mailboxes": 1, "storage_bytes": 5 * GB, "paid": True}
    bought = {"K-1": small | {"name": "Acme"}, "K-2": small | {"name": "Other"}, "K-3": small | {"name": "Third"}}
    with open(f"{folder}/bought.json", "w") as file:
        json.dump(bought, file)
    compare = lambda: shop.run("compare", "--list", f"{folder}/bought.json").split("\n")
    compare()
    check("a second time nothing of ours differs", [line for line in compare() if line.startswith("K-")], [])
    # As after a restore: what was told since is lost.
    shop.run("block", "--number", "K-1")
    shop.run("end", "--number", "K-2")
    sql("UPDATE customer.customers SET external_id = NULL WHERE external_id = 'K-3'")
    check("it finds and repairs what was lost", sorted(line for line in compare() if line.startswith("K-")),
          ["K-1: opened again", "K-2: had another plan, put right", "K-3: was missing, made again"])
    works("anna@acme.test")
    works("otto@other.test")
    shop.run("sell", "--number", "X-9", "--name", "Nobody", "--plan", plans["Small"])
    check("whoever is not in the list is only reported", ["X-9: is there, but not in our list. Somebody has to look"], [line for line in compare() if line.startswith("X-9")])
    check("and not blocked", json.loads(shop.run("show", "--number", "X-9"))["blocked"], False)


def private():
    print("\nWhat the programs wrote down")
    words = "|".join(map(re.escape, [PASSWORD, ADMIN, shop.env["SELLING_KEY"][8:], *(one.removeprefix("whsec_") for one in hidden), *keys.values()]))
    for name in (API, WORKER, NOTIFIER, BILLING):
        done = subprocess.run(["docker", "logs", short(name)], capture_output=True, text=True)
        text = done.stdout + done.stderr
        found = re.search(f".*({words}|#token=|/hooks/mail).*", text)
        check(f"{name} writes no secret, no link and no address of the other portal", found and found[0][:400], None)
        check(f"{name} did not panic", "panicked" in text, False)
    found = sql("SELECT string_agg(a::text, ' ') FROM audit.audit_logs a")
    check("nor does the audit log", re.findall(f"{words}|/hooks/mail", found), [])


PARTS = ("sells", "money", "lost", "messages", "reseller", "nightly")


def main():
    global admin, gate, front, shop
    up()
    gate, front = Gate(), Front()
    admin = administrator()
    for name, mailboxes in (("Small", 2), ("Large", 20)):
        plans[name] = admin.ask("POST", "/plans", {"name": name, "mailboxes": mailboxes, "storage_bytes": GB, "domains": 1, "forwarders": 5,
                                                   "aliases": 5, "api_access": False})["id"]
    # Exactly what docs/19 says.
    made = admin.ask("POST", "/api-keys", {
        "name": "Shop", "permissions": ["plans:assign", "billing:read", "customers:read", "customers:manage", "resellers:read", "resellers:manage"],
        "networks": [f"{HOST}/32"], "password": PASSWORD, "code": new_code(admin.secret),
        "expires_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 300 * 86400))})
    shop = Shop(made["key"])
    wanted = os.environ.get("ONLY", ",".join(PARTS)).split(",")
    for part in PARTS:
        # The others need the customers of the first.
        if part in wanted or part == "sells":
            began = time.monotonic()
            globals()[part]()
            print(f"      {part}: {time.monotonic() - began:.0f} s", flush=True)
    private()
    print(f"\n{len(failed)} FAILED: {failed}" if failed else "\nall fine")
    sys.exit(bool(failed))


if __name__ == "__main__":
    if sys.argv[1:] == ["down"]:
        down()
        sys.exit()
    folder, shop, plans, companies = tempfile.mkdtemp(), None, {}, {}
    try:
        main()
    finally:
        shop and shop.close()
        if not os.environ.get("KEEP"):
            down()
            shutil.rmtree(folder, ignore_errors=True)
