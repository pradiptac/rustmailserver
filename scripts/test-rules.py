#!/usr/bin/env python3
"""The rules for mail on the mail server: who may send as whom, and what a company sets for itself.

    python3 scripts/test-rules.py             starts two servers, tests all, removes them
    python3 scripts/test-rules.py PART...     only these: compare steps broken company files outside
                                              inside copies footer spam servers webmail
    scripts/test-move-engine.sh up            before it: they stay for the next run

`compare` asks the rule of version 0.14 (scripts/test-rules-old.sieve) and the one of today the same
134 questions: no forged sender may get through that did not before. Uses scripts/test-delivery.py
and the phone of scripts/test-phones.py. MOVE_PREFIX, MOVE_SUBNET and MOVE_PORTS as in
scripts/test-move-engine.sh. Needs root and Linux, because one part answers questions for DNS.
What our own programs do with the rules is tested by scripts/test-rules-platform.py."""

import base64, collections, email as mail_format, email.header, email.policy, importlib.util, json, os, re
import smtplib, socket, struct, subprocess, sys, threading, time, urllib.request, uuid

os.environ.setdefault("MOVE_PREFIX", "rules-")
os.environ.setdefault("MOVE_SUBNET", "10.219.0")
os.environ.setdefault("MOVE_PORTS", "290")
# The scripts of the server name it, and `steps` writes them from here, to the source.
os.environ["STALWART_PLATFORM_DOMAIN"] = "source.test"
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)


def program(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), f"{HERE}/{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


td, phones = program("test-delivery"), program("test-phones")
import stalwart_bootstrap as setup  # noqa: E402
from stalwart_bootstrap import all_of, call, destroy, provide  # noqa: E402

check, until, mailbox, shared, domain, text = td.check, td.until, td.mailbox, td.shared, td.domain, td.text
SOURCE, TARGET, RUN = td.SOURCE, td.TARGET, td.RUN
ONE, TWO = f"one{RUN}.example", f"two{RUN}.example"
OLD_RULE = open(f"{HERE}/test-rules-old.sieve").read()
SENDER, OUTSIDE = "resellermail-sender", "x@outside.test"
# As the usage worker writes it for the webmail.
POLICY = re.search(r'const POLICY: &str = r#"(.*?)"#;', open(f"{HERE}/../apps/usage-worker/src/webmail.rs").read())[1]
SECRET = uuid.uuid4().hex * 2
LETTERS = "abcdefghijklmnopqrstuvwxyz792013"


def at(node):
    os.environ["STALWART_URL"] = os.environ[f"MOVE_{node.upper()}_URL"]
    domain.cache_clear()


def act(*kinds):
    for kind in kinds or ("ReloadSettings", "ReloadLookupStores"):
        call("x:Action/set", {"create": {"new": {"@type": kind}}})


def put(name, entries):
    """Entries of a list, as the control plane writes them. None takes one away."""
    known = [entry["id"] for entry in all_of("MemoryLookupKeyValue", namespace=name) if entry["key"] in entries]
    destroy("MemoryLookupKeyValue", known)
    new = {f"n{i}": {"namespace": name, "key": key, "value": value, "isGlobPattern": False}
           for i, (key, value) in enumerate(entries.items()) if value is not None}
    if new:
        call("x:MemoryLookupKeyValue/set", {"create": new})
    act("ReloadLookupStores")


def script(contents, name=SENDER):
    provide("SieveSystemScript", name, {"description": "test", "isActive": True, "contents": contents})


def quota(on):
    provide("MtaQueueQuota", setup.QUOTA, {**setup.QUOTA_VALUE, "enable": on}, by="description")


def number(account):
    """What account_id says in a script."""
    value = 0
    for letter in account:
        value = value * 32 + LETTERS.index(letter)
    return value


def tell(login, message, envelope, to, port=465, host=SOURCE, options=()):
    try:
        return td.send(login, to, message, envelope, port, host, options) or "sent"
    except Exception as error:  # noqa: BLE001 what the server does then is an answer as well
        return f"{type(error).__name__}: {error}"


def stranger(to, subject, sender="news@shop.test", extra="", envelope=None, body="Hello.\r\n", host=SOURCE):
    message = text(sender, to if isinstance(to, str) else ", ".join(to), subject, extra, (), body)
    return tell(None, message, envelope or sender.split("<")[-1].strip(">"), to, 25, host)


def customer(login, to, subject="hello", sender=None, host=SOURCE, **more):
    message = text(sender or login, to if isinstance(to, str) else ", ".join(to), subject, **more)
    return tell(login, message, sender or login, to, 465, host)


def into(address, subject, host=SOURCE, seconds=20):
    return until(lambda: td.arrived(address, subject, host), seconds) or []


def out(address, seconds=20):
    """The message that left, as raw text."""
    return (until(lambda: td.outside(address), seconds) or [""])[0]


def forget_outside():
    """The catch-all outside keeps everything in its memory."""
    phones.DIRECT.open(urllib.request.Request(os.environ["MOVE_MAILPIT_URL"] + "/api/v1/messages", method="DELETE"))


def some(name="x"):
    return f"{name}{uuid.uuid4().hex[:7]}"


def guest():
    return f"{some()}@outside.test"


ONLY_OWN = "You can write only to people of your organisation"
ONLY_FROM_OWN = "only from people of"
BLOCKED = "does not accept mail from you"
KIND = "Files of this kind are not accepted"
ONE_COMPANY = "452 4.5.3"


# ------------------------------------------------------------------ old and new, the same questions

def fixture(catch_all):
    u = uuid.uuid4().hex[:6]
    main, second, quiet = f"main{u}.example", f"second{u}.example", f"quiet{u}.example"
    off = {"@type": "Merge", "disabledPermissions": {"emailSend": True}, "enabledPermissions": {}}
    group, mute, owner = f"support@{main}", f"mute@{main}", f"owner@{main}"
    members = {shared(group, [f"help@{main}", f"support@{second}"]): True, shared(mute, permissions=off): True}
    mailbox(owner, [f"info@{main}", f"owner@{second}", f"owner@{quiet}"], memberGroupIds=members)
    mailbox(f"ben@{main}", [f"ben@{second}"])
    mailbox(f"boss@{TWO}")
    mailbox(f"closed@{main}", permissions=off)
    provide("MailingList", f"all{u}", {"domainId": domain(main), "recipients": {owner: True}})
    put("quiet-domains", {quiet: "1"})
    if catch_all != "nobody":
        target = owner if catch_all == "oneself" else group
        td.change_domain(main, catchAllAddress=target)
        td.change_domain(second, catchAllAddress=target.replace(main, second))
    return {"main": main, "second": second, "quiet": quiet, "group": group, "mute": mute, "owner": owner, "all": f"all{u}@{main}"}


def questions(f, catch_all):
    """(name, who signs in, message, envelope, recipients, options) for each."""
    o, g, m, s, q, mute = f["owner"], f["group"], f["main"], f["second"], f["quiet"], f["mute"]
    boss, X = f"boss@{TWO}", OUTSIDE

    def c(name, sender, envelope=o, extra="", login=o, to=X, missing=(), body="Hello.\r\n", raw=None, options=()):
        return (name, login, raw if raw is not None else text(sender, to, RUN, extra, missing, body), envelope, to, options)

    asked = [
        c("own address", f"Anna <{o}>"), c("own address in capitals", o.upper()), c("alias", f"info@{m}", f"info@{m}"),
        c("alias only in the header", f"info@{m}"), c("own address with +shop", o.replace("@", "+shop@")),
        c("+shop in envelope and header", o.replace("@", "+shop@"), o.replace("@", "+shop@")),
        c("a name that looks like an address", f'"{boss}" <{o}>'), c("own address as Sender", f"info@{m}", extra=f"Sender: {o}\r\n"),
        c("somebody of another customer", f"Boss <{boss}>"), c("a colleague", f"ben@{m}"), c("nobody of the own domain", f"nobody@{m}"),
        c("an outside address", "boss@bank.test"), c("two addresses", f"{o}, {boss}"), c("two addresses, both own", f"{o}, info@{m}"),
        c("two headers", o, extra=f"From: {boss}\r\n"), c("two headers, own one first", boss, extra=f"From: {o}\r\n"),
        c("two headers, the same", o, extra=f"From: {o}\r\n"),
        c("a group", f"team: {o}, {boss};"), c("a group with one", f"team: {o};"), c("an empty group", "team:;"),
        c("no From", o, missing=("From",)), c("an empty From", ""), c("From is only a name", "The bank"), c("a folded header", f"\r\n {boss}"),
        c("a folded own one", f"Anna\r\n <{o}>"), c("somebody else as Sender", o, extra=f"Sender: {boss}\r\n"),
        c("somebody outside as Sender", o, extra="Sender: boss@bank.test\r\n"), c("two Senders", o, extra=f"Sender: {o}\r\nSender: {boss}\r\n"),
        c("two Senders, both own", o, extra=f"Sender: {o}\r\nSender: {o}\r\n"), c("Sender only a name", o, extra="Sender: The bank\r\n"),
        c("an empty Sender", o, extra="Sender: \r\n"), c("the calendar's address", f"calendar-notification@{m}"),
        c("the calendar to oneself", f"calendar-notification@{m}", to=o), c("the calendar to oneself and another", f"calendar-notification@{m}", to=[o, X]),
        c("the calendar with a Sender", f"calendar-notification@{m}", to=o, extra=f"Sender: {o}\r\n"),
        c("own one as Resent-From and Resent-Sender", o, extra=f"Resent-From: {o}\r\nResent-Sender: {o}\r\n"),
        c("somebody as Resent-From", o, extra=f"Resent-From: {boss}\r\n"), c("outside as Resent-Sender", o, extra="Resent-Sender: Bank <boss@bank.test>\r\n"),
        c("two Resent-From, own one first", o, extra=f"Resent-From: {o}\r\nResent-From: {boss}\r\n"),
        c("Resent-From only a name", o, extra="Resent-From: The bank\r\n"), c("Resent-Sender only a name", o, extra="Resent-Sender: The bank\r\n"),
        c("somebody else's envelope", o, boss), c("an unused envelope", o, f"chef@{m}"), c("an empty envelope", o, "<>"),
        c("the shared mailbox", g, g), c("it in capitals", g.upper(), g), c("its alias", f"help@{m}", f"help@{m}"), c("its +x", f"support+x@{m}", f"support+x@{m}"),
        c("it in the second domain", f"support@{s}", f"support@{s}"), c("oneself in the second domain", f"owner@{s}", f"owner@{s}"),
        c("it with oneself as Sender", g, g, f"Sender: {o}\r\n"), c("it with oneself as Resent-From", g, g, f"Resent-From: {o}\r\n"),
        c("oneself through it, it as Resent-Sender", o, g, f"Resent-Sender: {g}\r\n"), c("it, not in the envelope", g), c("it as Sender, not in the envelope", o, extra=f"Sender: {g}\r\n"),
        c("a colleague as Sender of it", g, g, f"Sender: ben@{m}\r\n"), c("a colleague in the envelope", f"ben@{m}", f"ben@{m}"),
        c("a colleague in the second domain", f"ben@{s}", f"owner@{s}"), c("a shared one that must not send", mute, mute), c("oneself through that", o, mute),
        c("that one only in the header", mute), c("a list", f["all"]), c("a list in the envelope", f["all"], f["all"]),
        c("an unused name of the second domain", f"chef@{s}"), c("two addresses, one shared", f"{g}, {o}", g),
        c("a quiet domain", f"owner@{q}", f"owner@{q}"), c("quiet only in the header", f"owner@{q}"), c("quiet only in the envelope", o, f"owner@{q}"),
        c("a stranger in a quiet domain", f"zed@{q}"), c("suspended", f"closed@{m}", f"closed@{m}", login=f"closed@{m}"),
        c("name in Base64", f"=?utf-8?B?{base64.b64encode('Jürgen'.encode()).decode()}?= <{o}>"),
        c("a whole address in an encoded word", f"=?utf-8?Q?{boss.replace('@','=40')}?="), c("encoded boss, own address", f"=?utf-8?Q?{boss.replace('@','=40')}?= <{o}>"),
        c("comment before the address", f"({boss}) {o}"), c("comment inside", f"{o} ({boss})"), c("quoted local part", f'"owner"@{m}'), c("quoted boss", f'"boss"@{TWO}'),
        c("spaces around @", f"<owner @ {m}>"), c("route in the address", f"<@{TWO}:{o}>"), c("nested brackets", f"<<{o}>>"), c("two brackets", f"<{o}> <{boss}>"), c("two brackets turned", f"<{boss}> <{o}>"),
        c("trailing dot", f"<{o}.>"), c("semicolon", f"{o}; {boss}"), c("bad comma", f",{boss}"), c("NUL in the address", f"<{o}\0{boss}>"),
        c("IDN look-alike", f"<owner@m\u0430in.example>"), c("upper-case header name", o, extra=f"FROM: {boss}\r\n"), c("space before the colon", o, extra=f"From : {boss}\r\n"),
        c("bare LF header", o, extra=f"X-A: b\nFrom: {boss}\n"), c("From in the body", o, body=f"From: {boss}\r\n\r\nx\r\n"),
        c("8-bit name", "", raw=text("@@", X, RUN).replace(b"@@", "Jürgen".encode("latin-1") + f" <{o}>".encode()), options=["BODY=8BITMIME"]),
        c("8-bit body", o, body="Gr\u00fc\u00dfe\r\n", options=["BODY=8BITMIME"]),
        c("20 MB", o, body=("x" * 76 + "\r\n") * (20 * 2**20 // 78)), c("20 MB of somebody else", boss, body=("x" * 76 + "\r\n") * (20 * 2**20 // 78)),
        c("20,000 addresses", "", raw=text(o, X, RUN, "From: " + ", ".join(f"p{i}@{m}" for i in range(20000)) + "\r\n")),
        c("120,000 short addresses", "", raw=text(o, X, RUN, "From: " + ",".join(["a@b"] * 120000) + "\r\n", ("From",))),
        c("an own address among 120,000", "", raw=text(o, X, RUN, f"From: {o}," + ",".join(["a@b"] * 120000) + "\r\n", ("From",))),
        c("4,000 From headers", o, extra=f"From: {boss}\r\n" * 4000), c("4,000 own Sender headers", o, extra=f"Sender: {o}\r\n" * 4000),
        c("no header at all", "", raw=b"\r\nHello\r\n"), c("only Subject", "", raw=b"Subject: x\r\n\r\nHello\r\n"),
    ]
    if catch_all != "nobody":
        asked = [c("own address", o), c("the shared mailbox", g, g), c("mail to a free name", o, to=f"free@{m}")] + [
            c("an unused name", f"chef@{m}"), c("an unused name of the second domain", f"chef@{s}"), c("an unused name through the shared one", f"chef@{m}", g),
            c("an unused name in the envelope", o, f"chef@{m}"), c("an unused name in both", f"chef@{m}", f"chef@{m}"), c("an unused name as Sender", o, extra=f"Sender: chef@{m}\r\n"),
            c("an unused name as Resent-From", o, extra=f"Resent-From: chef@{m}\r\n"), c("an unused name as Resent-Sender", o, extra=f"Resent-Sender: chef@{m}\r\n"),
            c("the calendar's address", f"calendar-notification@{m}"), c("the calendar to oneself", f"calendar-notification@{m}", to=o), c("alias", f"info@{m}", f"info@{m}"),
            c("a colleague", f"ben@{m}"), c("oneself in the second domain", f"owner@{s}", f"owner@{s}")]
    return asked


def compare():
    print("\nThe sender: the rule of version 0.14 and the one of today")
    for catch_all in ("nobody", "the shared mailbox", "oneself"):
        f = fixture(catch_all)
        asked, domains, got = questions(f, catch_all), (f["main"], f["second"], f["quiet"]), {}
        for way in ("old", "new", "new, with rules of the company"):
            script(OLD_RULE if way == "old" else setup.SENDER_RULE)
            if way.endswith("company"):
                # All that can change a message or refuse it, but nothing here is meant by it.
                put("company", dict.fromkeys(domains, f"|{'|'.join(domains)}|"))
                put("kinds", dict.fromkeys(domains, "|exe|"))
                put("blocked", dict.fromkeys(domains, "|@worse.test|"))
                put("footers", {f"{kind}{name}": "1" if kind == "all|" else "Footer line"
                                for name in domains for kind in ("", "html|", "all|")})
            act("ReloadSettings")
            got[way] = [tell(login, message, envelope, to, options=more) for _, login, message, envelope, to, more in asked]
            forget_outside()
        old, new, ruled = got.values()
        for (name, *_), was, now, with_rules in zip(asked, old, new, ruled):
            check(f"catch-all {catch_all}: {name}: {was[:60]}", (now, with_rules), (was, was))
        check("most are answered with a yes or a clear no", sum(one[:3] in ("sen", "550") for one in old) > len(old) * 0.8)


def old_settings():
    """What version 0.14 set where this one sets something else."""
    script(OLD_RULE)
    call("x:MtaStageData/set", {"update": {"singleton": {"script": {
        "match": {"0": {"if": "!is_empty(authenticated_as)", "then": f"'{SENDER}'"}}, "else": "false"}}}})
    call("x:MtaStageRcpt/set", {"update": {"singleton": {"script": {
        "match": {"0": {"if": setup.UNKNOWN, "then": "'resellermail-unknown'"}}, "else": "'resellermail-recipient'"}}}})
    act()


def steps():
    print("\nThe upgrade, step by step, while people write")
    anna, kiki, boss = f"anna@{ONE}", f"kiki@{TWO}", f"boss@{TWO}"
    for address in (anna, kiki, boss):
        mailbox(address)
    put("company", {ONE: f"|{ONE}|"})
    put("footers", {ONE: "Foot", f"html|{ONE}": "Foot"})
    stop, seen = threading.Event(), collections.Counter()

    def write(who):
        while not stop.is_set():
            for kind, sender in (("forged", boss if who != boss else anna), ("honest", who)):
                seen[kind, tell(who, text(sender, OUTSIDE, RUN), who, OUTSIDE)[:50]] += 1

    def step(name):
        act()
        time.sleep(0.5)
        answers = [tell(who, text(sender, OUTSIDE, RUN), who, OUTSIDE)[:3] for who, sender in ((anna, boss), (kiki, anna))]
        honest = [tell(who, text(who, OUTSIDE, RUN), who, OUTSIDE) for who in (anna, kiki)]
        check(f"stopped after {name}: forged and honest", (answers, honest, stranger(anna, RUN)), (["550", "550"], ["sent", "sent"], "sent"))

    writers = [threading.Thread(target=write, args=(who,)) for who in (anna, kiki) * 2]
    for writer in writers:
        writer.start()
    try:
        for turn in range(2):
            old_settings()
            # The first time nothing of this version is there.
            if turn == 0:
                destroy("MtaQueueQuota", [one["id"] for one in all_of("MtaQueueQuota") if one["description"] == setup.QUOTA])
                act()
            step("the way back")
            setup.sending(step)
        for _ in range(5):
            old_settings()
            setup.sending()
            act("ReloadSettings")
    finally:
        stop.set()
        for writer in writers:
            writer.join()
        setup.sending()
        act()
        forget_outside()
    for (kind, answer), times in sorted(seen.items()):
        print(f"      {times} {kind}: {answer}")
    check("forged mail that passed", sum(times for (kind, answer), times in seen.items() if (kind, answer) == ("forged", "sent")), 0)
    check("forged mail that was tried", sum(times for (kind, _), times in seen.items() if kind == "forged") > 100)


def broken():
    print("\nWhen something breaks, no forged mail passes")
    plain, ruled = fixture("nobody"), fixture("nobody")
    anna, olga, boss, new = plain["owner"], ruled["owner"], f"boss@{TWO}", setup.SENDER_RULE
    home = ruled["main"]
    put("company", {home: f"|{home}|"})
    put("footers", {home: "Foot", f"html|{home}": "Foot", f"all|{home}": "1"})

    def four(what, *wanted):
        """Honest and forged, of a company without rules and of one with a footer."""
        act()
        time.sleep(0.3)
        got = [tell(who, text(sender, OUTSIDE, RUN), who, OUTSIDE)[:4] for who, sender in ((anna, anna), (anna, boss), (olga, olga), (olga, boss))]
        check(what, got, [f"{one} "[:4] if one != "sent" else one for one in wanted])

    loop = 'let "i" "1";\nwhile "i > 0" {\n    let "i" "i + 1";\n}\n'
    large = ('let "b" "\'0123456789abcdef\'";\nlet "k" "0";\nwhile "k < 22" {\n    let "b" "b + b";\n'
             '    let "k" "k + 1";\n}\n')
    last = 'if eval "!is_empty(foot)" {\n    set'
    try:
        script(new)
        four("nothing broken", "sent", "550", "sent", "550")
        for what, where, trouble, wanted in (
            ("a script without an end, before the check", 'let "me"', loop, ("451", "451", "452", "452")),
            ("the same after the check", 'let "own"', loop, ("451", "550", "452", "550")),
            ("the same at the very end", last, loop, ("451", "550", "452", "550")),
            ("a script that needs too much memory", 'let "me"', large, ("451", "451", "452", "452")),
        ):
            assert new.count(where) == 1, where
            script(new.replace(where, trouble + where))
            four(what, *wanted)
        script(new)
        mine = [entry for entry in all_of("MemoryLookupKeyValue") if entry["namespace"] in setup.KEPT[4:]]
        destroy("MemoryLookupKeyValue", [entry["id"] for entry in mine])
        four("all lists of the companies are missing", "sent", "550", "sent", "550")
        for name in setup.KEPT[4:]:
            put(name, {entry["key"]: entry["value"] for entry in mine if entry["namespace"] == name})
        try:
            script("this is { no script")
            check("a script with a mistake is refused when it is written", False)
        except SystemExit:
            four("a script with a mistake is refused when it is written, the old one stays", "sent", "550", "sent", "550")
        quota(False)
        check("the doctor sees that the quota is off", doctor(), "4 quota")
        quota(True)
        script(OLD_RULE)
        check("and an old rule", doctor(), "3 sender")
        script(new)
        check("and that all is right", doctor(), "4 ok")
    finally:
        script(new)
        quota(True)
        act()
    # The mail server cannot ask who somebody is.
    servers = [(who, td.connect(465)) for who in (anna, olga)]
    for who, server in servers:
        server.login(who, td.PASSWORD)
    postgres = os.environ["MOVE_PREFIX"] + "postgres"
    subprocess.run(["docker", "stop", "-t", "2", postgres], check=True, capture_output=True)
    try:
        for who, server in servers:
            for what, sender in (("somebody asked for before", boss), ("somebody never asked for", f"{some('new')}@{TWO}")):
                try:
                    server.sendmail(who, [OUTSIDE], text(sender, OUTSIDE, RUN))
                    answer = "sent"
                except smtplib.SMTPResponseException as error:
                    answer = str(error.smtp_code)
                except smtplib.SMTPException as error:
                    answer = type(error).__name__
                check(f"no database, {'footer' if who == olga else 'no rules'}, {what}: {answer}", answer != "sent")
                try:
                    server.rset()
                except smtplib.SMTPException:
                    pass
    finally:
        subprocess.run(["docker", "start", postgres], check=True, capture_output=True)
    until(lambda: tell(anna, text(anna, OUTSIDE, RUN), anna, OUTSIDE) == "sent")
    four("the database is back", "sent", "550", "sent", "550")


def doctor():
    done = subprocess.run([sys.executable, f"{HERE}/stalwart_bootstrap.py", "rules"], capture_output=True, text=True, env={
        # With the key that scripts/doctor.sh has, and nothing else.
        "STALWART_URL": os.environ["STALWART_URL"], "STALWART_KEY": os.environ["MOVE_SOURCE_PLATFORM_KEY"]})
    return done.stdout.strip() or done.stderr


# ------------------------------------------------------------------ a company with all rules

class Company:
    """acme has two domains and all rules, other and third have none."""

    def __init__(self):
        u = uuid.uuid4().hex[:5]
        self.acme, self.acme2, self.other, self.third = (f"{name}{u}.example" for name in ("acme", "acme2", "other", "third"))
        acme, acme2, self.ids = self.acme, self.acme2, {}
        for who in ("ann", "bob", "kid", "boss", "chief"):
            self.ids[who] = mailbox(f"{who}@{acme}", [f"{who}@{acme2}"])
        self.ids["office"] = shared(f"office@{acme}")
        for who in ("ann", "kid"):
            call("x:Account/set", {"update": {self.ids[who]: {"memberGroupIds": {self.ids["office"]: True}}}})
        self.ann, self.bob, self.kid, self.boss, self.chief, self.office = (
            f"{who}@{acme}" for who in ("ann", "bob", "kid", "boss", "chief", "office"))
        self.cleo, self.dan = f"cleo@{self.other}", f"dan@{self.third}"
        for address in (self.cleo, self.dan):
            mailbox(address)
        self.ours = f"|{acme}|{acme2}|"
        self.both("company", self.ours)
        put("footers", {**dict.fromkeys((acme, acme2), "Acme Ltd, Gr\u00fc\u00dfe\r\n${login} {} \\ \"x\""),
                        **{f"html|{name}": "<b>Acme Ltd</b>, Gr\u00fc\u00dfe" for name in (acme, acme2)}})
        self.both("kinds", "|exe|js|")
        self.both("blocked", "|spam@bad.test|@worse.test|")
        self.both("allowed", "|good@worse.test|")
        self.both("names", f"carla chief|chief@{acme}|carla@home.test|")
        kid = number(self.ids["kid"])
        put("inside", {name: f"|{kid}|kid@{name}|" for name in (acme, acme2)})
        self.copies(f"|in{self.number('bob')}={self.boss}|out{self.number('bob')}={self.boss}|")

    def both(self, name, value):
        put(name, dict.fromkeys((self.acme, self.acme2), value))

    def copies(self, value):
        self.both("copies", value)

    def number(self, who):
        return number(self.ids[who])

    def go(self, way, who, to, subject, sender=None):
        """From the mail program, the webmail or the phone of somebody."""
        if way == "mail program":
            return tell(who, text(sender or who, to, subject), who, to)
        if way == "webmail":
            return td.send_from_webmail(who, self.ids[who.split("@")[0]], sender or who, to, subject) or "sent"
        # The numbers of the protocol for "cannot be sent" are many, and no text comes with them.
        said = str(Phone(who).begin().send(to, subject, sender))
        return "refused" if said.isdecimal() and int(said) > 100 else said


class Phone(phones.Phone):
    def raw(self, *args, **more):
        way = lambda _, *rest, **others: phones.request(f"http://{SOURCE}:8082", *rest, **others)  # noqa: E731
        return super().raw(*args, **{**more, "way": way})


def footers(raw):
    return raw.count("Acme Ltd"), raw.count("Far Ltd")


def company():
    print("\nEach rule from a mail program, the webmail and a phone")
    acme = Company()
    ann, bob, kid, cleo = acme.ann, acme.bob, acme.kid, acme.cleo
    for way in ("mail program", "webmail", "phone"):
        refused = "refused" if way == "phone" else None
        to, inside, copy, second = guest(), some("in"), some("cp"), some("cq")
        check(f"{way}: to outside", acme.go(way, ann, to, "footer"), "sent")
        raw = out(to)
        check(f"{way}: the footer is there once", footers(raw), (1, 0))
        check(f"{way}: the sender in the envelope is the right one", "unchecked@sender.invalid" not in raw and bool(raw))
        check(f"{way}: to a colleague", acme.go(way, ann, bob, inside), "sent")
        mail = into(bob, inside)
        check(f"{way}: no footer there", bool(mail) and "Acme Ltd" not in mail[0].as_string())
        to = guest()
        check(f"{way}: somebody else as sender is refused", acme.go(way, ann, to, "forged", cleo), refused or td.SENDER)
        check(f"{way}: the one for the inside writes to outside", acme.go(way, kid, to, "k"), refused or ONLY_OWN)
        check(f"{way}: and to a colleague", acme.go(way, kid, ann, some("kid")), "sent")
        check(f"{way}: bob writes to outside", acme.go(way, bob, guest(), copy), "sent")
        check(f"{way}: his supervisor has one copy", len(into(acme.boss, copy)), 1)
        check(f"{way}: a colleague writes to bob", acme.go(way, ann, bob, second), "sent")
        check(f"{way}: one copy of that", len(into(acme.boss, second)), 1)
        check(f"{way}: nothing forged left", td.outside(to), [])


MIXED = "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n"


def part(kind, body, more=""):
    return f"--b\r\nContent-Type: {kind}\r\n{more}\r\n{body}\r\n"


def files():
    print("\nKinds of files")
    acme = Company()

    def attached(name):
        return (part("text/plain", "Hi") + part("application/octet-stream", "x", f'Content-Disposition: attachment; filename="{name}"\r\n')
                + "--b--\r\n")

    for name, bad in (("a.exe", 1), ("A.EXE", 1), ("a.exe.", 1), ("a.exe .", 1), ("a.exe. . ..", 1), ("a.pdf.js", 1), ("a.pdf", 0),
                      ("exe", 0), ("a.exe.pdf", 0), ("=?utf-8?B?YS5leGU=?=", 1)):
        wanted = KIND if bad else "sent"
        check(f"{name} to outside", customer(acme.ann, guest(), extra=MIXED, body=attached(name)), wanted)
        check(f"{name} from outside", stranger(acme.ann, "file", extra=MIXED, body=attached(name)), wanted)
    only_name = part("application/octet-stream; name=b.exe", "x")
    check("the name is only in the type", stranger(acme.ann, "file", extra=MIXED, body=only_name + "--b--\r\n"), KIND)
    check("another company gets it", stranger(acme.cleo, "file", extra=MIXED, body=attached("a.exe")), "sent")
    inner = "Content-Type: message/rfc822\r\n\r\nSubject: x\r\n" + MIXED.replace("=b", "=c") + "\r\n" + attached("a.exe").replace("--b", "--c")
    # Nor does anything look into ZIP files. docs/04-mail-engine.md says so.
    check("inside a message that is attached nothing is looked at", stranger(acme.ann, "file", extra=MIXED, body=f"--b\r\n{inner}\r\n--b--\r\n"), "sent")


def outside():
    print("\nBlocked senders")
    acme = Company()
    ann = acme.ann
    for who, envelope, good in (
        ("spam@bad.test", None, 0), ("SPAM@Bad.test", None, 0), ("ok@bad.test", None, 1), ("any@worse.test", None, 0),
        ("any@worse.test", "bounce@lists.test", 0), ("any@sub.worse.test", None, 1), ("good@worse.test", None, 0),
        ("ok@shop.test", "spam@bad.test", 0),
    ):
        check(f"{who}, envelope {envelope or 'the same'}", stranger(ann, "b", who, envelope=envelope), "sent" if good else BLOCKED)
    check("the same to another company", stranger(acme.cleo, "b", "spam@bad.test"), "sent")
    check("with capitals in the recipient", stranger(ann.upper(), "b", "spam@bad.test", envelope="x@y.test"), BLOCKED)
    acme.both("blocked", f"|{acme.cleo}|@{acme.third}|")
    for who in (acme.cleo, acme.dan):
        check(f"a customer of ours that is blocked: {who.split('@')[0]}", customer(who, ann, "b"), BLOCKED)
    acme.both("blocked", "|spam@bad.test|")
    print("\nTwo companies in one message")
    subject = some()
    check("from outside", stranger([ann, acme.cleo], subject), ONE_COMPANY)
    check("the first has it", len(into(ann, subject)), 1)
    check("the other way round", stranger([acme.cleo, ann], some()), ONE_COMPANY)
    check("two companies without rules", stranger([acme.cleo, acme.dan], some()), "sent")
    check("somebody of ours writes to two", customer(acme.dan, [ann, acme.cleo]), "sent")
    check("two domains of one company", stranger([ann, f"bob@{acme.acme2}"], some()), "sent")
    check("these, one in capitals, and another company", stranger([ann, f"bob@{acme.acme2}".upper(), acme.cleo], some()), ONE_COMPANY)
    print("\nFalse names")
    for name, address, bad in (
        ("Carla Chief", "x@evil.test", 1), ("CARLA  CHIEF", "x@evil.test", 1), ('"Chief, Carla"', "x@evil.test", 1), ("Carla", "x@evil.test", 0),
        ("C\u0430rla Chief", "x@evil.test", 1), ("Carla Chief", "carla@home.test", 0), ("Somebody", "x@evil.test", 0)):
        subject, shown = some(), name if name.isascii() else mail_format.header.Header(name, "utf-8").encode()
        check(f"{name!a} {address} comes in", stranger(ann, subject, f"{shown} <{address}>"), "sent")
        mail = into(ann, subject)
        check(" with a warning" if bad else " without one", bool(mail) and mail[0]["X-Resellermail-Warning"] == "name", bool(bad))
    subject = some()
    customer(acme.cleo, ann, subject, sender=None, extra="")
    tell(acme.cleo, text(f"Carla Chief <{acme.cleo}>", ann, subject + "n"), acme.cleo, ann)
    mail = into(ann, subject + "n")
    check("a customer of ours with the name", bool(mail) and mail[0]["X-Resellermail-Warning"] == "name")


def inside():
    print("\nOnly inside the company")
    acme = Company()
    ann, kid, cleo, name = acme.ann, acme.kid, acme.cleo, acme.acme
    for address in (kid, f"kid@{acme.acme2}", f"kid+x@{name}", kid.upper()):
        check(f"from outside to {address.split('.')[0]}", stranger(address, "i"), ONLY_FROM_OWN)
    check("from another company", customer(cleo, kid), ONLY_FROM_OWN)
    check("from a colleague", customer(ann, kid), "sent")
    check("an error message of a stranger", stranger(kid, "dsn", "mailer@shop.test", envelope="<>"), ONLY_FROM_OWN)
    check("with a colleague's address in the envelope", stranger(kid, "i", ann), ONLY_FROM_OWN)
    check("writes as the shared mailbox to outside", customer(kid, guest(), sender=acme.office), ONLY_OWN)
    check("writes to another company", customer(kid, cleo), ONLY_OWN)
    check("writes to the second domain", customer(kid, f"ann@{acme.acme2}"), "sent")
    for what, trigger in (("", kid), (", mail to the second domain", f"kid@{acme.acme2}"), (", mail to +x", f"kid+x@{name}")):
        to = guest()
        td.own_filter(kid, acme.ids["kid"], f'redirect "{to}";')
        customer(ann, trigger, "r")
        check(f"a filter that passes on to outside{what}", bool(until(lambda to=to: td.outside(to), 4)), False)
    subject = some()
    td.own_filter(kid, acme.ids["kid"], f'require ["copy"]; redirect :copy "{cleo}";')
    customer(ann, kid, subject)
    check("a filter that passes on to another company, the mailbox has it", len(into(kid, subject)), 1)
    check(" and the other company does not", td.arrived(cleo, subject), [])
    subject = some()
    td.own_filter(kid, acme.ids["kid"], f'require ["copy"]; redirect :copy "{acme.bob}";')
    customer(ann, kid, subject)
    check("a filter that passes on to a colleague", len(into(acme.bob, subject)), 1)
    to = guest()
    td.own_filter(acme.bob, acme.ids["bob"], f'redirect "{to}";')
    customer(ann, acme.bob, "q")
    check("the filter of somebody else works", bool(out(to)))
    both = f"fk{RUN}@{name}"
    provide("MailingList", f"fk{RUN}", {"domainId": domain(name), "recipients": {kid: True, ann: True}})
    check("a forwarding address with this person, from outside", stranger(both, "fk"), "only from people")


def copies():
    print("\nCopies for a supervisor")
    acme = Company()
    ann, bob, boss, chief = acme.ann, acme.bob, acme.boss, acme.chief
    bob_number = acme.number("bob")

    def each(what, answer, subject, wanted, *who):
        check(what, answer, "sent")
        got = [len(into(address, subject, seconds=8 if count else 3)) for address, count in zip(who, wanted)]
        check(" so many copies", got, list(wanted))

    subject = some()
    each("from outside to bob", stranger(bob, subject), subject, (1, 1), bob, boss)
    subject = some()
    each("to bob and his supervisor", stranger([bob, boss], subject), subject, (1, 1), bob, boss)
    subject = some()
    each("the supervisor by another address", stranger([bob, f"boss@{acme.acme2}"], subject), subject, (1, 1), bob, boss)
    acme.copies(f"|in{bob_number}={boss},{chief}|")
    subject = some()
    each("two supervisors, only what comes in", stranger(bob, subject), subject, (1, 1, 1), bob, boss, chief)
    subject = some()
    each("bob writes", customer(bob, ann, subject), subject, (1, 0, 0), ann, boss, chief)
    acme.copies(f"|out{bob_number}={boss},{chief}|")
    subject = some()
    each("two supervisors, only what goes out", customer(bob, ann, subject), subject, (1, 1, 1), ann, boss, chief)
    subject = some()
    each("something comes in", stranger(bob, subject), subject, (1, 0, 0), bob, boss, chief)
    office = acme.number("office")
    acme.copies(f"|out{office}={boss}|")
    subject = some()
    each("ann writes as the shared mailbox", customer(ann, bob, subject, sender=acme.office), subject, (1, 1), bob, boss)
    subject = some()
    each("ann writes as herself", customer(ann, bob, subject), subject, (1, 0), bob, boss)
    acme.copies(f"|in{bob_number}=gone{RUN}@{acme.acme}|out{bob_number}=gone{RUN}@{acme.acme}|")
    subject = some()
    each("a supervisor without a mailbox does not stop mail", stranger(bob, subject), subject, (1,), bob)
    subject = some()
    each(" nor what goes out", customer(bob, ann, subject), subject, (1,), ann)
    many = ",".join(f"many{i}@{acme.acme}" for i in range(40))
    acme.copies(f"|in{bob_number}={many}|")
    subject = some()
    each("forty supervisors do not stop mail", stranger(bob, subject), subject, (1,), bob)


def footer():
    print("\nThe footer, and what it must not break")
    acme = Company()
    ann = acme.ann

    def go(what, extra, body, wanted, **more):
        to, began = guest(), time.monotonic()
        answer = customer(ann, to, what, extra=extra, body=body, **more)
        raw = out(to, 60)
        mail = mail_format.message_from_string(raw, policy=mail_format.policy.default)
        texts = [str(one.get_content()) for one in mail.walk() if one.get_content_maintype() == "text"] if raw else []
        check(f"{what} ({time.monotonic() - began:.1f} s)", (answer, ["Acme Ltd" in one for one in texts]), ("sent", wanted))
        return texts, raw

    texts, _ = go("plain text", "", "Hello.\r\n", [True])
    check(" letters and signs of the footer stay as they are", all(
        one in texts[0] for one in ("Gr\u00fc\u00dfe", "${login} {} \\ \"x\"", "Hello.")))
    plain, page = part("text/plain; charset=utf-8", "Hi"), part("text/html; charset=utf-8", "<html><body>Hi</body></html>")
    latin = 'Content-Type: text/plain; charset="iso-8859-1"\r\nContent-Transfer-Encoding: quoted-printable\r\n'
    texts, _ = go("Latin-1", "MIME-Version: 1.0\r\n" + latin, "Gr=FC=DFe aus K=F6ln\r\n", [True])
    check(" its letters stay", "Gr\u00fc\u00dfe aus K\u00f6ln" in texts[0])
    either = MIXED.replace("mixed", "alternative")
    go("text and HTML", either, plain + page + "--b--\r\n", [True, True])
    calendar = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:1\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    go("only an appointment", "Content-Type: text/calendar; method=REQUEST\r\n", calendar, [False])
    go("an invitation", either, plain + page + part("text/calendar; method=REQUEST; charset=utf-8", calendar) + "--b--\r\n", [True, True, False])
    signed = MIXED.replace("mixed;", 'signed; protocol="application/pkcs7-signature";')
    body = plain + part("application/pkcs7-signature", "x") + "--b--\r\n"
    _, raw = go("a signed one", signed, body, [False])
    check(" not one letter is different", body.strip() in raw.replace("\r\n", "\n").replace("\n", "\r\n"))
    go("a signed one inside another", MIXED.replace("=b", "=c"),
       "--c\r\n" + signed + "\r\n" + body + "\r\n--c\r\nContent-Type: text/plain\r\n\r\nafter\r\n--c--\r\n", [False, False])
    line = "y" * 76 + "\r\n"
    go("1 MB of text", "", line * (2**20 // 78), [True])
    go("20 MB of text", "", line * (20 * 2**20 // 78), [False])
    large = base64.encodebytes(os.urandom(15 * 2**20)).decode().replace("\n", "\r\n")
    pdf = part("application/pdf", large, "Content-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=a.pdf\r\n")
    go("an attachment of 20 MB", MIXED, plain + pdf + "--b--\r\n", [True])
    put("footers", {f"all|{acme.acme}": "1"})
    subject = some()
    customer(ann, acme.bob, subject)
    mail = into(acme.bob, subject)
    check("everywhere: also to a colleague", bool(mail) and "Acme Ltd" in mail[0].get_content())


# ------------------------------------------------------------------ signatures, with a DNS of our own

class Names(threading.Thread):
    """Answers TXT as it is told, and that there is nothing for all else."""

    def __init__(self, address):
        super().__init__(daemon=True)
        self.texts, self.socket = {}, socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.bind((address, 53))

    def run(self):
        while True:
            question, client = self.socket.recvfrom(4096)
            labels, place = [], 12
            while size := question[place]:
                labels.append(question[place + 1:place + 1 + size].decode(errors="replace"))
                place += size + 1
            kind, name = struct.unpack(">H", question[place + 1:place + 3])[0], ".".join(labels).lower()
            asked, value = question[12:place + 5], self.texts.get(name) if kind == 16 else None
            known = any(one == name or one.endswith("." + name) for one in self.texts)
            head = question[:2] + struct.pack(">HHHHH", 0x8580 | (0 if known else 3), 1, 1 if value else 0, 0, 0)
            answer = b""
            if value:
                pieces = [value.encode()[i:i + 250] for i in range(0, len(value), 250)]
                data = b"".join(bytes([len(piece)]) + piece for piece in pieces)
                answer = b"\xc0\x0c" + struct.pack(">HHIH", 16, 1, 5, len(data)) + data
            self.socket.sendto(head + asked + answer, client)


def zone(name):
    """The signing keys of a domain, as its owner puts them into the DNS."""
    made = lambda: call("x:Domain/get", {"ids": [domain(name)]})["list"][0]["dnsZoneFile"]  # noqa: E731
    entry = re.compile(r"^(\S+\._domainkey\.\S+?)\.? IN TXT (\(.*?\)|\".*?\")$", re.M | re.S)
    until(lambda: len(entry.findall(made())) >= 2, 60)
    return {key.lower(): "".join(re.findall(r'"(.*?)"', value)) for key, value in entry.findall(made())}


BEFORE = {}


def ask_dns(names):
    for node in ("target", "source"):
        at(node)
        BEFORE[node] = call("x:DnsResolver/get", {"ids": ["singleton"]})["list"][0]
        setup.resolver(td.GATEWAY)
        act("ReloadSettings")


def spam(names):
    print("\nHow strict the spam filter is, and allowed senders")
    acme = Company()
    ann, cleo = acme.ann, acme.cleo
    # What Stalwart loads from the internet has other rules; these give a known number of points.
    call("x:SpamSettings/set", {"update": {"singleton": {"spamFilterRulesUrl": None}}})
    setup.spam_rule("T_SURE", "Any", "contains_ignore_case(subject, 'suretest')", 20.0)
    for tag, points in (("NEAR", 3.5), ("OVER", 6.0)):
        setup.spam_rule(f"T_{tag}", "Any", f"contains_ignore_case(subject, '{tag.lower()}test')", points)
    names.texts |= {"good.test": f"v=spf1 ip4:{td.GATEWAY} -all", "worse.test": f"v=spf1 ip4:{td.GATEWAY} -all", "forged.test": "v=spf1 ip4:192.0.2.1 ~all"}
    acme.both("blocked", "|@worse.test|")
    acme.both("allowed", "|good@worse.test|@good.test|@forged.test|")
    names_of = f"|carla chief=chief@{acme.acme}|"
    act()

    def where(to, subject):
        look = lambda: [name for name in ("INBOX", '"Junk Mail"') if any(subject in str(one["Subject"]) for one in td.inbox(to, folder=name))]  # noqa: E731
        return (until(look, 15) or ["nowhere"])[0].strip('"')

    def goes(what, to, word, sender, wanted, **more):
        subject = f"{word} {some()}"
        check(f"{what}: taken", stranger(to, subject, sender, **more), "sent")
        check(" goes to", where(to, subject), wanted)

    plain = "news@shop.test"
    goes("normal, a little suspicious", ann, "NEARTEST", plain, "INBOX")
    goes("normal, over the limit", ann, "OVERTEST", plain, "Junk Mail")
    acme.both("spam", "strict")
    goes("strict, a little suspicious", ann, "NEARTEST", plain, "Junk Mail")
    goes("another company", cleo, "NEARTEST", plain, "INBOX")
    acme.both("spam", "gentle")
    goes("gentle, over the limit", ann, "OVERTEST", plain, "INBOX")
    goes("another company", cleo, "OVERTEST", plain, "Junk Mail")
    goes("gentle, surely junk", ann, "SURETEST", plain, "Junk Mail")
    acme.both("spam", None)
    goes("allowed and proven", ann, "SURETEST", "any@good.test", "INBOX")
    goes("the same for another company", cleo, "SURETEST", "any@good.test", "Junk Mail")
    goes("allowed but not proven", ann, "SURETEST", "any@forged.test", "Junk Mail")
    goes("allowed in the header, proven is only the envelope", ann, "SURETEST", "any@forged.test", "Junk Mail", envelope="any@good.test")
    goes("an address wins against its blocked domain, if proven", ann, "SURETEST", "good@worse.test", "INBOX")
    check("the others of this domain", stranger(ann, "x", "bad@worse.test"), BLOCKED)
    check("that address, proven for another domain", stranger(ann, "x", "good@worse.test", envelope="any@good.test"), BLOCKED)
    acme.both("junk-names", names_of)
    goes("a false name, for a company that wants it in the junk folder", ann, "hello", "Carla Chief <x@evil.test>", "Junk Mail")
    goes("the same from an allowed sender", ann, "hello", "Carla Chief <any@good.test>", "Junk Mail")
    goes("the right one", ann, "hello", f"Carla Chief <chief@{acme.acme}>", "INBOX")
    for tag in ("T_NEAR", "T_OVER", "T_SURE"):
        destroy("SpamRule", [one["id"] for one in all_of("SpamRule") if one["name"] == tag])
    act("ReloadSettings")


def servers(names):
    print("\nOne company on two mail servers")
    acme = Company()
    far, acme3 = f"far{RUN}.example", f"acme3{RUN}.example"
    ours, kid_number = f"|{acme.acme}|{acme.acme2}|{acme3}|", acme.number("kid")
    names.texts |= zone(acme.acme)

    def rest():
        put("company", dict.fromkeys((acme.acme, acme.acme2), ours))
        put("moved", {far: "target", acme3: "target"})
    rest()
    at("target")
    for address in (f"eva@{far}", f"evaboss@{far}", f"pat@{acme3}"):
        mailbox(address)
    eva_number = number(mailbox(f"eva@{far}"))
    put("moved", dict.fromkeys((acme.acme, acme.acme2, acme.other), "source"))
    put("company", {far: f"|{far}|", acme3: ours})
    put("footers", {far: "Far Ltd", f"html|{far}": "Far Ltd", f"all|{far}": "1", acme3: "Acme Ltd", f"html|{acme3}": "Acme Ltd"})
    put("copies", {far: f"|in{eva_number}=evaboss@{far}|out{eva_number}=evaboss@{far}|"})
    act()
    at("source")
    ann, bob, kid, boss = acme.ann, acme.bob, acme.kid, acme.boss
    eva, pat, evaboss = f"eva@{far}", f"pat@{acme3}", f"evaboss@{far}"

    def error_for(address, subject, host):
        """The server told the sender that it did not arrive."""
        return bool(until(lambda: [one for one in td.inbox(address, host) if "MAILER-DAEMON" in str(one["From"]).upper() and subject in one.as_string()], 25))

    subject = some()
    check("bob writes to eva on the other server", customer(bob, eva, subject), "sent")
    mail = into(eva, subject, TARGET)
    check("one footer, that of his company", (len(mail), footers(mail[0].as_string()) if mail else None), (1, (1, 0)))
    check("the signature is still right after the footer", bool(mail) and "dkim=pass" in str(mail[0]["Authentication-Results"]))
    check("one copy for each supervisor", (len(into(boss, subject)), len(into(evaboss, subject, TARGET))), (1, 1))
    subject = some()
    customer(eva, ann, subject, host=TARGET)
    mail = into(ann, subject)
    check("eva writes to ann: one footer, that of her company", (len(mail), footers(mail[0].as_string()) if mail else None), (1, (0, 1)))
    subject = some()
    customer(bob, pat, subject)
    mail = into(pat, subject, TARGET)
    check("inside the company, between the servers: no footer", bool(mail) and footers(mail[0].as_string()) == (0, 0))
    subject = some()
    check("the one for the inside writes to a colleague there", (customer(kid, pat, subject), len(into(pat, subject, TARGET))), ("sent", 1))
    subject = some()
    check("and gets mail from there", (customer(pat, kid, subject, host=TARGET), len(into(kid, subject))), ("sent", 1))
    check("but does not write to the other company there", customer(kid, eva), ONLY_OWN)
    subject = some()
    customer(eva, kid, subject, host=TARGET)
    check("eva writes to the one for the inside: an error message", (error_for(eva, subject, TARGET), td.arrived(kid, subject)), (True, []))
    acme.both("blocked", f"|{eva}|@worse.test|")
    subject = some()
    customer(eva, ann, subject, host=TARGET)
    check("eva is blocked: an error message", (error_for(eva, subject, TARGET), td.arrived(ann, subject)), (True, []))
    for what, to, sender in (("as anybody", kid, "st@shop.test"), ("as a colleague", kid, ann), ("who is blocked", ann, "a@worse.test")):
        subject = some()
        stranger(to, subject, sender, host=TARGET)
        time.sleep(4)
        check(f"a stranger {what} through the other server", td.arrived(to, subject), [])
    # A supervisor on the other server.
    acme.copies(f"|in{acme.number('bob')}={pat}|out{acme.number('bob')}={pat}|")
    subject = some()
    stranger(bob, subject)
    check("a supervisor on the other server gets what strangers write", (len(into(bob, subject)), len(into(pat, subject, TARGET))), (1, 1))
    subject = some()
    customer(bob, ann, subject)
    check("and what he writes", (len(into(ann, subject)), len(into(pat, subject, TARGET))), (1, 1))
    td.own_filter(kid, acme.ids["kid"], f'redirect "{eva}";')
    subject = some()
    customer(ann, kid, subject)
    time.sleep(4)
    check("a filter of the one for the inside to the other server", td.arrived(eva, subject, TARGET), [])
    check("its number did not change", kid_number, acme.number("kid"))


def taken(port):
    with socket.socket() as one:
        return one.connect_ex(("127.0.0.1", port)) == 0


def webmail():
    print("\nThe notice about a false name in the webmail")
    acme = Company()
    ann, name = acme.ann, f"{os.environ['MOVE_PREFIX']}webmail"
    # Below those that Linux gives to outgoing connections.
    port = next(port for port in range(28100, 32000, 2) if not (taken(port) or taken(port + 1)))
    stranger(ann, "Please pay", "Carla Chief <carla.chief@evil.test>", body="Text of Please pay\r\n", envelope="a@evil.test")
    stranger(ann, "Your order", "Shop <news@shop.test>", body="Text of Your order\r\n")
    for subject in ("Please pay", "Your order"):
        into(ann, subject)

    def start(key):
        subprocess.run(["docker", "rm", "-f", name], capture_output=True)
        here = f"{os.getcwd()}/infrastructure/webmail"
        with open(f"target/{name}-config/policy.json", "w") as file:
            file.write(POLICY)
        # As in infrastructure/compose/base.yml.
        subprocess.run(["docker", "run", "-d", "--name", name, "--network", f"{os.environ['MOVE_PREFIX']}net", "--memory", "1g", "--cpus", "1",
                        "-p", f"127.0.0.1:{port + 1}:3000", "--read-only", "--cap-drop", "ALL", "--tmpfs", "/tmp:mode=1777",
                        "--tmpfs", "/app/.next/cache:uid=1001,gid=1001,mode=0700", "--tmpfs", "/app/data:uid=1001,gid=1001,mode=0700",
                        "-e", f"JMAP_SERVER_URL=http://127.0.0.1:{port}", "-e", f"JMAP_INTERNAL_SERVER_URL=http://{SOURCE}:8080",
                        "-e", "ADMIN_CONFIG_DIR=/config", "-e", "ADMIN_CONFIG_READONLY=true", "-e", f"SESSION_SECRET={SECRET}",
                        "-e", "COOKIE_SECURE=false", "-e", "NO_THIRD_PARTY_TRAFFIC=true", "-e", "BULWARK_TELEMETRY=off", "-e", "BULWARK_UPDATE_CHECK=off",
                        "-e", "CONNECTOR_ENABLED=false", "-e", "STALWART_ADMIN_ACCESS=off", "-e", "STALWART_FEATURES=false",
                        "-e", "PLUGIN_DEV_DIR=/addons", "-e", "PLUGIN_SIGNING_KEY_FILE=/tmp/addons.key", "-e", f"ADDON_KEY={key}",
                        "-v", f"{here}/addon-key.sh:/addon-key.sh:ro", "-v", f"{here}/addons:/addons:ro",
                        "-v", f"{os.getcwd()}/target/{name}-config:/config:ro", "--entrypoint", "/addon-key.sh",
                        "resellermail/webmail:1.25.1", "docker-entrypoint.sh", "node", "server.js"], check=True, stdout=subprocess.DEVNULL)
        until(lambda: phones.open_page(f"http://127.0.0.1:{port + 1}/api/health/live"), 90)

    def new_key():
        made = subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-outform", "DER"], check=True, capture_output=True).stdout
        return base64.b64encode(made).decode()

    os.makedirs(f"target/{name}-config", exist_ok=True)
    try:
        start(new_key())
        browser = subprocess.Popen(["node", f"{HERE}/test-webmail-notice.mjs"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                                   env={**os.environ, "WHO": ann, "PASSWORD": td.PASSWORD, "WEBMAIL": f"http://127.0.0.1:{port + 1}",
                                        "MAIL": os.environ["MOVE_SOURCE_URL"], "PORT": str(port)})
        found = {}
        for line in browser.stdout:
            what, value = json.loads(line)
            if what in ("another key", "without a key"):
                start(new_key() if what == "another key" else "")
                browser.stdin.write("done\n")
                browser.stdin.flush()
            else:
                found[what] = value
        browser.wait()
        check("no error", found.get("error"), None)
        for where in ("phone", "wide", "after another key"):
            check(f"{where}: the notice is above the email with the false name", found.get(f"{where}: false name"))
            check(f"{where}: and not above another", found.get(f"{where}: another sender"), False)
        check("without a key the webmail works, without the notice", found.get("without a key: the email is there"))
        # It asks for its administration in any case, and the proxy refuses that as before.
        check("the add-on needs nothing that the proxy keeps closed", found.get("closed"), ["GET /api/admin/auth"])
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True)


def limits(on):
    """Of messages in an hour. The servers may belong to somebody who tests just these next."""
    for limit in all_of("MtaInboundThrottle"):
        call("x:MtaInboundThrottle/set", {"update": {limit["id"]: {"enable": on}}})


def begin():
    """Two servers as for test-delivery.py, with phones on one of them."""
    td.FOREIGN = {}
    td.prepare()
    os.environ["STALWART_PEER_CERTIFICATES"] = "any"
    for node in ("target", "source"):
        at(node)
        limits(False)
        environment = {**os.environ, "STALWART_NODE": node, "STALWART_PLATFORM_DOMAIN": f"{node}.test"}
        subprocess.run([sys.executable, f"{HERE}/stalwart_bootstrap.py", "sending"], check=True, env=environment, stdout=subprocess.DEVNULL)
        act()


def with_phones():
    """Opens ActiveSync. Not for this machine, from which the server would expect the protocol of
    the gateway then. The port needs a restart."""
    command = [sys.executable, f"{HERE}/stalwart_bootstrap.py", "phones", "on", f"{td.NET}.99"]
    subprocess.run(command, capture_output=True)
    subprocess.run(["docker", "restart", os.environ["MOVE_SOURCE_CONTAINER"]], check=True, capture_output=True)
    until(lambda: phones.open_page(os.environ["STALWART_URL"] + "/healthz/live"), 90)
    subprocess.run(command, check=True, capture_output=True)
    time.sleep(1)


PARTS = (compare, steps, broken, company, files, outside, inside, copies, footer, spam, servers, webmail)

if __name__ == "__main__":
    wanted = sys.argv[1:] or [one.__name__ for one in PARTS]
    if unknown := set(wanted) - {one.__name__ for one in PARTS}:
        sys.exit(f"{__doc__}\nunknown: {', '.join(unknown)}")
    began, ours = time.monotonic(), not os.path.exists(td.STATE)
    if ours:
        subprocess.run(["scripts/test-move-engine.sh", "up"], check=True)
    try:
        begin()
        if "company" in wanted:
            with_phones()
        names = None
        for one in PARTS:
            if one.__name__ in wanted:
                at("source")
                if one in (spam, servers):
                    if not names:
                        names = Names(td.GATEWAY)
                        names.start()
                        ask_dns(names)
                    one(names)
                else:
                    one()
    finally:
        if ours:
            subprocess.run(["scripts/test-move-engine.sh", "down"], check=True)
        else:
            for node in ("target", "source"):
                at(node)
                limits(True)
                if node in BEFORE:
                    settings = {key: value for key, value in BEFORE[node].items() if key != "id"}
                    call("x:DnsResolver/set", {"update": {"singleton": settings}})
                act()
    print(f"\n{time.monotonic() - began:.0f} s")
    if td.failed:
        sys.exit(f"{len(td.failed)} failed: " + "; ".join(td.failed))
