#!/usr/bin/env python3
"""scripts/restore-mailbox.sh with real backups and real mail. scripts/test-restore-mailbox.sh
starts the environment and runs this inside it."""

import datetime, signal, socket
from concurrent.futures import ThreadPoolExecutor
import live_tests as live
from live_tests import *

A, B, C, OUTSIDE = f"a{RUN}.example", f"b{RUN}.example", f"c{RUN}.example", f"o{RUN}.example"
ADMIN = f"restore-{RUN}@platform.test"
REASON = f"Deleted by mistake, ticket {RUN}"
PROJECT = re.search(r"^COMPOSE_PROJECT_NAME=(.*)$", open(".env").read(), re.M)[1]
COPY = f"{PROJECT}-mailbox-copy"
MAILPIT = f"http://127.0.0.1:{port('mailpit', 8025)}/api/v1"
MANY, LARGE, LARGE_SIZE = int(os.environ.get("MANY", 3000)), 12, 10 * MIB


def docker(*args):
    return subprocess.run(["docker", *args], capture_output=True, text=True).stdout.strip()


def parts():
    """What exists of the copy."""
    label = f"label=com.docker.compose.project={COPY}"
    return [name for kind in (("ps", "-a"), ("volume", "ls"), ("network", "ls"))
            for name in docker(*kind, "-q", "--filter", label).split()]


def mail_db(text):
    psql = ["psql", "-U", "postgres", "-v", "ON_ERROR_STOP=1", "-tAc"]
    return compose("exec", "-T", "mail-postgres", *psql, text).strip()


def moment():
    """A time between two changes that is in the backup storage."""
    time.sleep(2)
    now = datetime.datetime.now(datetime.UTC)
    time.sleep(2)
    # Something has to be written after it, or the log says nothing about it.
    append(f"other@{B}", "clock")
    last = mail_db("SELECT pg_walfile_name(pg_switch_wal())")
    until("log in the storage",
          lambda: mail_db("SELECT last_archived_wal FROM pg_stat_archiver") >= last, 120)
    return now.strftime("%F %T")


def command(address, *more, by=ADMIN, reason=REASON):
    return ["scripts/restore-mailbox.sh", address, *more, "--reason", reason, "--by", by, "--yes"]


said = []


def restore(address, *more, good=True, **who):
    began = time.time()
    done = subprocess.run(command(address, *more, **who), stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True)
    said.append(done.stdout)
    if (done.returncode == 0) != good:
        sys.exit(f"FAIL  the restore of {address} ended with {done.returncode}:\n{done.stdout[-6000:]}")
    print(f"      {time.time() - began:4.0f} s  {address} {' '.join(more)}", flush=True)
    for line in done.stdout.splitlines():
        if "Copied in" in line or "Added in" in line:
            print(f"              {line.strip()}", flush=True)
    expect("what is left of the copy", parts(), [])
    return done.stdout


def refused(address, *more, words, copied=False, **who):
    text = restore(address, *more, good=False, **who)
    expect(f"'{words}' in {text}", words in text, True)
    expect(f"a copy for {address}", "==> Copying" in text, copied)


class Imap(imaplib.IMAP4_SSL):
    def __init__(self, address):
        super().__init__("127.0.0.1", port("stalwart", 993), ssl_context=TLS, timeout=120)
        self.login(address, PASSWORD)

    def __exit__(self, *_):
        self.shutdown()


OLD = 1_700_000_000


def append(address, subject, folder="INBOX", flags="", size=0, imap=None):
    """A message that came in long ago."""
    text = f"From: x@{OUTSIDE}\r\nTo: {address}\r\nSubject: {subject}\r\nMessage-ID: <{uuid.uuid4()}@x>\r\n\r\n"
    text += "secret content\r\n" + ("y" * 70 + "\r\n") * (size // 72)
    with imap or Imap(address) as server:
        if folder != "INBOX":
            server.create(f'"{folder}"')
        code, answer = server.append(f'"{folder}"', flags, imaplib.Time2Internaldate(OLD), text.encode())
        expect(f"message {subject}: {answer}", code, "OK")


def fill(address, prefix, count, size=0):
    """Several connections at the same time. The server hangs up after 2000 commands in a minute."""
    began = time.time()

    def work(numbers):
        with Imap(address) as server:
            for number in numbers:
                time.sleep(max(0, began + number / 25 - time.time()))
                text = (f"From: x@{OUTSIDE}\r\nSubject: {prefix} {number}\r\n\r\nsecret content {uuid.uuid4()}\r\n"
                        + ("y" * 70 + "\r\n") * (size // 72))
                code, answer = server.append("INBOX", "", imaplib.Time2Internaldate(OLD), text.encode())
                expect(f"message {number}: {answer}", code, "OK")
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(work, [range(n, count, 4) for n in range(4)]))
    expect(f"messages of {address}", len(everything(address)), count)


def everything(address):
    """Folder, subject, flags and date of every message."""
    found = []
    with Imap(address) as server:
        for line in server.list()[1]:
            folder = re.search(r'"/" "?(.*?)"?$', line.decode())[1]
            if server.select(f'"{folder}"', readonly=True)[0] != "OK":
                continue
            _, items = server.fetch("1:*", "(FLAGS INTERNALDATE BODY.PEEK[HEADER.FIELDS (SUBJECT)])")
            for item in items:
                if isinstance(item, tuple):
                    # The server adds the second one itself.
                    flags = {flag.decode() for flag in imaplib.ParseFlags(item[0])} - {"\\Recent", "$hasnoattachment"}
                    date = int(time.mktime(imaplib.Internaldate2tuple(item[0])))
                    subject = item[1].decode().split(":", 1)[1].strip()
                    found.append((folder, subject, " ".join(sorted(flags)), date))
    return sorted(found)


def change(address, subject, how, folder="INBOX"):
    """`how` gets the connection and the numbers of the messages."""
    with Imap(address) as server:
        server.select(f'"{folder}"')
        _, found = server.search(None, "SUBJECT", f'"{subject}"')
        numbers = [int(number) for number in found[0].split()]
        # At once, because the server limits commands and their length.
        expect("numbers in a row", numbers, list(range(numbers[0], numbers[-1] + 1)))
        how(server, f"{numbers[0]}:{numbers[-1]}")
        server.expunge()


def delete(address, subject, folder="INBOX"):
    change(address, subject, lambda s, n: s.store(n, "+FLAGS", "\\Deleted"), folder)


def move(address, subject, to):
    def how(server, numbers):
        server.create(f'"{to}"')
        expect("move", server._simple_command("MOVE", numbers, f'"{to}"')[0], "OK")
    # imaplib does not know the command in this state.
    imaplib.Commands.setdefault("MOVE", ("SELECTED",))
    change(address, subject, how)


def restored(address):
    return [(f, s, flags) for f, s, flags, _ in everything(address) if f.lower().startswith("restored")]


def audit(customer, action):
    return json.loads(sql(f"""SELECT coalesce(json_agg(detail ORDER BY id), '[]') FROM audit.audit_logs
        WHERE customer_id = '{customer}' AND action = 'mailbox.mail_restore{action}'"""))


def mailpit(method, path, body=None):
    data = json.dumps(body).encode() if body is not None else None
    with NO_PROXY.open(urllib.request.Request(MAILPIT + path, data, method=method), timeout=15) as reply:
        return json.loads(reply.read())


def left(subject):
    return mailpit("GET", f"/search?query={urllib.parse.quote(chr(34) + subject + chr(34))}&limit=1")["messages_count"]


def queue_of_the_server():
    # Looking is limited to a number of times.
    time.sleep(3)
    node = sql("SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01'")
    return node, call("GET", f"/mail-nodes/{node}/queue?address={A}")["messages"]


def keys_of_the_moves():
    """From the network of the workers, because the key works only there."""
    key = re.search(r"^RM__MOVE_NODES__NODE01__API_KEY=(.*)$", open(".env.move").read(), re.M)[1]
    def ask(path, body=None):
        command = ["docker", "run", "--rm", "-i", "--network", f"{PROJECT}_mail-admin", "--entrypoint", "curl",
                   "resellermail/stalwart:1.3.2-agpl", "-sS", "-H", "content-type: application/json",
                   *(["-d", json.dumps(body)] if body else []), "-K", "-", f"http://stalwart:8080/jmap/{path}"]
        done = subprocess.run(command, input=f'header = "authorization: Bearer {key}"', check=True,
                              capture_output=True, text=True)
        return json.loads(done.stdout)
    own = next(iter(ask("session")["accounts"]))
    using = ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"]
    found = ask("", {"using": using, "methodCalls": [["x:ApiKey/get", {"accountId": own, "ids": None}, "0"]]})
    return sorted(key["description"] for key in found["methodResponses"][0][1]["list"])


# --- cases ---------------------------------------------------------------

def look_at_the_copy(running):
    """While the script works: the copy cannot reach anything, and has the old queue."""
    name = f"{COPY}-mail-1"
    until("the copy", lambda: docker("inspect", "-f", "{{.State.Health.Status}}", name) == "healthy"
          or running.poll() is not None, 300)
    # The script waits, so that the copy stays.
    os.killpg(running.pid, signal.SIGSTOP)
    one = json.loads(docker("inspect", name) or "[{}]")[0]
    networks = one["NetworkSettings"]["Networks"]
    expect("networks of the copy", sorted(networks), [f"{COPY}_copy", f"{COPY}_database"])
    for network in networks:
        expect(f"{network} is internal", docker("network", "inspect", "-f", "{{.Internal}}", network), "true")
    expect("ports of the copy", [p for p in one["NetworkSettings"]["Ports"].values() if p], [])
    writable = [m["Destination"] for m in one["Mounts"] if m["RW"]]
    expect("volumes that the copy writes", writable, [])
    settings = dict(pair.split("=", 1) for pair in one["Config"]["Env"] if "=" in pair)
    login = settings["STALWART_RECOVERY_ADMIN"]
    ask = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
           "methodCalls": [["x:QueuedMessage/get", {"ids": None}, "0"]]}
    inside = lambda *args, name=name: subprocess.run(
        ["docker", "exec", name, "curl", "-s", "-m", "3", *args], capture_output=True, text=True)
    answer = inside("-u", login, "-H", "content-type: application/json", "-d", json.dumps(ask), "http://127.0.0.1:8080/jmap/")
    waiting = json.loads(answer.stdout)["methodResponses"][0][1]["list"]
    waiting = [m for m in waiting if A in json.dumps(m)]
    expect("old mail in the queue of the copy", len(waiting), 1)
    addresses = lambda service: [network["IPAddress"] for network in json.loads(
        docker("inspect", f"{PROJECT}-{service}-1"))[0]["NetworkSettings"]["Networks"].values()]
    goals = [f"{ip}:{number}" for service, number in (
        ("mailpit", 1025), ("stalwart", 8080), ("stalwart", 25), ("postgres", 5432),
        ("monitoring-worker", 9100), ("api", 8000)) for ip in addresses(service)]
    # A port of this machine, as the real mail server has them, on each of its addresses.
    listener = socket.create_server(("0.0.0.0", 0))
    number = listener.getsockname()[1]
    subnet = re.search(r"^DOCKER_SUBNET=(.*)$", open(".env").read(), re.M)[1]
    machine = [f"{ip}:{number}" for ip in subprocess.check_output(["hostname", "-I"], text=True).split() if "." in ip]
    machine += [f"{subnet}.6.{last}:{number}" for last in (1, 129)]
    def connected(name, goals):
        """Those that anything answers at."""
        each = [word for goal in goals for word in ("-o", "/dev/null", f"http://{goal}")]
        lines = inside("-Z", "-w", "%{url} %{time_connect}\\n", *each, name=name).stdout.splitlines()
        expect("answers of curl", len(lines), len(goals))
        return [line.split()[0] for line in lines if float(line.split()[1]) > 0]
    expect("what the copy reaches", connected(name, [
        *goals, *machine, "1.1.1.1", "github.com", "mailpit:1025", "stalwart:8080"]), [])
    # The real server reaches the same, so the question is right.
    expect("what the real server reaches", len(connected(f"{PROJECT}-stalwart-1", [
        f"{subnet}.2.25:1025", "mailpit:1025", f"{subnet}.2.1:{number}"])), 3)
    listener.close()
    expect("the copy itself", inside("http://127.0.0.1:8080/healthz/live").returncode, 0)
    listening = docker("exec", name, "sh", "-c", "cat /proc/net/tcp*").splitlines()
    ports = {int(line.split()[1].split(":")[1], 16) for line in listening if line.split()[3:4] == ["0A"]}
    # Docker's own resolver has a random one on 127.0.0.11.
    expect("mail ports of the copy", ports & {25, 465, 587, 143, 993, 110, 995, 4190, 443}, set())
    database = json.loads(docker("inspect", f"{COPY}-database-1"))[0]
    expect("networks of its database", list(database["NetworkSettings"]["Networks"]), [f"{COPY}_database"])
    show = ["exec", f"{COPY}-database-1", "psql", "-U", "postgres", "-tAc", "SHOW archive_mode"]
    expect("archiving of the copy", docker(*show), "off")
    os.killpg(running.pid, signal.SIGCONT)


def in_background(address, *more):
    return subprocess.Popen(command(address, *more), stdout=open("cut.log", "w"), stderr=subprocess.STDOUT,
                            start_new_session=True)


def main():
    secret = sign_in(ADMIN)
    customers = []
    for name, domain in (("A", A), ("B", B)):
        customer = call("POST", "/customers", {"name": f"{name} {RUN}"}, 201)["id"]
        sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
        customers.append(customer)
        make_domain(customer, domain)
    a, b = customers
    c = make_domain(a, C)
    sql("UPDATE mail.domains SET sending_since = now()")
    anna, carl, many, large, small = (f"{name}@{A}" for name in ("anna", "carl", "many", "large", "small"))
    info, other = f"info@{C}", f"other@{B}"
    ids = {address: make_mailbox(address) for address in (anna, carl, many, large, small, info, other)}

    # A shared mailbox: its members open it with their own passwords.
    desk, member, former = f"desk@{A}", f"member@{A}", f"left@{A}"
    shared = f"Shared Folders/{desk}"
    ids[member], ids[former] = make_mailbox(member), make_mailbox(former)
    ids[desk] = make_mailbox(desk, kind="shared", password=None, members=[ids[member], ids[former]])

    # What the backup will know.
    append(member, "contract", f"{shared}/INBOX", "\\Flagged")
    append(member, "remains", f"{shared}/INBOX")
    for subject in ("keep", "read later", "move later", "gone"):
        append(anna, subject)
    append(anna, "gone work", "Work/2025", "\\Seen \\Flagged")
    append(anna, "gone old folder", "Old")
    append(anna, "only first")
    append(carl, "letter", flags="\\Answered")
    append(info, "private of A")
    append(other, "of the other customer")
    for number in range(3):
        append(small, f"big {number}", size=5 * MIB)
    began = time.time()
    fill(many, "many", MANY)
    fill(large, "large", LARGE, LARGE_SIZE)
    print(f"      {time.time() - began:4.0f} s  {MANY} messages and {LARGE} with {LARGE_SIZE // MIB} MiB stored", flush=True)
    # One waits because the other side is busy.
    mailpit("PUT", "/chaos", {"Recipient": {"ErrorCode": 451, "Probability": 100}})
    expect("sending", send(anna, f"x@{OUTSIDE}", f"waits {RUN}"), True)
    until("mail in the queue", lambda: queue_of_the_server()[1], 60)
    first = moment()

    delete(anna, "only first")
    append(anna, "only second")
    second = moment()

    # What people do afterwards.
    change(anna, "read later", lambda s, n: s.store(n, "+FLAGS", "\\Seen"))
    move(anna, "move later", "Moved")
    for subject, folder in (("gone", "INBOX"), ("gone work", "Work/2025"), ("only second", "INBOX")):
        delete(anna, subject, folder)
    with Imap(anna) as server:
        server.select('"Old"')
        server.store("1:*", "+FLAGS", "\\Deleted")
        server.expunge()
        server.close()
        expect("folder deleted", server.delete('"Old"')[0], "OK")
    append(anna, "new")
    delete(member, "contract", f"{shared}/INBOX")
    # Whoever left keeps out, whatever comes back.
    call("PUT", f"/mailboxes/{ids[desk]}/members", {"members": [ids[member]]})
    settled(ids[desk])
    for address, subject in ((many, "many"), (large, "large"), (small, "big")):
        delete(address, subject)
        expect(f"messages of {address}", everything(address), [])
    node, waiting = queue_of_the_server()
    for message in waiting:
        call("DELETE", f"/mail-nodes/{node}/queue/{message['id']}", status=204)
    mailpit("PUT", "/chaos", {"Recipient": {"ErrorCode": 451, "Probability": 0}})
    until("empty queue", lambda: not queue_of_the_server()[1], 60)
    until("usage", lambda: sql("UPDATE mail.mailboxes SET next_run_at = now() WHERE status = 'active'") and
          (call("GET", f"/mailboxes/{ids[small]}")["used_bytes"] or 0) < MIB, 60)
    call("PATCH", f"/mailboxes/{ids[small]}", {"quota_bytes": 10 * MIB})
    settled(ids[small])
    for address in (carl, info):
        call("DELETE", f"/mailboxes/{ids[address]}?permanent=true", status=202)
    until("destroyed mailboxes", lambda: names_rested(a) and sql(
        f"SELECT count(*) FROM mail.mailboxes WHERE status = 'deleted' AND customer_id = '{a}'") == "2", 90)
    call("DELETE", f"/domains/{c}", status=204)
    until("destroyed domain", lambda: sql(f"SELECT status FROM mail.domains WHERE id = '{c}'") == "deleted", 60)
    make_domain(b, C)
    make_mailbox(info)
    make_mailbox(carl)
    with Imap(carl) as server:
        server.create("RESTORED")
    ok("two moments in the backup storage, and changes after them")

    # Refusals, each without a copy.
    to = ("--to", first)
    refused(anna, *to, by=f"nobody@{A}", words="no active administrator")
    refused(anna, *to, reason="why", words="10 to 500")
    refused(f"nobody@{A}", *to, words="no mailbox")
    refused(info, *to, words="did not have this mailbox")
    refused(anna, "--to", "2020-01-01 00:00:00", words="did not have this mailbox")
    act(ids[anna], "suspend", {"reason": "admin"})
    refused(anna, *to, words="does not work now")
    act(ids[anna], "restore")
    expect("entries", audit(a, "_started") + audit(b, "_started"), [])
    ok("a wrong administrator, reason, mailbox or customer is refused before anything is copied")

    before = everything(anna)
    timeline = mail_db("SELECT timeline_id FROM pg_control_checkpoint()")
    running = in_background(anna, *to)
    look_at_the_copy(running)
    expect(f"the script: {open('cut.log').read()}", running.wait(600), 0)
    said.append(open("cut.log").read())
    ok("the copy has the old queue and no way out: no network, name, port or volume of the platform")
    after = everything(anna)
    # "keep" and the others stay as they are, wherever they are.
    expect("what was there", [m for m in after if not m[0].startswith("Restored")], before)
    expect("what came back", sorted(set(after) - set(before)), [
        ("Restored/Inbox", "gone", "", OLD),
        ("Restored/Inbox", "only first", "", OLD),
        ("Restored/Old", "gone old folder", "", OLD),
        ("Restored/Work/2025", "gone work", "\\Flagged \\Seen", OLD)])
    ok("only what is nowhere any more came back, with folder, date and flags")

    text = restore(anna, "--to", second)
    expect("messages of the second moment", [s for _, s, _ in restored(anna)].count("only second"), 1)
    expect("one message", "1 messages are back" in text, True)
    now = everything(anna)
    text = restore(anna, "--newest")
    expect("nothing", "Nothing was missing" in text, True)
    expect("the mailbox", everything(anna), now)
    ok("another moment brings its own mail, and another run adds nothing")

    entries = audit(a, "d")
    expect("messages in the audit trail", [e["messages"] for e in entries], [4, 1, 0])
    expect("reasons", {e["reason"] for e in entries}, {REASON})
    expect("started", len(audit(a, "_started")), 3)

    restore(carl, *to)
    expect("a destroyed mailbox", restored(carl), [("RESTORED/Inbox", "letter", "\\Answered")])
    refused(small, *to, words="too little room", copied=True)
    expect("a full mailbox", everything(small), [])
    expect("entry of the failure", audit(a, "_failed")[-1]["messages"], 0)
    call("PATCH", f"/mailboxes/{ids[small]}", {"quota_bytes": 30 * MIB})
    settled(ids[small])
    restore(small, *to)
    expect("a mailbox with room", len(restored(small)), 3)
    ok("a destroyed mailbox gets its mail back, and one that is too small stays as it is")

    restore(desk, *to)
    expect("a shared mailbox", [m[:3] for m in everything(member)], [
        (f"{shared}/INBOX", "remains", ""), (f"{shared}/Restored/Inbox", "contract", "\\Flagged")])
    expect("who opens it", [reads(address, ids[desk]) for address in (member, former)], [(True, True), (False, False)])
    expect("signing in as the shared mailbox", inbox(desk), None)
    text = restore(desk, *to)
    expect("nothing", "Nothing was missing" in text, True)
    ok("a shared mailbox gets its mail back, for its members of today only")

    # Everything is killed, as if the machine had stopped.
    amount = lambda: len(inbox(many, folder="Restored/Inbox") or [])

    def amount_now():
        try:
            return amount()
        except (OSError, imaplib.IMAP4.error, AttributeError):
            return 0
    running = in_background(many, *to)
    until("some messages", lambda: amount_now() > 0 or running.poll() is not None, 600)
    os.killpg(running.pid, signal.SIGKILL)
    for name in docker("ps", "-q", "--filter", f"label=com.docker.compose.project={COPY}").split():
        docker("kill", name)
    killed = amount()
    expect("a copy that was left behind", bool(parts()), True)
    expect(f"killed in the middle ({killed})", 0 < killed < MANY, True)
    # Ended by a person.
    running = in_background(many, *to)
    until("more messages", lambda: amount_now() > killed or running.poll() is not None, 600)
    os.killpg(running.pid, signal.SIGINT)
    expect("the script", running.wait(120), 130)
    expect("what is left of the copy", parts(), [])
    ended = amount()
    print(f"              {killed} messages at the kill, {ended} at Ctrl-C", flush=True)
    expect("ended in the middle", killed < ended < MANY, True)
    expect("entry of the end", audit(a, "_failed")[-1]["messages"], ended - killed)
    said.append(open("cut.log").read())
    restore(many, *to)
    expect("every message once", sorted(s for _, s, _ in restored(many)), sorted(f"many {n}" for n in range(MANY)))
    expect("entry of the rest", audit(a, "d")[-1]["messages"], MANY - ended)
    ok("after a kill and after Ctrl-C another run adds the rest, and nothing twice")

    restore(large, *to)
    expect("large messages", len(restored(large)), LARGE)

    for text in ("gone work", "only first", "secret content", "many 1", "letter"):
        logs = [t for t in said if text in t.replace(f"many@{A}", "")]
        expect(f"'{text}' on the screen", logs, [])
        entries = sql(f"SELECT count(*) FROM audit.audit_logs WHERE detail::text LIKE '%{text}%'")
        expect(f"'{text}' in the audit trail", entries, "0")
    expect("old mail that left", left(f"waits {RUN}"), 0)
    expect("history of the real database", mail_db("SELECT timeline_id FROM pg_control_checkpoint()"), timeline)
    expect("servers that were restored", sql("SELECT infrastructure.recovery_needed()"), "{}")
    files = compose("exec", "-T", "backup-node01", "bash", "-c",
                    ". storage.sh; pgbackrest repo-ls --recurse archive/node01").splitlines()
    expect("the log in the storage", any("/0000000100000000/" in name for name in files), True)
    expect("new histories in the storage", [name for name in files if re.search(r"/0000000[2-9]", name)], [])
    compose("exec", "-T", "backup-node01", "backup.sh", "report")
    expect("keys that are left", keys_of_the_moves(), ["ResellerMail moves"])
    expect("mail of the other customer", [m[1] for m in everything(other) if m[1] != "clock"], ["of the other customer"])
    ok("no old mail left, the real database and its backups go on, and no subject was shown")


main()
print("\nBringing back lost mail works.")
