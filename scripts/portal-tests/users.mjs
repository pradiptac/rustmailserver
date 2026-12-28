// Everyday work with users in a real browser: invitations, a forgotten password, a private
// address, several mailboxes at once, automatic reply, new name, address used again, hand-over.
//   node scripts/portal-tests/users.mjs [folder for pictures]
// Against the running development system with the accounts of scripts/demo-data.py, or
//   MOCK=yes  against a made-up API and portals of its own (users/mock.mjs), after `pnpm build`.
//             It also shows states that are hard to reach, and looks at every screen with axe.
//   ONLY=invite,forgot,recovery,bulk,reply,names,handover,file,help,others   runs some parts
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import path from "node:path";

const root = path.join(import.meta.dirname, "../..");
const folder = process.argv[2];
const MOCK = process.env.MOCK === "yes";
const PORT = Number(process.env.PORTS ?? 3310);
const ends = [];
const portals = MOCK
  ? { customer: `http://bluewave.localhost:${PORT}`, reseller: `http://localhost:${PORT + 1}`, platform: `http://localhost:${PORT + 2}` }
  : {
      customer: process.env.PORTAL ?? "http://bluewave.localhost:3002",
      reseller: process.env.RESELLER ?? "http://localhost:3001",
      platform: process.env.ADMIN ?? "http://localhost:3000",
    };
const lies = [];
if (MOCK) await pretend();
// Reads where everything is when it is loaded.
const { API, accounts, assert, fits, latestEmail, open, settled, step, unique, WINDOW } = await import("./common.mjs");
const { sql } = await import("./signs.mjs");

/** The made-up API, and the three portals in front of it. */
async function pretend() {
  const { ACCOUNTS, mockApi } = await import("./users/mock.mjs");
  const api = await mockApi(PORT + 9, portals, lies);
  const place = mkdtempSync(path.join(tmpdir(), "users-"));
  writeFileSync(path.join(place, "accounts.json"), JSON.stringify(ACCOUNTS));
  Object.assign(process.env, { API: `http://127.0.0.1:${PORT + 9}`, MAILPIT: `http://127.0.0.1:${PORT + 9}`, DEMO_ACCOUNTS: path.join(place, "accounts.json"), TMPDIR: place });
  ends.push(() => api.close(), () => rmSync(place, { recursive: true, force: true }));
  for (const [index, name] of ["customer", "reseller", "admin"].entries()) {
    const here = path.join(root, `frontend/${name}-portal`);
    const next = createRequire(path.join(here, "package.json")).resolve("next/dist/bin/next");
    const portal = spawn(process.execPath, [next, "start", "-p", String(PORT + index), "-H", "127.0.0.1"], { cwd: here, env: { ...process.env, API_BASE_URL: process.env.API }, stdio: "ignore" });
    ends.push(() => portal.kill());
  }
  for (const address of [0, 1, 2].map((index) => `http://127.0.0.1:${PORT + index}/healthz`)) {
    for (let i = 0; !(await fetch(address).then(({ ok }) => ok, () => false)); i++) {
      if (i > 100) throw new Error(`${address} does not start. Was "pnpm build" run?`);
      await new Promise((resolve) => setTimeout(resolve, 200));
    }
  }
}
const end = () => ends.splice(0).forEach((one) => one());
process.on("exit", end);

const wantedParts = process.env.ONLY?.split(",");
const wanted = (name) => !wantedParts || wantedParts.includes(name);
const DOMAIN = "northwind-demo.example";
const mark = unique();
const named = (what) => `users-${what}-${mark}`;
const at = (local) => `${local}@${DOMAIN}`;
/** Waits until others can have the address of a deleted mailbox, as if it had rested its 15 minutes. */
const freed = (id) => until("the address is free", async () => {
  if (!MOCK) {
    const { sql } = await import("./servers.mjs");
    sql(`UPDATE mail.mailboxes SET rested = mail.name_rest(), next_run_at = now()
      WHERE id = '${id}' AND refused_since IS NOT NULL AND address_free_at IS NULL AND rested < mail.name_rest()`);
  }
  return (await call("GET", `/mailboxes/${id}`)).address_released;
});
const outside = (what) => `${what}-${mark}@home.example`;
const PASSWORD = `a long password of ${mark}`;

let token = null;
async function call(method, where, body) {
  const response = await fetch(`${API}/api/v1${where}`, {
    method,
    headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
    body: body && JSON.stringify(body),
  });
  assert(response.ok, `${method} ${where}: ${response.status} ${await response.clone().text()}`);
  return (await response.json().catch(() => ({}))).data;
}
async function until(what, check) {
  for (let i = 0; i < 80; i++) {
    const found = await check();
    if (found) return found;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  assert.fail(`in vain: ${what}`);
}
token = (await call("POST", "/auth/login", accounts().customer)).access_token;
/** Also what a run that stopped in the middle left behind. Destroyed mailboxes count in the plan for about 15 minutes more. */
async function clean() {
  for (const box of await call("GET", "/mailboxes?search=users-&limit=200")) {
    if (box.status !== "purging") await call("DELETE", `/mailboxes/${box.id}?permanent=true`);
  }
}
await clean();
const boxOf = async (address) => (await call("GET", `/mailboxes?search=${address.split("@")[0]}`)).find((box) => box.address === address);
const ready = (address) => until(`${address} is ready`, async () => { const box = await boxOf(address); return box?.status === "active" && !box.pending && box; });
/** A mailbox that works, made without the screens. */
async function make(what, more = {}) {
  const address = at(named(what));
  await call("POST", "/mailboxes", { address, password: PASSWORD, ...more });
  return ready(address);
}
const linkIn = (text) => text.match(/https?:\/\/\S+#token=[\w-]+/)[0];

/** The link in the next email of the platform to a mailbox. In development all emails of the platform go to Mailpit. */
const linksBefore = new Set();
async function linkInside(address) {
  const link = await until(`an email with a new link for ${address}`, async () => {
    // The newest one can be a word about a change, without a link.
    const text = await latestEmail(address);
    const found = text.includes("#token=") && linkIn(text);
    return found && !linksBefore.has(found) && found;
  });
  linksBefore.add(link);
  return link;
}

const customer = await open(portals.customer);
const { page, close } = await customer.as("customer");
const dialog = page.getByRole("dialog");
const button = (name, inside = page) => inside.getByRole("button", { name, exact: true });
const gone = () => dialog.waitFor({ state: "detached" });
const go = async (where, on = page, portal = portals.customer) => {
  await on.goto(portal + where);
  await settled(on);
};
/** Shows only what this test has made, so that other rows are not in the way. */
const listed = (search, more = "") => go(`/mailboxes?search=${search}${more}`);
const row = (address, on = page) => on.locator("#content tr", { hasText: address });
const notice = (text, on = page) => on.locator("[data-slot=notices]").getByText(text).waitFor();
/** Somebody without a sign-in, in a browser of their own. */
const guests = new Set();
async function visitor() {
  const context = await customer.browser.newContext({ viewport: { width: 1280, height: 900 }, reducedMotion: "reduce" });
  const guest = customer.watch(await context.newPage());
  guests.add(guest);
  return { guest, leave: () => (guests.delete(guest), context.close()) };
}

// --- looks ---
const axe = MOCK && readFileSync(createRequire(path.join(root, "frontend/package.json")).resolve("axe-core/axe.min.js"), "utf8");
const TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22a", "wcag22aa"];
const found = new Map();
let checks = 0;
/** Pictures at three widths in both themes, and axe with the made-up API. */
async function look(name, on = page) {
  if (!folder && !axe) return;
  const before = on.viewportSize();
  for (const [scheme, width] of [["light", 1440], ["dark", 1440], ["light", 768], ["dark", 768], ["light", 390], ["dark", 390]]) {
    await on.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
    await on.setViewportSize({ width, height: 900 });
    // Colours fade to the new theme.
    await on.waitForTimeout(350);
    const over = await on.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert.equal(over, 0, `${name} scrolls sideways at ${width} px`);
    if (axe) {
      if (!(await on.evaluate(() => "axe" in window))) await on.evaluate(axe);
      const inside = (await on.locator(WINDOW).count()) ? { include: [[WINDOW]] } : null;
      const { violations } = await on.evaluate(([context, tags]) =>
        window.axe.run(context ?? document, { runOnly: { type: "tag", values: tags }, rules: { "target-size": { enabled: true } }, resultTypes: ["violations"] }), [inside, TAGS]);
      checks += 1;
      for (const { id, help, nodes } of violations) for (const { html, failureSummary } of nodes) {
        found.set(`${id} ${html.slice(0, 160)}`, `${name} (${scheme}, ${width}): ${help}\n  ${html.slice(0, 300)}\n  ${failureSummary}`);
      }
    }
    if (folder) {
      mkdirSync(folder, { recursive: true });
      await on.screenshot({ path: path.join(folder, `${name}-${width}-${scheme}.png`), fullPage: !(await on.locator(WINDOW).count()) });
    }
  }
  await on.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
  await on.setViewportSize(before);
}
const failed = [];
async function part(name, run) {
  if (!wanted(name)) return;
  try {
    await run();
  } catch (error) {
    failed.push(name);
    console.error(`FAIL  ${name}: ${error.stack}`);
    if (folder) {
      await page.screenshot({ path: path.join(folder, `failed-${name}.png`) }).catch(() => undefined);
      for (const guest of guests) await guest.screenshot({ path: path.join(folder, `failed-${name}-guest.png`) }).catch(() => undefined);
    }
    guests.clear();
  }
}

/** An error is about what was typed. It must not stay below something else. */
async function forgives(field, value, other = field) {
  assert.equal(await field.getAttribute("aria-invalid"), "true", "the field is marked before it is changed");
  await other.fill(value);
  await field.page().waitForTimeout(100);
  assert.equal(await other.inputValue(), value, "what was typed first after the error stays");
  assert.equal(await field.getAttribute("aria-invalid"), null, `the error stays after "${value}" was typed`);
}

/** Fills the page behind a link of an invitation or a code. */
async function choosePassword(guest, password = PASSWORD) {
  await guest.getByLabel("New password").fill(password);
  await guest.getByLabel("Repeat the password").fill(password);
  await button("Set password", guest).click();
  await guest.getByRole("heading", { name: "Your password is set" }).waitFor();
}

await part("invite", async () => {
  const address = at(named("invite"));
  const home = outside("invite");
  await listed(named("invite"));
  await button("Create mailbox").click();
  await dialog.getByLabel("Name before the @").fill(named("invite"));
  if (await dialog.getByLabel("Domain").count()) await dialog.getByLabel("Domain").selectOption({ label: DOMAIN });
  // The invitation is the first choice.
  assert(await dialog.getByRole("radio", { name: /^Send an invitation by email/ }).isChecked());
  await look("create");
  await dialog.getByLabel("Another email address of the person").fill(address);
  await button("Create mailbox", dialog).click();
  const wrong = dialog.getByLabel("Another email address of the person");
  await until("the wrong address is marked", async () => (await wrong.getAttribute("aria-invalid")) === "true");
  assert(await wrong.evaluate((field) => field === document.activeElement), "the wrong field has the focus");
  await forgives(wrong, home);
  await button("Create mailbox", dialog).click();
  await gone();
  await notice(`The invitation is on its way to ${home}.`);
  await row(address).getByText("Waiting for the owner").waitFor({ timeout: 40_000 });
  step("a mailbox is made with an invitation, and waits for its owner");

  const way = linkIn(await latestEmail(home));
  const secret = way.split("token=")[1];
  const { guest, leave } = await visitor();
  const asked = [];
  guest.on("request", (request) => asked.push([request.url(), request.headers().referer ?? "", request.postData() ?? ""]));
  await guest.goto(way);
  await guest.getByLabel("New password").waitFor();
  assert(!guest.url().includes(secret), "the link stays in the address of the page");
  await guest.getByText(address).first().waitFor();
  await look("guest-password", guest);
  await guest.getByLabel("New password").fill(PASSWORD);
  await guest.getByLabel("Repeat the password").fill("something else entirely");
  await button("Set password", guest).click();
  await guest.getByText("The two passwords are different.").waitFor();
  await forgives(guest.getByLabel("Repeat the password"), PASSWORD, guest.getByLabel("New password"));
  assert(await guest.getByRole("checkbox", { name: /if I forget my password/ }).isChecked());
  await choosePassword(guest);
  await look("guest-password-done", guest);
  for (const [url, referer, body] of asked) {
    assert(!url.includes(secret) && !referer.includes(secret), `the link went to ${url}`);
    if (body.includes(secret)) assert.match(url, /\/api\/v1\/mailbox-password\/(open|set)$/);
  }
  // Once is enough.
  await guest.goto("about:blank");
  await guest.goto(way);
  await guest.getByText("This link does not work any more.").waitFor();
  await look("guest-link-used", guest);
  await guest.goto(`${portals.customer}/mailbox/password`);
  await guest.getByText("This link is incomplete.").waitFor();
  await leave();
  step("the owner chooses a password. The link works once, and leaves the address of the page at once");

  const box = await ready(address);
  await go(`/mailboxes/${box.id}`);
  await page.getByText("The owner has a password").waitFor();
  await page.getByText(/^i•••@/).waitFor();

  await button("Send a link for a new password").click();
  await dialog.getByRole("radio", { name: /^Show me the link/ }).check();
  await dialog.getByLabel("Stop the present password now").check();
  await look("new-link");
  await button("Make the link", dialog).click();
  await dialog.getByRole("heading", { name: `Link for ${address}` }).waitFor();
  const shown = await dialog.locator("code").innerText();
  assert.match(shown, /\/mailbox\/password#token=/);
  await look("link-shown");
  await page.keyboard.press("Escape");
  assert(await dialog.isVisible(), "a link that was not saved must not be closed by accident");
  await dialog.getByRole("checkbox").check();
  await button("Done", dialog).click();
  await gone();
  await page.getByText("The owner has not chosen a password yet.").waitFor();
  await page.getByText("The link was shown to an administrator.").waitFor();

  await button("Cancel invitation").click();
  await button("Cancel invitation", dialog).click();
  await gone();
  await page.getByText("There is no invitation now.").waitFor();
  const late = await visitor();
  await late.guest.goto(shown);
  await late.guest.getByText("This link does not work any more.").waitFor();
  await late.leave();
  assert.equal((await boxOf(address)).recovery, null, "whoever had the mailbox before does not get in with an old address");
  await page.getByText("The owner can add a private address").waitFor();
  step("a link can be shown, stops the present password if wanted, and can be cancelled");
});

await part("forgot", async () => {
  const address = at(named("forgot"));
  const home = outside("forgot");
  await call("POST", "/mailboxes", { address, invite: { email: home } });
  const first = await visitor();
  await first.guest.goto(linkIn(await latestEmail(home)));
  await choosePassword(first.guest);
  await first.leave();
  await ready(address);

  const { guest, leave } = await visitor();
  await guest.goto(`${portals.customer}/mailbox/forgot`);
  await guest.getByLabel("Address of your mailbox").fill(address);
  await look("guest-forgot", guest);
  await button("Send me a code", guest).click();
  await guest.getByRole("heading", { name: "Enter the code" }).waitFor();
  assert(await guest.getByLabel("Code from the email").evaluate((field) => field === document.activeElement), "the code can be typed at once");
  await guest.getByLabel("Code from the email").fill("0000 0000");
  await button("Continue", guest).click();
  await guest.getByText("This code does not work.").waitFor();
  await look("guest-code", guest);
  await forgives(guest.getByLabel("Code from the email"), "1");
  const code = await until("a code", async () => (await latestEmail(home)).match(/\b\d{4}[ -]?\d{4}\b/)?.[0]);
  await guest.getByLabel("Code from the email").fill(code);
  await button("Continue", guest).click();
  await guest.getByRole("heading", { name: "Choose your password" }).waitFor();
  await choosePassword(guest, `${PASSWORD} again`);
  await guest.getByText("App passwords do not work any more").waitFor();
  step("a forgotten password is replaced with a code");

  // The same words for a mailbox that does not exist.
  await guest.goto(`${portals.customer}/mailbox/forgot`);
  await guest.getByLabel("Address of your mailbox").fill(at("nobody-is-here"));
  await button("Send me a code", guest).click();
  await guest.getByRole("heading", { name: "Enter the code" }).waitFor();
  await button("Send a new code", guest).click();
  await guest.getByText("a new code is on its way").waitFor();
  await button("Another mailbox", guest).click();
  await guest.getByLabel("Address of your mailbox").waitFor();
  await leave();
  step("nobody learns whether a mailbox exists");
});

await part("recovery", async () => {
  const box = await make("private");
  const [one, two] = [outside("one"), outside("two")];
  const { guest, leave } = await visitor();
  async function change(to) {
    await guest.goto(`${portals.customer}/mailbox/recovery`);
    await guest.getByLabel("Address of your mailbox").fill(box.address);
    await button("Send me a link", guest).click();
    await guest.getByRole("heading", { name: "Look into your mailbox" }).waitFor();
    await guest.goto("about:blank");
    await guest.goto(await linkInside(box.address));
    await guest.getByRole("textbox", { name: /private address/ }).fill(to);
    await button("Send a link there", guest).click();
  }
  await guest.goto(`${portals.customer}/mailbox/recovery`);
  await guest.getByLabel("Address of your mailbox").waitFor();
  await look("guest-recovery", guest);
  await change(at("somebody"));
  await guest.getByText(/on this platform/).waitFor();
  await look("guest-recovery-address", guest);
  await forgives(guest.getByRole("textbox", { name: /private address/ }), one);
  await button("Send a link there", guest).click();
  await guest.getByRole("heading", { name: "Confirm the new address" }).waitFor();
  await guest.goto("about:blank");
  await guest.goto(linkIn(await latestEmail(one)));
  await button("Confirm this address", guest).waitFor();
  assert.equal((await boxOf(box.address)).recovery, null, "opening the page alone confirms nothing");
  await look("guest-confirm", guest);
  await button("Confirm this address", guest).click();
  await guest.getByRole("heading", { name: "The address is confirmed" }).waitFor();
  assert((await boxOf(box.address)).recovery.usable_from > new Date().toISOString(), "a new address has to wait");
  step("a private address is asked for in the mailbox, and confirmed at the new address");

  // Only an address that worked can come back, and a new one works after 7 days.
  if (!MOCK) sql(`UPDATE mail.mailbox_recovery SET usable_from = now() WHERE mailbox_id = '${box.id}'`);
  await change(two);
  await guest.getByRole("heading", { name: "Confirm the new address" }).waitFor();
  await guest.goto("about:blank");
  await guest.goto(linkIn(await latestEmail(two)));
  await button("Confirm this address", guest).click();
  await guest.getByRole("heading", { name: "The address is confirmed" }).waitFor();
  await guest.goto("about:blank");
  await guest.goto(linkIn(await until("the email about the change", async () => { const text = await latestEmail(one); return text.includes("/undo#") && text; })));
  await button("Take the change back", guest).waitFor();
  await look("guest-undo", guest);
  await button("Take the change back", guest).click();
  await guest.getByRole("heading", { name: "The change was taken back" }).waitFor();
  await go(`/mailboxes/${box.id}`);
  await page.getByText(/^o•••@/).waitFor();
  await leave();
  step("the address from before can take the change back");

  await button("Remove address").click();
  await button("Remove address", dialog).click();
  await gone();
  await page.getByText("The owner can add a private address").waitFor();
  assert.equal((await boxOf(box.address)).recovery, null);
  step("an administrator can remove the address");
});

await part("bulk", async () => {
  const boxes = [];
  for (const what of ["bulk-a", "bulk-b", "bulk-c", "bulk-d"]) boxes.push(await make(what));
  const box = (address, on = page) => on.getByRole("checkbox", { name: `Choose ${address}`, exact: true });
  const bar = page.locator("[data-slot=selection]");
  await listed("users-bulk");
  // With the keyboard only, and across two searches.
  await box(boxes[0].address).focus();
  await page.keyboard.press("Space");
  await bar.getByText("1 chosen").waitFor();
  const all = bar.getByLabel("Choose all shown");
  assert(await all.evaluate((one) => one.indeterminate), "some are chosen, not all");
  await page.getByLabel("Search addresses").fill(named("bulk-b"));
  await row(boxes[0].address).waitFor({ state: "detached" });
  await box(boxes[1].address).check();
  await bar.getByText("2 chosen, 1 of them not shown now").waitFor();
  await page.getByLabel("Search addresses").fill("users-bulk");
  await row(boxes[0].address).waitFor();
  await all.check();
  await bar.getByText("4 chosen").waitFor();
  await look("bulk-bar");
  const [first, last] = [await bar.boundingBox(), await page.locator("header").first().boundingBox()];
  assert(first.y >= last.y + last.height - 1, "the bar is below the header");
  step("mailboxes are chosen with the keyboard, and stay chosen while people search");

  await button("Change", bar).click();
  await button("Change 4 mailboxes", dialog).click();
  await dialog.getByText("Nothing is chosen yet.").waitFor();
  await look("bulk-nothing");
  await dialog.getByLabel("Size of each in GB").fill("0.5");
  await dialog.getByText("Nothing is chosen yet.").waitFor({ state: "detached" });
  await dialog.getByLabel("Mail programs with POP3").selectOption("on");
  await look("bulk-change");
  await button("Change 4 mailboxes", dialog).click();
  await gone();
  await notice("4 mailboxes were changed.");
  for (const { address } of boxes) {
    const { quota_bytes, allowed } = await boxOf(address);
    assert.deepEqual([quota_bytes, allowed.pop3, allowed.imap], [512 * 1024 ** 2, true, true]);
  }

  // One goes away behind the back of whoever looks at the list.
  await all.check();
  await button("Suspend", bar).click();
  await look("bulk-suspend");
  await call("DELETE", `/mailboxes/${boxes[3].id}?permanent=true`);
  await button("Suspend 4 mailboxes", dialog).click();
  await dialog.getByRole("heading", { name: "3 of 4 mailboxes were suspended" }).waitFor();
  assert.equal(await dialog.getByRole("row").count(), 5);
  await dialog.getByRole("row", { name: new RegExp(boxes[3].address) }).getByText("Not done").waitFor();
  await look("bulk-results");
  await button("Close", dialog).click();
  await gone();
  await row(boxes[0].address).getByText("Suspended").waitFor();
  if (await bar.getByText("1 chosen").count()) await button("Choose none", bar).click();
  step("each mailbox has a result, and one that fails stops no other");

  for (const { address } of boxes.slice(0, 3)) await box(address).check();
  await button("Restore", bar).click();
  await button("Restore 3 mailboxes", dialog).click();
  await gone();
  await notice("3 mailboxes were restored.");
  for (const { address } of boxes.slice(0, 3)) await box(address).check();
  await button("Delete", bar).click();
  await dialog.getByLabel(/^How many mailboxes/).fill("2");
  await button("Delete 3 mailboxes", dialog).click();
  await dialog.getByText("This is not the number of chosen mailboxes.").waitFor();
  assert.equal((await boxOf(boxes[0].address)).status, "active", "nothing is deleted yet");
  await look("bulk-delete");
  await forgives(dialog.getByLabel(/^How many mailboxes/), "3");
  await button("Delete 3 mailboxes", dialog).click();
  await gone();
  await row(boxes[1].address).getByText("Deleted").waitFor();
  step("deleting several asks for their number");
});

await part("reply", async () => {
  const box = await make("reply");
  const card = page.locator("[data-slot=card]", { has: page.getByRole("heading", { name: "Automatic reply" }) });
  await go(`/mailboxes/${box.id}`);
  await button("Set automatic reply").click();
  await dialog.getByLabel("Subject").fill("Away until Monday");
  await dialog.getByLabel("Text").fill("I am away.\nPlease write to office@example.com.");
  await dialog.getByLabel("Last day (optional)").fill("2020-01-01");
  await button("Turn the reply on", dialog).click();
  await until("the day that is over is marked", async () => (await dialog.getByLabel("Last day (optional)").getAttribute("aria-invalid")) === "true");
  const last = new Date(Date.now() + 5 * 86_400_000);
  const day = `${last.getFullYear()}-${String(last.getMonth() + 1).padStart(2, "0")}-${String(last.getDate()).padStart(2, "0")}`;
  const end = dialog.getByLabel("Last day (optional)");
  await forgives(end, "2020-01-02");
  // An error can come from both days, so it goes with either.
  await button("Turn the reply on", dialog).click();
  await until("the day that is over is marked again", async () => (await end.getAttribute("aria-invalid")) === "true");
  await forgives(end, "2020-01-01", dialog.getByLabel("First day (optional)"));
  await dialog.getByLabel("First day (optional)").fill("");
  await end.fill(day);
  await look("reply");
  await button("Turn the reply on", dialog).click();
  await gone();
  await card.getByText("On", { exact: true }).waitFor({ timeout: 40_000 });
  const { ends_at } = (await call("GET", `/mailboxes/${box.id}/absence`)).absence;
  assert.equal(new Date(ends_at).getTime(), new Date(last.getFullYear(), last.getMonth(), last.getDate() + 1).getTime(), "the last day is answered to its end");
  await listed(named("reply"), "&only=absence");
  await row(box.address).waitFor();
  await go(`/mailboxes/${box.id}`);
  await button("Change reply").click();
  assert.equal(await dialog.getByLabel("Last day (optional)").inputValue(), day);
  await page.keyboard.press("Escape");
  await gone();
  await button("End it now").click();
  await button("End the reply", dialog).click();
  await gone();
  await card.getByText("Ended", { exact: true }).waitFor();
  await button("Use it again").click();
  assert.equal(await dialog.getByLabel("Subject").inputValue(), "Away until Monday");
  await page.keyboard.press("Escape");
  await gone();
  step("an automatic reply is set, found in the list, ended and can be used again");
  if (!MOCK) return;

  const own = await boxOf(at("filters"));
  await go(`/mailboxes/${own.id}`);
  await button("Set automatic reply").click();
  assert.equal(await dialog.getByLabel("Let the filters of the owner rest meanwhile").count(), 0);
  await dialog.getByLabel("Subject").fill("Away");
  await dialog.getByLabel("Text").fill("I am away.");
  await button("Turn the reply on", dialog).click();
  await gone();
  await card.getByText("No reply is sent yet.").waitFor();
  await look("reply-own-filters");
  await button("Change reply").click();
  await dialog.getByLabel("Let the filters of the owner rest meanwhile").check();
  await button("Turn the reply on", dialog).click();
  await gone();
  await card.getByText("The filters of the owner rest until the reply ends.").waitFor();
  step("filters of the owner rest only if somebody has decided so");
});

await part("names", async () => {
  const box = await make("name", { display_name: "Asha Sen" });
  await go(`/mailboxes/${box.id}`);
  await button("Change address").click();
  await dialog.getByLabel(/^New name/).fill(at(named("name")));
  await button("Change address", dialog).click();
  await dialog.getByText("This is the present address.").waitFor();
  await look("address");
  await forgives(dialog.getByLabel(/^New name/), named("newname"));
  await button("Change address", dialog).click();
  await gone();
  await page.getByRole("heading", { name: at(named("newname")), level: 1 }).waitFor();
  assert.deepEqual((await call("GET", `/mailboxes/${box.id}`)).aliases, [box.address], "the old address stays as an alias");
  step("a mailbox gets a new address, and keeps the old one as an alias");

  await ready(at(named("newname")));
  await button("Delete").click();
  const release = dialog.getByLabel("Let me use the address again soon");
  await release.check();
  await dialog.getByText("Whoever gets the address next also gets mail that is meant for the person before.").waitFor();
  await look("delete");
  await dialog.getByRole("radio", { name: /^Destroy now/ }).check();
  assert.equal(await release.count(), 0, "not together with the end of the mail");
  await dialog.getByRole("radio", { name: /^Delete, with 30 days/ }).check();
  await release.check();
  await button("Delete mailbox", dialog).click();
  await gone();
  await freed(box.id);
  await call("POST", "/mailboxes", { address: at(named("newname")), password: PASSWORD });
  await go(`/mailboxes/${box.id}`);
  await page.getByText("is free, or somebody else has it already.").waitFor();
  await look("released");
  await button("Restore").click();
  await button("Restore mailbox", dialog).click();
  await dialog.getByText("belongs to somebody else now.").waitFor();
  await look("restore-other-address");
  await dialog.getByLabel(/^New name/).fill(named("newname"));
  await button("Restore mailbox", dialog).click();
  await dialog.getByText("Somebody has this address already.").waitFor();
  await forgives(dialog.getByLabel(/^New name/), named("back"));
  await button("Restore mailbox", dialog).click();
  await gone();
  await page.getByRole("heading", { name: at(named("back")), level: 1 }).waitFor();
  step("an address is used again, and the deleted mailbox comes back under another one");

  const other = await make("free");
  await call("DELETE", `/mailboxes/${other.id}`);
  await go(`/mailboxes/${other.id}`);
  await button("Use the address again").click();
  await button("Free the address", dialog).click();
  await gone();
  await freed(other.id);
  step("the address of a deleted mailbox can be freed later as well");
});

await part("handover", async () => {
  const box = await make("leaver", { display_name: "Kiran Bose" });
  const mate = await make("mate");
  await go(`/mailboxes/${box.id}`);
  await button("Hand over").click();
  await button("Hand over", dialog).click();
  await dialog.getByText("Choose at least one person.").waitFor();
  const search = dialog.getByLabel("Search mailboxes");
  await search.fill(mate.address);
  const options = dialog.locator("[role=option]");
  await until("only the colleague is there", async () => (await options.count()) === 1 && (await options.innerText()).includes(mate.address));
  await search.press("ArrowDown");
  // Searching chooses nobody yet.
  await dialog.getByText("Choose at least one person.").waitFor();
  await page.keyboard.press("Space");
  await dialog.getByText("Choose at least one person.").waitFor({ state: "detached" });
  await dialog.getByRole("radio", { name: /^New and old mail/ }).check();
  await dialog.getByLabel("Why is the old mail needed?").fill("so");
  await button("Hand over", dialog).click();
  await dialog.getByText("Say in a few words why the old mail is needed.").waitFor();
  await forgives(dialog.getByLabel("Why is the old mail needed?"), "Open orders of customers");
  await look("handover");
  await button("Hand over", dialog).click();
  await gone();
  await page.getByText("This mailbox was handed over.").waitFor();
  await page.getByText("Handed over", { exact: true }).waitFor();
  assert.equal(await button("Edit").count(), 0);
  if (MOCK) {
    await page.getByRole("progressbar", { name: "Copied messages" }).waitFor();
    await look("handed-over");
  }
  await page.getByText("The old mail was copied").waitFor({ timeout: 120_000 });
  const shared = (await call("GET", `/mailboxes/${box.id}`)).handed_over.to;
  await go(`/shared-mailboxes/${shared}`);
  await page.getByText(mate.address).first().waitFor();
  step("a mailbox is handed over with its old mail, and its address is a shared mailbox now");

  await go(`/mailboxes/${box.id}`);
  await button("Take back").click();
  await dialog.getByText("Send an invitation afterwards").waitFor();
  await look("take-back");
  await dialog.getByLabel(/^New name of the shared mailbox/).fill(named("leaver-team"));
  await button("Give the address back", dialog).click();
  await gone();
  await page.getByText("This mailbox was handed over.").waitFor({ state: "detached" });
  await page.getByText("The owner has not chosen a password yet.").waitFor();
  assert.equal((await call("GET", `/mailboxes/${shared}`)).address, at(named("leaver-team")));
  step("the person gets the address back, and the shared mailbox stays under another one");
});

await part("file", async () => {
  await go("/mailboxes/import");
  await look("import");
  const [a, b] = [at(named("file-a")), at(named("file-b"))];
  await page.getByLabel("CSV file").setInputFiles({ name: "people.csv", mimeType: "text/csv", buffer: Buffer.from(`address,name,invite,password\n${a},Asha,${outside("file")},\n${b},Ravi,,\n`) });
  await button("Create mailboxes").click();
  // Only one has a password that somebody has to pass on.
  await dialog.getByRole("heading", { name: "Passwords we made" }).waitFor();
  assert.equal(await dialog.getByText(a).count(), 0);
  await dialog.getByText(b).waitFor();
  await dialog.getByRole("checkbox").check();
  await button("Done", dialog).click();
  await gone();
  await page.getByText("1 invitation is on the way.").waitFor();
  assert.match(await latestEmail(outside("file")), /\/mailbox\/password#token=/);
  await listed("users-file", "&only=awaiting_password");
  await row(a).waitFor();
  assert.equal(await row(b).count(), 0);
  step("a file invites people, and the list shows who has not chosen a password yet");
});

await part("help", async () => {
  await go("/company");
  const card = page.locator("[data-slot=card]", { has: page.getByRole("heading", { name: "Forgotten passwords of mailboxes" }) });
  await card.getByText("People help themselves").waitFor();
  await look("company");
  await button("Turn it off").click();
  await button("Turn it off", dialog).click();
  await gone();
  await card.getByText("Off", { exact: true }).waitFor();
  await button("Turn it on").click();
  await button("Turn it on", dialog).click();
  await gone();
  await card.getByText("People help themselves").waitFor();
  step("a company turns the help with forgotten passwords off and on");
});

await part("others", async () => {
  // Somebody who may only look.
  const clerk = await customer.as("clerk");
  if ((await call("GET", "/mailboxes?limit=1")).length > 0) {
    await go("/mailboxes", clerk.page);
    if (await clerk.page.getByRole("table").count()) {
      assert.equal(await clerk.page.getByRole("checkbox").count(), 0, "whoever may change nothing chooses nothing");
      step("staff who may only look see no boxes to tick");
    }
  }
  await clerk.close();
  if (MOCK) {
    await go("/mailboxes");
    await look("list");
    await go("/shared-mailboxes");
    await fits(page);
    for (const name of ["away", "invited", "late", "nolink", "sunil"]) {
      const box = await boxOf(at(name));
      await go(`/mailboxes/${box.id}`);
      if (name !== "nolink") await look(`details-${name}`);
    }
  }
  const box = await boxOf(at("arjun"));
  for (const [name, portal] of [[MOCK ? "reseller" : "master", portals.reseller], ["admin", portals.platform]]) {
    const browser = await open(portal);
    const seller = await browser.as(name);
    await go(`/mailboxes/${box.id}`, seller.page, portal);
    await seller.page.getByRole("heading", { name: "Automatic reply" }).waitFor();
    await button("Hand over", seller.page).click();
    await seller.page.getByRole("dialog").getByText("The administrators of the customer get an email that you did this.").waitFor();
    await seller.page.keyboard.press("Escape");
    await go(`/customers/${box.customer}`, seller.page, portal);
    await seller.page.getByRole("heading", { name: "Forgotten passwords of mailboxes" }).waitFor();
    await look(`customer-${name}`, seller.page);
    await go("/mailboxes?search=arjun", seller.page, portal);
    await seller.page.getByRole("checkbox", { name: `Choose ${box.address}`, exact: true }).check();
    await fits(seller.page);
    await seller.close();
    await browser.finish();
    step(`${name}: the same for customers, with a word about the email to them`);
  }
});

await clean();
await close();
await customer.finish();
for (const text of found.values()) console.error(`\n${text}`);
if (axe) console.log(`${found.size} violations of WCAG 2.2 A or AA in ${checks} checks`);
assert.deepEqual([...new Set(lies)], [], "the made-up API and the portals speak as the description says");
if (failed.length > 0) console.error(`FAILED: ${failed.join(", ")}`);
end();
process.exit(failed.length > 0 || found.size > 0 ? 1 : 0);
