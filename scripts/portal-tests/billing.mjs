// The billing screens in a real browser, with money: a simulated Razorpay, the
// real API and the real billing worker. Every amount on a screen is compared
// with the database. Starts everything it needs, and removes it at the end:
//
//   node scripts/portal-tests/billing.mjs
//
// Needs Docker, the image resellermail/platform:dev, `pnpm install` and pdftotext.
// Uses the ports 3100 to 3106, 8100 to 8102, 25432 and 26379. SHOTS=<folder> also takes
// pictures and keeps the PDF files. KEEP=1 leaves everything running, and the
// next run uses it again. ONLY=<journey> runs one part.
import { execFileSync } from "node:child_process";
import { mkdirSync } from "node:fs";
import { request } from "node:http";
import path from "node:path";
import { setTimeout as wait } from "node:timers/promises";
import { call, person, PORTALS, rows, sql, start, until, worker } from "./billing/platform.mjs";

const { SHOTS, ONLY } = process.env;
const { razorpay, stop } = await start();
const { assert, ERROR, fits, open, settled, shoot, step, unique, WINDOW } = await import("./common.mjs");
const id = unique();
const one = (text) => rows(text)[0];
const rupees = new Intl.NumberFormat("en-IN", { style: "currency", currency: "INR" });
const money = (minor) => rupees.format(minor / 100);
const day = (value) => new Intl.DateTimeFormat("en-IN", { dateStyle: "medium", timeZone: "UTC" }).format(new Date(value));
const plain = (text) => text.replaceAll("\u00a0", " ");

// ---------------------------------------------------------------- tenants --

const today = sql("SELECT billing.today()");
if (sql("SELECT count(*) FROM billing.tax_settings") === "0") {
  await call("POST", "/tax-settings", {
    valid_from: today, legal_name: "Demo Mail Private Limited", address: "4 Park Street, Kolkata 700016",
    state_code: "19", sac: "998315", gstin: "19AAACD1234E1Z6", rate_bp: 1800, receipt_vouchers: true,
  });
  // They were valid last month as well.
  sql("UPDATE billing.tax_settings SET valid_from = valid_from - 100");
}
const plan = async (name, mailboxes, month, extra) => {
  const known = one(`SELECT id FROM billing.plans WHERE name = '${name}'`);
  if (known) return known.id;
  const made = await call("POST", "/plans", {
    name, mailboxes, storage_bytes: 5 * 1024 ** 3, domains: 3, forwarders: 5, aliases: 5, api_access: false,
  });
  for (const [interval, times] of [["month", 1], ["year", 10]]) {
    await call("POST", "/prices", { plan: made.id, interval, base_minor: month * times, extra_mailbox_minor: extra * times });
  }
  return made.id;
};
const starter = await plan("Starter Mail", 5, 299_00, 49_00);
await plan("Business Mail", 25, 1_499_00, 45_00);
const BENGALURU = { address: "8 Residency Road, Bengaluru 560025", state_code: "29" };
const KOLKATA = { address: "21 Camac Street, Kolkata 700017", state_code: "19" };
/** A direct customer with somebody who can pay. */
const directCustomer = async (name, address) => {
  const made = await call("POST", "/customers", { name: `${name} ${id}` });
  if (address) await call("PUT", `/billing-profiles/${made.id}`, { legal_name: `${name} LLP`, ...address });
  person(`${name.split(" ")[0]}-${id}`, "CUSTOMER_ADMIN", "customer", made.id);
  return made.id;
};
const browsers = {};
const as = async (portal, name) => {
  browsers[portal] ??= await open(PORTALS[portal]);
  return browsers[portal].as(name);
};

// ---------------------------------------------------------------- helpers --

const go = async (page, address) => {
  await page.goto(new URL(address, page.url()).href);
  await settled(page);
};
const button = (on, name) => on.getByRole("button", { name, exact: typeof name === "string" });
const dialog = (page) => page.locator(WINDOW).last();
const gone = (page) => page.locator(WINDOW).waitFor({ state: "detached" });
const content = async (page) => plain(await page.locator("#content").innerText());
const sees = (page, text) => page.locator("#content").getByText(text).filter({ visible: true }).first().waitFor();
const fact = async (page, label) =>
  plain((await page.locator("#content dt", { hasText: new RegExp(`^${label}$`) }).first().locator("xpath=following-sibling::dd").innerText()).trim());
/** The button is gone with what it did, so the heading of the page has the focus. */
const headingHasFocus = (page) => page.waitForFunction(() => document.activeElement?.tagName === "H1", null, { timeout: 5000 });
const payLink = (page) => page.getByRole("link", { name: /^Pay ₹/ });
const requestsOf = (tenant) =>
  rows(`SELECT id, status, purpose, amount_minor, url FROM billing.payment_requests
        WHERE '${tenant}' IN (buyer_reseller_id, buyer_customer_id) ORDER BY id`);
const paymentsOf = (tenant) =>
  rows(`SELECT id, outcome, amount_minor, provider_payment_id FROM billing.payments
        WHERE '${tenant}' IN (buyer_reseller_id, buyer_customer_id) ORDER BY id`);
const subscriptionOf = (customer) =>
  one(`SELECT s.id, s.status, s.period_start, s.period_end, p.name AS plan, s.extra_mailboxes
       FROM billing.subscriptions s JOIN billing.plans p ON p.id = s.plan_id
       WHERE customer_id = '${customer}' ORDER BY s.id DESC LIMIT 1`);
const becomes = (customer, status) =>
  until(`subscription ${status}`, () => subscriptionOf(customer)?.status === status);
/** The worker looks at everything about payments now, not in some minutes. */
const hurry = () =>
  sql(`UPDATE billing.payment_requests SET next_run_at = now() WHERE status IN ('creating', 'open', 'cancelling');
       UPDATE billing.refunds SET next_run_at = now() WHERE status IN ('requested', 'pending')`);
/** Lets the period end `days` ago, or in the future if negative. What was announced today was announced yesterday. */
const ended = (customer, days) =>
  sql(`UPDATE billing.subscriptions SET
         period_start = billing.today() - (${days}) - 30, period_end = billing.today() - (${days}),
         anchor_day = extract(day FROM billing.today() - (${days})),
         notices = ARRAY(SELECT replace(n, billing.today()::text, (billing.today() - 1)::text) FROM unnest(notices) n),
         next_run_at = now(), leased_until = NULL
       WHERE customer_id = '${customer}' AND status <> 'ended'`);
/** Unpaid until the mail is blocked, with the warning on the day before. */
const block = async (customer) => {
  ended(customer, 6);
  await until("warning before the block", () =>
    sql(`SELECT notices::text LIKE '%last_day%' FROM billing.subscriptions WHERE customer_id = '${customer}' AND status = 'grace'`) === "t");
  ended(customer, 7);
  // An open payment page is asked for once more before the block.
  await until("block", () => {
    sql(`UPDATE billing.subscriptions SET next_run_at = now() WHERE customer_id = '${customer}' AND leased_until IS NULL;
         UPDATE billing.payment_requests SET status = 'expired' WHERE buyer_customer_id = '${customer}' AND status = 'open'`);
    return subscriptionOf(customer).status === "blocked";
  });
};

/** Chooses a plan and gives the exact amount of the button, in paise. */
async function choose(page, name, { extra = 0 } = {}) {
  await page.getByRole("radio", { name: new RegExp(`^${name}`) }).check();
  await page.getByLabel("Extra mailboxes").fill(String(extra));
  // It names an amount only while that belongs to exactly this choice.
  const order = page.locator("#content button[type=submit]").filter({ hasText: "₹" });
  await order.waitFor();
  const amount = /₹([\d,]+)\.(\d\d)/.exec(await order.innerText());
  return { order, amount: amount && Number(amount[1].replaceAll(",", "") + amount[2]) };
}
/** Goes to the page of the provider, pays with a double click and closes it. */
async function payOnline(page, amount) {
  const [provider] = await Promise.all([page.waitForEvent("popup"), payLink(page).first().click()]);
  await provider.getByText(`INR ${(amount / 100).toFixed(2)}`).waitFor();
  await button(provider, "Pay now").dblclick();
  await provider.getByRole("heading", { name: /Payment successful|Already paid/ }).waitFor();
  await provider.close();
}
/** Downloads the file of a document and gives its text without line breaks. */
async function pdf(page, number, name) {
  const [file] = await Promise.all([
    page.waitForEvent("download", { timeout: 60_000 }),
    button(page, `Download ${number} as PDF`).click(),
  ]);
  const at = await file.path();
  assert.equal(file.suggestedFilename(), `${number.replaceAll("/", "-")}.pdf`);
  if (SHOTS) {
    mkdirSync(SHOTS, { recursive: true });
    await file.saveAs(path.join(SHOTS, `${name}.pdf`));
    execFileSync("pdftoppm", ["-r", "80", "-png", at, path.join(SHOTS, name)]);
  }
  // By lines and by columns: long texts go over more than one line.
  return ["-layout", "-raw"]
    .map((order) => plain(execFileSync("pdftotext", [order, at, "-"], { encoding: "utf8" })).replaceAll(/\s+/g, " "))
    .join("\n");
}
/** The document as the database has it, with its items. */
const documentOf = (where) =>
  one(`SELECT d.*, d.id AS id, (SELECT json_agg(i ORDER BY position) FROM billing.document_items i WHERE i.document_id = d.id) AS items,
              (SELECT json_agg(json_build_object('number', v.number, 'amount', a.amount_minor)) FROM billing.document_advances a
               JOIN billing.documents v ON v.id = a.voucher_id WHERE a.document_id = d.id) AS advances
       FROM billing.documents d WHERE ${where} ORDER BY d.id DESC LIMIT 1`);
const bare = (minor) => plain(money(minor)).replace("₹", "");
/** Screen and file of a document say what the database says. */
async function checkDocument(page, document, name) {
  await go(page, `/invoices/${document.id}`);
  const screen = await content(page);
  await shoot(page, SHOTS, name);
  const file = await pdf(page, document.number, `${name}-file`);
  for (const [where, text] of [["screen", screen], ["file", file]]) {
    const has = (value, what) => assert(text.includes(value), `${document.number}: ${what} "${value}" is not on the ${where}: ${text}`);
    has(document.number, "number");
    has(bare(document.total_minor), "total");
    has(bare(document.net_minor), "amount without tax");
    for (const part of ["cgst_minor", "sgst_minor", "igst_minor"]) {
      if (document[part] > 0) has(bare(document[part]), part);
    }
    has(document.buyer.legal_name, "buyer");
    has("Place of supply", "place of supply");
    for (const item of document.items) {
      has(item.description, "item");
      has(bare(item.net_minor), "amount of an item");
    }
    for (const advance of document.advances ?? []) {
      has(advance.number, "voucher");
      has(bare(advance.amount), "used advance");
    }
    if (document.reason) has(document.reason, "reason");
  }
  return screen;
}

const journeys = {};

// ------------------------------------------------ a customer of the platform --

journeys.order = async () => {
  const customer = await directCustomer("Lotus Legal");
  const { page, context, close } = await as("customer", `Lotus-${id}`);
  await go(page, "/subscription");
  await sees(page, "First enter the address for your invoices");
  await shoot(page, SHOTS, "01-address-first");
  await page.getByLabel("Legal name").fill("Lotus Legal LLP");
  await page.getByLabel("Address").fill(BENGALURU.address);
  await page.getByLabel("State", { exact: true }).selectOption("29");
  await button(page, "Save address").click();
  await page.getByRole("radio", { name: /^Starter Mail/ }).waitFor();
  await shoot(page, SHOTS, "02-choose-a-plan");
  const { order, amount } = await choose(page, "Starter Mail", { extra: 2 });
  assert.equal(amount, Math.round((299_00 + 2 * 49_00) * 1.18), "first period with two extra mailboxes and 18 % tax");
  assert.match(await content(page), /₹397\.00 \+ ₹71\.46 GST \(IGST, 18 %\)/);
  await shoot(page, SHOTS, "03-exact-amount");

  let release;
  razorpay.holds = new Promise((resolve) => (release = resolve));
  await order.dblclick();
  await sees(page, "is being prepared");
  await headingHasFocus(page);
  assert.equal(await payLink(page).count(), 0);
  await shoot(page, SHOTS, "04-page-to-pay-is-prepared");
  await page.reload();
  await sees(page, "is being prepared");
  release();
  razorpay.holds = null;
  await payLink(page).waitFor();
  const [request, ...others] = requestsOf(customer);
  assert.deepEqual([others.length, request.status, request.amount_minor], [0, "open", amount], "a double click ordered twice");
  assert.equal(await payLink(page).getAttribute("href"), request.url);
  assert.match(plain(await payLink(page).innerText()), new RegExp(money(amount).replace(".", "\\.")));
  await shoot(page, SHOTS, "05-page-to-pay-is-open");
  await go(page, "/");
  await shoot(page, SHOTS, "06-dashboard-before-payment");
  await page.goBack();
  await payLink(page).waitFor();
  assert.equal(requestsOf(customer).length, 1, "going back ordered again");
  step("first order: the exact amount, prepared and open; double click, reload and back order once");

  // Whoever comes back with a claim, or sends a forged or empty notification, gets nothing.
  const claim = "razorpay_payment_id=pay_x&razorpay_payment_link_status=paid&razorpay_signature=00";
  await go(page, `/subscription?${claim}&razorpay_payment_link_reference_id=${request.id.replaceAll("-", "")}`);
  await payLink(page).waitFor();
  const paid = { event: "payment_link.paid", payload: { payment_link: { entity: { id: razorpay.link(request.id).id, status: "paid" } } } };
  assert.equal(await razorpay.send(paid, "a wrong secret of the webhook"), 403);
  assert.equal(await razorpay.send(paid), 204);
  await until("the notification is worked off", () => sql("SELECT count(*) FROM billing.payment_webhooks WHERE processed_at IS NULL") === "0");
  assert.deepEqual([subscriptionOf(customer).status, paymentsOf(customer).length], ["pending", 0]);
  await page.reload();
  await payLink(page).waitFor();
  step("a return address, a forged signature and a true signature without a payment give nothing");

  const second = await context.newPage();
  await second.goto(`${PORTALS.customer}/subscription`);
  await payLink(second).waitFor();
  razorpay.notifies = false;
  await payOnline(page, amount);
  await sees(page, "Waiting for the confirmation");
  await sees(second, "to pay");
  assert.equal(subscriptionOf(customer).status, "pending");
  await shoot(page, SHOTS, "07-waiting-for-the-confirmation");
  // Whoever goes there once more cannot pay again.
  const [again] = await Promise.all([page.waitForEvent("popup"), page.getByRole("link", { name: /page to pay/ }).click()]);
  await again.getByRole("heading", { name: "Already paid" }).waitFor();
  await again.close();
  await page.bringToFront();
  razorpay.notifies = true;
  const link = razorpay.link(request.id);
  await Promise.all([razorpay.notify(link), razorpay.notify(link), razorpay.notify(link)]);
  for (const tab of [page, second]) {
    await sees(tab, "Active");
    assert.equal(await payLink(tab).count(), 0);
  }
  await page.getByText("The payment has arrived").first().waitFor();
  await shoot(page, SHOTS, "08-paid");
  const [payment, ...more] = paymentsOf(customer);
  assert.deepEqual([more.length, payment.outcome, payment.amount_minor], [0, "applied", amount], "paid twice");
  assert.equal(sql(`SELECT sum(total_minor) FROM billing.charges WHERE buyer_customer_id = '${customer}'`), String(amount));
  const now = subscriptionOf(customer);
  assert.match(await fact(page, "Paid period"), new RegExp(`^${day(now.period_start)} – `));
  assert.equal(await fact(page, "Mailboxes"), "7 (5 in the plan, 2 extra)");
  step("paid: both open tabs learn of it by themselves; three notifications count once");

  // The file of the invoice is not there yet.
  const invoice = documentOf(`d.buyer_customer_id = '${customer}'`);
  assert.deepEqual([invoice.kind, invoice.total_minor, invoice.payment_id], ["invoice", amount, payment.id]);
  await until("the file", () => sql(`SELECT count(*) FROM billing.document_files WHERE document_id = '${invoice.id}'`) === "1");
  const later = (when) =>
    sql(`UPDATE billing.document_file_work SET done_at = NULL, next_run_at = now() + interval '${when}' WHERE document_id = '${invoice.id}'`);
  sql(`DELETE FROM billing.document_files WHERE document_id = '${invoice.id}'`);
  later("1 hour");
  await go(page, "/invoices");
  const answers = [];
  const listen = (response) => response.url().endsWith("/pdf") && answers.push([response.status(), response.headers()["retry-after"]]);
  page.on("response", listen);
  await button(page, `Download ${invoice.number} as PDF`).dblclick();
  await sees(page, "The file is being written…");
  await shoot(page, SHOTS, "09-file-is-being-written");
  await until("the answer of the API", () => answers.length > 0);
  assert.deepEqual(answers, [[503, "30"]], "the file is asked for once, and the API says when to come back");
  const file = page.waitForEvent("download", { timeout: 60_000 });
  later("0 seconds");
  assert.equal((await file).suggestedFilename(), `${invoice.number.replaceAll("/", "-")}.pdf`);
  assert.equal(answers.at(-1)[0], 200);
  page.off("response", listen);
  browsers.customer.problems.splice(0, Infinity, ...browsers.customer.problems.filter((text) => !/^503 .*\/pdf$/.test(text)));
  await shoot(page, SHOTS, "10-invoices");
  await checkDocument(page, invoice, "11-invoice-of-a-payment");
  await go(page, "/subscription");
  await sees(page, "Online payments");
  assert.match(await content(page), new RegExp(payment.provider_payment_id));
  step("invoice of the payment: file that is not ready is waited for; screen, file and database agree");

  // More within the period: only paid it begins.
  await button(page, "Change").click();
  const change = await choose(page, "Business Mail", { extra: 2 });
  await shoot(page, SHOTS, "12-change");
  await change.order.click();
  await payLink(page).waitFor();
  assert.match(await fact(page, "Plan"), /Starter Mail/);
  await sees(page, "The change begins once the payment has arrived");
  await shoot(page, SHOTS, "13-change-to-pay");
  await payOnline(page, change.amount);
  await until("the change", () => subscriptionOf(customer).plan === "Business Mail");
  await page.locator("#content dd", { hasText: /^Business Mail$/ }).waitFor();
  assert.deepEqual(paymentsOf(customer).map((row) => row.amount_minor), [amount, change.amount]);
  assert.equal(subscriptionOf(customer).period_end, now.period_end, "a change must not move the period");
  step("change: the difference is paid online, then the new plan begins; the period stays");

  // The next period can be paid 7 days before.
  ended(customer, -5);
  await go(page, "/subscription");
  await until("a request for the renewal", () => requestsOf(customer).at(-1).purpose === "renewal" && requestsOf(customer).at(-1).status === "open");
  await page.reload();
  await payLink(page).waitFor();
  const renewal = requestsOf(customer).at(-1);
  assert.equal(renewal.amount_minor, Math.round((1_499_00 + 2 * 45_00) * 1.18));
  await sees(page, "The next period is paid once the payment has arrived");
  await shoot(page, SHOTS, "14-renewal-to-pay");
  // Nobody paid. The page to pay ended with it, and a new one is made while somebody looks at the screen.
  razorpay.end(renewal.id);
  hurry();
  await until("the end of the page to pay", () => requestsOf(customer).at(-1).status === "expired");
  sql("UPDATE billing.subscriptions SET notices = '{}'");
  razorpay.holds = new Promise((resolve) => (release = resolve));
  ended(customer, 1);
  await becomes(customer, "grace");
  await page.reload();
  await sees(page, "The next period is not paid");
  await sees(page, "is being prepared");
  await shoot(page, SHOTS, "15-unpaid-page-to-pay-is-prepared");
  release();
  razorpay.holds = null;
  await payLink(page).waitFor();
  await shoot(page, SHOTS, "16-unpaid");
  await go(page, "/");
  await sees(page, "The subscription is not paid");
  assert.match(await content(page), /Paid until/);
  assert.doesNotMatch(await content(page), /Renews on/, "nothing renews on a day that is over");
  await shoot(page, SHOTS, "17-dashboard-unpaid");
  await page.getByRole("link", { name: "Pay now" }).click();
  const before = subscriptionOf(customer);
  await payLink(page).waitFor();
  await payOnline(page, renewal.amount_minor);
  await sees(page, "Active");
  assert.equal(subscriptionOf(customer).period_start, before.period_end, "paid in time, so the new period follows the old one");
  step("unpaid: a new page to pay appears by itself; paid within 7 days, the periods follow each other");

  await block(customer);
  await go(page, "/");
  await sees(page, "nobody can use mail");
  await shoot(page, SHOTS, "18-dashboard-blocked");
  await go(page, "/subscription");
  await sees(page, "Your mail is blocked");
  await shoot(page, SHOTS, "19-blocked");
  await button(page, "Order again").click();
  const back = await choose(page, "Starter Mail");
  await sees(page, "includes 7 days that were used");
  await shoot(page, SHOTS, "20-order-after-the-block");
  await back.order.click();
  await payLink(page).waitFor();
  await sees(page, "Your mail is blocked");
  await shoot(page, SHOTS, "21-blocked-to-pay");
  await payOnline(page, back.amount);
  await sees(page, "Active");
  assert.equal(subscriptionOf(customer).period_start, today, "after a block the period starts with the payment");
  const last = documentOf(`d.buyer_customer_id = '${customer}'`);
  assert.deepEqual([last.items.length, last.total_minor], [2, back.amount], "the used days are an item of their own");
  await checkDocument(page, last, "22-invoice-after-the-block");
  step("blocked: ordered again and paid with the used days; the invoice names both");
  await fits(page);
  await close();
};

journeys.trouble = async () => {
  const customer = await directCustomer("Mango Tree", KOLKATA);
  const { page, context, close } = await as("customer", `Mango-${id}`);
  await go(page, "/subscription");
  // Two tabs, both with the exact amount before them.
  const second = await context.newPage();
  await second.goto(`${PORTALS.customer}/subscription`);
  const first = await choose(page, "Starter Mail");
  assert.match(await content(page), /CGST and SGST/);
  const other = await choose(second, "Starter Mail");
  // The answer to the first attempt gets lost, after the API has carried it out.
  const orders = (url) => url.pathname === "/api/v1/subscriptions";
  await page.route(orders, async (route) => { await route.fetch(); await route.abort(); }, { times: 1 });
  await first.order.click();
  await sees(page, "No connection to the server");
  await first.order.click();
  await payLink(page).waitFor();
  assert.equal(requestsOf(customer).length, 1, "the second attempt asked for money again");
  await other.order.click();
  await payLink(second).waitFor();
  await until("one open page to pay", () => requestsOf(customer).map((row) => row.status).join() === "cancelled,open");
  const [old, valid] = requestsOf(customer);
  await page.waitForFunction((url) => [...document.querySelectorAll("#content a")].some((link) => link.href === url), valid.url);
  assert.equal(await payLink(page).count(), 1);
  assert.equal(razorpay.link(old.id).status, "cancelled", "the first page can still be paid");
  step("a lost answer is asked for again without a second order; of two orders in two tabs only the last can be paid");

  // The provider refuses to make a page.
  razorpay.refuses = "The merchant is not activated.";
  await button(page, "Choose another plan").click();
  const refused = await choose(page, "Business Mail");
  await refused.order.click();
  await sees(page, "is being prepared");
  await until("the provider has refused for the last time", () => {
    sql(`UPDATE billing.payment_requests SET failures = 7, next_run_at = now()
         WHERE buyer_customer_id = '${customer}' AND status = 'creating' AND failures BETWEEN 1 AND 6`);
    hurry();
    return requestsOf(customer).at(-1).status === "failed";
  });
  await sees(page, "could not be made");
  await shoot(page, SHOTS, "30-page-to-pay-refused");
  await page.reload();
  await sees(page, "could not be made");
  razorpay.refuses = null;
  step("refused by the provider: the screen says so and offers to order again");

  await button(page, "Order again").click();
  const expired = await choose(page, "Starter Mail");
  await expired.order.click();
  await payLink(page).waitFor();
  razorpay.end(requestsOf(customer).at(-1).id);
  hurry();
  await sees(page, `The time to pay ${money(expired.amount)} is over`);
  assert.equal(await payLink(page).count(), 0);
  await shoot(page, SHOTS, "31-time-to-pay-is-over");
  step("expired: the screen notices it and offers to order again");

  // Somebody pays on the old page while the order is replaced in another tab.
  await button(page, "Order again").click();
  await (await choose(page, "Starter Mail")).order.click();
  await payLink(page).waitFor();
  const late = requestsOf(customer).at(-1);
  await button(page, "Withdraw the order").click();
  await button(dialog(page), "Withdraw order").click();
  await gone(page);
  await headingHasFocus(page);
  await until("the page to pay is closed", () => razorpay.link(late.id).status === "cancelled");
  razorpay.refundsBecome = "pending";
  await razorpay.pay(razorpay.link(late.id));
  await until("the late payment is on its way back", () => razorpay.refunds.length > 0 && paymentsOf(customer).length === 1);
  assert.equal(paymentsOf(customer)[0].outcome, "unapplied");
  await go(page, "/subscription");
  await sees(page, `${money(late.amount_minor)} being paid back`);
  await sees(page, "Not used");
  await shoot(page, SHOTS, "32-paid-too-late");
  const refund = razorpay.refunds.at(-1);
  assert.equal(refund.amount, late.amount_minor);
  await razorpay.finishRefund(refund, "processed");
  razorpay.refundsBecome = "processed";
  await sees(page, `${money(late.amount_minor)} paid back`);
  assert.equal(subscriptionOf(customer).status, "ended");
  await shoot(page, SHOTS, "33-paid-back");
  step("paid too late: gives nothing, is paid back in full, and the customer sees both");
  await close();
};

// ------------------------------------------------------------------ a master --

journeys.wallet = async () => {
  const master = (await call("POST", "/resellers", { name: `BlueWave ${id}`, kind: "master" })).id;
  person(`Master-${id}`, "MASTER_RESELLER", "master", master);
  person(`Cashier-${id}`, "CUSTOMER_ADMIN", "customer", (await call("POST", "/customers", { name: `Northwind ${id}`, reseller: master })).id);
  const customer = one(`SELECT id FROM customer.customers WHERE reseller_id = '${master}'`).id;
  const ledger = () => Number(sql(`SELECT balance_minor FROM reseller.reseller_wallets WHERE reseller_id = '${master}'`));
  const { page, context, close } = await as("reseller", `Master-${id}`);
  const balance = async (on) => (await fact(on, "Balance"));
  await go(page, "/wallet");
  await sees(page, "enter your billing address");
  assert.equal(await button(page, "Top up").count(), 0);
  await shoot(page, SHOTS, "40-wallet-without-address");
  await go(page, `/subscriptions/new?customer=${customer}`);
  await sees(page, "Your billing address is missing");
  assert.equal(await page.getByRole("radio").count(), 0, "nothing can be ordered without the address");
  assert.equal(await page.getByRole("link", { name: "Enter it now" }).getAttribute("href"), "/company");
  await shoot(page, SHOTS, "40a-order-without-address");
  await call("PUT", `/billing-profiles/${master}`, { legal_name: "BlueWave Hosting Private Limited", ...KOLKATA });
  await go(page, `/subscriptions/new?customer=${customer}`);
  await sees(page, "Your wallet has ₹0.00 to spend");
  const early = await choose(page, "Starter Mail");
  await sees(page, "which is too little for ₹352.82");
  assert.equal(await early.order.getAttribute("aria-disabled"), "true", "an order that the wallet cannot pay is not offered");
  assert.equal(await page.locator("#content").getByRole("link", { name: "Add money" }).getAttribute("href"), "/wallet");
  await shoot(page, SHOTS, "40b-order-with-an-empty-wallet");
  step("order page: a missing address and an empty wallet are said before the order, with the way to repair them");
  await go(page, "/wallet");
  await button(page, "Top up").click();
  await dialog(page).getByLabel("Amount (₹)").fill("0.50");
  await button(dialog(page), "Continue").click();
  await button(dialog(page), "Go on to pay ₹0.50").click();
  await dialog(page).getByText("₹0.50 cannot be paid online").waitFor();
  await dialog(page).getByLabel("Amount (₹)").fill("2,000.50");
  await button(dialog(page), "Continue").click();
  await shoot(page, SHOTS, "41-top-up-exact-amount");
  let release;
  razorpay.holds = new Promise((resolve) => (release = resolve));
  await button(dialog(page), "Go on to pay ₹2,000.50").dblclick();
  await gone(page);
  await sees(page, "is being prepared");
  await shoot(page, SHOTS, "42-top-up-is-prepared");
  release();
  razorpay.holds = null;
  await payLink(page).waitFor();
  assert.deepEqual(requestsOf(master).map((row) => [row.purpose, row.status, row.amount_minor]), [["top_up", "open", 2000_50]]);
  const second = await context.newPage();
  await second.goto(`${PORTALS.reseller}/wallet`);
  await payLink(second).waitFor();
  assert.equal(await balance(second), "₹0.00");
  await shoot(page, SHOTS, "43-top-up-to-pay");
  razorpay.notifies = false;
  await payOnline(page, 2000_50);
  await sees(page, "Waiting for the confirmation");
  assert.equal(await balance(page), "₹0.00", "the wallet counts money that has not arrived");
  await shoot(page, SHOTS, "44-top-up-waits-for-confirmation");
  razorpay.notifies = true;
  const link = razorpay.link(requestsOf(master)[0].id);
  await Promise.all([razorpay.notify(link), razorpay.notify(link)]);
  for (const tab of [page, second]) {
    await tab.locator("#content dd", { hasText: /^₹2,000\.50$/ }).first().waitFor();
    assert.equal(await payLink(tab).count(), 0);
  }
  await page.getByText("The payment has arrived").first().waitFor();
  assert.deepEqual([ledger(), paymentsOf(master).length], [2000_50, 1]);
  await shoot(page, SHOTS, "45-top-up-paid");
  step("top-up: exact amount, double click asks once; both tabs show the balance once the payment has arrived, not before");

  const voucher = documentOf(`d.buyer_reseller_id = '${master}'`);
  assert.deepEqual([voucher.kind, voucher.total_minor], ["receipt_voucher", 2000_50]);
  await checkDocument(page, voucher, "46-receipt-voucher");
  step("receipt voucher: screen, file and database agree");

  // Neither paid nor made.
  for (const [amount, end, text] of [["150", () => razorpay.end(requestsOf(master).at(-1).id), "is over"], ["160", null, "could not be made"]]) {
    if (!end) razorpay.refuses = "The merchant is not activated.";
    await go(page, "/wallet");
    await button(page, "Top up").click();
    await dialog(page).getByLabel("Amount (₹)").fill(amount);
    await button(dialog(page), "Continue").click();
    await dialog(page).locator("button[type=submit]", { hasText: "Go on to pay" }).click();
    if (end) {
      await payLink(page).waitFor();
      end();
      hurry();
    } else {
      await sees(page, "is being prepared");
      await until("the provider has refused for the last time", () => {
        sql(`UPDATE billing.payment_requests SET failures = 7 WHERE buyer_reseller_id = '${master}' AND status = 'creating' AND failures BETWEEN 1 AND 6`);
        hurry();
        return requestsOf(master).at(-1).status === "failed";
      });
    }
    await sees(page, text);
    await shoot(page, SHOTS, end ? "47-top-up-not-paid-in-time" : "48-top-up-refused");
  }
  razorpay.refuses = null;
  assert.equal(ledger(), 2000_50);
  step("top-ups that expired or were refused say so, and change nothing");

  // Sold from the wallet, billed at the beginning of the next month.
  await go(page, `/subscriptions/new?customer=${customer}`);
  const first = await choose(page, "Starter Mail", { extra: 1 });
  await shoot(page, SHOTS, "49-order-from-the-wallet");
  await first.order.click();
  await page.getByRole("heading", { name: `Subscription of Northwind ${id}` }).waitFor();
  await settled(page);
  await headingHasFocus(page);
  await button(page, "Change").click();
  const more = await choose(page, "Business Mail", { extra: 1 });
  await more.order.click();
  await gone(page);
  await headingHasFocus(page);
  assert.equal(ledger(), 2000_50 - first.amount - more.amount);
  await go(page, "/invoices");
  await shoot(page, SHOTS, "50-invoices-before-the-first-month");
  // Everything of today happened in the last month.
  const moved = "date_trunc('month', billing.today())::timestamp - interval '10 days'";
  sql(`SET session_replication_role = replica;
       UPDATE billing.charges SET created_at = ${moved} WHERE buyer_reseller_id = '${master}';
       UPDATE billing.documents SET issued_on = (${moved})::date WHERE buyer_reseller_id = '${master}'`);
  worker("restart");
  await until("the invoice of the month", () => documentOf(`d.buyer_reseller_id = '${master}'`).kind === "invoice");
  const invoice = documentOf(`d.buyer_reseller_id = '${master}'`);
  assert.deepEqual([invoice.items.length, invoice.total_minor], [2, first.amount + more.amount]);
  assert.deepEqual(invoice.advances, [{ number: voucher.number, amount: first.amount + more.amount }]);
  await until("its file", () => sql(`SELECT count(*) FROM billing.document_files WHERE document_id = '${invoice.id}'`) === "1");
  await checkDocument(page, invoice, "51-monthly-invoice");
  await go(page, "/statement");
  for (const amount of [first.amount, more.amount]) await sees(page, money(amount));
  assert.equal(await page.getByRole("link", { name: "Show invoice" }).count(), 2);
  await shoot(page, SHOTS, "52-statement");
  step("monthly invoice: two items and the advance that it uses up");

  // The administrator corrects and pays back.
  const admin = await as("admin", "admin");
  const boss = admin.page;
  await go(boss, `/invoices/${invoice.id}`);
  await button(boss, `Credit note for ${invoice.items[0].description}`).click();
  await dialog(boss).getByLabel("Amount without tax (₹)").fill("100");
  await dialog(boss).getByLabel("Reason").fill("Service was not available for two days");
  await shoot(boss, SHOTS, "53-credit-note-dialog");
  const middle = ledger();
  await button(dialog(boss), "Issue credit note").dblclick();
  await gone(boss);
  await sees(boss, "was issued");
  const note = documentOf(`d.buyer_reseller_id = '${master}' AND kind = 'credit_note'`);
  assert.deepEqual([note.total_minor, ledger() - middle], [118_00, 118_00], "a double click must credit once");
  await until("its file", () => sql(`SELECT count(*) FROM billing.document_files WHERE document_id = '${note.id}'`) === "1");
  await checkDocument(boss, note, "54-credit-note");
  await go(page, `/invoices/${note.id}`);
  await sees(page, "Corrects invoice");
  await go(page, "/wallet");
  await sees(page, "+ ₹118.00");
  step("credit note: written once, in the wallet at once; screen, file and database agree");

  await go(boss, "/payments");
  const row = boss.getByRole("row", { name: new RegExp(`BlueWave ${id}`) });
  await button(row, /^Pay back/).click();
  await dialog(boss).getByLabel("Amount (₹)").fill("50");
  await shoot(boss, SHOTS, "55-pay-back-dialog");
  razorpay.refundsBecome = "pending";
  await button(dialog(boss), "Pay back").dblclick();
  await gone(boss);
  await row.getByText("₹50.00 being paid back").waitFor();
  assert.equal(ledger(), middle + 118_00 - 50_00, "the amount leaves the wallet at once, and once");
  await until("the provider was asked", () => razorpay.refunds.at(-1)?.amount === 50_00);
  await shoot(boss, SHOTS, "56-payments-being-paid-back");
  await razorpay.finishRefund(razorpay.refunds.at(-1), "processed");
  await row.getByText("₹50.00 paid back").waitFor();
  await until("the refund voucher", () => documentOf(`d.buyer_reseller_id = '${master}'`).kind === "refund_voucher");
  const back = documentOf(`d.buyer_reseller_id = '${master}'`);
  assert.equal(back.total_minor, 50_00);
  await until("its file", () => sql(`SELECT count(*) FROM billing.document_files WHERE document_id = '${back.id}'`) === "1");
  await checkDocument(boss, back, "57-refund-voucher");
  step("refund: leaves the wallet at once, once; the voucher follows");

  await go(boss, "/payments");
  await button(row, /^Pay back/).click();
  await dialog(boss).getByLabel("Amount (₹)").fill("40");
  await button(dialog(boss), "Pay back").click();
  await gone(boss);
  await until("the provider was asked", () => razorpay.refunds.at(-1)?.amount === 40_00);
  await razorpay.finishRefund(razorpay.refunds.at(-1), "failed");
  await row.getByText("₹40.00 refund refused").waitFor();
  razorpay.refundsBecome = "processed";
  assert.equal(ledger(), middle + 118_00 - 50_00);
  await shoot(boss, SHOTS, "58-payments-refund-refused");
  await go(page, "/wallet");
  await sees(page, "Refund returned");
  assert.doesNotMatch(await content(page), /[0-9a-f]{8}-[0-9a-f]{4}-/, "an ID of ours says nothing to people");
  await shoot(page, SHOTS, "59-wallet-with-all-kinds");
  assert.equal(await balance(page), plain(money(ledger())));
  step("refused refund: the money is back in the wallet, and everybody sees why");

  // A bank transfer that the bank took back.
  await call("POST", `/wallets/${master}/adjustments`, { kind: "payment", direction: "credit", amount_minor: 70_00, reference: `UTR ${id}` }, `bank-${id}`);
  await go(boss, `/wallets/${master}`);
  await button(boss, `Take back the payment UTR ${id}`).click();
  await button(dialog(boss), "Take back payment").dblclick();
  await gone(boss);
  await headingHasFocus(boss);
  assert.equal(ledger(), middle + 118_00 - 50_00);
  await shoot(boss, SHOTS, "59a-bank-transfer-taken-back");
  step("bank transfer taken back: once; the focus goes to the heading");

  // The wallet is empty when the customer has to be renewed.
  await call("POST", `/wallets/${master}/adjustments`, { kind: "correction", direction: "debit", amount_minor: ledger(), reference: `empty ${id}` }, `empty-${id}`);
  ended(customer, 1);
  await becomes(customer, "grace");
  const buyer = await as("customer", `Cashier-${id}`);
  const subscription = subscriptionOf(customer).id;
  await go(page, "/subscriptions");
  await sees(page, "Unpaid");
  await shoot(page, SHOTS, "60-subscriptions-unpaid");
  await go(page, `/subscriptions/${subscription}`);
  await sees(page, "by itself as soon as your wallet covers it");
  await go(boss, `/subscriptions/${subscription}`);
  await sees(boss, `by itself as soon as the wallet of BlueWave ${id} covers it`);
  assert.equal(await boss.locator("[data-slot=alert]").getByRole("link", { name: "wallet" }).getAttribute("href"), `/wallets/${master}`);
  await shoot(boss, SHOTS, "61a-admin-says-whose-wallet-pays");
  await shoot(page, SHOTS, "61-subscription-unpaid");
  await go(page, "/");
  await shoot(page, SHOTS, "62-dashboard-of-master-unpaid");
  await go(buyer.page, "/subscription");
  assert.doesNotMatch(await content(buyer.page), /₹|Order|Online payments/, "a customer of a reseller sees money");
  await shoot(buyer.page, SHOTS, "63-customer-of-reseller-unpaid");
  await block(customer);
  await go(page, `/subscriptions/${subscription}`);
  await sees(page, "is blocked because nothing was paid");
  await shoot(page, SHOTS, "64-subscription-blocked");
  await go(buyer.page, "/subscription");
  await sees(buyer.page, "Your mail is blocked");
  await shoot(buyer.page, SHOTS, "65-customer-of-reseller-blocked");
  await go(boss, `/customers/${customer}`);
  await sees(boss, "Blocked, unpaid");
  await shoot(boss, SHOTS, "66-admin-customer-blocked");
  // Paid with a top-up, seen on the page of the subscription without a reload.
  const wallet = await context.newPage();
  await wallet.goto(`${PORTALS.reseller}/wallet`);
  await button(wallet, "Top up").click();
  await dialog(wallet).getByLabel("Amount (₹)").fill("5000");
  await button(dialog(wallet), "Continue").click();
  await button(dialog(wallet), "Go on to pay ₹5,000.00").click();
  await payLink(wallet).waitFor();
  await payOnline(wallet, 5000_00);
  await becomes(customer, "active");
  // Looking at the other tabs again is enough.
  for (const tab of [page, buyer.page]) {
    await tab.evaluate(() => window.dispatchEvent(new Event("focus")));
    await tab.locator("#content").getByText("Active", { exact: true }).waitFor();
  }
  const owed = sql(`SELECT count(*) FROM billing.charges WHERE buyer_reseller_id = '${master}' AND kind = 'grace'`);
  assert.equal(owed, "1", "the used days are charged");
  step("unpaid and blocked for a master, its customer and the administrator; a top-up opens it again by itself");
  for (const who of [admin, buyer, { close }]) await who.close();
};

// --------------------------------------------------------- the administrator --

journeys.admin = async () => {
  const customer = await directCustomer("Kaveri Textiles", BENGALURU);
  const buyer = await as("customer", `Kaveri-${id}`);
  await go(buyer.page, "/subscription");
  const { order, amount } = await choose(buyer.page, "Starter Mail");
  await order.click();
  await payLink(buyer.page).waitFor();
  const { page, close } = await as("admin", "admin");
  await go(page, "/payment-requests?request_status=open");
  const asked = page.getByRole("row", { name: new RegExp(`Kaveri Textiles ${id}`) });
  assert.match(plain(await asked.innerText()), new RegExp(`${money(amount).replace(".", "\\.")}[\\s\\S]*Waiting for payment[\\s\\S]*until `));
  await shoot(page, SHOTS, "70-payment-requests");
  const subscription = subscriptionOf(customer).id;
  await go(page, `/subscriptions/${subscription}`);
  await sees(page, "has not paid yet");
  assert.match(await fact(page, "To be paid online"), new RegExp(`^${money(amount).replace(".", "\\.")} until`));
  await shoot(page, SHOTS, "71-admin-subscription-waits");

  // Another amount than we asked for is credited to nobody.
  const link = razorpay.link(requestsOf(customer)[0].id);
  link.amount = 1_00;
  await razorpay.pay(link);
  await until("the payment that fits nothing", () => paymentsOf(customer)[0]?.outcome === "unmatched");
  assert.equal(subscriptionOf(customer).status, "pending");
  await go(page, "/payments?outcome=unmatched");
  const strange = page.getByRole("row", { name: new RegExp(`Kaveri Textiles ${id}`) });
  assert.match(plain(await strange.innerText()), /₹1\.00[\s\S]*Not assigned/);
  await shoot(page, SHOTS, "72-payment-not-assigned");
  step("administrator: requests and payments with their amounts; a wrong amount gives nothing and is shown");

  const month = one(`SELECT count(*) AS count, sum(amount_minor) AS sum FROM billing.payments WHERE outcome = 'applied'
                     AND created_at >= date_trunc('month', now(), 'Asia/Kolkata')`);
  await go(page, "/");
  const figure = plain(await page.locator("#content a", { hasText: "Online payments this month" }).innerText());
  assert(figure.includes(money(month.sum ?? 0)) && figure.includes(`${month.count} payment`), figure);
  const without = await directCustomer("Nilgiri Tea");
  await go(page, `/subscriptions/new?customer=${without}`);
  await sees(page, `The billing address of Nilgiri Tea ${id} is missing`);
  assert.equal(await page.getByRole("link", { name: "Enter it now" }).getAttribute("href"), `/customers/${without}?tab=billing`);
  person(`Agent-${id}`, "SUPPORT_AGENT", "platform");
  const agent = await as("admin", `Agent-${id}`);
  await go(agent.page, "/subscriptions/new");
  await sees(agent.page, "This page is not a part of your role");
  await agent.close();
  step("administrator: figure of the online payments, missing address of a customer, support agents cannot order");

  for (const at of ["/payments", "/payment-requests", "/invoices", "/wallets", "/subscriptions", "/"]) {
    await go(page, at);
    assert.equal(await page.locator(`#content ${ERROR}`).count(), 0, at);
    await fits(page);
    await shoot(page, SHOTS, `73-admin${at === "/" ? "-dashboard" : at.replace("/", "-")}`);
  }
  await go(page, `/customers/${customer}`);
  await page.getByRole("navigation", { name: `Kaveri Textiles ${id}` }).getByText("Billing", { exact: true }).click();
  await settled(page);
  await sees(page, "Not assigned");
  await shoot(page, SHOTS, "74-admin-customer-billing");
  step("administrator: all lists of money fit on a phone");
  for (const who of [buyer, { close }]) await who.close();
};

journeys.brand = async () => {
  const master = (await call("POST", "/resellers", { name: `Violet ${id}`, kind: "master" })).id;
  person(`Violet-${id}`, "MASTER_RESELLER", "master", master);
  const customer = (await call("POST", "/customers", { name: `Sunrise ${id}`, reseller: master })).id;
  person(`Sunrise-${id}`, "CUSTOMER_ADMIN", "customer", customer);
  await call("PUT", `/brands/${master}`, { name: `Violet Mail ${id}`, color: "#6d28d9", subdomain: `violet-${id}` }).catch(async () => {
    // Only the master itself sets the look; the platform switches it off.
    const { page, close } = await as("reseller", `Violet-${id}`);
    await go(page, "/brand");
    await page.getByLabel("Name", { exact: true }).fill(`Violet Mail ${id}`);
    await page.getByLabel("Main colour", { exact: true }).fill("#6d28d9");
    await page.getByLabel(/^Address of your customers/).fill(`violet-${id}`);
    await button(page, "Save brand").click();
    await page.getByText("saved").first().waitFor();
    await close();
  });
  const branded = PORTALS.customer.replace("localhost", `violet-${id}.localhost`);
  const visitor = await browsers.customer?.browser.newPage() ?? await (await open(PORTALS.customer)).browser.newPage();
  await visitor.goto(branded);
  await visitor.getByText(`Violet Mail ${id}`).first().waitFor();
  const { page, close } = await as("admin", "admin");
  await go(page, `/resellers/${master}`);
  await shoot(page, SHOTS, "80-brand-in-use");
  await button(page, "Switch off").click();
  await dialog(page).getByLabel("Reason").fill("The name imitates another company");
  await shoot(page, SHOTS, "81-switch-brand-off");
  await button(dialog(page), "Switch brand off").click();
  await gone(page);
  await sees(page, "Switched off");
  await shoot(page, SHOTS, "82-brand-switched-off-admin");
  const owner = await as("reseller", `Violet-${id}`);
  await go(owner.page, "/brand");
  await sees(owner.page, "The name imitates another company");
  await shoot(owner.page, SHOTS, "83-brand-switched-off-owner");
  // The portals remember a look for a minute.
  // Asked without the scripts of the page: each of its visits renews the session, which has a limit.
  const answer = () => new Promise((resolve, reject) =>
    request(PORTALS.customer, { headers: { host: new URL(branded).host } }, (reply) => resolve(reply.resume().statusCode)).on("error", reject).end());
  await until("the address of the brand ends", async () => (await answer()) === 404, 90);
  assert.equal((await visitor.goto(branded)).status(), 404);
  await shoot(visitor, SHOTS, "84-address-of-switched-off-brand");
  const member = await as("customer", `Sunrise-${id}`);
  await go(member.page, "/");
  assert(!(await member.page.locator("body").innerText()).includes("Violet Mail"));
  await shoot(member.page, SHOTS, "85-customer-of-switched-off-brand");
  await button(page, "Switch on").click();
  await button(dialog(page), "Switch brand on").click();
  await gone(page);
  await until("the brand is back", async () => (await answer()) === 200, 90);
  await visitor.goto(branded);
  await visitor.getByText(`Violet Mail ${id}`).first().waitFor();
  step("brand switched off: the owner reads why, its address ends, its customers go on without it; and back");
  for (const who of [owner, member, { close }]) await who.close();
};

let failed = null;
try {
  for (const [name, journey] of Object.entries(journeys)) {
    if (ONLY && !ONLY.split(",").includes(name)) continue;
    await journey();
  }
  for (const browser of Object.values(browsers)) await browser.finish();
} catch (error) {
  failed = error;
  if (SHOTS) {
    let count = 0;
    for (const { browser } of Object.values(browsers)) {
      for (const context of browser.contexts()) {
        for (const page of context.pages()) await page.screenshot({ path: path.join(SHOTS, `failed-${count++}.png`), fullPage: true }).catch(() => undefined);
      }
    }
  }
  for (const { browser } of Object.values(browsers)) await browser.close().catch(() => undefined);
} finally {
  await wait(100);
  await stop();
}
if (failed) {
  console.error(failed);
  process.exit(1);
}
