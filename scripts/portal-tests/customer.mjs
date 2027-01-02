// The customer portal in a real browser, with the accounts of scripts/demo-data.py:
//   node scripts/portal-tests/customer.mjs [folder for screenshots]
// SHARED: address of the portal without a brand, BRANDED: with one.
import { get } from "node:http";
import { API, accounts, assert, enterEmailCode, fits, latestEmail, NOTICES, open, proof, settled, shoot, step, totp, unique, walkMenu } from "./common.mjs";
import { manyServers } from "./servers.mjs";
import { block, signs } from "./signs.mjs";

const SHARED = process.env.SHARED ?? "http://localhost:3002";
const BRANDED = process.env.BRANDED ?? "http://bluewave.localhost:3002";
const MAIL = process.env.MAIL ?? "http://127.0.0.1:18080";
const folder = process.argv[2];
const DOMAIN = "northwind-demo.example";
const name = `portal-${unique()}`;
const address = `${name}@${DOMAIN}`;

/** For what this portal cannot do itself. */
async function call(token, method, path, body) {
  const response = await fetch(`${API}/api/v1${path}`, {
    method,
    headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
    body: body && JSON.stringify(body),
  });
  const confirm = response.status === 403 && !body?.confirm
    && (await proof("customer", { status: 403, ...(await response.clone().json()) }));
  if (confirm) return call(token, method, path, { ...body, confirm });
  assert(response.ok, `${method} ${path}: ${response.status} ${await response.clone().text()}`);
  return (await response.json().catch(() => ({}))).data;
}
async function signedIn(account) {
  const { email, password } = accounts()[account];
  return (await call(null, "POST", "/auth/login", { email, password })).access_token;
}
/** Asks the portal under another name, which need not exist in DNS. */
const asked = (host, path) =>
  new Promise((resolve, reject) => {
    const { port } = new URL(SHARED);
    get({ host: "127.0.0.1", port, path, headers: { host: `${host}:${port}` } }, (answer) => {
      answer.resume();
      resolve({ status: answer.statusCode, location: answer.headers.location });
    }).on("error", reject);
  });
/** Whether the mail server lets somebody in with this password. */
const opens = async (login, password) =>
  (await fetch(`${MAIL}/jmap/session`, {
    headers: { authorization: `Basic ${Buffer.from(`${login}:${password}`).toString("base64")}` },
  })).ok;
async function until(what, check) {
  for (let i = 0; i < 60; i++) {
    if (await check()) return;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  assert.fail(`in vain: ${what}`);
}

// What a run that stopped in the middle left behind: the plan has room for few.
const admin = await signedIn("customer");
async function clean() {
  for (const box of await call(admin, "GET", "/mailboxes?search=portal-&limit=200")) {
    if (box.status !== "purging") await call(admin, "DELETE", `/mailboxes/${box.id}?permanent=true`);
  }
  for (const row of await call(admin, "GET", "/forwarders?search=portal-")) await call(admin, "DELETE", `/forwarders/${row.id}`);
  for (const row of await call(admin, "GET", "/domains?search=portal-")) await call(admin, "DELETE", `/domains/${row.id}`);
}
await clean();

const browser = await open(BRANDED);
const { page, close } = await browser.as("customer");
const button = (text, inside = page) => inside.getByRole("button", { name: text, exact: true });
const dialog = page.getByRole("dialog");
const go = async (path) => {
  await page.goto(BRANDED + path);
  await settled(page);
};

/** Reads the password from the dialog that shows it once, and closes it. */
async function savePassword() {
  const text = await dialog.locator("code").nth(1).innerText();
  assert.match(text, /^[a-z0-9]{5}(-[a-z0-9]{5}){3}$/);
  await page.keyboard.press("Escape");
  assert(await dialog.isVisible(), "a password that was not saved must not be closed by accident");
  await dialog.getByRole("checkbox").check();
  await button("Done", dialog).click();
  await dialog.waitFor({ state: "hidden" });
  return text;
}

// --- menus ---
const menu = await walkMenu(page, BRANDED);
for (const wanted of ["Mailboxes", "Aliases", "Forwarding", "Shared mailboxes", "Lists", "Mail rules", "Bring old mail", "Create many mailboxes", "Find an email", "Sign-ins", "Nearly full", "Unused mailboxes", "Domains", "Subscription", "Usage", "Company", "Staff", "API keys", "Sign-in rules", "Audit log", "Support"]) {
  assert(menu.includes(wanted), `${wanted} is missing in the menu`);
}
assert(!menu.includes("Invoices"), "a customer of a reseller has no invoices here");
const webmail = await page.locator("aside a", { hasText: "Open webmail" }).getAttribute("href");
assert.match(webmail, /bluewave-mail\./, "the webmail has to be that of the brand");
step("every page opens for an administrator whose seller is a reseller");

// --- brand ---
for (const path of ["/", "/mailboxes", "/subscription", "/support", "/account", "/account/security"]) {
  await go(path);
  assert.match(await page.title(), /BlueWave Mail/);
  const seen = `${await page.title()} ${await page.locator("body").innerText()}`;
  assert.doesNotMatch(seen, /reseller\s?mail/i, `${path} names the platform`);
}
const colour = () => page.evaluate(() => {
  const probe = document.body.appendChild(document.createElement("button"));
  probe.className = "bg-primary text-primary-foreground";
  const { backgroundColor, color } = getComputedStyle(probe);
  probe.remove();
  return `${backgroundColor} on ${color}`;
});
const light = await colour();
await page.emulateMedia({ colorScheme: "dark" });
await page.waitForTimeout(400);
const dark = await colour();
await page.emulateMedia({ colorScheme: "light" });
assert.notEqual(light, dark, "the brand has a colour of its own for the dark look");
{
  const context = await browser.browser.newContext();
  const guest = browser.watch(await context.newPage());
  await guest.goto(`${BRANDED}/sign-in`);
  await guest.getByRole("heading", { name: "Sign in" }).waitFor();
  assert.doesNotMatch(`${await guest.title()} ${await guest.locator("body").innerText()}`, /reseller\s?mail/i);
  if (folder) await shoot(guest, folder, "01-sign-in-brand");
  await context.close();
}
const unknown = await asked("nobody-has-this.localhost", "/sign-in");
assert.equal(unknown.status, 404, "an address without a portal");
{
  // An earlier address leads to the present one.
  const token = await signedIn("reseller");
  const { tenant } = await call(token, "GET", "/me");
  const before = await call(token, "GET", `/brands/${tenant.id}`);
  const look = { name: before.own?.name ?? "Coastal Mail", color: before.own?.color ?? "#0f766e" };
  for (const subdomain of ["coastal-before", "coastal"]) {
    await call(token, "PUT", `/brands/${tenant.id}`, { ...look, subdomain });
  }
  const old = await asked("coastal-before.localhost", "/domains?status=active");
  assert.equal(old.status, 307);
  assert.equal(old.location, SHARED.replace("localhost", "coastal.localhost") + "/domains?status=active");
}
step("the brand is everywhere, an old address redirects, an unknown one has no portal");

// --- mail rules --- with the real mail server; the states of the page are in mail-rules.mjs
{
  await go("/mail-rules");
  const applied = () => page.getByText("The mail server is taking it over").waitFor({ state: "detached", timeout: 60_000 });
  const save = async () => {
    await button("Save the mail rules").click();
    await page.locator(NOTICES).getByText("The mail rules were saved.").waitFor();
    await applied();
    assert.equal(await page.getByText("Saved, but not in force yet.").count(), 0, "the mail servers have the rules");
  };
  const footer = page.getByLabel("Add a footer");
  await footer.check();
  await page.getByLabel("Text", { exact: true }).fill(`Footer of ${name}`);
  await save();
  await go("/mail-rules");
  assert.equal(await page.getByLabel("Text", { exact: true }).inputValue(), `Footer of ${name}`);
  await footer.uncheck();
  await save();
  const sender = `${name}.sender.example`;
  await button("Add a sender").click();
  await dialog.getByLabel("Address or domain").fill(sender);
  await button("Add the sender", dialog).click();
  await dialog.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: `Remove @${sender}` }).click();
  await button("Remove the sender", dialog).click();
  await page.getByText(sender).first().waitFor({ state: "detached" });
  await applied();
}
step("a footer and a blocked sender are set and taken away again, and reach the mail server");

// --- domains ---
await go("/domains");
await button("Add domain").click();
await dialog.getByLabel("Domain", { exact: true }).fill(`https://www.${name}.example/shop`);
await button("Add domain", dialog).click();
await page.waitForURL(/\/domains\/[0-9a-f-]{36}$/);
await page.getByRole("heading", { name: `${name}.example`, level: 1 }).waitFor();
await page.getByText("Step 1: Prove that the domain is yours").waitFor();
assert.match(await page.locator("code").nth(1).innerText(), /=\S{20,}$/, "the value of the proof");
await fits(page);
// The first look at the records began by itself. Its answer would end the next one on the screen.
await page.getByRole("status").getByText(/last check|answer/).waitFor({ timeout: 60_000 });
await Promise.all([page.getByText("Looking up the records…").waitFor(), button("Check again").click()]);
await button("Set them at Cloudflare").click();
const token = dialog.getByLabel("API token");
assert.equal(await token.getAttribute("type"), "password");
await page.keyboard.press("Escape");
await dialog.waitFor({ state: "hidden" });
assert.equal(await page.evaluate(() => document.activeElement.innerText.trim().slice(0, 80)), "Set them at Cloudflare", "the focus returns");
await button("Delete").click();
await button("Delete domain", dialog).click();
await page.waitForURL(/\/domains$/);
await settled(page);
assert.equal(await page.getByText(`${name}.example`, { exact: true }).count(), 0);
step("a domain is added, shows its proof, is checked and deleted");

// --- one mailbox ---
await go("/mailboxes");
await button("Create mailbox").click();
await dialog.getByLabel("Name before the @").fill(name);
await dialog.getByLabel("Name", { exact: true }).fill("Portal Test");
await dialog.getByLabel("Size in GB").fill("0.5");
// Invitations are in users.mjs.
await dialog.getByRole("radio", { name: /^Set a password for the person/ }).check();
await button("Create mailbox", dialog).click();
await page.getByRole("heading", { name: "Password of the mailbox" }).waitFor();
let password = await savePassword();
await until("sign-in with the shown password", () => opens(address, password));
await page.getByRole("link", { name: address }).click();
await page.getByRole("heading", { name: address, level: 1 }).waitFor();
await page.getByText("of 512 MB").first().or(page.getByText("Size 512 MB")).first().waitFor();
step("a mailbox is created, and the password that was shown opens it");

const sending = page.getByLabel("Sending mail");
await sending.uncheck();
await page.locator("form", { has: sending }).getByRole("button", { name: "Save" }).click();
await page.getByText("Receives only").waitFor();
await page.reload();
await settled(page);
assert.equal(await sending.isChecked(), false);
assert.equal(await page.getByLabel("Mail programs with IMAP").isChecked(), true, "the others stay");
await page.getByLabel("New alias").fill(`${name}-alias`);
await button("Add alias").click();
await button(`Remove ${name}-alias@${DOMAIN}`).click();
await button("Remove alias", dialog).click();
await page.getByText("There is no alias yet.").waitFor();
step("allowed uses and aliases are changed");

await button("Set new password").click();
await dialog.getByLabel("Type one").check();
const own = `four-${unique()}-unrelated-words`;
await dialog.getByLabel("New password", { exact: true }).fill(own);
await button("Set new password", dialog).click();
await dialog.waitFor({ state: "hidden" });
await until("sign-in with the new password", () => opens(address, own));
assert.equal(await opens(address, password), false, "the old password has to end");
password = own;
// The owner makes one on the page "Security of my mailbox".
let cookie = "";
const ownPage = async (path, body) => {
  const reply = await fetch(`${API}/api/v1/mailbox-security${path}`, {
    method: "POST",
    headers: { "content-type": "application/json", cookie },
    body: JSON.stringify(body),
  });
  const text = await reply.text();
  assert(reply.ok, `${path}: ${reply.status} ${text}`);
  cookie = reply.headers.get("set-cookie")?.split(";")[0] ?? cookie;
  return JSON.parse(text).data;
};
await ownPage("/open", { address, password });
const { password: app } = await ownPage("/app-passwords", { description: "Portal phone", days: null, password });
assert(await opens(address, app));
// The API asks the mail server once a minute at most.
for (let i = 0; i < 10 && !(await page.getByText("Portal phone").isVisible()); i++) {
  await page.waitForTimeout(10_000);
  await page.reload();
  await settled(page);
}
await page.getByText("Portal phone").waitFor();
await button("Revoke all").click();
await button("Revoke all", dialog).click();
await until("a revoked app password is refused", async () => !(await opens(address, app)));
await page.getByText("Portal phone").waitFor({ state: "hidden", timeout: 60_000 });
assert(await opens(address, password), "the password of the mailbox stays");
step("app passwords of the owner are listed and revoked");

await button("Suspend").click();
await button("Suspend mailbox", dialog).click();
await page.getByText("This mailbox is suspended").waitFor();
await until("a suspended mailbox is closed", async () => !(await opens(address, password)));
await button("Restore").click();
await button("Restore mailbox", dialog).click();
await page.getByText("This mailbox is suspended").waitFor({ state: "hidden" });
await until("a restored mailbox opens again", () => opens(address, password));
step("password, suspension and restoring reach the mail server");

await button("Delete").click();
await button("Delete mailbox", dialog).click();
await page.getByText("This mailbox is deleted").waitFor();
await button("Restore").click();
await button("Restore mailbox", dialog).click();
await button("Set new password").waitFor();
await button("Delete").click();
await dialog.getByLabel(/^Destroy now/).check();
await dialog.getByLabel(/to confirm$/).fill("another@example.com");
await button("Destroy mailbox and mail", dialog).click();
await dialog.getByText("This is not the address of the mailbox.").waitFor();
await dialog.getByLabel(/to confirm$/).fill(address);
await button("Destroy mailbox and mail", dialog).click();
await page.getByText("This mailbox is being destroyed").or(page.getByText("There is nothing at this address")).first().waitFor();
await until("a destroyed mailbox is gone", async () => !(await opens(address, password)));
step("a mailbox is deleted, taken back, and destroyed only with its address typed");

// --- forwarding ---
await go("/forwarding");
await button("Create forwarding").click();
await dialog.getByLabel("Name before the @").fill(`${name}-all`);
await dialog.getByLabel("Send mail on to").fill("not an address");
await button("Create forwarding", dialog).click();
await dialog.locator(".text-destructive").first().waitFor();
await dialog.getByLabel("Send mail on to").fill(`priya@${DOMAIN}\noutside@example.com`);
await button("Create forwarding", dialog).click();
await dialog.waitFor({ state: "hidden" });
await button(`Change ${name}-all@${DOMAIN}`).click();
await dialog.getByLabel("Send mail on to").fill(`sales@${DOMAIN}`);
await button("Save", dialog).click();
const row = page.getByRole("row", { name: new RegExp(`${name}-all`) });
await row.getByText(`sales@${DOMAIN}`).waitFor();
await row.getByText("Active", { exact: true }).waitFor();
await button(`Delete ${name}-all@${DOMAIN}`).click();
await button("Delete forwarding", dialog).click();
await row.waitFor({ state: "detached" });
step("a forwarding address is created, changed and deleted");

// --- import ---
await go("/mailboxes/import");
const upload = async (content) => {
  await page.getByLabel("CSV file").setInputFiles({ name: "boxes.csv", mimeType: "text/csv", buffer: Buffer.from(content) });
  await button("Create mailboxes").click();
};
await upload(`address,quota_mb\n${name}-1@${DOMAIN},many\n`);
const wrong = page.getByRole("region", { name: "Errors in the file" });
await wrong.getByText("quota_mb").waitFor();
assert.match(await wrong.locator("tbody").innerText(), /^2\s+quota_mb\s+\S/);
await upload(`address,name\n${name}-1@${DOMAIN},Müller\n${name}-2@${DOMAIN},\n`);
await page.getByRole("heading", { name: "Passwords we made" }).waitFor();
const cells = await dialog.locator("tbody tr").first().locator("td").allInnerTexts();
if (folder) await shoot(page, folder, "15-import-passwords");
await dialog.getByRole("checkbox").check();
await button("Done", dialog).click();
await page.getByText("All mailboxes are ready").waitFor();
assert(await opens(cells[0], cells[1]), "the password from the import");
await page.getByRole("link", { name: "Show these mailboxes" }).click();
await page.getByRole("link", { name: `${name}-1@${DOMAIN}` }).waitFor();
assert.equal(await page.locator("tbody tr").count(), 2, "only those of the import");
step("a file with an error names the cell, a right one creates mailboxes");

// --- staff ---
await clean();
const person = `${name}@staff.test`;
await go("/staff");
await button("Invite someone").click();
await dialog.getByLabel("Name").fill("Portal Staff");
await dialog.getByLabel("Email").fill(person);
await dialog.getByLabel("Role").selectOption("CUSTOMER_STAFF");
await button("Send invitation", dialog).click();
await page.getByRole("heading", { name: "Portal Staff", level: 1 }).waitFor();
const their = new URL(page.url()).pathname.split("/").pop();
const allow = async (label, wanted) => {
  await page.getByLabel(label).setChecked(wanted);
  await button("Save permissions").click();
  await page.getByText("The permissions were changed.").first().waitFor();
};
await allow("See mailboxes, lists, aliases and forwarding", true);

const context = await browser.browser.newContext({ viewport: { width: 1280, height: 844 } });
const staff = browser.watch(await context.newPage());
const invitation = (await latestEmail(person)).match(/http\S+#token=\S+/)[0];
assert(invitation.startsWith(BRANDED), "the invitation leads to the portal of the brand");
await staff.goto(invitation);
const secret = `four-${unique()}-unrelated-words`;
await staff.getByLabel("New password").fill(secret);
await staff.getByLabel("Repeat the password").fill(secret);
await staff.locator("form button[type=submit]").click();
await staff.getByRole("link", { name: "Sign in" }).click();
await staff.getByLabel("Email").fill(person);
await staff.getByLabel("Password").fill(secret);
await button("Sign in", staff).click();
await enterEmailCode(staff, person);
const key = await staff.locator("details code").textContent();
await staff.getByLabel("Code from the app").fill(totp(key));
await button("Turn on", staff).click();
await staff.getByRole("checkbox").check();
await button("Continue", staff).click();
await settled(staff);
// Not "Unused mailboxes": it says when people signed in, which needs the right to the mail log.
assert.deepEqual(await walkMenu(staff, BRANDED), [
  "Dashboard", "Mailboxes", "Shared mailboxes", "Aliases", "Lists", "Forwarding", "Bring old mail",
  "Nearly full", "Usage", "Sign-in rules", "Support",
]);
await staff.goto(`${BRANDED}/mailboxes`);
await settled(staff);
assert.equal(await button("Create mailbox", staff).count(), 0, "who only sees mailboxes cannot create one");
await staff.getByRole("link", { name: `priya@${DOMAIN}` }).click();
await staff.getByRole("heading", { name: `priya@${DOMAIN}`, level: 1 }).waitFor();
await settled(staff);
assert.equal(await button("Set new password", staff).count(), 0);

await page.reload();
await settled(page);
await allow("Create, change and delete mailboxes, lists, aliases and forwarding, set passwords", true);
await staff.goto(`${BRANDED}/mailboxes`);
await settled(staff);
await button("Create mailbox", staff).click();
await staff.getByRole("dialog").getByLabel("Email address", { exact: true }).waitFor();
await context.close();
await button("Block").click();
await button("Block user", dialog).click();
await page.getByText("Portal Staff is blocked.").waitFor();
step("staff are invited, see and do what they may, and are blocked");

// --- a mailbox that was stopped from sending ---
{
  const token = await signedIn("customer");
  const ask = (method, path, body) => call(token, method, path, body);
  const world = await signs(ask);
  try {
    block(world.mailbox.id);
    await go("/mailboxes?search=signs-");
    await page.getByRole("row", { name: new RegExp(world.mailbox.address) }).getByText("Sending blocked").waitFor();
    await page.getByRole("link", { name: world.mailbox.address }).click();
    const blocked = page.getByRole("group", { name: "Sending is blocked" });
    await blocked.getByText("Set a new password that is used nowhere else").waitFor();
    assert.equal(await blocked.getByRole("link", { name: "your provider" }).getAttribute("href"), "/support");
    assert.equal(await button("Block sending").count() + (await button("Allow sending").count()), 0);
    assert.doesNotMatch(await page.locator("#content").innerText(), /refused within|abuse/i, "customers do not see the signs");
    await fits(page);
    if (folder) await shoot(page, folder, "80-mailbox-blocked");
    await ask("POST", `/mailboxes/${world.mailbox.id}/password`, { password: `Aa1-${unique()}-${unique()}` });
    await go(`/mailboxes/${world.mailbox.id}`);
    await blocked.getByText("Done:").waitFor();
    assert.equal(await page.locator("aside").getByText("Abuse").count(), 0);
  } finally {
    await world.end();
  }
  step("a mailbox that cannot send: what happened, what to do, and how much it sent");
}

const clerk = await browser.as("clerk");
assert.deepEqual(await walkMenu(clerk.page, BRANDED), ["Dashboard", "Support"]);
assert(await clerk.page.getByRole("button", { name: /^Search pages/ }).isVisible(), "the search has only pages for them");
await clerk.close();
step("staff without permissions see the dashboard and support");

// --- a domain without a place on a mail server, and one that is just being moved ---
{
  const world = manyServers();
  try {
    await go("/domains?search=waiting.servers");
    await page.locator("tbody > tr", { hasText: "waiting.servers.test" }).getByText("Being prepared").waitFor();
    await go(`/domains/${world.domains.waiting}`);
    await page.getByText(/we are preparing the domain/).first().waitFor();
    assert.equal(await page.getByText("Step 1:").count(), 0, "the ownership is proven already");
    // Nothing about which servers there are.
    const calm = async (words = /mail server|node01|testeast|no_server/i) => {
      assert.doesNotMatch(await page.locator("#content").innerText(), words, "a customer reads about our servers");
      await fits(page);
    };
    await calm();
    if (folder) await shoot(page, folder, "20-domain-being-prepared");
    await go(`/domains/${world.domains.closed}`);
    await page.getByText(/This domain is being moved to another server/).waitFor();
    assert(await button("Delete").isDisabled());
    await calm();
    if (folder) await shoot(page, folder, "21-domain-being-moved");
    await go("/mailboxes?search=priya@closed.servers");
    await page.getByRole("link", { name: "priya@closed.servers.test" }).click();
    await page.getByText(/The domain of this mailbox is being moved/).waitFor();
    for (const name of ["Edit", "Set new password", "Delete"]) assert(await button(name).isDisabled(), name);
    assert(await button("Suspend").isEnabled());
    await calm(/node01|testeast/i);
    await go("/forwarding?search=team@closed.servers");
    await page.getByText("Its domain is being moved.").waitFor();
    assert.equal(await page.getByRole("button", { name: /^(Change|Delete) team@closed/ }).count(), 0);
  } finally {
    world.end();
  }
}
step("a domain that waits for a place is being prepared, and one that is being moved cannot be changed");
await close();

// --- a customer of the platform ---
{
  const context = await browser.browser.newContext();
  const guest = browser.watch(await context.newPage());
  const { email, password: secret } = accounts().direct;
  await guest.goto(`${BRANDED}/sign-in`);
  await guest.getByLabel("Email").fill(email);
  await guest.getByLabel("Password").fill(secret);
  await guest.getByRole("button", { name: "Sign in", exact: true }).click();
  await guest.getByRole("heading", { name: "Your account is in another portal" }).waitFor();
  await context.close();
}
await browser.finish();

const shared = await open(SHARED);
const lotus = await shared.as("direct");
const entries = await walkMenu(lotus.page, SHARED);
assert(entries.includes("Invoices"), "who buys from the platform has invoices");
await lotus.close();
await shared.finish();
step("every page opens for a customer of the platform");
