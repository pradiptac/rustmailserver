#!/usr/bin/env python3
"""The outside world and the person at the keyboard for scripts/test-deploy.sh, which starts it."""

import asyncio, base64, email.utils, hashlib, hmac, http.client, http.server, imaplib, json, os, pty, re, select
import signal, smtplib, socket, ssl, struct, subprocess, sys, threading, time, urllib.parse, uuid, warnings

FOLDER = os.environ["TEST_FOLDER"]
WORLD = f"{FOLDER}/world"
SERVER, SERVER6 = "198.51.100.10", "2001:db8:1::10"
VISITOR, PROGRAM = "198.51.100.77", "198.51.100.78"
PASSWORD = "orbit-lantern-violet-42"
OPEN = {25, 80, 443, 465, 587, 993, 995, 4190}
DOMAIN = "shop.example.org"
ANNA, OUTSIDE = f"anna@{DOMAIN}", "friend@partner.example.org"


def ok(text):
    print(f"ok    {text}", flush=True)


def fail(text):
    sys.exit(f"FAIL  {text}")


def expect(what, value, wanted):
    if value != wanted:
        fail(f"{what}: {value!r} instead of {wanted!r}")


def until(what, check, seconds=60):
    end = time.time() + seconds
    while time.time() < end:
        if value := check():
            return value
        time.sleep(0.5)
    fail(f"no result in {seconds} s: {what}")


# --- Cloudflare, with DNS

def cloudflare():
    """Zones and records in memory, written as zone files. Each token may see its own zones."""
    zones = ["example.com", "example.net", "example.org", "cloudflare.com", "100.51.198.in-addr.arpa"]
    tokens = {"web-token-1234567": ["example.com"], "mail-token-1234567": ["example.com", "example.net"],
              "names-token-1234567": ["example.net"]}
    fixed = [f"*.example.com. A {SERVER}", f"mail1.example.com. A {SERVER}", "api.cloudflare.com. A 198.51.100.4",
             "s3.example.org. A 198.51.100.5", "registry.example.org. A 198.51.100.6", "acme.example.org. A 198.51.100.7",
             "smtp.example.org. A 198.51.100.8", "mx.example.org. A 198.51.100.25",
             "partner.example.org. MX 10 mx.example.org.", f'partner.example.org. TXT "v=spf1 ip4:{VISITOR} -all"',
             "post.example.com. MX 10 mail1.example.com.", f"{DOMAIN}. MX 10 mail1.example.com."]
    ids = {hashlib.md5(zone.encode()).hexdigest(): zone for zone in zones}
    records, lock, count = {}, threading.Lock(), [int(time.time())]

    def own():
        """What the person enters by hand: the output of `deploy.sh records`."""
        try:
            with open(f"{WORLD}/own") as file:
                lines = [line.rstrip("\n").split("\t") for line in file]
        except FileNotFoundError:
            return []
        return [f"{name}. {kind} " + (" ".join(json.dumps(value[i:i + 250]) for i in range(0, len(value), 250)) if kind == "TXT"
                                      else value + "." * (kind in ("MX", "PTR"))) for name, kind, value in lines]

    def write():
        count[0] += 1
        by_hand = own()
        for zone in zones:
            lines = [f"$ORIGIN {zone}.", "$TTL 5", f"@ SOA ns hostmaster {count[0]} 60 60 600 1", "@ NS ns", "ns A 198.51.100.53"]
            lines += [line for line in dict.fromkeys(fixed + by_hand) if line.split()[0].endswith(zone + ".")]
            for one in records.values():
                if one["zone_id"] == zone:
                    text = one["content"]
                    if one["type"] == "TXT" and not text.startswith('"'):
                        text = json.dumps(text)
                    lines.append(f"{one['name']}. {one['type']} {text}")
            path = f"{WORLD}/zones/db.{zone}"
            with open(f"{WORLD}/{zone}.new", "w") as file:
                file.write("\n".join(lines) + "\n")
            os.replace(f"{WORLD}/{zone}.new", path)

    def make(zone, body):
        count[0] += 1
        one = {**body, "id": f"{count[0]:032x}", "zone_id": zone, "name": body["name"].rstrip(".")}
        records[one["id"]] = one
        return one

    def matches(one, query):
        name = query.get("name") or query.get("name.exact") or one["name"]
        return (name.rstrip(".") == one["name"] and query.get("type", one["type"]) == one["type"]
                and one["name"].endswith(query.get("name.endswith", "")))

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def answer(self):
            length = int(self.headers.get("content-length") or 0)
            body = json.loads(self.rfile.read(length) or b"null") if length else None
            url = urllib.parse.urlparse(self.path)
            query, path = dict(urllib.parse.parse_qsl(url.query)), url.path.split("/")[3:]
            allowed = tokens.get(self.headers.get("authorization", "").removeprefix("Bearer "))
            status, result = 200, None
            zone = ids.get(path[1]) if len(path) > 1 else None
            with lock:
                if allowed is None:
                    status = 403
                elif len(path) == 1:
                    result = [{"id": i, "name": z, "status": "active"} for i, z in ids.items() if z in allowed and query.get("name", z) == z]
                elif zone not in allowed:
                    status = 403
                elif self.command == "GET":
                    result = [r for r in records.values() if r["zone_id"] == zone and matches(r, query)]
                elif self.command == "POST" and path[-1] == "batch":
                    for one in body.get("deletes", []):
                        records.pop(one["id"], None)
                    for one in body.get("patches", []):
                        records[one["id"]].update(one)
                    result = {"posts": [make(zone, one) for one in body.get("posts", [])]}
                    write()
                elif self.command == "POST":
                    result = make(zone, body)
                    write()
                elif self.command == "DELETE":
                    records.pop(path[3], None)
                    result = {"id": path[3]}
                    write()
            print(self.command, self.path, body and (body.get("type"), body.get("name")), status, flush=True)
            many = len(result) if isinstance(result, list) else 1
            data = json.dumps({"success": status == 200, "messages": [], "result": result,
                               "errors": [] if status == 200 else [{"code": 10000, "message": "Authentication error"}],
                               "result_info": {"page": 1, "per_page": 100, "count": many, "total_count": many, "total_pages": 1}}).encode()
            self.send_response(status)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_GET = do_POST = do_DELETE = answer

    write()
    server = http.server.ThreadingHTTPServer(("198.51.100.4", 443), Handler)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(f"{WORLD}/api.cloudflare.com.crt", f"{WORLD}/api.cloudflare.com.key")
    server.socket = tls.wrap_socket(server.socket, server_side=True)
    server.serve_forever()


def enter(file):
    """The person enters the records at Cloudflare."""
    with open(file) as said:
        lines = [line for line in said if line.count("\t") == 2]
    with open(f"{WORLD}/own", "w") as own:
        own.writelines(lines)
    # Any change through the API makes the zones anew.
    api = http.client.HTTPSConnection("api.cloudflare.com", context=ssl.create_default_context(cafile=f"{WORLD}/ca.crt"))
    api.sock = api._context.wrap_socket(socket.create_connection(("198.51.100.4", 443)), server_hostname="api.cloudflare.com")
    zone = hashlib.md5(b"example.com").hexdigest()
    api.request("DELETE", f"/client/v4/zones/{zone}/dns_records/none", headers={"authorization": "Bearer web-token-1234567"})
    expect("the DNS", api.getresponse().status, 200)
    time.sleep(6)
    ok(f"records: {len(lines)} lines of deploy.sh records are in the DNS")


def doctor(file, *known):
    """Everything is right, except for what the simulation cannot do better."""
    with open(file) as said:
        text = said.read()
    print(text)
    wrong = [line for line in text.splitlines() if line.startswith("WRONG") and not any(re.search(one, line) for one in known)]
    expect("what the doctor finds wrong", wrong, [])
    expect("things that are right", len(re.findall("^ok ", text, re.M)) > 8, True)


def storage():
    """A bucket that keeps older versions, and a key that cannot delete them."""
    def s3(method, query, *more):
        return subprocess.run(
            ["curl", "-sS", "--resolve", "s3.example.org:443:198.51.100.5", "--aws-sigv4", "aws:amz:us-east-1:s3",
             "-u", "storage-owner:storage-owner-secret", "-o", "/dev/null", "-w", "%{http_code}", "-X", method,
             f"https://s3.example.org/platform-backups{query}", *more], capture_output=True, text=True).stdout

    until("the storage", lambda: s3("GET", "") in ("200", "404"))
    admin = {**os.environ, "ADMIN_ACCESS_KEY": "storage-owner", "ADMIN_SECRET_KEY": "storage-owner-secret",
             "ADMIN_ENDPOINT_URL": "https://198.51.100.5", "ADMIN_ALLOW_INSECURE": "true"}
    made = subprocess.run([f"{FOLDER}/bin/versitygw", "admin", "create-user", "-a", "backup-key-id", "-s", "backup-key-secret",
                           "-r", "user"], env=admin, capture_output=True, text=True)
    expect(f"the user of the storage {made.stdout}{made.stderr}", made.returncode, 0)
    s3("PUT", "")
    with open(os.path.join(os.path.dirname(__file__), "../infrastructure/backup/storage-policy.json")) as file:
        policy = file.read().replace("BACKUP_KEY", "backup-key-id").replace("BACKUP_BUCKET", "platform-backups")
    versions = '<VersioningConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Status>Enabled</Status></VersioningConfiguration>'
    expect("versions in the storage", s3("PUT", "?versioning=", "-d", versions), "200")
    expect("rules of the storage", s3("PUT", "?policy=", "-d", policy) in ("200", "204"), True)


def override(folder):
    """Files for Compose: the containers know the authority of the test, and the resolver its DNS."""
    bundle = "/etc/resellermail/test/bundle.crt:/etc/ssl/certs/ca-certificates.crt:ro"
    services = {name: {"volumes": [bundle]} for name in (
        "api", "provisioning-worker", "billing-worker", "move-worker", "import-worker", "monitoring-worker", "usage-worker",
        "notification-worker", "stalwart", "proxy", "prometheus", "alertmanager", "webmail")}
    services["webmail"]["environment"] = {"NODE_EXTRA_CA_CERTS": "/etc/ssl/certs/ca-certificates.crt"}
    services["resolver"] = {"volumes": ["/etc/resellermail/test/unbound.conf:/etc/unbound/local.d/test.conf:ro"]}
    with open(f"{folder}/test.yml", "w") as file:
        json.dump({"services": services}, file, indent=1)
    # Nothing is signed here, and nobody has the real root.
    with open(f"{folder}/unbound.conf", "w") as file:
        file.write('server:\n  module-config: "iterator"\nforward-zone:\n  name: "."\n  forward-addr: 198.51.100.53\n')


# --- The person

ANSWERS = [
    (r"Domain of the portals.*: $", "example.com"),
    (r"Address of a person elsewhere.*: $", "postmaster@partner.example.org"),
    (r"Your email address, for the authority.*: $", "ops@partner.example.org"),
    (r"Token for the domain of example\.com: $", "web-token-1234567"),
    (r"Token for the domain of mail1.*: $", "mail-token-1234567"),
    (r"Domain for the permanent names.*: $", "names.example.net"),
    (r"Token for names\.example\.net.*: $", "names-token-1234567"),
    (r"Its mail server: $", "smtp.example.org"),
    (r"User name there: $", "test"),
    (r"User name: $", "platform"),
    (r"^Password: $", "provider-secret"),
    (r"^Token: $", "read-only-token"),
    (r"watchdog service.*: $", ""),
    (r"Address of the storage.*: $", "s3.example.org"),
    (r"Name of the bucket: $", "platform-backups"),
    (r"ID of the key: $", "backup-key-id"),
    (r"Its secret part: $", "backup-key-secret"),
    (r"Put these rules in place\?.*: $", "yes"),
    (r"Does it work\?.*: $", "yes"),
    (r"first administrator: $", "admin@partner.example.org"),
    # Whatever is proposed in [ ].
    (r"\[[^\]]+\]: $", ""),
]


def person(pid, *command):
    """Starts a command on the server and answers what it asks. --kill TEXT SECONDS: kills it
    and all that it has started so long after this text."""
    kill, after = None, 0
    if command[0] == "--kill":
        kill, after, command = command[1], float(command[2]), command[3:]
    inside = ["nsenter", "-t", pid, "-m", "-n", "--wdns=/opt/resellermail", "env", "-i", "HOME=/root", "TERM=dumb", "LANG=C.UTF-8",
              f"PATH={os.environ['PATH']}", "DEPLOY_LEAST_GB=1", "DEPLOY_UPGRADE_GB=1", *command]
    child, terminal = pty.fork()
    if child == 0:
        os.execvp(inside[0], inside)
    seen, open_line, deadline, quiet = "", "", None, time.time()
    while True:
        if deadline and time.time() > deadline:
            os.killpg(child, signal.SIGKILL)
            os.waitpid(child, 0)
            print(f"\nKILLED {after} s after: {kill}")
            sys.exit(137)
        if select.select([terminal], [], [], 0.2)[0]:
            try:
                data = os.read(terminal, 65536).decode(errors="replace").replace("\r", "")
            except OSError:
                break
            quiet = time.time()
            seen += data
            open_line = (open_line + data).rsplit("\n", 1)[-1]
            sys.stdout.write(data)
            sys.stdout.flush()
            if kill and not deadline and kill in seen:
                deadline = time.time() + after
        if not open_line:
            continue
        answer = next((text for asked, text in ANSWERS if re.search(asked, open_line)), None)
        if open_line.endswith("last six characters: "):
            answer = re.findall(r"AGE-SECRET-KEY-1[A-Z0-9]+", seen)[-1][-6:]
        if answer is not None:
            os.write(terminal, answer.encode() + b"\n")
            open_line = ""
        elif time.time() - quiet > 1500:
            os.killpg(child, signal.SIGKILL)
            fail(f"It waits for something: {open_line!r}")
        if keys := re.findall(r"AGE-SECRET-KEY-1[A-Z0-9]{58}", seen):
            # The safe.
            with open(f"{WORLD}/backup.key", "w") as file:
                file.write(keys[-1] + "\n")
    if link := re.search(r"https://\S+#token=\S+", seen):
        with open(f"{WORLD}/link", "w") as file:
            file.write(link[0])
    sys.exit(os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]))


def old(image):
    """A database as an older version leaves it, with its first administrator. Version 0.9 had
    no form for production, so this is all that can come from it."""
    known = dict(line.split("=", 1) for line in on_server("cat", ".env").splitlines() if "=" in line)

    def database(role, password):
        return f"postgres://{role}:{known[password]}@postgres/resellermail_platform"

    settings = {
        "RM__ENVIRONMENT": "development", "RM__DATABASE__URL": database("platform_app", "PLATFORM_APP_PASSWORD"),
        "RM__REDIS__URL": f"redis://:{known['REDIS_PASSWORD']}@redis/0", "RM__AUTH__SIGNING_KEY": known["AUTH_SIGNING_KEY"],
        "RM__AUTH__ENCRYPTION_KEYS": known["AUTH_ENCRYPTION_KEYS"], "RM__MAIL_NODES__NODE01__BASE_URL": "http://127.0.0.1:9",
        "RM__MAIL_NODES__NODE01__API_KEY": "none", "RM__PORTALS__ADMIN_URL": "https://admin.example.com",
        "RM__PORTALS__RESELLER_URL": "https://reseller.example.com", "RM__PORTALS__CUSTOMER_URL": "https://my.example.com",
        "RM__PORTALS__BRAND_URL": "https://{brand}.example.com", "RM__PORTALS__WEBMAIL_URL": "https://webmail.example.com",
        "RM__PORTALS__BRAND_WEBMAIL_URL": "https://{brand}-mail.example.com"}
    if not image.endswith(":0.9"):
        settings["RM__EMAILS__ENCRYPTION_KEYS"] = known["EMAILS_ENCRYPTION_KEYS"]

    def run(more, *command):
        options = [part for name, value in {**settings, **more}.items() for part in ("-e", f"{name}={value}")]
        return on_server("docker", "run", "--rm", "--network", "resellermail_data", *options, image, "resellermail-api", *command)

    run({"RM__DATABASE__MIGRATION_URL": database("platform_owner", "PLATFORM_OWNER_PASSWORD")}, "migrate")
    link = run({}, "create-admin", "admin@partner.example.org")
    with open(f"{WORLD}/link", "w") as file:
        file.write(re.search(r"https://\S+#token=\S+", link)[0])
    ok(f"a database made by {image}, with {sql('SELECT count(*) FROM _sqlx_migrations')} migrations and an administrator")


# --- A visitor

TLS = ssl.create_default_context(cafile=f"{WORLD}/bundle.crt") if os.path.exists(f"{WORLD}/bundle.crt") else None


def connect(port, name=None, source=VISITOR, address=SERVER):
    link = socket.create_connection((address, port), 30, (source, 0))
    return TLS.wrap_socket(link, server_hostname=name) if name else link


def get(host, path="/", method="GET", body=None, headers=None, tls=True, name=None):
    """Follows nothing. The certificate has to be right."""
    link = http.client.HTTPSConnection(host, timeout=60) if tls else http.client.HTTPConnection(host, timeout=60)
    link.sock = connect(443, name or host) if tls else connect(80)
    link.request(method, path, body, headers or {})
    answer = link.getresponse()
    text = answer.read()
    link.close()
    return answer.status, dict((key.lower(), value) for key, value in answer.getheaders()), text


token = None


def call(method, path, body=None, status=200, key=None, host="admin.example.com"):
    headers = {"content-type": "application/json", "origin": f"https://{host}",
               # A lie that nobody may believe.
               "x-forwarded-for": "203.0.113.200", "x-real-ip": "203.0.113.200"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    if key:
        headers["idempotency-key"] = key
    code, _, text = get(host, f"/api/v1{path}", method, json.dumps(body) if body is not None else None, headers)
    expect(f"{method} {path} {text[:300]}", code, status)
    return json.loads(text).get("data") if text else None


def totp(secret, step):
    digest = hmac.new(base64.b32decode(secret.replace(" ", "")), struct.pack(">Q", step), hashlib.sha1).digest()
    return f"{(struct.unpack('>I', digest[digest[19] & 15:][:4])[0] & 0x7FFFFFFF) % 1_000_000:06}"


def code(secret):
    """Each one works once."""
    path = f"{WORLD}/last-step"
    last = int(open(path).read()) if os.path.exists(path) else 0
    step = until("a new code", lambda: (now := int(time.time()) // 30) > last and now)
    with open(path, "w") as file:
        file.write(str(step))
    return totp(secret, step)


def sign_in():
    global token
    path, token = f"{WORLD}/second-factor", None
    login = {"email": "admin@partner.example.org", "password": PASSWORD}
    if not os.path.exists(path):
        with open(f"{WORLD}/link") as file:
            link = file.read()
        expect("the link of the first administrator", link.startswith("https://admin.example.com/"), True)
        call("POST", "/auth/invitation/accept", {"token": link.split("#token=")[1], "password": PASSWORD}, 204)
        token = call("POST", "/auth/login", login)["access_token"]
        # As if the email did not arrive: `install` names this command.
        by_hand = on_server("docker", "compose", "exec", "-T", "api", "resellermail-api", "mfa-setup-code", login["email"]).split()[-1]
        secret = call("POST", "/me/mfa/setup", {"email_code": by_hand})["secret"]
        token = call("POST", "/me/mfa/confirm", {"code": code(secret)})["sign_in"]["access_token"]
        with open(path, "w") as file:
            file.write(secret)
        return
    with open(path) as file:
        secret = file.read()
    token = call("POST", "/auth/login", login)["access_token"]
    token = call("POST", "/auth/mfa/verify", {"code": code(secret)})["access_token"]


def on_server(*command):
    with open(f"{FOLDER}/server.pid") as file:
        pid = file.read().strip()
    done = subprocess.run(["nsenter", "-t", pid, "-m", "-n", "--wdns=/opt/resellermail", *command], capture_output=True, text=True)
    expect(f"{command[:4]} {done.stderr[-400:]}", done.returncode, 0)
    return done.stdout.strip()


def sql(text):
    return on_server("docker", "compose", "exec", "-T", "postgres", "psql", "-U", "postgres", "-d", "resellermail_platform",
                     "-v", "ON_ERROR_STOP=1", "-XqtAc", text)


def web():
    for host in ("admin.example.com", "reseller.example.com", "my.example.com", "webmail.example.com"):
        status, headers, _ = get(host, "/some?page=1", tls=False)
        expect(f"http://{host}", (status, headers.get("location")), (301, f"https://{host}/some?page=1"))
    ok("web: HTTP leads to HTTPS")
    for host in ("admin.example.com", "reseller.example.com", "my.example.com", "webmail.example.com"):
        status, headers, text = get(host)
        for _ in range(3):
            if status in (302, 303, 307, 308):
                status, headers, text = get(host, urllib.parse.urlparse(headers["location"]).path)
        expect(f"https://{host}", (status, b"<html" in text), (200, True))
        if host != "webmail.example.com":
            expect(f"protection of {host}", "max-age" in headers.get("strict-transport-security", ""), True)
    status, _, text = get("not-a-brand.example.com", "/api/v1/none")
    expect("a brand reaches the API", (status, b"page not found" in text), (404, False))
    # Nothing answers for a name that is not ours.
    status, _, text = get("other.example.org", name="admin.example.com")
    expect("another name", status, 404)
    old = ssl.create_default_context(cafile=f"{WORLD}/bundle.crt")
    with warnings.catch_warnings(action="ignore"):
        old.maximum_version = ssl.TLSVersion.TLSv1_1
    try:
        old.set_ciphers("ALL:@SECLEVEL=0")
        old.wrap_socket(connect(443), server_hostname="admin.example.com")
        fail("TLS 1.1 is accepted")
    except (ssl.SSLError, OSError):
        pass
    ok("web: portals, webmail and brands have a valid certificate; old TLS and other names are refused")

    def watched():
        figures = on_server("docker", "compose", "exec", "-T", "monitoring-worker", "curl", "-s", "http://127.0.0.1:9000/metrics")
        return [re.findall(rf"^resellermail_portal_{figure}{{.*}} (\S+)$", figures, re.M) for figure in ("answers", "certificate_right")]
    # It looks once a minute, and at first there was no certificate.
    until("the monitoring worker sees the certificates", lambda: watched() == [["1"] * 5] * 2, 90)
    ok("web: the monitoring worker sees that the proxy has the right certificate for all five names")
    sign_in()
    expect("who signed in", call("GET", "/me")["email"], "admin@partner.example.org")
    ip = sql("SELECT host(ip) FROM identity.user_sessions ORDER BY created_at DESC LIMIT 1")
    expect("address of the session", ip, VISITOR)
    ok("web: the first administrator signs in with a second factor, and the platform knows the real address")
    # The email for a forgotten password goes out over the provider, with TLS and password.
    call("POST", "/auth/password/forgot", {"email": "admin@partner.example.org"}, 202)
    until("the email over the provider", lambda: mails("198.51.100.8", "to:admin@partner.example.org"), 90)
    ok("web: emails of the platform go out over the provider")


def mails(server, query):
    link = http.client.HTTPConnection(server, 8025, timeout=20)
    link.request("GET", "/api/v1/search?" + urllib.parse.urlencode({"query": query}))
    return json.loads(link.getresponse().read())["messages"]


def raw_mail(server, number):
    link = http.client.HTTPConnection(server, 8025, timeout=20)
    link.request("GET", f"/api/v1/message/{number}/raw")
    return link.getresponse().read().decode()


class Imap(imaplib.IMAP4_SSL):
    def _create_socket(self, timeout):
        return connect(993, "mail1.example.com", PROGRAM)


def inbox(address=ANNA):
    """Subject and whole head of each message, wherever it was put."""
    server = Imap("mail1.example.com")
    try:
        server.login(address, PASSWORD)
        found = {}
        for folder in ("INBOX", '"Junk Mail"'):
            server.select(folder, readonly=True)
            for part in server.fetch("1:*", "(BODY.PEEK[HEADER])")[1]:
                if isinstance(part, tuple):
                    head = part[1].decode(errors="replace")
                    found[re.search(r"^Subject: (.*?)\r?$", head, re.M | re.I)[1]] = head
        return found
    finally:
        server.shutdown()


def message(sender, to, subject):
    return (f"From: Test Person <{sender}>\r\nTo: {to}\r\nSubject: {subject}\r\nDate: {email.utils.formatdate()}\r\n"
            f"Message-ID: <{uuid.uuid4()}@{sender.split('@')[1]}>\r\nMIME-Version: 1.0\r\n"
            "Content-Type: text/plain; charset=utf-8\r\n\r\nHello, here are the notes of our meeting.\r\n")


def customer():
    if sql("SELECT count(*) FROM mail.mailboxes") != "0":
        return
    reseller = call("POST", "/resellers", {"name": f"Test Hosting {uuid.uuid4().hex[:4]}", "kind": "master", "contact_email": "office@partner.example.org"}, 201)["id"]
    owner = call("POST", "/customers", {"name": "Test Shop", "reseller": reseller, "contact_email": "shop@partner.example.org"}, 201)["id"]
    domain = sql(f"SELECT id FROM mail.domains WHERE name = '{DOMAIN}'") or \
        call("POST", "/domains", {"customer": owner, "name": DOMAIN}, 201)["id"]
    # The proof of ownership asks public resolvers, which the test does not have.
    sql(f"""UPDATE mail.domains SET status = 'verified', verified_at = now(), next_run_at = now(), leased_until = NULL,
            mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01') WHERE id = '{domain}'""")
    owner = sql(f"SELECT customer_id FROM mail.domains WHERE id = '{domain}'")
    until("the domain", lambda: call("GET", f"/domains/{domain}")["status"] == "active")
    sql(f"UPDATE mail.domains SET sending_since = now() WHERE id = '{domain}'")
    if not call("GET", "/tax-settings"):
        call("POST", "/tax-settings", {
            "valid_from": sql("SELECT billing.today()"), "legal_name": "Test Mail Private Limited",
            "address": "4 Park Street, Kolkata 700016", "state_code": "19", "sac": "998315",
            "gstin": "19AAACD1234E1Z6", "rate_bp": 0, "receipt_vouchers": False}, 201)
    plan = call("POST", "/plans", {"name": f"Test {uuid.uuid4().hex[:4]}", "mailboxes": 5, "storage_bytes": 5 << 30, "domains": 1,
                                   "forwarders": 5, "aliases": 5, "api_access": False}, 201)["id"]
    call("POST", "/prices", {"plan": plan, "interval": "month", "base_minor": 0}, 201)
    for who in (owner, sql(f"SELECT reseller_id FROM customer.customers WHERE id = '{owner}'")):
        call("PUT", f"/billing-profiles/{who}", {"legal_name": "Test LLP", "address": "8 Residency Road, Bengaluru 560025",
                                                 "state_code": "29"})
    order = {"customer": owner, "plan": plan, "interval": "month"}
    order["amount_minor"] = call("POST", "/subscriptions/preview", order)["amount_minor"]
    call("POST", "/subscriptions", order, 201, key=f"test-{owner}")
    mailbox = call("POST", "/mailboxes", {"address": ANNA, "password": PASSWORD, "display_name": "Anna Berg"}, 202)["id"]
    until("the mailbox", lambda: call("GET", f"/mailboxes/{mailbox}")["pending"] is False)


class Smtp(smtplib.SMTP):
    def _get_socket(self, host, port, timeout):
        return connect(port, None, self.origin)


class Smtps(smtplib.SMTP):
    def _get_socket(self, host, port, timeout):
        return connect(port, "mail1.example.com", PROGRAM)


def mail():
    sign_in()
    customer()
    run = uuid.uuid4().hex[:8]
    # In: another mail server delivers on port 25, encrypted, the certificate has to be right.
    Smtp.origin = VISITOR
    with Smtp("mail1.example.com", 25, "mx.partner.example.org", 60) as server:
        server.starttls(context=TLS)
        server.ehlo()
        server.sendmail(OUTSIDE, [ANNA], message(OUTSIDE, ANNA, f"in {run}"))
    head = until("mail from outside", lambda: inbox().get(f"in {run}"))
    expect("the real address of the other server", VISITOR in head, True)
    ok("mail: from outside on port 25 with a valid certificate, and the mail server knows the real address")
    # Nobody may use it for mail to others.
    with Smtp("mail1.example.com", 25, "mx.partner.example.org", 60) as server:
        server.mail(OUTSIDE)
        expect("mail for others", server.rcpt("someone@elsewhere.example.org")[0] >= 500, True)
    # Out: a mail program signs in on port 465.
    with Smtps("mail1.example.com", 465, "laptop", 60) as server:
        server.login(ANNA, PASSWORD)
        server.sendmail(ANNA, [OUTSIDE], message(ANNA, OUTSIDE, f"out {run}"))
    arrived = until("mail to outside", lambda: mails("198.51.100.25", f'subject:"out {run}"'), 120)
    raw = raw_mail("198.51.100.25", arrived[0]["ID"])
    expect("a signature with DKIM", "DKIM-Signature:" in raw and f"d={DOMAIN}" in raw, True)
    expect("from the address of this server", f"[{SERVER}]" in raw, True)
    ok("mail: to outside, signed, from the address of the server")
    for port, hello in ((995, b"+OK"), (4190, b'"')):
        link = connect(port, "mail1.example.com") if port == 995 else connect(port)
        expect(f"port {port}", link.recv(200).startswith(hello), True)
        link.close()
    # The permanent name of a customer has a valid certificate as well.
    connect(993, "any-code.names.example.net").close()
    with Smtp("mail1.example.com", 587, "laptop", 30) as server:
        server.ehlo()
        expect("sign-in before the encryption", server.has_extn("auth"), False)
        server.starttls(context=TLS)
        server.login(ANNA, PASSWORD)
    ok("mail: port 587, POP3, filters, permanent names")


async def reachable(address):
    limit, found = asyncio.Semaphore(3000), set()

    async def one(port):
        async with limit:
            try:
                _, writer = await asyncio.wait_for(asyncio.open_connection(address, port), 2)
                found.add(port)
                writer.close()
            except (OSError, asyncio.TimeoutError):
                pass

    await asyncio.gather(*(one(port) for port in range(1, 65536)))
    # Once more, slowly: one that is only slow is not closed.
    for port in OPEN - found:
        await one(port)
    return found


def scan(*more):
    addresses = [SERVER] + ([SERVER6] if os.path.exists("/proc/sys/net/ipv6") else [])
    for address in addresses:
        found = asyncio.run(reachable(address))
        wanted = OPEN | {int(port) for port in more}
        expect(f"open ports of {address}", sorted(found), sorted(wanted))
        ok(f"scan of all ports of {address}: open are {' '.join(map(str, sorted(found)))}")


def secrets(pid):
    """No secret of .env is where others can see it."""
    known = {}
    for line in on_server("cat", ".env").splitlines() + on_server("cat", ".env.move").splitlines() + on_server("cat", ".env.import").splitlines() + on_server("cat", ".env.absence").splitlines():
        name, _, value = line.partition("=")
        if re.search("PASSWORD|SECRET|TOKEN|KEY|CIPHER", name) and "KEY_ID" not in name and len(value) >= 8:
            for part in value.split(","):
                known[part.partition(":")[2] if name.endswith("ENCRYPTION_KEYS") else part] = name
    expect("there are secrets", len(known) > 25, True)
    running = on_server("bash", "-c", "docker inspect $(docker ps -aq)")
    places = {"docker inspect": running, "docker compose config": on_server("docker", "compose", "--profile", "*", "config"),
              "ps": on_server("ps", "axww", "-o", "args"), "docker history": on_server(
                  "bash", "-c", "docker image ls -q | sort -u | xargs -n1 docker history --no-trunc")}
    for place, text in places.items():
        shown = [name for value, name in known.items() if value in text]
        expect(f"secrets in {place}", shown, [])
    for path, mode in ((".", "700"), (".env", "600"), (".env.move", "600"), (".env.import", "600"), (".env.absence", "600"), (".secrets", "700"), (".mail-nodes", "600")):
        expect(f"rights of {path}", on_server("stat", "-c", "%a %U", path), f"{mode} root")
    names = {one["Config"]["Labels"].get("com.docker.compose.service") for one in json.loads(running)}
    expect("things for development", names & {"mailpit", "backup-storage", "mail-dns", "stalwart2"}, set())
    config = places["docker compose config"] + on_server("cat", ".env")
    expect("settings for development", re.findall(r"\bDEV_\w+|STALWART_PEER_CERTIFICATES|RECOVERY_ADMIN: .\w+:", config), [])
    published = {}
    for one in json.loads(running):
        for ports in (one["NetworkSettings"]["Ports"] or {}).values():
            for port in ports or []:
                if port["HostIp"] not in ("127.0.0.1", "::1"):
                    published[int(port["HostPort"])] = one["Name"]
    expect("published ports", set(published), OPEN)
    ok(f"secrets: none of {len(known)} in docker inspect, docker compose config, ps or the images; nothing of development")


KEPT = {"people": "SELECT id, email, status FROM identity.users", "customers": "SELECT id, name FROM customer.customers",
        "domains": "SELECT id, name, status, mail_node_id FROM mail.domains", "mailboxes": "SELECT id, state FROM mail.mailboxes"}


def state():
    return {"rows": {name: sorted(sql(query).splitlines()) for name, query in KEPT.items()}, "mail": sorted(inbox())}


def note():
    with open(f"{WORLD}/noted", "w") as file:
        json.dump(state(), file)


def same():
    with open(f"{WORLD}/noted") as file:
        expect("the data", state(), json.load(file))
    sign_in()


def lose():
    """Deletes one message for good."""
    subject = next(iter(sorted(inbox())))
    server = Imap("mail1.example.com")
    try:
        server.login(ANNA, PASSWORD)
        for folder in ("INBOX", '"Junk Mail"'):
            server.select(folder)
            for number in server.search(None, "SUBJECT", f'"{subject}"')[1][0].split():
                server.store(number, "+FLAGS", "\\Deleted")
            server.expunge()
    finally:
        server.shutdown()
    expect("the deleted mail", subject in inbox(), False)
    with open(f"{WORLD}/lost", "w") as file:
        file.write(subject)


def found():
    with open(f"{WORLD}/lost") as file:
        subject = file.read()
    server = Imap("mail1.example.com")
    try:
        server.login(ANNA, PASSWORD)
        # "Restored", with the old folders below it.
        folders = [re.search(r'"?([^"]+)"?$', line.decode())[1] for line in server.list()[1]]
        there = 0
        for folder in (f for f in folders if f.startswith("Restored")):
            server.select(f'"{folder}"', readonly=True)
            there += len(server.search(None, "SUBJECT", f'"{subject}"')[1][0].split())
    finally:
        server.shutdown()
    expect("the lost mail in the folder Restored", there, 1)
    ok("one mailbox: a deleted mail is back, out of the backup")


def shown(port, name):
    return ssl.DER_cert_to_PEM_cert(connect(port, name).getpeercert(True))


def renew():
    """Both certificates are replaced while the programs go on."""
    def runs():
        return on_server("bash", "-c", "docker inspect -f '{{.State.StartedAt}}' $(docker compose ps -q proxy stalwart)")

    before, started = {443: shown(443, "admin.example.com"), 993: shown(993, "mail1.example.com")}, runs()
    lasts = 3000
    until("new certificates", lambda: shown(443, "admin.example.com") != before[443]
          and shown(993, "mail1.example.com") != before[993], lasts)
    expect("the programs went on", runs(), started)
    ok("renewal: proxy and mail server got new certificates by themselves, without a restart")


{"cloudflare": cloudflare, "storage": storage, "override": override, "person": person, "old": old, "web": web, "mail": mail,
 "scan": scan, "secrets": secrets, "note": note, "same": same, "lose": lose, "found": found, "renew": renew, "enter": enter, "doctor": doctor}[sys.argv[1]](*sys.argv[2:])
