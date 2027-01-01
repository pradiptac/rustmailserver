// Shared mailboxes, lists, second names of a domain and mail to unknown names in the customer
// portal, with the accounts of scripts/demo-data.py and the running mail server:
//   node scripts/portal-tests/groups.mjs [folder for screenshots]
import { API, accounts, assert, fits, open, proof, settled, shoot, step, unique } from "./common.mjs";
import { sql } from "./servers.mjs";

const PORTAL = process.env.PORTAL ?? "http://bluewave.localhost:3002";
const folder = process.argv[2];
const DOMAIN = "northwind-demo.example";
const mark = unique();
const shared = `groups-help-${mark}`;
const list = `groups-team-${mark}`;
const second = `groups-${mark}.example`;

const { email, password } = accounts().customer;
let token = null;
async function call(method, path, body) {
  const send = (body) =>
    fetch(`${API}/api/v1${path}`, {
      method,
      headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
      body: body && JSON.stringify(body),
    });
  let response = await send(body);
  const confirm = response.status === 403 && (await proof("customer", { status: 403, ...(await response.clone().json()) }));
  if (confirm) response = await send({ ...body, confirm });
  assert(response.ok, `${method} ${path}: ${response.status} ${await response.clone().text()}`);
  return (await response.json().catch(() => ({}))).data;
}
async function until(what, check) {
  for (let i = 0; i < 60; i++) {
    const found = await check();
    if (found) return found;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  assert.fail(`in vain: ${what}`);
}
token = (await call("POST", "/auth/login", { email, password })).access_token;

const main = (await call("GET", `/domains?search=${DOMAIN}`)).find((row) => row.name === DOMAIN);
/** Also what a run that stopped in the middle left behind. */
async function clean() {
  const { catch_all: unknown } = await call("GET", `/domains/${main.id}`);
  if (unknown?.address.startsWith("groups-")) await call("DELETE", `/domains/${main.id}/catch-all`);
  for (const row of await call("GET", "/lists?search=groups-")) {
    if (row.status !== "deleting") await call("DELETE", `/lists/${row.id}`);
  }
  for (const box of await call("GET", "/mailboxes?search=groups-&limit=200")) {
    if (box.status !== "purging") await call("DELETE", `/mailboxes/${box.id}?permanent=true`);
  }
  for (const row of await call("GET", "/domains?search=groups-")) {
    if (row.main_domain) await call("DELETE", `/domains/${row.id}/main`);
    if (row.status !== "deleting") await call("DELETE", `/domains/${row.id}`);
  }
}
await clean();

const browser = await open(PORTAL);
const { page, close } = await browser.as("customer");
const dialog = page.getByRole("dialog");
const button = (name, inside = page) => inside.getByRole("button", { name, exact: true });
// The menus of domains have <option>s too.
const options = dialog.locator("[role=option]");
const go = async (path) => {
  await page.goto(PORTAL + path);
  await settled(page);
};
/** Looks for one person in the list of an open dialog and ticks it, with the keyboard only. */
async function choose(address) {
  const search = dialog.getByLabel("Search mailboxes");
  await search.fill(address);
  await options.filter({ hasText: address }).first().waitFor();
  await until(`only ${address}`, async () => (await options.count()) === 1);
  await search.press("ArrowDown");
  await page.keyboard.press("Space");
  assert.equal(await options.first().getAttribute("aria-selected"), "true");
}
const gone = () => dialog.waitFor({ state: "detached" });

try {
  // --- shared mailboxes ---
  await go("/shared-mailboxes");
  await button("Create shared mailbox").click();
  const name = dialog.getByLabel("Name before the @");
  await name.waitFor();
  await until("the focus is on the first field", () => name.evaluate((field) => field === document.activeElement));
  if (await dialog.getByLabel("Domain").count()) await dialog.getByLabel("Domain").selectOption({ label: DOMAIN });
  await options.first().waitFor();
  const shown = await options.evaluateAll((all) => all.map((one) => one.textContent));
  assert.deepEqual(shown, shown.toSorted((one, other) => one.localeCompare(other, "en", { numeric: true })), "members stand from A to Z");
  await dialog.getByLabel("Name before the @").fill(shared);
  if (await dialog.getByLabel("Domain").count()) await dialog.getByLabel("Domain").selectOption({ label: DOMAIN });
  await choose(`arjun@${DOMAIN}`);
  await choose(`priya@${DOMAIN}`);
  await dialog.getByText("2 of 20 chosen").waitFor();
  assert.equal(await dialog.getByLabel(/password/i).count(), 0, "a shared mailbox has no password");
  if (folder) await shoot(page, folder, "01-shared-create");
  await button("Create shared mailbox", dialog).click();
  await page.waitForURL(/\/shared-mailboxes\/[0-9a-f-]{36}/);
  await page.getByRole("heading", { name: `${shared}@${DOMAIN}`, level: 1 }).waitFor();
  const box = new URL(page.url()).pathname.split("/").pop();
  const members = page.getByRole("list", { name: "Members" }).getByRole("listitem");
  await until("two members", async () => (await members.count()) === 2);
  await page.getByText(`You can now open ${shared}@${DOMAIN} with your own sign-in`).waitFor();
  assert.equal(await button("Set new password").count(), 0);
  assert.equal(await page.getByText("App passwords").count(), 0);
  await fits(page);
  if (folder) await shoot(page, folder, "02-shared");
  step("a shared mailbox is created with two members, without a password");

  await until("the mail server has it", async () => !(await call("GET", `/mailboxes/${box}`)).pending);
  await go(`/shared-mailboxes/${box}`);
  await button("Choose members").click();
  await choose(`sales@${DOMAIN}`);
  await dialog.getByLabel("Search mailboxes").fill(`arjun@${DOMAIN}`);
  await until("only Arjun", async () => (await options.count()) === 1);
  await options.first().click();
  await dialog.getByText("can no longer open").waitFor();
  await button("Save members", dialog).click();
  await gone();
  assert.deepEqual(
    (await call("GET", `/mailboxes/${box}/members`)).members.map((row) => row.address),
    [`priya@${DOMAIN}`, `sales@${DOMAIN}`],
  );
  await page.getByLabel(`Members may write as ${shared}@${DOMAIN}`).uncheck();
  await button("Save").click();
  await until("writing is off", async () => (await call("GET", `/mailboxes/${box}`)).allowed.sending === false);
  step("members and writing are changed");

  await go(`/mailboxes?search=${shared}`);
  assert.equal(await page.getByRole("link", { name: `${shared}@${DOMAIN}` }).count(), 0, "it is not among the mailboxes of people");

  // --- lists ---
  await go("/lists");
  await button("Create list").click();
  await dialog.getByLabel("Name before the @").fill(list);
  if (await dialog.getByLabel("Domain").count()) await dialog.getByLabel("Domain").selectOption({ label: DOMAIN });
  await button("Create list", dialog).click();
  await dialog.getByText("Choose at least one").waitFor();
  await choose(`${shared}@${DOMAIN}`);
  await choose(`priya@${DOMAIN}`);
  if (folder) await shoot(page, folder, "03-list-create");
  await button("Create list", dialog).click();
  await page.waitForURL(/\/lists\/[0-9a-f-]{36}/);
  await page.getByRole("heading", { name: `${list}@${DOMAIN}`, level: 1 }).waitFor();
  const made = new URL(page.url()).pathname.split("/").pop();
  await until("two members", async () => (await members.count()) === 2);
  await fits(page);
  if (folder) await shoot(page, folder, "04-list");
  await button("Change members").click();
  await dialog.getByLabel(/^Everybody/).check();
  await button("Save members", dialog).click();
  await gone();
  assert.equal((await call("GET", `/lists/${made}`)).everyone, true);
  await button("Change addresses outside").click();
  await dialog.getByLabel("Addresses outside (optional)").fill(`${list}@${DOMAIN}`);
  await button("Save", dialog).click();
  await dialog.locator("[aria-invalid=true]").waitFor();
  await page.keyboard.press("Escape");
  await gone();
  await go(`/forwarding?search=${list}`);
  assert.equal(await page.getByText(`${list}@${DOMAIN}`).count(), 0, "a list is not among the forwarding addresses");
  step("a list is created and changed to everybody, and refuses itself as an address outside");

  // --- mail to unknown names ---
  await go(`/domains/${main.id}`);
  await button("Collect it in a mailbox").click();
  await dialog.getByRole("combobox", { name: "Mailbox", exact: true }).fill(shared);
  await until("only one mailbox", async () => (await options.count()) === 1);
  await options.first().click();
  if (folder) await shoot(page, folder, "05-unknown-names");
  await button("Collect it there", dialog).click();
  await gone();
  await page.getByText("It arrives in").waitFor();
  await go(`/shared-mailboxes/${box}`);
  await button("Delete").click();
  await dialog.getByText(`unknown names of ${DOMAIN}`).waitFor();
  await page.keyboard.press("Escape");
  await gone();
  await go(`/domains/${main.id}`);
  await button("Refuse it").click();
  await button("Refuse it", dialog).click();
  await gone();
  assert.equal((await call("GET", `/domains/${main.id}`)).catch_all, null);
  step("mail to unknown names is collected and refused again");

  // --- second names ---
  const { id } = await call("POST", "/domains", { customer: main.customer, name: second });
  // Its owner cannot be proven here: nobody has this name.
  sql(`UPDATE mail.domains SET status = 'verified', verified_at = now(), next_run_at = now(), leased_until = NULL,
       mail_node_id = (SELECT mail_node_id FROM mail.domains WHERE id = '${main.id}') WHERE id = '${id}'`);
  await until("the domain is active", async () => (await call("GET", `/domains/${id}`)).status === "active");
  await go(`/domains/${id}`);
  await button("Make it a second name").click();
  await dialog.getByLabel("Main domain").selectOption({ label: DOMAIN });
  await button("Make it a second name", dialog).click();
  await gone();
  await page.getByText(`is now a second name of ${DOMAIN}`).waitFor();
  await fits(page);
  if (folder) await shoot(page, folder, "06-second-name");
  await go("/mailboxes");
  await button("Create mailbox").click();
  await dialog.getByLabel("Name before the @").waitFor();
  assert(!(await dialog.locator("option").allTextContents()).includes(second), "no new addresses in a second name");
  await page.keyboard.press("Escape");
  await gone();
  await go(`/domains/${id}`);
  await button("End").click();
  await button("End second name", dialog).click();
  await gone();
  assert.equal((await call("GET", `/domains/${id}`)).main_domain, null);
  step("a domain becomes a second name and is one of its own again");

  // --- end ---
  await go(`/lists/${made}`);
  await button("Delete").click();
  await button("Delete list", dialog).click();
  await page.waitForURL(/\/lists$/);
  step("the list is deleted");
} finally {
  await clean();
}
await close();
await browser.finish();
