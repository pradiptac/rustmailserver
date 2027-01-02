#!/usr/bin/env python3
"""The measurements of scripts/test-load.sh, in the platform that it started."""

import asyncio, base64, http.client, itertools, json, os, queue, random, re, statistics, subprocess, sys, threading, time, urllib.parse

from live_tests import *

SMALL = int(sql("SELECT count(*) FROM customer.customers")) < 1000
PEOPLE = "people.json"
random.seed(7)
failures = []


def load():
    return open("/proc/loadavg").read().split()[0]


def share(values, part):
    values = sorted(values)
    return values[min(len(values) - 1, int(len(values) * part))]


# People ---------------------------------------------------------------------


def people():
    """Real passwords, and two-step sign-in for those who must have it."""
    sign_in("first@load.test")
    sql("""UPDATE identity.users SET password_hash = (SELECT password_hash FROM identity.users
           WHERE email = 'first@load.test') WHERE password_hash = '$load$'""")
    secrets = {}
    masters = sql("""SELECT u.email FROM identity.users u JOIN reseller.resellers r ON r.id = u.reseller_id
                     WHERE u.tenant_kind = 'master' ORDER BY u.id LIMIT 10""").split()
    import live_tests
    for address in [f"admin{n}@load.test" for n in range(1, 11)] + masters:
        live_tests.token = None
        live_tests.token = call("POST", "/auth/login", {"email": address, "password": PASSWORD})["access_token"]
        secrets[address] = call("POST", "/me/mfa/setup", {"email_code": setup_code(address)})["secret"]
        call("POST", "/me/mfa/confirm", {"code": totp(secrets[address])})
        # From one address only so many may sign in.
        compose("exec", "-T", "redis", "redis-cli", "flushall")
    with open(PEOPLE, "w") as file:
        json.dump(secrets, file)
    print(f"{len(secrets)} people have two-step sign-in")


class Client:
    """One connection to the API. Each call comes from an address of its own."""

    def __init__(self):
        self.connection = None

    def request(self, method, path, token=None, body=None, address=None):
        if self.connection is None:
            place = urllib.parse.urlparse(API)
            self.connection = http.client.HTTPConnection(place.hostname, place.port, timeout=30)
        headers = {"x-forwarded-for": address or f"203.0.{random.randrange(256)}.{random.randrange(256)}"}
        if token:
            headers["authorization"] = f"Bearer {token}"
        if body is not None:
            headers["content-type"] = "application/json"
            body = json.dumps(body)
        try:
            self.connection.request(method, "/api/v1" + path, body, headers)
            reply = self.connection.getresponse()
            return reply.status, reply.read()
        except (OSError, http.client.HTTPException) as error:
            self.connection = None
            return 0, str(error).encode()


def at_rate(rate, seconds, calls):
    """Starts `rate` calls a second whether or not the others are done, as people do. The time
    counts from when a call should have started. `calls` gives (name, client -> status)."""
    results, work, begin = [], queue.Queue(), time.monotonic() + 0.2

    def run():
        client = Client()
        while (item := work.get()) is not None:
            due, name, one = item
            time.sleep(max(0, due - time.monotonic()))
            status, text = one(client)
            results.append((name, status, time.monotonic() - due, text if status >= 400 or status == 0 else b""))

    threads = [threading.Thread(target=run) for _ in range(min(128, max(16, int(rate * 2))))]
    for number in range(int(rate * seconds)):
        work.put((begin + number / rate, *next(calls)))
    for _ in threads:
        work.put(None)
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    return results


def table(title, results, target, wanted=200, detail=True):
    """95 of 100 must be faster than `target` seconds."""
    times = [taken for _, _, taken, _ in results]
    wrong = [(name, status, text[:200]) for name, status, _, text in results if status != wanted]
    slow = share(times, 0.95) > target
    print(f"\n{title}: {len(results)} calls, half under {statistics.median(times):.3f} s, 95 % under "
          f"{share(times, 0.95):.3f} s, longest {max(times):.3f} s, {len(wrong)} failed, "
          f"target {target} s {'MISSED' if slow else 'met'}, load average {load()}")
    for name, status, text in wrong[:5]:
        print(f"  {status} {name} {text}")
    if wrong or (slow and not SMALL):
        failures.append(title)
    if not detail:
        return slow
    print("| call | times | half under, s | 95 % under, s | longest, s |\n| --- | ---: | ---: | ---: | ---: |")
    names = {}
    for name, _, taken, _ in results:
        names.setdefault(name, []).append(taken)
    for name, taken in sorted(names.items(), key=lambda item: -share(item[1], 0.95))[:25]:
        print(f"| {name} | {len(taken)} | {statistics.median(taken):.3f} | {share(taken, 0.95):.3f} | {max(taken):.3f} |")
    return slow


class Person:
    def __init__(self, role, email, secret=None):
        self.role, self.email = role, email
        body = {"email": email, "password": PASSWORD}
        client = Client()
        status, text = client.request("POST", "/auth/login", body=body)
        data = json.loads(text)["data"] if status == 200 else sys.exit(f"{email}: {status} {text}")
        if secret:
            # Each code counts once, and "people" may just have used this one. Five wrong ones end
            # the sign-in.
            for _ in range(3):
                status, text = client.request("POST", "/auth/mfa/verify", data["access_token"], {"code": totp(secret)})
                if status != 422:
                    break
                time.sleep(31 - time.time() % 30)
            data = json.loads(text)["data"] if status == 200 else sys.exit(f"{email}: {status} {text}")
        self.token = data["access_token"]

    def get(self, path):
        return lambda client: client.request("GET", path, self.token)

    def first(self, path):
        status, text = Client().request("GET", path, self.token)
        if status != 200:
            sys.exit(f"{self.role} {path}: {status} {text[:300]}")
        return json.loads(text)


class Watch:
    """How many connections PostgreSQL has, every second."""

    def __enter__(self):
        query = "SELECT count(*), count(*) FILTER (WHERE state <> 'idle') FROM pg_stat_activity WHERE backend_type = 'client backend' \\watch 1"
        self.program = subprocess.Popen(
            [*COMPOSE, "exec", "-T", "postgres", "psql", "-U", "postgres", "-XqAtF", ","],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.program.stdin.write(query + "\n")
        self.program.stdin.flush()
        self.seen = []
        threading.Thread(target=self.read, daemon=True).start()
        return self

    def read(self):
        for line in self.program.stdout:
            if "," in line:
                self.seen.append(tuple(map(int, line.split(","))))

    def __exit__(self, *_):
        self.program.kill()
        if self.seen:
            print(f"\nConnections to PostgreSQL: at most {max(a for a, _ in self.seen)}, "
                  f"of these working at one moment: at most {max(b for _, b in self.seen)}")


def memory():
    print("\n| container | memory now | processor |\n| --- | ---: | ---: |")
    ids = compose("ps", "-q").split()
    stats = subprocess.run(["docker", "stats", "--no-stream", "--format", "| {{.Name}} | {{.MemUsage}} | {{.CPUPerc}} |", *ids],
                           capture_output=True, text=True).stdout
    print("\n".join(sorted(stats.strip().split("\n"))))


class Busy:
    """What keeps the processors busy meanwhile. 100 % is one of them."""

    def __enter__(self):
        ids = compose("ps", "-q").split()
        self.program = subprocess.Popen(["docker", "stats", "--format", "{{.Name}} {{.CPUPerc}}", *ids], stdout=subprocess.PIPE, text=True)
        self.before = self.ticks()
        self.found = {}
        threading.Thread(target=self.read, daemon=True).start()
        return self

    def ticks(self):
        numbers = [int(one) for one in open("/proc/stat").readline().split()[1:]]
        return sum(numbers), numbers[3] + numbers[4]

    def read(self):
        for line in self.program.stdout:
            name, _, share = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", line).strip().partition(" ")
            if not share:
                continue
            self.found.setdefault(name, []).append(float(share.strip("%")) if share != "--" else 0)

    def __exit__(self, *_):
        self.program.kill()
        all_of_it, idle = (now - then for now, then in zip(self.ticks(), self.before))
        most = sorted(((statistics.mean(shares), name) for name, shares in self.found.items()), reverse=True)[:4]
        self.text = (f"whole machine {100 - 100 * idle / all_of_it:.0f} % busy, "
              + ", ".join(f"{name} {share:.0f} %" for share, name in most))


def statements(what):
    print(f"\nThe slowest statements while measuring {what}:\n| mean, ms | times | statement |\n| ---: | ---: | --- |")
    print(sql("""SELECT '| ' || round(mean_exec_time) || ' | ' || calls || ' | '
                     || left(regexp_replace(query, '\\s+', ' ', 'g'), 150) || ' |'
                 FROM pg_stat_statements WHERE calls > 0 AND query !~* 'pg_stat|^(COPY|VACUUM)'
                 ORDER BY mean_exec_time DESC LIMIT 12"""))


# The API --------------------------------------------------------------------


def api():
    secrets = json.load(open(PEOPLE))
    found = lambda query: sql(query).split()
    active = """FROM customer.customers c JOIN identity.users u ON u.customer_id = c.id AND u.email LIKE 'user1@%'
                CROSS JOIN LATERAL (SELECT count(*) AS mailboxes FROM mail.mailboxes m WHERE m.customer_id = c.id AND m.status = 'active') n
                WHERE c.status = 'active'"""
    admins = [Person("administrator", address, secret) for address, secret in secrets.items() if address.startswith("admin")]
    masters = [Person("master", address, secret) for address, secret in secrets.items() if not address.startswith("admin")]
    # The first one is the last reseller, who has 50 customers.
    resellers = [Person("reseller", address) for address in found(
        "SELECT email FROM identity.users WHERE tenant_kind = 'reseller' ORDER BY id DESC LIMIT 40")]
    customers = [Person("customer", address) for address in found(f"SELECT u.email {active} ORDER BY c.id LIMIT 60")]
    big = [Person("customer with 500 mailboxes", address) for address in found(f"SELECT u.email {active} ORDER BY n.mailboxes DESC LIMIT 5")]
    one = [Person("customer with 1 mailbox", address) for address in found(f"SELECT u.email {active} AND n.mailboxes = 1 ORDER BY c.id LIMIT 5")]
    sql("SELECT pg_stat_statements_reset()")

    lists = ["/customers", "/mailboxes", "/domains", "/users", "/forwarders", "/aliases", "/subscriptions", "/audit-logs",
             "/usage", "/mailboxes?status=suspended", "/domains?problems=true"]
    of_role = {
        "administrator": lists + ["/resellers", "/abuse-cases", "/invoices", "/payments", "/wallets", "/charges", "/mail-nodes",
                                  "/audit-logs?category=security", "/customers?status=suspended", "/support/customers",
                                  "/usage?by=month&of=resellers"],
        "master": lists + ["/resellers", "/abuse-cases", "/invoices", "/wallets"],
        "reseller": lists + ["/abuse-cases", "/plans", "/prices"],
        "customer": ["/mailboxes", "/domains", "/users", "/forwarders", "/aliases", "/subscriptions", "/audit-logs", "/me",
                     "/me/sessions", "/me/login-history", "/mailboxes?status=suspended"],
    }
    singles = {"/customers": ["/customers/{}", "/customers/{}/usage"], "/mailboxes": ["/mailboxes/{}", "/mailboxes/{}/sending"],
               "/domains": ["/domains/{}", "/domains/{}/dmarc"], "/users": ["/users/{}"], "/invoices": ["/invoices/{}"],
               "/resellers": ["/resellers/{}", "/wallets/{}", "/wallets/{}/entries"], "/subscriptions": ["/subscriptions/{}"],
               "/forwarders": ["/forwarders/{}"], "/abuse-cases": ["/abuse-cases/{}"]}

    def calls(person):
        """What this person can read: lists, their second page, and single items."""
        made = []
        kind = person.role.split(" ")[0]
        for path in of_role[kind]:
            status, text = Client().request("GET", path, person.token)
            if status in (403, 404):
                continue
            made.append((f"{person.role} {path}", person.get(path)))
            if status != 200:
                continue  # counts as failed later
            page = json.loads(text)
            after = (page.get("page") or {}).get("next_cursor")
            if after:
                more = f"{path}{'&' if '?' in path else '?'}cursor={urllib.parse.quote(str(after))}"
                made.append((f"{person.role} {path} next page", person.get(more)))
            rows = page["data"] if isinstance(page.get("data"), list) else []
            for pattern in singles.get(path, []):
                for row in rows[:2]:
                    if row.get("id"):
                        status, text = Client().request("GET", pattern.format(row["id"]), person.token)
                        if status not in (403, 404):
                            made.append((f"{person.role} {pattern}", person.get(pattern.format(row["id"]))))
        return made

    groups = [[calls(person) for person in some] for some in (admins, masters, resellers, customers, big, one)]
    # So many of a hundred calls: administrators are few, customers many.
    weights = (10, 10, 20, 40, 15, 5)

    def mixed():
        while True:
            of = random.choice(random.choices(groups, weights)[0])
            yield random.choice(of)

    # Alone on the machine, each call three times: what is slow by itself.
    alone = []
    for group in groups:
        for name, one_call in group[0]:
            for _ in range(3):
                begin, client = time.monotonic(), Client()
                status, text = one_call(client)
                alone.append((name, status, time.monotonic() - begin, text if status != 200 else b""))
    table("Every call alone", alone, 0.2)
    with Watch():
        table("Lists and single items, 50 a second", at_rate(50, 10 if SMALL else 60, mixed()), 0.2)

        words = ["sunrise", "lotus dental", "priya.sharma", "sharma-10", "kaveri", "traders", "reseller", "node", "office@", "example", "zzz"]

        def searches():
            for n in itertools.count():
                person = random.choice((admins, masters, resellers, customers)[n % 4])
                word = urllib.parse.quote(random.choice(words))
                path = ("/search?q=", "/mailboxes?search=", "/domains?search=", "/users?search=",
                        "/forwarders?search=", "/aliases?search=", "/customers?search=")[n % (6 if person.role == "customer" else 7)]
                yield f"{person.role} {path}", person.get(path + word)

        table("Search, 5 a second", at_rate(5, 5 if SMALL else 30, searches()), 0.5)
        summaries = itertools.cycle([(f"{p.role} /summary", p.get("/summary")) for some in zip(admins, masters, resellers, customers, itertools.cycle(big)) for p in some])
        table("First page of the portals, 5 a second", at_rate(5, 5 if SMALL else 30, summaries), 1)
        addresses = itertools.cycle(found(f"SELECT u.email {active} ORDER BY c.id DESC LIMIT 400"))
        signs = (("sign in", lambda client, a=a: client.request("POST", "/auth/login", body={"email": a, "password": PASSWORD})) for a in addresses)
        table("Sign-in, 10 a second", at_rate(10, 5 if SMALL else 30, signs), 0.5, detail=False)
        # Two weeks: 100,000 lines are the most that a file has.
        from_day = sql("SELECT billing.today() - 13").strip()
        exports = [("export of the usage", admins[n].get(f"/usage/export?by=day&of=customers&from={from_day}")) for n in range(3)]
        table("Export of the usage of two weeks", at_rate(0.2, 15, iter(exports)), 5, detail=False)
        for rate in () if SMALL else (100, 200, 300, 400):
            with Busy() as busy:
                results = at_rate(rate, 15, mixed())
            if table(f"The most it can do: {rate} a second", results, 0.2, detail=False):
                failures.pop()
                print(f"  {busy.text}")
                break
            print(f"  {busy.text}")
    memory()
    statements("the API")


# A suspension while others are busy -----------------------------------------


def suspend():
    """500 mailboxes are made for one customer. Meanwhile another one is blocked."""
    admin = f"load-{RUN}@load.test"
    sign_in(admin)
    customers = []
    for name in ("Importer", "Blocked"):
        customers.append(call("POST", "/customers", {"name": f"{name} {RUN}"}, 201)["id"])
        sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customers[-1]}'")
    busy, other = f"busy{RUN}.example", f"other{RUN}.example"
    make_domain(customers[0], busy)
    make_domain(customers[1], other)
    make_mailbox(f"anna@{other}")
    expect("sign-in before", inbox(f"anna@{other}"), [])
    all_of_them, imports = 40 if SMALL else 500, []
    # The usual limit for a customer without a subscription is 200.
    if not SMALL:
        sql(f"""INSERT INTO billing.subscriptions (id, customer_id, plan_id, "interval", status, period_start, period_end,
                anchor_day, sale_base_minor, sale_extra_mailbox_minor, next_run_at, extra_mailboxes)
            SELECT uuidv7(), '{customers[0]}', id, 'month', 'active', billing.today(), billing.today() + 30,
                extract(day FROM billing.today()), 0, 0, now() + interval '30 days', {all_of_them}
            FROM billing.plans ORDER BY id LIMIT 1""")
    begin = time.monotonic()
    for first in range(0, all_of_them, 200):
        rows = "".join(f"n{n}@{busy},{PASSWORD}\n" for n in range(first, min(first + 200, all_of_them)))
        imports.append(call("POST", "/mailboxes/import", {"csv": f"address,password\n{rows}"}, 202)["id"])
    done = lambda: sum(call("GET", f"/mailboxes/imports/{one}")["done"] for one in imports)
    print(f"\nImport of {all_of_them} mailboxes: accepted after {time.monotonic() - begin:.1f} s, {done()} are on the server")
    start = time.monotonic()
    call("POST", f"/customers/{customers[1]}/suspend", {"reason": "admin"})
    until("the suspension", lambda: inbox(f"anna@{other}") is None, 60)
    taken = time.monotonic() - start
    print(f"The other customer is blocked after {taken:.1f} s, target 10 s, while {done()} of {all_of_them} "
          f"mailboxes are on the server, load average {load()}")
    if taken > 10:
        failures.append("suspension")
    until("the import", lambda: done() == all_of_them, 600)
    taken = time.monotonic() - begin
    print(f"All {all_of_them} mailboxes are on the server after {taken:.0f} s, {all_of_them / taken:.0f} a second, load average {load()}")


# Mail -----------------------------------------------------------------------


class Names(asyncio.DatagramProtocol):
    """The DNS of the foreign senders, and nothing else. An answer takes 20 ms."""

    def connection_made(self, transport):
        self.transport = transport

    def datagram_received(self, data, address):
        asyncio.get_running_loop().call_later(0.02, self.transport.sendto, self.answer(data), address)

    def answer(self, data):
        at, labels = 12, []
        while data[at]:
            labels.append(data[at + 1 : at + 1 + data[at]].decode().lower())
            at += 1 + data[at]
        question, kind = data[12 : at + 5], int.from_bytes(data[at + 1 : at + 3], "big")
        text = None
        if kind == 16 and labels[-1] == "test" and labels[-2].startswith("company"):
            text = {2: f"v=spf1 ip4:{self.gateway} -all"}.get(len(labels), "v=DMARC1; p=none" if labels[0] == "_dmarc" else None)
        flags = 0x8180 if text else 0x8183
        reply = data[:2] + flags.to_bytes(2, "big") + b"\0\x01" + (b"\0\x01" if text else b"\0\0") + b"\0\0\0\0" + question
        if text:
            value = bytes([len(text)]) + text.encode()
            reply += b"\xc0\x0c\0\x10\0\x01\0\0\x01\x2c" + len(value).to_bytes(2, "big") + value
        return reply


async def names():
    # The bridge of the mail server's network is an address of this machine.
    Names.gateway = next(line.split("=")[1].strip() for line in open(".env") if line.startswith("DOCKER_SUBNET=")) + ".2.1"
    await asyncio.get_running_loop().create_datagram_endpoint(Names, (Names.gateway, 5453))


def mail_server():
    container = compose("ps", "-q", "stalwart").strip()
    return subprocess.run(["docker", "inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}", container],
                          capture_output=True, text=True).stdout.split()[0]


class Mailbox:
    """One IMAP connection of a program that waits for mail, as phones do all day."""

    def __init__(self, address):
        self.address, self.expected, self.taken = address, [], []

    async def line(self):
        return (await asyncio.wait_for(self.reader.readline(), 60)).decode(errors="replace")

    async def ask(self, text):
        self.writer.write(f"a {text}\r\n".encode())
        while not (line := await self.line()).startswith("a "):
            if not line:
                raise ConnectionError(f"{self.address}: closed during {text.split()[0]}")
        if not line.startswith("a OK"):
            raise ConnectionError(f"{self.address}: {line.strip()}")

    async def open(self, port):
        self.reader, self.writer = await asyncio.open_connection("127.0.0.1", port, ssl=TLS)
        await self.line()
        begin = time.monotonic()
        await self.ask(f'LOGIN "{self.address}" "{PASSWORD}"')
        self.sign_in = time.monotonic() - begin
        await self.ask("SELECT INBOX")
        self.writer.write(b"i IDLE\r\n")
        while not (await self.line()).startswith("+"):
            pass
        self.waits = asyncio.create_task(self.wait())

    async def wait(self):
        while line := await self.reader.readline():
            if b" EXISTS" in line and self.expected:
                # One line can stand for several messages.
                now = time.monotonic()
                self.taken += [now - at for at in self.expected]
                self.expected = []


class Sender:
    """A foreign mail server with one connection to port 25 at a time."""

    def __init__(self, host):
        self.host, self.left = host, 0

    async def open(self):
        """The server takes ten messages in one connection."""
        self.reader, self.writer = await asyncio.open_connection(self.host, 25)
        self.left = 10
        await self.reply()
        await self.say("EHLO sender.load.test")

    async def close(self):
        self.left = 0
        self.writer.write(b"QUIT\r\n")
        self.writer.close()

    async def reply(self):
        while (line := (await asyncio.wait_for(self.reader.readline(), 60)).decode()) and line[3:4] == "-":
            pass
        return line or "the server closed the connection"

    async def say(self, text):
        self.writer.write(f"{text}\r\n".encode())
        return await self.reply()

    async def send(self, number, to, attachment=0):
        """What the server said if it did not take the message."""
        sender = f"person{number}@company{number % 997}.test"
        if not self.left:
            await self.open()
        self.left -= 1
        for line in (f"MAIL FROM:<{sender}>", f"RCPT TO:<{to}>"):
            if not (reply := await self.say(line)).startswith("250"):
                await self.say("RSET")
                return reply
        await self.say("DATA")
        text = f"From: Person <{sender}>\r\nTo: {to}\r\nSubject: Notes {number}\r\nDate: {email.utils.formatdate()}\r\n"
        text += f"Message-ID: <{uuid.uuid4()}@company{number % 997}.test>\r\nMIME-Version: 1.0\r\n"
        text += 'Content-Type: multipart/mixed; boundary="part"\r\n\r\n--part\r\n' if attachment else ""
        text += "Content-Type: text/plain\r\n\r\n"
        words = random.choices(["meeting", "invoice", "project", "customer", "Monday", "report", "order", "price", "team", "delivery"], k=2500)
        text += "\r\n".join(" ".join(words[at : at + 10]) for at in range(0, len(words), 10))
        if attachment:  # Like a picture: nothing makes it smaller.
            lines = base64.encodebytes(random.randbytes(attachment * 3 // 4)).decode().replace("\n", "\r\n")
            text += "\r\n--part\r\nContent-Type: image/jpeg\r\nContent-Transfer-Encoding: base64\r\n" \
                    f'Content-Disposition: attachment; filename="{number}.jpg"\r\n\r\n{lines}--part--'
        reply = await self.say(text + "\r\n.")
        return None if reply.startswith("250") else reply


async def many(boxes, port, at_once=20):
    """Opens them; returns what went wrong."""
    turn, wrong = asyncio.Semaphore(at_once), []

    async def one(box):
        async with turn:
            try:
                await box.open(port)
            except (OSError, ConnectionError, asyncio.TimeoutError) as error:
                wrong.append(repr(error))

    await asyncio.gather(*(one(box) for box in boxes))
    return wrong


async def flow(host, boxes, rate, seconds):
    """So many messages a second from outside; how long until the waiting programs know."""
    senders = [Sender(host) for _ in range(max(10, rate // 2))]
    free = asyncio.Queue()
    for sender in senders:
        free.put_nowait(sender)
    refused, tasks, begin = [], [], time.monotonic()
    for box in boxes:
        box.taken, box.expected = [], []

    async def one(number, due):
        box = random.choice(boxes)
        sender = await free.get()
        # The time counts from when it should have been sent.
        for other in box.others:
            other.expected.append(due)
        try:
            try:
                reply = await sender.send(number, box.address)
            except (OSError, asyncio.TimeoutError) as error:
                sender.left, reply = 0, repr(error)
            if reply:
                refused.append(reply.strip())
                for other in box.others:
                    if due in other.expected:
                        other.expected.remove(due)
        finally:
            free.put_nowait(sender)

    for number in range(rate * seconds):
        due = begin + number / rate
        await asyncio.sleep(max(0, due - time.monotonic()))
        tasks.append(asyncio.create_task(one(number, due)))
    await asyncio.gather(*tasks)
    accepted = time.monotonic() - begin
    for _ in range(300):
        if not any(box.expected for box in boxes):
            break
        await asyncio.sleep(0.1)
    for sender in senders:
        if sender.left:
            await sender.close()
    taken = [one for box in boxes for one in box.taken]
    lost = sum(len(box.expected) for box in boxes)
    return accepted, taken, lost, refused


def many_mailboxes(domain, number):
    sign_in(f"mail-{RUN}@load.test")
    customer = call("POST", "/customers", {"name": f"Mail {RUN}"}, 201)["id"]
    sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{customer}'")
    make_domain(customer, domain)
    rows = "".join(f"n{n}@{domain},{PASSWORD}\n" for n in range(number))
    made = call("POST", "/mailboxes/import", {"csv": f"address,password\n{rows}"}, 202)["id"]
    until("the mailboxes", lambda: call("GET", f"/mailboxes/imports/{made}")["done"] == number, 300)


def mail():
    domain, number = f"mail{RUN}.example", 40 if SMALL else 200
    many_mailboxes(domain, number)
    imap = port("stalwart", 993)
    host = mail_server()

    async def measure():
        await names()
        boxes = []
        # The mail server allows 16 for each mailbox.
        steps = (100,) if SMALL else (1000, 2000, 3000)
        for wanted in steps:
            new = [Mailbox(f"n{n % number}@{domain}") for n in range(len(boxes), wanted)]
            begin = time.monotonic()
            wrong = await many(new, imap)
            taken = time.monotonic() - begin
            boxes += [box for box in new if hasattr(box, "waits")]
            times = [box.sign_in for box in new if hasattr(box, "sign_in")] or [0]
            print(f"\n{len(boxes)} open IMAP connections: {len(new)} sign-ins in {taken:.0f} s ({len(new) / taken:.0f} a second), "
                  f"95 % under {share(times, 0.95):.2f} s, {len(wrong)} failed {wrong[:2]}, load average {load()}")
            memory()
            if wrong:
                if wanted == steps[0]:
                    failures.append("open IMAP connections")
                break
            if wanted == steps[0]:
                await rates(boxes)
        for box in boxes:
            box.writer.close()

    async def rates(boxes):
        of = {}
        for box in boxes:
            of.setdefault(box.address, []).append(box)
            box.others = of[box.address]
        print("\n| messages a second | taken in after, s | seen half under, s | seen 95 % under, s | not seen | refused | load | busy |\n"
              "| ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |")
        for rate in (20,) if SMALL else (20, 50, 100, 200):
            seconds = 5 if SMALL else 30
            with Busy() as busy:
                accepted, taken, lost, refused = await flow(host, boxes, rate, seconds)
            taken = taken or [999]
            print(f"| {rate} | {accepted:.0f} of {seconds} | {statistics.median(taken):.2f} | {share(taken, 0.95):.2f} | {lost} | "
                  f"{len(refused)} {refused[:1]} | {load()} | {busy.text} |", flush=True)
            slow = accepted > seconds * 1.2 or share(taken, 0.95) > 10
            if rate == 20 and (refused or lost or slow):
                failures.append("20 messages a second")
            if refused or lost or slow:
                break

    asyncio.run(measure())


# A mail server that goes back -------------------------------------------------


def fill():
    """Real mail in 100 mailboxes, as many megabytes as the second argument says."""
    domain, number, size = f"full{RUN}.example", 100, 200_000
    many_mailboxes(domain, number)
    count, host = int(sys.argv[2]) * 1_000_000 // size, mail_server()

    async def send_all():
        await names()
        left, refused = iter(range(count)), []

        async def one():
            sender = Sender(host)
            for message in left:
                if reply := await sender.send(message, f"n{message % number}@{domain}", size):
                    refused.append(reply)
            if sender.left:
                await sender.close()

        await asyncio.gather(*(one() for _ in range(8)))
        return refused

    begin = time.monotonic()
    refused = asyncio.run(send_all())
    until("the mail", lambda: len(inbox(f"n{number - 1}@{domain}")) >= count // number, 300)
    taken = time.monotonic() - begin
    print(f"{count} messages of 0.2 MB in {number} mailboxes: {taken:.0f} s, {count * size / 1e6 / taken:.0f} MB a second, "
          f"{len(refused)} refused {refused[:1]}, load average {load()}")
    json.dump({"address": f"n{number - 1}@{domain}", "messages": count // number}, open("full.json", "w"))
    if refused:
        failures.append("filling")


def filled():
    """What was there before is there again."""
    wanted = json.load(open("full.json"))
    found = inbox(wanted["address"]) or []
    print(f"{wanted['address']} has {len(found)} of {wanted['messages']} messages")
    if len(found) != wanted["messages"]:
        failures.append("mail after the restore")


if __name__ == "__main__":
    {"fill": fill, "filled": filled, "people": people, "api": api, "suspend": suspend, "mail": mail}[sys.argv[1]]()
    if failures:
        sys.exit(f"\nTargets missed or calls failed: {', '.join(failures)}")
