#!/usr/bin/env python3
"""A portal that sells, as small as it can be: the steps of docs/19-selling-portal.md. Only the
standard library of Python. Take it as a beginning for your own.

    export SELLING_API=https://admin.mail.example/api/v1 SELLING_KEY=rm_live_...
    selling-example.py plans
    selling-example.py sell --number K-1001 --name "Acme Ltd" --plan PLAN --administrator anna@acme.example
    selling-example.py change --number K-1001 --plan PLAN --extra 5
    selling-example.py block|unblock|end|show --number K-1001
    selling-example.py sell-reseller --number R-7 --name North --plan PLAN --mailboxes 500 --storage-gb 2048
    selling-example.py compare --list bought.json
    SELLING_SECRET=whsec_... selling-example.py listen --port 8090 --store messages.db

Each can be repeated: after an answer that got lost, run the same again."""

import argparse, hashlib, hmac, http.server, json, os, sqlite3, sys, time, urllib.error, urllib.parse, urllib.request

GB = 1 << 30
PAUSES = (1, 2, 4, 8)


class Refused(Exception):
    """The platform said no. A person has to look at it: the same again would be refused too."""

    def __init__(self, status, error):
        fields = error.get("fields") or {}
        text = "".join(f"\n  {name}: {why}" for name, why in fields.items())
        super().__init__(f"{status} {error.get('code')}: {error.get('message')}{text}")
        self.status, self.code, self.fields = status, error.get("code"), fields


class Platform:
    def __init__(self, url, key):
        self.url, self.key = url.rstrip("/"), key

    def ask(self, method, path, body=None):
        """The whole answer. Asks again after no answer, 429 and 5xx: every request here may be
        repeated. A real portal keeps the request in its database meanwhile, and waits longer."""
        request = urllib.request.Request(self.url + path, method=method, headers={
            "Authorization": f"Bearer {self.key}", "Content-Type": "application/json", "User-Agent": "selling-example"},
            data=None if body is None else json.dumps(body).encode())
        for pause in (*PAUSES, None):
            try:
                with urllib.request.urlopen(request, timeout=30) as answer:
                    text = answer.read()
                    return json.loads(text) if text else {}
            except urllib.error.HTTPError as problem:
                if problem.code != 429 and problem.code < 500 or pause is None:
                    try:
                        error = json.loads(problem.read())["error"]
                    except (ValueError, KeyError, TypeError):
                        error = {"code": "?", "message": "no answer of the platform"}
                    raise Refused(problem.code, error) from None
                wait = problem.headers.get("Retry-After", "")
                pause = min(int(wait), 60) if wait.isdigit() else pause
            except OSError as problem:  # no connection, cut off, or too slow: nobody knows whether it was done
                if pause is None:
                    raise
                print(f"no answer ({type(problem).__name__}), the same again", file=sys.stderr)
            time.sleep(pause)

    def all(self, path):
        """Every page of a list."""
        cursor = None
        while True:
            page = self.ask("GET", path + (f"?cursor={cursor}" if cursor else ""))
            yield from page["data"]
            cursor = page["page"]["next_cursor"]
            if not cursor:
                return

    def find(self, kind, number):
        found = self.ask("GET", f"/{kind}?external_id={urllib.parse.quote(number, safe='')}")["data"]
        if not found:
            sys.exit(f"Nobody has the number {number} there.")
        return found[0]["id"]

    def make(self, which, number, **body):
        """Our ID. Somebody who is there already, perhaps from a request whose answer got lost, is taken."""
        try:
            return self.ask("POST", f"/{which}", {"external_id": number, **body})["data"]["id"]
        except Refused as error:
            if error.code == "CONFLICT" and "external_id" in error.fields:
                return error.fields["external_id"]
            raise

    def invite(self, kind, id, email):
        try:
            self.ask("POST", f"/{kind}/{id}/first-administrator", {"email": email})
        except Refused as error:
            # After the first time it may be that the person has accepted long ago.
            if error.code != "CONFLICT":
                raise
            print(f"no new invitation: {error}", file=sys.stderr)


def plan_of(wanted):
    """Always complete: what is missing would become 0 or no limit."""
    return {"plan": wanted.plan, "extra_mailboxes": wanted.extra,
            "storage_bytes": wanted.storage_gb * GB if wanted.storage_gb else None}


def sell(platform, wanted):
    more = {"reseller": wanted.reseller} if wanted.reseller else {}
    id = platform.make("customers", wanted.number, name=wanted.name, **more)
    platform.ask("PUT", f"/customers/{id}/plan", plan_of(wanted))
    if wanted.administrator:
        platform.invite("customers", id, wanted.administrator)
    return id


def sell_reseller(platform, wanted):
    id = platform.make("resellers", wanted.number, name=wanted.name, kind=wanted.kind)
    platform.ask("PUT", f"/resellers/{id}/total",
                 {"plan": wanted.plan, "mailboxes": wanted.mailboxes, "storage_bytes": wanted.storage_gb * GB})
    if wanted.administrator:
        platform.invite("resellers", id, wanted.administrator)
    return id


def compare(platform, bought):
    """Each night. `bought` is our own list: number -> name, plan, extra_mailboxes, storage_bytes, paid
    and the address of the first administrator. Puts right what differs there, and says it. Never
    closes or blocks somebody we do not know. One question for each customer, as the limit of
    requests is counted by the minute."""
    told, there = [], {}
    includes = {plan["id"]: plan["mailboxes"] for plan in platform.all("/plans")}
    for customer in platform.all("/customers"):
        if customer["external_id"]:
            there[customer["external_id"]] = customer
    for number, wanted in bought.items():
        body = {"plan": wanted["plan"], "extra_mailboxes": wanted.get("extra_mailboxes", 0),
                "storage_bytes": wanted.get("storage_bytes")}
        customer = there.pop(number, None)
        if customer is None:
            id = platform.make("customers", number, name=wanted["name"])
            platform.ask("PUT", f"/customers/{id}/plan", body)
            if wanted.get("administrator"):
                platform.invite("customers", id, wanted["administrator"])
            told.append(f"{number}: was missing, made again")
            customer = {"id": id, "status": "active", "billing_blocked_at": None}
        elif customer["status"] == "closed":
            told.append(f"{number}: is closed there")
            continue
        else:
            path = f"/customers/{customer['id']}/plan"
            try:
                has = platform.ask("GET", path)["data"]
            except Refused as error:
                if error.status != 404:
                    raise
                has = None
            right = has and (has["plan"]["id"], has["mailboxes"], has["storage_bytes"]) == (
                body["plan"], includes.get(body["plan"], 0) + body["extra_mailboxes"], body["storage_bytes"])
            # A share of a reseller is not ours to change.
            if not right and not (has and has["from"] == "reseller"):
                try:
                    platform.ask("PUT", path, body)
                    told.append(f"{number}: had another plan, put right")
                except Refused as error:
                    told.append(f"{number}: {error}")
                # Ending a plan blocks, and the first plan after that opens again.
                customer = platform.ask("GET", f"/customers/{customer['id']}")["data"]
        if bool(customer["billing_blocked_at"]) == wanted["paid"]:
            platform.ask("DELETE" if wanted["paid"] else "PUT", f"/customers/{customer['id']}/billing-block")
            told.append(f"{number}: {'opened again' if wanted['paid'] else 'blocked'}")
        if customer["status"] == "suspended":
            told.append(f"{number}: was stopped there, for another reason than money")
    told += [f"{number}: is there, but not in our list. Somebody has to look" for number in there]
    return told


def is_ours(secret, header, body, now=None):
    """Whether the message is from the platform, and not an old one that somebody recorded."""
    parts = [part.partition("=") for part in header.split(",")]
    sent = next((value for name, _, value in parts if name == "t"), "")
    if not (sent.isascii() and sent.isdigit()) or abs((now or time.time()) - int(sent)) > 300:
        return False
    right = hmac.new(secret.encode(), sent.encode() + b"." + body, hashlib.sha256).hexdigest()
    return any(name == "v1" and hmac.compare_digest(value.encode(), right.encode()) for name, _, value in parts)


class Listener(http.server.BaseHTTPRequestHandler):
    """Stores each message once and answers. The work comes afterwards, in another program: read
    the table, ask the platform how it is now, and mark the row as done."""

    def do_POST(self):
        length = self.headers.get("Content-Length", "")
        if not length.isdigit() or int(length) > 65536:
            return self.say(400)
        body = self.rfile.read(int(length))
        if not is_ours(self.server.secret, self.headers.get("ResellerMail-Signature", ""), body):
            return self.say(400)
        message = json.loads(body)
        with sqlite3.connect(self.server.store, timeout=5) as store:
            # A second time with the same ID changes nothing.
            store.execute("INSERT OR IGNORE INTO messages (id, kind, body) VALUES (?, ?, ?)",
                          (message["id"], message["kind"], body.decode()))
        store.close()
        self.say(204)

    def say(self, status):
        self.send_response(status)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, form, *values):
        print(form % values, file=sys.stderr, flush=True)


def listen(secret, port, store):
    with sqlite3.connect(store) as tables:
        tables.execute("CREATE TABLE IF NOT EXISTS messages "
                       "(id TEXT PRIMARY KEY, kind TEXT, body TEXT, done INTEGER DEFAULT 0)")
    tables.close()
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Listener)
    server.secret, server.store = secret, store
    print(f"listening on 127.0.0.1:{server.server_address[1]}", flush=True)
    server.serve_forever()


def arguments():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    steps = parser.add_subparsers(dest="step", required=True)
    steps.add_parser("plans", help="what there is to sell")
    of = {}
    for name in ("sell", "change", "block", "unblock", "end", "show", "sell-reseller"):
        of[name] = steps.add_parser(name)
        of[name].add_argument("--number", required=True, help="of the customer or reseller in your own system")
    for name in ("sell", "change", "sell-reseller"):
        of[name].add_argument("--plan", required=True)
        of[name].add_argument("--storage-gb", type=int, required=name == "sell-reseller", help="of the whole company")
    for name in ("sell", "change"):
        of[name].add_argument("--extra", type=int, default=0, help="mailboxes besides those of the plan")
    for name in ("sell", "sell-reseller"):
        of[name].add_argument("--name", required=True)
        of[name].add_argument("--administrator", help="address of the first person who may sign in")
    of["sell"].add_argument("--reseller", help="ID, if the customer belongs to one")
    of["sell-reseller"].add_argument("--mailboxes", type=int, required=True)
    of["sell-reseller"].add_argument("--kind", choices=("reseller", "master"), default="reseller")
    steps.add_parser("compare").add_argument("--list", required=True, help="JSON: number -> name, plan, extra_mailboxes, storage_bytes, paid, administrator")
    hook = steps.add_parser("listen")
    hook.add_argument("--port", type=int, default=8090)
    hook.add_argument("--store", default="messages.db")
    return parser.parse_args()


def setting(name):
    return os.environ.get(name) or sys.exit(f"{name} is missing, see --help")


def main():
    wanted = arguments()
    if wanted.step == "listen":
        return listen(setting("SELLING_SECRET"), wanted.port, wanted.store)
    platform = Platform(setting("SELLING_API"), setting("SELLING_KEY"))
    if wanted.step == "plans":
        for plan in platform.all("/plans"):
            print(plan["id"], plan["name"], f"{plan['mailboxes']} mailboxes of {plan['storage_bytes'] / GB:g} GB", sep="\t")
    elif wanted.step == "sell":
        print(sell(platform, wanted))
    elif wanted.step == "sell-reseller":
        print(sell_reseller(platform, wanted))
    elif wanted.step == "compare":
        with open(wanted.list) as file:
            print("\n".join(compare(platform, json.load(file))) or "nothing differs")
    else:
        id = platform.find("customers", wanted.number)
        method, path, body = {
            "change": lambda: ("PUT", "plan", plan_of(wanted)), "block": lambda: ("PUT", "billing-block", None),
            "unblock": lambda: ("DELETE", "billing-block", None), "end": lambda: ("DELETE", "plan", None),
            "show": lambda: ("GET", "plan", None)}[wanted.step]()
        print(json.dumps(platform.ask(method, f"/customers/{id}/{path}", body).get("data"), indent=1))


if __name__ == "__main__":
    try:
        main()
    except Refused as error:
        sys.exit(str(error))
    except OSError as error:
        sys.exit(f"The platform does not answer: {error}. Nobody knows whether it was done. Run the same again.")
