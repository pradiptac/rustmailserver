// The reseller portal in a real browser, as a master, a reseller below it and
// staff with few permissions. Needs the accounts of scripts/demo-data.py.
//
//   node scripts/portal-tests/reseller-portal.mjs
//
// SHOTS=<folder> also takes pictures of all pages. What it creates is closed at the end.
import { readFileSync } from "node:fs";
import { assert, fits, open, settled, shoot, step, unique, walkMenu, WINDOW } from "./common.mjs";
import { manyServers } from "./servers.mjs";
import { caller, decide, signs } from "./signs.mjs";

const PORTAL = process.env.PORTAL ?? "http://localhost:3001";
const { SHOTS } = process.env;
const browser = await open(PORTAL);

const EVERYBODY = ["Dashboard", "Customers", "Staff", "Domains", "Mailboxes", "Aliases", "Forwarding", "Shared mailboxes", "Lists", "Bring old mail", "Sign-in rules", "Support", "Usage"];
const SELLER = ["Plans", "My prices", "Subscriptions", "Wallet", "Statement", "Brand", "Company", "Support contact", "API keys", "Audit log", "Abuse"];
const MENUS = {
  master: [...EVERYBODY, ...SELLER, "Resellers", "Invoices"],
  reseller: [...EVERYBODY, ...SELLER],
  staff: [...EVERYBODY, "Resellers"],
};

const people = {};
for (const [name, expected] of Object.entries(MENUS)) {
  people[name] = await browser.as(name);
  const entries = await walkMenu(people[name].page, PORTAL);
  assert.deepEqual([...entries].sort(), [...expected].sort(), `menu of ${name}`);
  step(`${name}: ${entries.length} menu entries open without a refusal and fit on a phone`);
}
const { page } = people.master;
const seller = people.reseller.page;

const go = async (on, address) => {
  await on.goto(PORTAL + address);
  await settled(on);
};
const button = (on, name) => on.getByRole("button", { name, exact: typeof name === "string" });
const dialog = (on) => on.locator(WINDOW).last();
const gone = (on) => on.locator(WINDOW).waitFor({ state: "detached" });
const fact = async (on, label) =>
  (await on.locator("#content dt", { hasText: new RegExp(`^${label}$`) }).first().locator("xpath=following-sibling::dd").innerText()).trim();
const paise = (text) => {
  const found = /([-−]?)₹([\d,]+)\.(\d\d)/.exec(text);
  assert(found, `no amount in "${text}"`);
  return (found[1] ? -1 : 1) * Number(found[2].replaceAll(",", "") + found[3]);
};
const choose = async (box, label, name) => {
  await box.getByRole("combobox", { name: label, exact: true }).fill(name);
  await box.getByRole("option", { name }).first().click();
};
const balance = async (on, address) => {
  await go(on, address);
  return paise(await fact(on, "Balance"));
};

// Staff without permission for bills: no trace of money, and a clear answer to who types the address.
{
  const staff = people.staff.page;
  await go(staff, "/");
  const text = await staff.locator("#content").innerText();
  assert(!/₹|Wallet|Subscription/.test(text), "staff without billing:read see money on the dashboard");
  await staff.goto(`${PORTAL}/wallet`);
  await staff.getByText("You have no permission for this page.").waitFor();
  assert.equal(await button(staff, "Top up").count(), 0);
  await go(staff, "/customers");
  assert.equal(await button(staff, "New customer").count(), 0);
  step("staff: no money, no buttons for what they may not do");
}

// Abuse and usage: the platform keeps a decision, and gives it back.
{
  const world = await signs(caller(people.master.context, PORTAL, "master"));
  const { address } = world.mailbox;
  try {
    await go(page, "/abuse");
    assert.equal(await page.getByText("Blocklists").count(), 0, "blocklists are for the platform");
    await page.getByRole("link", { name: address }).click();
    await page.getByText("53 recipients were refused within six hours").first().waitFor();
    assert.equal(await button(page, "Only the platform decides").count(), 0);
    await button(page, "Block sending").click();
    await dialog(page).getByLabel("Reason").fill("Spam to bought addresses");
    assert.equal(await dialog(page).getByRole("checkbox").count(), 0);
    await button(dialog(page), "Block sending").click();
    await gone(page);
    await page.getByText("Before it may, it needs a new password").waitFor();
    await fits(page);
    if (SHOTS) await shoot(page, SHOTS, "80-reseller-case");
    const at = new URL(page.url()).pathname;
    decide(world.case, true);
    await go(page, at);
    await page.getByText("The platform has kept the decision for itself").waitFor();
    decide(world.case, false);
    await go(page, `/mailboxes/${world.mailbox.id}`);
    await page.getByRole("group", { name: "Sending is blocked" }).getByRole("link", { name: "open the case" }).click();
    await page.waitForURL(`**${at}`);
    assert.equal(await button(page, "Allow sending").count(), 0, "without a new password");
    step("abuse: the case of a customer, blocking, and what the reseller may not decide");

    await go(page, "/usage");
    const row = page.getByRole("row", { name: /Northwind Traders/ });
    assert.match(await row.innerText(), /1 day was not counted/);
    await row.getByRole("button", { name: /^Show history/ }).click();
    await page.getByRole("heading", { name: "Mailboxes", level: 3 }).waitFor();
    await fits(page);
    if (SHOTS) await shoot(page, SHOTS, "81-reseller-usage");
    const [file] = await Promise.all([page.waitForEvent("download"), button(page, "Download as CSV").click()]);
    assert.match(readFileSync(await file.path(), "utf8"), /Northwind Traders/);
    step("usage: the customers with their past, and as a file");
  } finally {
    await world.end();
  }
}

const id = unique();
const customer = `Reseller portal ${id}`;

// Prices with the margin against what one pays.
await go(page, "/prices");
if (await page.getByText("Everybody", { exact: true }).count() === 0) {
  // The reseller below can only order plans that have a price.
  await button(page, "Set a price").click();
  await dialog(page).getByLabel("Plan", { exact: true }).selectOption({ label: "Starter Mail" });
  await dialog(page).getByLabel(/^Price per month/).fill("399");
  await dialog(page).getByText("You pay ₹299.00. Your margin: ₹100.00 (25 %).").waitFor();
  await dialog(page).getByLabel(/^Your name/).fill("Team Mail");
  await button(dialog(page), "Set price").click();
  await gone(page);
}
await go(page, "/customers");
await button(page, "New customer").click();
await dialog(page).getByLabel("Name").fill(customer);
await button(dialog(page), "Create customer").click();
await page.getByRole("heading", { name: customer }).waitFor();
const customerPage = new URL(page.url()).pathname;

await go(page, "/prices");
await button(page, "Set a price").click();
await dialog(page).getByLabel("Plan", { exact: true }).selectOption({ label: "Starter Mail" });
await dialog(page).getByLabel("For", { exact: true }).selectOption("customer");
await choose(dialog(page), "Customer", customer);
await dialog(page).getByLabel(/^Price per month/).fill("100.5");
await dialog(page).getByText("loss").waitFor();
await dialog(page).getByLabel(/^Price per month/).fill("abc");
await button(dialog(page), "Set price").click();
await dialog(page).getByText("Enter an amount in rupees").waitFor();
await dialog(page).getByLabel(/^Price per month/).press("End");
await dialog(page).getByLabel(/^Price per month/).press("d");
assert.equal(await dialog(page).getByLabel(/^Price per month/).inputValue(), "abcd", "the first key after an error is not lost");
await dialog(page).getByLabel(/^Price per month/).fill("598");
await button(dialog(page), "Set price").click();
await gone(page);
const own = page.getByRole("row", { name: new RegExp(customer) });
assert.match(await own.innerText(), /₹598\.00[\s\S]*₹299\.00[\s\S]*₹299\.00 \(50 %\)/);
step("price for one customer, with the margin; a wrong amount is explained");

// Order: the amount of the button is what leaves the wallet, once.
const before = await balance(page, "/wallet");
await go(page, customerPage);
await page.getByRole("link", { name: "New subscription" }).click();
await page.getByText(`What ${customer} pays you`).waitFor();
await page.getByRole("radio", { name: /^Starter Mail/ }).check();
const buy = page.locator("#content").getByRole("button", { name: /^Order for ₹/ });
await buy.waitFor();
await shoot(page, SHOTS, "50-order");
const amount = paise(await buy.innerText());
assert(amount >= 299_00, "a month costs at least its price without tax");
// The answer to the first attempt gets lost, after the API has carried it out.
const orders = (url) => url.pathname === "/api/v1/subscriptions";
await page.route(orders, async (route) => {
  await route.fetch();
  await route.abort();
}, { times: 1 });
await buy.click();
await page.locator("#content").getByRole("alert").filter({ hasText: /\S/ }).waitFor();
await buy.click();
await page.getByRole("heading", { name: `Subscription of ${customer}` }).waitFor();
await settled(page);
const subscription = new URL(page.url()).pathname;
assert.equal(await fact(page, "Status"), "Active");
assert.match(await fact(page, "Your customer pays you"), /₹598\.00 per month/);
assert.equal(before - (await balance(page, "/wallet")), amount);
step("order: another attempt after a lost answer charges the shown amount once");

// More counts at once, less from the next period.
const change = async (plan, submit) => {
  await go(page, subscription);
  await button(page, "Change").click();
  await page.getByRole("radio", { name: new RegExp(`^${plan}`) }).check();
  const go2 = page.locator("#content").getByRole("button", { name: submit });
  await go2.waitFor();
  const label = await go2.innerText();
  await go2.click();
  await go2.waitFor({ state: "detached" });
  return label;
};
const middle = await balance(page, "/wallet");
const more = paise(await change("Business Mail", /^Order for ₹/));
assert.match(await fact(page, "Plan"), /Business Mail/);
assert.equal(middle - (await balance(page, "/wallet")), more);
await change("Starter Mail", /^Change on /);
await page.getByText("With the next period it changes to Starter Mail").waitFor();
assert.match(await fact(page, "Plan"), /Business Mail/);
await shoot(page, SHOTS, "51-subscription");
step("change: more is charged at once, less waits for the next period");

await button(page, "Cancel subscription").click();
await button(dialog(page), "Cancel subscription").click();
await gone(page);
assert.match(await fact(page, "Next"), /^Ends on /);
await button(page, "Take the cancellation back").click();
await button(dialog(page), "Go on").click();
await gone(page);
assert.match(await fact(page, "Next"), /^Renews on /);
step("cancelled, and taken back");

// The wallet of the reseller below: kept here, only shown there.
await go(page, "/resellers");
await page.getByRole("link", { name: "Coastal Web Studio" }).click();
await page.locator("#content dt", { hasText: "Wallet" }).locator("xpath=following-sibling::dd").getByRole("link").click();
await page.getByRole("heading", { name: "Wallet of Coastal Web Studio" }).waitFor();
await settled(page);
const wallet = new URL(page.url()).pathname;
const first = await balance(page, wallet);
const rows = page.locator("#content tbody tr");
const entries = await rows.count();
const pay = async () => {
  await button(page, "Enter a payment").click();
  await dialog(page).getByLabel("Amount (₹)").fill("1,250.75");
  await dialog(page).getByLabel("Reference").fill(`NEFT ${id}`);
  await button(dialog(page), "Enter payment").click();
};
await pay();
await gone(page);
await page.getByText(`NEFT ${id}`).first().waitFor();
assert.equal(await rows.count(), Math.min(entries + 1, 50), "an older entry has left the list");
assert.equal((await balance(page, wallet)) - first, 1250_75);
await pay();
await dialog(page).getByText("already entered").waitFor();
await button(dialog(page), "Cancel").click();
await gone(page);
await shoot(page, SHOTS, "52-wallet-of-reseller");
assert.equal(await balance(seller, "/wallet"), first + 1250_75, "the reseller sees another balance");
assert.equal(await button(seller, "Top up").count(), 0);
await seller.getByText("Pay them directly").waitFor();
await seller.getByText("help@bluewave.test").waitFor();
await shoot(seller, SHOTS, "53-wallet-kept-by-master");
await button(page, `Take back the payment NEFT ${id}`).click();
await button(dialog(page), "Take back payment").click();
await gone(page);
await page.getByText(`NEFT ${id} · taken back later`).waitFor();
assert.equal(await button(page, `Take back the payment NEFT ${id}`).count(), 0);
assert.equal(await balance(page, wallet), first);
step("payment of a reseller: entered once, seen there, taken back; nobody tops it up online");

// The reseller below sees its own seller's price and nothing of the master's.
await go(seller, "/plans");
const offered = await seller.locator("#content").innerText();
assert.match(offered, /₹399\.00/);
assert.doesNotMatch(offered, /₹299\.00/);
step("the reseller below sees its own price, not the one of its master");

// Online top-up: without a provider the state must be honest.
await go(page, "/wallet");
await button(page, "Top up").click();
await dialog(page).getByLabel("Amount (₹)").fill("500");
await button(dialog(page), "Continue").click();
await button(dialog(page), "Go on to pay ₹500.00").click();
const waiting = page.getByText(/The page to pay is/).first();
const refused = dialog(page).getByText("Online payment is not set up");
await waiting.or(refused).first().waitFor();
step(`top-up: ${(await refused.count()) ? "refused, because online payment is not set up" : "the page to pay is being prepared"}`);

// Brand: the preview shows what the API makes of a colour.
await go(page, "/brand");
const color = page.getByLabel("Main colour", { exact: true });
// Of scripts/demo-data.py, not what is there: an interrupted run may have left another one.
const usual = "#1d4ed8";
const shown = async () =>
  page.locator("[data-brand]").evaluateAll((boxes) =>
    boxes.slice(0, 4).map((box) => [box.style.getPropertyValue("--brand"), box.style.getPropertyValue("--brand-ink")]),
  );
for (const next of ["#facc15", "#0a0a0a", usual]) {
  await color.fill(next);
  const preview = (await shown()).slice(0, 2);
  const answer = page.waitForResponse((response) => response.request().method() === "PUT" && response.url().includes("/brands/"));
  await button(page, "Save brand").click();
  const { colors } = (await (await answer).json()).data.own;
  assert.deepEqual(preview, [[colors.light.color, colors.light.text], [colors.dark.color, colors.dark.text]], `preview of ${next}`);
}
await color.fill("#777777");
await page.getByText("Neither black nor white text can be read").waitFor();
await color.fill(usual);
const address = page.getByLabel(/^Address of your customers/);
const present = await address.inputValue();
await address.fill("admin");
await button(page, "Check whether it is free").click();
await page.locator("#content [role=status].text-destructive").waitFor();
await address.fill(`rp-${id}`);
await button(page, "Check whether it is free").click();
await page.getByText(/^Free: /).waitFor();
await address.fill(present);
const file = page.getByLabel("New logo");
await file.setInputFiles({ name: "logo.svg", mimeType: "image/svg+xml", buffer: Buffer.from("<svg/>") });
await button(page, "Upload logo").click();
await page.getByText("must be a PNG, JPEG or WebP file").waitFor();
await file.setInputFiles({
  name: "logo.png",
  mimeType: "image/png",
  buffer: Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64"),
});
await button(page, "Upload logo").click();
await page.getByRole("img", { name: "Present logo" }).waitFor();
await button(page, "Remove logo").click();
await button(dialog(page), "Remove logo").click();
await page.getByText("No logo yet").waitFor();
step("brand: the preview is what the API answers; address and logo are checked");

// Nothing that costs money stays behind.
await go(page, subscription);
await button(page, "Cancel subscription").click();
await button(dialog(page), "Cancel subscription").click();
await gone(page);
await go(page, "/prices");
await button(page, `End the price of Starter Mail for ${customer}`).click();
await button(dialog(page), "End price").click();
await gone(page);
await go(page, customerPage);
await fits(page);
await button(page, "Close").click();
await dialog(page).locator("button[type=submit]").click();
await gone(page);
step("the test customer is closed again");

{
  const world = manyServers();
  try {
    await go(page, `/domains/${world.domains.waiting}`);
    await page.getByText(/we are preparing the domain/).first().waitFor();
    assert.doesNotMatch(await page.locator("#content").innerText(), /mail server|node01|testeast|no_server/i);
    await fits(page);
    await go(page, `/domains/${world.domains.closed}`);
    await page.getByText(/This domain is being moved to another server/).waitFor();
    assert(await button(page, "Delete").isDisabled() && await button(page, "Suspend").isEnabled());
    assert.doesNotMatch(await page.locator("#content").innerText(), /node01|testeast/i);
  } finally {
    world.end();
  }
  step("a domain without a place is being prepared, and nothing is said about servers");
}

if (SHOTS) {
  const pages = [
    ["/", "dashboard"], ["/customers", "customers"], [customerPage, "customer"], ["/resellers", "resellers"], ["/staff", "staff"],
    ["/domains", "domains"], ["/mailboxes", "mailboxes"], ["/mailboxes/import", "import"], ["/aliases", "aliases"], ["/forwarding", "forwarding"],
    ["/plans", "plans"], ["/prices", "prices"], ["/subscriptions", "subscriptions"], ["/subscriptions/new", "new-subscription"],
    ["/wallet", "wallet"], ["/statement", "statement"], ["/invoices", "invoices"], ["/brand", "brand"], ["/company", "company"],
    ["/support-contact", "support-contact"], ["/api-keys", "api-keys"], ["/audit-log", "audit-log"], ["/support", "support"],
  ];
  for (const [index, [at, name]] of pages.entries()) {
    await go(page, at);
    await shoot(page, SHOTS, `${String(index + 1).padStart(2, "0")}-${name}`);
  }
  for (const [at, name] of [["/", "60-reseller-dashboard"], ["/support", "61-reseller-support"], ["/brand", "62-reseller-brand"], ["/company", "63-reseller-company"]]) {
    await go(seller, at);
    await shoot(seller, SHOTS, name);
  }
  await go(people.staff.page, "/");
  await shoot(people.staff.page, SHOTS, "70-staff-dashboard");
}
for (const person of Object.values(people)) await person.close();
await browser.finish();
