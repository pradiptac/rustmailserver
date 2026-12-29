// The admin portal in a real browser, against the running development system
// with the demo accounts:
//   node scripts/portal-tests/admin.mjs [folder for screenshots]
// ONLY=tenants,keys runs a part of it.
// Creates its own reseller and customer and closes them at the end. For the parts
// `servers` and `watching` it writes further mail servers into the database (servers.mjs), and
// removes them again.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import {
  accounts, API, assert, BUSY, ERROR, find, fits, freshCode, latestEmail, menuEntries, NOTICES, open, settled, shoot,
  step, tooOften, totp, unique, walkMenu,
} from "./common.mjs";
import { FIGURES, manyServers, setZone, sql, ZONE } from "./servers.mjs";
import { BLOCKLIST, caller, forgetGrants, signs, TICKET } from "./signs.mjs";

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
const notice = (text) => page.locator(NOTICES).getByText(text).waitFor();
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
/** Buttons that a support agent may have: they change nothing of a tenant. */
const allowed = /^(Open customer|Look again|Check again|Search|Details|Show more|Show all|Status|Download|PDF|Copy|Try again)/;
/** For what the portal of the reseller does, not this one. */
const call = caller(context, PORTAL, "admin");

const shots = async (name, address) => {
  await go(address);
  await shoot(page, folder, name);
};

async function menus() {
  // Made-up trouble of a run just before this one is still an alarm for a moment.
  for (let i = 0; i < 45; i++) {
    const open = await call("GET", "/service-alerts?state=open&limit=200");
    if (!open.some(({ severity }) => severity === "urgent")) break;
    await page.waitForTimeout(2_000);
  }
  const all = await walkMenu(page, PORTAL);
  assert.deepEqual([...all].sort(), [
    "Dashboard", "Resellers", "Customers", "Staff", "Domains", "Mailboxes", "Aliases", "Forwarding", "Shared mailboxes", "Lists", "Bring old mail", "Plans",
    "Prices", "Subscriptions", "Wallets", "Payments", "Payment requests", "Invoices", "Tax settings", "Mail servers",
    "Moves", "DNS entries", "Mail queue", "Monitoring", "Alarms", "Backups", "Status", "Audit log", "API keys", "Brand of the platform", "Support contact", "Support access", "Abuse", "Usage",
  ].sort());
  step("every entry of the menu opens for an administrator, also on a phone");

}

/** Follows a link of the menu. Loading the page anew would end the access to the customer. */
const pick = async (on, name) => {
  const link = on.locator("aside").getByRole("link", { name, exact: true, includeHidden: true });
  if (!(await link.isVisible())) await on.locator("aside details", { has: on.getByRole("link", { name, exact: true, includeHidden: true }) }).locator("summary").click();
  await link.click();
  await settled(on);
};

/** Opens a customer for support, with a reason, from the list of names. */
async function openCustomer(on, name, reason) {
  await on.goto(`${PORTAL}/support`);
  await settled(on);
  await on.getByRole("searchbox", { name: "Search customers" }).fill(name);
  await on.waitForURL(/search=/);
  await settled(on);
  await on.getByRole("row", { name }).getByRole("button", { name: `Open customer ${name}` }).click();
  const box = on.getByRole("dialog");
  await box.getByText("can read").first().waitFor();
  await box.getByLabel("Why do you open it?").fill(reason);
  await box.getByRole("button", { name: "Open customer", exact: true }).click();
  await on.getByRole("region", { name: "Support access" }).waitFor();
  await on.waitForURL(/\/customers\/[0-9a-f-]{36}$/);
  await settled(on);
}

/** Support staff know names, and see one customer after they said why. */
async function support() {
  const agent = await test.as("support");
  const on = agent.page;
  const banner = on.getByRole("region", { name: "Support access" });
  forgetGrants();
  const reason = `${TICKET} ${id}`;
  const wrong = [];
  let expected = false;
  on.on("response", (response) => {
    if (response.url().includes("/api/") && response.status() >= 400 && !tooOften(response) && !expected) wrong.push(`${response.status()} ${response.url()}`);
  });
  const look = async () => {
    await settled(on);
    const names = await on.locator("#content button:visible").allInnerTexts();
    const at = new URL(on.url());
    wrong.push(...names.map((name) => name.trim()).filter((name) => name && !allowed.test(name)).map((name) => `${at.pathname}${at.search}: “${name}”`));
    wrong.push(...(await on.locator(`#content ${ERROR}`).allInnerTexts()).map((text) => `${at.pathname}${at.search}: ${text}`));
  };

  const OUTSIDE = ["Dashboard", "Mail servers", "Monitoring", "Alarms", "Status", "Support access"];
  assert.deepEqual(await walkMenu(on, PORTAL), OUTSIDE);
  await on.goto(`${PORTAL}/mailboxes`);
  await on.getByRole("link", { name: "Open a customer" }).waitFor();
  for (const address of ["/abuse", "/customers", "/subscriptions/new"]) {
    await on.goto(PORTAL + address);
    await on.getByText("This page is not a part of your role").waitFor();
    assert.equal(await on.getByRole("link", { name: "Open a customer" }).count(), 0, "that would not help here");
  }
  assert.equal(await banner.count(), 0);
  step("a support agent without an open customer sees names, servers and nothing else");

  await openCustomer(on, "Northwind Traders", reason);
  assert.match(await banner.innerText(), new RegExp(`Northwind Traders[\\s\\S]*(60|59) minutes left[\\s\\S]*${reason}`));
  await look();
  assert.equal(await on.getByText("Direct customer").count(), 0, "its reseller is hidden, and it has one");
  assert.equal(await on.getByRole("columnheader", { name: "Price" }).count(), 0, "a column without a single price");
  const inside = await menuEntries(on);
  for (const [name] of inside) {
    await pick(on, name);
    await banner.waitFor();
    await look();
    await fits(on);
  }
  const names = inside.map(([name]) => name);
  for (const name of ["Open customer", "Domains", "Mailboxes", "Aliases", "Forwarding", "Bring old mail", "Subscriptions", "Audit log"]) assert(names.includes(name), `${name} is missing`);
  for (const name of ["Resellers", "Customers", "Prices", "Wallets", "Moves", "Mail queue", "Abuse", "Usage", "API keys"]) assert(!names.includes(name), `${name} is there`);
  step(`support: ${names.length} entries while a customer is open, all without a refusal, an error or a button that cannot work`);

  // The pages of details, always by clicks.
  await pick(on, "Open customer");
  for (const link of await on.locator("#content nav").getByRole("link").all()) {
    await link.click();
    await look();
  }
  for (const list of ["Domains", "Mailboxes", "Subscriptions", "Staff"]) {
    await pick(on, list);
    // One that is being destroyed says "cannot be undone", which is no refusal.
    await on.locator("#content tbody tr").filter({ hasNotText: "Being destroyed" }).getByRole("link").first().click();
    await on.waitForURL(/[0-9a-f-]{36}/);
    await look();
  }
  assert.deepEqual(wrong, [], "a support agent sees what it may not do");
  assert.equal(await on.evaluate((text) => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]).includes(text), reason), false);
  step("support: the details of the customer open without a refusal, and nothing of it is kept in the browser");

  await banner.getByRole("button", { name: "End now" }).click();
  await banner.waitFor({ state: "detached" });
  await on.waitForURL(/\/support/);
  await settled(on);
  assert.equal(await on.getByText("Your access to").count(), 0, "who ends it needs no explanation");
  assert.deepEqual((await menuEntries(on)).map(([name]) => name), OUTSIDE);
  step("support: “End now” leads back to the names");

  // An administrator sees the access and ends it. The next question of the agent is refused.
  await openCustomer(on, "Lotus Legal LLP", reason);
  await go("/support");
  const row = page.getByRole("row", { name: /Lotus Legal LLP/ }).filter({ hasText: reason }).first();
  await row.getByText("Open until").waitFor();
  await row.getByRole("button", { name: /^End now/ }).click();
  await dialog.getByRole("button", { name: "End access" }).click();
  await dialog.waitFor({ state: "detached" });
  expected = true;
  await pick(on, "Domains");
  await on.waitForURL(/\/support/);
  await on.getByText("Your access to Lotus Legal LLP has ended").first().waitFor();
  assert.equal(await banner.count(), 0);
  expected = false;
  step("support: ended by an administrator, the agent is back at the names with a sentence");

  // The hour is over: only the clock of the browser is moved.
  await openCustomer(on, "Lotus Legal LLP", reason);
  await on.evaluate(() => {
    const now = Date.now;
    Date.now = () => now() + 61 * 60_000;
  });
  await on.getByText("The hour with Lotus Legal LLP is over.").first().waitFor();
  await banner.waitFor({ state: "detached" });
  step("support: after an hour the customer closes by itself");

  // A page that is loaded anew has forgotten the customer, but the list knows it.
  await openCustomer(on, "Lotus Legal LLP", reason);
  await on.reload();
  await settled(on);
  assert.equal(await banner.count(), 0);
  await on.goto(`${PORTAL}/support?tab=opened`);
  await settled(on);
  await on.getByRole("button", { name: "Go on with Lotus Legal LLP" }).first().click();
  await banner.waitFor();
  await banner.getByRole("button", { name: "End now" }).click();
  await banner.waitFor({ state: "detached" });
  await agent.close();
  step("support: a loaded page forgets the customer, and “Go on” opens it again without a new reason");

  await go("/audit-log");
  await page.locator("#content tbody").getByText("Support opened the customer to look at it").first().waitFor();
  await page.getByText(`Reason: ${reason}`).first().waitFor();
  forgetGrants();
  step("the audit log says it in words, with the reason");
}

async function abuse() {
  const world = await signs(call);
  const { address } = world.mailbox;
  try {
    await go("/abuse?state=open");
    const row = page.getByRole("row", { name: new RegExp(address) });
    assert.match(await row.innerText(), /Northwind Traders[\s\S]*Sending limit reached[\s\S]*High[\s\S]*To look at/);
    await fits(page);
    await shoot(page, folder, "50-abuse");
    await row.getByRole("link", { name: address }).click();
    await page.getByText("It reached the limit of 100 recipients an hour in 2 hours of a day.").first().waitFor();
    await page.getByText("53 recipients were refused within six hours, 26% of all.").first().waitFor();
    await page.getByText("203.0.113.0/24").waitFor();
    const at = new URL(page.url()).pathname;
    await fits(page);

    await page.getByLabel("New note").fill(`Called the customer, ${id}`);
    await button("Add note").click();
    await notice("The note was added.");
    await page.locator("ol").getByText(`Called the customer, ${id}`).waitFor();
    await confirm("Only the platform decides", "Keep the decision");
    await page.getByText("Only the platform may end the block").waitFor();
    await confirm("Let the reseller decide", "Let the reseller decide");
    step("a case of abuse: signs in words, figures, networks, a note, and who decides");

    await button("Block sending").click();
    await dialog.getByText("only after it got a new password").waitFor();
    if (folder) await shoot(page, folder, "51-block-sending");
    await dialog.getByLabel("Reason").fill("Spam to bought addresses");
    await dialog.getByRole("button", { name: "Block sending" }).click();
    await dialog.waitFor({ state: "detached" });
    await page.getByText("Before it may, it needs a new password").waitFor();
    assert.equal(await button("Allow sending").count(), 0, "without a new password");
    assert.equal(await button("Close case").count(), 0, "of a blocked mailbox");
    // What the platform blocks, only the platform ends.
    await confirm("Let the reseller decide", "Let the reseller decide");
    await button("Only the platform decides").waitFor();
    await shoot(page, folder, "52-case-blocked");

    await go(`/mailboxes/${world.mailbox.id}`);
    const blocked = page.getByRole("group", { name: "Sending is blocked" });
    await blocked.getByText("The mailbox gets a new password").waitFor();
    assert.equal(await page.getByText("cannot send yet").count(), 0, "the DNS records are not the reason");
    assert.equal(await button("Block sending").count(), 0);
    assert.match(await page.locator("section", { hasText: "Messages in the last 24 hours" }).last().innerText(), /113/);
    await fits(page);
    await shoot(page, folder, "53-mailbox-blocked");
    await call("POST", `/mailboxes/${world.mailbox.id}/password`, { password: `Aa1-${unique()}-${unique()}` });
    await go(`/mailboxes/${world.mailbox.id}`);
    await blocked.getByText("Done:").waitFor();
    await blocked.getByRole("link", { name: "open the case" }).click();
    await page.waitForURL(`**${at}`);
    await button("Allow sending").waitFor();
    // Its waiting mail is removed first, by the worker.
    for (let i = 0; ; i++) {
      await button("Allow sending").click();
      await dialog.getByLabel(/^What you found out/).fill("The owner had a virus, it is removed");
      await dialog.getByRole("button", { name: "Allow sending" }).click();
      const refused = dialog.getByRole("alert").filter({ hasText: /\w/ });
      await page.locator(NOTICES).getByText("can send again.").or(refused).first().waitFor();
      if ((await dialog.count()) === 0) break;
      assert(i < 20, await refused.innerText());
      await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "detached" });
      await page.waitForTimeout(3000);
    }
    await page.getByText("Sending was allowed again, and the case closed").waitFor();
    step("blocked with a reason, allowed only after a new password, and the case is closed by that");

    await go("/abuse?tab=blocklists");
    assert.match(await page.getByRole("row", { name: new RegExp(BLOCKLIST) }).innerText(), /198\.51\.100\.7[\s\S]*Listed[\s\S]*127\.0\.0\.2/);
    await fits(page);
    await shoot(page, folder, "54-blocklists");
    await go(`/domains/${world.domain.id}`);
    await page.getByRole("heading", { name: "Who sends with this domain" }).waitFor();
    await fits(page);
    await shoot(page, folder, "55-domain-dmarc");
    step("blocklists, and the reports about a domain");

    // --- what was used ---
    await go("/usage?of=customers");
    const used = page.getByRole("row", { name: /Northwind Traders/ });
    // Other tests leave closed customers and resellers, so it may be on a later page.
    const found = async (row) => {
      const more = button("Show more");
      await page.getByRole("row", { name: /Show history/ }).first().waitFor();
      while (!(await row.count()) && (await more.count())) {
        await more.click();
        await page.waitForTimeout(500);
      }
      await row.waitFor();
    };
    await found(used);
    assert.match(await used.innerText(), /1 day was not counted/);
    await used.getByRole("button", { name: "Show history of Northwind Traders" }).click();
    await page.getByRole("heading", { name: "Northwind Traders", level: 2 }).waitFor();
    await page.getByRole("heading", { name: "Messages sent", level: 3 }).waitFor();
    await fits(page);
    await shoot(page, folder, "56-usage");
    await page.getByLabel("Figures for").selectOption("month");
    await settled(page);
    await page.waitForURL(/by=month/);
    const [file] = await Promise.all([page.waitForEvent("download"), button("Download as CSV").click()]);
    const lines = readFileSync(await file.path(), "utf8").trim().split("\n");
    assert.match(lines[0], /Messages sent/);
    assert(lines.some((line) => line.includes("Northwind Traders")), "the file has the customer");
    await page.getByLabel("Show", { exact: true }).selectOption("resellers");
    // The rows of the customers go first. They name their reseller too.
    await page.locator("thead th").first().filter({ hasText: /^Reseller$/ }).waitFor();
    await found(page.getByRole("row", { name: /^BlueWave Hosting/ }));
    await go(`/customers/${world.customer}?tab=usage`);
    await page.getByRole("heading", { name: "Storage", level: 3 }).waitFor();
    await fits(page);
    await shoot(page, folder, "57-customer-usage");
    step("usage: by day and month, of customers and resellers, one with charts, and as a file");
  } finally {
    await world.end();
  }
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
    return answer.status === 202 ? null : (await answer.json()).data;
  };
  const signIn = () => person("/auth/login", { email: PERSON, password: "orbit-lantern-violet-42" });
  const { access_token: token } = await signIn();
  await person("/me/mfa/setup/email-code", {}, token);
  let code;
  for (let i = 0; !code && i < 40; i++) {
    await page.waitForTimeout(500);
    code = (await latestEmail(PERSON)).match(/^\d{8}$/m)?.[0];
  }
  const { secret } = await person("/me/mfa/setup", { password: "orbit-lantern-violet-42", email_code: code }, token);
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

  await (await find(page, `customer ${id}`)).getByRole("option", { name: CUSTOMER }).click();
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
  await dialog.locator(ERROR).getByText(/customers|resellers/).waitFor();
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
  const refused = dialog.locator(`${ERROR}, .text-destructive`);
  for (let attempt = 0; attempt < 4 && !(await shown.isVisible()); attempt++) {
    // Somebody else may have used the code of this half minute.
    await dialog.getByLabel("Code from your app").fill(await freshCode("admin"));
    await dialog.getByRole("button", { name: "Create key" }).click();
    await dialog.locator(`button ${BUSY}`).waitFor({ state: "detached" });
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

/** Several mail servers, moves between them, and the DNS entries of the platform. */
async function servers() {
  // With two mail servers, the development system has a zone. Then its answer is changed here.
  await page.route(/\/api\/v1\/mail-names(\?|$)/, async (route) => {
    const response = await route.fetch();
    const body = await response.json();
    Object.assign(body.data, { zone: null, total: 0, problems: 0, entries: [] });
    await route.fulfill({ response, json: body });
  });
  await go("/mail-names");
  await page.getByRole("heading", { name: "No DNS zone yet" }).waitFor();
  await page.getByText("RM__MAIL_NAMES__ZONE", { exact: true }).waitFor();
  await page.unrouteAll();
  step("without a zone, the page says what it is for and which setting it needs");

  const world = manyServers();
  try {
    await several(world);
  } finally {
    world.end();
  }
}

async function several({ nodes, domains, moves }) {
  const row = (name) => page.locator("tbody > tr", { hasText: name });
  const seen = (text) => page.locator("#content").getByText(text).first().waitFor();

  await go("/");
  await page.getByRole("link", { name: /1 mail server is new/ }).waitFor();
  await go("/status");
  await seen(/1 new, not in use yet/);
  // One server with mail is down, so the headline must not say that all is well.
  await page.getByRole("status").getByText("1 mail server is down").waitFor();
  assert.equal(await page.getByText("All services are running").count(), 0);
  await seen("3 domains are being moved; 1 move waits for the move worker");
  await seen("2 entries are not right or not checked yet");
  await go("/");
  for (const [name, target] of [
    ["1 move waits for the move worker", "/mail-moves"], ["2 DNS entries of the platform are not right", "/mail-names"],
    ["1 domain waits for a mail server with room", "/domains?status=being_prepared"],
  ]) assert((await page.getByRole("link", { name }).getAttribute("href")).endsWith(target), name);
  await page.getByRole("link", { name: "1 domain waits for a mail server with room" }).click();
  await row("waiting.servers.test").waitFor();
  assert.equal(await page.locator("tbody > tr").count(), 1);
  step("dashboard and status name servers, moves and entries that need somebody");

  // --- mail servers ---
  await go("/mail-nodes");
  await fits(page);
  await seen("testnew is new and not in use yet.");
  assert.match(await row("mx-new.").innerText(), /New/);
  assert.match(await row("mx-east.").innerText(), /In use\s+Has room for new domains[\s\S]*Running[\s\S]*of 200/);
  assert.match(await row("mx-full.").innerText(), /It did not answer/);
  assert.match(await row("mx-old.").innerText(), /Being emptied[\s\S]*Running/);
  assert.match(await row("mx-full.").innerText(), /Full[\s\S]*Down/);

  // Critical: a move was cut off, and the server shows password hashes since then.
  const secret = page.getByRole("alert").filter({ hasText: "testold shows password hashes" });
  await secret.getByText("Start the move worker once").waitFor();
  await secret.getByText("up move-worker").waitFor();
  assert.equal(await secret.getAttribute("data-tone"), "error");
  assert.match(await row("mx-old.").innerText(), /Shows password hashes/);
  assert.equal(await page.locator("tbody").getByText("Shows password hashes").count(), 1);
  await row("mx-old.").getByRole("link", { name: "testold" }).click();
  await page.getByRole("heading", { name: "testold", level: 1 }).waitFor();
  await secret.getByText("A move was cut off").waitFor();
  assert.match(await fact("Health").innerText(), /Shows password hashes/);
  await go("/");
  const alarm = page.getByRole("link", { name: "1 mail server shows password hashes" });
  assert.equal(await alarm.locator(".text-destructive > svg").count(), 1);
  await alarm.click();
  await secret.waitFor();
  step("a server that shows password hashes is critical on the dashboard, in the list and on its page");

  await row("mx-new.").getByRole("link", { name: "testnew" }).click();
  await page.getByRole("heading", { name: "testnew", level: 1 }).waitFor();
  await page.getByRole("heading", { name: "Before you put it into use" }).waitFor();
  assert.equal(await secret.count(), 0);
  const checked = page.locator("section", { has: page.getByRole("heading", { name: "Before you put it into use" }) });
  assert.equal(await checked.getByRole("img", { name: "Open" }).count(), 2, "address and limits are still open");
  await confirm("Edit", "Save changes", async () => {
    await dialog.getByLabel("Region").fill("Chennai");
    await dialog.getByLabel("Public IPv4 address").fill("198.51.100");
    await dialog.getByRole("button", { name: "Save changes" }).click();
    await dialog.getByText("Enter an address like 198.51.100.7.").waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("name")), "ipv4");
    await dialog.getByLabel("Public IPv4 address").fill("198.51.100.24");
    await dialog.getByLabel("Most domains").fill("100");
    await dialog.getByLabel("Storage capacity").fill("250.5");
  });
  await notice("Your changes were saved.");
  assert.equal(await fact("Region").innerText(), "Chennai");
  assert.equal(await checked.getByRole("img", { name: "Open" }).count(), 0);
  const stored = await call("GET", `/mail-nodes/${nodes.testnew}`);
  assert.deepEqual([stored.ipv4, stored.max_domains, stored.max_mailboxes ?? null, stored.storage_bytes], ["198.51.100.24", 100, null, 250.5 * 1024 ** 3]);
  // Emptied fields take the limit away.
  await confirm("Edit", "Save changes", () => dialog.getByLabel("Most domains").fill(""));
  assert.equal(await fact("Most domains").innerText(), "No limit");
  await confirm("Put into use", "Put into use");
  await notice("testnew is in use.");
  assert.equal((await call("GET", `/mail-nodes/${nodes.testnew}`)).status, "active");
  assert.equal(await button("Remove").count(), 0);
  await confirm("Start maintenance", "Start maintenance");
  await confirm("Empty server", "Empty server");
  await seen("This server is empty.");
  await confirm("Stop emptying", "Stop emptying");
  await notice("testnew is in maintenance.");
  await confirm("Empty server", "Empty server");
  await confirm("Remove", "Remove server");
  await page.waitForURL("**/mail-nodes");
  await notice("testnew was removed.");
  assert.equal(await row("mx-new.").count(), 0);
  await page.goto(`${PORTAL}/mail-nodes/${nodes.testnew}`);
  await seen("There is nothing at this address.");
  step("a new server is checked, described, put into use, maintained, emptied and removed");

  await go(`/mail-nodes/${nodes.testold}`);
  const held = page.getByRole("region", { name: "Domains on this server" });
  await held.getByRole("link", { name: "oldnames.servers.test" }).waitFor();
  assert.equal(await held.locator("tbody > tr").count(), 3);
  await button("Remove").click();
  await dialog.getByRole("button", { name: "Remove server" }).click();
  await dialog.getByText("There are still domains on this server. Move them away first.").waitFor();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  step("a server with domains is not removed, and the dialog says why");

  await go(`/mail-queue?node=${nodes.testold}`);
  await page.getByRole("heading", { name: "The queue of testold cannot be shown" }).waitFor();
  await seen("RM__MAIL_NODES__TESTOLD__API_KEY");
  await page.getByLabel("Mail server").selectOption("node01");
  await page.getByRole("searchbox", { name: "Sender or recipient" }).waitFor();
  step("the mail queue has a choice of the server, and says when a server has no key");

  // --- the domain and its server ---
  await go(`/domains/${domains.waiting}`);
  await seen("Being prepared");
  await seen("we are preparing the domain");
  await seen("It waits because no mail server that is in use and answers has room.");
  assert.equal(await page.getByText("Step 1:").count(), 0);
  await confirm("Choose a server", "Save choice", () => dialog.getByLabel("Mail server").selectOption({ label: "testeast" }));
  await seen("It goes to testeast if that has room");
  assert.equal((await call("GET", `/domains/${domains.waiting}`)).wanted_mail_node, nodes.testeast);
  await go("/domains?search=waiting.servers");
  await row("waiting.servers.test").getByText("Being prepared").waitFor();
  step("a domain without a place is being prepared, and its server can be chosen");

  await go(`/domains/${domains.closed}`);
  await seen("This domain is being moved to another server");
  assert(await button("Delete").isDisabled() && await button("Set them at Cloudflare").isDisabled());
  assert(await button("Suspend").isEnabled(), "suspending is always possible");
  // Opened just before the domain was closed: the API refuses, and the dialog says why.
  await go(`/domains/${domains.movable}`);
  await button("Delete").click();
  sql(`UPDATE mail.domains SET moving_since = now() WHERE id = '${domains.movable}'`);
  await dialog.getByRole("button", { name: "Delete domain" }).click();
  await dialog.getByText(/This domain is being moved to another server until about \d\d:\d\d UTC/).waitFor();
  sql(`UPDATE mail.domains SET moving_since = NULL WHERE id = '${domains.movable}'`);
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await go(`/mailboxes?domain=${domains.closed}`);
  await row("priya@closed.servers.test").getByText("Being moved").waitFor();
  await page.getByRole("link", { name: "priya@closed.servers.test" }).click();
  await seen("The domain of this mailbox is being moved to another server");
  for (const name of ["Edit", "Set new password", "Delete"]) assert(await button(name).isDisabled(), name);
  assert(await button("Suspend").isEnabled());
  assert.equal(await button("Add alias").count(), 0);
  step("a domain that is closed for its move says so, offers only what works, and explains a refusal");

  // --- plan, change, cancel ---
  await go(`/domains/${domains.oldnames}`);
  await button("Plan a move").click();
  await dialog.getByText("Not possible now: node01").waitFor();
  await dialog.getByLabel("New mail server").selectOption({ label: "testeast, Kolkata" });
  await dialog.getByRole("button", { name: "Plan move" }).click();
  await dialog.locator(ERROR).getByText("The customer has not published the permanent mail names yet.").waitFor();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await go("/mail-moves");
  await fits(page);
  await button("Plan a move").click();
  await dialog.getByRole("combobox", { name: "Domain" }).fill("movable.servers");
  await dialog.getByRole("option", { name: /movable\.servers\.test/ }).waitFor();
  await page.keyboard.press("Enter");
  await dialog.getByText("It is on node01 now.").waitFor();
  await dialog.getByLabel("New mail server").selectOption({ label: "testeast, Kolkata" });
  const time = dialog.getByLabel("The domain is closed at");
  const given = await time.inputValue();
  assert.match(given, /T22:00$/);
  // Less than a day needs the word of the customer.
  const local = (hours) => page.evaluate((plus) => {
    const day = new Date(Date.now() + plus * 3600_000);
    return new Date(day.getTime() - day.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
  }, hours);
  await time.fill(await local(5));
  assert.equal(await time.evaluate((field) => field.validity.rangeUnderflow), true);
  await dialog.getByLabel("The customer agreed to less than 24 hours of notice").check();
  assert.equal(await time.evaluate((field) => field.validity.valid), true);
  await dialog.getByLabel("The customer agreed to less than 24 hours of notice").uncheck();
  await time.fill(given);
  await dialog.getByRole("button", { name: "Plan move" }).click();
  await page.waitForURL(/\/mail-moves\/[0-9a-f-]{36}$/);
  await notice("The move of movable.servers.test is planned.");
  await page.getByRole("heading", { name: "movable.servers.test", level: 1 }).waitFor();
  const planned = new URL(page.url()).pathname.split("/").pop();
  const closeAt = async () => (await call("GET", `/mail-moves/${planned}`)).close_at;
  const same = async (typed) => assert.equal(new Date(await closeAt()).getTime(), await page.evaluate((text) => new Date(text).getTime(), typed));
  await same(given);
  const later = await local(100);
  await confirm("Change time", "Change time", () => dialog.getByLabel("The domain is closed at").fill(later));
  await notice("The time was changed.");
  await same(later);
  await button("Cancel move").click();
  await dialog.getByRole("button", { name: "Keep the move" }).click();
  assert.equal((await call("GET", `/mail-moves/${planned}`)).status, "planned");
  await confirm("Cancel move", "Cancel move");
  await seen("Somebody cancelled it.");
  assert.equal(await button("Cancel move").count(), 0);
  step("a move is planned with a time of the own time zone, changed and cancelled; a refusal is explained");

  // --- every state of a move ---
  for (const [name, status, texts, buttons] of [
    ["planned", "Planned", ["A move waits for the move worker.", "--profile moves up move-worker", "Each move needs it twice", "resellermail-move-worker --wait", "These commands are for the development system", "Prepare testeast"], ["Change time", "Cancel move"]],
    ["copying", "Being copied", ["Copy the mail (now)", "2,900 of 4,210 messages are copied."], ["Change time", "Cancel move"]],
    ["closing", "Closed, last copy", ["The last step failed 2 times in a row.", "A mail server did not answer. Until it works, the domain is closed", "Copy the rest (now)"], ["Cancel move"]],
    ["redirecting", "Closed, switching over", ["From here on the move only goes forward", "Not equal yet", "Compare (now)"], []],
    ["opened", "Open on the new server", ["Change the DNS entry of the domain now", "There now: 198.51.100.9", "Everything agrees"], []],
    ["finished", "Finished", ["Everything agrees"], []],
    ["cancelled", "Cancelled", ["The last copy took longer than an hour"], []],
    ["refused", "Cancelled", ["Something in the domain cannot move. The new server does not accept a message.", "ID of the message on the old server: eaaaaab", "more than 10 levels deep"], []],
  ]) {
    await go(`/mail-moves/${moves[name]}`);
    await page.getByRole("heading", { name: `${name}.servers.test`, level: 1 }).waitFor();
    await seen(status);
    for (const text of texts) await seen(text);
    const there = (await page.locator("#content button:visible").allInnerTexts()).map((text) => text.trim()).filter((text) => text && !allowed.test(text));
    assert.deepEqual(there, buttons, `buttons of a move that is ${name}`);
    await fits(page);
  }
  step("every state of a move is explained, with what can be done in it");

  await go(`/mail-moves?status=copying&node=${nodes.testold}`);
  assert.equal(await page.locator("tbody > tr").count(), 1);
  // Nothing waits here, but the worker may still have to be started before a first move.
  await page.getByText("How to start the move worker").click();
  await seen("--profile moves up move-worker");
  await fits(page);
  await go(`/mail-moves?domain=${domains.finished}`);
  assert.equal(await page.locator("tbody > tr").count(), 1);
  await button("Show all domains").click();
  await row("copying.servers.test").waitFor();
  await go("/mail-moves?status=nonsense&node=nonsense");
  await row("copying.servers.test").waitFor();
  await page.getByRole("searchbox", { name: "Search domains" }).fill("closing.serv");
  await row("copying.servers.test").waitFor({ state: "detached" });
  await row("closing.servers.test").waitFor();
  step("moves are filtered by status, server and domain, and searched");

  // --- empty a server ---
  await go(`/mail-nodes/${nodes.testold}`);
  await confirm("Plan the moves", "Plan moves", async () => {
    await dialog.getByLabel("testeast").uncheck();
    await dialog.getByRole("button", { name: "Plan moves" }).click();
    await dialog.getByText("Choose at least one server.").waitFor();
    await dialog.getByLabel("testeast").check();
    await dialog.getByLabel("Domains on one day").fill("1");
    await dialog.getByText("this takes 3 days").waitFor();
  });
  await seen("1 move was planned. 1 domain cannot move for now.");
  await page.getByRole("region", { name: "Domains that cannot move" }).getByText("The customer has not published the permanent mail names yet.").waitFor();
  await page.getByRole("region", { name: "Moves" }).getByRole("link", { name: "leaving.servers.test" }).waitFor();
  await fits(page);
  if (folder) await shoot(page, folder, "46-mail-server-emptied");
  step("a server is emptied: what can move is planned, and what cannot says why");

  // --- DNS entries ---
  await go("/mail-names");
  await fits(page);
  await page.getByRole("heading", { name: ZONE }).waitFor();
  await seen("Made by hand");
  const todo = page.getByRole("region", { name: "Entries to do" });
  await todo.getByText("Change this entry to the value shown here.").waitFor();
  await todo.getByText("Make this entry.").waitFor();
  assert.equal(await todo.locator("tbody > tr").count(), 2);
  assert(await todo.getByRole("button", { name: /^Copy value of/ }).count() > 0);
  if (folder) await shoot(page, folder, "47-dns-entries-by-hand");
  await page.getByRole("searchbox", { name: "Search names and domains" }).fill("copying.serv");
  await todo.waitFor({ state: "detached" });
  await page.waitForFunction(() => document.querySelectorAll("tbody > tr").length === 1);
  setZone(ZONE, ", automatic = true, last_success_at = now(), last_error = 'forbidden'");
  await go("/mail-names");
  await seen("Written by the platform");
  await seen("The key may not change this zone.");
  assert.equal(await page.getByRole("button", { name: /^Copy/ }).count(), 0);
  setZone(ZONE);
  step("DNS entries: by hand with values to copy and what to do first, or automatic with the last error");

  // --- people who only read ---
  const support = await test.as("support");
  const wrong = [];
  support.page.on("response", (response) => {
    if (response.url().includes("/api/") && response.status() >= 400 && !tooOften(response)) wrong.push(`${response.status()} ${response.url()}`);
  });
  for (const address of ["/mail-nodes", `/mail-nodes/${nodes.testold}`]) {
    await support.page.goto(PORTAL + address);
    await settled(support.page);
    const names = await support.page.locator("#content button:visible").allInnerTexts();
    wrong.push(...names.map((name) => name.trim()).filter((name) => name && !allowed.test(name)).map((name) => `${address}: “${name}”`));
  }
  for (const address of ["/mail-moves", "/mail-names"]) {
    await support.page.goto(PORTAL + address);
    await support.page.getByText("This page is not a part of your role").waitFor();
  }
  assert.deepEqual(wrong, [], "a support agent sees what it may not do");
  await support.close();
  step("a support agent sees servers without a button that changes them, and no moves");

  for (const [name, address] of folder ? [
    ["40-dashboard", "/"], ["41-mail-servers", "/mail-nodes"], ["42-mail-server", `/mail-nodes/${nodes.testeast}`], ["43-moves", "/mail-moves"],
    ...Object.entries(moves).filter(([state]) => state !== "leaving" && state !== "movable").map(([state, id]) => [`44-move-${state}`, `/mail-moves/${id}`]),
    ["45-domain-being-prepared", `/domains/${domains.waiting}`], ["45-domain", `/domains/${domains.copying}`],
    ["48-queue-without-key", `/mail-queue?node=${nodes.testold}`], ["49-status", "/status"],
  ] : []) await shots(name, address);
}

async function watching() {
  const world = manyServers();
  try {
    await watched();
  } finally {
    await page.unrouteAll();
    world.end();
  }
}

async function watched() {
  const content = page.locator("#content");
  const seen = (text) => content.getByText(text).first().waitFor();
  const answer = (target, route, data) => target.route(route, (one) => one.fulfill({ json: { data, page: {} } }));

  // --- alarms ---
  await go("/alarms");
  const open = await page.locator("section", { has: page.getByRole("heading", { name: "Open", exact: true }) }).locator("li").allInnerTexts();
  const place = (text) => open.findIndex((alarm) => alarm.includes(text));
  assert(place("testfull is down") >= 0 && place("testfull is down") < place("Many messages wait on the mail server testold"), "urgent alarms come first");
  assert(open.every((alarm, index) => index === 0 || !alarm.startsWith("Urgent") || open[index - 1].startsWith("Urgent")), "urgent alarms come first");
  assert.match(open[place("testfull is down")], /What to do first: Look at the state and the log/);
  assert.match(open[place("testfull is down")], /25 minutes ago/);
  const over = page.locator("tbody > tr");
  await over.filter({ hasText: "The API does not answer" }).filter({ hasText: "Not known" }).filter({ hasText: "Nobody reported the end." }).filter({ hasText: "At least 2 hours" }).waitFor();
  await page.getByLabel("Alarm", { exact: true }).selectOption("DiskFilling");
  await over.filter({ hasText: "The API does not answer" }).waitFor({ state: "detached" });
  await over.filter({ hasText: "A disk of the machine testold" }).filter({ hasText: "24 hours" }).waitFor();
  await page.getByLabel("Severity").selectOption("urgent");
  await seen("No alarm of this kind is over.");
  await fits(page);
  const rules = path.join(import.meta.dirname, "../../infrastructure/monitoring/rules");
  const names = readdirSync(rules).flatMap((file) => [...readFileSync(path.join(rules, file), "utf8").matchAll(/^ *- alert: (\w+)/gm)].map(([, name]) => name));
  const known = await page.getByLabel("Alarm", { exact: true }).locator("option").evaluateAll((all) => all.map((option) => option.value).filter(Boolean));
  assert.deepEqual(known.sort(), names.filter((name) => name !== "Watchdog").sort(), "alarms/names.ts has other alarms than the rules");
  step("alarms: urgent first with what to do, how long they lasted, and the filter knows every rule");

  // --- dashboard and status ---
  await go("/");
  await page.getByRole("link", { name: /The mail server testfull is down, so its customers have no mail/ }).waitFor();
  assert.equal(await page.getByRole("link", { name: /testfull is down, so/ }).getAttribute("href"), "/alarms");
  await page.getByRole("link", { name: /important alarms? (is|are) open/ }).waitFor();
  await page.route(/\/api\/v1\/summary$/, async (route) => {
    const response = await route.fetch();
    const body = await response.json();
    Object.assign(body.data.mail_nodes, { down: 0, unknown: 0, maintenance: 0 });
    await route.fulfill({ response, json: body });
  });
  await go("/status");
  await page.getByRole("status").getByText(/urgent alarms? (is|are) open/).waitFor();
  assert.equal(await page.getByText("All services are running").count(), 0);
  await page.route(/\/api\/v1\/service-alerts/, (route) => route.abort());
  await go("/status");
  await page.getByRole("status").getByText("The alarms could not be read").waitFor();
  await go("/");
  await page.getByRole("link", { name: /The alarms could not be read/ }).waitFor();
  await page.unrouteAll();
  step("dashboard and status name urgent alarms, and never say that all is well without knowing them");

  // --- monitoring ---
  await answer(page, /\/monitoring\/figures/, { ...FIGURES, available: false, figures: [] });
  await go("/monitoring");
  await seen("The monitoring is not running, or does not answer.");
  await seen("scripts/deploy.sh status");
  assert.equal(await page.getByRole("slider").count(), 0);
  await page.unrouteAll();
  const asked = [];
  await page.route(/\/monitoring\/figures/, (route) => {
    asked.push(new URL(route.request().url()).searchParams.get("range"));
    return route.fulfill({ json: { data: FIGURES } });
  });
  await go("/monitoring");
  await seen("The mail server testfull is down");
  const chart = page.getByRole("slider", { name: "Waiting mail" });
  await chart.focus();
  assert.match(await chart.getAttribute("aria-valuetext"), /node01: [\d.]+, testold: [\d.]+$/);
  for (let i = 0; i < 5; i++) await page.keyboard.press("PageDown");
  assert.match(await chart.getAttribute("aria-valuetext"), /node01: not measured, testold: [\d.]+$/);
  await chart.getByText("not measured").waitFor();
  await page.keyboard.press("Escape");
  await chart.getByText("not measured").waitFor({ state: "detached" });
  await page.getByRole("slider", { name: "Processor in use" }).hover();
  await page.getByRole("slider", { name: "Processor in use" }).getByText(/^[\d.]+%$/).waitFor();
  assert.equal(await content.getByText("There was none in this time, or nothing was measured.").count(), 1);
  assert.equal(await content.getByText("This could not be read just now.").count(), 1);
  await page.locator("summary", { hasText: "Waiting mail" }).click();
  const table = page.getByRole("region", { name: "Waiting mail, table" });
  // It is only drawn once it is open.
  await table.locator("tbody tr").first().waitFor();
  assert.equal(await table.locator("tbody tr").count(), 96);
  assert.equal(await table.getByText("–", { exact: true }).count(), 11);
  await fits(page);
  await shoot(page, folder, "52-monitoring");
  await page.getByLabel("Period").selectOption("30d");
  await page.waitForURL(/range=30d/);
  await settled(page);
  assert.deepEqual([...new Set(asked)], ["24h", "30d"]);
  await page.unrouteAll();
  step("monitoring: charts with the pointer, the keyboard and as a table; gaps stay gaps; a calm answer without Prometheus");

  // --- backups ---
  await go("/backups");
  const card = (name) => page.locator("section section", { has: page.getByRole("heading", { name, exact: true }) });
  await card("Mail server testnew").getByText("There is no backup. If this disk breaks, everything on it is lost.").waitFor();
  await card("Mail server testnew").getByText("No backup", { exact: true }).waitFor();
  for (const text of [
    "The last good backup is more than 26 hours old.", /Its backup container has reported nothing since/, /140 log files wait/,
    /Backup of the changes failed on .*The storage does not answer/, /Test restore failed on .*less in it than the database/,
  ]) await card("Mail server testfull").getByText(text).waitFor();
  await card("Mail server testold").getByText("Nobody has tried yet whether this backup can be brought back.").waitFor();
  await card("Mail server testeast").getByText("Good", { exact: true }).waitFor();
  await card("Mail server testeast").getByText(/To any moment from .* until/).waitFor();
  const order = await page.locator("section section h3").allInnerTexts();
  assert(order.indexOf("Mail server testfull") < order.indexOf("Mail server testold") && order.indexOf("Mail server testold") < order.indexOf("Mail server testeast"), "problems come first");
  await page.getByText("How to bring a database back").click();
  await page.getByLabel("Bring back").selectOption("node01");
  await page.getByText("scripts/restore.sh node01 --newest", { exact: true }).waitFor();
  await page.getByText("scripts/after-restore.sh", { exact: true }).waitFor();
  assert.equal(await content.getByRole("button", { name: /restore|bring back/i }).count(), 0, "no button restores");
  await page.getByLabel("Of", { exact: true }).selectOption("testfull");
  await page.getByLabel("Result", { exact: true }).selectOption("failed");
  await page.waitForURL(/result=failed/);
  await settled(page);
  assert.equal(await over.count(), 2);
  await fits(page);
  step("backups: what is wrong comes first and in sentences, and the commands instead of a button");

  for (const [name, address] of [["50-dashboard-alarms", "/"], ["51-alarms", "/alarms"], ["53-backups", "/backups"], ["54-status-alarms", "/status"]]) {
    if (folder) await shots(name, address);
  }

  // A restore that is not finished would stop the whole development system, so the answer is changed here.
  await page.route(/\/api\/v1\/backups$/, async (route) => {
    const response = await route.fetch();
    const body = await response.json();
    body.data[0].recovery_needed = true;
    await route.fulfill({ response, json: body });
  });
  for (const address of ["/", "/customers"]) {
    await go(address);
    await page.getByRole("alert").getByText("The platform stands still: a restore is not finished.").waitFor();
    await seen("Gone back in time: Database of the platform.");
  }
  await shoot(page, folder, "55-restore-not-finished");
  await page.unrouteAll();
  const support = await test.as("support");
  await answer(support.page, /\/service-alerts\?.*name=RecoveryNotFinished/, [{
    id: "00000000-0000-7000-8000-000000000001", name: "RecoveryNotFinished", severity: "urgent", summary: "x", action: "x", labels: {},
    started_at: new Date().toISOString(), end_unknown: false,
  }]);
  await support.page.goto(`${PORTAL}/customers`);
  await support.page.getByRole("alert").getByText("Tell an administrator now.").waitFor();
  await support.page.goto(`${PORTAL}/alarms`);
  await support.page.getByText("The mail server testfull is down").waitFor();
  const calls = [];
  support.page.on("request", (request) => request.url().includes("/backup") && request.url().includes("/api/") && calls.push(request.url()));
  await support.page.goto(`${PORTAL}/backups`);
  await settled(support.page);
  assert.equal(await support.page.getByText("What was done").count(), 0);
  assert.deepEqual(calls, []);
  await support.close();
  step("a restore that is not finished is said on every page; a support agent sees alarms and no backups");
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

const parts = { menus, support, abuse, tenants, refusals, keys, queue, servers, watching, rest, pictures };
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
