// Ordering a subscription with the exact amount next to the choice, in a real browser:
// the button orders only what the API has just named, and only once.
//   node scripts/portal-tests/order.mjs
// Needs the accounts of scripts/demo-data.py. Orders nothing: every answer about money is made up.
import { assert, ERROR, fits, NOTICES, open, settled, shoot, step } from "./common.mjs";

const PORTAL = process.env.PORTAL ?? "http://localhost:3001";
const { SHOTS } = process.env;
const browser = await open(PORTAL);
const { page, close } = await browser.as("reseller");
page.setDefaultTimeout(8000);

const CUSTOMER = "00000000-0000-7000-8000-000000000001";
const SUBSCRIPTION = "00000000-0000-7000-8000-000000000002";
const STARTER = "00000000-0000-7000-8000-00000000000a";
const BUSINESS = "00000000-0000-7000-8000-00000000000b";
const NOW = new Date().toISOString();
const included = { mailboxes: 5, storage_bytes: 5 * 1024 ** 3, domains: 1, aliases: 5, forwarders: 5, api_access: false };
const plans = [
  { id: STARTER, name: "Starter Mail", offers: [{ interval: "month", base_minor: 100_00, extra_mailbox_minor: 10_00 }] },
  { id: BUSINESS, name: "Business Mail", offers: [{ interval: "month", base_minor: 500_00, extra_mailbox_minor: null }, { interval: "year", base_minor: 5000_00, extra_mailbox_minor: null }] },
].map((plan) => ({ ...plan, ...included, status: "active", description: null, created_at: NOW }));
const customer = { id: CUSTOMER, name: "Made Up Traders", status: "active", reseller: null, reseller_name: null, subscription_state: null, plan_name: null, created_at: NOW };
const subscription = {
  id: SUBSCRIPTION, customer: CUSTOMER, customer_name: customer.name, status: "active", interval: "month", extra_mailboxes: 0, cancel_at_period_end: false,
  period_start: "2026-12-01", period_end: "2027-01-01", created_at: NOW, next: null, payment: null, price: null, sale_price: null,
  plan: { ...included, id: STARTER, name: "Starter Mail" },
};
/** The amounts of this file: 18 % more than the price, so that nobody mistakes a price for the amount. */
const quoteOf = ({ plan, interval, extra_mailboxes: extra }) => {
  const net = plans.find((one) => one.id === plan).offers.find((offer) => offer.interval === interval).base_minor + extra * 10_00;
  const tax = Math.round(net * 0.18);
  return {
    amount_minor: net + tax, net_minor: net, igst_minor: tax, cgst_minor: 0, sgst_minor: 0, tax_rate_bp: 1800, effect: "now",
    period_start: "2026-12-26", period_end: "2027-01-26", owed_days: 0, renewal_minor: net + tax, too_much: null,
  };
};
const ok = (data) => ({ json: { data } });
const refused = (status, code, message, fields) => ({ status, json: { error: { code, message, fields } } });

// What the API answers. Each part of the test replaces what it needs.
let balance = 1_00_000_00;
let previews, orders, preview, order;
const fresh = () => {
  previews = [];
  orders = [];
  preview = (choice) => ok(quoteOf(choice));
  order = () => ({ status: 201, ...ok(subscription) });
};
fresh();
const answers = async (path, method, reply) => {
  await page.route(path, async (route) => {
    const request = route.request();
    if (request.method() !== method) return route.fallback();
    const answer = await reply(request);
    // The page may not wait for it any more.
    await (answer === "lost" ? route.abort() : route.fulfill(answer)).catch(() => undefined);
  });
};
await answers(/\/api\/v1\/plans\?/, "GET", () => ok(plans));
await answers(/\/api\/v1\/prices\?/, "GET", () => ok([]));
await answers(`**/api/v1/customers/${CUSTOMER}`, "GET", () => ok(customer));
await answers("**/api/v1/wallets/*", "GET", () => ok({ reseller: CUSTOMER, reseller_name: "Us", balance_minor: balance, credit_limit_minor: 0, currency: "INR", updated_at: NOW }));
await answers(`**/api/v1/subscriptions/${SUBSCRIPTION}`, "GET", () => ok(subscription));
const asked = (request) => {
  previews.push(request.postDataJSON());
  return preview(request.postDataJSON(), previews.length);
};
const ordered = (request) => {
  orders.push({ body: request.postDataJSON(), key: request.headers()["idempotency-key"] });
  return order(orders.length);
};
await answers("**/api/v1/subscriptions/preview", "POST", asked);
await answers(`**/api/v1/subscriptions/${SUBSCRIPTION}/preview`, "POST", asked);
await answers("**/api/v1/subscriptions", "POST", ordered);
await answers(`**/api/v1/subscriptions/${SUBSCRIPTION}/change`, "POST", ordered);

const go = async (address) => {
  await page.goto(PORTAL + address);
  await settled(page);
};
const begin = async () => {
  fresh();
  await go(`/subscriptions/new?customer=${CUSTOMER}`);
  await plan("Starter Mail").waitFor();
};
const plan = (name) => page.getByRole("radio", { name: new RegExp(`^${name}`) });
const extra = page.getByLabel("Extra mailboxes");
/** The one button that orders. */
const button = page.locator("#content button[type=submit]");
const summary = page.locator("#content form", { has: page.locator("button[type=submit]") });
/** The button with exactly this text can be used. */
const offers = (text) =>
  page.waitForFunction((wanted) => {
    const found = document.querySelector("#content button[type=submit]");
    return found?.textContent.trim() === wanted && found.getAttribute("aria-disabled") !== "true";
  }, text).catch(async () => assert.fail(`the button does not offer “${text}”, but: ${await button.innerText()}, aria-disabled ${await button.getAttribute("aria-disabled")}`));
/** The summary says all of this. What was hidden appears a few frames later. */
async function says(parts, where = summary) {
  for (const part of parts) {
    await page.waitForFunction(([form, text]) => form.innerText.includes(text), [await where.elementHandle(), part])
      .catch(async () => assert.fail(`“${part}” is not said, but: ${await where.innerText()}`));
  }
}
const idle = async (text) => assert.equal(await button.getAttribute("aria-disabled"), "true", text);
/** An amount is visible or read aloud, also in the button. */
const shows = async (amount) => (await summary.innerText()).includes(amount);

// --- The amount follows the choice
{
  await begin();
  assert.equal(await button.count(), 1, "one button orders");
  await idle("nothing is chosen yet");
  await page.waitForTimeout(700);
  assert.equal(previews.length, 0, "without a plan nothing is asked");
  await button.click({ force: true });

  await plan("Starter Mail").check();
  await offers("Order for ₹118.00");
  assert.deepEqual(previews, [{ customer: CUSTOMER, plan: STARTER, interval: "month", extra_mailboxes: 0 }]);
  await says(["Now, with tax", "₹118.00", "₹100.00 + ₹18.00 GST (IGST, 18 %)", "26 Dec 2026 – 25 Jan 2027", "Each renewal, at today’s prices", "₹118.00 with tax", "The amount leaves your wallet now", "Starter Mail, paid monthly"]);
  const said = summary.getByRole("status");
  await says(["₹118.00"], said); // read aloud
  await shoot(page, SHOTS, "order-1-amount");

  // Typed quickly: only the last number is asked for.
  await extra.fill("");
  await extra.pressSequentially("12", { delay: 60 });
  await idle("the amount belongs to another choice");
  assert(!(await shows("₹118.00")), "the old amount does not look valid");
  await offers("Order for ₹259.60");
  assert.equal(previews.length, 2, "one question after the last change");
  assert.equal(previews[1].extra_mailboxes, 12);
  await says(["₹259.60"], said);

  // There and back: that amount is known.
  await extra.fill("13");
  await extra.fill("12");
  await offers("Order for ₹259.60");
  await page.waitForTimeout(700);
  assert.equal(previews.length, 2, "nothing is asked twice for the same choice");

  await extra.fill("");
  await page.getByText("Enter a whole number.").waitFor();
  assert.equal(await extra.getAttribute("aria-invalid"), "true");
  await idle("no number, no order");
  await extra.fill("10001");
  await page.getByText("Enter between 0 and 10000.").waitFor();
  await idle("a number that is too large");
  assert.equal(previews.length, 2, "what cannot be right is not asked");
  await page.keyboard.press("Enter");
  assert.equal(orders.length, 0, "nothing was ordered on the way");
  step("the amount follows the choice, is asked once for each, and the button is off until it fits");
}

// --- Answers in the wrong order
{
  await begin();
  const waiting = [];
  preview = (choice) => new Promise((resolve) => waiting.push(() => resolve(ok(quoteOf(choice)))));
  await plan("Starter Mail").check();
  await page.waitForRequest("**/subscriptions/preview");
  await plan("Business Mail").check();
  await page.waitForRequest("**/subscriptions/preview");
  await idle("no answer yet");
  waiting[1]();
  await offers("Order for ₹590.00");
  waiting[0]();
  await page.waitForTimeout(400);
  await offers("Order for ₹590.00");
  assert(!(await shows("₹118.00")), "an older answer replaced the newer one");
  step("an older answer that comes late is ignored");
}

// --- A double click
{
  await begin();
  await plan("Starter Mail").check();
  await extra.fill("2");
  await offers("Order for ₹141.60");
  let release;
  order = () => new Promise((resolve) => (release = () => resolve({ status: 201, ...ok(subscription) })));
  await button.dblclick();
  await page.waitForTimeout(200);
  await button.click({ force: true });
  // The choice stays what it was when it was ordered.
  await plan("Business Mail").click({ force: true, timeout: 500 }).catch(() => undefined);
  assert(await plan("Starter Mail").isChecked(), "the choice changes while its order is on its way");
  release();
  await page.waitForURL(`**/subscriptions/${SUBSCRIPTION}`);
  await page.locator(NOTICES).getByText("The subscription has started.").waitFor();
  assert.equal(orders.length, 1, "a double click ordered twice");
  assert.deepEqual(orders[0].body, { customer: CUSTOMER, plan: STARTER, interval: "month", extra_mailboxes: 2, amount_minor: 141_60 });
  assert.match(orders[0].key, /^[0-9a-f-]{36}$/);
  step("a double click sends one order, with the shown choice and amount");
}

// --- A lost answer
{
  await begin();
  await plan("Starter Mail").check();
  await offers("Order for ₹118.00");
  order = (time) => (time === 1 ? "lost" : { status: 201, ...ok(subscription) });
  await button.click();
  await summary.getByRole("alert").getByText("No connection to the server").waitFor();
  await offers("Order for ₹118.00");
  await button.click();
  await page.waitForURL(`**/subscriptions/${SUBSCRIPTION}`);
  assert.equal(orders.length, 2);
  assert.equal(orders[0].key, orders[1].key, "another attempt has the same key, so it charges nothing twice");
  step("after a lost answer the same order is sent again under the same key");
}

// --- The price changed meanwhile
{
  await begin();
  await plan("Starter Mail").check();
  await offers("Order for ₹118.00");
  const dearer = (choice) => ok({ ...quoteOf(choice), amount_minor: 236_00, net_minor: 200_00, igst_minor: 36_00 });
  let release;
  preview = (choice) => new Promise((resolve) => (release = () => resolve(dearer(choice))));
  order = (time) => (time === 1 ? refused(409, "CONFLICT", "The amount has changed. Look at the preview again.") : { status: 201, ...ok(subscription) });
  await Promise.all([page.waitForRequest("**/subscriptions/preview"), button.click()]);
  await summary.getByRole("alert").getByText("The amount has changed").waitFor();
  await idle("the refused amount cannot be ordered again");
  assert(!(await shows("₹118.00")), "the refused amount does not look valid");
  release();
  await offers("Order for ₹236.00");
  assert(await summary.getByText("The amount has changed").isVisible(), "why there is another amount is still said");
  await shoot(page, SHOTS, "order-2-price-changed");
  await page.waitForTimeout(400);
  assert.equal(orders.length, 1, "the new amount is not ordered by itself");
  await button.click();
  await page.waitForURL(`**/subscriptions/${SUBSCRIPTION}`);
  assert.deepEqual(orders.map(({ body }) => body.amount_minor), [118_00, 236_00]);
  assert.notEqual(orders[0].key, orders[1].key, "another amount is another order");
  step("a changed price is said, shown anew, and ordered only by another click");
}

// --- A wallet that is too small, and more than the plan allows
{
  balance = 100_00;
  await begin();
  await page.getByText("Your wallet has ₹100.00 to spend").waitFor();
  await plan("Starter Mail").check();
  await summary.getByText("Your wallet has only ₹100.00 to spend, which is too little for ₹118.00.").waitFor();
  assert(await summary.getByRole("link", { name: "Add money" }).isVisible());
  await idle("the wallet cannot pay it");
  await button.click({ force: true });
  await shoot(page, SHOTS, "order-3-wallet-too-small");
  balance = 1_00_000_00;
  await begin();
  preview = (choice) => ok({ ...quoteOf(choice), too_much: "The customer has 9 mailboxes. This plan allows 5." });
  await plan("Starter Mail").check();
  await summary.getByText("This plan allows 5.").waitFor();
  await idle("the plan is too small");
  await button.click({ force: true });
  await page.waitForTimeout(300);
  assert.equal(orders.length, 0);
  step("a wallet or a plan that is too small is explained, and nothing can be ordered");
}

// --- The question fails
{
  await begin();
  preview = (_, time) => (time === 1 ? refused(429, "RATE_LIMITED", "Too many attempts. Try again later.") : time === 2 ? "lost" : ok(quoteOf(previews.at(-1))));
  await plan("Starter Mail").check();
  await summary.locator(ERROR).getByText("Too many attempts.").waitFor();
  await idle("no amount, no order");
  const again = summary.getByRole("button", { name: "Try again" });
  await again.focus();
  await page.keyboard.press("Enter");
  await summary.locator(ERROR).getByText("No connection to the server").waitFor();
  await page.keyboard.press("Enter");
  await offers("Order for ₹118.00");
  await again.waitFor({ state: "detached" });
  assert.notEqual(await page.evaluate(() => document.activeElement.tagName), "BODY", "the focus is not lost with the button");
  assert.equal(previews.length, 3);
  preview = () => refused(422, "VALIDATION_FAILED", "Check the fields.", { extra_mailboxes: "Not so many.", plan: "This plan is not for sale here." });
  await extra.fill("7");
  await page.getByText("Not so many.").waitFor();
  assert.equal(await extra.getAttribute("aria-invalid"), "true", "the error stands next to its field");
  await summary.getByText("This plan is not for sale here.").waitFor();
  assert.equal(await page.getByText("Not so many.").count(), 1, "an error is not said twice");
  step("an error of the question: next to its field or in the summary, with another attempt");
}

// --- Only the keyboard
{
  await begin();
  await plan("Starter Mail").focus();
  await page.keyboard.press("Space");
  await offers("Order for ₹118.00");
  await page.keyboard.press("ArrowDown");
  assert(await plan("Business Mail").isChecked());
  await offers("Order for ₹590.00");
  await page.keyboard.press("Tab");
  assert(await extra.evaluate((element) => element === document.activeElement), "the number comes after the plans");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(300);
  assert.equal(orders.length, 0, "Enter in a field does not spend money");
  for (let i = 0; i < 4 && !(await button.evaluate((element) => element === document.activeElement)); i++) await page.keyboard.press("Tab");
  assert(await button.evaluate((element) => element === document.activeElement), "Tab leads to the button");
  await page.keyboard.press("Enter");
  await page.waitForURL(`**/subscriptions/${SUBSCRIPTION}`);
  assert.equal(orders.length, 1);
  await page.waitForFunction(() => document.activeElement?.tagName === "H1");
  step("everything works with the keyboard alone");
}

// --- A change at the renewal costs nothing now, so the server cannot tell that the price for later is another one
{
  fresh();
  let renewal = 1000_00;
  preview = (choice) => ok({ ...quoteOf(choice), effect: "renewal", amount_minor: 0, net_minor: 0, igst_minor: 0, renewal_minor: renewal, period_start: "2027-01-01", period_end: "2027-02-01" });
  await go(`/subscriptions/${SUBSCRIPTION}`);
  await page.getByRole("button", { name: "Change", exact: true }).click();
  await extra.fill("1");
  await offers("Change on 1 Jan 2027");
  await says(["₹1,000.00 with tax"]);
  renewal = 9000_00;
  await button.click();
  await summary.getByRole("alert").getByText("The amount has changed").waitFor();
  await offers("Change on 1 Jan 2027");
  await says(["₹9,000.00 with tax"]);
  assert.equal(orders.length, 0, "nobody agrees to a price they have not seen");
  await button.click();
  await page.locator(NOTICES).getByText("The subscription was changed.").waitFor();
  assert.equal(orders.length, 1);
  step("a changed price of the renewals is shown before a change for later is made");
}

// --- A change
{
  fresh();
  preview = (choice) => ok({ ...quoteOf(choice), amount_minor: 0, net_minor: 0, igst_minor: 0 });
  await go(`/subscriptions/${SUBSCRIPTION}`);
  await page.getByRole("button", { name: "Change", exact: true }).click();
  await offers("Change now");
  preview = (choice) => ok({ ...quoteOf(choice), effect: "renewal", amount_minor: 0, net_minor: 0, igst_minor: 0, period_start: "2027-01-01", period_end: "2027-02-01", too_much: "Too much is in use." });
  await extra.fill("1");
  await offers("Change on 1 Jan 2027");
  assert.equal(previews.at(-1).customer, undefined, "a change names no customer");
  await says(["Begins", "Nothing is charged now.", "Too much is in use.", "the present plan goes on"]);
  assert(!(await summary.innerText()).includes("Now, with tax"));
  preview = (choice) => ok(quoteOf(choice));
  await plan("Business Mail").check();
  await offers("Order for ₹601.80");
  await fits(page);
  await shoot(page, SHOTS, "order-4-change");
  await button.click();
  await page.locator(NOTICES).getByText("The subscription was changed.").waitFor();
  assert.deepEqual(orders.map(({ body }) => body), [{ plan: BUSINESS, interval: "month", extra_mailboxes: 1, amount_minor: 601_80 }]);
  assert.equal(await button.count(), 0, "the choice is closed after the change");
  await page.waitForFunction(() => document.activeElement?.tagName === "H1");
  await page.getByRole("button", { name: "Change", exact: true }).click();
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  assert.equal(await button.count(), 0);
  step("a change: at once or with the next period, under the same rules");

  await answers(`**/api/v1/subscriptions/${SUBSCRIPTION}/cancel`, "POST", () => ok({ ...subscription, cancel_at_period_end: true }));
  await page.getByRole("button", { name: "Cancel subscription" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Cancel subscription" }).click();
  await page.getByRole("button", { name: "Take the cancellation back" }).waitFor();
  await page.waitForTimeout(500);
  assert.equal(await page.evaluate(() => document.activeElement?.tagName), "H1", "the next Enter does not take the cancellation back");
  step("after a cancellation the title has the focus");
}

// Our own lost and refused answers are no problems of the portal.
await page.unrouteAll();
await close();
await browser.finish();
