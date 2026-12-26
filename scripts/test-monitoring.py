#!/usr/bin/env python3
"""Real alarms in the running development environment, about 20 minutes:

    python3 scripts/test-monitoring.py

Stops mail servers, Redis and the databases, lets a job hang and the books differ. Each
alarm has to arrive once by email (Mailpit) and once by Telegram (an imitation in this
script) if it is urgent, and once more when it is over. What follows from an outage and a
planned maintenance has to stay quiet. The rules are those of production; only the
Alertmanager collects for seconds instead of minutes.

Starts the monitoring if it does not run. Needs no other user of the environment
meanwhile, and puts everything back at the end."""

import http.server, threading

from live_tests import *

CHAT = "-1000000000001"
TOKEN = f"1000:{RUN}"
MAILPIT = f"http://127.0.0.1:{port('mailpit', 8025)}/api/v1"
TO = f"alarms-{RUN}@platform.test"
telegram, watchdog = [], []


class Outside(http.server.BaseHTTPRequestHandler):
    """Telegram, and the service that waits for the watchdog."""

    def do_POST(self):
        text = self.rfile.read(int(self.headers.get("content-length", 0)))
        if self.path == f"/watchdog-{RUN}":
            watchdog.append(time.time())
            answer = {}
        elif self.path == f"/bot{TOKEN}/sendMessage":
            message = json.loads(text)
            assert str(message["chat_id"]) == CHAT, message
            telegram.append(message["text"])
            answer = {"ok": True, "result": {"message_id": len(telegram), "date": int(time.time()),
                                             "chat": {"id": int(CHAT), "type": "group"}}}
        else:
            return self.send_error(404)
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(answer).encode())

    def log_message(self, *_):
        pass


def get(url):
    with NO_PROXY.open(url, timeout=15) as reply:
        return json.load(reply)


def emails():
    found = get(f"{MAILPIT}/search?limit=500&query={urllib.parse.quote(f'to:{TO}')}")["messages"]
    return [get(f"{MAILPIT}/message/{message['ID']}")["Text"] for message in found]


def told(messages, over):
    """Names of the alarms, once for each message that tells about them."""
    names = []
    for text in messages:
        in_text = set()
        for part in re.split(r"\n\s*\n", text):
            name = re.search(r"Alarm: (\w+)", part)
            if name and part.lstrip().startswith("Over: ") == over:
                in_text.add(name[1])
        names.extend(in_text)
    return names


def firing(also=None):
    alarms = get(f"{PROMETHEUS}/api/v1/alerts")["data"]["alerts"]
    return {a["labels"]["alertname"] for a in alarms if a["state"] in ("firing", also)} - {"Watchdog"}


def arrived(name, urgent, over=False, seconds=240):
    what = f"{name} {'is over' if over else 'arrives'}"
    until(f"{what} by email", lambda: name in told(emails(), over), seconds)
    if urgent:
        until(f"{what} by Telegram", lambda: name in told(telegram, over), 30)
    started.setdefault(name, urgent)


def over(name):
    arrived(name, started[name], over=True, seconds=480)
    ok(f"{name}: arrived, and again when it was over")


def stop(*services):
    stopped.extend(services)
    compose("stop", "-t", "5", *services)


def start():
    """What was stopped runs again. Not `up --wait`, which also waits for the worker
    that hangs."""
    if stopped:
        compose("start", *stopped)
    while stopped:
        service = stopped.pop()
        identifier = compose("ps", "-q", service).strip()
        until(f"{service} runs", lambda: subprocess.run(
            ["docker", "inspect", "-f", "{{.State.Health.Status}}", identifier],
            capture_output=True, text=True).stdout.strip() == "healthy", 90)


def in_folder(command):
    compose("exec", "-T", "usage-worker", "bash", "-c", f"cd /var/lib/resellermail/domains && {command}")


def settings(**more):
    environment = {**os.environ, **more}
    subprocess.run(["scripts/render-monitoring.py"], check=True, env=environment, capture_output=True)
    compose("kill", "-s", "HUP", "alertmanager")


def sign_in_after(outage):
    """The API notices only with its next request that Redis was away, also by another
    test before this one."""
    try:
        sign_in(f"monitoring-{outage}-{RUN}@platform.test")
    except SystemExit:
        sign_in(f"monitoring-{outage}-again-{RUN}@platform.test")


def figures(domain_one, domain_two):
    """Something to count, and the charts and dashboards that show it."""
    for node, name in (("node01", domain_one), ("node02", domain_two)):
        make_domain(customer, name, node)
    sql(f"UPDATE mail.domains SET sending_since = now() WHERE customer_id = '{customer}'")
    anna, ben = f"anna@{domain_one}", f"ben@{domain_two}"
    make_mailbox(anna)
    make_mailbox(ben)
    expect("sending", send(anna, ben, "count me"), True)
    arrives(ben, "count me", node="node02")
    # The other server refuses it, and that is counted here.
    expect("sending to nobody", send(anna, f"nobody@{domain_two}", "refuse me"), True)
    expect("a wrong password", inbox(anna, OTHER), None)
    for counter in ("delivery_delivered", "delivery_rcpt_to_rejected", "auth_failed"):
        query = urllib.parse.quote(f'stalwart_{counter}_total{{node="node01"}}')
        until(f"the counter {counter}", lambda: get(f"{PROMETHEUS}/api/v1/query?query={query}")["data"]["result"], 60)
    ok("the mail servers count delivered and refused messages and failed sign-ins")


def outages(wallet):
    # Two that take long, side by side with the first outage. The usage worker renews its
    # list of domains through a file `domains.new`, and waits at a pipe that nobody reads.
    in_folder("mkfifo domains.new && echo 'changed.invalid node01' >> domains")
    # Its name goes first: the worker would rename the pipe into the list itself.
    undo.append(lambda: in_folder("[ ! -p domains.new ] || { mv domains.new pipe; timeout 9 cat pipe >/dev/null; rm pipe; }"))
    def book(amount):
        sql(f"UPDATE reseller.reseller_wallets SET balance_minor = balance_minor + {amount} WHERE reseller_id = '{wallet}'")
    book(1)
    undo.append(lambda: book(-1))
    # It compares when it starts, and then every hour.
    compose("restart", "billing-worker")

    stop("stalwart")
    arrived("MailServerDown", True)
    arrived("WalletBooksDiffer", True)
    start()
    undo.pop()()
    compose("restart", "billing-worker")
    over("MailServerDown")
    over("WalletBooksDiffer")

    # The mail server cannot work either, but that is no news.
    stop("mail-postgres")
    arrived("MailDatabaseDown", True)
    until("the mail server is down as well", lambda: "MailServerDown" in firing(), 120)
    start()
    over("MailDatabaseDown")
    until("the mail server is back", lambda: "MailServerDown" not in firing(), 120)
    expect("messages about the mail server", told(emails(), False).count("MailServerDown"), 1)
    ok("the outage of its database hides the one of the mail server")

    arrived("JobLate", False, seconds=600)
    undo.pop()()
    over("JobLate")

    if "node02" in NODES:
        sql("UPDATE infrastructure.mail_nodes SET status = 'maintenance' WHERE name = 'node02'")
        undo.append(lambda: sql("UPDATE infrastructure.mail_nodes SET status = 'active' WHERE name = 'node02'"))
        until("the maintenance is known", lambda: get(
            f"{PROMETHEUS}/api/v1/query?query=resellermail_mail_server_watched%7Bnode%3D%22node02%22%7D+%3D%3D+0")["data"]["result"], 90)
        stop("mail-postgres2", "stalwart2")

    stop("redis")
    arrived("RedisDown", True)
    compose("start", "redis")
    over("RedisDown")

    if "node02" in NODES:
        time.sleep(60)
        expect("alarms about a server in maintenance", {"MailServerDown", "MailDatabaseDown"} & firing(), set())
        start()
        undo.pop()()
        ok("a planned maintenance is quiet")

    # The platform cannot even keep its own list now.
    stop("postgres")
    arrived("DatabaseDown", True)
    expect("the database is still down", compose("ps", "-q", "--status", "running", "postgres"), "")
    start()
    over("DatabaseDown")
    time.sleep(90)


def once():
    """Nobody was told anything twice, or something that nobody caused."""
    mails = emails()
    history = call("GET", "/service-alerts?limit=200")
    # "The job erasure of usage-worker has ..."
    late = {a["summary"].split()[2] for a in history if a["name"] == "JobLate" and a["started_at"] >= BEGIN}
    for name, urgent in started.items():
        for messages, way in ((mails, "email"), (telegram, "Telegram")):
            wanted = 1 if urgent or way == "email" else 0
            for ended in (False, True):
                count = told(messages, ended).count(name)
                # The other jobs of that process wait as well and are late a little later,
                # and a second alarm of the same kind is news.
                if not (name == "JobLate" and wanted and 1 <= count <= len(late)):
                    expect(f"{name}, over: {ended}, by {way}", count, wanted)
    others = set(told(mails, False)) | set(told(telegram, False))
    others -= set(started) | before
    # True on many a development machine.
    if "DiskFilling" in others:
        print("note  the disk of this machine is nearly full, and that alarm arrived as well")
        others.remove("DiskFilling")
    expect("alarms that nobody caused", others, set())
    ok("each alarm arrived once by each way, and nothing else")

    for name in started:
        kept = [a for a in history if a["name"] == name and a["started_at"] >= BEGIN]
        expect(f"{name} in the history", bool(kept) and all(a.get("resolved_at") for a in kept), True)
    ok("the history has all of them, also the outage of its own database")
    expect(f"enough calls of the watchdog, {len(watchdog)} in {time.time() - START:.0f} s", len(watchdog) >= (time.time() - START) / 60 - 2, True)
    ok(f"the watchdog called every minute ({len(watchdog)} times)")
    texts = "\n".join(mails + telegram)
    expect("names of customers in alarms", RUN in texts or "@" in texts, False)


def charts():
    answer = call("GET", "/monitoring/figures?range=24h")
    expect("figures", answer["available"], True)
    empty = [f["name"] for f in answer["figures"]
             if not any(value is not None for line in f["lines"] or [] for value in line["values"])]
    expect("figures without values", empty, [])
    ok(f"all {len(answer['figures'])} figures of the portal have values")
    print(subprocess.run(["scripts/check-dashboards.py"], check=True, capture_output=True, text=True).stdout, end="")


if "prometheus" not in compose("ps", "--services", "--status", "running").split():
    subprocess.run(["scripts/dev-up.sh", "--monitoring"], check=True)
NODES = [node for node, service in SERVERS.items()
         if service in compose("ps", "--services", "--status", "running").split()]
PROMETHEUS = f"http://127.0.0.1:{port('prometheus', 9090)}"
START, BEGIN = time.time(), time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
undo, stopped, started = [], [], {}

network = json.loads(subprocess.run(
    ["docker", "inspect", compose("ps", "-q", "alertmanager").strip()], check=True, capture_output=True, text=True,
).stdout)[0]["NetworkSettings"]["Networks"]
gateway = next(value["Gateway"] for name, value in network.items() if name.endswith("_monitoring-edge"))
server = http.server.ThreadingHTTPServer((gateway, 0), Outside)
threading.Thread(target=server.serve_forever, daemon=True).start()
outside = f"http://{gateway}:{server.server_port}"

before = firing("pending")
if before:
    print(f"note  not caused here: {', '.join(sorted(before))}")
settings(ALERT_EMAIL_TO=TO, ALERT_EMAIL_FROM="monitoring@platform.test", ALERT_EMAIL_HOST="mailpit:1025",
         ALERT_EMAIL_TLS="none", ALERT_TELEGRAM_TOKEN=TOKEN, ALERT_TELEGRAM_CHAT=CHAT, ALERT_TELEGRAM_API=outside,
         ALERT_WATCHDOG_URL=f"{outside}/watchdog-{RUN}", ALERT_GROUP_WAIT="10s", ALERT_GROUP_INTERVAL="15s")
customer = reseller = None
try:
    sign_in_after("tests")
    until("the watchdog calls", lambda: watchdog, 90)
    reseller = call("POST", "/resellers", {"kind": "reseller", "name": f"Monitoring {RUN}"}, 201)["id"]
    if len(NODES) == 2:
        customer = call("POST", "/customers", {"name": f"Monitoring {RUN}"}, 201)["id"]
        sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
        figures(f"one{RUN}.example", f"two{RUN}.example")
    outages(reseller)
    # The first sign-in has ended.
    sign_in_after("all")
    once()
    if len(NODES) == 2:
        charts()
finally:
    start()
    while undo:
        undo.pop()()
    settings()
    sign_in_after("end")
    if customer:
        clean(customer)
    if reseller:
        call("POST", f"/resellers/{reseller}/close")
    sql(f"UPDATE identity.users SET status = 'blocked' WHERE email LIKE 'monitoring-%{RUN}@platform.test'")
