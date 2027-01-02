"""What the live tests share: the API of the running development environment,
its database, and real SMTP and IMAP."""

import base64, email.utils, hashlib, hmac, imaplib, json, os, re, smtplib, ssl, struct
import subprocess, sys, time, urllib.error, urllib.request, uuid

os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
COMPOSE = ["docker", "compose"]
PASSWORD, OTHER = "orbit-lantern-violet-42", "harbor-copper-meadow-19"
RUN = uuid.uuid4().hex[:8]
MIB = 1024 * 1024


def compose(*args):
    return subprocess.run([*COMPOSE, *args], check=True, capture_output=True, text=True).stdout


def port(service, inside):
    return int(compose("port", service, str(inside)).strip().rsplit(":", 1)[1])


API = f"http://127.0.0.1:{port('api', 8000)}/api/v1"
# The second one exists after `dev-up.sh --nodes 2`.
SERVERS = {"node01": "stalwart", "node02": "stalwart2"}
# The certificate of the development environment names another host.
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def sql(text):
    psql = ["psql", "-U", "postgres", "-d", "resellermail_platform", "-v", "ON_ERROR_STOP=1", "-tAc"]
    return compose("exec", "-T", "postgres", *psql, text).strip()


def confirm_all():
    """As if everybody who is signed in had just entered the own password again. The tests of
    the API ask for it; these are about something else."""
    sql("UPDATE identity.user_sessions SET confirmed_at = now() WHERE revoked_at IS NULL")


def ok(text):
    print(f"ok    {text}", flush=True)


def until(what, check, seconds=40, otherwise=None):
    end = time.time() + seconds
    while time.time() < end:
        if value := check():
            return value
        time.sleep(0.25)
    print(f"FAIL  no result in {seconds} s: {what}")
    sys.exit(otherwise() if otherwise else 1)


def expect(what, value, wanted):
    if value != wanted:
        sys.exit(f"FAIL  {what}: {value!r} instead of {wanted!r}")


token = None


def call(method, path, body=None, status=200, key=None):
    headers = {"content-type": "application/json"} if body is not None else {}
    if key:
        headers["idempotency-key"] = key
    if token:
        headers["authorization"] = f"Bearer {token}"
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(API + path, data, headers, method=method)
    try:
        with NO_PROXY.open(request, timeout=35) as reply:
            code, text = reply.status, reply.read()
    except urllib.error.HTTPError as error:
        code, text = error.code, error.read()
    if code == 403 != status and b'"CONFIRMATION_NEEDED"' in text:
        confirm_all()
        return call(method, path, body, status, key)
    expect(f"{method} {path} {text[:300]}", code, status)
    return json.loads(text).get("data") if text else None


def totp(secret):
    key = base64.b32decode(secret.replace(" ", ""))
    digest = hmac.new(key, struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
    number = struct.unpack(">I", digest[digest[19] & 15 :][:4])[0] & 0x7FFFFFFF
    return f"{number % 1_000_000:06}"


def setup_code(email):
    """For the first setup of two-step sign-in, without waiting for its email."""
    return compose("exec", "-T", "api", "resellermail-api", "mfa-setup-code", email).split()[-1]


def sign_in(email):
    """Gives the secret of the second factor."""
    global token
    output = compose("exec", "-T", "api", "resellermail-api", "create-admin", email)
    link = re.search(r"#token=(\S+)", output)[1]
    call("POST", "/auth/invitation/accept", {"token": link, "password": PASSWORD}, 204)
    token = call("POST", "/auth/login", {"email": email, "password": PASSWORD})["access_token"]
    secret = call("POST", "/me/mfa/setup", {"email_code": setup_code(email)})["secret"]
    token = call("POST", "/me/mfa/confirm", {"code": totp(secret)})["sign_in"]["access_token"]
    return secret


def owner_page(**opened_with):
    """The page "Security of my mailbox", opened with `address` or the `token` of a link,
    and `password`. Gives a function that sends its requests."""
    cookie = None

    def page(path, body):
        nonlocal cookie
        headers = {"content-type": "application/json", **({"cookie": cookie} if cookie else {})}
        request = urllib.request.Request(f"{API}/mailbox-security{path}", json.dumps(body).encode(), headers, method="POST")
        try:
            with NO_PROXY.open(request, timeout=60) as reply:
                cookie = (reply.headers.get("set-cookie") or cookie).split(";")[0]
                return json.loads(reply.read())["data"]
        except urllib.error.HTTPError as error:
            sys.exit(f"FAIL  {path} of the page of owners: {error.code} {error.read()[:300]}")

    page("/open", opened_with)
    return page


def second_step(box, password=PASSWORD):
    """Sets up two-step sign-in with a link of the administrator. Gives the secret of the app."""
    link = call("POST", f"/mailboxes/{box}/two-step/link", {"link": True}, 202)["security_link"]
    page = owner_page(token=link.split("#token=")[1], password=password)
    secret = page("/two-step/begin", {"password": password})["secret"]
    expect("recovery codes", len(page("/two-step/confirm", {"code": totp(secret)})["recovery_codes"]), 10)
    return secret


def app_password(address, description="phone", password=PASSWORD):
    page = owner_page(address=address, password=password)
    return page("/app-passwords", {"description": description, "days": None, "password": password})["password"]


def inbox(address, password=PASSWORD, node="node01", folder="INBOX"):
    """Subjects in the inbox, or None if the sign-in is refused."""
    imap = port(SERVERS[node], 993)
    server = imaplib.IMAP4_SSL("127.0.0.1", imap, ssl_context=TLS, timeout=15)
    try:
        try:
            server.login(address, password)
        except imaplib.IMAP4.error:
            return None
        server.select(f'"{folder}"', readonly=True)
        _, found = server.fetch("1:*", "(BODY.PEEK[HEADER.FIELDS (SUBJECT)])")
        texts = [part[1].decode() for part in found if isinstance(part, tuple)]
        return sorted(text.split(":", 1)[1].strip() for text in texts)
    finally:
        # Not a proper goodbye: the server hangs up after a refusal.
        server.shutdown()


def send(sender, to, subject, password=PASSWORD, login=None, size=0, node="node01", headers=""):
    """True if the server took the message for delivery."""
    # Complete, because a server with internet access judges it by Stalwart's real rules.
    text = f"{headers}From: Test Person <{sender}>\r\nTo: {to}\r\nSubject: {subject}\r\n"
    text += f"Date: {email.utils.formatdate()}\r\nMessage-ID: <{uuid.uuid4()}@{sender.split('@')[1]}>\r\n"
    text += "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n"
    text += "Hello, here are the notes of our meeting. See you on Monday.\r\n"
    text += ("y" * 70 + "\r\n") * (size // 72)
    smtp = port(SERVERS[node], 465)
    with smtplib.SMTP_SSL("127.0.0.1", smtp, context=TLS, timeout=30) as server:
        try:
            server.login(login or sender, password)
            server.sendmail(sender, [to], text)
        except smtplib.SMTPException:
            return False
    return True


def jmap(address, method, arguments, password=PASSWORD):
    """What the mail server answers to the owner of a mailbox."""
    using = [f"urn:ietf:params:jmap:{part}" for part in ("core", "mail")] + ["urn:stalwart:jmap"]
    body = {"using": using, "methodCalls": [[method, arguments, "0"]]}
    login = base64.b64encode(f"{address}:{password}".encode()).decode()
    headers = {"authorization": f"Basic {login}", "content-type": "application/json"}
    url = f"http://127.0.0.1:{port('stalwart', 8080)}/jmap/"
    request = urllib.request.Request(url, json.dumps(body).encode(), headers)
    with NO_PROXY.open(request, timeout=15) as reply:
        return json.load(reply)["methodResponses"][0][1]


def arrives(address, subject, node="node01", folder="INBOX"):
    found = lambda: subject in (inbox(address, node=node, folder=folder) or [])
    until(f"{subject} at {address}", found, otherwise=lambda: verdicts(address, node))


def verdicts(address, node):
    """What the spam filter wrote on the messages in the junk folder."""
    server = imaplib.IMAP4_SSL("127.0.0.1", port(SERVERS[node], 993), ssl_context=TLS, timeout=15)
    try:
        server.login(address, PASSWORD)
        server.select('"Junk Mail"', readonly=True)
        _, found = server.fetch("1:*", "(BODY.PEEK[HEADER.FIELDS (SUBJECT X-SPAM-SCORE X-SPAM-RESULT)])")
        return "In junk: " + "".join(part[1].decode() for part in found if isinstance(part, tuple))
    finally:
        server.shutdown()


def make_domain(customer, name, node="node01"):
    domain = call("POST", "/domains", {"customer": customer, "name": name}, 201)["id"]
    sql(f"""UPDATE mail.domains SET status = 'verified', verified_at = now(), next_run_at = now(),
            leased_until = NULL,
            mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = '{node}')
            WHERE id = '{domain}'""")
    until("domain", lambda: call("GET", f"/domains/{domain}")["status"] == "active")
    return domain


def mail_comes_here(domain):
    """As if its MX were ours, on the first server. The worker leaves it, because it sees no change."""
    until("the way of mail", lambda: sql(f"SELECT sent_elsewhere FROM mail.domains WHERE name = '{domain}'") == "t")
    with open(".env") as file:
        key = dict(line.strip().split("=", 1) for line in file if "=" in line)["STALWART_API_KEY"]

    def ask(method, arguments):
        body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"], "methodCalls": [[method, arguments, "0"]]}
        # Our processes reach the server in a network that this machine is not in.
        config = 'url = "http://stalwart:8080/jmap/"\nheader = "Content-Type: application/json"\n'
        config += f'header = "Authorization: Bearer {key}"\ndata = {json.dumps(json.dumps(body))}\n'
        reply = subprocess.run([*COMPOSE, "exec", "-T", "api", "curl", "-sS", "-m", "30", "-K", "-"],
                               input=config, check=True, capture_output=True, text=True).stdout
        name, result, _ = json.loads(reply)["methodResponses"][0]
        failed = [result[key] for key in ("notCreated", "notUpdated", "notDestroyed") if result.get(key)]
        if name == "error" or failed:
            sys.exit(f"FAIL  {method}: {failed or result}")
        return result

    found = ask("x:Domain/query", {"filter": {"name": domain}})["ids"][0]
    ask("x:Domain/set", {"update": {found: {"allowRelaying": False}}})
    found = ask("x:MemoryLookupKeyValue/query", {"filter": {"namespace": "elsewhere"}, "limit": 500})["ids"]
    entries = ask("x:MemoryLookupKeyValue/get", {"ids": found})["list"]
    entry = [one["id"] for one in entries if (one["namespace"], one["key"]) == ("elsewhere", domain)]
    ask("x:MemoryLookupKeyValue/set", {"destroy": entry})
    ask("x:Action/set", {"create": {"new": {"@type": "ReloadLookupStores"}}})


def settled(mailbox):
    """Waits until the server has the latest change."""
    path = f"/mailboxes/{mailbox}"
    return until("change on the server", lambda: (m := call("GET", path))["pending"] is False and m)


def make_mailbox(address, **more):
    body = {"address": address, "password": PASSWORD, **more}
    mailbox = call("POST", "/mailboxes", body, 202)["id"]
    settled(mailbox)
    return mailbox


def reads(address, mailbox):
    """Whether somebody can open a shared mailbox now: by JMAP and by IMAP."""
    account = sql(f"SELECT engine_id FROM mail.mailboxes WHERE id = '{mailbox}'")
    name = call("GET", f"/mailboxes/{mailbox}")["address"]
    by_jmap = "ids" in jmap(address, "Email/query", {"accountId": account})
    try:
        by_imap = inbox(address, folder=f"Shared Folders/{name}/INBOX") is not None
    except imaplib.IMAP4.error:
        by_imap = False
    return by_jmap, by_imap


def act(mailbox, action, body=None, status=200):
    call("POST", f"/mailboxes/{mailbox}/{action}", body, status)
    return settled(mailbox)


def names_rested(customer):
    """An address that is given away or destroyed rests for 15 minutes. As if they were over, for
    those that the mail server refuses already. The others are looked at once more now, not in a
    minute."""
    sql(f"""UPDATE mail.mailboxes SET next_run_at = now(),
                rested = CASE WHEN refused_since IS NULL THEN rested ELSE mail.name_rest() END
            WHERE customer_id = '{customer}' AND rested < mail.name_rest() AND (status = 'purging'
                  OR release_requested_at IS NOT NULL AND address_free_at IS NULL)""")
    return True


def clean(customer):
    if sql(f"SELECT status FROM customer.customers WHERE id = '{customer}'") != "active":
        call("POST", f"/customers/{customer}/restore")
    for kind, query in (("mailboxes", "?permanent=true"), ("lists", ""), ("forwarders", "")):
        for item in call("GET", f"/{kind}?customer={customer}&limit=200"):
            if item.get("automatic") or item.get("status") in ("deleting", "purging"):
                continue  # goes with the last mailbox, or goes already
            call("DELETE", f"/{kind}/{item['id']}{query}", status=202 if query else 204)
    left = f"SELECT count(*) FROM mail.addresses WHERE customer_id = '{customer}'"
    until("removed addresses", lambda: names_rested(customer) and sql(left) == "0", 90)
    for domain in call("GET", f"/domains?customer={customer}"):
        call("DELETE", f"/domains/{domain['id']}", status=204)
    until("removed domains", lambda: call("GET", f"/domains?customer={customer}") == [])
    call("POST", f"/customers/{customer}/close")
