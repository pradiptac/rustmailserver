// Another portal sells: what then is gone, and what is there instead, in a real browser.
//   MOCK=yes node scripts/portal-tests/selling.mjs [folder for pictures]
// Always against a made-up API and portals of its own (users/mock-selling.mjs), after `pnpm build`.
//   PORTS=3350   the first of its ports   SCALE=2   sharper pictures
//   ONLY=off,money,plan,total,create,admin,reseller,connection,keys,words,keyboard   some parts
import path from "node:path";
import { looks, pretend } from "./users/stage.mjs";

const folder = process.argv[2];
const PORT = Number(process.env.PORTS ?? 3350);
const portals = { customer: `http://bluewave.localhost:${PORT}`, reseller: `http://localhost:${PORT + 1}`, platform: `http://localhost:${PORT + 2}` };
const lies = [];
const api = await pretend(PORT, portals, lies);
const { world, fresh, tell, key, IDS } = api.selling;
const { assert, ERROR, menuEntries, open, settled, step, WINDOW } = await import("./common.mjs");
const { found, look, checks } = looks({ folder, check: true, WINDOW, widths: [1440, 360] });
const NORTHWIND = "01900000-0000-7000-8000-000000000001";
const BLUEWAVE = "01900000-0000-7000-8000-000000000002";
const GIB = 1024 ** 3;

const customer = await open(portals.customer);
const reseller = await open(portals.reseller);
const admin = await open(portals.platform);
const pages = {};
for (const [name, where, who] of [["customer", customer, "customer"], ["reseller", reseller, "reseller"], ["platform", admin, "admin"]]) pages[name] = (await where.as(who)).page;
const go = async (portal, where) => {
  await pages[portal].goto(portals[portal] + where);
  await settled(pages[portal]);
  return pages[portal];
};
const button = (inside, name) => inside.getByRole("button", { name, exact: true });
const notice = (page, text) => page.locator("[data-slot=notices]").getByText(text).first().waitFor();
const dialog = (page, name) => page.getByRole("dialog", { name });
const gone = (what) => what.waitFor({ state: "detached" });
const says = (page, text) => page.locator("#content").getByText(text).first().waitFor();

const wanted = process.env.ONLY?.split(",");
const failed = [];
async function part(name, run) {
  if (wanted && !wanted.includes(name)) return;
  fresh();
  world.on = true;
  try {
    await run();
  } catch (error) {
    failed.push(name);
    console.error(`FAIL  ${name}: ${error.stack}`);
    if (folder) for (const [portal, page] of Object.entries(pages)) await page.screenshot({ path: path.join(folder, `failed-${name}-${portal}.png`) }).catch(() => undefined);
  }
}

await part("off", async () => {
  world.on = false;
  const expected = {
    customer: [["Subscription"], ["Plan", "Plans"]],
    reseller: [["Subscriptions", "Wallet", "Statement", "My prices"], ["Total"]],
    platform: [["Plans", "Prices", "Subscriptions", "Wallets", "Payments", "Invoices", "Tax settings"], ["Connection to your portal"]],
  };
  for (const [portal, [there, absent]] of Object.entries(expected)) {
    const page = await go(portal, "/");
    const names = (await menuEntries(page)).map(([name]) => name);
    for (const name of there) assert(names.includes(name), `${portal}: “${name}” is missing in the menu while billing is here: ${names}`);
    for (const name of absent) assert(!names.includes(name), `${portal}: “${name}” is in the menu while billing is here`);
  }
  step("while billing is here, the menus are as before");
});

/** Words about money that nobody may read any more. Prices of "nothing" count as well. */
const MONEY = /subscription|renew|wallet|top.?up|\bprices?\b|₹|\binvoices?\b|\bpayments?\b|(?<!out of )\border(ed|s)?\b(?!@)|checkout/i;
await part("money", async () => {
  let count = 0;
  for (const portal of Object.keys(pages)) {
    const page = await go(portal, "/");
    const entries = await menuEntries(page);
    for (const [name, where] of entries) {
      // Its filter names everything that ever happened, also what was ordered here before.
      // The alarms still watch over the old wallets, which stay as they were.
      if (["/audit-log", "/alarms"].includes(where)) continue;
      await go(portal, where);
      count += 1;
      const text = await page.evaluate(() => document.body.innerText);
      // A sentence may say that another portal has the prices.
      const line = text.split("\n").find((one) => MONEY.test(one) && !/your other portal/i.test(one));
      assert(!line, `${portal} ${name} (${where}) speaks of money: ${line}`);
    }
  }
  step(`${count} pages of the three menus say nothing about subscriptions, prices, payments or wallets`);

  for (const [portal, where] of [["reseller", "/subscriptions/new"], ["reseller", "/prices"], ["reseller", "/plans"], ["platform", "/prices"], ["platform", "/payment-requests"]]) {
    const page = await go(portal, where);
    if (!(await page.getByText("This is no longer in this portal.").count())) assert.fail(`${portal} ${where} does not say where billing is now`);
  }
  await look("reseller-dashboard", await go("reseller", "/"));
  const page = await go("reseller", "/prices");
  const way = page.getByRole("link", { name: /^Manage plan and billing/ }).first();
  assert.equal(await way.getAttribute("href"), world.url);
  assert.equal(await way.getAttribute("target"), "_blank");
  await look("reseller-old-address-of-prices", page);
  step("an old address of a page that is gone says where billing is now, with the way there");

  world.old = true;
  const owner = await go("platform", "/invoices");
  await owner.getByText("This is from the time before billing moved").waitFor();
  await owner.getByText("ACME/26-27/0042").waitFor();
  await look("admin-old-invoices", owner);
  const connection = await go("platform", "/connection");
  await connection.getByRole("link", { name: "Invoices" }).waitFor();
  step("old invoices can still be read, and the way to them is there only if there are any");
});

await part("plan", async () => {
  const page = await go("customer", "/subscription");
  await page.getByRole("heading", { level: 1, name: "Plan", exact: true }).waitFor();
  await says(page, "Business");
  await says(page, "Storage of your company");
  assert.equal(await page.getByRole("link", { name: "Ask your provider" }).count(), 1);
  await look("customer-plan", page);
  await go("customer", "/");
  await look("customer-dashboard", page);

  world.customers[0].billing_blocked_at = new Date().toISOString();
  await go("customer", "/subscription");
  await says(page, "Your plan is not paid, so your mail is blocked.");
  await look("customer-plan-not-paid", page);
  await go("customer", "/");
  await look("customer-dashboard-not-paid", page);
  world.customers[0].billing_blocked_at = null;
  world.plans.delete(NORTHWIND);
  await go("customer", "/subscription");
  await says(page, "You have no plan yet.");
  await look("customer-no-plan", page);
  step("the customer sees its plan, how much is used, and what it means if it is not paid or there is none");
});

await part("total", async () => {
  const page = await go("reseller", "/total");
  await says(page, "75 left.");
  await says(page, "Northwind Traders");
  await look("reseller-total", page);
  await page.getByRole("button", { name: "Change what Northwind Traders has" }).click();
  const box = dialog(page, "Change the share of Northwind Traders");
  await box.getByLabel(/^Mailboxes/).fill("30");
  await box.getByText("Left then: 70 mailboxes and 380 GB.").waitFor();
  await box.getByLabel(/^Mailboxes/).fill("130");
  await box.getByText("That is 30 mailboxes more than there is.").waitFor();
  await look("reseller-share-too-much", page);
  await button(box, "Save the share").click();
  await box.locator(ERROR).getByText("has not so much left").waitFor();
  await box.getByText("Only 100 are left.").waitFor();
  await box.getByLabel(/^Mailboxes/).fill("2");
  await button(box, "Save the share").click();
  await box.getByText(/are in use\.$/).first().waitFor();
  await look("reseller-share-too-small", page);
  await box.getByLabel(/^Mailboxes/).fill("40");
  await button(box, "Save the share").click();
  await gone(box);
  await notice(page, "The share of Northwind Traders was changed.");
  await says(page, "60 left.");
  // A rounded size must not change what nobody touched.
  assert.equal(world.plans.get(NORTHWIND).storage_bytes, 120 * GIB);
  step("a share is changed with what is left shown while typing. Too much and too little are refused at the right field");

  await page.getByRole("button", { name: "Take back what Northwind Traders has" }).click();
  const end = dialog(page, "Take back the share of Northwind Traders?");
  await end.getByText("Nobody of the customer can open or send mail from then on.").waitFor();
  await look("reseller-share-take-back", page);
  await button(end, "Cancel").click();
  await gone(end);

  world.resellers[0].billing_blocked_at = new Date().toISOString();
  await go("reseller", "/total");
  await says(page, "Your total is not paid, so it is blocked.");
  await look("reseller-total-not-paid", page);
  await page.getByRole("button", { name: "Change what Northwind Traders has" }).click();
  await box.getByLabel(/^Mailboxes/).fill("60");
  await button(box, "Save the share").click();
  await box.locator(ERROR).getByText("is not paid").waitFor();
  await box.getByLabel(/^Mailboxes/).fill("35");
  await button(box, "Save the share").click();
  await gone(box);
  step("a total that is not paid says what still works: smaller shares do, larger ones do not");

  world.totals.clear();
  world.plans.clear();
  await go("reseller", "/total");
  await says(page, "You have no total yet.");
  await look("reseller-no-total", page);

  fresh();
  world.on = world.master = true;
  world.resellers[1].parent = BLUEWAVE;
  world.totals.set(IDS.silver, { plan: world.totals.get(BLUEWAVE).plan, mailboxes: 20, storage_bytes: 100 * GIB, since: new Date().toISOString() });
  await go("reseller", "/total");
  await says(page, "Silverline Mail");
  await page.getByRole("button", { name: "Change what Silverline Mail has" }).click();
  const below = dialog(page, "Change the total of Silverline Mail");
  await below.getByLabel(/^Mailboxes/).fill("30");
  await below.getByText("Left then: 45 mailboxes and 280 GB.").waitFor();
  await look("master-total-of-reseller", page);
  await button(below, "Save the total").click();
  await gone(below);
  await look("master-total", page);
  assert.equal(world.totals.get(IDS.silver).mailboxes, 30);
  step("a master sees what its resellers got as well, and gives them more out of its own total");
});

await part("create", async () => {
  const page = await go("reseller", "/customers");
  await look("reseller-customers", page);
  await page.getByRole("button", { name: /New customer|Create customer/ }).first().click();
  const box = dialog(page, "New customer");
  await box.getByText("Share of your total").waitFor();
  await box.getByLabel("Name", { exact: true }).fill("Green Gardens");
  await box.getByLabel(/^Mailboxes/).fill("5");
  await box.getByLabel(/^Storage in GB/).fill("20");
  await box.getByText("Left then: 70 mailboxes and 360 GB.").waitFor();
  await look("reseller-new-customer", page);
  await box.getByLabel(/^Mailboxes/).fill("500");
  await button(box, "Create customer").click();
  const again = dialog(page, "Plan of Green Gardens");
  await again.getByText("Green Gardens was created. Only what it gets was refused").waitFor();
  await look("reseller-new-customer-share-refused", page);
  await again.getByLabel(/^Mailboxes/).fill("6");
  await button(again, "Try again").click();
  await gone(again);
  const made = world.customers.filter((one) => one.name === "Green Gardens");
  assert.equal(made.length, 1, "the customer is not created twice");
  assert.deepEqual([world.plans.get(made[0].id).mailboxes, world.plans.get(made[0].id).storage_bytes], [6, 20 * GIB]);
  step("a new customer gets its share at once. If only the share is refused, the customer is not created twice");

  await go("reseller", `/customers/${IDS.lotus}`);
  await says(page, "This customer has no plan yet.");
  await button(page, "Give a share").click();
  const give = dialog(page, "Give Lotus Textiles a share");
  await give.getByLabel(/^Mailboxes/).fill("5");
  await give.getByLabel(/^Storage in GB/).fill("10");
  await give.getByText(/^Left then: 64 mailboxes/).waitFor();
  await button(give, "Give the share").click();
  await gone(give);
  await says(page, "You, out of your total");
  await look("reseller-customer", page);
  step("a share can also be given on the page of a customer");
});

await part("admin", async () => {
  const page = await go("platform", "/");
  await look("admin-dashboard", page);
  await go("platform", "/customers");
  await look("admin-customers", page);
  await page.getByRole("searchbox", { name: "Number in your portal" }).or(page.getByLabel("Number in your portal")).first().fill("K-1003");
  await page.getByRole("link", { name: "Northwind Traders" }).waitFor({ state: "detached" });
  await page.getByRole("link", { name: "Direct Foods" }).click();
  await settled(page);
  await says(page, "K-1003");
  await says(page, "first@foods.example was invited and has not accepted yet.");
  await look("admin-customer", page);

  await button(page, "Change the plan").click();
  const box = dialog(page, "Change the plan of Direct Foods");
  assert.equal(await box.getByLabel(/^Extra mailboxes/).inputValue(), "2", "the extra mailboxes are found out of the sum");
  await look("admin-customer-change-plan", page);
  await box.getByLabel("Plan", { exact: true }).selectOption({ label: "Business" });
  await box.getByLabel(/^Storage in GB/).fill("2");
  await button(box, "Change the plan").click();
  await box.locator(ERROR).getByText("More is in use than this plan allows.").waitFor();
  await box.getByText("3 GB are in use.").waitFor();
  await box.getByLabel(/^Storage in GB/).fill("50");
  await button(box, "Change the plan").click();
  await gone(box);
  const plan = world.plans.get(IDS.direct);
  assert.deepEqual([plan.plan.name, plan.mailboxes, plan.storage_bytes], ["Business", 12, 50 * GIB]);
  step("the platform changes the plan of a customer. What does not fit is refused, and extra mailboxes stay");

  await button(page, "Block for not paying").click();
  const block = dialog(page, "Block Direct Foods for not paying?");
  await look("admin-block-for-not-paying", page);
  await button(block, "Block for not paying").click();
  await gone(block);
  await button(page, "It is paid").waitFor();
  world.customers[2].sending_blocked_at = new Date().toISOString();
  await go("platform", `/customers/${IDS.direct}`);
  await look("admin-customer-three-stops", page);
  await button(page, "It is paid").click();
  await button(dialog(page, "Has Direct Foods paid?"), "End the block").click();
  await button(page, "Block for not paying").waitFor();
  assert.equal(world.customers[2].billing_blocked_at, null);
  assert(world.customers[2].sending_blocked_at, "paying does not end a block for abuse");
  await button(page, "Suspend").click();
  const suspend = page.getByRole("dialog");
  assert.equal(await suspend.getByText(/paid|unpaid/i).count(), 0, "who has not paid is not suspended by hand any more");
  await look("admin-suspend", page);
  await button(suspend, "Cancel").click();
  step("not paid, suspended and abuse are three things, each with its own end");

  await button(page, "Invite again").click();
  const invite = dialog(page, "First administrator of Direct Foods");
  await invite.getByLabel("Email").fill("second@foods.example");
  await look("admin-first-administrator", page);
  await button(invite, "Send invitation").click();
  await gone(invite);
  await says(page, "second@foods.example was invited");
  await button(page, "Change").click();
  const edit = page.getByRole("dialog");
  await edit.getByLabel(/^Number in your portal/).fill("K-1001");
  await button(edit, "Save changes").click();
  await edit.getByText("Northwind Traders has this number already.").waitFor();
  await look("admin-number-taken", page);
  await button(edit, "Cancel").click();
  step("the first administrator is invited, and a number that is taken names who has it");
});

await part("reseller", async () => {
  const page = await go("platform", `/resellers/${BLUEWAVE}?tab=total`);
  await says(page, "Who has got what");
  await look("admin-reseller-total", page);
  await button(page, "Change the total").click();
  const box = dialog(page, "Change the total of Bluewave Hosting");
  await box.getByLabel(/^Mailboxes/).fill("10");
  await button(box, "Save the total").click();
  await box.getByText("25 are given away.").waitFor();
  await box.getByLabel(/^Mailboxes/).fill("200");
  await button(box, "Save the total").click();
  await gone(box);
  assert.equal(world.totals.get(BLUEWAVE).mailboxes, 200);
  await button(page, "End the total").click();
  const end = dialog(page, "End the total of Bluewave Hosting?");
  await button(end, "End the total").click();
  await end.locator(ERROR).getByText("Take them back first.").waitFor();
  await look("admin-end-total-refused", page);
  await button(end, "Cancel").click();
  await go("platform", `/resellers/${IDS.silver}?tab=total`);
  await button(page, "Give a total").click();
  const give = dialog(page, "Give Silverline Mail a total");
  await give.getByLabel("Plan", { exact: true }).selectOption({ label: "Starter" });
  await give.getByLabel(/^Mailboxes/).fill("50");
  await give.getByLabel(/^Storage in GB/).fill("250");
  await look("admin-give-total", page);
  await button(give, "Give the total").click();
  await gone(give);
  await go("platform", `/resellers/${IDS.silver}`);
  await says(page, "Nobody administers Silverline Mail yet.");
  await look("admin-reseller", page);
  await go("platform", "/resellers");
  await look("admin-resellers", page);
  step("the platform gives, changes and ends the total of a reseller, and is told why if it cannot");
});

await part("connection", async () => {
  const page = await go("platform", "/connection");
  await look("admin-connection-empty", page);
  await button(page, "Enter the address").click();
  const box = dialog(page, "Messages to your portal");
  await box.getByLabel("Address of your portal").fill("https://localhost");
  await button(box, "Save and show the secret").click();
  await box.getByText(/begins with https/).waitFor();
  await box.getByLabel("Address of your portal").fill("https://shop.acme.example/hooks/mail");
  await box.getByLabel("Tell about everything").uncheck();
  await box.getByLabel("A mailbox was created").uncheck();
  await look("admin-connection-events", page);
  await button(box, "Save and show the secret").click();
  const secret = dialog(page, "The secret of this connection");
  const shown = await secret.locator("code").innerText();
  assert.match(shown, /^whsec_/);
  await look("admin-connection-secret", page);
  await secret.getByRole("checkbox").check();
  await button(secret, "Done").click();
  await gone(secret);
  assert(!(await page.content()).includes(shown), "the secret is nowhere any more");
  assert(!world.receiver.events.includes("mailbox.created") && world.receiver.events.includes("platform.restored"));
  await says(page, "22 of 23 kinds of events");
  step("the address and the kinds of events are set, and the secret is shown once");

  await button(page, "Send a test").click();
  await says(page, "The test arrived. Your portal took it.");
  world.arrives = false;
  await button(page, "Send a test").click();
  await says(page, "The test did not arrive. Your portal answered with the error 500.");
  for (const [kind, more] of [["customer.suspended", { customer: NORTHWIND }], ["reseller.total_changed", { reseller: BLUEWAVE }]]) tell(kind, { ...more, state: "given_up", attempts: 24, status: null, problem: "timeout", next_attempt_at: null, finished_at: new Date().toISOString() });
  tell("customer.closed", { customer: IDS.lotus, attempts: 3, status: 503, problem: "status", next_attempt_at: new Date(Date.now() + 1_800_000).toISOString() });
  Object.assign(world.receiver, { last_problem: { at: new Date().toISOString(), problem: "certificate", status: null }, last_delivered_at: new Date(Date.now() - 7_200_000).toISOString() });
  world.apiKeys = [key("Shop", 20), key("Shop, test", 200)];
  await go("platform", "/connection");
  await look("admin-connection", page);
  world.arrives = true;
  await page.getByRole("button", { name: /^Send again ?: A customer was suspended/ }).click();
  await notice(page, "It is sent again now.");
  await page.waitForTimeout(900);
  await button(page, "Look again").click();
  await page.getByRole("row", { name: /A customer was suspended/ }).getByText("Arrived").waitFor();
  step("a test says at once what came of it, and a message that did not arrive is sent again");

  await button(page, "New secret").click();
  const again = dialog(page, "Make a new secret?");
  await button(again, "Make a new secret").click();
  await secret.getByRole("checkbox").check();
  await button(secret, "Done").click();
  await says(page, "Former secret");
  await button(page, "Remove").click();
  await button(dialog(page, "Send no more messages?"), "Remove the address").click();
  await button(page, "Enter the address").waitFor();
  assert.equal(world.receiver, null);
  step("the secret is replaced while the old one still works, and the address can be removed");
});

await part("keys", async () => {
  world.apiKeys = [key("Shop", 20), key("Reports", 200, { permissions: ["customers:read"], networks: [] })];
  const page = await go("platform", "/api-keys");
  await says(page, /^The key “Shop” ends on/);
  await look("admin-api-keys", page);
  await button(page, "New API key").click();
  const box = dialog(page, "New API key");
  await box.getByLabel("Name").fill("Shop 2");
  await box.getByLabel(/^Give plans and totals/).check();
  await box.getByText(/^Needed for a key that gives plans/).waitFor();
  assert(await box.getByLabel("Only from these addresses").evaluate((field) => field.required));
  await look("admin-new-api-key", page);
  await button(box, "Cancel").click();
  world.keys = 2;
  await go("platform", "/account/security");
  await says(page, "2 API keys of yours stop working at once.");
  await look("admin-password-and-keys", page);
  step("keys that end soon are named, a key that gives plans needs networks, and a new password warns about keys");
});

await part("words", async () => {
  const page = await go("customer", "/mailboxes");
  const said = [];
  for (const [code, message, text] of [
    ["UNPAID", "The subscription of this customer is not paid. Nothing can be added until it is paid or a new one is ordered.", "Your plan is not paid, so nothing can be added."],
    ["NO_PLAN", "This customer has no subscription yet, and needs one first.", "You have no plan yet, and need one first"],
    ["LIMIT_REACHED", "The subscription does not include that many mailboxes.", "Your plan does not allow that much."],
  ]) {
    await page.route("**/api/v1/mailboxes", (route) => route.request().method() === "POST" ? route.fulfill({ status: 409, contentType: "application/json", body: JSON.stringify({ error: { code, message } }) }) : route.fallback());
    await button(page, "Create mailbox").click();
    const box = page.getByRole("dialog");
    await box.getByLabel(/^Address|^Name before/).first().fill("new.person");
    await box.getByRole("radio").nth(1).check().catch(() => undefined);
    await box.getByLabel(/link/i).first().check().catch(() => undefined);
    await box.locator("form").evaluate((form) => form.setAttribute("novalidate", ""));
    await box.locator("button[type=submit]").click();
    await box.locator(ERROR).getByText(text).waitFor();
    said.push(code);
    if (code === "UNPAID") await look("customer-refused-not-paid", page);
    await button(box, "Cancel").click();
    await page.unroute("**/api/v1/mailboxes");
  }
  step(`refusals speak of the plan and say what to do: ${said.join(", ")}`);
});

await part("keyboard", async () => {
  const page = await go("reseller", "/total");
  const opener = page.getByRole("button", { name: "Change what Northwind Traders has" });
  await opener.focus();
  await page.keyboard.press("Enter");
  const box = dialog(page, "Change the share of Northwind Traders");
  await page.waitForFunction(() => document.activeElement?.getAttribute("name") === "mailboxes");
  await page.keyboard.press("Control+A");
  await page.keyboard.type("33");
  await page.keyboard.press("Enter");
  await gone(box);
  assert.equal(world.plans.get(NORTHWIND).mailboxes, 33);
  await page.waitForFunction(() => document.activeElement?.textContent?.startsWith("Change"));
  step("a share is changed with the keyboard alone, and the focus comes back to its button");
});

for (const one of [customer, reseller, admin]) await one.finish().catch((error) => { failed.push("browser"); console.error(error.message); });
for (const text of found.values()) console.error(`\n${text}`);
if (lies.length > 0) console.error(`The made-up API answered what the real one does not:\n${[...new Set(lies)].join("\n")}`);
console.log(`${found.size} violations of WCAG 2.2 A or AA in ${checks()} checks; ${new Set(lies).size} wrong answers of the made-up API`);
if (failed.length > 0) console.error(`FAILED: ${[...new Set(failed)].join(", ")}`);
process.exit(failed.length > 0 || found.size > 0 || lies.length > 0 ? 1 : 0);
