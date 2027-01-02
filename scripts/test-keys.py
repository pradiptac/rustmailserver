#!/usr/bin/env python3
"""Replaces the keys and passwords of the platform on a small one of its own, and shows that
nobody has to sign in again, no email is lost, and owners of mailboxes who are just setting up
two-step sign-in can finish. This is how docs/10-docker-deployment.md says to do it. The keys
of the mail server are not replaced here.

    python3 scripts/test-keys.py
    OLD_IMAGE=resellermail/platform:0.9 python3 scripts/test-keys.py   begins with version 0.9

PLATFORM_IMAGE is the image to test. BINARIES names a folder with programs that are newer
than those in the image. All secrets are given as files. Touches nothing else on this
machine, and removes everything at the end."""

import base64, hashlib, hmac, http.cookies, json, os, re, secrets, shutil, struct, subprocess, sys
import tempfile, time, urllib.error, urllib.request

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
NAME = os.environ.get("TEST_NAME", "resellermail-keys-test")
NEW = os.environ.get("PLATFORM_IMAGE", "resellermail/platform:dev")
OLD = os.environ.get("OLD_IMAGE")
BINARIES = os.environ.get("BINARIES")
ORIGIN = "http://localhost:3000"
EMAIL, PASSWORD = "admin@keys.example.com", "orbit-lantern-violet-42"
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))
FOLDER = tempfile.mkdtemp(prefix="keys-test-")
os.chmod(FOLDER, 0o755)  # the programs run as another user


def docker(*args, check=True):
    done = subprocess.run(["docker", *args], capture_output=True, text=True)
    if check and done.returncode:
        sys.exit(f"FAIL  docker {args[0]} {args[1]}: {done.stderr[-600:]}")
    return done.stdout.strip()


def ok(text):
    print(f"ok    {text}", flush=True)


def expect(what, value, wanted):
    if value != wanted:
        sys.exit(f"FAIL  {what}: {value!r} instead of {wanted!r}")


def until(what, check, seconds=60):
    end = time.time() + seconds
    while time.time() < end:
        if value := check():
            return value
        time.sleep(0.25)
    sys.exit(f"FAIL  no result in {seconds} s: {what}")


def key(name):
    return f"{name}:{base64.b64encode(secrets.token_bytes(32)).decode()}"


def signing_key():
    made = subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-outform", "DER"],
                          check=True, capture_output=True).stdout
    return base64.b64encode(made).decode()


def public_half(private):
    """The command of the instructions."""
    command = "openssl base64 -d -A | openssl pkey -inform DER -pubout -outform DER | tail -c 32 | openssl base64 -A"
    return subprocess.run(command, shell=True, check=True, input=private.encode(), capture_output=True).stdout.decode()


# What is in the files of the processes.
secret = {
    "postgres": secrets.token_hex(24), "redis": secrets.token_hex(24), "signing": signing_key(), "public": "",
    "two_step": key("a1"), "emails": key("e1"), "mailboxes": key("m1"),
}
# Of the mail server, which comes late: only the last key needs it.
mail = {}


def database(role="platform_app"):
    return f"postgres://{role}:{secret['postgres']}@{NAME}-pg/resellermail_platform"


def settings(program, old):
    common = {"RM__ENVIRONMENT": "development"}
    hidden = {"RM__DATABASE__URL": database()}
    if program == "migrate" or old:
        hidden["RM__REDIS__URL"] = f"redis://:{secret['redis']}@{NAME}-redis/0"
    if program == "migrate":
        hidden["RM__DATABASE__MIGRATION_URL"] = database("platform_owner")
        return common, hidden
    portals = {"ADMIN": ORIGIN, "RESELLER": "http://localhost:3001", "CUSTOMER": "http://localhost:3002",
               "BRAND": "http://{brand}.localhost:3002", "WEBMAIL": "http://webmail.localhost:8090",
               "BRAND_WEBMAIL": "http://{brand}-mail.localhost:8090"}
    common |= {f"RM__PORTALS__{name}_URL": value for name, value in portals.items()}
    if program == "api":
        hidden["RM__REDIS__URL"] = f"redis://:{secret['redis']}@{NAME}-redis/0"
        # Nobody is there until the last key. Only the mail queue would need it.
        common["RM__MAIL_NODES__NODE01__BASE_URL"] = f"http://{NAME}-mail:8080" if mail else "http://127.0.0.1:9"
        hidden["RM__MAIL_NODES__NODE01__API_KEY"] = mail.get("STALWART_QUEUE_KEY", "none")
        common["RM__AUTH__PREVIOUS_PUBLIC_KEYS"] = secret["public"]
    elif program == "provisioning":
        common |= {"RM__MAIL_NODES__NODE01__BASE_URL": f"http://{NAME}-mail:8080", "RM__MAIL_NODES__NODE01__HOSTNAME": "mail.keys.test"}
        hidden |= {"RM__MAIL_NODES__NODE01__API_KEY": mail["STALWART_API_KEY"], "RM__MAILBOXES__ENCRYPTION_KEYS": secret["mailboxes"]}
        return common, hidden
    else:
        common |= {"RM__SMTP__HOST": f"{NAME}-mailpit", "RM__SMTP__PORT": "1025", "RM__SMTP__TLS": "none",
                   "RM__SMTP__FROM": "Keys <no-reply@keys.example.com>"}
    if program == "api" or old:
        hidden |= {"RM__AUTH__SIGNING_KEY": secret["signing"], "RM__AUTH__ENCRYPTION_KEYS": secret["two_step"]}
    if not old:
        hidden["RM__EMAILS__ENCRYPTION_KEYS"] = secret["emails"]
    if program == "api" and mail:
        hidden["RM__MAILBOXES__ENCRYPTION_KEYS"] = secret["mailboxes"]
    return common, hidden


def start(program, *command, old=False, wait=True):
    """The program with the present secrets, instead of the one that runs."""
    docker("rm", "-f", f"{NAME}-{program}", check=False)
    common, hidden = settings(program, old)
    if old:  # version 0.9 cannot read files
        common |= hidden
    else:
        folder = os.path.join(FOLDER, program)
        shutil.rmtree(folder, ignore_errors=True)
        os.makedirs(folder)
        for name, value in hidden.items():
            with open(os.path.join(folder, name), "w") as file:
                file.write(value + "\n")
            common[f"{name}__FILE"] = f"/run/secrets/{name}"
    binary = {"worker": "resellermail-notification-worker", "provisioning": "resellermail-provisioning-worker"}.get(program, "resellermail-api")
    options = ["-v", f"{FOLDER}/{program}:/run/secrets:ro"] if not old else []
    if BINARIES and not old:
        options += ["-v", f"{os.path.abspath(BINARIES)}/{binary}:/usr/local/bin/{binary}:ro"]
    if program == "api":
        options += ["-p", "127.0.0.1::8000"]
    environment = [part for name, value in common.items() for part in ("-e", f"{name}={value}")]
    image = OLD if old else NEW
    if program == "migrate":
        docker("run", "--rm", "--network", NAME, *options, *environment, image, binary, *command)
        return
    docker("run", "-d", "--name", f"{NAME}-{program}", "--network", NAME, *options, *environment, image, binary,
           *command)
    if wait:
        health = ["exec", f"{NAME}-{program}", "curl", "-sf", "http://127.0.0.1:8000/health/ready"]
        try:
            until(f"{program} is ready", lambda: docker(*health, check=False))
        except SystemExit:
            print(docker("logs", "--tail", "20", f"{NAME}-{program}", check=False))
            raise


def stop(program):
    docker("rm", "-f", f"{NAME}-{program}")


def port(name, inside):
    return docker("port", f"{NAME}-{name}", str(inside)).splitlines()[0].rsplit(":", 1)[1]


token = cookie = None


def call(method, path, body=None, status=200):
    global cookie
    headers = {"content-type": "application/json", "origin": ORIGIN}
    if token:
        headers["authorization"] = f"Bearer {token}"
    if cookie:
        headers["cookie"] = f"__Host-rm_refresh={cookie}"
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(f"http://127.0.0.1:{port('api', 8000)}/api/v1{path}", data, headers, method=method)
    try:
        reply = NO_PROXY.open(request, timeout=30)
    except urllib.error.HTTPError as error:
        reply = error
    with reply:
        text = reply.read()
        jar = http.cookies.SimpleCookie(reply.headers.get("set-cookie", ""))
        if "__Host-rm_refresh" in jar:
            cookie = jar["__Host-rm_refresh"].value
        if status is None:
            return reply.status
        expect(f"{method} {path} {text[:300]}", reply.status, status)
        return json.loads(text).get("data") if text else None


last_step = 0


def code(shared):
    """Each one works once, so it may have to wait for the next."""
    global last_step
    last_step = until("a new code", lambda: (now := int(time.time()) // 30) > last_step and now)
    digest = hmac.new(base64.b32decode(shared), struct.pack(">Q", last_step), hashlib.sha1).digest()
    return f"{(struct.unpack('>I', digest[digest[19] & 15:][:4])[0] & 0x7FFFFFFF) % 1_000_000:06}"


def sign_in(shared, stays=False):
    """A new sign-in that needs the stored secret. The session before goes on, unless it `stays`."""
    global token, cookie
    kept, token, cookie = (token, cookie), None, None
    answer = call("POST", "/auth/login", {"email": EMAIL, "password": PASSWORD})
    expect("stage", answer["stage"], "mfa_pending")
    token = answer["access_token"]
    answer = call("POST", "/auth/mfa/verify", {"code": code(shared)})
    expect("stage", answer["stage"], "active")
    if stays:
        token = answer["access_token"]
    else:
        token, cookie = kept


def session_goes_on(what):
    expect(f"{what}: the access token", call("GET", "/me", status=None), 200)
    refresh(what)


def refresh(what):
    global token
    token = call("POST", "/auth/refresh")["access_token"]
    expect(what, call("GET", "/me", status=None), 200)


# ------------------------------------------------------------------ mailboxes, for the last key

def mail_server():
    """A real one, because only that says whether the password and the code of an owner are right."""
    recovery = secrets.token_hex(16)
    sql("CREATE ROLE stalwart_node01 LOGIN PASSWORD 'test'")
    sql("CREATE DATABASE stalwart_mail_node01 OWNER stalwart_node01")
    docker("run", "-d", "--name", f"{NAME}-mail", "--network", NAME, "--init", "--hostname", "mail.keys.test", "-p", "127.0.0.1::8080",
           "-e", "STALWART_DB_PASSWORD=test", "-e", f"STALWART_RECOVERY_ADMIN=recovery:{recovery}", "resellermail/stalwart:1.3.2-agpl")

    def bootstrap(*command):
        until("the mail server", lambda: docker("exec", f"{NAME}-mail", "curl", "-sf", "http://127.0.0.1:8080/healthz/live", check=False) or answers(), 90)
        environment = {**os.environ, "STALWART_URL": f"http://127.0.0.1:{port('mail', 8080)}", "STALWART_RECOVERY_PASSWORD": recovery,
                       "STALWART_NODE": "node01", "STALWART_HOSTNAME": "mail.keys.test", "STALWART_DB_HOST": f"{NAME}-pg", "NO_PROXY": "*"}
        done = subprocess.run(["python3", f"{ROOT}/scripts/stalwart_bootstrap.py", *command], capture_output=True, text=True, env=environment)
        if done.returncode:
            sys.exit(f"FAIL  {command}: {done.stdout[-600:]}{done.stderr[-600:]}")
        return done.stdout

    def answers():
        try:
            with NO_PROXY.open(f"http://127.0.0.1:{port('mail', 8080)}/healthz/live", timeout=2) as reply:
                return reply.status == 200
        except OSError:
            return False

    bootstrap("init")
    docker("restart", f"{NAME}-mail")
    bootstrap("webmail")
    mail.update(line.split("=", 1) for line in bootstrap("create-keys").split() if "=" in line)
    docker("restart", f"{NAME}-mail")
    bootstrap("session-limit")


def mailboxes(*names):
    """Of a customer with a domain. Its proof and its DNS are not what this is about."""
    customer = call("POST", "/customers", {"name": "One"}, 201)["id"]
    sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
    domain = call("POST", "/domains", {"customer": customer, "name": "one.test"}, 201)["id"]
    sql(f"""INSERT INTO infrastructure.mail_nodes (id, name, hostname) VALUES (uuidv7(), 'node01', 'mail.keys.test') ON CONFLICT DO NOTHING;
            UPDATE mail.domains SET status = 'verified', verified_at = now(), next_run_at = now(), leased_until = NULL,
                mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01') WHERE id = '{domain}'""")
    until("the domain", lambda: call("GET", f"/domains/{domain}")["status"] == "active")
    made = {}
    for name in names:
        made[name] = call("POST", "/mailboxes", {"address": f"{name}@one.test", "password": PASSWORD}, 202)["id"]
        until(name, lambda: not call("GET", f"/mailboxes/{made[name]}")["pending"])
    return made


class Owner:
    """The owner of a mailbox on its page, with a link of the administrator."""

    def __init__(self, box):
        link = call("POST", f"/mailboxes/{box}/two-step/link", {"link": True}, 202)["security_link"]
        self.box, self.cookie = box, None
        self.page("/open", {"token": link.split("#token=")[1], "password": PASSWORD})
        self.secret = self.page("/two-step/begin", {"password": PASSWORD})["secret"].replace(" ", "")

    def page(self, path, body, status=200):
        headers = {"content-type": "application/json", **({"cookie": self.cookie} if self.cookie else {})}
        request = urllib.request.Request(f"http://127.0.0.1:{port('api', 8000)}/api/v1/mailbox-security{path}", json.dumps(body).encode(), headers)
        try:
            reply = NO_PROXY.open(request, timeout=60)
        except urllib.error.HTTPError as error:
            reply = error
        with reply:
            text = reply.read()
            self.cookie = (reply.headers.get("set-cookie") or self.cookie or "").split(";")[0]
            expect(f"{path} of the page of owners {text[:300]}", reply.status, status)
            return json.loads(text).get("data")

    def confirm(self, status=200):
        digest = hmac.new(base64.b32decode(self.secret), struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
        now = f"{(struct.unpack('>I', digest[digest[19] & 15:][:4])[0] & 0x7FFFFFFF) % 1_000_000:06}"
        return self.page("/two-step/confirm", {"code": now}, status)

    def has_it(self):
        return until("the mail server has it", lambda: call("GET", f"/mailboxes/{self.box}")["two_step"])


def key_of_mailboxes(shared):
    """What it seals lives for minutes, so nothing is encrypted again. Both keys are there in between."""
    mail_server()
    start("api")
    start("provisioning")
    box = mailboxes("open", "waits", "late", "new")
    # The administrator enters his password once more, which counts for ten minutes.
    confirm = {"password": PASSWORD, "code": code(shared)}
    call("POST", f"/mailboxes/{box['late']}/two-step/link", {"link": True, "confirm": confirm}, 202)
    people = {name: Owner(box[name]) for name in ("open", "waits", "late")}
    # This one has entered the code, and the worker has not been there yet.
    stop("provisioning")
    expect("recovery codes", len(people["waits"].confirm()["recovery_codes"]), 10)
    former = secret["mailboxes"]
    for owner in people.values():
        for word in (owner.secret, former.split(":")[1]):
            expect("the secret of an owner in the database", sql(f"SELECT count(*) FROM mail.mailbox_security s WHERE s::text LIKE '%{word}%'"), "0")
    secret["mailboxes"] = f"{key('m2')},{former}"
    start("api")
    start("provisioning")
    people["waits"].has_it()
    expect("recovery codes", len(people["open"].confirm()["recovery_codes"]), 10)
    people["open"].has_it()
    people["new"] = Owner(box["new"])
    secret["mailboxes"] = secret["mailboxes"].split(",")[0]
    start("api")
    start("provisioning")
    expect("recovery codes", len(people["new"].confirm()["recovery_codes"]), 10)
    people["new"].has_it()
    # Who waits longer than the 15 minutes of the instructions begins again, and that works.
    people["late"].confirm(status=409)
    people["late"].secret = people["late"].page("/two-step/begin", {"password": PASSWORD})["secret"].replace(" ", "")
    people["late"].confirm()
    people["late"].has_it()
    ok("key of mailboxes: two-step sign-in that owners had begun or just confirmed is finished, the old key opens nothing")


def reset_emails():
    with NO_PROXY.open(f"http://127.0.0.1:{port('mailpit', 8025)}/api/v1/search?query=subject:password") as reply:
        return json.load(reply)["messages_count"]


def queue_email():
    call("POST", "/auth/password/forgot", {"email": EMAIL}, status=None)


def waiting():
    return sql("SELECT count(*) FROM identity.outgoing_emails WHERE status = 'queued'")


def sql(text):
    return docker("exec", f"{NAME}-pg", "psql", "-U", "postgres", "-d", "resellermail_platform", "-qtAc", text)


def renew():
    print("      " + docker("exec", f"{NAME}-api", "resellermail-api", "renew-encryption").replace("\n", "\n      "))


def remove():
    for part in ("api", "worker", "provisioning", "mail", "pg", "redis", "mailpit"):
        docker("rm", "-fv", f"{NAME}-{part}", check=False)
    docker("network", "rm", NAME, check=False)


def everything():
    global token
    docker("network", "create", NAME)
    docker("run", "-d", "--name", f"{NAME}-pg", "--network", NAME, "--tmpfs", "/var/lib/postgresql",
           "-e", "POSTGRES_PASSWORD=x", "-e", f"PLATFORM_OWNER_PASSWORD={secret['postgres']}",
           "-e", f"PLATFORM_APP_PASSWORD={secret['postgres']}",
           "-v", f"{ROOT}/infrastructure/postgres/init.sh:/docker-entrypoint-initdb.d/init.sh:ro",
           "docker.io/library/postgres:18", "-c", "fsync=off")
    docker("run", "-d", "--name", f"{NAME}-redis", "--network", NAME, "docker.io/library/redis:8",
           "redis-server", "--requirepass", secret["redis"])
    docker("run", "-d", "--name", f"{NAME}-mailpit", "--network", NAME, "-p", "127.0.0.1::8025",
           "docker.io/axllent/mailpit:v1.35.1")
    ready = ["exec", f"{NAME}-pg", "pg_isready", "-h", "127.0.0.1", "-U", "postgres"]
    until("PostgreSQL", lambda: "accepting" in docker(*ready, check=False))

    first = {"old": bool(OLD)}
    start("migrate", "migrate", **first)
    start("api", **first)
    link = docker("exec", f"{NAME}-api", "resellermail-api", "create-admin", EMAIL)
    invitation = re.search(r"#token=(\S+)", link)[1]
    call("POST", "/auth/invitation/accept", {"token": invitation, "password": PASSWORD, "display_name": "Key Test"}, None)
    token = call("POST", "/auth/login", {"email": EMAIL, "password": PASSWORD})["access_token"]
    by_email = None if OLD else docker("exec", f"{NAME}-api", "resellermail-api", "mfa-setup-code", EMAIL).split()[-1]
    shared = call("POST", "/me/mfa/setup", {"email_code": by_email} if by_email else {})["secret"]
    token = call("POST", "/me/mfa/confirm", {"code": code(shared)})["sign_in"]["access_token"]
    until("nothing waits", lambda: start("worker", **first) or waiting() == "0")
    stop("worker")
    sent = reset_emails()
    queue_email()
    expect("emails that wait", waiting(), "1")

    if OLD:
        # Nothing but the new version and one new setting.
        start("migrate", "migrate")
        start("worker")
        time.sleep(5)
        expect("emails that wait for their key", (waiting(), sql("SELECT max(attempts) FROM identity.outgoing_emails WHERE status = 'queued'")), ("1", "0"))
        start("api")
        # The cookie has a new name since 0.10, so everybody signs in once more.
        expect("the access token after the upgrade", call("GET", "/me", status=None), 200)
        call("POST", "/auth/refresh", status=401)
        token = cookie = None
        sign_in(shared, stays=True)
        refresh("the new session")
        sent = until("the email from before the upgrade", lambda: reset_emails() > sent and reset_emails())
        ok("upgrade from version 0.9: the email that waited arrives, the second factor goes on, one new sign-in")
    else:
        start("worker")
        sent = until("the email", lambda: reset_emails() > sent and reset_emails())

    # --- Keys of emails: new one in front, everywhere at once; encrypt again; old one away.
    stop("worker")
    queue_email()
    # Seals the secret of the messages to a selling portal too.
    receiver = {"url": "https://shop.keys.example/hooks", "confirm": {"password": PASSWORD, "code": code(shared)}}
    call("PUT", "/selling-webhook", receiver, 201)
    former = secret["emails"]
    secret["emails"] = f"{key('e2')},{former}"
    start("api")
    renew()
    secret["emails"] = secret["emails"].split(",")[0]
    start("api")
    start("worker")
    until("the email that waited", lambda: reset_emails() > sent)
    ok("key of emails: replaced while an email waited, which then arrived")
    # There is no such server. But whoever gets so far has opened the secret.
    call("POST", "/selling-webhook/test", status=202)
    sent_to = lambda: sql("SELECT problem FROM infrastructure.webhook_messages WHERE state = 'given_up'")
    expect("the message to the selling portal", until("the message", sent_to), "unknown_name")
    ok("key of emails: messages to the selling portal are signed on with their secret")

    # --- Keys of two-step sign-in.
    former = secret["two_step"]
    secret["two_step"] = f"{key('a2')},{former}"
    start("api")
    renew()
    secret["two_step"] = secret["two_step"].split(",")[0]
    start("api")
    sign_in(shared)
    session_goes_on("after the key of two-step sign-in")
    secret["two_step"], newest = former, secret["two_step"]
    start("api")
    problem = docker("exec", f"{NAME}-api", "resellermail-api", "renew-encryption", check=False)
    expect("what the leaked key opens", "1 cannot be opened" in problem, True)
    secret["two_step"] = newest
    start("api")
    ok("key of two-step sign-in: replaced, the same phone goes on working, the old key opens nothing")

    # --- Key of sessions, in peace and after a leak.
    secret["public"], secret["signing"] = public_half(secret["signing"]), signing_key()
    start("api")
    session_goes_on("with the former public key")
    former = token
    secret["public"], secret["signing"] = "", signing_key()
    start("api")
    expect("a token of the leaked key", call("GET", "/me", status=None), 401)
    refresh("a new token without a new sign-in")
    expect("another token", token != former, True)
    ok("key of sessions: open sessions go on, and tokens of a leaked key end at once")

    # --- Passwords. The new one counts for new connections, so the programs start again.
    secret["postgres"] = secrets.token_hex(24)
    for role in ("platform_app", "platform_owner"):
        sql(f"ALTER ROLE {role} PASSWORD '{secret['postgres']}'")
    start("migrate", "migrate")
    start("api")
    start("worker")
    session_goes_on("after the password of PostgreSQL")
    former, secret["redis"] = secret["redis"], secrets.token_hex(24)
    changed = docker("exec", "-e", f"REDISCLI_AUTH={former}", f"{NAME}-redis", "redis-cli", "CONFIG", "SET",
                     "requirepass", secret["redis"])
    expect("the answer of Redis", changed, "OK")
    start("api")
    session_goes_on("after the password of Redis")
    ok("passwords of PostgreSQL and Redis: replaced, open sessions go on")

    # --- Key of mailboxes.
    key_of_mailboxes(shared)

    # --- What must not work.
    with open(f"{FOLDER}/worker/RM__AUTH__SIGNING_KEY", "w") as file:
        file.write(secret["signing"])
    refused = subprocess.run(
        ["docker", "run", "--rm", "--network", NAME, "-v", f"{FOLDER}/worker:/run/secrets:ro",
         *(["-v", f"{os.path.abspath(BINARIES)}:/new:ro"] if BINARIES else []),
         "-e", "RM__ENVIRONMENT=development", "-e", "RM__DATABASE__URL__FILE=/run/secrets/RM__DATABASE__URL",
         "-e", "RM__DATABASE__MIGRATION_URL__FILE=/run/secrets/RM__DATABASE__URL",
         NEW, f"{'/new/' if BINARIES else ''}resellermail-usage-worker"], capture_output=True, text=True)
    text = refused.stdout + refused.stderr
    expect(f"a process with the secret of another one: {text}",
           (refused.returncode != 0, "database.migration_url" in text, secret["postgres"] in text), (True, True, False))
    logs = "".join(docker("logs", f"{NAME}-{name}", check=False) for name in ("api", "worker", "provisioning"))
    shown = docker("inspect", f"{NAME}-api", f"{NAME}-worker", f"{NAME}-provisioning")
    for name, value in {**secret, **mail}.items():
        for part in value.split(","):
            part = part.split(":")[-1]
            if part and part in logs + shown:
                sys.exit(f"FAIL  {name} is in the logs or in docker inspect")
    ok("a process refuses the secrets of others, and no secret is in the logs or in docker inspect")


remove()
try:
    everything()
    print("All keys and passwords could be replaced.")
finally:
    if not os.environ.get("KEEP"):
        remove()
        shutil.rmtree(FOLDER, ignore_errors=True)
