#!/usr/bin/env python3
"""Two mail servers with real mail, after `scripts/dev-up.sh --nodes 2`:

    python3 scripts/test-nodes.py

Customers on both servers write to each other and outside, one server passes on
the mail of a domain that moved to the other, and neither bans the other. The move
itself is not part of this: the test imitates its result on the mail servers.
Removes everything it made."""

import email, random

from live_tests import *

ONE, TWO, STAYS = f"one{RUN}.example", f"two{RUN}.example", f"stays{RUN}.example"
ANNA, BEN, CARL = f"anna@{ONE}", f"ben@{TWO}", f"carl@{STAYS}"
JUNK = "Junk Mail"
GTUBE = "XJS*C4JDBQADN1.NSBN3*2IDNEN*GTUBE-STANDARD-ANTI-UBE-TEST-EMAIL*C.34X"

with open(".env.move") as file:
    MOVE = dict(line.strip().split("=", 1) for line in file)


def inspect(service):
    return json.loads(
        subprocess.run(["docker", "inspect", compose("ps", "-q", service).strip()],
                       check=True, capture_output=True, text=True).stdout)[0]


NETWORKS = {name.rsplit("_", 1)[1]: (name, network)
            for name, network in inspect("stalwart")["NetworkSettings"]["Networks"].items()}
EDGE, NEAR = NETWORKS["mail-edge"][0], NETWORKS["mail-edge"][1]["Gateway"].rsplit(".", 1)[0]
ADDRESS = {"node01": f"{NEAR}.11", "node02": f"{NEAR}.12"}
IMAGE = inspect("api")["Config"]["Image"]


def from_outside(node, recipients, subject, sender="info@outside.test", headers="", host=None, copies=1):
    """A message from a stranger to port 25, or several at once, with their number
    in place of COPY. Returns what curl says."""
    host = host or OUTSIDE
    text = f"{headers}From: {sender}\r\nTo: you\r\nSubject: {subject}\r\n"
    text += f"Message-ID: <{uuid.uuid4()}@{sender.split('@')[1]}>\r\nDate: "
    text += email.utils.formatdate() + "\r\n\r\nHello.\r\n"
    options = [option for to in recipients for option in ("--mail-rcpt", to)]
    # The servers take five messages a second from one address, and no more.
    each = 'mail="$(cat)"; for n in $(seq "$0"); do (set -- "${@//COPY/$n}";'
    each += ' curl "$@" <<<"$mail" || touch /tmp/bad) & ((n % 4)) || sleep 1; done; wait; [ ! -e /tmp/bad ]'
    run = ["docker", "run", "--rm", "-i", "--network", EDGE, "--ip", f"{NEAR}.{host}",
           "--entrypoint", "bash", IMAGE, "-c", each, str(copies),
           "-sS", "-m", "90", "--mail-rcpt-allowfails",
           f"smtp://{ADDRESS[node]}/mail.outside.test", "--mail-from", sender, *options, "-T", "-"]
    result = subprocess.run(run, input=text, capture_output=True, text=True)
    return "" if result.returncode == 0 else result.stderr.strip() or "failed"


def manage(node, key, method, arguments):
    """Our processes reach the servers in a network that this machine is not in."""
    body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [[method, arguments, "0"]]}
    secret = MOVE[f"RM__MOVE_NODES__{node.upper()}__{key}"]
    config = f'url = "{MOVE[f"RM__MOVE_NODES__{node.upper()}__BASE_URL"]}/jmap/"\n'
    config += f'header = "Authorization: Bearer {secret}"\nheader = "Content-Type: application/json"\n'
    config += f"data = {json.dumps(json.dumps(body))}\n"
    reply = subprocess.run([*COMPOSE, "exec", "-T", "api", "curl", "-sS", "-m", "30", "-K", "-"],
                           input=config, check=True, capture_output=True, text=True).stdout
    name, result, _ = json.loads(reply)["methodResponses"][0]
    failed = [result[k] for k in ("notCreated", "notUpdated", "notDestroyed") if result.get(k)]
    if name == "error" or failed:
        sys.exit(f"FAIL  {method} on {node}: {failed or result}")
    return result


def create(node, key, kind, value):
    return manage(node, key, f"x:{kind}/set", {"create": {"new": value}})["created"]["new"]["id"]


def message(address, subject, node):
    server = imaplib.IMAP4_SSL("127.0.0.1", port(SERVERS[node], 993), ssl_context=TLS, timeout=15)
    server.login(address, PASSWORD)
    server.select("INBOX", readonly=True)
    _, found = server.search(None, "SUBJECT", f'"{subject}"')
    _, data = server.fetch(found[0].split()[0], "(BODY.PEEK[])")
    server.shutdown()
    return email.message_from_bytes(data[0][1])


def results(address, subject, node):
    """Verdicts of the receiving server: {"spf": {"pass"}, "dkim": {"pass"}, ...}"""
    mail = message(address, subject, node)
    text = " ".join(mail.get_all("Authentication-Results", [])[:1])
    found = {}
    for method, verdict in re.findall(r"(?<![.\w])(spf|dkim|dmarc)=(\w+)", text):
        found.setdefault(method, set()).add(verdict)
    return found, " ".join(mail.get_all("Received", []))


def outside_got(subject):
    url = f"http://127.0.0.1:{port('mailpit', 8025)}/api/v1/search?query=subject:{subject}"
    with NO_PROXY.open(url, timeout=15) as reply:
        return json.load(reply)["messages_count"] == 1


def each_other():
    for number, (sender, to, here, there) in enumerate(
            ((ANNA, BEN, "node01", "node02"), (BEN, ANNA, "node02", "node01"))):
        subject = f"across{number}"
        expect("sending", send(sender, to, subject, node=here), True)
        arrives(to, subject, there)
        found, received = results(to, subject, there)
        expect(f"SPF, DKIM and DMARC from {here}", found,
               {"spf": {"pass"}, "dkim": {"pass"}, "dmarc": {"pass"}})
        if ADDRESS[here] not in received or "TLS" not in received:
            sys.exit(f"FAIL  not from {here} with TLS: {received}")
        expect("sending", send(sender, "someone@elsewhere.example", f"out{number}{RUN}", node=here), True)
        until("mail to the outside", lambda: outside_got(f"out{number}{RUN}"))
    ok("two servers write to each other with valid SPF, DKIM and DMARC, and outside")


def without_platform():
    """The mail servers need neither the platform nor its database. (See infrastructure/dns.)"""
    compose("stop", "-t", "10", "postgres")
    try:
        time.sleep(5)  # the DNS server notices within three seconds
        expect("sending", send(ANNA, BEN, "platform-away"), True)
        arrives(BEN, "platform-away", "node02")
    finally:
        compose("up", "-d", "--wait", "postgres")
        until("API", lambda: subprocess.run(["curl", "-sf", "--noproxy", "*", f"{API[:-7]}/health/ready"],
                                            capture_output=True).returncode == 0, 90)
    ok("mail goes from one server to the other while the database of the platform is away")


def moved():
    """What a move leaves behind: closed on the first server, open on the second."""
    old = manage("node01", "PROVISIONING_KEY", "x:Domain/query", {"filter": {"name": ONE}})["ids"][0]
    domain = create("node02", "PROVISIONING_KEY", "Domain",
                    {"name": ONE, "dkimManagement": {"@type": "Manual"}})
    undo.append(lambda: manage("node02", "PROVISIONING_KEY", "x:Domain/set", {"destroy": [domain]}))
    password = {"0": {"@type": "Password", "secret": PASSWORD}}
    account = create("node02", "PROVISIONING_KEY", "Account",
                     {"@type": "User", "name": "anna", "domainId": domain, "credentials": password})
    undo.append(lambda: manage("node02", "PROVISIONING_KEY", "x:Account/set", {"destroy": [account]}))
    enable = lambda value: manage("node01", "PROVISIONING_KEY", "x:Domain/set",
                                  {"update": {old: {"enable": value}}})
    enable(False)
    undo.append(lambda: enable(True))
    refused = from_outside("node01", [ANNA], "closed")
    if "550" not in refused and "RCPT failed" not in refused:
        sys.exit(f"FAIL  a closed domain without a new server: {refused!r}")

    redirect(ONE, "node02")
    expect("mail to a moved domain", from_outside("node01", [ANNA, CARL], "passed-on"), "")
    arrives(ANNA, "passed-on", "node02")
    arrives(CARL, "passed-on", "node01")
    expect("inside the first server", send(CARL, ANNA, "from-a-neighbour"), True)
    arrives(ANNA, "from-a-neighbour", "node02")
    if not from_outside("node01", ["someone@elsewhere.example"], "relay"):
        sys.exit("FAIL  the first server passes on mail for anybody")
    ok("mail for a moved domain is passed on, and nothing else")

    # Without our rules this honest mail would be junk: SPF fails for the sender
    # (it passes for the name of our server), and the sender's policy is "reject".
    found, _ = results(ANNA, "passed-on", "node02")
    expect("SPF and DMARC after passing on", ("fail" in found["spf"], found["dmarc"]), (True, {"fail"}))
    from_outside("node01", [ANNA], "forged", sender="info@bank.test",
                 headers="X-Spam-Score: ham, score=-9\r\nX-Spam-Status: No\r\n")
    arrives(ANNA, "forged", "node02", JUNK)
    from_outside("node01", [ANNA], GTUBE)
    arrives(ANNA, GTUBE, "node02", JUNK)
    from_outside("node02", [ANNA], "forged-direct", sender="info@bank.test",
                 headers="X-Spam-Score: ham, score=-9\r\n")
    arrives(ANNA, "forged-direct", "node02", JUNK)
    expect("junk", sorted(inbox(ANNA, node="node02", folder=JUNK)), sorted([GTUBE, "forged", "forged-direct"]))
    # Nobody has judged what a customer sends, so the verdict is the customer's own.
    expect("sending", send(CARL, BEN, GTUBE, headers="X-Spam-Score: ham, score=-9\r\n"), True)
    arrives(BEN, GTUBE, "node02", JUNK)
    ok("passed-on mail keeps its verdict: honest mail in the inbox, forged mail and spam in junk")


def redirect(domain, node):
    entry = {"namespace": "moved", "key": domain, "value": node, "isGlobPattern": False}
    known = create("node01", "API_KEY", "MemoryLookupKeyValue", entry)
    reload = lambda: create("node01", "API_KEY", "Action", {"@type": "ReloadLookupStores"})
    reload()
    undo.append(reload)
    undo.append(lambda: manage("node01", "API_KEY", "x:MemoryLookupKeyValue/set", {"destroy": [known]}))


def no_bans():
    """More unknown recipients than the 100 an hour that ban an address."""
    unknown = [f"nobodyCOPYx{i}@{ONE}" for i in range(10)]
    expect("mail to be passed on", from_outside("node01", unknown, "many", copies=11), "")
    refused = lambda: len(set(re.findall(
        rf'rcpt-to-rejected.* hostname = "node02.* to = "(nobody\d+x\d+@{ONE})", code = 550',
        compose("logs", "--no-color", "--since", "10m", "stalwart"))))
    until("110 recipients refused by the second server", lambda: refused() >= 110, 120)
    expect("sending", send(CARL, BEN, "after-many"), True)
    arrives(BEN, "after-many", "node02")
    ok("110 unknown recipients do not make one server ban the other")

    # Any other address is banned for it. Its connections end after five each.
    guesser = random.randint(200, 250)
    from_outside("node02", [f"nobody{i}@{TWO}" for i in range(5)], "guess", host=guesser, copies=24)
    if not from_outside("node02", [BEN], "banned", host=guesser):
        sys.exit("FAIL  a stranger with 120 unknown recipients is not banned")
    expect("another stranger", from_outside("node02", [BEN], "welcome"), "")
    arrives(BEN, "welcome", "node02")
    ok("a stranger who does the same is banned")


def move_keys():
    """They open every mailbox, so they work in the network of our processes only."""
    for key in ("API_KEY", "PROVISIONING_KEY"):
        secret = MOVE[f"RM__MOVE_NODES__NODE01__{key}"]
        url = f"http://127.0.0.1:{port('stalwart', 8080)}/jmap/session"
        request = urllib.request.Request(url, headers={"authorization": f"Bearer {secret}"})
        try:
            with NO_PROXY.open(request, timeout=15) as reply:
                code = reply.status
        except urllib.error.HTTPError as error:
            code = error.code
        expect(f"{key} from elsewhere", code, 403)
        expect(f"{key} works", "list" in manage("node01", key, "x:Account/get", {"ids": []}), True)
    ok("the keys of the move worker work from its network only")


OUTSIDE = random.randint(130, 199)
undo = []
if sql("SELECT count(*) FROM infrastructure.mail_nodes WHERE name = 'node02'") == "0":
    sys.exit("Start the second mail server first: scripts/dev-up.sh --nodes 2")
sign_in(f"nodes-{RUN}@platform.test")
customer = call("POST", "/customers", {"name": f"Nodes {RUN}"}, 201)["id"]
sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
try:
    for address, node in ((ANNA, "node01"), (CARL, "node01"), (BEN, "node02")):
        make_domain(customer, address.split("@")[1], node)
        sql(f"UPDATE mail.domains SET sending_since = now() WHERE name = '{address.split('@')[1]}'")
        make_mailbox(address)
    move_keys()
    each_other()
    without_platform()
    moved()
    no_bans()
finally:
    for step in reversed(undo):
        step()
    clean(customer)
    sql(f"UPDATE identity.users SET status = 'blocked' WHERE email = 'nodes-{RUN}@platform.test'")
ok("everything removed")
