#!/usr/bin/env python3
"""First-time setup of a mail node through Stalwart's management API.

init        completes bootstrap mode: PostgreSQL store, host name, log output
relay       development only: sends all outside mail to the host given as
            HOST:PORT, so that test mail never leaves the machine
dns         development only: asks the DNS server with the given address, and
            delivers to the domains it knows as in reality
limits      limits how many recipients a sender reaches, and how much forwarded mail
            leaves for one domain: STALWART_FORWARDED_PER_HOUR (1000)
sending     refuses a sender in a message that is not the mailbox itself or one of its
            aliases, applies the rules of each company, answers mail to closed mailboxes with an error at once, ends every
            connection that hands in mail after 10 minutes, and opens port 587 beside 465
own-domain  gives the signing keys of the platform's own domain names that no other
            server uses. With an address, mail for postmaster@ and abuse@ there,
            and for "postmaster" without a domain, goes to it
session-limit  prints after how many seconds the server ends a connection that hands in
            mail, or "unknown". Needs only the provisioning key, in STALWART_KEY
rules       prints the number of the rules for what people send, and "ok", or what is missing of
            them. Needs only the provisioning key, in STALWART_KEY
busy-times  prints whether people see when others are busy, "on" or "off". Needs only the
            provisioning key, in STALWART_KEY
own-keys    prints the DNS records of these keys, as NAME=VALUE. Needs only the
            provisioning key, in STALWART_KEY
events      reports sign-ins and sent mail to the address given, that of
            /hooks/mail-events/<name of the server> of the monitoring worker.
            Reads the secret of these reports from STALWART_EVENT_SECRET
mail-log    reports what became of each message, and sign-ins, to the address given, that
            of /hooks/mail-log/<name of the server>. With the same secret
visitors    opens port 8081 for the gateway of the webmail, whose address is given: it
            says there which address a visitor has. Needs a restart
phones      closes the addresses of Microsoft Exchange, and with "on" opens one of them,
            ActiveSync, for the gateway whose address is given: phones on|off ADDRESS. It is
            reached only on port 8082, which needs a restart, and only the gateway decides whose
            phone comes in. "off" turns all of Exchange off
reports     takes in complaints and DMARC reports at the address given, or none
            without one. An address in the domain of the platform is created
bans        takes the address of webmail users from the reverse proxy, gives
            bans an end, and never bans the given addresses and networks
peers       makes the other mail servers known, each given as
            NAME=HOST=ADDRESS[,ADDRESS]: passes mail for moved domains on to
            them, and neither bans nor slows them down. Always after relay and
            dns. The certificate of HOST must be valid, except with
            STALWART_PEER_CERTIFICATES=any
resolver    asks the DNS server with the given address, and no other
certificate installs a certificate from the PEM files CERTIFICATE KEY
own-certificate  lets the server get its certificate itself, and renew it: ZONE at
            Cloudflare in which it proves that the names are ours, TOKEN-FILE with the
            token for it as the server sees the file, the name of the server, and more
            names. Waits until the certificate is there. Starts a new attempt if the
            last one has failed. Reads ACME_DIRECTORY and ACME_EMAIL. Never beside
            `certificate`, which removes all others
webmail     lets the webmail sign people in who use a second step
metrics     offers figures at /metrics/prometheus to who knows the password in
            STALWART_METRICS_PASSWORD, and only those
create-keys creates the control-plane service account and its API keys, and
            prints them as NAME=secret lines; everything that gave access to
            the account before stops working
create-move-keys creates the two accounts of the move worker, each with one key, the
            same way. They work only from the given addresses and networks
            and open every mailbox
create-import-keys creates the account of the import worker with its key, the same way. The
            key works only from the given addresses and networks. It adds and searches
            mail in every mailbox, and can neither open, change nor delete it
create-absence-keys creates the account for automatic replies with its key, the same way. The
            key works only from the given addresses and networks. It sets the automatic reply
            of every mailbox and says which filters run. It can neither open nor send mail, nor
            write a filter. Exchange may be on only with the rule of `phones`: docs/11
new-imap-numbers only after the database of this server was restored, and before
            anybody signs in: mail programs would take new messages for lost
            ones with the same number. They load all mailboxes anew. Restart
            the server afterwards

All can be repeated. The server applies them when it restarts, and all but init
already when it reloads its settings (x:Action ReloadSettings). Reads
STALWART_URL, STALWART_RECOVERY_PASSWORD, and STALWART_NODE, the name of the
server (node01). With STALWART_CONTAINER it asks from inside that container, for a
server that this machine cannot reach. For init also STALWART_HOSTNAME, STALWART_PLATFORM_DOMAIN,
STALWART_DB_HOST and STALWART_DB_PORT.
"""

import base64
import datetime
import ipaddress
import json
import os
import re
import secrets
import subprocess
import sys
import time
import urllib.error
import urllib.request

NODE = os.environ.get("STALWART_NODE", "node01")
DOMAIN = os.environ.get("STALWART_PLATFORM_DOMAIN", "platform.test")
HOSTNAME = os.environ.get("STALWART_HOSTNAME", f"mail.{DOMAIN}")
SERVICE_ACCOUNT = "svc-control-plane"
ACCOUNT_DESCRIPTION = "ResellerMail control plane"


HOUR = 60 * 60 * 1000
# Lists that the control plane keeps (crates/mail-engine/src/stalwart.rs):
# `elsewhere`      domains here whose public MX is not ours yet. Mail that others here send
#                  to them goes to that MX, as mail from anywhere does. People without a
#                  mailbox here get theirs there too, also from their colleagues. What comes
#                  in through port 25 stays here, so nothing circles if the MX is ours.
# `quiet-domains`  nobody can send with their addresses yet
# `lists`          mailing lists, with the domains whose people may write to them, or "*"
# `everyone`       lists of which every mailbox is a member. No rule asks for it, so it is not in
#                  KEPT: it tells a platform that was restored what it had forgotten.
# `doors`          for each name of a list, the hidden name under which the server has it
#
# Rules of a company for its mail. All have one value for each domain of a company, so that a
# thousand companies are a thousand entries: a change loads all of them again.
# `company`    all domains of the company, "|a.test|a2.test|". A domain that is not here has no
#              rules, and nothing below is asked.
# `footers`    text under what leaves the company; "html|domain" -> the same as HTML, escaped;
#              "all|domain" -> "1" if it also goes under mail inside the company
# `kinds`      endings of files that nobody gets or sends, "|exe|js|"
# `blocked`    senders, "|person@bad.example|@worse.example|"
# `allowed`    the same; an address wins against a blocked domain, if it is proven
# `names`      one line for each name: "ann director|ann@a.test|ann@home.example|"
# `junk-names` "|ann director=ann@a.test|ann director=ann@home.example|", lower case, only for a
#              company that wants false names in the junk folder
# `inside`     mailboxes that are only for mail inside the company: the number of each (what
#              account_id says) and each of its addresses, "|17|ann@a.test|"
# `copies`     who gets copies of the mail of whom, by number: "|in17=boss@a.test,chief@a.test|out17=boss@a.test|"
# `spam`       "strict" or "gentle"
KEPT = ("elsewhere", "quiet-domains", "lists", "doors", "company", "footers", "kinds", "blocked",
        "allowed", "names", "junk-names", "inside", "copies", "spam")
# The hidden names begin with this, also in crates/mail-engine/src/stalwart.rs.
HIDDEN = "resellermail-list-"
# For the route of a message. An error message about something that was sent from here
# belongs into the mailbox here.
SENT_ELSEWHERE = (
    "key_exists('elsewhere', rcpt_domain) && source != 'unauthenticated' && source != 'dmarc_pass'"
    " && (!is_local_address(rcpt) || (source != 'dsn' && sender_domain != rcpt_domain))"
)
# For a recipient at the time when somebody signed in writes to him.
LEAVES = (
    "(!is_local_domain(rcpt_domain) || (key_exists('elsewhere', rcpt_domain)"
    " && !is_empty(authenticated_as) && sender_domain != rcpt_domain))"
)
# Naming the recipient makes the server count each of them, not only messages.
SIGNED_IN = "!is_empty(authenticated_as) && !is_empty(rcpt)"
# Recipients: description, keys, condition, count, period in milliseconds.
# "authenticatedAs" is the account and not the address, so aliases share a limit.
LIMITS = (
    ("ResellerMail: mailbox per hour", ["authenticatedAs"], SIGNED_IN, 100, HOUR),
    ("ResellerMail: mailbox per day", ["authenticatedAs"], SIGNED_IN, 500, 24 * HOUR),
    ("ResellerMail: domain per hour", ["senderDomain"], SIGNED_IN, 1000, HOUR),
    # Stalwart's own rule, by its name. It also counts mail to our mailboxes,
    # where all senders at gmail.com together reach 25 an hour soon, and so do
    # the alerts and scanners of a company. There the next one applies.
    (
        "Sender address to recipient throttle",
        ["senderDomain", "rcpt"],
        LEAVES,
        25,
        HOUR,
    ),
    (
        "ResellerMail: domain to one mailbox per hour",
        ["senderDomain", "rcpt"],
        f"!{LEAVES}",
        500,
        HOUR,
    ),
    # One message to a list becomes up to 505, and counts as one above. All its names share
    # this: RECIPIENT_RULE has put the hidden one in their place.
    ("ResellerMail: one list per hour", ["rcpt"], f"starts_with(rcpt, '{HIDDEN}')", 30, HOUR),
)
# Without a limit, one forwarding address that receives a lot of junk costs all
# customers their good name with the large providers. All share it, for each domain of
# recipients. What is above it waits, for three days at most.
FORWARDED = (
    "(source == 'unauthenticated' || source == 'dmarc_pass' || source == 'autogenerated')"
    " && (!is_local_domain(rcpt_domain)"
    " || (source == 'autogenerated' && key_exists('elsewhere', rcpt_domain)))"
    # Between our servers: mail for a domain that has just moved.
    " && !key_exists('moved', rcpt_domain)"
)
# What crates/abuse/src/events.rs reads. An unknown name makes the server refuse all.
EVENTS = """
auth.success auth.failed queue.authenticated-message-queued smtp.mailbox-does-not-exist
smtp.rate-limit-exceeded delivery.dsn-perm-fail telemetry.metrics-collected
""".split()
# For "Where is my email?" and the list of sign-ins, crates/mail-log. A webhook of its own: at
# most 65,536 reports wait in memory for each, and these are many. They must not push out
# those that find a stolen mailbox.
LOG_EVENTS = """
auth.success auth.failed auth.mfa-required security.unauthorized security.ip-unauthorized
queue.authenticated-message-queued queue.message-queued queue.autogenerated-queued
queue.dsn-queued queue.rescheduled
delivery.dsn-success delivery.dsn-perm-fail delivery.dsn-temp-fail delivery.rcpt-to-rejected
delivery.message-rejected delivery.mail-from-rejected delivery.ehlo-rejected
delivery.greeting-failed delivery.connect-error delivery.mx-lookup-failed
delivery.ip-lookup-failed delivery.start-tls-error
message-ingest.ham message-ingest.spam message-ingest.duplicate limit.quota
smtp.rcpt-to smtp.mailbox-does-not-exist sieve.send-message sieve.action-reject
telemetry.metrics-collected telemetry.webhook-error server.startup
""".split()
# Failures of one address, or for one mailbox, before the address is banned, and
# for how long. Bans apply to all protocols and to everybody behind the address,
# so a phone that keeps trying an old password must not lock out its office.
BANS = {
    "authBan": (100, HOUR, HOUR),
    # Mail to addresses that do not exist.
    "abuseBan": (100, HOUR, HOUR),
    # Connections that do nothing.
    "loiterBan": (150, HOUR, HOUR),
    # Asking for paths like /wp-login.php bans at the first request.
    "scanBan": (30, HOUR, HOUR),
}


def call(method, arguments):
    """One JMAP method call as the recovery administrator, or with STALWART_KEY."""
    if key := os.environ.get("STALWART_KEY"):
        access = f"Bearer {key}"
    else:
        user = f"recovery:{os.environ['STALWART_RECOVERY_PASSWORD']}".encode()
        access = "Basic " + base64.b64encode(user).decode()
    url = os.environ["STALWART_URL"].rstrip("/") + "/jmap/"
    body = json.dumps(
        {
            "using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [[method, arguments, "0"]],
        }
    )
    headers = {
        "Content-Type": "application/json",
        "Authorization": access,
    }
    if container := os.environ.get("STALWART_CONTAINER"):
        answer = ask_inside(container, url, headers, body)
    else:
        request = urllib.request.Request(url, body.encode(), headers)
        # The node is always local or on a private network: never use a proxy.
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(request, timeout=90) as response:
            answer = response.read()
    name, result, _ = json.loads(answer)["methodResponses"][0]
    failures = [
        result[k] for k in ("notCreated", "notUpdated", "notDestroyed") if result.get(k)
    ]
    if name == "error" or failures:
        sys.exit(f"{method} failed: {json.dumps(failures or result)}")
    return result


def ask_inside(container, url, headers, body):
    # Through the input, because everybody on the machine can read arguments. A JSON string
    # is also one for curl.
    lines = [f"header = {json.dumps(f'{name}: {value}')}" for name, value in headers.items()]
    lines += [f"data = {json.dumps(body)}", f"url = {json.dumps(url)}"]
    command = ["docker", "exec", "-i", container, "curl", "-fsS", "-m", "90", "-K", "-"]
    done = subprocess.run(command, input="\n".join(lines).encode(), stdout=subprocess.PIPE)
    if done.returncode:
        sys.exit(f"no answer from {container}")
    return done.stdout


def init():
    if call("x:Bootstrap/get", {"ids": ["singleton"]})["notFound"]:
        print("already bootstrapped")
        return
    call(
        "x:Bootstrap/set",
        {
            "update": {
                "singleton": {
                    "defaultHostname": HOSTNAME,
                    "defaultDomain": DOMAIN,
                    "requestTlsCertificate": False,
                    "generateDkimKeys": True,
                    "dataStore": {
                        "@type": "PostgreSql",
                        "host": os.environ.get("STALWART_DB_HOST", "postgres"),
                        "port": int(os.environ.get("STALWART_DB_PORT", "5432")),
                        "database": f"stalwart_mail_{NODE}",
                        "authUsername": f"stalwart_{NODE}",
                        "authSecret": {
                            "@type": "EnvironmentVariable",
                            "variableName": "STALWART_DB_PASSWORD",
                        },
                    },
                    "tracer": {
                        "@type": "Stdout",
                        "enable": True,
                        "level": "info",
                        "ansi": False,
                    },
                }
            }
        },
    )
    print("bootstrapped")


def every(kind, **wanted):
    """The IDs of all objects, or of those with these properties. The pages overlap, so that
    none is missed when others go at the same moment."""
    ids = {}
    while True:
        question = {"filter": wanted, "position": max(0, len(ids) - 50), "limit": 500}
        page = call(f"x:{kind}/query", question)["ids"]
        if not page or ids.keys() >= set(page):
            return list(ids)
        ids.update(dict.fromkeys(page))


def all_of(kind, **wanted):
    """The objects themselves. Never ask for all with `"ids": None`: the server shows the first
    500 then, and does not say that there are more."""
    ids, found = every(kind, **wanted), []
    for start in range(0, len(ids), 500):
        found += call(f"x:{kind}/get", {"ids": ids[start : start + 500]})["list"]
    return found


def destroy(kind, ids):
    """The server takes 500 changes at a time."""
    for start in range(0, len(ids), 500):
        call(f"x:{kind}/set", {"destroy": ids[start : start + 500]})


def keep_entry(namespace, key, value):
    """An entry of a list, if it is not there yet."""
    if key not in {entry["key"] for entry in all_of("MemoryLookupKeyValue", namespace=namespace)}:
        new = {"namespace": namespace, "key": key, "value": value, "isGlobPattern": False}
        call("x:MemoryLookupKeyValue/set", {"create": {"new": new}})


def provide(kind, name, value, by="name", **only_new):
    """Creates the object that `by` finds under this name, or changes it."""
    known = all_of(kind)
    found = [entry["id"] for entry in known if entry[by] == name]
    if found:
        call(f"x:{kind}/set", {"update": {found[0]: value}})
    else:
        call(f"x:{kind}/set", {"create": {"new": {by: name, **only_new, **value}}})


def relay(target):
    host, port = target.rsplit(":", 1)
    route = {
        "description": "Development: outside mail goes to a mail catcher",
        "host": host,
        "port": int(port),
        "implicitTls": False,
        "allowInvalidCerts": True,
    }
    # The server uses "default" if it cannot find out where a message goes, for
    # example while DNS does not answer. Nothing may leave the machine then.
    for name in ("relay", "default"):
        provide("MtaRoute", name, route, **{"@type": "Relay"})
    call(
        "x:MtaOutboundStrategy/set",
        {"update": {"singleton": {"route": routes(HERE, otherwise="'relay'")}}},
    )
    print("outside mail goes to", target)


def routes(*rules, otherwise):
    match = {str(i): {"if": a, "then": b} for i, (a, b) in enumerate(rules)}
    return {"match": match, "else": otherwise}


HERE = ("is_local_domain(rcpt_domain)", "'local'")


def dns(address):
    server = {"address": address, "port": 53, "protocol": "udp"}
    resolver = {"@type": "Custom", "servers": {"0": server}}
    call("x:DnsResolver/set", {"update": {"singleton": resolver}})
    known = ("!is_empty(dns_query(rcpt_domain, 'mx'))", "'mx'")
    strategy = {
        "route": routes(HERE, known, otherwise="'relay'"),
        # The certificates here are our own.
        "tls": {"match": {}, "else": "'invalid-tls'"},
    }
    call("x:MtaOutboundStrategy/set", {"update": {"singleton": strategy}})
    # The server loads the rules of its spam filter from GitHub. Tests must not
    # depend on that, so they get the few scores they need, with the same values.
    call("x:SpamSettings/set", {"update": {"singleton": {"spamFilterRulesUrl": None}}})
    for tag, score in (("SPF_FAIL", 1.0), ("DMARC_POLICY_REJECT", 4.0), ("GTUBE_TEST", 100.0)):
        provide("SpamTag", tag, {"score": score}, by="tag", **{"@type": "Score"})
    # If the rules are there already: names under .test and .example do not exist in
    # the internet, and our addresses here have no name. Together that means junk.
    for tag in ("FROM_INVALID", "ENV_FROM_INVALID", "HELO_NOT_FQDN", "RDNS_NONE"):
        provide("SpamTag", tag, {"score": 0.0}, by="tag", **{"@type": "Score"})
    print("mail goes to the servers that", address, "names")


def limits():
    known = all_of("MtaInboundThrottle")
    ids = {entry["description"]: entry["id"] for entry in known}
    for description, keys, condition, count, period in LIMITS:
        limit = {
            "enable": True,
            "description": description,
            "key": {key: True for key in keys},
            "match": {"else": condition},
            "rate": {"count": count, "period": period},
        }
        if description in ids:
            call("x:MtaInboundThrottle/set", {"update": {ids[description]: limit}})
        else:
            call("x:MtaInboundThrottle/set", {"create": {"new": limit}})
    forwarded = {
        "enable": True,
        "key": {"rcptDomain": True},
        "match": {"else": FORWARDED},
        "rate": {"count": int(os.environ.get("STALWART_FORWARDED_PER_HOUR") or 1000), "period": HOUR},
    }
    name = "ResellerMail: forwarded mail to one domain per hour"
    provide("MtaOutboundThrottle", name, forwarded, by="description")
    print("sending is limited")


# The control plane asks for this number before it uses what needs these rules: RULES in
# crates/mail-engine/src/engine.rs. In the rules themselves, so that an older version of this
# script, run again after a way back, takes it away with them. Raise it when a rule changes
# in a way that something depends on.
RULES = 4
NUMBERED = f"# ResellerMail rules {RULES}\n"

# Runs for mail of people who are signed in, also from the webmail. `Resent-From` and
# `Resent-Sender` belong to mail that somebody passes on. Mail programs show
# this sender, and providers check it, while the server itself looks only at the one of
# the envelope: that is one of the person, or of a shared mailbox of the person. So whoever
# is named in the message is right if it is the same address, or the one of the sign-in.
# Otherwise it has to be another address of the person. `account_id` follows a catch-all, and then every unused name
# belongs to whoever gets that mail. "wild" finds that out.
#
# The temporary refusal comes first, because an error at run time ends the
# script and what was decided until then counts. A lookup that failed gives no number.
#
# The exception is the server itself: it reminds people of appointments, from an address
# that nobody has, and only the owner of the calendar gets it.
NOBODY = "nobody.7f3a9c1e5b@"


def named_too(name, header):
    """A header that may be there once, with an address that may be used."""
    return f"""let "{name}_count" "count(header.{header}[*].addr[*])";
if eval "{name}_count > 0" {{
    let "x" "to_lowercase(header.{header}.addr)";
    let "x_owner" "account_id(x)";
    let "x_wild" "account_id('{NOBODY}' + email_part(x, 'domain'))";
    let "known" "known && is_number(x_owner) && is_number(x_wild)";
    let "right" "right && {name}_count == 1 && (x == sent_as || x == login || (x_owner == me && x_wild != me))";
}}
"""


NEEDS = ('require ["variables", "envelope", "reject", "copy", "mime", "foreverypart", "replace",'
         ' "extracttext", "vnd.stalwart.expressions", "vnd.stalwart.while"];\n')

# A script that ends with an error lets the message pass, as it came. Only a refusal from
# before counts then, and that one cannot be taken back for a message that the script changed
# (crates/smtp/src/scripts/event_loop.rs). So where a footer may be added, the script gives the
# message this sender first and the right one at the end. A quota of the queue with room for
# nothing refuses what still has it: "452 4.3.1", so the mail program tries again.
UNCHECKED = "unchecked@sender.invalid"
QUOTA = "ResellerMail: a sender that was not checked"
QUOTA_VALUE = {"enable": True, "key": {}, "match": {"match": {}, "else": f"sender == '{UNCHECKED}'"},
               "size": 1}
LATER = 'reject "451 4.3.0 The sender could not be checked. Please try again in a few minutes.";'

# The same questions as in number 3. Only what follows from the answers is written down in
# "ok" first, because more rules come after it.
CHECK = f"""let "login" "to_lowercase(env.authenticated_as)";
let "me" "account_id(login)";
let "through" "account_id(sent_as)";
let "addr" "to_lowercase(header.from.addr)";
let "from" "account_id(addr)";
let "wild" "account_id('{NOBODY}' + email_part(addr, 'domain'))";
let "known" "is_number(me) && me >= 0 && is_number(from) && is_number(wild) && is_number(through)";
let "right" "count(header.from[*].addr[*]) == 1 && (addr == sent_as || addr == login || (from == me && wild != me))";
{named_too("sender", "sender")}{named_too("again", "resent-from")}{named_too("others", "resent-sender")}"""
CHECK += """let "ok" "0";
if eval "known" {
    if eval "key_exists('quiet-domains', email_part(addr, 'domain')) || key_exists('quiet-domains', sent_at)" {
        reject "550 5.7.1 Mail from this domain cannot be sent yet. First its DNS records have to be set, as the customer portal shows them.";
        stop;
    } elsif eval "right && from >= 0 && has_permission(from, 'emailSend') && has_permission(through, 'emailSend')" {
        let "ok" "1";
    } elsif eval "sender_count == 0 && count(header.from[*].addr[*]) == 1 && count(envelope.to) == 1 && account_id(envelope.to) == me && header.from.addr == 'calendar-notification@' + email_part(env.authenticated_as, 'domain')" {
        let "ok" "1";
    } else {
        reject "550 5.7.1 The sender must be the address of your mailbox or one of its aliases. Please correct it in your mail program.";
        stop;
    }
}
if eval "ok != 1" {
    """ + LATER + """
    stop;
}
"""


# A refusal by a rule names both sides at its end. It is all that the mail log gets to know of the
# message (crates/mail-log/src/refusal.rs), and both sides know it already.
#
# Parts that both directions share. "at" is the list of domains that get the message, "own"
# the domains of the sender's company, "who" the domain of somebody signed in.
LIST_OF = """let "at" "dedup(email_part(envelope.to, 'domain'))";
let "at_count" "count(at)";
let "to_count" "count(envelope.to)";
"""
# The members of a list and of a forwarding address are here already, not its own name.
INSIDE_TO = """let "i" "0";
while "i < at_count" {
    let "d" "at[i]";
    let "i" "i + 1";
    let "walled" "key_get('inside', d)";
    if eval "!is_empty(walled)" {
        let "j" "0";
        while "j < to_count" {
            let "r" "envelope.to[j]";
            let "j" "j + 1";
            if eval "email_part(r, 'domain') == d" {
                let "number" "account_id(r)";
                if eval "!is_number(number)" {
                    reject "451 4.3.0 The recipients could not be checked. Please try again in a few minutes.";
                    stop;
                }
                if eval "contains(walled, '|' + number + '|') && (is_empty(who) || !contains(key_get('company', d), '|' + who + '|'))" {
                    reject "550 5.7.1 Somebody among the recipients gets mail only from people of the own organisation. (${by}> to <${r}>)";
                    stop;
                }
            }
        }
    }
}
"""
# An allowed address wins against a blocked domain, if it is proven.
BLOCKED = """let "addr_at" "email_part(addr, 'domain')";
let "i" "0";
while "i < at_count && !is_empty(addr)" {
    let "no" "key_get('blocked', at[i])";
    if eval "contains(no, '|' + addr + '|') || (contains(no, '|@' + addr_at + '|') && !(proven && contains(key_get('allowed', at[i]), '|' + addr + '|')))" {
        reject "550 5.7.1 The organisation of the recipient does not accept mail from you. (${by}> to <${envelope.to[0]}>)";
        stop;
    }
    let "i" "i + 1";
}
"""
KINDS = """let "i" "0";
while "i < at_count" {
    let "kinds" "kinds + key_get('kinds', at[i])";
    let "i" "i + 1";
}
if eval "!is_empty(kinds)" {
    let "parts" "0";
    foreverypart {
        let "parts" "parts + 1";
        if eval "parts > 500" {
            reject "550 5.7.1 This message has too many parts.";
            stop;
        }
        let "file" "to_lowercase(attachment_name())";
        let "n" "0";
        # Windows leaves dots and spaces at the end of a name away.
        while "n < 50 && (ends_with(file, '.') || ends_with(file, ' '))" {
            let "file" "trim(file)";
            if eval "ends_with(file, '.')" {
                let "file" "strip_suffix(file, '.')";
            }
            let "n" "n + 1";
        }
        if eval "contains(file, '.') && contains(kinds, '|' + rsplit(file, '.')[0] + '|')" {
            let "file" "substring(file, 0, 100)";
            reject "550 5.7.1 Files of this kind are not accepted here: ${file} (${by}> to <${envelope.to[0]}>)";
            stop;
        }
    }
}
"""
# Only adds a header, outside of the message, so the signature of the sender stays valid.
# Words in any order, so "Director, Ann" is the same name as "Ann Director".
# The empty word is there on both sides, so two spaces make no difference.
WORDS = "sort(dedup(split(unicode_skeleton(to_lowercase({})), ' ') + ''), true)"
NAMES = """let "called" "header.from.name";
let "turned" "split_once(called, ',')";
if eval "count(turned) == 2" {
    let "called" "turned[1] + ' ' + turned[0]";
}
let "called" \"""" + WORDS.format("called") + """\";
let "i" "0";
while "i < at_count && !is_empty(header.from.name)" {
    let "lines" "split(key_get('names', at[i]), '\\n')";
    let "line_count" "count(lines)";
    let "i" "i + 1";
    let "j" "0";
    while "j < line_count" {
        let "line" "lines[j]";
        let "j" "j + 1";
        if eval "!is_empty(line) && """ + WORDS.format("split(line, '|')[0]") + """ == called && !contains(line, '|' + to_lowercase(header.from.addr) + '|')" {
            let "x" "add_header('X-Resellermail-Warning', 'name')";
            let "i" "at_count";
            let "j" "line_count";
        }
    }
}
"""
# The last of all: a copy leaves also if the script refuses afterwards.
COPIES = """let "i" "0";
while "i < at_count" {
    let "d" "at[i]";
    let "i" "i + 1";
    let "watched" "key_get('copies', d)";
    if eval "!is_empty(watched)" {
        let "j" "0";
        while "j < to_count" {
            let "r" "envelope.to[j]";
            let "j" "j + 1";
            if eval "email_part(r, 'domain') == d" {
                let "found" "split_once(watched, '|in' + account_id(r) + '=')";
                if eval "count(found) == 2" {
                    let "copies" "copies + ',' + split(found[1], '|')[0]";
                }
            }
        }
    }
}
if eval "!is_empty(copies)" {
    let "them" "dedup(split(copies, ','))";
    let "them_count" "count(them)";
    let "i" "0";
    while "i < them_count && i <= 20" {
        let "boss" "them[i]";
        let "boss_number" "account_id(boss)";
        let "i" "i + 1";
        let "has" "0";
        let "j" "0";
        while "j < to_count && has == 0" {
            if eval "envelope.to[j] == boss || (is_number(boss_number) && boss_number >= 0 && account_id(envelope.to[j]) == boss_number)" {
                let "has" "1";
            }
            let "j" "j + 1";
        }
        if eval "!is_empty(boss) && has == 0" {
            redirect :copy :notify "NEVER" "${boss}";
        }
    }
}
"""

# Never on something signed or encrypted, at any depth. A text of more than 2 MB
# stays as it is: the memory for a script is 32 MB, and nobody can change that.
FOOTER = """let "leaves" "key_exists('footers', 'all|' + sent_at)";
let "i" "0";
while "i < at_count" {
    if eval "!contains(own, '|' + at[i] + '|')" {
        let "leaves" "1";
    }
    let "i" "i + 1";
}
let "sealed" "0";
if eval "!is_empty(foot) && leaves" {
    let "parts" "0";
    foreverypart {
        let "parts" "parts + 1";
        if anyof(header :mime :contains "Content-Type" ["multipart/signed", "encrypted", "pkcs7"], eval "parts > 500") {
            let "sealed" "1";
            break;
        }
    }
    let "plain_done" "0";
    let "html_done" "0";
    foreverypart {
        if eval "sealed == 0 && !is_attachment() && is_body() && mime_part_len() < 2000000" {
            if allof(header :mime :contains "Content-Type" "text/html", eval "html_done == 0") {
                let "text" "part.text";
                let "html_done" "1";
                let "ends" "rsplit_once(text, '</body>')";
                let "html" "key_get('footers', 'html|' + sent_at)";
                if eval "count(ends) == 2" {
                    let "text" "ends[0] + '<hr><div>' + html + '</div></body>' + ends[1]";
                } else {
                    let "text" "text + '<hr><div>' + html + '</div>'";
                }
                replace :mime "Content-Type: text/html; charset=utf-8\\r\\n\\r\\n${text}\\r\\n";
            } elsif allof(not header :mime :contains "Content-Type" ["text/html", "text/calendar"], eval "plain_done == 0") {
                extracttext "text";
                let "plain_done" "1";
                let "flowed" "''";
                if header :mime :contains "Content-Type" "format=flowed" {
                    let "flowed" "'; format=flowed'";
                }
                if eval "!contains(text, '-----BEGIN PGP')" {
                    replace :mime "Content-Type: text/plain; charset=utf-8${flowed}\\r\\n\\r\\n${text}\\r\\n-- \\r\\n${foot}\\r\\n";
                }
            }
        }
    }
}
"""

SENDER_RULE = (
    NUMBERED + NEEDS
    + f"""let "sent_as" "to_lowercase(envelope.from)";
let "sent_at" "email_part(sent_as, 'domain')";
let "foot" "key_get('footers', sent_at)";
if eval "is_empty(foot)" {{
    {LATER}
}} else {{
    set "envelope.from" "{UNCHECKED}";
}}
"""
    + CHECK + LIST_OF
    + """let "own" "key_get('company', sent_at)";
let "ruled" "!is_empty(own)";
let "i" "0";
while "i < at_count && !ruled" {
    let "ruled" "key_exists('company', at[i])";
    let "i" "i + 1";
}
if eval "ruled" {
    let "by" "'sent by <' + login";
    let "who" "email_part(login, 'domain')";
    let "i" "0";
    let "walled" "contains(key_get('inside', who), '|' + me + '|') || contains(key_get('inside', sent_at), '|' + through + '|')";
    let "home" "key_get('company', who)";
    while "i < at_count && walled" {
        if eval "!contains(home, '|' + at[i] + '|')" {
            reject "550 5.7.1 You can write only to people of your organisation. (${by}> to <${envelope.to[0]}>)";
            stop;
        }
        let "i" "i + 1";
    }
    let "proven" "1";
    """ + BLOCKED + INSIDE_TO + """let "kinds" "key_get('kinds', sent_at)";
    """ + KINDS + """if eval "is_empty(own)" {
        """ + NAMES + """}
    """ + FOOTER + """let "copies" "''";
    let "found" "split_once(key_get('copies', who), '|out' + me + '=')";
    if eval "count(found) == 2" {
        let "copies" "split(found[1], '|')[0]";
    }
    let "found" "split_once(key_get('copies', sent_at), '|out' + through + '=')";
    if eval "count(found) == 2" {
        let "copies" "copies + ',' + split(found[1], '|')[0]";
    }
    """ + COPIES + """}
if eval "!is_empty(foot)" {
    set "envelope.from" "${sent_as}";
}
keep;
"""
)

# Mail without a sign-in. What a colleague sends through another one of our servers counts as
# such, unless that server says that it came from a stranger (JUDGED).
INCOMING_RULE = (
    NUMBERED + NEEDS + LIST_OF
    + """let "ruled" "0";
let "i" "0";
while "i < at_count && !ruled" {
    let "ruled" "key_exists('company', at[i])";
    let "i" "i + 1";
}
if eval "ruled" {
    reject "451 4.3.0 This message could not be checked. Please try again later.";
    let "by" "'from <' + to_lowercase(envelope.from)";
    let "who" "''";
    if eval "key_exists('nodes', env.remote_ip) && env.helo_domain != 'passed-on.invalid'" {
        let "who" "email_part(to_lowercase(envelope.from), 'domain')";
    }
    let "addr" "to_lowercase(header.from.addr)";
    let "proven" "env.dmarc.result == 'pass' || (env.spf.result == 'pass' && email_part(to_lowercase(envelope.from), 'domain') == email_part(addr, 'domain'))";
    """ + BLOCKED + INSIDE_TO + """let "kinds" "''";
    """ + KINDS + NAMES + """let "copies" "''";
    """ + COPIES + """}
keep;
"""
)

# What is new for one recipient. Before the questions of number 3, whose last step changes the
# recipient. "allowed" is asked again at the end of the message, where DMARC is known.
MORE = """let "to_at" "email_part(to, 'domain')";
let "sent_as" "to_lowercase(envelope.from)";
let "sent_at" "email_part(sent_as, 'domain')";
let "login" "to_lowercase(env.authenticated_as)";
if eval "key_exists('company', to_at) || (!is_empty(login) && (key_exists('company', sent_at) || key_exists('company', email_part(login, 'domain'))))" {
    let "by" "'sent by <' + login";
    if eval "is_empty(login)" {
        let "by" "'from <' + sent_as";
    }
    let "who" "email_part(login, 'domain')";
    if eval "is_empty(login) && key_exists('nodes', env.remote_ip) && env.helo_domain != 'passed-on.invalid'" {
        let "who" "sent_at";
    }
    let "no" "key_get('blocked', to_at)";
    if eval "!is_empty(no) && !is_empty(sent_as) && (contains(no, '|' + sent_as + '|') || (contains(no, '|@' + sent_at + '|') && !contains(key_get('allowed', to_at), '|' + sent_as + '|')))" {
        reject "550 5.7.1 The organisation of the recipient does not accept mail from you. (${by}> to <${to}>)";
        stop;
    }
    if eval "contains(key_get('inside', to_at), '|' + account + '|') && (is_empty(who) || !contains(key_get('company', to_at), '|' + who + '|'))" {
        reject "550 5.7.1 This mailbox gets mail only from people of its organisation. (${by}> to <${to}>)";
        stop;
    }
    if eval "!is_empty(login)" {
        let "walled" "contains(key_get('inside', who), '|' + account_id(login) + '|') || contains(key_get('inside', sent_at), '|' + account_id(sent_as) + '|')";
        if eval "walled && !contains(key_get('company', who), '|' + to_at + '|')" {
            reject "550 5.7.1 You can write only to people of your organisation. (${by}> to <${to}>)";
            stop;
        }
    }
}
"""

# Two domains in one message from outside, and one of them has rules: the sending server is asked
# to bring the rest in a second message (RFC 5321, 4.5.3.1.10). So no rule touches another company.
SPLIT_RULE = NUMBERED + """require ["reject"];
reject "452 4.5.3 Too many recipients: one organisation at a time, please.";
"""
SPLIT = (
    "is_empty(authenticated_as) && count(dedup(email_part(recipients, 'domain'))) > 1"
    " && (key_exists('company', rcpt_domain) || key_exists('company', email_part(recipients[0], 'domain')))"
    " && !contains(key_get('company', rcpt_domain), '|' + email_part(recipients[0], 'domain') + '|')"
)

# First of all routes: what leaves a mailbox that is for the inside only without the rules above,
# from a filter of its owner or as an absence message.
WALLED = (
    "source != 'authenticated' && contains(key_get('inside', sender_domain), '|' + sender + '|')"
    " && !contains(key_get('company', sender_domain), '|' + rcpt_domain + '|')"
)

# False names into the junk folder: a rule of the spam filter, because a script cannot choose the
# folder. It compares exactly (capitals aside), and knows no letters that only look alike.
_LIST = "key_get('junk-names', email_part(env_to[0], 'domain'))"
_NAME = "'|' + to_lowercase(from.name) + '='"
FALSE_NAME = (
    f"!is_empty(from.name) && contains({_LIST}, {_NAME})"
    f" && !contains({_LIST}, {_NAME} + to_lowercase(from) + '|')"
)

# How strict the spam filter is for a company, in points: five make a message junk.
STRICTNESS = (("RM_STRICT", "strict", 2.0), ("RM_GENTLE", "gentle", -2.0))
# Never into the junk folder, unless it is a false name. Only if the sender is proven: everybody
# can write an address that a company trusts.
_ALLOWED = "key_get('allowed', email_part(env_to[0], 'domain'))"
ALLOWED = (
    f"(contains({_ALLOWED}, '|' + to_lowercase(from) + '|') || contains({_ALLOWED}, '|@' + from.domain + '|'))"
    " && ($DMARC_POLICY_ALLOW || ($SPF_ALLOW && env_from.domain == from.domain))"
)


# Without this the server accepts mail to a closed mailbox and returns it later, to an
# address that is often forged. If the lookup of the account fails, that happens again.
# "name+x@" of a list would get past its limit, and nobody needs it.
#
# The server passes mail on by itself for forwarding addresses, for filters that people write,
# for absence messages and for errors. Nothing here is asked then, and a list would take mail
# from everybody, as often as they like. So the server has a list only under a hidden name,
# and what people write to is a name that is switched off. Only this rule leads from one to
# the other.
#
# After a move the old server still asks who may write to a list. Then it passes the mail on
# under the name that people know, because the new one accepts no other. But only when it has
# given up the domain: until then such a name is one that nobody has, and its mail would go to
# whoever gets the mail to unknown names. So until then the old server still asks the list
# itself for its members.
RECIPIENT_RULE = NUMBERED + f"""require ["variables", "envelope", "reject", "vnd.stalwart.expressions"];
let "to" "to_lowercase(envelope.to)";
let "base" "split(email_part(to, 'local'), '+')[0] + '@' + email_part(to, 'domain')";
let "writers" "key_get('lists', base)";
let "door" "key_get('doors', base)";
let "account" "account_id(to)";
{MORE}let "passed_on" "key_exists('moved', email_part(to, 'domain')) && !is_local_domain(email_part(to, 'domain'))";
if eval "starts_with(to, '{HIDDEN}')" {{
    reject "550 5.1.1 Mailbox does not exist.";
}} elsif eval "is_empty(writers) && account >= 0 && !has_permission(account, 'emailReceive')" {{
    reject "550 5.2.1 This mailbox does not accept mail.";
}} elsif eval "!is_empty(writers) && to != base" {{
    reject "550 5.1.1 Mailbox does not exist.";
}} elsif eval "!is_empty(writers) && writers != '*' && (is_empty(env.authenticated_as) || !contains(writers, '|' + email_part(env.authenticated_as, 'domain') + '|'))" {{
    reject "550 5.7.1 Only people of this organisation can write to this address.";
}} elsif eval "!is_empty(writers) && !passed_on && is_empty(door)" {{
    reject "451 4.3.0 This address is being set up. Please try again in a few minutes.";
}} elsif eval "!is_empty(writers) && !passed_on" {{
    set "envelope.to" "${{door}}";
}}
"""
# The server would take mail for any name of a domain in `elsewhere`, to send it on. From
# strangers it must not: they reach the public MX without us, and what is left returns as
# errors to forged senders. The other names, masked addresses and those of a catch-all,
# still have an account. The rule does not refuse: the server neither slows down nor bans
# who is refused by a rule, so anybody could guess names as fast as he likes. Instead it asks
# for a name that nobody has, and the server refuses as for any other domain. The name has the
# one that was asked for, for the mail log (crates/mail-log/src/people.rs). The server ignores
# a name that it cannot read, so the first one is there in any case.
UNKNOWN_NAME = "resellermail-unknown-"
UNKNOWN_RULE = RECIPIENT_RULE.rstrip()[:-1] + f"""}} elsif eval "account < 0" {{
    set "envelope.to" "{UNKNOWN_NAME}@{DOMAIN}";
    let "name" "email_part(to, 'local') + '=' + email_part(to, 'domain')";
    set "envelope.to" "{UNKNOWN_NAME}${{name}}@{DOMAIN}";
}}
"""
# After a move this server has none of the names and passes the mail on, so there it asks nothing.
UNKNOWN = (
    "is_empty(authenticated_as) && key_exists('elsewhere', rcpt_domain) && !key_exists('moved', rcpt_domain)"
    " && !is_local_address(rcpt)"
)


# Each supervisor of the sender and of each recipient gets a copy: more than the three that the
# server allows. And four times as many steps for a script as by default.
SCRIPT_LIMITS = {"maxRedirects": 20, "maxOutMessages": 25, "maxCpuCycles": 4 * 1048576}


def walled_first(rules):
    """In front of all other routes, also of the one for a domain that has moved."""
    rules = [rule for rule in rules if rule["if"] != WALLED]
    return [{"if": WALLED, "then": "'resellermail-inside'"}, *rules]


def provide_dead_end():
    # A name that never exists (RFC 6761), so the message fails at once and for good. Not
    # 'local': that one would deliver to another company on this server.
    route = {
        "description": "ResellerMail: what may not leave a mailbox for the inside only",
        "host": "refused.invalid",
        "port": 25,
        "implicitTls": False,
        "allowInvalidCerts": False,
    }
    provide("MtaRoute", "resellermail-inside", route, **{"@type": "Relay"})


def spam_rule(tag, kind, condition, score):
    """Updates of Stalwart's rules leave rules with other names alone."""
    found = {"match": {"0": {"if": condition, "then": f"'{tag}'"}}, "else": "false"}
    provide("SpamRule", tag, {"enable": True, "priority": 2000, "condition": found}, **{"@type": kind})
    provide("SpamTag", tag, {"score": score}, by="tag", **{"@type": "Score"})


def sending(step=lambda name: None):
    """In this order the sender is checked at every moment, also if it stops half way. `step` is
    for scripts/test-rules.py, which looks after each one."""
    # An entry that nobody asks for: a rule that names a list without any entry fails.
    for name in KEPT:
        keep_entry(name, "-", "-")
    step("lists")
    # Before the rule that counts on it. Nothing ever removes it: without it, a script that ends
    # with an error would let a message pass that gets a footer.
    provide("MtaQueueQuota", QUOTA, QUOTA_VALUE, by="description")
    call("x:SieveSystemInterpreter/set", {"update": {"singleton": SCRIPT_LIMITS}})
    spam_rule("RM_FALSE_NAME", "Any", FALSE_NAME, 200.0)
    spam_rule("RM_ALLOWED", "Any", ALLOWED, -100.0)
    for tag, word, points in STRICTNESS:
        spam_rule(tag, "Any", f"key_get('spam', email_part(env_to[0], 'domain')) == '{word}'", points)
    step("quota, limits, spam rules")
    scripts = [
        ("resellermail-split", "ResellerMail: one organisation at a time", SPLIT_RULE),
        ("resellermail-incoming", "ResellerMail: rules of a company for what comes in", INCOMING_RULE),
        ("resellermail-unknown", "ResellerMail: names without a mailbox", UNKNOWN_RULE),
        ("resellermail-recipient", "ResellerMail: closed mailboxes, lists", RECIPIENT_RULE),
    ]
    # The one for the sender last: until then the control plane sees no new number.
    last = ("resellermail-sender", "ResellerMail: whose name may be used", SENDER_RULE)
    if last[0] not in {script["name"] for script in all_of("SieveSystemScript")}:
        # A new server: a stage must never name a script that is not there.
        scripts.append(last)

    def write(name, description, contents):
        script = {"description": description, "isActive": True, "contents": contents}
        provide("SieveSystemScript", name, script)
        step(name)

    for script in scripts:
        write(*script)
    signed_in = "!is_empty(authenticated_as)"
    # Big providers refuse mail without a date or number, and some printers send it.
    missing = {"match": {"0": {"if": f"local_port == 25 || {signed_in}", "then": "true"}}, "else": "false"}
    data = {
        "script": {
            "match": {"0": {"if": signed_in, "then": "'resellermail-sender'"}},
            "else": "'resellermail-incoming'",
        },
        "addDateHeader": missing,
        "addMessageIdHeader": missing,
    }
    call("x:MtaStageData/set", {"update": {"singleton": data}})
    step("stage: data")
    recipient = {
        "script": {
            "match": {
                "0": {"if": SPLIT, "then": "'resellermail-split'"},
                "1": {"if": UNKNOWN, "then": "'resellermail-unknown'"},
            },
            "else": "'resellermail-recipient'",
        }
    }
    call("x:MtaStageRcpt/set", {"update": {"singleton": recipient}})
    step("stage: recipient")
    provide_dead_end()
    strategy = call("x:MtaOutboundStrategy/get", {"ids": ["singleton"]})["list"][0]["route"]
    routes_now = {str(i): rule for i, rule in enumerate(walled_first(strategy["match"].values()))}
    change = {"route": {"match": routes_now, "else": strategy["else"]}}
    call("x:MtaOutboundStrategy/set", {"update": {"singleton": change}})
    step("route")
    write(*last)
    # Stalwart's own value, for ports 25, 465 and 587 alike. Written here because something
    # depends on it: who gets a mail is decided when its transfer ends, so an address goes to
    # somebody else only when all transfers from before have ended (mail.name_rest in the
    # database of the platform, which has to be longer).
    call("x:MtaInboundSession/set", {"update": {"singleton": {"maxDuration": {"match": {}, "else": "10m"}}}})
    # Filters that people write themselves do not pass the rule for the sender.
    # The first four are Stalwart's own.
    headers = ("Original-Subject", "Original-From", "Received", "Auto-Submitted", "From", "Sender",
               "Resent-From", "Resent-Sender")
    filters = {
        "protectedHeaders": dict.fromkeys(headers, True),
        # These write a new message with any sender, and no header protects them. What is
        # left is `vacation :from`: only to somebody who wrote first, and without a
        # signature. The absence messages of the server need `vacation`.
        "disableCapabilities": {"replace": True, "enclose": True, "enotify": True},
    }
    call("x:SieveUserInterpreter/set", {"update": {"singleton": filters}})
    # Beside 465, because many printers and shops know only this one. The server offers no
    # sign-in before STARTTLS, and none at all on port 25: `saslMechanisms`.
    listener = {
        "bind": {"[::]:587": True},
        "protocol": "smtp",
        "useTls": True,
        "implicitTls": False,
    }
    provide("NetworkListener", "submission", listener)
    print("people send only as themselves, also on port 587")


def print_session_limit():
    limit = call("x:MtaInboundSession/get", {"ids": ["singleton"]})["list"][0]["maxDuration"]
    values = [limit["else"], *(rule["then"] for rule in limit["match"].values())]
    parts = [re.fullmatch(r"(\d+)(ms|s|m|h|d)", value) for value in values]
    units = {"ms": 0.001, "s": 1, "m": 60, "h": 3600, "d": 86400}
    known = all(parts)
    print(round(max(int(part[1]) * units[part[2]] for part in parts)) if known else "unknown")


def print_rules():
    """"4 ok", or the number and what is missing. Without the quota, a script that breaks would
    let a message pass that nobody checked (see UNCHECKED)."""
    scripts = {script["name"]: script for script in all_of("SieveSystemScript")}
    sender = scripts.get("resellermail-sender") or {}
    number = re.match(r"# ResellerMail rules (\d+)\n", sender.get("contents") or "")
    quotas = [quota for quota in all_of("MtaQueueQuota") if quota["description"] == QUOTA]
    stage = call("x:MtaStageData/get", {"ids": ["singleton"]})["list"][0]["script"]
    first = next(iter(stage["match"].values()), {})
    wrong = [
        what
        for what, right in (
            ("sender", sender.get("isActive") and sender["contents"].strip() == SENDER_RULE.strip()),
            ("stage", first == {"if": "!is_empty(authenticated_as)", "then": "'resellermail-sender'"}),
            ("quota", any(all(quota.get(key) == value for key, value in QUOTA_VALUE.items()) for quota in quotas)),
        )
        if not right
    ]
    print(number[1] if number else "0", *(wrong or ["ok"]))


def print_busy_times():
    print("on" if call("x:Calendar/get", {"ids": ["singleton"]})["list"][0]["shareFreeBusy"] else "off")


def own_keys():
    """Name and value of the DNS record of each signing key of the own domain."""
    domain = call("x:Domain/query", {"filter": {"name": DOMAIN}})["ids"][0]
    zone = call("x:Domain/get", {"ids": [domain]})["list"][0]["dnsZoneFile"]
    # A long value is split into several pieces in round brackets.
    entry = re.compile(r"^(\S+\._domainkey\.\S+?)\.? IN TXT (\(.*?\)|\".*?\")$", re.M | re.S)
    return {name: "".join(re.findall(r'"(.*?)"', value)) for name, value in entry.findall(zone)}


def own_domain(address=""):
    # Every server has the domain with keys of its own. Stalwart puts only the date into
    # their names, so two servers made on one day would need two values for one record.
    template = f"{NODE}-{{algorithm}}-{{date-%Y%m%d}}"
    domain = call("x:Domain/query", {"filter": {"name": DOMAIN}})["ids"][0]
    if any(not name.startswith(f"{NODE}-") for name in own_keys()) or not own_keys():
        old = every("DkimSignature", domainId=domain)
        manual, automatic = {"@type": "Manual"}, {"@type": "Automatic", "selectorTemplate": template}
        call("x:Domain/set", {"update": {domain: {"dkimManagement": manual}}})
        if old:
            call("x:DkimSignature/set", {"destroy": old})
        # This change lets the server make new ones, in a moment.
        call("x:Domain/set", {"update": {domain: {"dkimManagement": automatic}}})
        for _ in range(60):
            if len(own_keys()) >= 2:
                break
            time.sleep(0.5)
        else:
            sys.exit(f"{DOMAIN} has no signing keys")
    if address:
        provide_contacts(domain, address)
    print("signing keys of the own domain:", " ".join(own_keys()))


def provide_contacts(domain, address):
    """Mail for the people behind the platform. The server takes "postmaster" without a
    domain as postmaster@ of its own domain."""
    if address.partition("@")[2] == DOMAIN:
        sys.exit(f"MAIL_POSTMASTER_TO must be read by a person, and nobody reads {address}")
    contacts = {
        "description": "ResellerMail: people behind the platform",
        "domainId": domain,
        "recipients": {address: True},
        "aliases": {"0": {"name": "abuse", "domainId": domain}},
    }
    known = all_of("MailingList")
    found = [entry["id"] for entry in known if (entry["name"], entry["domainId"]) == ("postmaster", domain)]
    if found:
        call("x:MailingList/set", {"update": {found[0]: contacts}})
    else:
        call("x:MailingList/set", {"create": {"new": {"name": "postmaster", **contacts}}})


def print_own_keys():
    for name, value in own_keys().items():
        print(f"{name}={value}")


def events(url):
    report("events", "mail-events", EVENTS, url)
    print("reports what happens to", url)


def mail_log(url):
    # A missing second step is only told at this level.
    report("mail-log", "mail-log", LOG_EVENTS, url, level="trace")
    print("reports the way of each message to", url)


def report(command, hook_name, kinds, url, level="debug"):
    path = f"/hooks/{hook_name}/{NODE}"
    if not url.endswith(path):
        sys.exit(f"{command} needs an address that ends with {path}")
    hook = {
        "enable": True,
        "url": url,
        # Of these kinds only, so nothing of "trace" comes that contains what people sent.
        "level": level,
        "events": dict.fromkeys(kinds, True),
        "eventsPolicy": "include",
        "signatureKey": {"@type": "Value", "secret": os.environ["STALWART_EVENT_SECRET"]},
        # A batch can hold everything that happened in an hour.
        "timeout": 60 * 1000,
        "discardAfter": HOUR,
    }
    # Also those from before the monitoring worker had another address.
    known = all_of("WebHook")
    stale = [entry["id"] for entry in known if entry["url"].endswith(path)]
    call("x:WebHook/set", {"create": {"new": hook}, "destroy": stale})


def visitors(gateway):
    # HTTP port 8080 cannot tell who comes from the gateway and who only says so, and one
    # connection of the gateway has several people. Here each connection begins with the
    # address of its visitor, and only this gateway may say it. Everybody else gets the
    # address that he has.
    provide("NetworkListener", "webmail", {
        "bind": {"[::]:8081": True},
        "protocol": "http",
        "useTls": False,
        "implicitTls": False,
        "overrideProxyTrustedNetworks": {gateway: True},
    })
    # It stands for the webmail itself, see haproxy.cfg. A ban would shut out everybody.
    never_ban("ResellerMail: gateway of the webmail", [gateway])
    print("believes", gateway, "the address of a visitor, after a restart")


# One switch of the mail server opens all of these, and with them each key that acts for others
# could read mail. So all are closed on every port, whether the switch is on or off:
#   8082  only the gateway, and only ActiveSync
#   8080  only the list of phones, and how one is removed. Never PATCH, which would erase it
# The first condition is there to see from outside whether the rule works at all: without it that
# address is not there (404). The server lets everything through that comes from itself.
CLOSED_ADDRESS = "/resellermail/closed"
ACTIVE_SYNC = "/microsoft-server-activesync"
PATH = "to_lowercase(path)"
ENDPOINTS = {
    "match": {
        "0": {"if": f"path == '{CLOSED_ADDRESS}'", "then": "403"},
        "1": {"if": f"local_port == 8082 && {PATH} == '{ACTIVE_SYNC}'", "then": "200"},
        "2": {"if": "local_port == 8082", "then": "404"},
        "3": {
            "if": "local_port == 8080 && (method == 'GET' || method == 'DELETE')"
            f" && starts_with({PATH}, '{ACTIVE_SYNC}/devices')",
            "then": "200",
        },
        "4": {
            "if": f"matches('^/+(ews|mapi|oab|microsoft-server-activesync|autodiscover)(/|$)', {PATH})",
            "then": "404",
        },
    },
    "else": "200",
}
EXCHANGE = ("/ews/exchange.asmx", "/mapi/emsmdb", "/oab/oab.xml", "/autodiscover/autodiscover.xml",
            "/Microsoft-Server-ActiveSync")


def answers(path):
    request = urllib.request.Request(os.environ["STALWART_URL"] + path)
    try:
        with urllib.request.urlopen(request, timeout=10) as answer:
            return answer.status
    except urllib.error.HTTPError as error:
        return error.code


def exchange(on):
    settings = {
        "enable": on,
        # A phone asks to be told of new mail for as long as this. The gateway and the proxy
        # before it cut a silent connection after 15 minutes.
        "maxHeartbeat": 14 * 60 * 1000,
    }
    call("x:Exchange/set", {"update": {"singleton": settings}})


def phones(state, gateway):
    if state not in ("on", "off"):
        sys.exit(f"ACTIVE_SYNC is on or off, not {state}")
    if state == "off":
        exchange(False)
    # A phone, a tablet and the webmail of one person ask at the same time, and each phone that
    # waits for mail holds one request. The default is 4.
    call("x:Jmap/set", {"update": {"singleton": {"maxConcurrentRequests": 32}}})
    provide("NetworkListener", "phones", {
        "bind": {"[::]:8082": True},
        "protocol": "http",
        "useTls": False,
        "implicitTls": False,
        "overrideProxyTrustedNetworks": {gateway: True},
    })
    call("x:Http/set", {"update": {"singleton": {"allowedEndpoints": ENDPOINTS}}})
    # Stored is not the same as in use.
    call("x:Action/set", {"create": {"new": {"@type": "ReloadSettings"}}})
    for _ in range(20):
        if answers(CLOSED_ADDRESS) == 403:
            break
        time.sleep(0.5)
    else:
        exchange(False)
        sys.exit("The mail server does not use the rule that closes the addresses of Exchange. ActiveSync stays off.")
    if state == "on":
        exchange(True)
        call("x:Action/set", {"create": {"new": {"@type": "ReloadSettings"}}})
        time.sleep(1)
    if open_ones := [path for path in EXCHANGE if answers(path) != 404]:
        exchange(False)
        sys.exit(f"The mail server still answers at {', '.join(open_ones)}. ActiveSync was turned off.")
    print("ActiveSync is", state + ", and the other addresses of Exchange are closed")


def reports(address=""):
    name, _, domain = address.partition("@")
    if address and domain == DOMAIN:
        if name in ("postmaster", "abuse"):
            sys.exit(f"MAIL_REPORTS_TO cannot be {address}: people read that. Take reports@{DOMAIN}")
        # Reports are taken in before they reach it. A small quota, because anything else
        # that is sent there stays.
        account = service_account(name, "Reports of other providers", role="User")
        call("x:Account/set", {"update": {account: {"quotas": {"maxDiskQuota": 100 * 1024**2}}}})
    # The default takes away what others send to postmaster@ of our customers.
    settings = {
        "inboundReportAddresses": {address: True} if address else {},
        "inboundReportForwarding": False,
    }
    call("x:ReportSettings/set", {"update": {"singleton": settings}})
    print("reports of others arrive at", address or "no address")


def never_ban(reason, addresses):
    """These, and none from before that had the same reason."""
    known = all_of("AllowedIp")
    ours = {entry["address"]: entry["id"] for entry in known if entry["reason"] == reason}
    destroy("AllowedIp", [ours[address] for address in ours if address not in addresses])
    for address in set(addresses) - set(ours):
        new = {"address": address, "reason": reason}
        call("x:AllowedIp/set", {"create": {"new": new}})


def bans(*trusted):
    # The last entry of X-Forwarded-For, which our proxy writes. Whoever reaches
    # the HTTP port without the proxy can claim any address: keep it private.
    source = {"clientIpSource": "xForwardedFor", "forwardedHops": 1}
    call("x:Http/set", {"update": {"singleton": source}})
    # Our own processes do not come through the proxy. Without this, the server
    # writes a warning for every request of theirs.
    for tracer in all_of("Tracer"):
        quiet = {
            "events": {"http.x-forwarded-missing": True},
            "eventsPolicy": "exclude",
        }
        call("x:Tracer/set", {"update": {tracer["id"]: quiet}})
    rules = {}
    for name, (count, period, length) in BANS.items():
        rules[f"{name}Rate"] = {"count": count, "period": period}
        rules[f"{name}Period"] = length
    call("x:Security/set", {"update": {"singleton": rules}})

    never_ban("ResellerMail: own processes", trusted)

    # From before bans had an end. Those that a person made stay.
    endless = [
        entry["id"]
        for entry in all_of("BlockedIp")
        if not entry.get("expiresAt") and entry["reason"] != "manual"
    ]
    destroy("BlockedIp", endless)
    print(f"bans end; never banned: {' '.join(trusted)}")


PEER = "ResellerMail: another mail server"
# Domains that moved to another server, by name of that server. The move worker
# adds and removes them.
MOVED = "key_exists('moved', rcpt_domain)"
# How a server introduces itself to another one of ours for mail that came from a
# stranger. Its spam filter has judged only such mail, and its customers can neither
# choose this name nor make the server use it for what they send.
JUDGED = "passed-on.invalid"
JUDGED_MAIL = (
    "received_via_port == 25 && source != 'authenticated' && key_exists('nodes', remote_ip)"
)


def peers(*others):
    others = [other.split("=") for other in others]
    for name, host, _ in others:
        # Without a valid certificate for this name, the message waits.
        route = {
            "description": PEER,
            "host": host,
            "port": 25,
            "implicitTls": False,
            "allowInvalidCerts": False,
        }
        provide("MtaRoute", name, route, **{"@type": "Relay"})
    names = [name for name, _, _ in others]
    known = all_of("MtaRoute")
    gone = [
        entry["id"]
        for entry in known
        if entry.get("description") == PEER and entry["name"] not in names
    ]
    if gone:
        call("x:MtaRoute/set", {"destroy": gone})

    # Stalwart accepts any certificate, or none, when it tries a second time.
    # Between our servers it does not.
    strict = {
        "description": PEER,
        "allowInvalidCerts": os.environ.get("STALWART_PEER_CERTIFICATES") == "any",
        "startTls": "require",
        "dane": "disable",
        "mtaSts": "disable",
    }
    provide("MtaTlsStrategy", "nodes", strict)
    provide("MtaConnectionStrategy", "judged", {"description": PEER, "ehloHostname": JUDGED})
    strategy = call("x:MtaOutboundStrategy/get", {"ids": ["singleton"]})["list"][0]
    change = {}
    for part, when, then in (
        ("route", MOVED, "key_get('moved', rcpt_domain)"),
        ("tls", MOVED, "'nodes'"),
        ("connection", JUDGED_MAIL, "'judged'"),
    ):
        # What else is there stays.
        rules = [rule for rule in strategy[part]["match"].values() if rule["if"] != when]
        rules.insert(0, {"if": when, "then": then})
        if part == "route":
            stays = f"is_local_domain(rcpt_domain) && !({SENT_ELSEWHERE})"
            rules = [{**rule, "if": stays} if rule["then"] == "'local'" else rule for rule in rules]
            provide_dead_end()
            rules = walled_first(rules)
        match = {str(i): rule for i, rule in enumerate(rules)}
        change[part] = {"match": match, "else": strategy[part]["else"]}
    call("x:MtaOutboundStrategy/set", {"update": {"singleton": change}})
    accept = {
        "match": {"0": {"if": MOVED, "then": "true"}},
        "else": "!is_empty(authenticated_as)",
    }
    # One connection carries several messages. If it ended after a few unknown
    # recipients, honest mail in it would wait for the next try. (Zero is not a valid
    # time here; Stalwart would wait 30 seconds.)
    stage = call("x:MtaStageRcpt/get", {"ids": ["singleton"]})["list"][0]
    ours = "key_exists('nodes', remote_ip)"
    patient = {
        name: {"match": {"0": {"if": ours, "then": value}}, "else": stage[name]["else"]}
        for name, value in (("maxFailures", "10000"), ("waitOnFail", "1ms"))
    }
    change = {"allowRelaying": accept, **patient}
    call("x:MtaStageRcpt/set", {"update": {"singleton": change}})

    addresses = [
        str(ipaddress.ip_address(address))
        for _, _, all_of_it in others
        for address in all_of_it.split(",")
    ]
    never_ban(PEER, addresses)
    # Stalwart's own rule, by its name: five connections per second.
    known = all_of("MemoryLookupKeyValue", namespace="nodes")
    destroy("MemoryLookupKeyValue", [entry["id"] for entry in known if entry["key"] not in addresses])
    for address in addresses:
        keep_entry("nodes", address, "1")
    provide(
        "MtaInboundThrottle",
        "Sender IP throttle",
        {"match": {"else": "!key_exists('nodes', remote_ip)"}},
        by="description",
        enable=True,
        key={"remoteIp": True},
        rate={"count": 5, "period": 1000},
    )
    # Passed-on mail comes from the address of our server, so SPF fails and an honest
    # sender would land in junk. The first server has judged the mail already, but not
    # what its own customers send: they could write "ham" themselves. So "ham" counts
    # only under the name for judged mail. A stranger who writes it gains nothing,
    # because "spam" weighs more.
    for tag, verdict, score in (("RM_NODE_SPAM", "spam", 200.0), ("RM_NODE_HAM", "ham", -100.0)):
        found = (
            f"name_lower == 'x-spam-score' && starts_with(value_lower, '{verdict},')"
            " && key_exists('nodes', remote_ip)"
        )
        if verdict == "ham":
            found += f" && helo_domain == '{JUDGED}'"
        spam_rule(tag, "Header", found, score)
    # The default is 100. A move adds a flag to each message, and every server can
    # become its target.
    call("x:Email/set", {"update": {"singleton": {"maxFlagsPerEmail": 101}}})
    print("other mail servers:", " ".join(names) or "none")


def certificate(chain, key):
    with open(chain) as file:
        public = file.read()
    with open(key) as file:
        private = file.read()
    known = [entry["id"] for entry in all_of("Certificate")]
    new = {
        "certificate": {"@type": "Text", "value": public},
        "privateKey": {"@type": "Text", "secret": private},
    }
    call("x:Certificate/set", {"create": {"new": new}})
    if known:
        call("x:Certificate/set", {"destroy": known})
    print("certificate installed")


def resolver(address):
    server = {"address": address, "port": 53, "protocol": "udp"}
    settings = {"@type": "Custom", "servers": {"0": server}, "tcpOnError": True}
    call("x:DnsResolver/set", {"update": {"singleton": settings}})
    print("asks the DNS server", address)


def own_certificate(zone, token_file, host, *more):
    directory = os.environ.get("ACME_DIRECTORY") or "https://acme-v02.api.letsencrypt.org/directory"
    # The address of an authority cannot be changed later: another one is another object.
    description = f"ResellerMail: own certificate, {directory}"
    authority = {
        "challengeType": "Dns01",
        "contact": {os.environ["ACME_EMAIL"]: True},
        # Then a third of its time is left to find out why it does not work.
        "renewBefore": os.environ.get("ACME_RENEW_BEFORE") or "R23",
    }
    provide("AcmeProvider", description, authority, by="description", directory=directory)
    access = {"secret": {"@type": "File", "filePath": token_file}}
    provide("DnsServer", description, access, by="description", **{"@type": "Cloudflare"})
    found = {}
    for kind in ("AcmeProvider", "DnsServer"):
        known = all_of(kind)
        found[kind] = next(entry["id"] for entry in known if entry["description"] == description)
    # A domain of its own, so that nothing else depends on it. Nobody has an address there.
    names = {host: True, **dict.fromkeys(more, True)}
    automatic = {
        "certificateManagement": {
            "@type": "Automatic",
            "acmeProviderId": found["AcmeProvider"],
            "subjectAlternativeNames": names,
        },
        "dnsManagement": {
            "@type": "Automatic",
            "dnsServerId": found["DnsServer"],
            "origin": zone,
            # It wants to write at least one record. This one says where to report
            # connections to this name that were not protected.
            "publishRecords": {"tlsRpt": True},
        },
    }
    if not covered(names):
        known = call("x:Domain/query", {"filter": {"name": host}})["ids"]
        if known:
            # Only a change makes it try again: a task that has failed stays so for good.
            call("x:Domain/set", {"update": {known[0]: {"certificateManagement": {"@type": "Manual"}}}})
            call("x:Domain/set", {"update": {known[0]: automatic}})
        else:
            manual = {"@type": "Manual"}
            call("x:Domain/set", {"create": {"new": {"name": host, "dkimManagement": manual, **automatic}}})
    print("waiting for the certificate of", ", ".join(names), flush=True)
    for _ in range(150):
        if covered(names):
            print("the server has its certificate and renews it itself")
            return
        # Tasks that wait for their next attempt say why the last one did not work.
        for task in all_of("Task"):
            if task["@type"] == "AcmeRenewal" and task["status"]["@type"] == "Failed":
                sys.exit(f"The certificate cannot be had: {json.dumps(task['status'])}")
        time.sleep(2)
    waiting = [
        task["status"] for task in all_of("Task") if task["@type"] == "AcmeRenewal"
    ]
    sys.exit(f"There is no certificate after five minutes: {json.dumps(waiting)}")


def covered(names):
    """Whether a certificate for exactly these names has at least three weeks left, or a third
    of its time. More than the 14 days of the alarm CertificateEnds: who follows it wants a
    new one, and by then the server should have renewed it long ago."""
    now = datetime.datetime.now(datetime.timezone.utc)
    for entry in all_of("Certificate"):
        begin, end = (
            datetime.datetime.fromisoformat(entry[when].replace("Z", "+00:00"))
            for when in ("notValidBefore", "notValidAfter")
        )
        enough = min(datetime.timedelta(days=21), (end - begin) / 3)
        if set(entry["subjectAlternativeNames"]) == set(names) and end - now > enough:
            return True
    return False


def webmail():
    client = {
        "description": "ResellerMail webmail",
        # Bulwark's own, see STALWART_LOOPBACK_REDIRECT_URI there. No browser is
        # ever sent to it, so new addresses of the webmail change nothing here.
        "redirectUris": {"http://127.0.0.1/bulwark-webmail/callback": True},
        "scopes": {name: True for name in ("mail", "contacts", "calendars", "files")},
        "grantTypes": {"authorizationCode": True, "refreshToken": True},
    }
    provide("OAuthClient", "resellermail-webmail", client, by="clientId")
    # With it our API acts as the owner of a mailbox for one request, after his password and his
    # code: only so can an app password be made (crates/mail-engine/src/owner.rs). No browser is
    # ever sent to the address, and there is no way to a lasting token.
    owners = {
        "description": "ResellerMail page for owners of mailboxes",
        "redirectUris": {"http://127.0.0.1/resellermail/app-password": True},
        "scopes": {name: True for name in ("mail", "contacts", "calendars", "security")},
        "grantTypes": {"authorizationCode": True},
    }
    provide("OAuthClient", "resellermail-owners", owners, by="clientId")
    # As in crates/auth/src/password.rs. The default is 8, for passwords that people
    # set in the webmail; the platform sends hashes and checks them itself.
    call("x:Authentication/set", {"update": {"singleton": {"minPasswordLength": 12}}})
    # The Community version takes all its domains for one company: whoever has a mailbox could
    # ask when somebody of another customer is busy. A calendar that is shared stays readable.
    call("x:Calendar/set", {"update": {"singleton": {"shareFreeBusy": False}}})
    print("the webmail can sign people in, and wants passwords of 12 characters")
    print("nobody sees when others are busy")


def metrics():
    prometheus = {
        "@type": "Enabled",
        "authUsername": "metrics",
        "authSecret": {"@type": "Value", "secret": os.environ["STALWART_METRICS_PASSWORD"]},
    }
    call("x:Metrics/set", {"update": {"singleton": {"prometheus": prometheus}}})
    print("Prometheus can read the figures")


def service_account(name, description, role="Admin"):
    domain = call("x:Domain/query", {"filter": {"name": DOMAIN}})["ids"][0]
    found = call("x:Account/query", {"filter": {"name": name, "domainId": domain}})["ids"]
    if found:
        return found[0]
    created = call(
        "x:Account/set",
        {
            "create": {
                "new": {
                    "@type": "User",
                    "name": name,
                    "domainId": domain,
                    "description": description,
                    "roles": {"@type": role},
                    # Nobody keeps this password; only the API keys are used.
                    "credentials": {
                        "0": {"@type": "Password", "secret": secrets.token_urlsafe(48)}
                    },
                }
            }
        },
    )
    return created["created"]["new"]["id"]


def permissions(objects, operations):
    return {f"sys{name}{operation}": True for name in objects for operation in operations}


def provisioning():
    # Stalwart lets a caller manage only accounts whose permissions it holds
    # itself. The provisioning key therefore gets the User role plus the objects
    # we manage, which also means it cannot create or change administrators.
    roles = all_of("Role")
    user = next(r for r in roles if r["description"] == "User")["enabledPermissions"]
    return {
        **user,
        **permissions(
            ("Domain", "Account", "DkimSignature", "MailingList"),
            ("Get", "Query", "Create", "Update", "Destroy"),
        ),
        # After a call without an answer: the server may still act on the old state.
        "sysActionCreate": True,
        "actionInvalidateCaches": True,
        # The lists in KEPT. Stalwart has no narrower right, so this key could also send
        # the mail of moved domains to another server of ours, but to no other address.
        **permissions(("MemoryLookupKeyValue",), ("Get", "Query", "Create", "Update", "Destroy")),
        "actionReloadLookupStores": True,
        # Whether it passes mail on for a domain that has moved.
        "sysMtaOutboundStrategyGet": True,
        # After how long it ends a connection: doctor.sh asks.
        "sysMtaInboundSessionGet": True,
        # For scripts/doctor.sh, the scripts also for the workers: whether the server has the
        # rules that something needs.
        "sysCalendarGet": True,
        **permissions(("SieveSystemScript", "MtaQueueQuota"), ("Get", "Query")),
        "sysMtaStageDataGet": True,
    }


def replace_keys(account, keys, prefix, addresses=()):
    """Prints the new ones. An account has room for five."""
    # Secrets are shown only once, so new keys are needed each time. All old
    # access goes, not only our own keys: whoever stole the provisioning key may
    # have made further ones with it.
    for kind in ("ApiKey", "AppPassword"):
        old = call(f"x:{kind}/get", {"accountId": account, "ids": None})["list"]
        if old:
            stale = [entry["id"] for entry in old]
            call(f"x:{kind}/set", {"accountId": account, "destroy": stale})
    for name, (description, allowed) in keys.items():
        new = {
            "description": description,
            "permissions": {"@type": "Replace", "permissions": allowed},
        }
        if addresses:
            new["allowedIps"] = {address: True for address in addresses}
        created = call("x:ApiKey/set", {"accountId": account, "create": {"new": new}})
        print(f"{prefix}{name}={created['created']['new']['secret']}")


def create_keys():
    keys = {
        # Also takes back what a blocked mailbox still wants to send. Without "get" it
        # sees neither recipients nor contents.
        "API_KEY": (
            "ResellerMail control plane",
            {**provisioning(), **permissions(("QueuedMessage",), ("Query", "Destroy"))},
        ),
        # Whoever may "get" a queued message may also download its content;
        # Stalwart has no separate permission. Only the API gets this key.
        "QUEUE_KEY": (
            "ResellerMail queue",
            {
                "authenticate": True,
                **permissions(("QueuedMessage",), ("Get", "Query", "Update", "Destroy")),
            },
        ),
        # Can count waiting messages, also by sender or recipient, but not read
        # them. Stalwart has no narrower permission. And sees whether the server
        # masks passwords, by that of its own account: this right shows no other.
        "MONITOR_KEY": (
            "ResellerMail monitoring",
            {
                "authenticate": True,
                "sysAccountPasswordGet": True,
                **permissions(("QueuedMessage",), ("Query",)),
            },
        ),
        # Complaints contain mail of others, so this is not a right of the key above.
        "REPORTS_KEY": (
            "ResellerMail reports",
            {
                "authenticate": True,
                **permissions(
                    ("ArfExternalReport", "DmarcExternalReport"), ("Get", "Query", "Destroy")
                ),
            },
        ),
    }
    prefix = "STALWART_" if NODE == "node01" else f"STALWART_{NODE.upper()}_"
    replace_keys(service_account(SERVICE_ACCOUNT, ACCOUNT_DESCRIPTION), keys, prefix)


# What the permanent key of the moving process needs, on every server: what its
# short-lived keys get (crates/mail-engine/src/moving/keys.rs), and the three for keys.
MOVE_KEY = """
authenticate impersonate unlimitedRequests unlimitedUploads
sysApiKeyGet sysApiKeyCreate sysApiKeyDestroy
sysSystemSettingsUpdate sysActionCreate actionReloadSettings actionReloadLookupStores
sysAccountGet sysDkimSignatureGet sysDkimSignatureQuery
sysMemoryLookupKeyValueGet sysMemoryLookupKeyValueQuery sysMemoryLookupKeyValueCreate
sysMemoryLookupKeyValueDestroy
sysQueuedMessageGet sysQueuedMessageQuery
sysMtaRouteGet sysMtaOutboundStrategyGet sysMtaStageRcptGet
sysMaskedEmailGet sysPublicKeyGet sysPublicKeyCreate
sysAccountSettingsGet sysAccountSettingsUpdate
jmapBlobGet jmapEmailGet jmapEmailQuery jmapEmailImport jmapEmailUpdate jmapEmailDestroy
jmapMailboxGet jmapMailboxCreate jmapMailboxUpdate jmapMailboxDestroy
jmapAddressBookGet jmapAddressBookCreate jmapAddressBookUpdate jmapAddressBookDestroy
jmapContactCardGet jmapContactCardQuery jmapContactCardCreate
jmapContactCardDestroy
jmapCalendarGet jmapCalendarCreate jmapCalendarUpdate jmapCalendarDestroy
jmapCalendarEventGet jmapCalendarEventQuery jmapCalendarEventCreate
jmapCalendarEventDestroy
jmapFileNodeGet jmapFileNodeQuery jmapFileNodeCreate jmapFileNodeUpdate jmapFileNodeDestroy
jmapIdentityGet jmapIdentityCreate jmapIdentityDestroy
jmapSieveScriptGet jmapSieveScriptCreate jmapSieveScriptDestroy
jmapVacationResponseGet jmapVacationResponseUpdate
sysMailRuleGet sysMailRuleCreate sysMailRuleDestroy
sysBlockedSenderGet sysBlockedSenderCreate sysBlockedSenderDestroy
sysSafeSenderGet sysSafeSenderCreate sysSafeSenderDestroy
sysCalendarSettingsGet sysCalendarSettingsUpdate
""".split()


def create_move_keys(*addresses):
    if not addresses:
        sys.exit("create-move-keys needs the addresses of the move worker")
    prefix = f"RM__MOVE_NODES__{NODE.upper()}__"
    # Accounts of their own, each with one key: only then do the short-lived keys
    # that the move worker makes inherit the restriction to addresses.
    account = service_account("svc-move", "ResellerMail move worker")
    # The default of 5 is not enough for several moves at a time.
    quota = {"quotas": {"maxApiKeys": 50}}
    call("x:Account/set", {"update": {account: quota}})
    rights = dict.fromkeys(MOVE_KEY, True)
    replace_keys(account, {"API_KEY": ("ResellerMail moves", rights)}, prefix, addresses)
    account = service_account("svc-move-accounts", "ResellerMail move worker: provisioning")
    keys = {"PROVISIONING_KEY": ("ResellerMail moves: provisioning", provisioning())}
    replace_keys(account, keys, prefix, addresses)


# What crates/mail-engine/src/importing needs: to add mail, to count what is there with the
# same time and size, and to see whose mailbox it is, how full, and whether it encrypts.
IMPORT_KEY = """
authenticate impersonate unlimitedRequests unlimitedUploads
jmapMailboxGet jmapMailboxCreate jmapEmailImport jmapEmailQuery
jmapIdentityGet jmapQuotaGet sysAccountSettingsGet
""".split()


def create_import_keys(*addresses):
    if not addresses:
        sys.exit("create-import-keys needs the addresses of the import worker")
    account = service_account("svc-import", "ResellerMail import worker")
    rights = dict.fromkeys(IMPORT_KEY, True)
    keys = {"API_KEY": ("ResellerMail imports", rights)}
    replace_keys(account, keys, f"RM__IMPORT_NODES__{NODE.upper()}__", addresses)


# What crates/mail-engine/src/absence.rs needs. The last one is only for giving people their
# filters back when a reply ends. With "Create" or "Update" instead, whoever has the key could
# have the mail of everybody sent to himself.
ABSENCE_KEY = """
authenticate impersonate
jmapVacationResponseGet jmapVacationResponseUpdate jmapSieveScriptGet jmapSieveScriptDestroy
""".split()


def create_absence_keys(*addresses):
    if not addresses:
        sys.exit("create-absence-keys needs the addresses of the provisioning worker")
    account = service_account("svc-absence", "ResellerMail automatic replies")
    rights = dict.fromkeys(ABSENCE_KEY, True)
    keys = {"API_KEY": ("ResellerMail automatic replies", rights)}
    replace_keys(account, keys, f"RM__ABSENCE_NODES__{NODE.upper()}__", addresses)


def new_imap_numbers():
    accounts = every("Account")
    began = time.monotonic()
    for start in range(0, len(accounts), 100):
        now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        tasks = {
            account: {
                "@type": "AccountMaintenance",
                "accountId": account,
                "maintenanceType": "recalculateImapUid",
                "status": {"@type": "Pending", "due": now},
            }
            for account in accounts[start : start + 100]
        }
        created = call("x:Task/set", {"create": tasks})["created"]
        left = {task["id"]: account for account, task in created.items()}
        while left:
            time.sleep(0.5)
            # A task that is done is gone.
            waiting = {}
            for task in call("x:Task/get", {"ids": list(left)})["list"]:
                if task["status"]["@type"] in ("Failed", "Stalled"):
                    sys.exit(f"account {left[task['id']]}: {json.dumps(task['status'])}")
                waiting[task["id"]] = left[task["id"]]
            left = waiting
        print(f"{min(start + 100, len(accounts))} of {len(accounts)} accounts", flush=True)
    queued = len(every("QueuedMessage"))
    print(f"new numbers for IMAP in {time.monotonic() - began:.0f} s")
    if queued:
        print(
            f"{queued} messages wait to be sent. They waited at the moment to which the server "
            "went back, so some were probably sent since: they arrive twice."
        )


if __name__ == "__main__":
    commands = {
        "init": (init, 0),
        "relay": (relay, 1),
        "dns": (dns, 1),
        "limits": (limits, 0),
        "sending": (sending, 0),
        "own-domain": (own_domain, None),
        "session-limit": (print_session_limit, 0),
        "busy-times": (print_busy_times, 0),
        "rules": (print_rules, 0),
        "own-keys": (print_own_keys, 0),
        "events": (events, 1),
        "mail-log": (mail_log, 1),
        "visitors": (visitors, 1),
        "phones": (phones, 2),
        "reports": (reports, None),
        "bans": (bans, None),
        "peers": (peers, None),
        "resolver": (resolver, 1),
        "certificate": (certificate, 2),
        "own-certificate": (own_certificate, None),
        "webmail": (webmail, 0),
        "metrics": (metrics, 0),
        "create-keys": (create_keys, 0),
        "create-move-keys": (create_move_keys, None),
        "create-import-keys": (create_import_keys, None),
        "create-absence-keys": (create_absence_keys, None),
        "new-imap-numbers": (new_imap_numbers, 0),
    }
    command, count = commands.get("".join(sys.argv[1:2]), (None, 0))
    if command is None or count not in (None, len(sys.argv) - 2):
        sys.exit(__doc__)
    command(*sys.argv[2:])
