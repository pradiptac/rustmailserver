#!/usr/bin/env python3
"""Fills the running development environment with a small, believable platform:
a master with its own brand, a reseller below it, customers in every state, and
people who can sign in to each portal.

    python3 scripts/demo-data.py

Writes who can sign in to .demo-accounts.json (not in Git), with the keys for
the second factor. Can run again: it adds what is missing. Only for development;
all passwords are the same and public."""

import live_tests as live
from live_tests import *

FILE = ".demo-accounts.json"
MAILPIT = f"http://127.0.0.1:{port('mailpit', 8025)}/api/v1"
accounts = json.load(open(FILE)) if os.path.exists(FILE) else {}
GIB = 1024 * MIB


def link_for(email):
    """The token of the newest email with a link to this address."""
    def look():
        with NO_PROXY.open(f"{MAILPIT}/search?query=to:{email}") as reply:
            for message in json.load(reply)["messages"]:
                with NO_PROXY.open(f"{MAILPIT}/message/{message['ID']}") as reply:
                    if found := re.search(r"accept-invitation#token=(\S+)", json.load(reply)["Text"]):
                        return found[1]
    return until(f"invitation of {email}", look)


def enter(name):
    """Signs in as one of the accounts, and sets up its second factor if asked."""
    account = accounts[name]
    live.token = None
    answer = call("POST", "/auth/login", {"email": account["email"], "password": PASSWORD})
    live.token = answer["access_token"]
    if answer["stage"] == "mfa_setup":
        account["secret"] = call("POST", "/me/mfa/setup", {"email_code": live.setup_code(account["email"])})["secret"]
        done = call("POST", "/me/mfa/confirm", {"code": totp(account["secret"])})
        live.token = done["sign_in"]["access_token"]
        save()
    elif answer["stage"] == "mfa_pending":
        # Each code works once, and somebody may have used the present one.
        def verify():
            try:
                return call("POST", "/auth/mfa/verify", {"code": totp(account["secret"])})
            except SystemExit:
                time.sleep(10)
        live.token = until("a code that is not used yet", verify, 70)["access_token"]


def save():
    with open(FILE, "w") as file:
        json.dump(accounts, file, indent=2)


def person(name, email, display, role, tenant=None, permissions=None):
    """An invited user who has accepted. Needs an administrator signed in."""
    if name in accounts:
        return
    body = {"email": email, "display_name": display, "role": role}
    if tenant:
        body["tenant"] = {"kind": tenant[0], "id": tenant[1]}
    known = call("GET", f"/users?search={email}")
    user = known[0]["id"] if known else call("POST", "/users", body, 201)["id"]
    if permissions:
        live.confirm_all()
        call("PUT", f"/users/{user}/permissions", {"permissions": permissions})
    keep = live.token
    live.token = None
    call("POST", "/auth/invitation/accept", {"token": link_for(email), "password": PASSWORD}, 204)
    live.token = keep
    accounts[name] = {"email": email, "password": PASSWORD, "role": role}
    save()


def named(path, name, **new):
    """The one with this name, created if there is none."""
    key = name.replace(" ", "%20").replace("&", "%26")
    for row in call("GET", f"{path}?search={key}&limit=200"):
        if row["name"] == name and row["status"] != "closed":
            return row["id"]
    return call("POST", path, {"name": name, **new}, 201)["id"]


def plan(name, mailboxes, storage, domains, forwarders, aliases, api, month, year):
    for row in call("GET", "/plans?limit=200"):
        if row["name"] == name and row["status"] == "active":
            return row["id"]
    made = call("POST", "/plans", {
        "name": name, "mailboxes": mailboxes, "storage_bytes": storage, "domains": domains,
        "forwarders": forwarders, "aliases": aliases, "api_access": api}, 201)["id"]
    for interval, minor in (("month", month), ("year", year)):
        call("POST", "/prices", {"plan": made, "interval": interval, "base_minor": minor}, 201)
    return made


def order(customer, plan, interval="month"):
    if any(s["status"] != "ended" for s in call("GET", f"/subscriptions?customer={customer}")):
        return
    body = {"customer": customer, "plan": plan, "interval": interval}
    body["amount_minor"] = call("POST", "/subscriptions/preview", body)["amount_minor"]
    call("POST", "/subscriptions", body, 201, key=f"demo-{customer}")


def domain(customer, name, people, forwards=()):
    if any(d["name"] == name for d in call("GET", f"/domains?customer={customer}")):
        return
    make_domain(customer, name)
    sql(f"UPDATE mail.domains SET sending_since = now() WHERE name = '{name}'")
    for local, display, aliases in people:
        make_mailbox(f"{local}@{name}", display_name=display,
                     aliases=[f"{alias}@{name}" for alias in aliases])
    for local, to in forwards:
        call("POST", "/forwarders", {"address": f"{local}@{name}", "destinations": [to]}, 202)


if "admin" not in accounts:
    sign_in("admin@demo.test")
    # Its key is only inside of `sign_in`, so the second factor is set up anew.
    sql("""DELETE FROM identity.mfa_settings WHERE user_id =
           (SELECT id FROM identity.users WHERE email = 'admin@demo.test')""")
    accounts["admin"] = {"email": "admin@demo.test", "password": PASSWORD, "role": "SUPER_ADMIN"}
    save()
enter("admin")
person("support", "support@demo.test", "Farah Siddiqui", "SUPPORT_AGENT")
# The tests that need prices without tax leave settings of 0 % behind.
if not any(known["rate_bp"] for known in call("GET", "/tax-settings")):
    call("POST", "/tax-settings", {
        "valid_from": sql("SELECT billing.today()"),
        "legal_name": "Demo Mail Private Limited",
        "address": "4 Park Street, Kolkata 700016", "state_code": "19", "sac": "998315",
        "gstin": "19AAACD1234E1Z6", "rate_bp": 1800, "receipt_vouchers": True}, 201)
starter = plan("Starter Mail", 5, 5 * GIB, 1, 5, 5, False, 299_00, 2_990_00)
business = plan("Business Mail", 25, 25 * GIB, 3, 20, 10, True, 1_499_00, 14_990_00)
# The tests in a browser make many mailboxes, and destroyed ones count for about 15 minutes more.
company = plan("Company Mail", 100, 100 * GIB, 3, 50, 20, True, 4_999_00, 49_990_00)
ok("platform: administrator, support, plans and prices")

master = named("/resellers", "BlueWave Hosting", kind="master", contact_email="office@bluewave.test",
               contact_phone="+91 33 4000 1234")
person("master", "ananya@bluewave.test", "Ananya Sen", "MASTER_RESELLER", ("master", master))
direct = named("/customers", "Lotus Legal LLP", contact_email="office@lotus-legal.test")
person("direct", "kabir@lotus-legal.test", "Kabir Mehta", "CUSTOMER_ADMIN", ("customer", direct))
call("PUT", f"/billing-profiles/{master}", {"legal_name": "BlueWave Hosting Private Limited",
     "address": "21 Camac Street, Kolkata 700017", "state_code": "19"})
call("PUT", f"/billing-profiles/{direct}", {"legal_name": "Lotus Legal LLP",
     "address": "8 Residency Road, Bengaluru 560025", "state_code": "29"})
if call("GET", f"/wallets/{master}")["balance_minor"] < 20_000_00:
    top_up = f"NEFT {uuid.uuid4().hex[:10].upper()}"
    call("POST", f"/wallets/{master}/adjustments", {
        "kind": "payment", "direction": "credit", "amount_minor": 50_000_00, "reference": top_up},
        201, key=top_up)
ok("master with a wallet, and a customer of the platform")

enter("master")
call("PUT", f"/brands/{master}", {"name": "BlueWave Mail", "color": "#1d4ed8", "subdomain": "bluewave"})
call("PUT", "/me/support-contact", {"email": "help@bluewave.test", "phone": "+91 33 4000 1234",
     "help_url": "https://help.bluewave.test", "opening_hours": "Mon to Sat, 9:00 to 19:00"})
below = named("/resellers", "Coastal Web Studio", kind="reseller", parent=master)
person("staff", "ravi@bluewave.test", "Ravi Das", "RESELLER_STAFF", ("master", master),
       ["mailboxes:manage"])
person("reseller", "meera@coastalweb.test", "Meera Nair", "RESELLER_ADMIN", ("reseller", below))
if call("GET", "/prices?limit=200") and not any(p.get("plan_name") == "Office Mail"
                                               for p in call("GET", "/prices?limit=200")):
    for wanted, name, month in ((starter, "Team Mail", 399_00), (business, "Office Mail", 1_899_00)):
        call("POST", "/prices", {"plan": wanted, "interval": "month", "base_minor": month,
                                 "plan_name": name}, 201)
ids = {name: named("/customers", name, contact_email=email) for name, email in (
    ("Northwind Traders", "it@northwind.test"), ("Sunrise Dental Care", "desk@sunrise.test"),
    ("Kaveri Textiles", "office@kaveri.test"), ("Patel & Sons", "accounts@patel.test"),
    ("Mango Tree School", "office@mangotree.test"))}
northwind = ids["Northwind Traders"]
person("customer", "priya@northwind.test", "Priya Sharma", "CUSTOMER_ADMIN", ("customer", northwind))
person("clerk", "arjun@northwind.test", "Arjun Rao", "CUSTOMER_STAFF", ("customer", northwind))
order(northwind, company)
order(ids["Sunrise Dental Care"], starter)
order(ids["Kaveri Textiles"], starter)
ok("brand, prices, customers and subscriptions of the master")

domain(northwind, "northwind-demo.example", [
    ("priya", "Priya Sharma", ["ceo"]), ("sales", "Sales", ["orders", "quotes"]),
    ("arjun", "Arjun Rao", []), ("accounts", "Accounts", ["billing"]), ("hr", "People", [])],
    [("all-hands", "priya@northwind-demo.example")])
domain(ids["Sunrise Dental Care"], "sunrise-demo.example", [("desk", "Reception", ["info"])])
if not any(d["name"] == "northwind-shop.example" for d in call("GET", f"/domains?customer={northwind}")):
    call("POST", "/domains", {"customer": northwind, "name": "northwind-shop.example"}, 201)
ok("domains, mailboxes, aliases and forwarding")

print(f"\nAccounts are in {FILE}; password for all: {PASSWORD}")
