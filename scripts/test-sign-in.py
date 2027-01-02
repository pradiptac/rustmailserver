#!/usr/bin/env python3
"""The stricter sign-in from end to end: a company asks for two-step sign-in and allows only its
networks, owners set it up or are locked out, and our processes are killed at every step of it.
With our own programs, a real mail server, the gateway and the proxy.

    python3 scripts/test-sign-in.py            starts all, tests, removes all
    KEEP=yes python3 scripts/test-sign-in.py   they stay, for a look; `down` removes them
    ONLY=kills python3 scripts/test-sign-in.py one part: rule, networks, kills, changes, portal

Nothing plays the mail server here. A gate between it and our programs hands every request on, and
kills the program that sent it, just before or just after the mail server has done it.

Uses the images PLATFORM_IMAGE (resellermail/platform:dev) and, with BINARIES=<folder>, newer
programs from there. Containers of its own, named after SIGN_IN_PREFIX (sign-in-), in two networks
with addresses for documentation: whoever connects by one is in the office, by the other at home."""

import base64, concurrent.futures, datetime, email, email.policy, hashlib, hmac, http.client, http.server, imaplib, json, os, poplib
import re, secrets, shutil, smtplib, socket, ssl, struct, subprocess, sys, tempfile, threading, time, urllib.parse, urllib.request, uuid

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
os.chdir(ROOT)
P = os.environ.get("SIGN_IN_PREFIX", "sign-in-")
NETS = {"office": os.environ.get("SIGN_IN_OFFICE", "203.0.113"), "home": os.environ.get("SIGN_IN_HOME", "198.51.100")}
NET = NETS["office"]
IMAGE, BINARIES = os.environ.get("PLATFORM_IMAGE", "resellermail/platform:dev"), os.environ.get("BINARIES")
API, WORKER, USAGE, NOTIFIER, MONITOR = (f"resellermail-{name}" for name in (
    "api", "provisioning-worker", "usage-worker", "notification-worker", "monitoring-worker"))
PLACES = {"mail": 11, "pg": 31, "redis": 32, "mailpit": 33, API: 40, WORKER: 41, NOTIFIER: 42, MONITOR: 43, USAGE: 44,
          "gateway": 50, "dns": 53, "traefik": 51}
HOST, GATEWAY = f"{NET}.1", f"{NET}.{PLACES['gateway']}"
PASSWORD, ANOTHER, THIRD = "orbit-lantern-violet-42", "harbor-copper-meadow-19", "saddle-amber-canyon-73"
ADMIN, EVENTS = secrets.token_hex(16), secrets.token_hex(24)
SIGNING = subprocess.run("openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A", shell=True, check=True, capture_output=True, text=True).stdout
WEBMAIL, ZONE = "webmail.platform.test", "brands.test"
DOMAINS = ("rule.test", "networks.test", "kills.test", "changes.test", "portal.test")
WAYS = ("imap", "pop3", "smtp", "jmap", "dav", "webmail")
# What an app password opens that was made while the company asks for two-step sign-in.
PROGRAMS = ["dav", "imap", "pop3", "smtp"]
ALL = sorted(WAYS)
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE
DIRECT = urllib.request.build_opener(urllib.request.ProxyHandler({}))
failed, keys, codes_used, told = [], {}, {}, set()
os.environ |= {"STALWART_URL": f"http://{NET}.11:8080", "STALWART_RECOVERY_PASSWORD": ADMIN, "STALWART_NODE": "node01",
               "STALWART_HOSTNAME": "mail.platform.test", "STALWART_EVENT_SECRET": EVENTS}
sys.path.insert(0, "scripts")
from stalwart_bootstrap import call, provide  # noqa: E402


def check(what, value, wanted=True):
    good = value == wanted
    print(f"{'ok   ' if good else 'FAIL '} {what}" + ("" if good else f": {value!r:.900} instead of {wanted!r:.700}"), flush=True)
    if not good:
        failed.append(what)
    return good


def note(text):
    print(f"      {text}", flush=True)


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


def sql(text):
    return docker("exec", "-i", f"{P}pg", "psql", "-h", "127.0.0.1", "-U", "postgres", "-v", "ON_ERROR_STOP=1",
                  "-qtA", "resellermail_platform", input=text)


def rows(text):
    return json.loads(sql(f"SELECT coalesce(json_agg(r), '[]') FROM ({text}) r"))


def down():
    names = docker("ps", "-aq", "--filter", f"name=^{P}").split()
    names and docker("rm", "-fv", *names, check=False)
    for place in NETS:
        docker("network", "rm", f"{P}{place}", check=False)


def container(name, *options, both=False, image, command=()):
    """With a fixed address, if `both` also in the network of those who are at home."""
    number = PLACES[name]
    docker("create", "--name", P + name.removeprefix("resellermail-"), "--cpus", "1", "--memory", "1g", "--network", f"{P}office",
           "--ip", f"{NET}.{number}", *options, image, *command)
    if both:
        docker("network", "connect", "--ip", f"{NETS['home']}.{number}", f"{P}home", P + name.removeprefix("resellermail-"))
    docker("start", P + name.removeprefix("resellermail-"))


def program(name, *args):
    """The settings of one of ours. It refuses to start with a secret of another one."""
    ours = {
        "RM__ENVIRONMENT": "development", "RM__HTTP__METRICS_BIND": "0.0.0.0:9000",
        "RM__DATABASE__URL": f"postgres://platform_app:test@{NET}.31/resellermail_platform",
        "RM__PORTALS__ADMIN_URL": f"http://admin.{ZONE}", "RM__PORTALS__RESELLER_URL": f"http://reseller.{ZONE}",
        "RM__PORTALS__CUSTOMER_URL": f"http://customer.{ZONE}", "RM__PORTALS__BRAND_URL": "http://{brand}." + ZONE,
        "RM__PORTALS__WEBMAIL_URL": f"http://{WEBMAIL}", "RM__PORTALS__BRAND_WEBMAIL_URL": "http://{brand}-mail." + ZONE,
    }
    node = "RM__MAIL_NODES__NODE01__"
    if args == ("migrate",):
        ours["RM__DATABASE__MIGRATION_URL"] = f"postgres://platform_owner:test@{NET}.31/resellermail_platform"
        return ours
    if name in gates:
        ours |= {f"{node}BASE_URL": f"http://{HOST}:{gates[name].port}", f"{node}HOSTNAME": "mail.platform.test",
                 f"{node}API_KEY": keys["QUEUE_KEY" if name == API else "API_KEY"],
                 "RM__MAILBOXES__ENCRYPTION_KEYS": f"m:{base64.b64encode(bytes([2] * 32)).decode()}"}
    if name in (API, NOTIFIER, MONITOR):
        ours["RM__EMAILS__ENCRYPTION_KEYS"] = f"a:{base64.b64encode(bytes(32)).decode()}"
    if name == API:
        ours |= {"RM__REDIS__URL": f"redis://{NET}.32/0", "RM__AUTH__SIGNING_KEY": SIGNING,
                 "RM__AUTH__ENCRYPTION_KEYS": f"b:{base64.b64encode(bytes([1] * 32)).decode()}",
                 "RM__HTTP__TRUSTED_PROXIES": f"{NET}.{PLACES['traefik']}/32"}
    elif name == WORKER:
        ours |= {key: value for key, value in keys.items() if key.startswith("RM__ABSENCE")}
    elif name == MONITOR:
        ours |= {f"{node}BASE_URL": f"http://{NET}.11:8080", f"{node}HOSTNAME": "mail.platform.test",
                 f"{node}API_KEY": keys["MONITOR_KEY"], f"{node}EVENT_SECRET": EVENTS,
                 f"{node}REPORTS_KEY": keys["REPORTS_KEY"], f"{node}CERTIFICATE_ADDRESS": f"{NET}.11:993"}
    elif name == NOTIFIER:
        ours |= {"RM__SMTP__HOST": f"{NET}.33", "RM__SMTP__PORT": "1025", "RM__SMTP__TLS": "none",
                 "RM__SMTP__FROM": "ResellerMail <no-reply@platform.test>"}
    elif name == USAGE:
        ours |= {"RM__WEBMAIL__SERVER_URL": "http://webmail:3000", "RM__WEBMAIL__MAIL_URL": "http://webmail-gateway:8080",
                 **{f"RM__WEBMAIL__{part.upper()}_DIR": f"/lists/{part}" for part in ("config", "proxy", "domains")}}
    return ours


def options(name, *args):
    given = [part for key, value in program(name, *args).items() for part in ("-e", f"{key}={value}")]
    if BINARIES:
        given += ["-v", f"{os.path.abspath(BINARIES)}/{name}:/usr/local/bin/{name}:ro"]
    return given + (["-v", f"{folder}:/lists"] if name == USAGE else [])


def start(name):
    container(name, *options(name), both=name == API, image=IMAGE, command=[name])
    ready(name)


def ready(name):
    page = f"http://{NET}.{PLACES[name]}:8000/health/"
    if not until(name, lambda: open_page(page + "ready") or open_page(page + "live"), 40):
        sys.exit(docker("logs", "--tail", "20", P + name.removeprefix("resellermail-")))


def stop(name):
    docker("kill", P + name.removeprefix("resellermail-"), check=False)


def again(name):
    """Starts one that was killed."""
    docker("start", P + name.removeprefix("resellermail-"))
    ready(name)


def run(*args):
    if args == ("migrate",):
        return docker("run", "--rm", "--network", f"{P}office", *options(API, *args), IMAGE, API, *args)
    return docker("exec", f"{P}api", API, *args)


def open_page(url):
    try:
        with DIRECT.open(url, timeout=2) as reply:
            return reply.status == 200
    except OSError:
        return False


def server_ready():
    until("the mail server", lambda: open_page(f"http://{NET}.11:8080/healthz/live"), 90) or sys.exit(docker("logs", "--tail", "20", f"{P}mail"))


def bootstrap(*command):
    done = subprocess.run(["python3", "scripts/stalwart_bootstrap.py", *command], capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"{command}: {done.stdout[-1500:]}{done.stderr[-1500:]}")
    return done.stdout


class Gate(http.server.ThreadingHTTPServer):
    """Between one of our programs and the mail server. Hands on what comes, byte for byte, and can
    kill the program at a request: before the mail server sees it, or after it has done it. Or it
    holds the request back while something else happens."""
    daemon_threads = True

    def __init__(self, victim):
        super().__init__((HOST, 0), Handing)
        self.victim, self.port, self.lock = victim, self.server_address[1], threading.Lock()
        self.rest()
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def rest(self):
        self.about, self.at, self.after, self.seen, self.dead = None, 0, False, [], threading.Event()
        self.held = self.go_on = None
        return self

    def wait(self, about, at, after):
        """Kill at request number `at` that is `about` this one, counted from now."""
        with self.lock:
            self.rest()
            self.about, self.at, self.after = about, at, after

    def hold(self, about):
        """Until `go_on` is set. `held` says that there is one."""
        self.wait(about, 1, False)
        self.held, self.go_on = threading.Event(), threading.Event()

    def watch(self, about):
        self.wait(about, 0, False)

    def handle_error(self, *_):
        pass  # the one who asked was killed


def what(path, body):
    """A short name of a request, without anything secret. Nothing for one that only reads."""
    if path != "/jmap/":
        return path
    methods = [one[0] for one in json.loads(body)["methodCalls"]]
    return ", ".join(name for name in methods if name.endswith("/set"))


class Handing(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_POST(self):
        gate = self.server
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        name = self.command == "POST" and what(self.path, body)
        with gate.lock:
            mine = bool(gate.about and name and gate.about(body.decode(errors="replace")))
            if mine:
                gate.seen.append(name)
            last = mine and len(gate.seen) == gate.at
            after = gate.after
            held, go_on = gate.held, gate.go_on
        if last and held:
            held.set()
            go_on.wait(60)
            last = False
        if last and not after:
            return self.kill(gate)
        connection = http.client.HTTPConnection(f"{NET}.11", 8080, timeout=60)
        connection.request(self.command, self.path, body, {key: value for key, value in self.headers.items() if key.lower() not in ("host", "connection")})
        reply = connection.getresponse()
        text = reply.read()
        connection.close()
        if last:
            return self.kill(gate)
        self.send_response_only(reply.status, reply.reason)
        for key, value in reply.getheaders():
            if key.lower() not in ("transfer-encoding", "content-length", "connection"):
                self.send_header(key, value)
        self.send_header("content-length", str(len(text)))
        self.end_headers()
        self.wfile.write(text)

    do_GET = do_PUT = do_DELETE = do_POST

    def kill(self, gate):
        stop(gate.victim)
        gate.dead.set()
        self.close_connection = True

    def log_message(self, *_):
        pass


def up():
    down()
    for place, net in NETS.items():
        docker("network", "create", "--subnet", f"{net}.0/24", f"{P}{place}")
    gates.update({name: Gate(name) for name in (API, WORKER)})
    container("pg", "--network-alias", "postgres", "--tmpfs", "/var/lib/postgresql", "-e", "POSTGRES_PASSWORD=test",
              "-e", "PLATFORM_OWNER_PASSWORD=test", "-e", "PLATFORM_APP_PASSWORD=test", "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
              "-v", f"{os.getcwd()}/infrastructure/postgres/init.sh:/docker-entrypoint-initdb.d/init.sh:ro",
              image="postgres:18", command=["-c", "fsync=off", "-c", "max_connections=300"])
    container("redis", image="redis:8")
    # The providers of all other people. What is for a mailbox of ours goes on to our server.
    container("mailpit", "--hostname", "mx.provider.test", "-e", f"MP_SMTP_RELAY_HOST={NET}.11", "-e", "MP_SMTP_RELAY_PORT=25",
              "-e", "MP_SMTP_RELAY_MATCHING=@(" + "|".join(DOMAINS).replace(".", r"\.") + ")$", image="axllent/mailpit:v1.35.1")
    until("PostgreSQL", lambda: "accepting" in docker("exec", f"{P}pg", "pg_isready", "-h", "127.0.0.1", check=False))
    sql("CREATE ROLE stalwart_node01 LOGIN PASSWORD 'test'")
    sql("CREATE DATABASE stalwart_mail_node01 OWNER stalwart_node01")
    # Knows nobody. Otherwise the mail server waits for answers about each sender that never come.
    with open(f"{folder}/Corefile", "w") as file:
        file.write(". {\n  template ANY ANY {\n    rcode NXDOMAIN\n  }\n}\n")
    os.chmod(folder, 0o755)
    container("dns", "-v", f"{folder}/Corefile:/Corefile:ro", image="coredns/coredns:1.12.0", command=["-conf", "/Corefile"])
    container("mail", "--init", "--dns", f"{NET}.{PLACES['dns']}", "--hostname", "mail.platform.test", "--network-alias", "stalwart", "-e", "STALWART_DB_PASSWORD=test",
              "-e", f"STALWART_RECOVERY_ADMIN=recovery:{ADMIN}", both=True, image="resellermail/stalwart:1.3.2-agpl")
    server_ready()
    bootstrap("init")
    docker("restart", f"{P}mail")
    server_ready()
    # As scripts/add-node.sh does. Nothing leaves this machine.
    for command in (["limits"], ["sending"], ["bans", HOST, *(f"{NET}.{number}" for number in PLACES.values() if number != PLACES["gateway"])], ["webmail"],
                    ["visitors", GATEWAY], ["phones", "off", GATEWAY], ["own-domain"], ["relay", f"{NET}.33:1025"],
                    ["events", f"http://{NET}.43:8000/hooks/mail-events/node01"],
                    ["mail-log", f"http://{NET}.43:8000/hooks/mail-log/node01"], ["peers"]):
        bootstrap(*command)
    soon = {"@type": "Custom", "intervals": {"0": {"duration": 2000}}}
    provide("MtaDeliverySchedule", "local", {"retry": soon, "expiry": {"@type": "Ttl", "expire": 3_600_000}})
    provide("MtaInboundThrottle", "Sender IP throttle", {"enable": False}, by="description")
    made = bootstrap("create-keys") + bootstrap("create-absence-keys", HOST, f"{NET}.41")
    keys.update((name.removeprefix("STALWART_"), key) for name, key in (line.split("=", 1) for line in made.split() if "=" in line))
    docker("restart", f"{P}mail")
    server_ready()
    run("migrate")
    for part in ("config", "proxy", "domains"):
        os.mkdir(f"{folder}/{part}")
        os.chmod(f"{folder}/{part}", 0o777)
    # As in infrastructure/traefik/portals.yml, for the API behind a brand and a portal.
    with open(f"{folder}/proxy/portals.yml", "w") as file:
        json.dump({"http": {
            "routers": {"api": {"rule": f"HostRegexp(`^[a-z0-9-]+\\.{ZONE}$`) && PathPrefix(`/api/v1/`)", "entryPoints": ["web"], "service": "api"}},
            "services": {"api": {"loadBalancer": {"servers": [{"url": f"http://{NET}.40:8000"}]}}}}}, file)
    for name in (API, MONITOR, USAGE, NOTIFIER, WORKER):
        start(name)
    until("the lists of the gateway", lambda: os.listdir(f"{folder}/domains") and len(os.listdir(f"{folder}/proxy")) > 1)
    container("gateway", "--network-alias", "webmail-gateway", "-e", "NODE01=stalwart", "-e", "NODE02=", "-e", f"GATEWAY={GATEWAY}",
              "--read-only", "--cap-drop", "ALL", "-v", f"{os.getcwd()}/infrastructure/webmail/gateway:/usr/local/etc/haproxy:ro",
              "-v", f"{folder}/domains:/domains:ro", image=os.environ.get("IMAGE_HAPROXY", "haproxy:3.2"))
    container("traefik", "-v", f"{folder}/proxy:/etc/traefik/dynamic:ro", both=True, image=os.environ.get("IMAGE_TRAEFIK", "traefik:v3.6"),
              command=["--providers.file.directory=/etc/traefik/dynamic", "--entryPoints.web.address=:8080",
                       "--global.checkNewVersion=false", "--global.sendAnonymousUsage=false"])
    until("the proxy", lambda: request(f"http://{NET}.51:8080", "GET", "/api/v1/me", headers={"Host": f"customer.{ZONE}"}, patient=True)[0] == 401)


# ------------------------------------------------------------------ people of the portals

def request(at, method, path, body=None, headers=None, timeout=60, patient=False):
    """Status, headers and what was said."""
    url = urllib.parse.urlsplit(at)
    connection = http.client.HTTPConnection(url.hostname, url.port, timeout=timeout)
    try:
        connection.request(method, path, body.encode() if isinstance(body, str) else body, headers or {})
        reply = connection.getresponse()
        text = reply.read()
    except OSError:
        if patient:
            return 0, {}, b""
        raise
    finally:
        connection.close()
    return reply.status, {name.lower(): value for name, value in reply.getheaders()}, text


def totp(secret, steps=0):
    digest = hmac.new(base64.b32decode(secret.replace(" ", "")), struct.pack(">Q", int(time.time()) // 30 + steps), hashlib.sha1).digest()
    at = digest[19] & 15
    return f"{(struct.unpack('>I', digest[at:at + 4])[0] & 0x7fffffff) % 1000000:06}"


def new_code(secret):
    """The portals take each code once. Waits for the next one if need be."""
    while codes_used.get(secret) == int(time.time()) // 30:
        time.sleep(0.5)
    codes_used[secret] = int(time.time()) // 30
    return totp(secret)


class Refused(Exception):
    def __init__(self, status, error):
        super().__init__(f"{status} {error.get('code')}: {error.get('message')}")
        self.status, self.code, self.message = status, error.get("code"), error.get("message")


def api(method, path, body=None, place="office", host=None, **headers):
    """One request to our API: data and headers. With `host` through the proxy."""
    # We look far more often than a person may.
    with socket.create_connection((f"{NET}.32", 6379), timeout=5) as redis:
        redis.sendall(b"FLUSHALL\r\n")
        redis.recv(10)
    at = f"http://{NETS[place]}.{PLACES['traefik']}:8080" if host else f"http://{NETS[place]}.{PLACES[API]}:8000"
    headers = {name: value for name, value in headers.items() if value} | {"content-type": "application/json"} | ({"Host": host} if host else {})
    status, more, text = request(at, method, f"/api/v1{path}", json.dumps(body) if body is not None else None, headers)
    answer = json.loads(text) if text else {}
    if status >= 300:
        raise Refused(status, answer.get("error", {}))
    return answer.get("data"), more


def refused(ask, *args, **more):
    """The code of the refusal, or `taken`."""
    try:
        ask(*args, **more)
        return "taken"
    except Refused as error:
        return error.code


class Person:
    """Somebody with an account. Enters the password again when asked, as the portals do."""

    def __init__(self, email, password=PASSWORD, secret=None, host=None, place="office"):
        self.email, self.password, self.secret, self.host, self.place, self.token = email, password, secret, host, place, None

    def sign_in(self, place=None, host=None):
        where = {"place": place or self.place, "host": host or self.host}
        answer, _ = api("POST", "/auth/login", {"email": self.email, "password": self.password}, **where)
        self.token = answer["access_token"]
        if answer["stage"] == "mfa_pending":
            answer, _ = api("POST", "/auth/mfa/verify", {"code": new_code(self.secret)}, authorization=f"Bearer {self.token}", **where)
            self.token = answer["access_token"]
        return answer["stage"]

    def set_up(self):
        code = run("mfa-setup-code", self.email).split()[-1]
        self.secret = self.ask("POST", "/me/mfa/setup", {"email_code": code, "password": self.password})["secret"].replace(" ", "")
        self.token = self.ask("POST", "/me/mfa/confirm", {"code": new_code(self.secret)})["sign_in"]["access_token"]
        return self

    def ask(self, method, path, body=None, place=None, renew=True):
        where = {"place": place or self.place, "host": self.host, "authorization": f"Bearer {self.token}"}
        try:
            return api(method, path, body, **where)[0]
        except Refused as error:
            if error.code == "CONFIRMATION_NEEDED":
                proof = {"password": self.password} | ({"code": new_code(self.secret)} if self.secret else {})
                return api(method, path, {**(body or {}), "confirm": proof}, **where)[0]
            if error.status == 401 and renew and error.code not in ("NETWORK_NOT_ALLOWED", "INVALID_CREDENTIALS"):
                self.sign_in()
                return self.ask(method, path, body, place, renew=False)
            raise


def administrator():
    email = "sign-in@platform.test"
    link = run("create-admin", email)
    api("POST", "/auth/invitation/accept", {"token": re.search(r"#token=(\S+)", link)[1], "password": PASSWORD})
    person = Person(email)
    person.sign_in()
    return person.set_up()


def letters(to, subject="", since=0):
    """What the other providers got for somebody, newest first."""
    status, _, text = request(f"http://{NET}.33:8025", "GET", "/api/v1/search?limit=200&query=" + urllib.parse.quote(f'to:"{to}"'))
    found = [one for one in json.loads(text)["messages"] if subject in one["Subject"] and any(to == at["Address"] for at in one["To"])]
    return found[:len(found) - since] if since else found


def letter(to, subject):
    """The text of the newest one."""
    found = until(f"a letter to {to}: {subject}", lambda: letters(to, subject), 70)
    return found and json.loads(request(f"http://{NET}.33:8025", "GET", f"/api/v1/message/{found[0]['ID']}")[2])["Text"]


def token_in(text):
    return re.search(r"#token=([A-Za-z0-9_-]+)", text)[1]


def remind():
    """The worker looks each minute, and when it starts."""
    docker("restart", "-t", "1", f"{P}notification-worker")
    ready(NOTIFIER)


class Company:
    """A customer with its domain and its administrator. The proof of ownership, the DNS and the
    subscription are not what this is about."""

    def __init__(self, name, reseller=None):
        self.domain = f"{name}.test"
        self.id = admin.ask("POST", "/customers", {"name": name.title(), "reseller": reseller, "contact_email": f"office@{name}.example.org"})["id"]
        sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{self.id}'")
        node = sql("INSERT INTO infrastructure.mail_nodes (id, name, hostname) VALUES (uuidv7(), 'node01', 'mail.platform.test') "
                   "ON CONFLICT (name) DO UPDATE SET hostname = excluded.hostname RETURNING id").split("\n")[0]
        ours = str(uuid.uuid4())
        at = call("x:Domain/set", {"create": {"new": {"name": self.domain, "description": f"resellermail:{ours}"}}})["created"]["new"]["id"]
        sql(f"""INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, next_run_at, sending_since)
            VALUES ('{ours}', '{self.id}', '{self.domain}', 'active', now(), '{node}', '{at}', true, 'infinity', now())""")
        self.boss = self.person("boss")
        until(f"the gateway knows {self.domain}", lambda: any(
            self.domain in open(f"{folder}/domains/{name}").read() for name in os.listdir(f"{folder}/domains")), 30)

    def person(self, name):
        email = f"{name}@{self.domain.replace('.test', '')}.example.org"
        admin.ask("POST", "/users", {"email": email, "display_name": name.title(), "role": "CUSTOMER_ADMIN", "tenant": {"kind": "customer", "id": self.id}})
        api("POST", "/auth/invitation/accept", {"token": token_in(letter(email, "")), "password": PASSWORD})
        person = Person(email)
        person.sign_in()
        return person

    def mailbox(self, name, private=None, **more):
        body = {"address": f"{name}@{self.domain}", "quota_bytes": 200 << 20, "allowed": {"imap": True, "pop3": True, "sending": True},
                **({"invite": {"email": private}} if private else {"password": PASSWORD}), **more}
        box = Box(self.boss.ask("POST", "/mailboxes", body)["id"], body["address"])
        if private:
            # As the owner does it: the invitation goes to the private address, which stays known.
            link = token_in(letter(private, ""))
            api("POST", "/mailbox-password/set", {"token": link, "password": PASSWORD, "keep_recovery": True})
            sql(f"""UPDATE mail.mailbox_recovery SET confirmed_at = now() - interval '40 days', usable_from = now() - interval '33 days'
                    WHERE mailbox_id = '{box.id}'""")
        box.settled()
        return box

    def rule(self, days, networks=()):
        return self.boss.ask("PUT", f"/customers/{self.id}/sign-in-rules/mailboxes", {"two_step_days": days, "networks": list(networks)})

    def state(self):
        found = self.boss.ask("GET", f"/customers/{self.id}/sign-in-rules/mailboxes")
        return {name: found[name] for name in ("set_up", "missing", "locked", "exempt")}


def knows(column):
    """Whether these programs are so new that they have it. Without it the test does without what belongs to it."""
    return sql(f"SELECT count(*) FROM information_schema.columns WHERE table_schema = 'mail' AND table_name = 'mailboxes' AND column_name = '{column}'") == "1"


def time_passes(*boxes, reminded=True):
    """The date has come, a day after the last reminder. Only that changes, as if time had passed: no
    trigger takes it for a new rule."""
    ids = ", ".join(f"'{box.id}'" for box in boxes)
    told = "two_step_told = coalesce(two_step_told, 1), two_step_told_at = now() - interval '25 hours'," if knows("two_step_told_at") and reminded else ""
    sql(f"""SET session_replication_role = replica;
            UPDATE mail.mailboxes SET two_step_due_at = now() - interval '1 second', {told} next_run_at = now() WHERE id IN ({ids})""")


# ------------------------------------------------------------------ mailboxes and their owners

class Box:
    def __init__(self, id, address):
        self.id, self.address, self.apps = id, address, {}

    def row(self):
        return rows(f"""SELECT m.*, d.name AS domain, m.local_part || '@' || d.name AS address, s.mailbox_id IS NOT NULL AS own, s.step, s.place_until,
                               s.removing, s.made, mail.networks_of(m.customer_id, m.networks_exempt) AS networks
                        FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id LEFT JOIN mail.mailbox_security s ON s.mailbox_id = m.id
                        WHERE m.id = '{self.id}'""")[0]

    def settled(self, seconds=60):
        """The mail server has everything, and nobody works on it any more."""
        def look():
            row = self.row()
            busy = row["revision"] != row["applied_revision"] or row["password_hash"] or row["leased_until"] or row["place_until"] \
                or row["removing"] or row["step"] in ("confirmed", "removing") or row["revoke_requested_at"] or row["status"] == "provisioning"
            return None if busy else row
        return until(f"the mail server has {self.address}", look, seconds)

    def locked(self, wanted=True, seconds=60):
        return until(f"{self.address} is {'locked' if wanted else 'open'}", lambda: (row := self.row())["two_step_locked"] == wanted
                     and not row["leased_until"] and row, seconds)

    def account(self):
        return call("x:Account/get", {"ids": [self.row()["engine_id"]]})["list"][0]

    def act(self, person, action, body=None):
        made = person.ask("POST", f"/mailboxes/{self.id}/{action}", body or {})
        self.settled()
        return made

    def change(self, person, **body):
        person.ask("PATCH", f"/mailboxes/{self.id}", body)
        self.settled()


def server_state(account):
    """The part of an account that decides who gets in, without its secrets."""
    slots = account["credentials"]
    slots = slots if isinstance(slots, dict) else dict(enumerate(slots))
    main = next((one for one in slots.values() if one.get("@type") == "Password"), {})
    step = "off"
    if main.get("otpUrl"):
        step = "locked" if main.get("expiresAt") == "2001-01-01T00:00:00Z" else "on"
    networks = {tuple(sorted(one.get("allowedIps") or {})) for one in slots.values()}
    return {"two_step": step, "apps": sorted(str(one.get("credentialId")) for one in slots.values() if one.get("@type") == "AppPassword"),
            "networks": networks, "app_places": account["quotas"].get("maxAppPasswords"), "key_places": account["quotas"].get("maxApiKeys")}


def agrees(box):
    """Whether the mail server has what the database says, and nobody can make an app password: what differs."""
    row, there = box.settled(150), server_state(box.account())
    if not row:
        return "never settled"
    here = {"two_step": "on" if row["two_step"] else "locked" if row["two_step_locked"] else "off",
            "apps": sorted(one["id"] for one in row["credentials"]),
            "networks": {tuple(sorted(one.removesuffix("/32") for one in row["networks"]))}, "app_places": 0, "key_places": 0}
    return {name: (here[name], there[name]) for name in here if here[name] != there[name]} or True


def by_imap(address, password, place):
    server = imaplib.IMAP4_SSL(f"{NETS[place]}.11", 993, ssl_context=TLS, timeout=20)
    try:
        server.login(address, password)
        return server.select("INBOX", readonly=True)[0] == "OK"
    except imaplib.IMAP4.error:
        return False
    finally:
        server.shutdown()


def by_pop3(address, password, place):
    server = poplib.POP3_SSL(f"{NETS[place]}.11", 995, context=TLS, timeout=20)
    try:
        server.user(address)
        server.pass_(password)
        return server.stat() is not None
    except (poplib.error_proto, EOFError, ConnectionError):
        return False
    finally:
        server.close()


def by_smtp(address, password, place):
    server = smtplib.SMTP_SSL(f"{NETS[place]}.11", 465, context=TLS, timeout=20)
    try:
        server.login(address, password)
        return server.mail(address)[0] == 250
    except (smtplib.SMTPException, ValueError):
        return False  # a missing code is an answer that is no word of this protocol
    finally:
        server.close()


def basic(address, password):
    return "Basic " + base64.b64encode(f"{address}:{password}".encode()).decode()


def visit(place, method, path, body=None, **headers):
    """The webmail's own address, through the proxy and the gateway. Without a place: at the mail server itself, as no visitor can."""
    if place is None:
        return request(f"http://{NET}.11:8080", method, path, body, headers)
    return request(f"http://{NETS[place]}.{PLACES['traefik']}:8080", method, path, body, {"Host": WEBMAIL, **headers})


def reads_by_jmap(place, authorization):
    status, _, text = visit(place, "GET", "/jmap/session", Authorization=authorization)
    if status != 200:
        return False
    account = json.loads(text)["primaryAccounts"].get("urn:ietf:params:jmap:mail")
    body = {"using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], "methodCalls": [["Email/query", {"accountId": account}, "0"]]}
    status, _, text = visit(place, "POST", "/jmap/", json.dumps(body), Authorization=authorization, **{"Content-Type": "application/json"})
    return status == 200 and json.loads(text)["methodResponses"][0][0] == "Email/query"


def by_jmap(address, password, place):
    return reads_by_jmap(place, basic(address, password))


def by_dav(address, password, place):
    return visit(place, "PROPFIND", f"/dav/cal/{urllib.parse.quote(address)}/", Authorization=basic(address, password), Depth="0")[0] == 207


def webmail_token(address, password, place, code=None):
    """Signs in as the webmail does: it asks the gateway, and names its visitor. The token, or what is missing."""
    at, visitor = f"http://{GATEWAY}:8080", {"X-Forwarded-For": f"{NETS[place]}.1"}
    verifier = secrets.token_urlsafe(48)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    back = "http://127.0.0.1/bulwark-webmail/callback"
    query = urllib.parse.urlencode({
        "response_type": "code", "state": "-", "client_id": "resellermail-webmail", "redirect_uri": back, "code_challenge": challenge,
        "code_challenge_method": "S256", "scope": "urn:ietf:params:oauth:scope:mail urn:ietf:params:oauth:scope:contacts "
        "urn:ietf:params:oauth:scope:calendars urn:ietf:params:oauth:scope:files openid offline_access"})
    body = {"type": "authCode", "accountName": address, "accountSecret": password, "consent": True, "query": query} | ({"mfaToken": code} if code else {})
    status, _, text = request(at, "POST", "/api/auth", json.dumps(body), {**visitor, "Content-Type": "application/json"})
    answer = json.loads(text) if status == 200 else {"type": str(status)}
    if answer["type"] != "authenticated":
        return None, answer["type"]
    given = urllib.parse.parse_qs(urllib.parse.urlsplit(answer["location"]).query)["code"][0]
    form = urllib.parse.urlencode({"grant_type": "authorization_code", "code": given, "client_id": "resellermail-webmail",
                                   "redirect_uri": back, "code_verifier": verifier})
    status, _, text = request(at, "POST", "/auth/token", form, {**visitor, "Content-Type": "application/x-www-form-urlencoded"})
    return (json.loads(text)["access_token"], "authenticated") if status == 200 else (None, str(status))


def by_webmail(address, password, place, code=None):
    token, _ = webmail_token(address, password, place, code)
    return bool(token) and reads_by_jmap(place, f"Bearer {token}")


pool = concurrent.futures.ThreadPoolExecutor(len(WAYS))


def opens(box, password=PASSWORD, place="office", ways=WAYS):
    """The ways by which this opens the mailbox. A server that says nothing at all is not a refusal."""
    def one(way):
        try:
            return globals()[f"by_{way}"](box.address, password, place)
        except (OSError, EOFError) as error:
            return f"{way}: {type(error).__name__}"
    found = zip(ways, pool.map(one, ways))
    return sorted(way if value is True else value for way, value in found if value)


def letters_in(box, password, place="office"):
    """In the inbox and among the junk: what the filter thinks of this small platform is not the question."""
    found = []
    server = imaplib.IMAP4_SSL(f"{NETS[place]}.11", 993, ssl_context=TLS, timeout=20)
    try:
        server.login(box.address, password)
        for folder_name in ('"INBOX"', '"Junk Mail"'):
            state, said = server.select(folder_name, readonly=True)
            if state == "OK" and int(said[0]):
                for row in server.fetch("1:*", "(BODY.PEEK[])")[1]:
                    if isinstance(row, tuple):
                        letter_in = email.message_from_bytes(row[1], policy=email.policy.default)
                        found.append((letter_in["subject"], letter_in.get_body(("plain",)).get_content()))
    finally:
        server.shutdown()
    return found


def has(box, password, subject, place="office"):
    """The text of the newest letter with this in its subject."""
    found = [text for name, text in letters_in(box, password, place) if subject in name]
    return found[-1] if found else None


def arrives(box, password, place="office"):
    """A letter of a stranger. `password` is one that opens the mailbox by IMAP."""
    subject = f"letter {secrets.token_hex(4)}"
    with smtplib.SMTP(f"{NET}.11", 25, timeout=20) as server:
        server.sendmail("stranger@foreign.example", [box.address], f"From: stranger@foreign.example\r\nTo: {box.address}\r\nSubject: {subject}\r\n\r\nHello\r\n")
    return bool(until(f"{subject} in {box.address}", lambda: has(box, password, subject, place), 30))


def from_before(box):
    """An app password as owners made them in the webmail before version 0.14: with all rights of the mailbox."""
    account = box.row()["engine_id"]
    call("x:Account/set", {"update": {account: {"quotas/maxAppPasswords": 5}}})
    call("x:Action/set", {"create": {"new": {"@type": "InvalidateCaches"}}})
    body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [["x:AppPassword/set", {"accountId": account, "create": {"new": {"description": "before"}}}, "0"]]}
    _, _, text = visit("office", "POST", "/jmap/", json.dumps(body), Authorization=basic(box.address, PASSWORD), **{"Content-Type": "application/json"})
    made = json.loads(text)["methodResponses"][0][1]["created"]["new"]["secret"]
    sql(f"UPDATE mail.mailboxes SET next_run_at = now() WHERE id = '{box.id}'")
    until("the platform sees it", lambda: len(box.row()["credentials"]) == 2)
    return made


class Owner:
    """The owner of a mailbox on the page "Security of my mailbox"."""

    def __init__(self, box, password=PASSWORD, place="office"):
        self.box, self.password, self.place, self.cookie, self.secret, self.codes = box, password, place, None, None, []

    def page(self, method, path="", body=None):
        data, headers = api(method, f"/mailbox-security{path}", body, self.place, cookie=self.cookie)
        if "set-cookie" in headers:
            self.cookie = headers["set-cookie"].split(";")[0]
        return data

    def open(self, **more):
        self.cookie = None
        who = {} if "token" in more else {"address": self.box.address}
        return self.page("POST", "/open", {**who, "password": self.password, **more})

    def enter(self):
        """With everything that the owner has."""
        return self.open(**({"code": totp(self.secret)} if self.secret else {}))

    def set_up(self, **more):
        """Two-step sign-in, after the page was opened in a way that allows it."""
        secret = self.page("POST", "/two-step/begin", {"password": self.password, **more})["secret"].replace(" ", "")
        self.password = more.get("new_password", self.password)
        made = self.page("POST", "/two-step/confirm", {"code": totp(secret)})
        self.secret, self.codes = secret, made["recovery_codes"]
        return made["state"]

    def app_password(self, name):
        proof = {"password": self.password} | ({"code": totp(self.secret)} if self.secret else {})
        made = self.page("POST", "/app-passwords", {"description": name, **proof})
        self.box.apps[name] = made["password"]
        return made["password"]


# ------------------------------------------------------------------ the rule from its first day

def rule():
    print("\nA company asks for two-step sign-in")
    company = Company("rule")
    anna, clara, dora = (company.mailbox(name) for name in ("anna", "clara", "dora"))
    bert = company.mailbox("bert", private="bert@home.example.org")
    people = {box: Owner(box) for box in (anna, bert, clara, dora)}
    check("before, the password opens everything", {box.address: opens(box) for box in people}, {box.address: ALL for box in people})
    old = {}
    for box, owner in people.items():
        owner.open()
        old[box] = owner.app_password("old phone")
    check("an app password opens it for programs", [opens(box, old[box]) for box in people], [PROGRAMS] * 4)
    older = from_before(anna)
    check("one from before version 0.14 opens no more: the gateway keeps it from what the webmail uses", opens(anna, older), PROGRAMS)
    check("the mail server itself would let it in", reads_by_jmap(None, basic(anna.address, older)))

    dora.change(company.boss, two_step_exempt=True)
    company.rule(14)
    check("the administrator sees how far they are", company.state(), {"set_up": 0, "missing": 3, "locked": 0, "exempt": 1})
    # With the next visit of the worker, which is once a day, or with the lock.
    sql(f"UPDATE mail.mailboxes SET next_run_at = now() WHERE id = '{anna.id}'")
    until("the worker was there", lambda: anna.row()["next_run_at"] > datetime.datetime.now(datetime.timezone.utc).isoformat())
    check("from now on the mail server refuses it there as well", reads_by_jmap(None, basic(anna.address, older)), False)
    check("and programs go on", opens(anna, older), PROGRAMS)
    remind()
    for box in (anna, bert, clara):
        until(f"{box.address} is reminded by email", lambda: has(box, old[box], "Set up two-step sign-in for"), 120)
    check("the private address as well", len(letters("bert@home.example.org", "Set up two-step sign-in")), 1)
    check("whoever is exempt is not", has(dora, old[dora], "two-step"), None)
    check("until the day the password opens everything", opens(anna), ALL)

    print("\nAnna sets it up in time")
    owner = people[anna]
    state = owner.open()
    check("what she needs is a link in her mailbox", (state["asked"], state["locked"], state["proof"]), (True, False, "mailbox"))
    check("the password alone sets up nothing", refused(owner.page, "POST", "/two-step/begin", {"password": PASSWORD}), "FORBIDDEN")
    check("and makes no app password", refused(owner.app_password, "thief"), "CONFLICT")
    owner.page("POST", "/two-step/link")
    text = until("the link is in her mailbox", lambda: has(anna, old[anna], "Two-step sign-in for"), 60)
    owner.open(token=token_in(text))
    check("the link works once", refused(Owner(anna).open, token=token_in(text)), "INVALID_LINK")
    state = owner.set_up()
    check("she has it", (state["two_step"], state["app_passwords_allowed"], len(owner.codes)), (True, True, 10))
    check("her password alone opens nothing any more", opens(anna), [])
    check("with the code the webmail opens", by_webmail(anna.address, PASSWORD, "office", totp(owner.secret)))
    check("with a wrong code it does not", by_webmail(anna.address, PASSWORD, "office", "000000"), False)
    check("her old phone goes on", opens(anna, old[anna], ways=PROGRAMS), PROGRAMS)
    new = owner.app_password("new phone")
    check("a new app password is for programs, not for the webmail", opens(anna, new), PROGRAMS)
    check("mail arrives", arrives(anna, new))
    check("mail server and database agree", agrees(anna))

    print("\nThe day comes for the others")
    time_passes(anna, bert, clara, dora)
    for box in (bert, clara):
        box.locked()
    dora.settled()
    check("the administrator sees two that wait", company.state(), {"set_up": 1, "missing": 0, "locked": 2, "exempt": 1})
    for box in (bert, clara):
        check(f"the password of {box.address} alone opens nothing", opens(box), [])
        check("neither does it with a code that somebody thought of", by_webmail(box.address, PASSWORD, "office", "123456"), False)
        check("the old phone goes on", opens(box, old[box], ways=PROGRAMS), PROGRAMS)
        check("mail arrives", arrives(box, old[box]))
        check("mail server and database agree", agrees(box))
    check("nothing changed for Anna and for the exempt one", (opens(anna), opens(dora)), ([], ALL))
    remind()
    for box in (bert, clara):
        until(f"{box.address} is told that it waits", lambda: has(box, old[box], "waits for two-step sign-in"), 60)
    check("Bert also at his private address", len(until("the letter", lambda: letters("bert@home.example.org", "waits for two-step sign-in"))), 1)
    # One summary a day, and the one about the start was today.
    sql("UPDATE customer.sign_in_rules SET mailbox_summary_at = now() - interval '25 hours' WHERE mailbox_summary_at IS NOT NULL")
    remind()
    until("the summary", lambda: len(letters(company.boss.email, "Two-step sign-in for your mailboxes")) == 2, 60)
    text = letter(company.boss.email, "Two-step sign-in for your mailboxes")
    check("the administrator is told who", (bert.address in text, clara.address in text, dora.address in text), (True, True, False))

    print("\nBert comes back with his private address")
    owner = people[bert]
    state = owner.open()
    check("the page opens with the password, and says what is missing", (state["locked"], state["proof"], state["app_passwords_allowed"]), (True, "private", False))
    check("the password alone sets up nothing", refused(owner.page, "POST", "/two-step/begin", {"password": PASSWORD}), "FORBIDDEN")
    check("and makes no app password", refused(owner.app_password, "thief"), "CONFLICT")
    check("the link goes to the private address", owner.page("POST", "/two-step/link")["to"], "private")
    link = token_in(letter("bert@home.example.org", "Two-step sign-in for"))
    check("it is not in the mailbox, which an old phone of a thief could read", has(bert, old[bert], "Two-step sign-in for"), None)
    check("without the password the link opens nothing", refused(Owner(bert, ANOTHER).open, token=link), "INVALID_CREDENTIALS")
    owner.open(token=link)
    owner.set_up()
    bert.settled()
    state = owner.page("GET")
    check("the mailbox waits no more, and its password alone stays closed", (state["two_step"], state["locked"], opens(bert)), (True, False, []))
    check("with the code the webmail opens", by_webmail(bert.address, PASSWORD, "office", totp(owner.secret)))
    check("the old phone went on, a new one works", (opens(bert, old[bert], ways=PROGRAMS), opens(bert, owner.app_password("new phone"))), (PROGRAMS, PROGRAMS))
    check("mail server and database agree", agrees(bert))

    print("\nClara needs her administrator")
    owner = people[clara]
    check("the page sends her there", owner.open()["proof"], "administrator")
    check("no link comes by itself", refused(owner.page, "POST", "/two-step/link"), "CONFLICT")
    link = token_in(company.boss.ask("POST", f"/mailboxes/{clara.id}/two-step/link", {"link": True})["security_link"])
    owner.open(token=link)
    owner.set_up()
    check("she has it, and a new phone", (by_webmail(clara.address, PASSWORD, "office", totp(owner.secret)), opens(clara, owner.app_password("new phone"))), (True, PROGRAMS))
    check("all of them are in", company.state(), {"set_up": 3, "missing": 0, "locked": 0, "exempt": 1})
    check("mail server and database agree", agrees(clara))

    print("\nPhones get lost")
    owner, before = people[anna], people[anna].codes
    lost = owner.secret
    check("without the phone the page asks for a code", refused(Owner(anna).open), "MFA_REQUIRED")
    check("a wrong recovery code opens nothing", refused(Owner(anna).open, recovery_code="aaaa-bbbb-cccc-dddd"), "INVALID_CREDENTIALS")
    state = owner.open(recovery_code=before[0].upper().replace("-", " "))
    check("a recovery code opens it, for a new set-up only", (state["recovering"], state["app_passwords_allowed"]), (True, False))
    check("it works once", refused(Owner(anna).open, recovery_code=before[0]), "INVALID_CREDENTIALS")
    check("the password has to change with it", refused(owner.page, "POST", "/two-step/begin", {"password": PASSWORD}), "VALIDATION_FAILED")
    check("the lost phone still counts until the new one is there", by_webmail(anna.address, PASSWORD, "office", totp(lost)))
    owner.set_up(new_password=ANOTHER)
    anna.settled()
    check("password and phone are new", [by_webmail(anna.address, password, "office", totp(secret)) for password, secret in (
        (ANOTHER, owner.secret), (ANOTHER, lost), (PASSWORD, owner.secret), (PASSWORD, lost))], [True, False, False, False])
    check("neither password opens anything alone", (opens(anna), opens(anna, ANOTHER)), ([], []))
    check("the app passwords of the lost phone are gone", (opens(anna, old[anna]), opens(anna, new)), ([], []))
    check("the other recovery codes as well", [refused(Owner(anna, ANOTHER).open, recovery_code=code) for code in before[1:3]], ["INVALID_CREDENTIALS"] * 2)
    check("a new one is there for the next time", Owner(anna, ANOTHER).open(recovery_code=owner.codes[9])["recovering"])
    check("mail server and database agree", agrees(anna))

    owner, lost = people[clara], people[clara].secret
    link = token_in(company.boss.ask("POST", f"/mailboxes/{clara.id}/two-step/link", {"link": True})["security_link"])
    check("who lost the codes too gets a link of the administrator", owner.open(token=link)["proof"], "none")
    owner.set_up()
    check("the new phone counts, the lost one does not", [by_webmail(clara.address, PASSWORD, "office", totp(secret)) for secret in (owner.secret, lost)], [True, False])
    check("her programs go on", opens(clara, old[clara], ways=PROGRAMS), PROGRAMS)
    check("mail server and database agree", agrees(clara))

    print("\nThe rule ends")
    check("while it holds nobody turns it off", refused(people[bert].page, "POST", "/two-step/remove", {"password": PASSWORD, "code": totp(people[bert].secret)}), "CONFLICT")
    emil = company.mailbox("emil")
    time_passes(emil)
    emil.locked()
    check("somebody new who came too late waits", opens(emil), [])
    company.rule(None)
    emil.locked(False)
    check("without the rule it opens at once", (opens(emil), agrees(emil)), (ALL, True))
    check("whoever has set it up keeps it", (opens(clara), agrees(clara)), ([], True))

    if not knows("two_step_told_at"):
        return note("these programs do not know yet when somebody was reminded")
    print("\nNobody is locked who could not know or do anything")
    fred, gina = company.mailbox("fred"), company.mailbox("gina")
    stop(NOTIFIER)
    company.rule(14)
    time_passes(fred, reminded=False)
    until("the worker was there", lambda: fred.row()["next_run_at"] > datetime.datetime.now(datetime.timezone.utc).isoformat())
    check("without a reminder the date alone locks nobody", (fred.row()["two_step_locked"], opens(fred)), (False, ALL))
    again(NOTIFIER)
    until("he is reminded", lambda: has(fred, PASSWORD, "Set up two-step sign-in for"), 120)
    until("and that is written down", lambda: fred.row()["two_step_told_at"], 90)
    sql(f"UPDATE mail.mailboxes SET next_run_at = now() WHERE id = '{fred.id}'")
    fred.settled()
    check("on the same day he can still get in", (fred.row()["two_step_locked"], opens(fred)), (False, ALL))
    time_passes(fred)
    fred.locked()
    check("a day later he cannot", (opens(fred), agrees(fred)), ([], True))
    gina.act(company.boss, "suspend", {"reason": "admin"})
    time_passes(gina)
    gina.settled()
    check("who was suspended when the day came is not locked", gina.row()["two_step_locked"], False)
    gina.act(company.boss, "restore")
    days = datetime.datetime.fromisoformat(gina.row()["two_step_due_at"]) - datetime.datetime.now(datetime.timezone.utc)
    check("and has her days again afterwards", (days.days, opens(gina)), (13, ALL))
    company.rule(None)


# ------------------------------------------------------------------ networks

OPEN_LINE = (OSError, imaplib.IMAP4.error, EOFError)


def line(box, password, place="office"):
    """A mail program that is connected and stays so."""
    server = imaplib.IMAP4_SSL(f"{NETS[place]}.11", 993, ssl_context=TLS, timeout=20)
    server.login(box.address, password)
    server.select("INBOX", readonly=True)
    return server


def goes_on(server):
    try:
        return server.noop()[0] == "OK" and server.uid("SEARCH", "ALL")[0] == "OK"
    except OPEN_LINE:
        return False


def never_banned(place, on):
    """Our own processes are never banned, and here whoever is at home neither, unless that is the question."""
    address, there = f"{NETS[place]}.1", call("x:AllowedIp/get", {"ids": None})["list"]
    mine = [one["id"] for one in there if one["address"].split("/")[0] == address]
    if on and not mine:
        call("x:AllowedIp/set", {"create": {"new": {"address": address, "reason": "test"}}})
    elif mine and not on:
        call("x:AllowedIp/set", {"destroy": mine})
    call("x:Action/set", {"create": {"new": {"@type": "ReloadSettings"}}})


def bans():
    return sorted(one["address"] for one in call("x:BlockedIp/get", {"ids": None})["list"])


def end_bans():
    there = [one["id"] for one in call("x:BlockedIp/get", {"ids": None})["list"]]
    there and call("x:BlockedIp/set", {"destroy": there})
    call("x:Action/set", {"create": {"new": {"@type": "ReloadBlockedIps"}}})


def knocks(box, password, place, times):
    """A phone that does not give up. How often it was let in, refused, and not even answered."""
    came = {"in": 0, "refused": 0, "no answer": 0}
    for _ in range(times):
        try:
            came["in" if by_imap(box.address, password, place) else "refused"] += 1
        except (OSError, EOFError):
            came["no answer"] += 1
            if came["no answer"] == 3:
                break
    return came


def networks():
    print("\nA company allows only its networks")
    company = Company("networks")
    nora, olaf, paul = (company.mailbox(name) for name in ("nora", "olaf", "paul"))
    home, office = (f"{NETS[place]}.0/24" for place in ("home", "office"))
    for box in (nora, olaf, paul):
        owner = Owner(box)
        owner.open()
        owner.app_password("phone")
    check("before, everything opens from both places", [(opens(nora, place=place), opens(nora, nora.apps["phone"], place)) for place in NETS], [(ALL, PROGRAMS)] * 2)
    paul.change(company.boss, networks_exempt=True)
    lines = {"with the password": line(nora, PASSWORD), "with an app password": line(nora, nora.apps["phone"])}
    at_home = {"with the password": line(nora, PASSWORD, "home"), "with an app password": line(nora, nora.apps["phone"], "home")}
    token, _ = webmail_token(nora.address, PASSWORD, "office")
    check("the webmail is open in the office", reads_by_jmap("office", f"Bearer {token}"))
    page = Owner(nora)
    page.open()

    began = time.monotonic()
    company.rule(None, [home])
    nora.settled()
    note(f"the mail server had the list after {time.monotonic() - began:.1f} s")
    check("whoever connects anew from elsewhere gets nowhere, with the password and with the app password",
          (opens(nora), opens(nora, nora.apps["phone"])), ([], []))
    check("from the network of the company everything opens", (opens(nora, place="home"), opens(nora, nora.apps["phone"], "home")), (ALL, PROGRAMS))
    check("who is exempt goes on everywhere", (opens(paul), opens(paul, place="home")), (ALL, ALL))
    for name, server in lines.items():
        check(f"a program that was connected from elsewhere {name} is cut off", goes_on(server), False)
    note(f"those that were connected from the allowed network go on without connecting anew: { {name: goes_on(server) for name, server in at_home.items()} }")
    check("the webmail that was open elsewhere reads nothing more", reads_by_jmap("office", f"Bearer {token}"), False)
    check("the page of owners is closed there too", (refused(page.page, "GET"), refused(Owner(nora).open)), ("UNAUTHENTICATED", "INVALID_CREDENTIALS"))
    other = Owner(nora, place="home")
    check("and open in the company", other.open()["networks_limited"])
    made = other.app_password("laptop")
    check("an app password made under the list has it", (opens(nora, made), opens(nora, made, "home")), ([], PROGRAMS))
    check("mail from everywhere arrives", arrives(nora, nora.apps["phone"], "home"))
    check("mail server and database agree", [agrees(box) for box in (nora, olaf, paul)], [True] * 3)

    print("\nTwo-step sign-in and networks together")
    company.rule(14, [home])
    time_passes(olaf)
    olaf.locked()
    check("locked: the password opens nothing anywhere, the phone goes on in the company",
          [(opens(olaf, place=place), opens(olaf, olaf.apps["phone"], place)) for place in NETS], [([], []), ([], PROGRAMS)])
    owner = Owner(olaf, place="home")
    link = token_in(company.boss.ask("POST", f"/mailboxes/{olaf.id}/two-step/link", {"link": True})["security_link"])
    check("the link of an administrator opens nothing from elsewhere", refused(Owner(olaf).open, token=link), "INVALID_CREDENTIALS")
    owner.open(token=link)
    owner.set_up()
    check("the code opens the webmail in the company only", [by_webmail(olaf.address, PASSWORD, place, totp(owner.secret)) for place in NETS], [False, True])
    check("mail server and database agree", agrees(olaf))

    print("\nThe list is lifted")
    company.rule(14)
    for box in (nora, olaf):
        box.settled()
    check("the same app passwords open from everywhere again", [opens(box, box.apps["phone"], place) for box in (nora, olaf) for place in NETS], [PROGRAMS] * 4)
    check("so does the password", opens(nora), ALL)
    check("mail server and database agree", [agrees(box) for box in (nora, olaf, paul)], [True] * 3)

    print("\nA phone that does not give up")
    company.rule(14, [office])
    nora.settled()
    never_banned("home", False)
    came = knocks(nora, nora.apps["phone"], "home", 130)
    note(f"right app password, wrong network, 130 times: {came}; banned: {bans()}")
    # The warning says so. The mail server cannot tell it from somebody who guesses.
    check("the phone is not let in, and after 100 tries its whole network is banned, as the docs say", (came["in"], bans()), (0, [f"{NETS['home']}.1"]))
    check("an exempt colleague in the same network as well", [one for one in opens(paul, place="home") if ":" not in one], [])
    # The programs report with a delay, and the worker looks each minute.
    until("the refusals are counted", lambda: int(sql(f"SELECT coalesce(sum(count), 0) FROM trace.wrong_networks WHERE mailbox_id = '{nora.id}'")) >= 20, 60)
    remind()
    until("the owner is warned", lambda: has(nora, nora.apps["phone"], "cannot open your mailbox"), 60)
    text = letter(company.boss.email, "refused because of their network")
    check("the administrator as well, by name", nora.address in (text or ""))
    remind()
    time.sleep(5)
    check("once, not each time", len(letters(company.boss.email, "refused because of their network")), 1)
    end_bans()
    time_passes(nora)
    company.rule(14)
    nora.locked()
    came = knocks(nora, PASSWORD, "home", 130)
    note(f"a locked mailbox, the right password alone, 130 times: {came}; banned: {bans()}")
    check("the phone is not let in, and nobody is banned for it", (came["in"], bans()), (0, []))
    end_bans()
    came = knocks(nora, ANOTHER, "home", 130)
    note(f"a wrong password, 130 times: {came}; banned: {bans()}")
    check("guessing ends with a ban, at once here: the tries before it still count after a ban was lifted", (came["in"], came["refused"] <= 101, bans()), (0, True, [f"{NETS['home']}.1"]))
    check("which closes every way from there, for everybody", [one for one in opens(paul, place="home") if ":" not in one], [])
    end_bans()
    never_banned("home", True)
    check("and is over when it is lifted", opens(paul, place="home"), ALL)


# ------------------------------------------------------------------ programs that die

def rest():
    """A dead worker keeps its work for some minutes. Nothing happens in them, so they need not be waited for."""
    sql("UPDATE mail.mailboxes SET leased_until = NULL WHERE leased_until IS NOT NULL")


def killed_at_each_step(title, victim, about, before, act, right, meanwhile=None):
    """Does it once to see the steps. Then again for each, and kills `victim` just before it and just after it."""
    gate = gates[victim].rest()
    before()
    gate.watch(about)
    act()
    found = right()
    steps = list(gate.seen)
    check(f"{title}, and nobody dies: {len(steps)} requests to the mail server", found, True)
    wrong, kills = {}, 0
    for number, step in enumerate(steps, 1):
        for after in (False, True):
            name = f"{'after' if after else 'before'} {number}, {step}"
            gate.rest()
            before()
            gate.wait(about, number, after)
            act()
            if not gate.dead.wait(60):
                wrong[name] = "was never killed"
                gate.rest()
                continue
            kills += 1
            seen = meanwhile() if meanwhile else True
            gate.rest()
            rest()
            again(victim)
            found = right()
            if (seen, found) != (True, True):
                wrong[name] = (seen, found)
    check(f"{title}: {victim.removeprefix('resellermail-')} killed {kills} times, all is right afterwards", wrong, {})
    return kills


def in_background(what):
    answer = {}

    def go():
        try:
            answer["made"] = what()
        except Refused as error:
            answer["refused"] = error.code
        except (OSError, http.client.HTTPException, json.JSONDecodeError) as error:
            answer["refused"] = type(error).__name__
    thread = threading.Thread(target=go, daemon=True)
    thread.start()
    answer["thread"] = thread
    return answer


def kills():
    print("\nThe provisioning worker dies")
    company = Company("kills")
    kim = company.mailbox("kim")
    company.rule(14)
    account = kim.row()["engine_id"]
    about = lambda body: f'"{account}"' in body
    owner = Owner(kim)
    passwords = (PASSWORD, ANOTHER)

    def alone():
        return [found for password in passwords if (found := opens(kim, password))]

    def both(wanted, *more):
        """Mail server and database agree, and the mailbox opens as it should."""
        found = [agrees(kim), *more]
        return found[0] if found[0] is not True else alone() == wanted or ("the password opens", alone())

    def is_open():
        if kim.row()["two_step_exempt"]:
            kim.change(company.boss, two_step_exempt=False)
        kim.change(company.boss, two_step_exempt=True)
        kim.change(company.boss, two_step_exempt=False)
        kim.locked(False)

    def is_locked():
        if not kim.row()["two_step_locked"]:
            is_open()
            time_passes(kim)
            kim.locked()

    total = killed_at_each_step("locking", WORKER, about, is_open, lambda: time_passes(kim), lambda: kim.locked(seconds=90) and both([]))
    total += killed_at_each_step("opening for an exemption", WORKER, about, is_locked,
                                 lambda: company.boss.ask("PATCH", f"/mailboxes/{kim.id}", {"two_step_exempt": True}),
                                 lambda: kim.locked(False, 90) and both([ALL]), lambda: kim.row()["two_step_locked"])

    def the_rule_again():
        if kim.row()["two_step_exempt"]:
            kim.change(company.boss, two_step_exempt=False)
        company.rule(14)
        is_locked()

    total += killed_at_each_step("opening because the rule ends", WORKER, about, the_rule_again, lambda: company.rule(None),
                                 lambda: kim.locked(False, 90) and both([ALL]))
    company.rule(14)

    def without_two_step():
        if kim.settled()["two_step"]:
            # An administrator takes it away. The mailbox waits again then.
            kim.act(company.boss, "password", {"password": PASSWORD, "remove_two_step": True})
            owner.password = PASSWORD
            kim.settled()

    def about_to_set_up(in_time=False):
        without_two_step()
        is_open() if in_time else is_locked()
        owner.secret = None
        link = company.boss.ask("POST", f"/mailboxes/{kim.id}/two-step/link", {"link": True})["security_link"]
        owner.open(token=token_in(link))
        owner.secret = owner.page("POST", "/two-step/begin", {"password": owner.password})["secret"]

    answers = []

    def confirms():
        answers.append(in_background(lambda: owner.page("POST", "/two-step/confirm", {"code": totp(owner.secret)})))

    def has_it():
        answers[-1]["thread"].join(60)
        found = both([])
        if found is not True:
            return found
        codes = answers[-1].get("made", {}).get("recovery_codes", [])
        return (len(codes), kim.row()["two_step"], by_webmail(kim.address, owner.password, "office", totp(owner.secret))) == (10, True, True) or (len(codes), kim.row()["two_step"])

    total += killed_at_each_step("setting it up", WORKER, about, about_to_set_up, confirms, has_it, lambda: alone() == [])

    def is_set_up():
        row = kim.settled()
        if not row["two_step"]:
            about_to_set_up()
            confirms()
            answers[-1]["thread"].join(60)
            kim.settled()

    def new_password(remove):
        owner.password = passwords[owner.password == PASSWORD]
        company.boss.ask("POST", f"/mailboxes/{kim.id}/password", {"password": owner.password, "remove_two_step": remove})

    total += killed_at_each_step("a new password that takes two-step sign-in away after the day", WORKER, about, is_set_up, lambda: new_password(True),
                                 lambda: both([]) is True and kim.row()["two_step_locked"] or kim.row(), lambda: alone() == [])

    def counts_with_code():
        found = both([])
        return found if found is not True else by_webmail(kim.address, owner.password, "office", totp(owner.secret))

    total += killed_at_each_step("a new password that leaves it", WORKER, about, is_set_up, lambda: new_password(False), counts_with_code, lambda: alone() == [])

    print("\nSomething else happens while the worker is at it")
    gate = gates[WORKER]

    def meanwhile(title, before, act, other, right):
        gate.rest()
        before()
        gate.hold(about)
        act()
        check(f"{title}: the worker is at it", gate.held.wait(60))
        other()
        gate.go_on.set()
        check(f"{title}: all is right afterwards", right(), True)
        gate.rest()

    def has_time():
        without_two_step()
        is_open()

    def exempt():
        company.boss.ask("PATCH", f"/mailboxes/{kim.id}", {"two_step_exempt": True})

    meanwhile("the rule ends while it locks", has_time, lambda: time_passes(kim), lambda: company.rule(None), lambda: kim.settled() and both([ALL]))
    company.rule(14)
    meanwhile("an exemption comes while it locks", has_time, lambda: time_passes(kim), exempt, lambda: kim.settled() and both([ALL]))
    kim.change(company.boss, two_step_exempt=False)
    meanwhile("the day comes while it writes what the owner set up", lambda: about_to_set_up(True), confirms, lambda: time_passes(kim), has_it)

    print("\nSomebody dies while an app password is made")

    def no_app_passwords():
        is_set_up()
        owner.enter()
        if kim.row()["credentials"]:
            owner.page("DELETE", "/app-passwords")
            kim.settled()

    def makes_one():
        answers.append(in_background(lambda: owner.app_password("phone")))

    def one_or_none():
        """The owner has one that works, or there is none that nobody knows of."""
        answers[-1]["thread"].join(60)
        made = answers[-1].get("made")
        if not made:
            # Two minutes later. Once further down they are waited for.
            sql(f"UPDATE mail.mailbox_security SET place_until = now() WHERE place_until IS NOT NULL; UPDATE mail.mailboxes SET next_run_at = now() WHERE id = '{kim.id}'")
        found = both([])
        if found is not True:
            return found
        count = len(kim.row()["credentials"])
        results.append("made" if made else answers[-1]["refused"])
        return count == (1 if made else 0) and (not made or opens(kim, made) == PROGRAMS) or (count, answers[-1].get("refused"))

    results = []
    total += killed_at_each_step("making an app password", WORKER, about, no_app_passwords, makes_one, one_or_none)
    note(f"what the owners heard: {results}")
    results.clear()
    total += killed_at_each_step("making an app password", API, lambda body: True, no_app_passwords, makes_one, one_or_none)
    note(f"what the owners heard: {results}")

    no_app_passwords()
    gate = gates[API]
    gate.wait(lambda body: "x:AppPassword/set" in body, 1, True)
    makes_one()
    check("the API dies when the mail server has made one", gate.dead.wait(60))
    gate.rest()
    there = server_state(kim.account())
    check("which is there, and nobody knows it", (len(there["apps"]), there["app_places"] > 0), (1, True))
    began = time.monotonic()
    again(API)
    until("it goes by itself", lambda: (now := server_state(kim.account()))["apps"] == [] and now["app_places"] == 0, 180)
    note(f"after {time.monotonic() - began:.0f} s")
    check("mail server and database agree", both([]))
    owner.enter()
    check("and the next one is made as ever", opens(kim, owner.app_password("phone")), PROGRAMS)
    note(f"{total + 1} kills")


# ------------------------------------------------------------------ everything else that happens to a mailbox

class Watch(threading.Thread):
    """Tries all the time what must never open."""

    def __init__(self, tries):
        super().__init__(daemon=True)
        self.tries, self.hits, self.count, self.on = tries, [], 0, True
        self.start()

    def run(self):
        while self.on:
            for name, look in self.tries.items():
                self.count += 1
                try:
                    if look():
                        self.hits.append(name)
                except (OSError, EOFError, KeyError, ValueError):
                    pass
            time.sleep(0.05)

    def end(self):
        self.on = False
        self.join()
        return sorted(set(self.hits))


def changes():
    print("\nWhat administrators do with a mailbox that is locked, and with one that has two-step sign-in")
    company = Company("changes")
    home = f"{NETS['home']}.0/24"
    lena, mia, olga = (company.mailbox(name) for name in ("lena", "mia", "olga"))
    people = {box: Owner(box, place="home") for box in (lena, mia)}
    for owner in people.values():
        owner.open()
        owner.app_password("phone")
    company.rule(14, [home])
    time_passes(lena, mia)
    for box in people:
        box.locked()
    boss = company.boss

    def sets_up(box):
        owner = people[box]
        link = boss.ask("POST", f"/mailboxes/{box.id}/two-step/link", {"link": True})["security_link"]
        owner.open(token=token_in(link))
        owner.set_up()
        box.settled()

    sets_up(mia)

    def tries(box):
        """The password alone from everywhere, and everything else from outside the company."""
        owner, looks = people[box], {}
        first = box.address.split("@")[0]
        names = [box.address, f"{first}2@{company.domain}", f"resellermail-closed-{box.id}@{company.domain}"]
        for name in names:
            for number, password in enumerate((PASSWORD, ANOTHER, THIRD)):
                for way in ("imap", "webmail"):
                    looks[f"{name}, password {number}, {way}"] = lambda name=name, password=password, way=way: globals()[f"by_{way}"](name, password, "home")
            looks[f"{name}, app password, from elsewhere"] = lambda name=name: by_imap(name, box.apps["phone"], "office")
            looks[f"{name}, with the code, from elsewhere"] = lambda name=name: owner.secret and by_webmail(name, owner.password, "office", totp(owner.secret))
        half = len(looks) // 2
        return dict(list(looks.items())[:half]), dict(list(looks.items())[half:])

    def delete(box):
        boss.ask("DELETE", f"/mailboxes/{box.id}")
        box.settled()

    def password(box, new, **more):
        people[box].password = new
        box.act(boss, "password", {"password": new, **more})

    def hand_over(box, old_mail):
        boss.ask("POST", f"/mailboxes/{box.id}/handover", {"members": [olga.id], "old_mail": old_mail, "reason": "Open orders"})
        box.settled()
        until("the hand-over is done", lambda: boss.ask("GET", f"/mailboxes/{box.id}")["handed_over"]["old_mail"] in ("none", "done", "copied", "failed"), 120)
        note(f"old mail: {boss.ask('GET', f'/mailboxes/{box.id}')['handed_over']['old_mail']}")

    def back(box, name):
        boss.ask("DELETE", f"/mailboxes/{box.id}/handover", {"address_for_shared": f"{name}@{company.domain}"})
        box.settled()

    for box, name in ((lena, "the locked one"), (mia, "the one with two-step sign-in")):
        owner, first = people[box], box.address
        watches = [Watch(part) for part in tries(box)]

        def still(what, phone=True, locked=None):
            """Nobody gets in who could not before, and who could still can."""
            row = box.settled()
            box.address = row["address"]
            found = {"agrees": agrees(box), "locked": row["two_step_locked"], "two_step": row["two_step"],
                     "alone": [way for one in (PASSWORD, ANOTHER, THIRD) for way in opens(box, one, "home")],
                     "phone": opens(box, box.apps["phone"], "home"), "elsewhere": opens(box, box.apps["phone"])}
            wanted = {"agrees": True, "locked": owner.secret is None if locked is None else locked, "two_step": owner.secret is not None, "alone": [],
                      "phone": PROGRAMS if phone else [], "elsewhere": []}
            check(f"{name}, {what}", found, wanted)
            if owner.secret and phone is not None:
                return by_webmail(box.address, owner.password, "home", totp(owner.secret))

        for reason in ("admin", "abuse"):
            box.act(boss, "suspend", {"reason": reason})
            still(f"suspended ({reason}): nothing opens it", phone=False)
            box.act(boss, "restore")
            still("restored: as before")
        delete(box)
        still("deleted: nothing opens it", phone=False)
        box.act(boss, "restore")
        still("taken back: as before")
        box.act(boss, "address", {"address": f"{first.split('@')[0]}2@{company.domain}"})
        still("with a new name: as before")
        box.act(boss, "address", {"address": first})
        still("and with the old one")
        password(box, ANOTHER)
        opened = still("a new password: app passwords are gone, the rest is as before", phone=False)
        owner.secret and check("the new one opens the webmail with the code", opened)
        hand_over(box, False)
        still("handed over to a colleague: nothing opens it", phone=False)
        back(box, "orders" + first.split("@")[0])
        still("taken back: as before", phone=False)
        hand_over(box, True)
        # For the copy the mail server gets a password that nobody knows. All the owner had goes
        # with the old one, two-step sign-in as well. So the mailbox is locked, as the company asks:
        # with newer programs only when it opens again, because nobody can do anything while it is
        # closed. Whoever was locked before stays so.
        had, owner.secret = owner.secret, None
        still("handed over with the old mail: nothing opens it", phone=False, locked=not (had and knows("two_step_told_at")))
        back(box, "more" + first.split("@")[0])
        still("taken back: nothing opens it", phone=False)
        password(box, THIRD)
        still("a new password after that alone opens nothing", phone=False)
        if had:
            check(f"{name}: nor with the code of before", by_webmail(box.address, THIRD, "home", totp(had)), False)
            sets_up(box)
            check(f"{name}: with a link it is set up again", still("as before", phone=False))
        password(box, PASSWORD, remove_two_step=True)
        owner.secret = None
        still("a new password without the second step: it waits for its owner", phone=False)
        found = {hit for watch in watches for hit in watch.end()}
        check(f"{name}: none of {sum(watch.count for watch in watches)} tries in all that time got in", found, set())
        sets_up(box)
        check("its owner comes back with a link", by_webmail(box.address, PASSWORD, "home", totp(owner.secret)))
        check("and gets a new phone in", opens(box, owner.app_password("phone"), "home"), PROGRAMS)
        check("mail server and database agree", agrees(box))

    # Nobody asks for it here, so nothing locks the mailbox. It is a note and no check: whether the
    # second step should come back is not for this test to say.
    company.rule(None)
    nora = company.mailbox("nora")
    people[nora] = Owner(nora)
    sets_up(nora)
    hand_over(nora, True)
    back(nora, "morenora")
    password(nora, ANOTHER)
    nora.settled()
    note(f"without a rule, handed over with the old mail and taken back: two-step sign-in {nora.row()['two_step']}, the new password alone opens {opens(nora, ANOTHER)}")
    check("the password of before opens nothing", opens(nora, PASSWORD), [])
    check("mail server and database agree", agrees(nora))


# ------------------------------------------------------------------ the portals

def portal():
    print("\nThe portal of a brand, behind the proxy")
    reseller = admin.ask("POST", "/resellers", {"kind": "master", "name": "Brand Example", "contact_email": "brand@brand.example.org"})["id"]
    admin.ask("PUT", f"/brands/{reseller}", {"name": "Example Mail", "color": "#1d4ed8", "subdomain": "example"})
    company = Company("portal", reseller)
    host = f"example.{ZONE}"
    company.boss.host = host
    boss, sam = company.boss, company.person("sam")
    sam.host = host
    path, lists = f"/customers/{company.id}/sign-in-rules/portal", {place: f"{net}.0/24" for place, net in NETS.items()}
    check("both sign in under the brand", (boss.sign_in(), sam.sign_in()), ("active", "active"))

    print("\nTwo-step sign-in from a day on")
    day = (datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=6)).isoformat()
    boss.ask("PUT", path, {"two_step": {"required_from": day}, "networks": []})
    me = sam.ask("GET", "/me")
    check("until then they are only told", (me["mfa_required"], bool(me["two_step_required_from"]), sam.sign_in()), (False, True, "active"))
    remind()
    check("by email as well", bool(letter(sam.email, "wo-step sign-in")))
    session = sam.token
    sql(f"UPDATE customer.sign_in_rules SET portal_two_step_from = now() - interval '1 second' WHERE customer_id = '{company.id}'")
    check("from the day on an open session can only set it up", refused(sam.ask, "GET", "/mailboxes", renew=False), "MFA_REQUIRED")
    sam.token = session
    check("and so can a new one", (sam.sign_in(), refused(sam.ask, "GET", "/mailboxes", renew=False)), ("mfa_setup", "MFA_REQUIRED"))
    sam.set_up()
    check("with it everything is there again", (sam.ask("GET", "/mailboxes"), sam.sign_in()), ([], "active"))
    check("the one who made the rule is not outside it", refused(boss.ask, "GET", "/mailboxes", renew=False), "MFA_REQUIRED")
    boss.set_up()

    print("\nNetworks for people and API keys")
    # A plan with access for programs, paid.
    sql(f"""INSERT INTO billing.plans (id, name, mailboxes, storage_bytes, domains, forwarders, aliases, api_access)
                VALUES ('{company.id}', 'With API', 10, 10737418240, 10, 10, 10, true);
            INSERT INTO billing.subscriptions (id, customer_id, plan_id, interval, status, period_start, period_end, anchor_day)
                VALUES (uuidv7(), '{company.id}', '{company.id}', 'month', 'active', current_date, current_date + 30, 1)""")
    until_then = (datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=20)).isoformat()
    made = boss.ask("POST", "/api-keys", {"name": "program", "permissions": ["mailboxes:read"], "networks": [], "expires_at": until_then,
                                          "password": PASSWORD, "code": new_code(boss.secret)})["key"]

    def by_key(place, through=host, **headers):
        return refused(api, "GET", "/mailboxes", None, place, through, authorization=f"Bearer {made}", **headers)

    check("before, all works from both places", [by_key(place) for place in NETS] + [refused(sam.ask, "GET", "/mailboxes", None, place) for place in NETS], ["taken"] * 4)
    away = Person(sam.email, secret=sam.secret, host=host, place="home")
    away.sign_in()
    asked = {"two_step": {"required_from": day}, "networks": [lists["home"]]}
    check("nobody locks himself out", refused(boss.ask, "PUT", path, asked), "VALIDATION_FAILED")
    boss.ask("PUT", path, {**asked, "networks": [lists["office"]]})
    check("in the office all goes on", (refused(sam.ask, "GET", "/mailboxes"), by_key("office"), sam.sign_in()), ("taken", "taken", "active"))
    check("a session from elsewhere ends at its next request", refused(away.ask, "GET", "/mailboxes", renew=False), "NETWORK_NOT_ALLOWED")
    check("nobody signs in from there", refused(away.sign_in), "NETWORK_NOT_ALLOWED")
    check("an API key does not work from there, and says no more than a wrong one", by_key("home"), "UNAUTHENTICATED")
    office = f"{NETS['office']}.1"
    for name in ("x-forwarded-for", "x-real-ip", "forwarded", "true-client-ip"):
        value = f"for={office}" if name == "forwarded" else office
        check(f"no visitor talks himself into the office with {name}", (by_key("home", **{name: value}), by_key("home", None, **{name: value})), ("UNAUTHENTICATED",) * 2)
    check("whoever is above the company is not bound by it", refused(admin.ask, "GET", f"/customers/{company.id}", None, "home"), "taken")
    boss.ask("PUT", path, {"two_step": "optional", "networks": []})
    check("without the list all works from everywhere again", (by_key("home"), away.sign_in()), ("taken", "active"))
    written = [row["action"] for row in rows(f"SELECT action FROM audit.audit_logs WHERE customer_id = '{company.id}' AND action LIKE '%rule%'")]
    check("every change of the rules is in the audit log", len(written), 3)


# ------------------------------------------------------------------ all of it

def private():
    """Nothing of what people typed, and no secret of ours, is in a log."""
    print("\nWhat the programs wrote down")
    for name in (API, WORKER, NOTIFIER, MONITOR, USAGE):
        done = subprocess.run(["docker", "logs", P + name.removeprefix("resellermail-")], capture_output=True, text=True)
        text = done.stdout + done.stderr
        for kind, pattern in (("password", f"{PASSWORD}|{ANOTHER}|{THIRD}|app_[A-Za-z0-9]{{8}}"), ("link", "#token="),
                              ("address outside", r"[a-z]+@[a-z]+\.example\.org"), ("secret of ours", "|".join(map(re.escape, [*keys.values(), EVENTS, ADMIN]))),
                              ("set-up", "otpauth:")):
            found = re.search(f".*({pattern}).*", text)
            found and check(f"{name} writes no {kind}", found[0][:400], None)
        check(f"{name} did not panic", "panicked" in text, False)


PARTS = ("rule", "networks", "kills", "changes", "portal")


def main():
    global admin
    up()
    admin = administrator()
    never_banned("home", True)
    for part in os.environ.get("ONLY", ",".join(PARTS)).split(","):
        began = time.monotonic()
        globals()[part]()
        note(f"{part}: {time.monotonic() - began:.0f} s")
    private()
    print(f"\n{len(failed)} FAILED: {failed}" if failed else "\nall fine")
    sys.exit(bool(failed))


if __name__ == "__main__":
    if sys.argv[1:] == ["down"]:
        down()
        sys.exit()
    gates = {}
    folder = tempfile.mkdtemp()
    try:
        main()
    finally:
        if not os.environ.get("KEEP"):
            down()
            shutil.rmtree(folder, ignore_errors=True)
