#!/usr/bin/env python3
"""What an unpaid subscription means for real mail: paid, unpaid, blocked and
paid again, in the running development environment, checked with SMTP and IMAP.

    python3 scripts/test-billing.py

Time passes by moving dates in the database. Removes its customers and blocks
its administrator at the end; the reseller, its plan and its ledger stay, because
the ledger can never be deleted."""

from live_tests import *

MONEY = 10_000_00


def pay(reseller, amount, note):
    body = {"kind": "payment", "direction": "credit", "amount_minor": amount, "reference": note}
    return call("POST", f"/wallets/{reseller}/adjustments", body, 201, key=note)


def balance(reseller):
    return call("GET", f"/wallets/{reseller}")["balance_minor"]


def drain(reseller):
    left = balance(reseller)
    if left > 0:
        body = {"kind": "correction", "direction": "debit", "amount_minor": left,
                "reference": f"empty {uuid.uuid4().hex[:8]}"}
        call("POST", f"/wallets/{reseller}/adjustments", body, 201, key=body["reference"])


def ends(subscription, days):
    """Moves the end of the period to so many days ago and wakes the worker. What
    was announced today was announced yesterday."""
    sql(f"""UPDATE billing.subscriptions
            SET period_start = billing.today() - {days} - 30, period_end = billing.today() - {days},
                anchor_day = extract(day FROM billing.today() - {days}),
                notices = ARRAY(SELECT replace(n, billing.today()::text,
                                               (billing.today() - 1)::text)
                                FROM unnest(notices) n),
                next_run_at = now(), leased_until = NULL
            WHERE id = '{subscription}'""")


def becomes(subscription, status):
    path = f"/subscriptions/{subscription}"
    return until(f"subscription {status}",
                 lambda: (s := call("GET", path))["status"] == status and s)


def access(mailbox, wanted):
    path = f"/mailboxes/{mailbox}"
    until(f"access {wanted}", lambda: (m := call("GET", path))["access"] == wanted
          and m["pending"] is False)


def block(reseller, subscription, mailbox):
    drain(reseller)
    ends(subscription, 1)
    becomes(subscription, "grace")
    expect("mail without payment, first days", inbox(buyer) is None, False)
    ends(subscription, 6)
    # The message about the last day goes out.
    last = f"""SELECT count(*) FROM billing.subscriptions WHERE id = '{subscription}'
               AND array_to_string(notices, ' ') LIKE '%last_day%'"""
    until("message before the block", lambda: sql(last) == "1")
    expect("status on the last day", call("GET", f"/subscriptions/{subscription}")["status"], "grace")
    ends(subscription, 7)
    becomes(subscription, "blocked")


def main(reseller, customer, other):
    global buyer, sender
    buyer, sender = f"buyer@b{RUN}.example", f"sender@s{RUN}.example"
    make_domain(other, f"s{RUN}.example")
    make_mailbox(sender)
    make_domain(customer, f"b{RUN}.example")
    # As if their DNS were right.
    sql(f"""UPDATE mail.domains SET sending_since = now()
            WHERE customer_id IN ('{customer}', '{other}')""")
    new = {"address": buyer, "password": PASSWORD}
    call("POST", "/mailboxes", new, 409)
    ok("no mailbox without a subscription")

    if call("GET", "/tax-settings") == []:
        call("POST", "/tax-settings", {
            "valid_from": sql("SELECT billing.today()"), "legal_name": "Test only",
            "address": "Test only", "state_code": "27", "sac": "998315", "rate_bp": 0,
            "receipt_vouchers": True}, 201)
    call("PUT", f"/billing-profiles/{reseller}",
         {"legal_name": "Test buyer", "address": "Street 1", "state_code": "29"})
    plan = call("POST", "/plans", {
        "name": f"Live {RUN}", "mailboxes": 1, "storage_bytes": 100 * MIB, "domains": 1,
        "forwarders": 1, "aliases": 1, "api_access": False}, 201)["id"]
    call("POST", "/prices", {"plan": plan, "interval": "month", "base_minor": MONEY}, 201)
    order = {"customer": customer, "plan": plan, "interval": "month"}
    order["amount_minor"] = price = call("POST", "/subscriptions/preview", order)["amount_minor"]
    call("POST", "/subscriptions", order, 409, key="too-low")
    pay(reseller, price, "transfer 1")
    subscription = call("POST", "/subscriptions", order, 201, key="order")["id"]
    expect("repeated order", call("POST", "/subscriptions", order, 201, key="order")["id"],
           subscription)
    expect("balance after one order", balance(reseller), 0)
    mailbox = make_mailbox(buyer)
    call("POST", "/mailboxes", {**new, "address": f"second@b{RUN}.example"}, 409)
    expect("sending from a paid mailbox", send(sender, buyer, "paid"), True)
    arrives(buyer, "paid")
    ok("ordered from the wallet, charged once; the plan limits the mailboxes")

    block(reseller, subscription, mailbox)
    access(mailbox, "blocked")
    expect("sign-in while unpaid", inbox(buyer), None)
    expect("sending while unpaid", send(buyer, sender, "no"), False)
    expect("mail to an unpaid mailbox", send(sender, buyer, "meanwhile"), True)
    call("POST", f"/customers/{customer}/suspend", {"reason": "admin"})
    call("POST", f"/customers/{customer}/restore")
    access(mailbox, "blocked")
    ok("unpaid: 7 days of mail, then blocked; restoring the customer lifts nothing")

    owed = 1.3 * price
    pay(reseller, int(owed), "transfer 2")
    becomes(subscription, "active")
    access(mailbox, "full")
    arrives(buyer, "meanwhile")
    expect("mail from before", "paid" in inbox(buyer), True)
    expect("sending again", send(buyer, sender, "back"), True)
    if not 0 <= balance(reseller) < int(owed) - price:
        sys.exit(f"FAIL  the unpaid days were not charged: {balance(reseller)} left")
    ok("paid: open again within seconds, with the mail of the time in between")

    block(reseller, subscription, mailbox)
    call("POST", f"/customers/{customer}/suspend", {"reason": "abuse"})
    access(mailbox, "refused")
    pay(reseller, int(owed), "transfer 3")
    becomes(subscription, "active")
    access(mailbox, "refused")
    expect("sign-in after paying, suspended for abuse", inbox(buyer), None)
    call("POST", f"/customers/{customer}/restore")
    access(mailbox, "full")
    expect("sign-in after both", inbox(buyer) is None, False)
    ok("payment does not lift a suspension for abuse")

    drain(reseller)
    ends(subscription, 1)
    compose("kill", "billing-worker")
    pay(reseller, 2 * price, "transfer 4")
    ends(subscription, 1)
    compose("start", "billing-worker")
    becomes(subscription, "active")
    until("one renewal", lambda: balance(reseller) == price)
    time.sleep(5)
    expect("balance after a killed worker", balance(reseller), price)
    ok("renewed exactly once after the worker was killed")



admin = f"billing-{RUN}@platform.test"
sign_in(admin)
try:
    reseller = call("POST", "/resellers", {"kind": "reseller", "name": f"Billing {RUN}"}, 201)["id"]
    customer = call("POST", "/customers", {"name": f"Buyer {RUN}", "reseller": reseller}, 201)["id"]
    other = call("POST", "/customers", {"name": f"Sender {RUN}"}, 201)["id"]
    sql(f"UPDATE customer.customers SET billing_exempt = true WHERE id = '{other}'")
    try:
        main(reseller, customer, other)
    finally:
        compose("up", "-d", "--no-deps", "billing-worker")
        clean(customer)
        clean(other)
        drain(reseller)
    call("POST", f"/resellers/{reseller}/close")
    ok("everything removed")
finally:
    sql(f"""UPDATE billing.plans SET status = 'retired' WHERE name = 'Live {RUN}';
            UPDATE identity.users SET status = 'blocked' WHERE email = '{admin}'""")
