#!/usr/bin/env python3
"""The parts of scripts/test-recovery.sh, which starts an environment for each and runs
this inside it: platform, node, both, faults, again, moved, groups."""

import collections, shutil, signal, threading
import live_tests as live
from live_tests import *

PART = sys.argv[1]
A, B, GAP = f"a{RUN}.example", f"b{RUN}.example", f"g{RUN}.example"
ADMIN = f"recovery-{RUN}@platform.test"
CHIEF = f"chief-{RUN}@customer.test"
# Compose services by server: database, and what uses it.
DATABASE = {"platform": "postgres", "node01": "mail-postgres", "node02": "mail-postgres2"}
OLD_ENVIRONMENT = os.getcwd()
secret = None


def setting(name):
    return re.search(rf"^{name}=(.*)$", open(".env").read(), re.M)[1]


def changed_setting(name, value):
    """`None` takes it away."""
    lines = [line for line in open(".env").read().splitlines() if not line.startswith(f"{name}=")]
    lines += [] if value is None else [f"{name}={value}"]
    open(".env", "w").write("\n".join(lines) + "\n")


PROJECT = setting("COMPOSE_PROJECT_NAME")


def script(*command, good=True, show=()):
    """Runs one of the scripts, says how long it took, and gives what it printed."""
    began = time.time()
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if (done.returncode == 0) != good:
        sys.exit(f"FAIL  {' '.join(command)} ended with {done.returncode}:\n{done.stdout[-6000:]}")
    print(f"      {time.time() - began:4.0f} s  {' '.join(command)[:90]}", flush=True)
    for line in done.stdout.splitlines():
        if any(word in line for word in show):
            print(f"              {line.strip()}", flush=True)
    return done.stdout


def on(server, text, database="postgres"):
    """SQL in the PostgreSQL of one server."""
    psql = ["psql", "-U", "postgres", "-d", database, "-v", "ON_ERROR_STOP=1", "-tAc"]
    return compose("exec", "-T", DATABASE[server], *psql, text).strip()


def in_storage(server):
    """Everything until now, also the last minute."""
    # Without a change there is nothing to hand over.
    on(server, "SELECT pg_logical_emit_message(true, 'test', '')")
    last = on(server, "SELECT pg_walfile_name(pg_switch_wal() - 1)")
    until(f"log of {server} in the storage",
          lambda: on(server, "SELECT last_archived_wal FROM pg_stat_archiver") >= last, 90)


def destroy(server):
    """The database and its volume, with the container that reads it."""
    compose("rm", "-sf", DATABASE[server], f"backup-{server}")
    volume = f"{PROJECT}_{DATABASE[server]}"
    subprocess.run(["docker", "volume", "rm", volume], check=True, capture_output=True)


def back(server, *moment):
    return script("scripts/restore.sh", server, *(moment or ["--newest"]), "--yes",
                  show=["Backup  ", "Copied in"])


def says(text, *wanted):
    open("report.log", "w").write(text)
    for words in wanted:
        lines = [line for line in text.splitlines() if all(word in line for word in words)]
        expect(f"a line with {words}", bool(lines), True)


def enter():
    """Signs in again: every session ends with a restore of the platform."""
    live.token = None
    live.token = call("POST", "/auth/login", {"email": ADMIN, "password": PASSWORD})["access_token"]

    def verify():
        try:
            return call("POST", "/auth/mfa/verify", {"code": totp(secret)})
        except SystemExit:
            # Each code works once.
            time.sleep(8)
    live.token = until("a new code", verify, 70)["access_token"]


class Program:
    """A mail program that stays connected and remembers what it has loaded."""

    def __init__(self, address, node="node01"):
        self.address, self.node = address, node
        self.validity, self.known = None, {}
        self.connect()

    def connect(self):
        self.imap = imaplib.IMAP4_SSL("127.0.0.1", port(SERVERS[self.node], 993), ssl_context=TLS, timeout=15)
        self.imap.login(self.address, PASSWORD)

    def look(self):
        """Loads what is new, as every program does it: by number. A number that now
        stands for another message would show the wrong one for ever."""
        self.imap.select("INBOX")
        validity = int(self.imap.response("UIDVALIDITY")[1][0])
        _, found = self.imap.uid("FETCH", "1:*", "(UID BODY.PEEK[HEADER.FIELDS (SUBJECT)])")
        now = {int(re.search(rb"UID (\d+)", part[0])[1]): part[1].decode().split(":", 1)[1].strip()
               for part in found if isinstance(part, tuple)}
        if validity != self.validity:
            self.validity, self.known = validity, {}
        for number, subject in now.items():
            expect(f"message {number} of {self.address}", self.known.setdefault(number, subject), subject)
        expect(f"messages of {self.address}", sorted(self.known), sorted(now))
        return sorted(now.values())

    def again(self):
        """The connection broke, what is loaded stays."""
        def connected():
            try:
                self.connect()
                return True
            except (OSError, imaplib.IMAP4.error):
                return False
        until(f"connection of {self.address}", connected, 60)
        return self.look()


def signing_keys(node, name):
    """Public keys that this server says it signs with."""
    key = setting("STALWART_API_KEY" if node == "node01" else "STALWART_NODE02_API_KEY")
    body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [["x:Domain/get", {"ids": None, "properties": ["name", "dnsZoneFile"]}, "0"]]}
    request = urllib.request.Request(
        f"http://127.0.0.1:{port(SERVERS[node], 8080)}/jmap/", json.dumps(body).encode(),
        {"authorization": f"Bearer {key}", "content-type": "application/json"})
    with NO_PROXY.open(request, timeout=15) as reply:
        domains = json.load(reply)["methodResponses"][0][1]["list"]
    zone = next((d["dnsZoneFile"] for d in domains if d["name"] == name), "")
    records = re.sub(r'"\s+"', "", re.sub(r"[()]", " ", zone))
    return sorted(set(re.findall(r"p=([A-Za-z0-9+/=]{40,})", records)))


# --- a stolen mailbox, and the settings of a mail server --------------------

taken = collections.Counter()


def send(sender, *others, **more):
    """Counts what the server took from whom."""
    done = live.send(sender, *others, **more)
    taken[sender] += done
    return done


def http(node, path, login=None):
    """The answer of the HTTP port of a mail server."""
    request = urllib.request.Request(f"http://127.0.0.1:{port(SERVERS[node], 8080)}{path}")
    if login:
        request.add_header("authorization", "Basic " + base64.b64encode(login.encode()).decode())
    try:
        with NO_PROXY.open(request, timeout=15) as reply:
            return reply.status
    except urllib.error.HTTPError as error:
        return error.code


def asks(node, authorization, method, arguments):
    body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"], "methodCalls": [[method, arguments, "0"]]}
    request = urllib.request.Request(
        f"http://127.0.0.1:{port(SERVERS[node], 8080)}/jmap/", json.dumps(body).encode(),
        {"authorization": authorization, "content-type": "application/json"})
    with NO_PROXY.open(request, timeout=15) as reply:
        return json.load(reply)["methodResponses"][0][1]


def waiting(address, node="node01"):
    """Messages of this sender in the queue."""
    key = setting("STALWART_MONITOR_KEY")
    return len(asks(node, f"Bearer {key}", "x:QueuedMessage/query", {"filter": {"returnPath": address}})["ids"])


def mailpit(method, path, body=None):
    request = urllib.request.Request(f"http://127.0.0.1:{port('mailpit', 8025)}/api/v1{path}",
                                     json.dumps(body).encode() if body is not None else None, method=method)
    with NO_PROXY.open(request, timeout=15) as reply:
        return json.load(reply)


def outside(open_again):
    """Whether the rest of the world takes our mail."""
    mailpit("PUT", "/chaos", {} if open_again else {"Recipient": {"ErrorCode": 451, "Probability": 100}})


def outside_got(subject):
    return mailpit("GET", f"/search?query=subject:%22{subject.replace(' ', '%20')}%22&limit=1")["messages_count"]


def told(address, subject):
    """Whether an email to the administrator of the customer names this address."""
    query = f"to:{CHIEF} subject:%22{subject}%22 %22{address}%22".replace(" ", "%20")
    return mailpit("GET", f"/search?query={query}&limit=1")["messages_count"]


def cannot_send(address, program=None):
    """Closed for sending, and for nothing else."""
    expect(f"sending as {address}", send(address, f"anna@{A}", "stolen"), False)
    expect(f"mail to {address}", send(f"anna@{A}", address, "still arrives"), True)
    arrives(address, "still arrives")
    if program:
        expect("the program of the thief", inbox(address, program), None)


def new_settings():
    """What changed on node01 after its backup: secrets, keys and limits."""
    old = {name: setting(name) for name in ("STALWART_API_KEY", "STALWART_METRICS_PASSWORD", "STALWART_EVENT_SECRET")}
    for name in ("STALWART_METRICS_PASSWORD", "STALWART_EVENT_SECRET"):
        changed_setting(name, uuid.uuid4().hex)
    changed_setting("MAIL_FORWARDED_PER_HOUR", "900")
    changed_setting("MAIL_REPORTS_TO", "complaints@platform.test")
    changed_setting("STALWART_SETUP", None)
    script("scripts/dev-up.sh")
    expect("a new key", setting("STALWART_API_KEY") != old["STALWART_API_KEY"], True)
    return old


def settings_are_new(old):
    """The restored server came back with the settings of its backup."""
    expect("figures", http("node01", "/metrics/prometheus", f"metrics:{setting('STALWART_METRICS_PASSWORD')}"), 200)
    before = http("node01", "/metrics/prometheus", f"metrics:{old['STALWART_METRICS_PASSWORD']}")
    expect("the password for figures from before", before, 401)
    keys = [setting("STALWART_API_KEY"), old["STALWART_API_KEY"]]
    zones = []
    for key in keys:
        try:
            zones.append(bool(asks("node01", f"Bearer {key}", "x:Domain/get", {"ids": None}).get("list")))
        except urllib.error.HTTPError:
            zones.append(False)
    expect("the key of today, and the one from before", zones, [True, False])
    # The worker that finds stolen mailboxes hears of everything again, with the new secret.
    counted = f"""SELECT coalesce(sum(messages), 0) FROM abuse.sending_counts
                  WHERE mailbox_id = '{world["anna"]}'"""
    so_far = int(sql(counted))
    logged = f"SELECT count(*) FROM trace.deliveries WHERE sender = 'anna@{A}'"
    in_log = int(sql(logged))
    expect("mail to anna", send(f"anna@{A}", f"anna@{A}", "is counted"), True)
    until("the event about it", lambda: int(sql(counted)) > so_far, 60)
    until("the mail log about it", lambda: int(sql(logged)) > in_log, 60)
    password = uuid.uuid4().hex
    env = {**os.environ, "STALWART_RECOVERY_ADMIN": f"recovery:{password}"}
    start = [*COMPOSE, "up", "-d", "--no-deps", "--wait", "stalwart"]
    subprocess.run(start, env=env, check=True, capture_output=True)
    admin = "Basic " + base64.b64encode(f"recovery:{password}".encode()).decode()
    limits = asks("node01", admin, "x:MtaOutboundThrottle/get", {"ids": None})["list"]
    expect("the limit for forwarded mail", [limit["rate"]["count"] for limit in limits], [900])
    reports = asks("node01", admin, "x:ReportSettings/get", {"ids": ["singleton"]})["list"][0]
    expect("the address for reports", list(reports["inboundReportAddresses"]), ["complaints@platform.test"])
    hooks = asks("node01", admin, "x:WebHook/get", {"ids": None})["list"]
    expect("reports about what happens", sorted(hook["url"].rsplit("/hooks/")[1] for hook in hooks),
           ["mail-events/node01", "mail-log/node01"])
    subprocess.run(start, check=True, capture_output=True)
    ok("the restored mail server has the settings of today: limits, reports, figures, events and keys")


# --- money ---------------------------------------------------------------

def razorpay(method, path):
    """The simulated one, from this machine."""
    address = subprocess.run(
        ["docker", "inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", f"{PROJECT}-razorpay"],
        check=True, capture_output=True, text=True).stdout.strip()
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=TLS))
    with opener.open(urllib.request.Request(f"https://{address}:3103{path}", method=method), timeout=15) as reply:
        return reply.read().decode()


def pay_link(url, notify=True):
    link = url.rsplit("/", 1)[1]
    expect("payment", "Payment successful" in razorpay("POST", f"/pay/{link}"), True)
    if notify:
        expect("notification", razorpay("POST", f"/notify/{link}"), "204")


def top_up(reseller, amount, key):
    made = call("POST", f"/wallets/{reseller}/top-ups", {"amount_minor": amount}, 202, key=key)["id"]
    return until("payment link", lambda: call("GET", f"/wallets/top-ups/{made}")["url"], 60)


def balance(reseller):
    return call("GET", f"/wallets/{reseller}")["balance_minor"]


def buyer(name):
    """A customer of the platform itself, with an order that waits for its payment."""
    customer = call("POST", "/customers", {"name": f"{name} {RUN}"}, 201)["id"]
    call("PUT", f"/billing-profiles/{customer}", {"legal_name": name, "address": "Street 1", "state_code": "29"})
    order = {"customer": customer, "plan": world["plan"], "interval": "month"}
    order["amount_minor"] = call("POST", "/subscriptions/preview", order)["amount_minor"]
    made = call("POST", "/subscriptions", order, 201, key=f"{name}-{RUN}")
    path = f"/subscriptions/{made['id']}"
    url = until("payment link", lambda: (call("GET", path)["payment"] or {}).get("url"), 60)
    return {"path": path, "url": url}


def paid(order):
    until("paid order", lambda: call("GET", order["path"])["status"] == "active", 60)


def numbers():
    return set(filter(None, sql("SELECT number FROM billing.documents").split("\n")))


def books_are_right():
    wrong = """SELECT count(*) FROM reseller.reseller_wallets w WHERE balance_minor <>
        (SELECT coalesce(sum(credit_minor - debit_minor), 0) FROM reseller.wallet_ledger l
         WHERE l.reseller_id = w.reseller_id)"""
    expect("wallets that differ from their entries", sql(wrong), "0")
    jumps = """SELECT count(*) FROM (SELECT balance_before_minor
          - lag(balance_after_minor, 1, 0::bigint) OVER o AS jump, sequence - row_number() OVER o AS gap
        FROM reseller.wallet_ledger WINDOW o AS (PARTITION BY reseller_id ORDER BY sequence)) l
        WHERE jump <> 0 OR gap <> 0"""
    expect("entries that do not follow each other", sql(jumps), "0")
    twice = "SELECT count(*) - count(DISTINCT provider_payment_id) FROM billing.payments"
    expect("payments that were taken twice", sql(twice), "0")


# --- the world before and after the backup -------------------------------

world = {}


def before():
    """What the backup knows."""
    global secret
    secret = sign_in(ADMIN)
    customer = call("POST", "/customers", {"name": f"Recovery {RUN}"}, 201)["id"]
    # Somebody who is told what happens to its mailboxes.
    chief = {"email": CHIEF, "display_name": "Chief", "role": "CUSTOMER_ADMIN",
             "tenant": {"kind": "customer", "id": customer}}
    confirm_all()
    chief = call("POST", "/users", chief, 201)["id"]
    sql(f"""UPDATE identity.users SET status = 'active', password_hash = (
        SELECT password_hash FROM identity.users WHERE email = '{ADMIN}') WHERE id = '{chief}'""")
    # Its mail is not about subscriptions.
    sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
    world.update(customer=customer, a=make_domain(customer, A), b=make_domain(customer, B, "node02"))
    sql(f"UPDATE mail.domains SET sending_since = now() WHERE customer_id = '{customer}'")
    for name in ("anna", "gone", "back", "shut", "early", "pass", "stolen"):
        world[name] = make_mailbox(f"{name}@{A}")
    world["ben"] = make_mailbox(f"ben@{B}")
    for name in ("anna", "gone", "back", "shut", "early", "pass"):
        expect(f"mail to {name}", send(f"anna@{A}", f"{name}@{A}", "before"), True)
        arrives(f"{name}@{A}", "before")
    expect("mail to ben", send(f"ben@{B}", f"ben@{B}", "before", node="node02"), True)
    arrives(f"ben@{B}", "before", node="node02")
    act(world["early"], "suspend", {"reason": "abuse"})
    phone = jmap(f"stolen@{A}", "x:AppPassword/set", {"create": {"n": {"description": "phone"}}})
    world["phone"] = phone["created"]["n"]["secret"]
    expect("the program of the thief", inbox(f"stolen@{A}", world["phone"]), [])
    expect("mail of the thief", send(f"stolen@{A}", f"gone@{A}", "from the thief"), True)
    world["leaver"] = call("POST", "/customers", {"name": f"Leaver {RUN}"}, 201)["id"]
    reason = {"customer_id": customer, "reason": "Mail does not arrive"}
    call("POST", "/support-grants", reason, 201)

    call("POST", "/tax-settings", {
        "valid_from": sql("SELECT billing.today()"), "legal_name": "Test only", "address": "Test only",
        "state_code": "19", "sac": "998315", "gstin": "19AAACD1234E1Z6", "rate_bp": 1800,
        "receipt_vouchers": True}, 201)
    world["plan"] = call("POST", "/plans", {
        "name": f"Recovery {RUN}", "mailboxes": 1, "storage_bytes": 100 * MIB, "domains": 1,
        "forwarders": 1, "aliases": 1, "api_access": False}, 201)["id"]
    call("POST", "/prices", {"plan": world["plan"], "interval": "month", "base_minor": 100_00}, 201)
    reseller = call("POST", "/resellers", {"kind": "reseller", "name": f"Recovery {RUN}"}, 201)["id"]
    call("PUT", f"/billing-profiles/{reseller}", {"legal_name": "Reseller", "address": "Street 1", "state_code": "29"})
    world["reseller"] = reseller
    pay_link(top_up(reseller, 1000_00, "first"))
    until("first top-up", lambda: balance(reseller) > 0, 60)
    world["asked"] = top_up(reseller, 500_00, "asked")
    first = buyer("First")
    pay_link(first["url"])
    paid(first)
    world["second"] = buyer("Second")
    world["third"] = buyer("Third")
    until("documents", lambda: len(numbers()) >= 2, 60)
    world["balance"] = balance(reseller)

    # To be destroyed for good within minutes, and taken back in time, after the backup.
    call("DELETE", f"/mailboxes/{world['back']}", status=202)
    settled(world["back"])
    sql(f"UPDATE mail.mailboxes SET purge_at = now() + interval '3 minutes' WHERE id = '{world['back']}'")
    world["keys"] = {name: signing_keys(node, name) for node, name in (("node01", A), ("node02", B))}
    expect("domains with signing keys", all(world["keys"].values()), True)


def steal():
    """Somebody sends with a stolen password, and is stopped."""
    call("POST", f"/mailboxes/{world['stolen']}/sending-block", {"reason": "stolen"})
    settled(world["stolen"])
    cannot_send(f"stolen@{A}", world["phone"])


def nothing_is_counted_twice():
    """The usage and the counts of sent mail, and support access that has ended."""
    open_now = "SELECT count(*) FROM identity.support_grants WHERE ended_at IS NULL AND expires_at > now()"
    expect("support access that is still open", sql(open_now), "0")
    expect("support access from before", sql("SELECT count(*) FROM identity.support_grants"), "1")
    expect("its end in the audit log", sql("""SELECT count(*) FROM audit.audit_logs
        WHERE action = 'support.ended' AND resource_type = 'customer'"""), "1")
    call("POST", "/support-grants", {"customer_id": world["customer"], "reason": "After the restore"}, 201)
    compose("restart", "usage-worker")
    today = f"""SELECT mailboxes FROM tenant.usage_daily
                WHERE customer_id = '{world["customer"]}' AND day = billing.today()"""
    alive = f"""SELECT count(*) FROM mail.mailboxes
                WHERE customer_id = '{world["customer"]}' AND status <> 'deleted'"""
    until("the usage of today", lambda: sql(today) == sql(alive), 60)
    for address in (f"anna@{A}", f"stolen@{A}"):
        name = address.split("@")[0]
        counted = int(sql(f"SELECT coalesce(sum(messages), 0) FROM abuse.sending_counts WHERE mailbox_id = '{world[name]}'"))
        expect(f"{counted} counted messages of {address}, {taken[address]} sent", counted <= taken[address], True)
    ok("support access has ended once, the usage goes on, no message is counted twice")


def gap():
    """What the backup does not know."""
    call("POST", f"/customers/{world['leaver']}/close")
    call("POST", f"/customers/{world['leaver']}/erase", {"name": f"Leaver {RUN}", "reason": "Asked for it"}, 202)
    act(world["back"], "restore")
    world["new"] = make_mailbox(f"new@{A}")
    call("DELETE", f"/mailboxes/{world['gone']}", status=202)
    settled(world["gone"])
    act(world["shut"], "suspend", {"reason": "admin"})
    if not sql(f"SELECT sending_blocked_at FROM mail.mailboxes WHERE id = '{world['stolen']}'"):
        steal()
    call("POST", "/support-grants", {"customer_id": world["customer"], "reason": "It still does not"}, 201)
    confirm_all()
    call("POST", f"/mailboxes/{world['pass']}/password", {"password": OTHER}, 202)
    settled(world["pass"])
    world["g"] = make_domain(world["customer"], GAP)
    world["gina"] = make_mailbox(f"gina@{GAP}")
    for address in (f"anna@{A}", f"new@{A}", f"back@{A}", f"gina@{GAP}"):
        expect(f"mail to {address}", send(f"anna@{A}", address, "in the gap"), True)
        arrives(address, "in the gap")
    expect("mail to ben", send(f"ben@{B}", f"ben@{B}", "in the gap", node="node02"), True)
    arrives(f"ben@{B}", "in the gap", node="node02")
    world["gap_keys"] = signing_keys("node01", GAP)

    reseller, start = world["reseller"], balance(world["reseller"])
    pay_link(world["asked"])
    until("top-up", lambda: balance(reseller) == start + 500_00, 60)
    call("POST", f"/wallets/{reseller}/adjustments", {
        "kind": "payment", "direction": "credit", "amount_minor": 70_00, "reference": "by bank"}, 201, key="bank")
    pay_link(top_up(reseller, 30_00, "unknown"))
    until("another top-up", lambda: balance(reseller) == start + 600_00, 60)
    pay_link(world["second"]["url"])
    paid(world["second"])
    # Razorpay has it, and its notification comes only after the restore.
    pay_link(world["third"]["url"], notify=False)
    world["gap_balance"] = balance(reseller)
    until("documents of the gap", lambda: len(numbers()) >= 5, 60)
    world["numbers"] = numbers()
    # The platform tells it once a minute. What is erased less than that before a disk fails, is not
    # in it, see docs/15.
    listed = ("exec", "-T", "backup-files-reports", "cat", "/gone/customers")
    until("the list of erased customers", lambda: f"erased {world['leaver']} " in compose(*listed), 90)


def moment():
    """A time that lies between two changes on every server."""
    time.sleep(3)
    now = sql("SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS')")
    time.sleep(3)
    return now


def back_up(servers):
    for server in servers:
        compose("exec", "-T", f"backup-{server}", "backup.sh", "full")
        size = on(server, "SELECT pg_size_pretty(sum(pg_database_size(oid))) FROM pg_database")
        used = compose("exec", "-T", "backup-storage", "du", "-sk", f"/data/buckets/{setting('BACKUP_S3_BUCKET')}/{server}")
        print(f"              {server}: databases {size}, storage {int(used.split()[0]) / 1024:.0f} MB", flush=True)


def access_is(address, wanted, node="node01", password=PASSWORD):
    until(f"{address} {'opens' if wanted else 'is closed'}",
          lambda: (inbox(address, password, node) is not None) == wanted, 60)


def platform_works():
    expect("what waits for a comparison", sql("SELECT infrastructure.recovery_needed()"), "{}")
    late = f"late{uuid.uuid4().hex[:4]}@{B}"
    make_mailbox(late)
    expect("mail after everything", send(f"ben@{B}", late, "after", node="node02"), True)
    arrives(late, "after", node="node02")


def leaver_is_erased(report):
    says(report, [world["leaver"], "had to be erased"])
    until("the customer is erased again", lambda: sql(
        f"SELECT erased_at IS NOT NULL FROM customer.customers WHERE id = '{world['leaver']}'") == "t", 300)
    expect("its name", sql(f"SELECT count(*) FROM customer.customers WHERE name = 'Leaver {RUN}'"), "0")
    ok("a customer who was erased after the backup is erased again")


def nothing_is_destroyed():
    """The time of its destruction, from before the restore, is over."""
    wait = """SELECT count(*) FROM mail.mailboxes WHERE purge_at < now() + interval '6 days'
              AND status NOT IN ('deleted')"""
    expect("mailboxes that are to be destroyed soon", sql(wait), "0")


def money_after_the_platform_went_back(report):
    says(report, ["bank transfer"], ["missing and is settled now"], ["left out"])
    reseller = world["reseller"]
    # The payment that the platform had asked for. Another one was asked for in the gap,
    # and only a person can say whose it is.
    expect("balance", balance(reseller), world["balance"] + 500_00)
    says(report, ["30.00"])
    for name in ("second", "third"):
        paid(world[name])
    # The notification comes after all.
    razorpay("POST", f"/notify/{world['third']['url'].rsplit('/', 1)[1]}")
    more = buyer("Fourth")
    pay_link(more["url"])
    paid(more)
    pay_link(top_up(reseller, 11_00, "later"))
    until("top-up after the restore", lambda: balance(reseller) == world["balance"] + 511_00, 60)
    until("new documents", lambda: len(numbers()) >= 7, 60)
    books_are_right()


def no_number_twice(old):
    """`old` are those that the platform still has from before the restore."""
    again = (numbers() - old) & world["numbers"]
    expect("numbers that were given twice", again, set())
    ok(f"books balance, payments of the gap are credited once, no number twice: "
       f"{len(world['numbers'] - old)} lost, {len(numbers() - old)} new")


# --- the parts ------------------------------------------------------------

def platform_part():
    before()
    back_up(["platform"])
    then, old = moment(), numbers()
    gap()
    anna = Program(f"anna@{A}")
    expect("mail of anna", anna.look(), ["before", "in the gap"])
    in_storage("platform")
    destroy("platform")
    ok("worked on after the backup, then the database of the platform was destroyed")
    expect("mail without the platform", send(f"anna@{A}", f"anna@{A}", "no platform"), True)
    arrives(f"anna@{A}", "no platform")
    back("platform", "--to", then)
    report = script("scripts/after-restore.sh", "--yes")
    enter()
    expect("the open connection of a mail program", anna.look(), ["before", "in the gap", "no platform"])
    expect("a new connection", anna.again(), ["before", "in the gap", "no platform"])
    for address in (f"new@{A}", f"back@{A}", f"gina@{GAP}"):
        expect(f"mail of {address}", "in the gap" in (inbox(address) or []), True)
    says(report, ["DECIDE", GAP, "adopt"])
    expect("the domain from after the backup",
           sql(f"SELECT count(*) FROM mail.domains WHERE name = '{GAP}'"), "0")
    script("scripts/after-restore.sh", "adopt", GAP, "--on", "node01", "--customer", world["customer"])
    known = {m["address"]: m for m in call("GET", f"/mailboxes?customer={world['customer']}&limit=200")}
    for address in (f"new@{A}", f"gina@{GAP}", f"back@{A}"):
        expect(f"{address} on the platform", known[address]["status"], "active")
    ok("a mailbox from after the backup is taken over, a domain too once a person says whose it is; "
       "the deletion that was taken back stays so; open and old connections see the right mail")
    for name in ("shut", "gone", "early"):
        access_is(f"{name}@{A}", False)
    access_is(f"pass@{A}", True, password=OTHER)
    access_is(f"pass@{A}", False)
    ok("suspended and deleted ones are closed, and the newer password still counts")
    says(report, [f"stolen@{A}", "cannot send on node01"])
    cannot_send(f"stolen@{A}", world["phone"])
    stolen = call("GET", f"/mailboxes/{world['stolen']}")
    expect("the stolen mailbox", [stolen["status"], stolen["sending_block"] is not None], ["active", True])
    cases = sql(f"""SELECT string_agg(state || ' ' || platform_only, ',') FROM abuse.cases
                    WHERE mailbox_id = '{world["stolen"]}'""")
    expect("its case", cases, "blocked true")
    ok("a mailbox that was stopped from sending after the backup stays so, gets mail and has a case")
    nothing_is_counted_twice()
    expect("signing keys", [signing_keys("node01", A), signing_keys("node02", B), signing_keys("node01", GAP)],
           [world["keys"][A], world["keys"][B], world["gap_keys"]])
    nothing_is_destroyed()
    leaver_is_erased(report)
    money_after_the_platform_went_back(report)
    no_number_twice(old)
    platform_works()
    ok("signing keys are the same, nothing is about to be destroyed, everything works")


def node_part():
    before()
    # Mail that waits at the moment of the backup.
    outside(open_again=False)
    for name in ("anna", "stolen"):
        expect(f"mail of {name}", send(f"{name}@{A}", "x@elsewhere.test", f"{name} waits {RUN}"), True)
        until(f"{name} in the queue", lambda: waiting(f"{name}@{A}") == 1)
    back_up(["node01"])
    then = moment()
    steal()
    expect("the queue", [waiting(f"anna@{A}"), waiting(f"stolen@{A}")], [1, 0])
    old = new_settings()
    anna, ben = Program(f"anna@{A}"), Program(f"ben@{B}", "node02")
    gap()
    anna.look()
    seen = anna.validity
    ben.look()
    in_storage("node01")
    wallets = balance(world["reseller"])
    destroy("node01")
    ok("worked on after the backup, then the database of one mail server was destroyed")
    back("node01", "--to", then)
    report = script("scripts/after-restore.sh", "--yes")
    expect("an open connection to the other mail server", ben.look(), ["before", "in the gap"])
    enter()
    expect("mail of anna after the restore", anna.again(), ["before"])
    expect("other numbers for the mail program", anna.validity != seen, True)
    expect("mail to anna", send(f"anna@{A}", f"anna@{A}", "after"), True)
    arrives(f"anna@{A}", "after")
    expect("a mail program with an old copy", anna.look(), ["after", "before"])
    ok("mail from before is there, mail programs load everything anew and see the right messages")
    for name in ("shut", "gone", "early"):
        access_is(f"{name}@{A}", False)
    access_is(f"back@{A}", True)
    expect("mail of back", inbox(f"back@{A}"), ["before"])
    ok("suspended and deleted ones are closed again, the deletion that was taken back stays so")
    says(report, [f"stolen@{A}", "stopped from sending again on node01"])
    cannot_send(f"stolen@{A}", world["phone"])
    outside(open_again=True)
    # Until the server tries the mail of anna once more.
    until("the queue is empty", lambda: waiting(f"anna@{A}") == 0, 400)
    expect("mail of the thief", [waiting(f"stolen@{A}"), outside_got(f"stolen waits {RUN}")], [0, 0])
    expect("mail of anna", outside_got(f"anna waits {RUN}") > 0, True)
    ok("a mailbox that was stopped from sending stays so, and its mail in the old queue never leaves")
    settings_are_new(old)
    says(report, [f"pass@{A}", "until it has a new one"], [f"new@{A}"], [GAP, "created again"])
    # The old one may be stolen, and the platform does not know the newer one.
    for password in (PASSWORD, OTHER):
        expect("signing in with a password from before", inbox(f"pass@{A}", password), None)
    lost = call("GET", f"/mailboxes/{world['pass']}")["password_lost_at"]
    expect("the portal says so", bool(lost), True)
    expect("mail to pass", send(f"anna@{A}", f"pass@{A}", "while closed"), True)
    until("the customer is told", lambda: told(f"pass@{A}", "set new passwords"), 120)
    for name, address in (("pass", f"pass@{A}"), ("new", f"new@{A}"), ("gina", f"gina@{GAP}")):
        confirm_all()
        call("POST", f"/mailboxes/{world[name]}/password", {"password": OTHER}, 202)
        settled(world[name])
        wanted = ["while closed"] if name == "pass" else []
        until(f"mail of {address}", lambda: inbox(address, OTHER)[-1:] == wanted, 60)
    ok("a password that was replaced opens nothing, and its customer was told")
    ok("what the mail server had forgotten exists again, empty, and was reported")
    expect("signing keys", [signing_keys("node01", A), signing_keys("node02", B)], [world["keys"][A], world["keys"][B]])
    expect("a new key for the domain of the gap", bool(signing_keys("node01", GAP)), True)
    expect("balance", balance(world["reseller"]), wallets)
    books_are_right()
    nothing_is_destroyed()
    platform_works()
    ok("signing keys are the same, money is untouched, everything works")


def a_lock_is_not_opened_from_outside():
    """The backup container of one mail server says that another one was never restored."""
    needed = "SELECT infrastructure.recovery_needed()"
    locked = sql(needed)
    expect("what waits", locked, "{platform,node01,node02}")
    was = sql("SELECT timeline FROM infrastructure.recovery_state WHERE server = 'node01'")
    says = json.dumps({"server": "node01", "timeline": was})
    tell = """PGPASSFILE=/etc/pgbackrest/report.pgpass psql -wXAtq -v ON_ERROR_STOP=1 -c "$2" \
        "host=platform-postgres dbname=resellermail_platform user=$1\""""
    for user, call in (("backup_of_node02", f"SELECT infrastructure.report_backup('node01', '{says}', NULL)"),
                       ("backup_of_node02", f"SELECT infrastructure.report_backup('{says}', NULL)"),
                       ("backup_of_node01", f"SELECT infrastructure.report_backup('{says}', NULL)")):
        subprocess.run([*COMPOSE, "exec", "-T", "backup-node02", "bash", "-c", tell, "tell", user, call],
                       capture_output=True)
        expect(f"node01 waits after a lie of {user}", "node01" in sql(needed), True)
    # About itself it was believed, until it tells the truth again.
    compose("exec", "-T", "backup-node02", "backup.sh", "report")
    expect("what waits", sql(needed), locked)
    ok("the backup container of one mail server cannot say anything about another one")


def both_part():
    before()
    everything = ["platform", "node01", "node02"]
    back_up(everything)
    then, old = moment(), numbers()
    gap()
    anna, ben = Program(f"anna@{A}"), Program(f"ben@{B}", "node02")
    anna.look(), ben.look()
    for server in everything:
        in_storage(server)
    for server in everything:
        destroy(server)
    ok("worked on after the backup, then all three databases were destroyed")
    for server in everything:
        back(server, "--to", then)
    a_lock_is_not_opened_from_outside()
    report = script("scripts/after-restore.sh", "--yes")
    enter()
    for program in (anna, ben):
        expect(f"mail of {program.address}", program.again(), ["before"])
        expect("mail after", send(program.address, program.address, "after", node=program.node), True)
        arrives(program.address, "after", node=program.node)
        expect("a mail program with an old copy", program.look(), ["after", "before"])
    ok("mail from before is there on both, mail programs see the right messages")
    access_is(f"early@{A}", False)
    # Its deletion was not over, and that it was taken back is forgotten everywhere.
    access_is(f"back@{A}", False)
    nothing_is_destroyed()
    act(world["back"], "restore")
    expect("mail of back", inbox(f"back@{A}"), ["before"])
    ok("suspended stays closed; what was to be destroyed by now is still there and can be taken back")
    leaver_is_erased(report)
    expect("signing keys", [signing_keys("node01", A), signing_keys("node02", B)], [world["keys"][A], world["keys"][B]])
    money_after_the_platform_went_back(report)
    no_number_twice(old)
    platform_works()
    ok("signing keys are the same, everything works")


def log_piece(server):
    """The file in the storage with a piece of the log from the middle of the last ones."""
    folder = f"/data/buckets/{setting('BACKUP_S3_BUCKET')}/{server}/archive"
    files = compose("exec", "-T", "backup-storage", "find", folder, "-type", "f").split()
    pieces = sorted((f for f in files if re.search(r"/[0-9A-F]{24}-[0-9a-f]{40}", f)),
                    key=lambda f: f.rsplit("/", 1)[1])
    return pieces[-2]


class Running:
    """One of the scripts in the background, to be disturbed at a certain line."""

    def __init__(self, *command):
        self.command, self.said, self.began = command, "", time.time()
        self.process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                        text=True, start_new_session=True)
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            self.said += line

    def reaches(self, words):
        # Without old data restore.sh first looks for two minutes whether another machine writes.
        until(f"{words!r} of {self.command}", lambda: words in self.said, 300, lambda: self.said[-3000:])

    def ends(self, good):
        code = self.process.wait(timeout=600)
        time.sleep(0.5)
        if (code == 0) != good:
            sys.exit(f"FAIL  {self.command} ended with {code}:\n{self.said[-6000:]}")
        print(f"      {time.time() - self.began:4.0f} s  {' '.join(self.command)[:90]}", flush=True)
        return self.said

    def killed(self):
        os.killpg(self.process.pid, signal.SIGKILL)
        self.process.wait()


def health(service):
    """Of a worker, asked in its own network."""
    return compose("ps", "--format", "{{.Health}}", service).strip()


def refused(method, path, body):
    said = {}
    try:
        call(method, path, body, 503)
    except SystemExit as error:
        said = str(error)
    expect(f"{method} {path} is refused", said, {})


def last_job(server, kind):
    return sql(f"""SELECT result || ' ' || coalesce(error, '') FROM infrastructure.backup_jobs
                   WHERE server = '{server}' AND kind = '{kind}' ORDER BY finished_at DESC LIMIT 1""").strip()


def faults_part():
    before()
    back_up(["platform", "node01", "node02"])
    enter()

    right = setting("BACKUP_CIPHER_NODE01")
    changed_setting("BACKUP_CIPHER_NODE01", "0" * 48)
    said = script("scripts/restore.sh", "node01", "--newest", "--yes", good=False)
    changed_setting("BACKUP_CIPHER_NODE01", right)
    says(said, ["passphrase"], ["Nothing was changed"])
    said = script("scripts/restore.sh", "node01", "--to", "2020-01-01 00:00:00", "--yes", good=False)
    says(said, ["cannot be restored"], ["Nothing was changed"])
    expect("mail of anna", inbox(f"anna@{A}"), ["before"])
    ok("wrong passphrase, and a moment that is too old: refused before anything stops")

    compose("stop", "backup-storage")
    full = ["exec", "-T", "backup-node01", "backup.sh", "full"]
    expect("a backup without storage", subprocess.run([*COMPOSE, *full], capture_output=True).returncode != 0, True)
    until("report of the failure", lambda: last_job("node01", "full") == "failed storage", 90)
    expect("mail without storage", send(f"anna@{A}", f"anna@{A}", "no storage"), True)
    arrives(f"anna@{A}", "no storage")
    compose("start", "backup-storage")
    in_storage("node01")
    compose(*full)
    until("report of the next one", lambda: last_job("node01", "full").strip() == "ok", 90)
    ok("storage away during a backup: reported, mail goes on, and the log arrives later")

    # The storage goes away while the files are copied, and then while the log is repeated.
    for n in range(6):
        expect("mail", send(f"anna@{A}", f"anna@{A}", f"piece {n}", size=2 * MIB), True)
        arrives(f"anna@{A}", f"piece {n}")
        in_storage("node01")
    wanted = inbox(f"anna@{A}")
    middle = sql("SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS')")
    time.sleep(2)
    expect("mail", send(f"anna@{A}", f"anna@{A}", "last"), True)
    arrives(f"anna@{A}", "last")
    for server in ("node01", "platform"):
        in_storage(server)
    # To be destroyed as soon as a worker looks.
    call("DELETE", f"/mailboxes/{world['gone']}", status=202)
    settled(world["gone"])
    sql(f"UPDATE mail.mailboxes SET purge_at = now() + interval '40 seconds' WHERE id = '{world['gone']}'")
    in_storage("platform")
    destroy("node01"), destroy("platform")
    restore = ("scripts/restore.sh", "node01", "--newest", "--yes")
    first = Running(*restore)
    first.reaches("==> Copying")
    compose("kill", "backup-storage")
    says(first.ends(False), ["did not finish"])
    compose("start", "backup-storage")
    second = Running(*restore)
    second.reaches("==> Repeating")
    compose("kill", "backup-storage")
    time.sleep(20)
    expect("a restore without storage goes on", second.process.poll(), None)
    # Not taken for the end of the log, which would lose the rest without a word.
    stopped = compose("logs", "--no-log-prefix", "mail-postgres").count("FATAL:  could not restore file")
    expect("starts that the missing storage has stopped", stopped > 0, True)
    print(f"              {stopped} starts stopped by the missing storage", flush=True)
    compose("start", "backup-storage")
    second.ends(True)
    back("platform")
    ok("storage away while a database is restored: first it says so and can be repeated, then "
       "it waits and goes on")

    # Somebody starts everything at once.
    script("scripts/dev-up.sh", good=False, show=["First run"])
    compose("up", "-d", "--no-deps", "api", "provisioning-worker", "billing-worker")
    until("API", lambda: "healthy" in health("api"), 60)
    enter()
    refused("POST", f"/mailboxes/{world['anna']}/suspend", {"reason": "admin"})
    refused("POST", f"/wallets/{world['reseller']}/adjustments",
            {"kind": "payment", "direction": "credit", "amount_minor": 1_00, "reference": "early"})
    time.sleep(45)
    due = sql(f"SELECT state || ' ' || (purge_at < now())::text FROM mail.mailboxes WHERE id = '{world['gone']}'")
    expect("the mailbox whose time is over", due, "deleting true")
    ok("workers started too early do nothing, the API refuses changes, administrators can sign in")

    for words in ("==> New numbers for IMAP", "==> Setting it right"):
        after = Running("scripts/after-restore.sh", "--yes")
        after.reaches(words)
        time.sleep(1.5)
        after.killed()
        # What runs in a container does not end with the script.
        # `docker compose ps` fails if one goes while it looks.
        ours = f"label=com.docker.compose.project={PROJECT}"
        once = compose_output("docker", "ps", "-aq", "--filter", ours).split()
        names = subprocess.run(["docker", "inspect", "-f", "{{.Name}}", *once], capture_output=True, text=True).stdout
        for name in re.findall(r"^/(\S+-run-\S+)$", names, re.M):
            subprocess.run(["docker", "rm", "-f", name], capture_output=True)
        print(f"              killed at {words!r}, waits: {sql('SELECT infrastructure.recovery_needed()')}", flush=True)
        expect("still locked", "node01" in sql("SELECT infrastructure.recovery_needed()"), True)
    script("scripts/after-restore.sh", "--yes")
    enter()
    access_is(f"anna@{A}", True)
    expect("mail of anna", inbox(f"anna@{A}"), sorted([*wanted, "last"]))
    nothing_is_destroyed()
    expect("numbers left out once", sql("""SELECT max(n) FROM (SELECT count(*) AS n FROM audit.audit_logs
        WHERE action = 'recovery.changed' AND detail->>'change' = 'numbers_left_out'
        GROUP BY detail->>'subject') c"""), "1")
    books_are_right()
    platform_works()
    ok("after-restore killed twice in the middle and run again: finished, nothing done twice")

    back("node01", "--to", middle)
    script("scripts/after-restore.sh", "--yes")
    enter()
    until("mail of the second restore", lambda: inbox(f"anna@{A}") == wanted, 60)
    ok("a second restore, to a moment before the first one")

    expect("mail", send(f"anna@{A}", f"anna@{A}", "now"), True)
    arrives(f"anna@{A}", "now")
    for _ in range(3):
        in_storage("node01")
    behind = moment()
    in_storage("node01")
    piece = log_piece("node01")
    compose("exec", "-T", "backup-storage", "rm", piece)
    check = ["exec", "-T", "backup-node01", "backup.sh", "log_check"]
    expect("a check of the log", subprocess.run([*COMPOSE, *check], capture_output=True).returncode != 0, True)
    until("report of the gap", lambda: last_job("node01", "log_check") == "failed gap", 90)
    said = script("scripts/restore.sh", "node01", "--to", behind, "--yes", good=False)
    says(said, ["missing"], ["Nothing was changed"])
    alone = """SELECT count(*) FROM infrastructure.backup_jobs WHERE server = 'node01' AND kind = 'full'
               AND result = 'ok' AND started_at > (SELECT max(finished_at) FROM infrastructure.backup_jobs
                                                   WHERE server = 'node01' AND error = 'gap')"""
    until("a full backup that nobody asked for", lambda: sql(alone) != "0", 120)
    ok("a gap in the log: reported, a restore across it is refused, and a new full backup ends it")

    damaged_storage()
    new_machine()


def in_the_storage(*command):
    return compose("exec", "-T", "backup-storage", *command)


def pieces(*words):
    """Each in a file of the log of node01 of its own. Gives where these are in the storage."""
    paths = []
    for word in words:
        on("node01", f"""DO $$ BEGIN FOR n IN 1..50 LOOP
            INSERT INTO pieces SELECT '{word}', string_agg(md5(random()::text), '') FROM generate_series(1, 50);
            COMMIT; END LOOP; END $$""")
        name = on("node01", "SELECT pg_walfile_name(pg_current_wal_insert_lsn() - 1)")
        # So that the last change of this file is in another second.
        time.sleep(1.5)
        in_storage("node01")
        folder = f"/data/buckets/{setting('BACKUP_S3_BUCKET')}/node01/archive"
        paths.append(in_the_storage("find", folder, "-name", f"{name}-*").strip())
    return paths


def pieces_are(*words):
    there = on("node01", "SELECT string_agg(word || ' ' || n, ', ' ORDER BY word) "
                         "FROM (SELECT word, count(*) AS n FROM pieces GROUP BY word) p")
    expect("what is in the database", there, ", ".join(f"{word} 50" for word in words))


def damage(path):
    """16 bytes in the middle, as a disk does it."""
    in_the_storage("cp", "-a", path, "/data/kept")
    middle = int(in_the_storage("stat", "-c", "%s", path)) // 2
    in_the_storage("sh", "-c", f"printf XXXXXXXXXXXXXXXX | dd of={path} bs=1 seek={middle} conv=notrunc 2>/dev/null")


def put_back(path):
    in_the_storage("cp", "-a", "/data/kept", path)


def stops_at(path):
    """A restore to the newest change. Gives what it says."""
    said = script("scripts/restore.sh", "node01", "--newest", "--yes", good=False)
    name = path.rsplit("/", 1)[1]
    says(said, [name], ["was not opened"], ["Old data", "docker.before-"])
    expect("the database", compose("ps", "--services", "--status", "running", "mail-postgres").strip(), "")
    return said


def damaged_storage():
    """Some bytes are wrong in the storage: in the log, then in a backup."""
    on("node01", "CREATE TABLE pieces (word text, filling text)")
    compose("exec", "-T", "backup-node01", "backup.sh", "full")
    _, middle, last = pieces("a", "b", "c")
    for path in (middle, last):
        damage(path)
        stops_at(path)
        put_back(path)
    back("node01")
    pieces_are("a", "b", "c")
    ok("a damaged file in the log, in the middle or as the last one: nothing is opened, and with "
       "the file put back nothing is lost")

    _, middle, _ = pieces("d", "e", "f")
    later = moment()
    pieces("g")
    damage(middle)
    way = re.search(r'scripts/restore.sh node01 --to "([^"]+)"', stops_at(middle))
    expect("a moment that can be restored", bool(way), True)
    back("node01", "--to", way[1])
    pieces_are("a", "b", "c", "d")
    put_back(middle)
    back("node01", "--to", later)
    pieces_are("a", "b", "c", "d", "e", "f")
    ok("without that file: the moment that restore.sh names works. With it, also the history "
       "that was left then can be restored")

    pieces("h")
    folder = f"/data/buckets/{setting('BACKUP_S3_BUCKET')}/node01/backup/node01"
    labels = sorted(n for n in in_the_storage("ls", folder).split() if re.fullmatch(r"[0-9-]+F", n))
    for wrong in (["--newest", "--backup", "20200101-000000F"], ["--to", later, "--backup", labels[-1]],
                  # Made after the restore to the moment before the damage, whose history was left.
                  ["--newest", "--backup", labels[-2]]):
        says(script("scripts/restore.sh", "node01", *wrong, "--yes", good=False), ["Nothing was changed"])
    pieces_are("a", "b", "c", "d", "e", "f", "h")
    largest = f"find {folder}/{labels[-1]} -type f -exec ls -S {{}} + | head -1"
    path = in_the_storage("sh", "-c", largest).strip()
    damage(path)
    said = script("scripts/restore.sh", "node01", "--newest", "--yes", good=False)
    says(said, ["did not finish"], [labels[-3], "finished"], ["--newest", "--backup", labels[-3]])
    back("node01", "--newest", "--backup", labels[-3])
    pieces_are("a", "b", "c", "d", "e", "f", "h")
    put_back(path)
    ok("a damaged full backup: the one before it and the log have everything. One that does not "
       "lead to the moment is refused before anything stops")

    middle, _ = pieces("i", "j")
    damage(middle)
    test = ["exec", "-T", "backup-node01", "backup.sh", "test_restore"]
    expect("the weekly test", subprocess.run([*COMPOSE, *test], capture_output=True).returncode != 0, True)
    until("report of the damage", lambda: last_job("node01", "test_restore") == "failed damaged_log", 90)
    alone = """SELECT count(*) FROM infrastructure.backup_jobs WHERE server = 'node01' AND kind = 'full'
               AND result = 'ok' AND started_at > (SELECT max(finished_at) FROM infrastructure.backup_jobs
                                                   WHERE server = 'node01' AND error = 'damaged_log')"""
    until("a full backup that nobody asked for", lambda: sql(alone) != "0", 120)
    put_back(middle)
    on("node01", "DROP TABLE pieces")
    script("scripts/after-restore.sh", "--yes")
    enter()
    platform_works()
    ok("the weekly test finds a damaged file of the log, and a new full backup follows")


def buys(name):
    """An order, paid, with its documents. Gives the numbers of all there are."""
    so_far = len(numbers())
    order = buyer(name)
    pay_link(order["url"])
    paid(order)
    until("documents of the order", lambda: len(numbers()) > so_far, 60)
    return numbers()


def another_machine():
    """A second one beside this, with the same settings and the same storage."""
    folder = f"{OLD_ENVIRONMENT}-new"
    shutil.copytree(".certificates", f"{folder}/.certificates")
    for name in ("scripts", "infrastructure"):
        shutil.copytree(name, f"{folder}/{name}")
    settings = open(".env").read().replace(f"COMPOSE_PROJECT_NAME={PROJECT}", f"COMPOSE_PROJECT_NAME={PROJECT}-new")
    # Of an address, the first number is enough to be another one.
    settings = re.sub(r"^DOCKER_SUBNET=10\.", "DOCKER_SUBNET=11.", settings, flags=re.M)
    settings = settings.replace("backup-storage", "nothing")
    open(f"{folder}/.env", "w").write(settings)
    with open(f"{folder}/infrastructure/compose/base.yml", "r+") as file:
        text = file.read()
        file.seek(0)
        file.write(re.sub(r"^  backup-storage:$(?=\n\nvolumes:)",
                          f"  backup-storage: {{ external: true, name: {PROJECT}_backup-storage }}", text, flags=re.M))
        file.truncate()
    os.chdir(folder)


def again_part():
    """One restore after another, each to the same moment."""
    before()
    back_up(["platform", "node01"])
    then, old = moment(), numbers()
    act(world["shut"], "suspend", {"reason": "admin"})
    settled(world["shut"])
    in_storage("node01")
    back("node01", "--to", then)
    after = Running("scripts/after-restore.sh", "--yes")
    after.reaches("==> Opening")
    after.killed()
    expect("what still waits", sql("SELECT infrastructure.recovery_needed()"), "{}")
    script("scripts/after-restore.sh", "--yes", show=["still closed", "works again"])
    access_is(f"anna@{A}", True)
    ok("cut off just before the opening, and started again: the mail server opens")

    # What happens from now on is newer than everything in the backup of the platform.
    world["young"] = make_mailbox(f"young@{A}")
    expect("mail to young", send(f"anna@{A}", f"young@{A}", "young mail"), True)
    arrives(f"young@{A}", "young mail")
    act(world["back"], "restore")
    act(world["pass"], "suspend", {"reason": "admin"})
    settled(world["pass"])
    given = buys("Fifth") - old
    in_storage("platform")
    back("platform", "--to", then)
    report = script("scripts/after-restore.sh", "--yes")
    enter()
    says(report, [f"young@{A}", "Taken over"], [f"back@{A}", "taken back"])
    for name in ("young", "back"):
        access_is(f"{name}@{A}", True)
    expect("mail of young", inbox(f"young@{A}"), ["young mail"])
    for name in ("shut", "pass"):
        access_is(f"{name}@{A}", False)
    ok("the platform goes back to before the restore of a mail server: that one is the newer one")

    more = buys("Sixth") - old
    expect("numbers that were given twice", given & more, set())
    given |= more
    in_storage("platform")
    middle = moment()
    in_storage("node01")
    back("platform", "--to", then)
    script("scripts/after-restore.sh", "--yes")
    enter()
    more = buys("Seventh") - old
    expect("numbers that were given twice", given & more, set())
    books_are_right()
    ok(f"the platform goes back twice to the same moment: {len(given | more)} documents, no number twice")

    back("node01", "--to", middle)
    script("scripts/after-restore.sh", "--yes")
    enter()
    access_is(f"young@{A}", True)
    expect("mail of young", inbox(f"young@{A}"), ["young mail"])
    nothing_is_destroyed()
    platform_works()
    ok("a mailbox that was taken over keeps its mail when the mail server goes back once more")

    another_machine()
    said = script("scripts/restore.sh", "platform", "--newest", "--yes", good=False)
    os.chdir(OLD_ENVIRONMENT)
    says(said, ["Another machine still writes"], ["Nothing was changed"])
    ok("a restore on a second machine, while the first still works, is refused")


def new_machine():
    """Only .env from the encrypted copy, the key from the safe and the storage are left."""
    anna = inbox(f"anna@{A}")
    keys, documents = signing_keys("node01", A), numbers()
    kept = "SELECT count(*) FROM infrastructure.backup_jobs WHERE server = 'files' AND result = 'ok'"
    so_far = int(sql(kept))
    compose("exec", "-T", "backup-files", "files.sh", "now")
    until("the platform knows of the copy of the settings", lambda: int(sql(kept)) > so_far, 90)
    for server in DATABASE:
        in_storage(server)
    services = [s for s in compose("config", "--services").split() if not s.startswith("backup-storage")]
    compose("rm", "-sf", *services)
    names = subprocess.run(["docker", "volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={PROJECT}"],
                           capture_output=True, text=True).stdout.split()
    volumes = [name for name in names if not name.endswith("_backup-storage")]
    subprocess.run(["docker", "volume", "rm", *volumes], check=True, capture_output=True)
    print(f"              {len(volumes)} volumes destroyed, {len(names) - len(volumes)} left", flush=True)
    began = time.time()
    # From Git.
    folder = f"{OLD_ENVIRONMENT}-new"
    shutil.copytree("scripts", f"{folder}/scripts")
    shutil.copytree("infrastructure", f"{folder}/infrastructure")
    storage = {name: setting(name) for name in
               re.findall(r"^(BACKUP_S3_\w+)=", open(".env").read(), re.M) if name != "BACKUP_S3_CA_FILE"}
    os.environ.update(storage, BACKUP_NETWORK=f"{PROJECT}_backup-storage", IMAGE_TAG=setting("IMAGE_TAG"),
                      BACKUP_S3_CA_FILE=f"{OLD_ENVIRONMENT}/.certificates/storage/ca.crt")
    os.chdir(folder)
    script("scripts/backup-secrets.sh", "open", f"{OLD_ENVIRONMENT}/.env.backup-key", "opened")
    for name in (*storage, "BACKUP_NETWORK", "IMAGE_TAG", "BACKUP_S3_CA_FILE"):
        del os.environ[name]
    script("scripts/backup-secrets.sh", "place", "opened")
    shutil.rmtree("opened")
    for server in DATABASE:
        back(server)
    script("scripts/after-restore.sh", "--yes")
    script("scripts/dev-up.sh")
    print(f"      {time.time() - began:4.0f} s  from nothing to a platform that works", flush=True)
    enter()
    expect("mail of anna", inbox(f"anna@{A}"), anna)
    expect("signing keys", signing_keys("node01", A), keys)
    expect("documents", numbers() >= documents, True)
    books_are_right()
    platform_works()
    ok("a new machine: all from the storage, the encrypted copy of .env and one key")


# --- a domain that has moved to the other mail server --------------------

def from_a_stranger(subject, node="node01", to=None):
    """A letter to anna, or `to`, on port 25. `taken`, or the code of the refusal, or `closed` if
    nobody answers: then the sender tries again later."""
    network = f"{PROJECT}_mail-edge"
    to = to or f"anna@{A}"
    near = json.loads(compose_output("docker", "network", "inspect", network))[0]["IPAM"]["Config"][0]["Subnet"]
    text = f"From: info@outside.test\r\nTo: {to}\r\nSubject: {subject}\r\n"
    text += f"Message-ID: <{uuid.uuid4()}@outside.test>\r\nDate: {email.utils.formatdate()}\r\n\r\nHello.\r\n"
    near = near.rsplit(".", 1)[0]
    # SPF of outside.test allows this address.
    address, own = f"{near}.{11 if node == 'node01' else 12}", f"{near}.140"
    done = subprocess.run(
        ["docker", "run", "--rm", "-i", "--network", network, "--ip", own, "--entrypoint", "curl",
         f"resellermail/platform:{setting('IMAGE_TAG')}", "-sS", "-m", "20", f"smtp://{address}/mail.outside.test",
         "--mail-from", "info@outside.test", "--mail-rcpt", to, "-T", "-"],
        input=text, capture_output=True, text=True)
    if done.returncode == 0:
        return "taken"
    code = re.search(r"\b([45]\d\d)\b", done.stderr)
    return code[1] if code else "closed"


def compose_output(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def letters_go_to_the_new_server(word):
    """Whichever server they come to."""
    for node in ("node01", "node02"):
        subject = f"{word} {node}"
        until(f"{subject} is taken", lambda: from_a_stranger(subject, node) == "taken", 60)
        arrives(f"anna@{A}", subject, node="node02")
    expect("signing in at the old server", inbox(f"anna@{A}"), None)


def move_worker():
    """Does what is due, and ends."""
    compose("--profile", "moves", "run", "--rm", "--no-deps", "-T", "move-worker")


def move(domain):
    """From node01 to node02, with all waits left out."""
    move_worker()
    sql(f"""UPDATE mail.domain_dns_records r SET state = 'verified', value = CASE purpose
            WHEN 'mx' THEN '10 ' || d.mail_code || '.{setting("MAIL_NAMES_ZONE")}'
            ELSE 'v=spf1 include:_spf.{setting("MAIL_NAMES_ZONE")} ~all' END
            FROM mail.domains d WHERE d.id = r.domain_id AND purpose IN ('mx', 'spf') AND d.id = '{domain}'""")
    later = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 30 * 3600))
    target = sql("SELECT id FROM infrastructure.mail_nodes WHERE name = 'node02'")
    call("POST", "/mail-moves", {"domain": domain, "mail_node": target, "close_at": later}, 201)

    def opened():
        move_worker()
        sql("UPDATE infrastructure.mail_moves SET next_run_at = now(), close_at = least(close_at, now()) WHERE status <> 'opened'")
        return sql("SELECT status FROM infrastructure.mail_moves") == "opened"
    until("the move", opened, 300, lambda: sql("SELECT to_jsonb(m) FROM infrastructure.mail_moves m"))


def goes_on(domain):
    """The held move works again: a step that asks both servers ends well."""
    script("scripts/after-restore.sh", "settle", A, "--go-on")
    sql("UPDATE infrastructure.mail_moves SET next_run_at = now()")
    move_worker()
    state = sql("SELECT status || ' ' || failures || ' ' || coalesce(last_error, 'well') FROM infrastructure.mail_moves")
    expect("the move after it goes on", state, "opened 0 well")


def moved_part():
    global secret
    secret = sign_in(ADMIN)
    customer = call("POST", "/customers", {"name": f"Recovery {RUN}"}, 201)["id"]
    sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
    domain = make_domain(customer, A)
    make_mailbox(f"anna@{A}")
    expect("a letter", from_a_stranger("before"), "taken")
    arrives(f"anna@{A}", "before")
    back_up(["platform", "node01", "node02"])
    copying = moment()
    move(domain)
    letters_go_to_the_new_server("moved")
    ok("a domain has moved, and the old server passes its mail on")
    after_move = moment()

    # The old server goes back, and somebody writes to it every second meanwhile.
    in_storage("node01")
    back("node01", "--to", copying)
    answers, over = [], threading.Event()

    def writes():
        while not over.is_set():
            subject = f"meanwhile {len(answers)}"
            answers.append((subject, from_a_stranger(subject)))
            time.sleep(0.5)
    writer = threading.Thread(target=writes)
    writer.start()
    report = script("scripts/after-restore.sh", "--yes", show=[A])
    time.sleep(5)
    over.set()
    writer.join()
    said = collections.Counter(answer for _, answer in answers)
    print(f"              answers to {len(answers)} letters: {dict(said)}", flush=True)
    expect("letters refused for good", [a for a in answers if a[1].startswith("5")], [])
    expect("the server was closed at first", said["closed"] > 0, True)
    says(report, [A, "passes its mail on to node02 again"])
    letters_go_to_the_new_server("after the first")
    for subject, answer in answers:
        if answer == "taken":
            arrives(f"anna@{A}", subject, node="node02")
    goes_on(domain)
    ok("the old server went back to before the move: no letter is refused or lost, and the move goes on")

    # Both go back. The platform knows of the move, the old server does not.
    for server in ("platform", "node01"):
        in_storage(server)
    back("platform", "--to", after_move)
    back("node01", "--to", copying)
    says(script("scripts/after-restore.sh", "--yes"), [A, "passes its mail on to node02 again"], ["in a portal after"])
    enter()
    letters_go_to_the_new_server("after the second")
    goes_on(domain)
    ok("both went back, the old server further: the same")

    # Only the platform goes back, to before the move and before a change of its keys.
    keys = setting("AUTH_ENCRYPTION_KEYS")
    old = keys.split(":")[0]
    new = f"new{RUN}:{base64.b64encode(os.urandom(32)).decode()}"
    changed_setting("AUTH_ENCRYPTION_KEYS", f"{new},{keys}")
    script("scripts/dev-up.sh", "--backup", "--nodes", "2")
    compose("exec", "-T", "api", "resellermail-api", "renew-encryption")
    changed_setting("AUTH_ENCRYPTION_KEYS", new)
    script("scripts/dev-up.sh", "--backup", "--nodes", "2")
    enter()
    in_storage("platform")
    back("platform", "--to", copying)
    steps = "SELECT count(*) FROM infrastructure.recoveries WHERE finished_at IS NULL"
    refusal = script("scripts/after-restore.sh", "--yes", good=False)
    says(refusal, [f"AUTH_ENCRYPTION_KEYS has no key named {old}"], ["Nothing was changed"])
    for key in keys.split(",") + [new]:
        expect("a key in what it says", key.split(":", 1)[1] in refusal, False)
    expect("a recovery that has begun", sql(steps), "0")
    changed_setting("AUTH_ENCRYPTION_KEYS", f"{new},{keys}")
    says(script("scripts/after-restore.sh", "--yes"), ["DECIDE", A, "settle"])
    enter()
    ok("a key that is missing is named before anything is changed, and people can sign in with a code after that")
    # The mail servers know better, and nothing changes the way of the mail.
    letters_go_to_the_new_server("undecided")
    script("scripts/after-restore.sh", "settle", A, "--on", "node02")
    letters_go_to_the_new_server("decided")
    script("scripts/after-restore.sh", "settle", A, "--go-on", good=False)
    ok("only the platform went back: the mail goes where it went, before and after the decision")

    # Both forget the move. The new server has the newer mail, and only a person knows it.
    for server in ("platform", "node01"):
        in_storage(server)
        back(server, "--to", copying)
    says(script("scripts/after-restore.sh", "--yes"), ["DECIDE", A, "settle"])
    enter()
    script("scripts/after-restore.sh", "settle", A, "--on", "node02")
    letters_go_to_the_new_server("at the end")
    ok("both had forgotten the move: after the decision the old server passes the mail on")


# --- a customer with a shared mailbox, lists, second domains, a catch-all and imports ---

ONE, TWO = f"one{RUN}.example", f"two{RUN}.example"
# What must be refused whenever `take` was the last change.
CLOSED = {"team": f"team@{A}", "nobody": f"nobody@{A}", "old name": f"anna@{ONE}", "old list": f"team@{ONE}"}


def written():
    """Every mail server has the latest change of everything."""
    waits = """SELECT (SELECT count(*) FROM mail.mailbox_details WHERE server_work)
        + (SELECT count(*) FROM mail.mail_forwarders WHERE next_run_at <= now() + interval '1 minute'
             AND status <> 'deleted')
        + (SELECT count(*) FROM mail.domains WHERE status = 'active' AND applied_settings < settings_revision)"""
    until("everything on the servers", lambda: sql(waits) == "0", 120)


def give():
    """Carl can open the shared mailbox and gets the list. Everybody may write to it. The first
    domain has a second name, and a mailbox for unknown names."""
    box = world["box"]
    call("PUT", f"/mailboxes/{world['desk']}/members", {"members": [box["anna"], box["carl"]]})
    call("PATCH", f"/lists/{world['team']}", {"members": [box["anna"], box["carl"]], "internal_only": False})
    if sql(f"SELECT main_domain_id IS NOT NULL FROM mail.domains WHERE name = '{TWO}'") == "t":
        call("DELETE", f"/domains/{world['two']}/main")
    call("PUT", f"/domains/{world['one']}/main", {"main": world["a"]})
    call("PUT", f"/domains/{world['a']}/catch-all", {"mailbox": box["carl"]})
    written()
    expect("what works", behaves(), ["open", "open", "taken", "taken", "taken", "taken", "refused"])


def take():
    """All that is taken away, and another domain is the second name."""
    box = world["box"]
    call("PUT", f"/mailboxes/{world['desk']}/members", {"members": [box["anna"]]})
    call("PATCH", f"/lists/{world['team']}", {"members": [box["anna"]], "internal_only": True})
    call("DELETE", f"/domains/{world['one']}/main")
    call("PUT", f"/domains/{world['two']}/main", {"main": world["a"]})
    call("DELETE", f"/domains/{world['a']}/catch-all")
    written()
    expect("what works", behaves(), RIGHT)


RIGHT = ["open", "closed", "refused", "refused", "refused", "refused", "taken"]
letters = 0


def from_outside(to):
    global letters
    letters += 1
    answer = from_a_stranger(f"letter {letters}", to=to)
    return "refused" if answer.startswith("5") else answer


def behaves():
    """Anna and Carl at the shared mailbox, then letters from a stranger."""
    can = [{(True, True): "open", (False, False): "closed"}.get(seen, seen)
           for seen in (reads(f"{name}@{A}", world["desk"]) for name in ("anna", "carl"))]
    return can + [from_outside(to) for to in (*CLOSED.values(), f"anna@{TWO}")]


def restore_while_strangers_write(*servers):
    """`servers` as pairs with the moment. Tries all the time what must stay closed, also in the
    second in which the mail server opens. Returns the report."""
    for server, _ in servers:
        in_storage(server)
    for server, then in servers:
        back(server, "--to", then)
    answers, over = [], threading.Event()

    def tries():
        while not over.is_set():
            for what, to in CLOSED.items():
                answers.append((what, from_outside(to)))
    writer = threading.Thread(target=tries)
    writer.start()
    try:
        report = script("scripts/after-restore.sh", "--yes")
    finally:
        over.set()
        writer.join()
    said = collections.Counter(answers)
    print(f"              {dict(said)}", flush=True)
    expect("what a stranger got through", [a for a in answers if a[1] == "taken"], [])
    enter()
    expect("what must not work after the restore", behaves()[:6], RIGHT[:6])
    # What was added comes back a little later, from the worker.
    until("everything that is right", lambda: behaves() == RIGHT, 90)
    return report


def old_provider():
    """node02 is the old provider as well, under a name of its own."""
    folder = f"{os.getcwd()}/razorpay/old"
    open(f"{folder}/haproxy.cfg", "w").write("""
defaults
  mode tcp
  timeout connect 5s
  timeout client 5m
  timeout server 5m
frontend old
  bind :993 ssl crt /old/server.pem
  default_backend node02
backend node02
  server one stalwart2:993 ssl verify none
""")
    image = re.search(r"IMAGE_HAPROXY:-(\S+)}", open("infrastructure/compose/base.yml").read())[1]
    name = f"{PROJECT}-old-mail"
    subprocess.run(["docker", "run", "-d", "--name", name, "--network", f"{PROJECT}_mail-edge", "--sysctl",
                    "net.ipv4.ip_unprivileged_port_start=0", "-v", f"{folder}:/old:ro", image, "haproxy", "-f",
                    "/old/haproxy.cfg"], check=True, capture_output=True)
    subprocess.run(["docker", "network", "connect", "--alias", "mail.old.test", f"{PROJECT}_import-out", name],
                   check=True, capture_output=True)


def old_letters(numbers, to="old"):
    for number in numbers:
        expect("old mail", send(f"ben@{B}", f"{to}@{B}", f"old {number}", node="node02"), True)
        arrives(f"{to}@{B}", f"old {number}", node="node02")


def begins_import(address, user):
    made = call("POST", "/imports", {
        "domain": world["a"], "provider": "imap", "recent_mail": "now",
        "server": {"protocol": "imap", "host": "mail.old.test", "port": 993},
        "mailboxes": [{"address": address, "source_user": user, "password": PASSWORD}]}, 202)["id"]
    state = f"SELECT state || ' ' || coalesce(problem, last_error, '') FROM imports.mailboxes WHERE job_id = '{made}'"
    until("the check", lambda: sql(state) == "ready", 90, lambda: sql(state))
    call("POST", f"/imports/{made}/start", {}, 202)
    return made


def old_mail_is_here(count, address="anna", again=True):
    """Everything from the old provider, and once."""
    if again:
        sql("UPDATE imports.mailboxes SET next_run_at = now() WHERE ended_at IS NULL")
    wanted = sorted(f"old {n}" for n in range(count))
    got = lambda: sorted(s for s in inbox(f"{address}@{A}") or [] if s.startswith("old "))
    until(f"{count} old letters at {address}", lambda: len(got()) >= count, 120, lambda: (got(), sql(
        "SELECT json_agg(to_jsonb(m) - 'password_sealed') FROM imports.mailboxes m")))
    # Another round, which finds nothing new.
    rounds = "SELECT sum(rounds) FROM imports.mailboxes"
    before = int(sql(rounds))
    sql("UPDATE imports.mailboxes SET next_run_at = now() WHERE ended_at IS NULL")
    until("another round", lambda: int(sql(rounds)) > before, 60)
    expect(f"old letters at {address}", got(), wanted)


def passwords():
    return sql(f"""SELECT count(*) FROM imports.mailboxes
        WHERE password_sealed IS NOT NULL AND customer_id = '{world["customer"]}'""")


def groups_part():
    global secret
    secret = sign_in(ADMIN)
    customer = call("POST", "/customers", {"name": f"Recovery {RUN}"}, 201)["id"]
    chief = {"email": CHIEF, "display_name": "Chief", "role": "CUSTOMER_ADMIN",
             "tenant": {"kind": "customer", "id": customer}}
    confirm_all()
    call("POST", "/users", chief, 201)
    sql(f"""UPDATE identity.users SET status = 'active', password_hash = (
        SELECT password_hash FROM identity.users WHERE email = '{ADMIN}') WHERE email = '{CHIEF}'""")
    sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
    world.update(customer=customer, a=make_domain(customer, A), one=make_domain(customer, ONE),
                 two=make_domain(customer, TWO), b=make_domain(customer, B, "node02"))
    sql(f"UPDATE mail.domains SET sending_since = now() WHERE customer_id = '{customer}'")
    world["box"] = {name: make_mailbox(f"{name}@{A}") for name in ("anna", "carl", "dora")}
    for name in ("ben", "old", "older"):
        make_mailbox(f"{name}@{B}")
    world["desk"] = make_mailbox(f"desk@{A}", kind="shared", members=[], password=None)
    body = {"address": f"team@{A}", "members": [world["box"]["anna"]], "internal_only": True}
    world["team"] = call("POST", "/lists", body, 202)["id"]
    old_provider()
    old_letters(range(5))
    old_letters(range(3), to="older")
    going = begins_import(f"anna@{A}", f"old@{B}")
    ended = begins_import(f"dora@{A}", f"older@{B}")
    old_mail_is_here(5)
    old_mail_is_here(3, "dora")
    # Long before what comes next, or it would count as lost with it.
    sql("UPDATE imports.batches SET done_at = done_at - interval '1 hour'")
    give()
    arrives(f"carl@{A}", "letter 2")
    back_up(["platform", "node01"])
    ok("a shared mailbox, a list, a second domain, a catch-all and two imports work")

    given = moment()
    take()
    old_letters(range(5, 8))
    old_mail_is_here(8)
    report = restore_while_strangers_write(("node01", given))
    says(report, [f"anna@{A}", "copied once more"])
    expect("passwords of the imports", passwords(), "2")
    old_mail_is_here(8)
    ok("the mail server went back: nobody got anything back, not even for a second, and old mail is there once")

    give()
    given = moment()
    take()
    call("POST", f"/imports/{ended}/stop")
    expect("passwords of the imports", passwords(), "1")
    everyone = {"address": f"all@{A}", "everyone": True, "internal_only": True}
    call("POST", "/lists", everyone, 202)
    old_letters(range(8, 10))
    old_mail_is_here(10)
    written()
    report = restore_while_strangers_write(("platform", given))
    says(report, [f"desk@{A}", "carl no longer can"], [f"team@{A}", "Taken over"],
         [ONE, "no longer a second name"], [TWO, "a second name of"], [f"all@{A}", "Every mailbox is a member"],
         ["passwords for these imports", f"anna@{A}", f"dora@{A}"], ["The mail log of node01", "knows nothing"])
    gap = f"SELECT count(*) FROM trace.gaps WHERE from_at <= '{given}+00' AND to_at > '{given}+00'"
    expect("gaps in the mail log, one for each server", sql(gap), "2")
    lists = {one["address"]: one for one in call("GET", f"/lists?customer={customer}")}
    expect("the lists", [(lists[f"{n}@{A}"]["everyone"], lists[f"{n}@{A}"]["internal_only"]) for n in ("team", "all")],
           [(False, True), (True, True)])
    expect("passwords of the imports", passwords(), "0")
    until("the customer is told", lambda: mailpit("GET", "/search?query=" + urllib.request.quote(
        f'to:{CHIEF} subject:"needs your help"') + "&limit=1")["messages_count"], 120)
    one = sql(f"SELECT id FROM imports.mailboxes WHERE job_id = '{going}'")
    old_letters(range(10, 12))
    call("PATCH", f"/imports/{going}/mailboxes/{one}", {"password": PASSWORD}, 202)
    old_mail_is_here(12)
    expect("old mail of dora", [s for s in inbox(f"dora@{A}") if s.startswith("old ")], ["old 0", "old 1", "old 2"])
    expect("mail to everybody", send(f"anna@{A}", f"all@{A}", "to all"), True)
    arrives(f"dora@{A}", "to all")
    ok("the platform went back: it learns what was taken away, no deleted password works again, "
       "and nothing comes twice")

    for title, late in (("mail server", "platform"), ("platform", "node01")):
        give()
        given = moment()
        take()
        taken_away = moment()
        moments = {"platform": given, "node01": given, late: taken_away}
        restore_while_strangers_write(*moments.items())
        written()
        expect("what works later", behaves(), RIGHT)
        ok(f"both went back, the {title} further: nobody got anything back")
    one = sql(f"SELECT id FROM imports.mailboxes WHERE job_id = '{going}'")
    call("PATCH", f"/imports/{going}/mailboxes/{one}", {"password": PASSWORD}, 202)
    old_mail_is_here(12)
    ok("after four restores every old letter is there once")


def main():
    print(f"      mail for {A} and {B}", flush=True)
    {"platform": platform_part, "node": node_part, "both": both_part, "faults": faults_part, "again": again_part,
     "moved": moved_part, "groups": groups_part}[PART]()


main()
