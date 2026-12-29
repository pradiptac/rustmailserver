#!/usr/bin/env python3
"""The parts of scripts/test-failover.sh, which starts an environment of its own and runs
this inside it. People and programs work all the time (class Life); each part breaks one
thing, waits for the alarm, repairs it, and then every message, mailbox and invitation is
counted. What the mail server, the API or the platform once said yes to must be there, and
only once. The lines that begin with `|` are the table in docs/15."""

import base64, collections, contextlib, math, signal, socket, threading
import live_tests as live
from live_tests import *

PARTS = sys.argv[1:]
DOMAIN = f"a{RUN}.example"
ADMIN = f"failover-{RUN}@platform.test"
# Several, because each may order only so much in an hour, and half of it without Redis.
# Each has a customer of their own, because one may have 200 mailboxes.
CHIEFS = [f"chief{n}-{RUN}@customer.test" for n in range(4)]
ORDERED = [f"b{n}{RUN}.example" for n in range(len(CHIEFS))]
SENDERS = [f"s{n}@{DOMAIN}" for n in range(12)]
READERS = [f"r{n}@{DOMAIN}" for n in range(2)]
WORKERS = ["provisioning-worker", "billing-worker", "monitoring-worker", "usage-worker", "notification-worker", "import-worker"]
world, tokens, customers, table = {}, {}, [], []


def setting(name):
    return re.search(rf"^{name}=(.*)$", open(".env").read(), re.M)[1]


PROJECT = setting("COMPOSE_PROJECT_NAME")
PORTS = {}


def at(service, inside):
    """Asked once: Docker does not know the port of a stopped container."""
    if (service, inside) not in PORTS:
        PORTS[service, inside] = port(service, inside)
    return PORTS[service, inside]


live.port = at


def run(*command, good=True):
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if good and done.returncode:
        sys.exit(f"FAIL  {' '.join(command)[:200]} ended with {done.returncode}:\n{done.stdout[-3000:]}")
    return done.stdout.strip()


def ids(*services):
    return compose("ps", "-aq", *services).split()


def crash(*services):
    """The process dies, as with a mistake in it or without memory. `docker kill` would be a
    stop by hand, and Docker would not start it again."""
    for one in ids(*services):
        pid = run("docker", "inspect", "-f", "{{.State.Pid}}", one)
        if pid != "0":
            os.kill(int(pid), signal.SIGKILL)


def stop(*services):
    compose("stop", *services)


def start(*services):
    compose("up", "-d", "--no-deps", "--wait", *services)


def hang(*services):
    compose("pause", *services)


def go_on(*services):
    compose("unpause", *services)


def get(url, **headers):
    with NO_PROXY.open(urllib.request.Request(url, headers=headers), timeout=5) as reply:
        return json.load(reply)


def mailpit(method, path, body=None):
    request = urllib.request.Request(f"http://127.0.0.1:{at('mailpit', 8025)}/api/v1{path}",
                                     json.dumps(body).encode() if body is not None else None, method=method)
    with NO_PROXY.open(request, timeout=15) as reply:
        return json.load(reply)


def firing():
    """Names of the alarms, with those that wait for their time as well."""
    found = get(f"http://127.0.0.1:{at('prometheus', 9090)}/api/v1/alerts")["data"]["alerts"]
    return {(alert["labels"]["alertname"], alert["state"]) for alert in found}


# --- people and programs ------------------------------------------------------


class Life:
    """Does something all the time and writes down what was promised and what failed."""

    def __init__(self):
        self.lock, self.on = threading.Lock(), True
        self.sent, self.unsure = {}, set()      # subject: reader
        self.mailboxes, self.invited = {}, {}   # address: when
        self.seen = collections.defaultdict(list)  # probe: [(from, to, good)]
        self.words = collections.defaultdict(collections.Counter)
        self.alarms = {}
        self.quiet = set()

    def begin(self):
        for name, pause in (("mail programs send", 4), ("mail programs read", 2), ("portals", 1),
                            ("the API", 0.5), ("people sign in", 21), ("webmail", 1.5), ("mail in the webmail", 3), ("orders of mailboxes", 7),
                            ("invitations", 20), ("alarms", 1)):
            threading.Thread(target=self.repeat, args=(name, pause), daemon=True).start()

    def repeat(self, name, pause):
        step = {"mail programs send": self.send, "mail programs read": self.read, "portals": self.portal,
                "the API": self.api, "people sign in": self.sign_in, "webmail": self.webmail, "mail in the webmail": self.webmail_mail,
                "orders of mailboxes": self.order, "invitations": self.invite, "alarms": self.look}[name]
        number = 0
        while self.on:
            began = time.time()
            if name not in self.quiet:
                number += 1
                try:
                    problem = step(number)
                except Exception as error:  # whatever breaks is the result
                    problem = f"{type(error).__name__} {error}"[:120]
                with self.lock:
                    self.seen[name].append((began, time.time(), not problem))
                    if problem:
                        self.words[name][problem] += 1
            time.sleep(max(0.05, pause - (time.time() - began)))

    def send(self, number):
        subject, reader = f"n{RUN}-{number}", READERS[number % len(READERS)]
        with self.lock:
            self.unsure.add(subject)
        sender = SENDERS[number % len(SENDERS)]
        text = (f"From: <{sender}>\r\nTo: {reader}\r\nSubject: {subject}\r\nDate: {email.utils.formatdate()}\r\n"
                f"Message-ID: <{uuid.uuid4()}@{DOMAIN}>\r\n\r\nHello, see you on Monday.\r\n")
        with smtplib.SMTP_SSL("127.0.0.1", at("stalwart", 465), context=TLS, timeout=10) as server:
            server.login(sender, PASSWORD)
            server.sendmail(sender, [reader], text)
        with self.lock:
            self.sent[subject] = reader

    def read(self, number):
        server = imaplib.IMAP4_SSL("127.0.0.1", at("stalwart", 993), ssl_context=TLS, timeout=5)
        try:
            server.login(READERS[0], PASSWORD)
            if server.select("INBOX", readonly=True)[0] != "OK":
                return "no inbox"
        finally:
            server.shutdown()

    def page(self, service, inside, path, wanted=200, **headers):
        address = f"http://127.0.0.1:{at(service, inside)}{path}"
        with NO_PROXY.open(urllib.request.Request(address, headers=headers), timeout=5) as reply:
            reply.read()
            return None if reply.status == wanted else f"status {reply.status}"

    def portal(self, number):
        return self.page("customer-portal", 3000, "/sign-in", host=f"localhost:{at('customer-portal', 3000)}")

    def webmail(self, number):
        return self.page("proxy", 8080, "/", host="webmail.localhost")

    def webmail_mail(self, number):
        """As the browser asks for it: Traefik, HAProxy, mail server."""
        who = base64.b64encode(f"{READERS[number % 2]}:{PASSWORD}".encode()).decode()
        return self.page("proxy", 8080, "/jmap/session", host="webmail.localhost", authorization=f"Basic {who}")

    def request(self, method, path, body=None, who=0):
        """Status and data, as one of the people of the customer."""
        headers = {"content-type": "application/json", "authorization": f"Bearer {tokens.get(who % len(CHIEFS))}"}
        data = json.dumps(body).encode() if body is not None else None
        request = urllib.request.Request(world.get("api", live.API) + path, data, headers, method=method)
        try:
            with NO_PROXY.open(request, timeout=10) as reply:
                return reply.status, json.loads(reply.read() or b"{}").get("data")
        except urllib.error.HTTPError as error:
            return error.code, error.read()[:200]

    def api(self, number):
        status, data = self.request("GET", "/me")
        if status == 401:
            # The API works; signing in is looked at by itself.
            return None
        return None if status == 200 else f"status {status}"

    def sign_in(self, number):
        who = number % len(CHIEFS)
        status, data = self.request("POST", "/auth/login", {"email": CHIEFS[who], "password": PASSWORD})
        if status == 200:
            tokens[who] = data["access_token"]
            return None
        return f"status {status}"

    def order(self, number):
        address = f"m{number}@{ORDERED[number % len(ORDERED)]}"
        status, data = self.request("POST", "/mailboxes", {"address": address, "password": PASSWORD}, number)
        if status == 202:
            with self.lock:
                self.mailboxes[address] = time.time()
            return None
        return f"status {status}"

    def invite(self, number):
        address = f"u{number}-{RUN}@guest.test"
        body = {"email": address, "display_name": "Guest", "role": "CUSTOMER_ADMIN",
                "tenant": {"kind": "customer", "id": customers[number % len(CHIEFS)]},
                "confirm": {"password": PASSWORD}}
        status, data = self.request("POST", "/users", body, number)
        if status == 201:
            with self.lock:
                self.invited[address] = time.time()
            return None
        return f"status {status}"

    def look(self, number):
        for name, state in firing():
            self.alarms.setdefault((name, state), time.time())

    # --- afterwards

    def out(self, name, since):
        """Seconds without an answer that is good, from the first bad one on."""
        with self.lock:
            looks = [look for look in self.seen[name] if look[1] >= since]
        bad = [look for look in looks if not look[2]]
        if not bad:
            return 0
        after = [look[0] for look in looks if look[2] and look[0] > bad[-1][0]]
        return max(1, round((after[0] if after else time.time()) - bad[0][0]))


life = Life()


def subjects(address, server=None):
    program = imaplib.IMAP4_SSL("127.0.0.1", at("stalwart", 993), ssl_context=TLS, timeout=60)
    try:
        program.login(address, PASSWORD)
        found = []
        for folder in ("INBOX", '"Junk Mail"'):
            if program.select(folder, readonly=True)[0] != "OK":
                continue
            _, parts = program.fetch("1:*", "(BODY.PEEK[HEADER.FIELDS (SUBJECT)])")
            found += [part[1].decode().split(":", 1)[1].strip() for part in parts if isinstance(part, tuple)]
        return found
    finally:
        program.shutdown()


def count(patience=240):
    """Everything that was promised, once. Says how long it took to be there, and what came
    twice: only invitations may, see `twice_allowed`."""
    began = time.time()
    with life.lock:
        sent, ordered, invited = dict(life.sent), dict(life.mailboxes), dict(life.invited)

    unread = []

    def mail():
        try:
            return collections.Counter(s for reader in READERS for s in subjects(reader))
        except (OSError, imaplib.IMAP4.error) as error:
            unread.append(f"{type(error).__name__} {error}"[:200])
            return None

    def missing():
        """One look for all messages: the mail server allows 2,000 requests a minute for a mailbox.
        None if nobody could look, which says nothing about the messages."""
        found = mail()
        return None if found is None else [s for s in sent if s not in found]
    try:
        until("mail", lambda: missing() == [], patience)
    except SystemExit:
        gone = missing()
        if gone is None:
            sys.exit(f"FAIL  the mailboxes cannot be read, so nobody knows whether mail is lost: {unread[-1]}")
        sys.exit(f"FAIL  LOST: {len(gone)} of {len(sent)} messages, such as {gone[:5]}")
    twice = [s for s, n in mail().items() if n > 1]
    expect("messages that arrived twice", twice, [])

    names = ", ".join(f"'{a.split('@')[0]}'" for a in ordered) or "''"
    ready = f"""SELECT count(*) FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
                WHERE d.name LIKE 'b%{RUN}.example' AND m.status = 'active' AND m.engine_id IS NOT NULL
                  AND NOT m.server_work AND m.local_part IN ({names})"""
    until("ordered mailboxes", lambda: int(sql(ready)) == len(ordered), patience)
    # On the mail server itself, by name: neither missing nor there twice.
    there = collections.Counter(accounts(ORDERED))
    expect("mailboxes that the mail server lacks", [a for a in ordered if there[a] == 0], [])
    expect("mailboxes that are there twice", [a for a, n in there.items() if n > 1], [])

    def got():
        found = collections.Counter()
        offset = 0
        while True:
            page = mailpit("GET", f"/search?query=to:guest.test&limit=500&start={offset}")["messages"]
            found.update(to["Address"] for message in page for to in message["To"])
            offset += len(page)
            if len(page) < 500:
                return found
    lost = lambda: [a for a in invited if got()[a] == 0]
    try:
        until("invitations", lambda: not lost(), max(patience, 300))
    except SystemExit:
        sys.exit(f"FAIL  LOST: invitations {lost()[:5]}")
    again = sum(n - 1 for a, n in got().items() if n > 1 and a in invited)
    new = again - world.get("again", 0)
    world["again"] = again
    # Books and charges, as the platform itself checks them.
    return {"took": round(time.time() - began), "again": new,
            "sent": len(sent), "ordered": len(ordered), "invited": len(invited)}


def accounts(domains):
    key = setting("STALWART_API_KEY")
    using = ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"]
    found, position = [], 0
    while True:
        body = {"using": using, "methodCalls": [
            ["x:Account/query", {"filter": {}, "position": position, "limit": 200}, "0"],
            ["x:Account/get", {"#ids": {"resultOf": "0", "name": "x:Account/query", "path": "/ids"},
                               "properties": ["name", "emailAddress"]}, "1"]]}
        request = urllib.request.Request(f"http://127.0.0.1:{at('stalwart', 8080)}/jmap/", json.dumps(body).encode(),
                                         {"authorization": f"Bearer {key}", "content-type": "application/json"})
        with NO_PROXY.open(request, timeout=30) as reply:
            answers = json.load(reply)["methodResponses"]
        page = answers[1][1]["list"]
        found += [entry["emailAddress"] for entry in page if (entry.get("emailAddress") or "").split("@")[-1] in domains]
        position += len(answers[0][1]["ids"])
        if not answers[0][1]["ids"]:
            return found


def healthy():
    """Every container, and every kind of work."""
    def all_well():
        bad = [line for line in compose("ps", "-a", "--format", "{{.Service}} {{.State}} {{.Health}} {{.ExitCode}}").splitlines()
               if not (line.split()[1] == "running" and "unhealthy" not in line and "starting" not in line) and not
               (line.split()[1] == "exited" and line.split()[-1] == "0")]
        return not bad
    until("everything is healthy", all_well, 180)


def well(name, since, seconds=120):
    """Until this kind of work goes on."""
    def good():
        with life.lock:
            looks = life.seen[name]
            return bool(looks) and looks[-1][2] and looks[-1][0] > since
    until(f"{name} go on", good, seconds)


@contextlib.contextmanager
def broken(title, alarm=None, wait=150, least=15, patience=240):
    """What is inside breaks something and gives back how to repair it."""
    # Alarms stay for some minutes after their reason. Those that never end are not ours,
    # such as the disk of the machine for tests.
    if alarm:
        until(f"the end of the alarm {alarm}", lambda: (alarm, "firing") not in firing(), 600)
    before = {name for name, _ in firing()} if "alarms" not in life.quiet else set()
    with life.lock:
        life.alarms.clear()
        life.words.clear()
    began, repair = time.time(), []
    yield repair
    alarmed = None
    if repair:
        if alarm:
            until(f"alarm {alarm}", lambda: (alarm, "firing") in life.alarms, wait)
            alarmed = round(life.alarms[alarm, "firing"] - began)
        time.sleep(max(0, least - (time.time() - began)))
        for step in repair:
            step()
    repaired = time.time()
    healthy()
    for name in list(life.seen):
        if name not in life.quiet and name != "alarms":
            well(name, repaired)
    back = round(time.time() - repaired)
    result = count(patience)
    felt = [f"{name} {life.out(name, began)} s" for name in life.seen
            if name != "alarms" and life.out(name, began)]
    if alarm:
        said = f"{alarm} after {alarmed} s"
    else:
        names = sorted({name for name, state in life.alarms if state == "firing"} - before)
        said = ", ".join(names) or "none"
    table.append(f"| {title} | {round(repaired - began)} s | {', '.join(felt) or 'nothing'} | {said} | "
                 f"nothing | {result['again'] or 'nothing'} | {back} s, all work done after {result['took']} s |")
    print(table[-1], flush=True)
    for name, words in life.words.items():
        if name != "alarms":
            print(f"        {name}: {dict(words.most_common(3))}", flush=True)
    print(f"        until now {result['sent']} messages, {result['ordered']} mailboxes, {result['invited']} invitations", flush=True)


def three_ways(title, service, alarm, wait=200):
    with broken(f"{title}: killed"):
        crash(service)
        time.sleep(5)
    with broken(f"{title}: stopped", alarm, wait) as repair:
        stop(service)
        repair.append(lambda: start(service))
    with broken(f"{title}: hangs", alarm, wait) as repair:
        hang(service)
        repair.append(lambda: go_on(service))


# --- the parts ----------------------------------------------------------------


def database():
    three_ways("PostgreSQL of the platform", "postgres", "DatabaseDown")


def redis():
    with broken("Redis: killed"):
        crash("redis")
        time.sleep(5)
    for how, breaks, repairs in (("stopped", stop, start), ("hangs", hang, go_on)):
        with broken(f"Redis: {how}", "RedisDown", 200, least=90) as repair:
            breaks("redis")
            if how == "hangs":
                repair.append(guesses_are_limited)
            repair.append(lambda: repairs("redis"))
            repair.append(lambda: life.quiet.discard("people sign in"))
            time.sleep(10)
            report = http("api", 8000, "/health/ready")
            expect("the API without Redis", (report[0], '"redis":"down"' in report[1]), (200, True))


def guesses_are_limited():
    """At the end, because nobody else can sign in from this address after it."""
    life.quiet.add("people sign in")
    guesses = [life.request("POST", "/auth/login", {"email": f"victim-{RUN}@customer.test", "password": f"wrong {n}"})[0]
               for n in range(40)]
    expect("guesses are limited", guesses.count(401) <= 15 and guesses[-1] == 429, True)
    print(f"        {guesses.count(401)} of 40 guesses for one account were looked at", flush=True)


def http(service, inside, path):
    try:
        with NO_PROXY.open(f"http://127.0.0.1:{at(service, inside)}{path}", timeout=15) as reply:
            return reply.status, reply.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def mail():
    three_ways("Mail server", "stalwart", "MailServerDown", 260)


def mail_database():
    three_ways("PostgreSQL of a mail server", "mail-postgres", "MailDatabaseDown", 260)
    # A refusal because of its own trouble must not look like a wrong password.
    expect("sign-in afterwards", inbox(READERS[0]) is not None, True)


def workers():
    for service in WORKERS:
        with broken(f"{service}: killed 6 times"):
            for _ in range(6):
                crash(service)
                time.sleep(3)
    for service, alarm in ((WORKERS[0], "ProcessDown"), ("monitoring-worker", "MonitoringWorkerDown")):
        with broken(f"{service}: stopped", alarm, 260) as repair:
            stop(service)
            repair.append(lambda: start(service))
    with broken("All workers: hang", "ProcessDown", 260) as repair:
        hang(*WORKERS)
        repair.append(lambda: go_on(*WORKERS))


def api():
    with broken("API: killed 6 times"):
        for _ in range(6):
            crash("api")
            time.sleep(4)
    with broken("API: stopped", "ApiDown", 200) as repair:
        stop("api")
        repair.append(lambda: start("api"))
    with broken("API: hangs", "ApiDown", 200) as repair:
        hang("api")
        repair.append(lambda: go_on("api"))


def front():
    for title, service in (("Traefik", "proxy"), ("Way to the webmail (HAProxy)", "webmail-gateway"),
                           ("Webmail", "webmail"), ("A portal", "customer-portal")):
        with broken(f"{title}: killed"):
            crash(service)
            time.sleep(5)
        with broken(f"{title}: stopped", least=60) as repair:
            stop(service)
            repair.append(lambda service=service: start(service))


def storage():
    waiting = lambda server: int(on(server, "SELECT count(*) FROM pg_ls_archive_statusdir() WHERE name LIKE '%.ready'"))
    # PostgreSQL begins to look at the clock only five minutes after its start: until then a
    # quiet database hands over nothing, see "What can be lost" in docs/15.
    for server in ("postgres", "mail-postgres"):
        until(f"the first regular checkpoint of {server}",
              lambda: int(on(server, "SELECT num_timed FROM pg_stat_checkpointer")) > 0, 330)
    for how, breaks, repairs in (("stopped", stop, start), ("hangs", hang, go_on)):
        with broken(f"Backup storage: {how}", least=200) as repair:
            breaks("backup-storage")
            repair.append(lambda: repairs("backup-storage"))
            until("the log waits", lambda: waiting("postgres") > 0 and waiting("mail-postgres") > 0, 190)
        for server in ("postgres", "mail-postgres"):
            until(f"log of {server} in the storage", lambda: waiting(server) == 0, 180)
        compose("exec", "-T", "backup-platform", "backup.sh", "log_check")
        ok("the log has no gap")


def on(service, text, database="postgres"):
    return compose("exec", "-T", service, "psql", "-U", "postgres", "-d", database, "-v", "ON_ERROR_STOP=1", "-tAc", text).strip()


def monitoring():
    life.quiet.add("alarms")
    try:
        with broken("Prometheus and Alertmanager: killed"):
            crash("prometheus", "alertmanager")
            time.sleep(5)
        with broken("Prometheus and Alertmanager: stopped", least=60) as repair:
            stop("prometheus", "alertmanager")
            repair.append(lambda: start("prometheus", "alertmanager"))
    finally:
        life.quiet.discard("alarms")
    # An alarm that was there before is known afterwards.
    until("alarms again", lambda: ("Watchdog", "firing") in firing(), 60)


def machine():
    """The power goes: every process ends at once. Then Docker starts all of them, in no
    order, as after a start of the machine."""
    for round in range(2):
        with broken(f"The whole machine, time {round + 1}", patience=400):
            every = [one for one in ids() if run("docker", "inspect", "-f", "{{.State.Running}}", one) == "true"]
            run("docker", "kill", *every)
            time.sleep(3)
            run("docker", "start", *every)


def fill(volume, path, leave=0):
    """Nothing is left on this small disk, or as many MB. Gives what makes room again."""
    name = f"{PROJECT}-filler"
    run("docker", "rm", "-f", name, good=False)
    script = (f"free=$(df --output=avail -B1M /v | tail -1); fallocate -l $((free - {leave}))M /v/{path}; "
              f"[ {leave} != 0 ] || dd if=/dev/zero of=/v/{path}.rest bs=4k 2>/dev/null; df --output=avail -B1K /v | tail -1; sleep infinity")
    run("docker", "run", "-d", "--name", name, "--user", "0", "--label", f"com.docker.compose.project={PROJECT}-filler",
        "-v", f"{PROJECT}_{volume}:/v", "--entrypoint", "bash", "docker.io/library/postgres:18", "-c", script)
    until("a full disk", lambda: run("docker", "logs", name), 60)
    print(f"        free on {volume}: {run('docker', 'logs', name)} KB", flush=True)

    def room():
        run("docker", "exec", name, "rm", "-f", f"/v/{path}", f"/v/{path}.rest")
        run("docker", "rm", "-f", name)
    return room


def disk():
    for title, volume in (("Disk of the platform's database: full", "postgres"),
                          ("Disk of a mail server's database: full", "mail-postgres"),
                          ("Disk of a mail server: full", "stalwart-data")):
        with broken(title, least=120, patience=400) as repair:
            repair.append(fill(volume, "filler"))
            # New log: the database needs a file of 16 MB for every one of them.
            if volume != "stalwart-data":
                run("docker", "compose", "exec", "-T", volume, "psql", "-U", "postgres", "-c",
                    "SELECT pg_switch_wal()", good=False)


def tmp():
    """Every container that can be written to at /tmp."""
    full = []
    services = compose("ps", "--services", "--status", "running").split()
    with broken("/tmp full in every container", least=90) as repair:
        for service in services:
            said = run("docker", "compose", "exec", "-T", service, "sh", "-c",
                       "df -m /tmp | tail -1; dd if=/dev/zero of=/tmp/filler bs=64k count=20000 2>&1 | tail -1", good=False)
            if "filler" in run("docker", "compose", "exec", "-T", service, "sh", "-c", "ls /tmp", good=False):
                full.append(service)
        print(f"        filled: {' '.join(full)}", flush=True)
        repair.append(lambda: [run("docker", "compose", "exec", "-T", s, "sh", "-c", "rm -f /tmp/filler", good=False) for s in full])
        time.sleep(20)
        compose("exec", "-T", "usage-worker", "true")


def provider():
    """Mailpit is the email provider of the platform, and stands for the rest of the world."""
    with broken("Email provider: stopped", least=90, patience=400) as repair:
        stop("mailpit")
        repair.append(lambda: start("mailpit"))
    with broken("Email provider: hangs", least=90, patience=400) as repair:
        hang("mailpit")
        repair.append(lambda: go_on("mailpit"))
    refuse = lambda code, stage="Recipient": mailpit("PUT", "/chaos", {stage: {"ErrorCode": code, "Probability": 100}} if code else {})
    with broken("Email provider: refuses every address", "EmailProviderRefuses", 900, patience=1000) as repair:
        refuse(550)
        repair.append(lambda: refuse(0))
    with broken("Email provider: too busy", least=90, patience=400) as repair:
        refuse(451)
        repair.append(lambda: refuse(0))
    given_up = sql("SELECT count(*) FROM identity.outgoing_emails WHERE status = 'failed'")
    expect("emails given up", given_up, "0")


def dns():
    outside = lambda n: send(SENDERS[n], f"someone@outside{n}-{RUN}.test", f"outside {n}")
    arrived = lambda n: mailpit("GET", f"/search?query=subject:%22outside%20{n}%22%20to:outside{n}-{RUN}.test&limit=5")["messages_count"]
    for number, (how, breaks, repairs) in enumerate((("stopped", stop, start), ("hangs", hang, go_on))):
        with broken(f"DNS server: {how}", least=60) as repair:
            breaks("mail-dns")
            repair.append(lambda: repairs("mail-dns"))
            expect("mail to outside is taken", outside(number), True)
            time.sleep(20)
            print(f"        mail to outside, 20 s later: {arrived(number)} arrived", flush=True)
        until("mail to outside", lambda: arrived(number) == 1, 900)
        time.sleep(5)
        expect("mail to outside", arrived(number), 1)
        ok(f"mail to outside left once, DNS server {how}")


def twice():
    """The second ones are containers of the same service."""
    services = [name for name in WORKERS]
    with broken("Two of every worker", least=60) as repair:
        compose("up", "-d", "--no-deps", "--no-recreate", *[f"--scale={name}=2" for name in services], *services)
        repair.append(lambda: compose("up", "-d", "--no-deps", "--no-recreate",
                                      *[f"--scale={name}=1" for name in services], *services))
        time.sleep(30)
    with broken("Two APIs, one of them killed every 10 s", least=30) as repair:
        name = f"{PROJECT}-api-second"
        run("docker", "compose", "run", "-d", "--no-deps", "--name", name, "api")
        inside = until("second API", lambda: run("docker", "inspect", "-f",
                       "{{range $n, $v := .NetworkSettings.Networks}}{{if eq $n \"%s_edge\"}}{{$v.IPAddress}}{{end}}{{end}}" % PROJECT, name))
        other = f"http://{inside}:8000/api/v1"
        until("second API answers", lambda: answers(f"http://{inside}:8000/health/ready"), 60)
        repair.append(lambda: run("docker", "rm", "-f", name))
        repair.append(lambda: world.pop("api"))
        # Each order goes to the next one, and a session of one is good at the other.
        for turn in range(6):
            world["api"] = other if turn % 2 else live.API
            time.sleep(5)
        world["api"] = other
        for _ in range(3):
            crash("api")
            time.sleep(10)
        world["api"] = live.API
        repair.reverse()


def answers(url):
    try:
        with NO_PROXY.open(url, timeout=3) as reply:
            return reply.status == 200
    except OSError:
        return False


def clock():
    """Only one container at a time has the wrong time: its library asks libfaketime."""
    library = os.environ.get("FAILOVER_FAKETIME")
    if not library:
        print("left out: FAILOVER_FAKETIME is not set", flush=True)
        return
    for service in ("api", "provisioning-worker", "notification-worker", "billing-worker", "monitoring-worker"):
        for shift in ("+10m", "-10m"):
            extra = {"services": {service: {"environment": {"LD_PRELOAD": "/faketime.so", "FAKETIME": shift,
                                                             "FAKETIME_DONT_FAKE_MONOTONIC": "1"},
                                            "volumes": [f"{library}:/faketime.so:ro"]}}}
            json.dump(extra, open("clock.yml", "w"))
            files = [part for name in setting("COMPOSE_FILE").split(":") + ["clock.yml"] for part in ("-f", name)]
            with broken(f"Clock of {service}: {shift}", least=45) as repair:
                run("docker", "compose", "--project-directory", "infrastructure/compose", "--env-file", ".env", *files,
                    "up", "-d", "--no-deps", "--wait", service)
                shown = run("docker", "compose", "exec", "-T", service, "date", "+%s", good=False)
                print(f"        its clock: {int(shown) - time.time():+.0f} s", flush=True)
                repair.append(lambda: start(service))


def events():
    """Sent mail that the monitoring worker never hears of."""
    known = lambda: int(sql("SELECT coalesce(sum(messages), 0) FROM abuse.sending_counts"))
    life.quiet.add("mail programs send")
    time.sleep(8)
    try:
        def told(expected, seconds=60):
            end = time.time() + seconds
            while time.time() < end and known() < expected:
                time.sleep(1)
            return known()

        def some(number):
            done = 0
            for n in range(number):
                time.sleep(0.3)  # The mail server takes five connections a second from one address.
                done += send(SENDERS[n % 12], READERS[n % 2], f"counted {uuid.uuid4().hex}")
            return done
        before = told(10**9, 10)
        stop("monitoring-worker")
        sent = some(24)
        start("monitoring-worker")
        expect("mail during a restart of the worker alone", told(before + sent), before + sent)
        ok(f"worker away, mail server goes on: all {sent} messages are counted afterwards")
        before = known()
        stop("monitoring-worker")
        sent = some(24)
        stop("stalwart")
        start("stalwart")
        start("monitoring-worker")
        heard = told(before + sent, 40) - before
        print(f"        worker away AND mail server restarted: {heard} of {sent} messages are counted", flush=True)
        world["gap"] = (heard, sent)
        before = known()
        sent = some(24)
        stop("stalwart")
        start("stalwart")
        heard = told(before + sent, 40) - before
        print(f"        only the mail server restarted, at once after the last message: {heard} of {sent} are counted", flush=True)
        before = known()
        sent = some(24)
        time.sleep(3)
        stop("stalwart")
        start("stalwart")
        heard = told(before + sent, 40) - before
        print(f"        only the mail server restarted, 3 s after the last message: {heard} of {sent} are counted", flush=True)
        expect("mail that is only reported by a restart in the right order", heard, sent)
    finally:
        life.quiet.discard("mail programs send")


def shutdown():
    """Docker kills whatever does not end in time. A program that people stay connected to is
    stopped while they are."""
    program = imaplib.IMAP4_SSL("127.0.0.1", at("stalwart", 993), ssl_context=TLS, timeout=60)
    program.login(READERS[0], PASSWORD)
    program.select("INBOX")
    program.send(b"x1 IDLE\r\n")
    # A connection to the API that sends nothing, and one whose request never ends.
    idle = socket.create_connection(("127.0.0.1", at("api", 8000)))
    half = socket.create_connection(("127.0.0.1", at("api", 8000)))
    half.sendall(b"POST /api/v1/auth/login HTTP/1.1\r\nhost: a\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n{")
    slow = []
    services = [name for name in compose("ps", "--services", "--status", "running").split()]
    for service in services:
        one = ids(service)[0]
        limit = run("docker", "inspect", "-f", "{{.Config.StopTimeout}}", one)
        limit = 10 if limit in ("<nil>", "<no value>") else int(limit)
        began = time.time()
        stop(service)
        took = time.time() - began
        code = int(run("docker", "inspect", "-f", "{{.State.ExitCode}}", one))
        print(f"        {service:22} {took:5.1f} s of {limit} s, exit code {code}", flush=True)
        if code == 137 or took > limit:
            slow.append(service)
        start(service)
    program.shutdown()
    idle.close()
    half.close()
    healthy()
    # Traefik keeps its connection to the webmail open, and Next.js waits for the end of it.
    # Nothing is half done then: the mail server has what people wrote.
    expect("processes that had to be killed", [name for name in slow if name != "webmail"], [])
    print(f"        {count()}", flush=True)
    ok("every process stops by itself")


def restore_room():
    """A restore that has too little room for the log says so before anything stops. If the disk
    gets full while the log is repeated, it says that too, and goes on when there is room, by
    itself or when it is started again. The original data stays."""
    everything = list(life.seen) + ["orders of mailboxes"]
    server, database = "node01", "mail-postgres"
    command = ["scripts/restore.sh", server, "--newest", "--yes"]
    old = lambda: sorted(on(database, "SELECT name FROM pg_ls_dir('..') AS name WHERE name LIKE 'docker.before-%'").split())

    def much_log():
        """Always as many files, however long the test has run."""
        compose("exec", "-T", f"backup-{server}", "backup.sh", "full")
        on(database, "CREATE TABLE filler (n int)")
        for _ in range(60):
            on(database, "INSERT INTO filler VALUES (1)")
            on(database, "SELECT pg_switch_wal()")
        on(database, "DROP TABLE filler")
        on(database, "CHECKPOINT")
        until("the log is in the storage", lambda: on(database, "SELECT count(*) FROM pg_ls_archive_statusdir() "
              "WHERE name LIKE '%.ready'") == "0", 240)

    def started():
        return run("docker", "inspect", "-f", "{{.State.StartedAt}}", *ids(database))

    much_log()
    since = started()
    room = fill(database, "filler", leave=700)
    try:
        done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    finally:
        room()
    expect("a restore without room for the log", (done.returncode, "Nothing was changed" in done.stdout, "and its log need" in done.stdout),
           (1, True, True))
    expect("the database was not touched", started(), since)
    ok("too little room for the log: refused before anything stops")

    life.quiet.update(everything)
    time.sleep(12)
    for cut in (False, True):
        if cut:
            much_log()
        before, room, restore = old(), None, None
        try:
            with open("restore-room.log", "w") as log:
                restore = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            said = lambda text: restore.poll() is not None or text in open("restore-room.log").read()
            until("the log is repeated", lambda: said("==> Repeating"), 300)
            # Some files of the log still fit.
            room = fill(database, "filler", leave=300)
            until("it says that the disk is full", lambda: said("THE DISK IS FULL"), 120)
            expect("it waits", restore.poll(), None)
            lines = compose("logs", "--no-log-prefix", database)
            expect("full while the log was repeated", ("restored log file" in lines, "RECOVERYXLOG" in lines), (True, True))
            if cut:
                os.killpg(restore.pid, signal.SIGKILL)
                restore.wait()
                with open("restore-room.log", "w") as log:
                    room()
                    room = None
                    restore = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            else:
                time.sleep(30)
                room()
                room = None
            began = time.time()
            try:
                expect("the restore", restore.wait(400), 0)
            except subprocess.TimeoutExpired:
                sys.exit("FAIL  the restore does not end:\n" + open("restore-room.log").read()[-3000:])
            print(f"        with room it was ready after {time.time() - began:.0f} s", flush=True)
        finally:
            if restore and restore.poll() is None:
                os.killpg(restore.pid, signal.SIGKILL)
            if room:
                room()
        new = [name for name in old() if name not in before]
        expect("folders with old data", len(new), 1)
        expect("the old data is a database that was open", run("docker", "compose", "exec", "-T", database, "sh", "-c",
               f"cd /var/lib/postgresql/18/{new[0]} && ls recovery.signal 2>/dev/null; ls global/pg_control"), "global/pg_control")
        ok("a disk that gets full during a restore is named. " + ("Cut off and started again, only the original data stays beside it"
           if cut else "With room, it goes on by itself"))
    done = subprocess.run(["scripts/after-restore.sh", "--yes"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if done.returncode:
        sys.exit(f"FAIL  after-restore.sh ended with {done.returncode}:\n{done.stdout[-4000:]}")
    life.quiet.difference_update(everything)
    healthy()
    print(f"        {count(400)}", flush=True)
    ok("everything that was promised is there after both restores")


def upgrade():
    """Another PostgreSQL that got everything with pg_upgrade or pg_dumpall. Both databases
    were restored once, so that their history has another number."""
    image = setting("BACKUP_POSTGRES_IMAGE")

    def script(*command, good=True):
        done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if (done.returncode == 0) != good:
            sys.exit(f"FAIL  {' '.join(command)} ended with {done.returncode}:\n{done.stdout[-4000:]}")
        return done.stdout

    def in_volume(volume, text, user="postgres"):
        return run("docker", "run", "--rm", "--network", "none", "--user", user, "-v", f"{PROJECT}_{volume}:/var/lib/postgresql",
                   "--entrypoint", "bash", image, "-euc", text)

    def renewed(volume):
        """pg_upgrade, with the same programs on both sides: another PostgreSQL than 18 is not here."""
        return in_volume(volume, """
            cd /var/lib/postgresql/18; rm -rf old; mv docker old; bin=/usr/lib/postgresql/18/bin
            $bin/initdb -D docker -U postgres --auth-host=scram-sha-256 --auth-local=trust >/dev/null
            cd /tmp; $bin/pg_upgrade -b $bin -B $bin -d /var/lib/postgresql/18/old -D /var/lib/postgresql/18/docker -U postgres | tail -3
            cp /var/lib/postgresql/18/old/pg_hba.conf /var/lib/postgresql/18/docker/""")
    needed = lambda: sql("SELECT infrastructure.recovery_needed()")
    everything = list(life.seen) + ["orders of mailboxes"]
    for server, database, volume in (("platform", "postgres", "postgres"), ("node01", "mail-postgres", "mail-postgres")):
        life.quiet.update(everything)
        time.sleep(12)
        script("scripts/restore.sh", server, "--newest", "--yes")
        script("scripts/after-restore.sh", "--yes")
        expect("a restored database has a new history", on(database, "SELECT left(pg_walfile_name(pg_current_wal_lsn()), 8)") != "00000001", True)
        life.quiet.difference_update(everything)
        # Only the platform: everybody signs in again.
        time.sleep(15)
        with broken(f"New PostgreSQL for {server}, with accept-database.sh", patience=400) as repair:
            script("scripts/accept-database.sh", "before", server, "--reason", "Test of an upgrade")
            print("       ", renewed(volume).replace("\n", " ")[-120:], flush=True)
            script("scripts/accept-database.sh", "accept", server)
        expect("what waits for a comparison", needed(), "{}")
        ok(f"{server}: accepted, and everything works")

        # One row less.
        script("scripts/accept-database.sh", "before", server, "--reason", "Test of a loss")
        expect("the database stopped", run("docker", "inspect", "-f", "{{.State.Status}}", ids(database)[0]), "exited")
        renewed(volume)
        compose("up", "-d", "--no-deps", "--wait", database)
        if server == "platform":
            on(database, "SET session_replication_role = replica; DELETE FROM audit.audit_logs WHERE id = (SELECT max(id::text)::uuid FROM audit.audit_logs WHERE action = 'mailbox.created')", "resellermail_platform")
        else:
            on(database, "DELETE FROM b WHERE ctid = (SELECT max(ctid) FROM b)", "stalwart_mail_node01")
        said = script("scripts/accept-database.sh", "accept", server, good=False)
        expect("it names the table", "rows before" in said, True)
        expect("cancel does not open it", "another database now" in script("scripts/accept-database.sh", "cancel", server, good=False), True)
        expect("the platform stays locked", server in needed(), True)
        before = open(".env").read()
        for how in ("--show", "--yes"):
            said = script("scripts/after-restore.sh", how, good=False)
            expect("after-restore says what to do", "was announced" in said, True)
        expect("after-restore changed the keys", open(".env").read() != before, False)
        # The old database is still there: back to it, and nothing is lost.
        stop(database)
        in_volume(volume, "cd /var/lib/postgresql/18; rm -rf docker; mv old docker; rm -f docker/global/pg_control.old.keep; "
                          "[ ! -e docker/global/pg_control.old ] || mv docker/global/pg_control.old docker/global/pg_control")
        script("scripts/accept-database.sh", "cancel", server)
        expect("what waits for a comparison", needed(), "{}")
        healthy()
        print(f"        {count(400)}", flush=True)
        ok(f"{server}: one missing row is found, the platform stays locked, and the way back works")
    # Without a way back, it counts as restored. Here nothing is missing, so nothing may change.
    script("scripts/accept-database.sh", "before", "node01", "--reason", "Test without a way back")
    renewed("mail-postgres")
    since = script("scripts/accept-database.sh", "lost", "node01").split("--since ")[1].split()[0]
    said = script("scripts/after-restore.sh", "--yes", "--since", since)
    expect("somebody looks which domains are passed on", "cannot look" in said, False)
    expect("what waits for a comparison", needed(), "{}")
    healthy()
    print(f"        {count(400)}", flush=True)
    ok("node01: lost, then compared with after-restore.sh, and everything works")


# --------------------------------------------------------------------------------


def prepare():
    sign_in(ADMIN)
    for name in ORDERED:
        customer = call("POST", "/customers", {"name": f"Failover {name}"}, 201)["id"]
        customers.append(customer)
        sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
        make_domain(customer, name)
    make_domain(customers[0], DOMAIN)
    sql(f"UPDATE mail.domains SET sending_since = now() - interval '90 days' WHERE name = '{DOMAIN}'")
    for address in SENDERS + READERS:
        make_mailbox(address)
    confirm_all()
    for address, customer in zip(CHIEFS, customers):
        call("POST", "/users", {"email": address, "display_name": "Chief", "role": "CUSTOMER_ADMIN",
                                "tenant": {"kind": "customer", "id": customer}}, 201)
    sql(f"""UPDATE identity.users SET status = 'active', password_hash = (
        SELECT password_hash FROM identity.users WHERE email = '{ADMIN}') WHERE email LIKE 'chief%-{RUN}@customer.test'""")
    for number in range(len(CHIEFS)):
        expect("sign-in of the customer", life.sign_in(number), None)


try:
    for service, inside in (("stalwart", 465), ("stalwart", 993), ("stalwart", 8080), ("mailpit", 8025), ("prometheus", 9090),
                            ("customer-portal", 3000), ("proxy", 8080), ("api", 8000)):
        at(service, inside)
    prepare()
    life.begin()
    # The first look at each page takes long.
    time.sleep(20)

    def quiet():
        life.words.clear()
        time.sleep(15)
        return not any(life.words.values())
    until("everybody can work before the first part", quiet, 180)
    failed = []
    for part in PARTS:
        print(f"==> {part}", flush=True)
        began = time.time()
        try:
            globals()[part.replace("-", "_")]()
        except SystemExit as error:
            print(error.code if isinstance(error.code, str) else "", flush=True)
            print(f"FAIL  {part}", flush=True)
            failed.append(part)
            break
        print(f"      {time.time() - began:.0f} s", flush=True)
finally:
    life.on = False
print("\n| What fails | How long | What users notice | Alarm | Lost | Done twice | Back |")
print("|---|---|---|---|---|---|---|")
print("\n".join(table))
if failed:
    sys.exit(f"FAILED: {failed}")
print("All parts passed: " + ", ".join(PARTS))
