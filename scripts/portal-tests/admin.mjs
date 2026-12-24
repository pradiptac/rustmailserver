// The admin portal in a real browser, against the running development system
// with the demo accounts:
//   node scripts/portal-tests/admin.mjs [folder for screenshots]
// ONLY=tenants,keys runs a part of it.
// Creates its own reseller and customer and closes them at the end.
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import {
  accounts, API, assert, fits, latestEmail, menuEntries, open, settled, shoot, step, tooOften, totp, unique, walkMenu, freshCode,
} from "./common.mjs";

const PORTAL = process.env.PORTAL ?? "http://localhost:3000";
const MAILPIT = process.env.MAILPIT ?? "http://127.0.0.1:8025";
const SMTPS = process.env.SMTPS ?? "smtps://127.0.0.1:10465";
const folder = process.argv[2];
const id = unique();
const MASTER = `Admin portal ${id}`;
const CUSTOMER = `Admin portal customer ${id}`;
const PERSON = `admin-portal-${id}@portal.test`;

const test = await open(PORTAL);
const { page, context, close } = await test.as("admin");
const button = (name, exact = true) => page.getByRole("button", { name, exact });
const dialog = page.getByRole("dialog");
const notice = (text) => page.locator(".toast").getByText(text).waitFor();
const go = async (address) => {
  await page.goto(PORTAL + address);
  await settled(page);
};
const tab = async (name) => {
  await page.locator("#content nav").getByRole("link", { name, exact: true }).click();
  await settled(page);
};
/** Opens a dialog with one button and confirms it with another, both by their names. */
const confirm = async (opener, submit, fill = async () => undefined) => {
  await button(opener).click();
  await fill();
  await dialog.getByRole("button", { name: submit, exact: true }).click();
  await dialog.waitFor({ state: "detached" });
};
const fact = (name) => page.locator("dl > div", { has: page.locator("dt", { hasText: new RegExp(`^${name}$`) }) }).first().locator("dd");
/** For what the portal of the reseller does, not this one. */
const call = async (method, route, data) => {
  const { data: session } = await (await context.request.post(`${PORTAL}/api/v1/auth/refresh`, { headers: { Origin: PORTAL } })).json();
  const answer = await context.request.fetch(`${API}/api/v1${route}`, {
    method, data, headers: { Authorization: `Bearer ${session.access_token}` },
  });
  assert(answer.ok(), `${method} ${route}: ${answer.status()} ${await answer.text()}`);
  return answer.status() === 204 ? null : (await answer.json()).data;
};

const shots = async (name, address) => {
  await go(address);
  await shoot(page, folder, name);
};

async function menus() {
  const all = await walkMenu(page, PORTAL);
  assert.deepEqual(all, [
    "Dashboard", "Resellers", "Customers", "Staff", "Domains", "Mailboxes", "Aliases", "Forwarding", "Plans",
    "Prices", "Subscriptions", "Wallets", "Payments", "Payment requests", "Invoices", "Tax settings", "Mail nodes",
    "Mail queue", "Status", "Audit log", "API keys", "Brand of the platform", "Support contact",
  ]);
  step("every entry of the menu opens for an administrator, also on a phone");

  const support = await test.as("support");
  const less = await walkMenu(support.page, PORTAL);
  assert.deepEqual(all.filter((name) => !less.includes(name)), ["Mail queue", "API keys", "Brand of the platform", "Support contact"]);
  // Nothing that changes something: only what a support agent may do is there.
  const allowed = /^(Look again|Check again|Search|Details|Show more|Status|Download|PDF|Copy|Try again)/;
  const pages = (await menuEntries(support.page)).map(([, address]) => address);
  const [reseller] = await call("GET", "/resellers?search=BlueWave");
  const [customer] = await call("GET", "/customers?search=Northwind");
  const [direct] = await call("GET", "/customers?search=Lotus");
  const [mailbox] = await call("GET", `/mailboxes?customer=${customer.id}`);
  const domains = await call("GET", `/domains?customer=${customer.id}`);
  const [subscription] = await call("GET", `/subscriptions?customer=${customer.id}`);
  pages.push(
    ...["", "?tab=customers", "?tab=resellers", "?tab=staff", "?tab=domains", "?tab=billing", "?tab=history"].map((part) => `/resellers/${reseller.id}${part}`),
    ...["", "?tab=domains", "?tab=mail", "?tab=staff", "?tab=history"].map((part) => `/customers/${customer.id}${part}`),
    `/customers/${direct.id}?tab=billing`, `/mailboxes/${mailbox.id}`, ...domains.map((domain) => `/domains/${domain.id}`),
    `/subscriptions/${subscription.id}`, `/wallets/${reseller.id}`,
  );
  const wrong = [];
  support.page.on("response", (response) => {
    if (response.url().includes("/api/") && response.status() >= 400 && !tooOften(response)) wrong.push(`${response.status()} ${response.url()}`);
  });
  for (const address of pages) {
    await support.page.goto(PORTAL + address);
    await settled(support.page);
    const names = await support.page.locator("#content button:visible").allInnerTexts();
    wrong.push(...names.map((name) => name.trim()).filter((name) => name && !allowed.test(name)).map((name) => `${address}: “${name}”`));
  }
  assert.deepEqual(wrong, [], "a support agent sees what it may not do");
  await support.close();
  step("a support agent has no button and no request that the API refuses");
}

async function tenants() {
  await go("/resellers");
  await button("New reseller").click();
  await dialog.getByLabel("Name").fill(MASTER);
  await dialog.getByLabel("Contact email").fill("office@portal.test");
  await dialog.getByLabel("Level").selectOption("master");
  await dialog.getByRole("button", { name: "Create reseller" }).click();
  await page.getByRole("heading", { name: MASTER, level: 1 }).waitFor();
  assert.equal(await fact("Level").innerText(), "Master reseller");
  const reseller = new URL(page.url()).pathname.split("/").pop();
  step("a new master reseller, and its page opens");

  await tab("Staff");
  await confirm("Invite someone", "Send invitation", async () => {
    await dialog.getByLabel("Name").fill("Portal Person");
    await dialog.getByLabel("Email").fill(PERSON);
    await dialog.getByLabel("Role").selectOption("RESELLER_STAFF");
  });
  // Straight to the choice of what this person may do.
  await page.getByRole("heading", { name: "Portal Person", level: 1 }).waitFor();
  await page.getByLabel("Create, change, suspend and close customers").check();
  await button("Save permissions").click();
  await notice("The permissions were changed.");
  await page.reload();
  await settled(page);
  await page.getByLabel("Create, change, suspend and close customers").waitFor();
  assert(await page.getByLabel("Create, change, suspend and close customers").isChecked());
  assert(!(await page.getByLabel("See the audit log").isChecked()));
  step("a person is invited and gets one permission");

  const first = (await latestEmail(PERSON)).match(/#token=(\S+)/)[1];
  await confirm("Invite again", "Send invitation");
  await notice("A new invitation is on its way");
  await confirm("Change role", "Change role", () => dialog.getByLabel("Role").selectOption("MASTER_RESELLER"));
  await page.getByText("is now Master reseller").waitFor();
  const accept = (token) => context.request.post(`${API}/api/v1/auth/invitation/accept`, { data: { token, password: "orbit-lantern-violet-42" } });
  assert.equal((await (await accept(first)).json()).error?.code, "INVALID_LINK", "the first invitation still works");
  await confirm("Change name", "Save name", () => dialog.getByLabel("Name").fill("Portal Boss"));
  await page.getByRole("heading", { name: "Portal Boss", level: 1 }).waitFor();
  let second = first;
  for (let i = 0; second === first && i < 40; i++) {
    await page.waitForTimeout(500);
    second = (await latestEmail(PERSON)).match(/#token=(\S+)/)?.[1] ?? first;
  }
  assert.equal((await accept(second)).status(), 204);
  // The person signs in and turns on two-step sign-in, without the browser.
  const person = async (route, data, bearer) => {
    const answer = await fetch(`${API}/api/v1${route}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...(bearer && { Authorization: `Bearer ${bearer}` }) },
      body: JSON.stringify(data),
    });
    return (await answer.json()).data;
  };
  const signIn = () => person("/auth/login", { email: PERSON, password: "orbit-lantern-violet-42" });
  const { access_token: token } = await signIn();
  const { secret } = await person("/me/mfa/setup", { password: "orbit-lantern-violet-42" }, token);
  const { sign_in: signedIn } = await person("/me/mfa/confirm", { code: totp(secret) }, token);
  const session = signedIn?.access_token ?? token;
  const works = async () => (await fetch(`${API}/api/v1/me`, { headers: { Authorization: `Bearer ${session}` } })).status;
  assert.equal(await works(), 200);
  await page.reload();
  await settled(page);
  await confirm("End sessions", "End all sessions");
  assert.equal(await works(), 401, "the session goes on");
  assert.equal((await signIn()).stage, "mfa_pending");
  await confirm("Reset two-step sign-in", "Reset");
  await notice("Two-step sign-in was reset.");
  assert.notEqual((await signIn()).stage, "mfa_pending");
  step("sessions end at once, and two-step sign-in is reset");
  await confirm("Block", "Block user");
  await notice("Portal Boss is blocked.");
  assert.equal(await fact("Status").innerText(), "Blocked");
  await confirm("Lift block", "Lift block");
  await notice("Portal Boss can sign in again.");
  step("invited again, renamed, other role, blocked and restored");

  await go(`/resellers/${reseller}?tab=staff`);
  await confirm("Invite someone", "Send invitation", async () => {
    await dialog.getByLabel("Name").fill("Wrong Person");
    await dialog.getByLabel("Email").fill(`wrong-${PERSON}`);
    await dialog.getByLabel("Role").selectOption("RESELLER_STAFF");
  });
  await page.getByRole("heading", { name: "Wrong Person", level: 1 }).waitFor();
  await confirm("Cancel invitation", "Cancel invitation");
  await notice("was cancelled");
  assert.deepEqual(await call("GET", `/users?search=wrong-${PERSON}`), []);
  step("an invitation is cancelled");

  await go(`/resellers/${reseller}?tab=customers`);
  await button("New customer").click();
  await dialog.getByLabel("Name").fill(CUSTOMER);
  await dialog.getByRole("button", { name: "Create customer" }).click();
  await page.getByRole("heading", { name: CUSTOMER, level: 1 }).waitFor();
  assert.equal(await fact("Reseller").innerText(), MASTER);
  const customer = new URL(page.url()).pathname.split("/").pop();
  await button("Change").click();
  await dialog.getByLabel("Contact phone").fill("+91 33 4000 9999");
  await dialog.getByRole("button", { name: "Save changes" }).click();
  await notice("Your changes were saved.");
  assert.equal(await fact("Contact phone").innerText(), "+91 33 4000 9999");
  await confirm("Suspend", "Suspend customer", () => dialog.getByLabel(/^Abuse/).check());
  assert.match(await fact("Status").innerText(), /Suspended\s+Abuse/);
  await confirm("Restore", "Restore customer");
  assert.equal(await fact("Status").innerText(), "Active");
  assert(await button("Suspend").isVisible());
  step("a customer of the reseller is created, changed, suspended for abuse and restored");

  await confirm("Move", "Move customer", async () => {
    await dialog.getByRole("combobox", { name: "New reseller" }).fill("Coastal");
    await dialog.getByRole("option", { name: /Coastal Web Studio/ }).waitFor();
    await page.keyboard.press("Enter");
  });
  await notice("was moved");
  assert.equal(await fact("Reseller").innerText(), "Coastal Web Studio");
  await confirm("Move", "Move customer", () => dialog.getByLabel("Make it a direct customer").check());
  assert.equal(await fact("Reseller").innerText(), "Direct customer");
  step("the customer moves to another reseller, chosen with the keyboard, and to the platform");

  await page.getByRole("searchbox", { name: /^Search resellers, customers/ }).fill(`customer ${id}`);
  await page.getByRole("search").getByRole("link", { name: CUSTOMER }).click();
  await page.waitForURL(`**/customers/${customer}`);
  step("the search at the top finds the customer");

  // Keyboard: Escape closes a dialog, and the focus is where it was.
  await button("Close").focus();
  await page.keyboard.press("Enter");
  await dialog.waitFor();
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "detached" });
  assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Close");
  await confirm("Close", "Close customer");
  assert.equal(await fact("Status").innerText(), "Closed");

  await call("PUT", `/brands/${reseller}`, { name: `Brand ${id}`, color: "#1d4ed8", subdomain: `portal-${id}` });
  await go(`/resellers/${reseller}`);
  await confirm("Switch off", "Switch brand off", () => dialog.getByLabel("Reason").fill("It imitates another company."));
  await page.getByText("It imitates another company.").waitFor();
  assert((await call("GET", `/brands/${reseller}`)).blocked);
  await confirm("Switch on", "Switch brand on");
  await notice("The brand is in use again.");
  assert(!(await call("GET", `/brands/${reseller}`)).blocked);
  step("the brand of the reseller is switched off with a reason, and on again");

  await confirm("Suspend", "Suspend reseller");
  await confirm("Restore", "Restore reseller");
  await confirm("Close", "Close reseller");
  assert.equal(await fact("Status").innerText(), "Closed");
  step("the reseller is suspended, restored and closed");

  await go("/audit-log?action=brand.blocked");
  await button(/^Details/, false).first().click();
  await dialog.getByText("It imitates another company.").waitFor();
  await dialog.getByRole("link", { name: "Open reseller" }).click();
  await page.waitForURL(`**/resellers/${reseller}`);
  step("the audit log shows it with the reason");
  return { reseller, customer };
}

async function refusals() {
  const [reseller] = await call("GET", "/resellers?search=BlueWave");
  await go(`/resellers/${reseller.id}`);
  await button("Close").click();
  await dialog.getByRole("button", { name: "Close reseller" }).click();
  await dialog.locator(".alert-error").getByText(/customers|resellers/).waitFor();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  assert.equal(await fact("Status").innerText(), "Active");
  await page.goto(`${PORTAL}/customers/${reseller.id}`);
  await page.getByText("There is nothing at this address.").waitFor();
  await page.locator("#content h1", { hasText: "Customer" }).waitFor();
  await page.locator("#content").getByRole("link", { name: "Customers" }).waitFor();
  assert.equal(await button("Try again").count(), 0);
  step("a refusal is explained in the dialog, and an unknown customer on its page, with the way back");
}

async function keys() {
  await go("/api-keys");
  await button("New API key").click();
  await dialog.getByLabel("Name").fill(`Portal test ${id}`);
  await dialog.getByLabel("See customers").check();
  await dialog.getByLabel("Current password").fill(accounts().admin.password);
  const shown = page.getByRole("dialog", { name: /^Your key/ });
  const refused = dialog.locator(".alert-error, .text-error");
  for (let attempt = 0; attempt < 4 && !(await shown.isVisible()); attempt++) {
    // Somebody else may have used the code of this half minute.
    await dialog.getByLabel("Code from your app").fill(await freshCode("admin"));
    await dialog.getByRole("button", { name: "Create key" }).click();
    await dialog.locator(".btn .loading").waitFor({ state: "detached" });
    await shown.or(refused).first().waitFor();
  }
  const key = await shown.locator("code", { hasText: /^rm_live_/ }).innerText();
  const use = async (route) => (await fetch(`${API}/api/v1${route}`, { headers: { Authorization: `Bearer ${key}` } })).status;
  assert.equal(await use("/customers"), 200);
  assert.equal(await use("/domains"), 403, "the key may do more than was chosen");
  await page.keyboard.press("Escape");
  assert(await shown.isVisible(), "a secret must not disappear by accident");
  await shown.getByRole("checkbox").check();
  await shown.getByRole("button", { name: "Done" }).click();
  assert.equal(await page.getByText(key).count(), 0);
  await page.getByRole("button", { name: `Revoke Portal test ${id}` }).click();
  await dialog.getByRole("button", { name: "Revoke key" }).click();
  await notice("The key no longer works.");
  assert.equal(await use("/customers"), 401);
  step("an API key is shown once, may only do what was chosen, and is revoked");
}

async function queue() {
  // Outside mail ends in Mailpit, which can refuse it for a while.
  const chaos = (probability) =>
    fetch(`${MAILPIT}/api/v1/chaos`, { method: "PUT", body: JSON.stringify({ Recipient: { ErrorCode: 451, Probability: probability } }) });
  const [mailbox] = await call("GET", "/mailboxes?search=priya@northwind-demo");
  const to = [`retry-${id}@outside.test`, `cancel-${id}@outside.test`];
  const file = path.join(mkdtempSync(path.join(tmpdir(), "portal-")), "mail.eml");
  await chaos(100);
  try {
    for (const address of to) {
      writeFileSync(file, `From: ${mailbox.address}\r\nTo: ${address}\r\nSubject: Queue ${id}\r\n\r\nHello\r\n`);
      // The certificate of the development environment names another host.
      execFileSync("curl", [
        "--silent", "--show-error", "--insecure", "--noproxy", "*", "--url", SMTPS, "--config", "-",
        "--mail-from", mailbox.address, "--mail-rcpt", address, "--upload-file", file,
      ], { input: `user = "${mailbox.address}:${accounts().admin.password}"\n` });
    }
    await go(`/mail-queue?address=${id}`);
    for (let i = 0; i < 20 && (await page.locator("tbody > tr").count()) < 2; i++) {
      await page.waitForTimeout(1000);
      await button("Look again").click();
    }
    await page.getByText(/Tried once/).first().waitFor();
    assert.equal(await page.locator("tbody > tr").count(), 2);
    await fits(page);
    if (folder) await shoot(page, folder, "17-mail-queue");
  } finally {
    await chaos(0);
  }
  await button(`Cancel the message to ${to[1]}`).click();
  await dialog.getByRole("button", { name: "Remove message" }).click();
  await notice("The message was removed.");
  await button(`Retry the message to ${to[0]}`).click();
  await dialog.getByRole("button", { name: "Try now" }).click();
  await notice("The server tries now.");
  await latestEmail(to[0], `Queue ${id}`);
  const lost = await (await fetch(`${MAILPIT}/api/v1/search?query=${encodeURIComponent(`to:${to[1]}`)}`)).json();
  assert.equal(lost.messages.length, 0);
  step("waiting messages: one is delivered after a retry, one is removed");
}

async function rest() {
  await go("/");
  await page.locator("footer").getByRole("link", { name: /list of changes/ }).click();
  await page.getByRole("heading", { name: "What is new", level: 1 }).waitFor();
  const version = (await page.locator("footer").innerText()).match(/v(\d+\.\d+\.\d+)/)[1];
  await page.getByRole("heading", { name: new RegExp(`^${version}`) }).waitFor();
  await fits(page);
  step("the version in the footer leads to its changes");
}

async function pictures() {
  if (!folder) return;
  const [reseller] = await call("GET", "/resellers?search=BlueWave");
  const [customer] = await call("GET", "/customers?search=Northwind");
  const [person] = await call("GET", "/users?search=ravi");
  for (const [name, address] of [
    ["01-dashboard", "/"], ["02-resellers", "/resellers"], ["03-reseller", `/resellers/${reseller.id}`],
    ["04-customers", "/customers"], ["05-customer", `/customers/${customer.id}`],
    ["06-customer-mail", `/customers/${customer.id}?tab=mail`], ["07-customer-history", `/customers/${customer.id}?tab=history`],
    ["08-staff", "/staff"], ["09-person", `/staff/${person.id}`], ["10-domains", "/domains"], ["11-mailboxes", "/mailboxes"],
    ["12-aliases", "/aliases"], ["13-forwarding", "/forwarding"], ["14-plans", "/plans"], ["15-prices", "/prices"],
    ["16-mail-nodes", "/mail-nodes"], ["18-status", "/status"], ["19-audit-log", "/audit-log"], ["20-api-keys", "/api-keys"],
    ["21-brand", "/brand"], ["22-support-contact", "/support-contact"], ["23-changes", "/changes"],
    ["24-subscriptions", "/subscriptions"], ["25-wallets", "/wallets"], ["26-wallet", `/wallets/${reseller.id}`],
    ["27-payments", "/payments"], ["28-payment-requests", "/payment-requests"], ["29-invoices", "/invoices"],
    ["30-tax-settings", "/tax-settings"], ["31-order", "/subscriptions/new"], ["32-import", "/mailboxes/import"],
    ["33-reseller-billing", `/resellers/${reseller.id}?tab=billing`],
  ]) {
    await shots(name, address);
  }
}

const parts = { menus, tenants, refusals, keys, queue, rest, pictures };
const wanted = process.env.ONLY?.split(",") ?? Object.keys(parts);
try {
  for (const name of wanted) await parts[name]();
} catch (error) {
  const pages = test.browser.contexts().flatMap((one) => one.pages());
  for (const [i, one] of pages.entries()) {
    console.error(one.url());
    if (folder) await one.screenshot({ path: `${folder}/failure-${i}.png`, fullPage: true });
  }
  console.error(test.problems.join("\n"));
  await test.browser.close();
  throw error;
}
await close();
await test.finish();
console.log("All checks of the admin portal passed.");
