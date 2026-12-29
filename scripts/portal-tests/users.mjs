// Everyday work with users in a real browser: invitations, a forgotten password, a private
// address, several mailboxes at once, automatic reply, new name, address used again, hand-over.
//   node scripts/portal-tests/users.mjs [folder for pictures]
// Against the running development system with the accounts of scripts/demo-data.py, or
//   MOCK=yes  against a made-up API and portals of its own (users/mock.mjs), after `pnpm build`.
//             It also shows states that are hard to reach, and looks at every screen with axe.
//   ONLY=invite,forgot,recovery,bulk,reply,names,handover,window,file,help,others   runs some parts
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
    // Colours fade to the new theme, on a busy machine a little later.
    await on.waitForTimeout(350);
    await on.waitForFunction(() => document.getAnimations().every((one) => !(one instanceof CSSTransition) || one.playState !== "running"));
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
  // Somebody has it: said at the field, also at one that is folded away.
  const other = await make("taken", { display_name: "Bina Roy" });
  await dialog.getByLabel("Name before the @").fill(named("taken"));
  await dialog.getByLabel("Another email address of the person").fill(home);
  await button("Create mailbox", dialog).click();
  await dialog.getByText(`${other.address} is the address of Bina Roy.`).waitFor();
  const local = dialog.getByLabel("Name before the @");
  assert(await local.evaluate((field) => field === document.activeElement), "the address that is taken has the focus");
  await look("create-taken");
  await forgives(local, named("invite"));
  await dialog.getByText("More settings").click();
  await dialog.getByLabel("Aliases").fill(named("taken"));
  await dialog.getByText("More settings").click();
  await dialog.getByLabel("Aliases").waitFor({ state: "hidden" });
  await button("Create mailbox", dialog).click();
  await dialog.getByText(`${other.address} is the address of Bina Roy.`).waitFor();
  await page.waitForFunction(() => document.activeElement.getAttribute("name") === "aliases", undefined, { timeout: 3000 }).catch(() => {});
  assert(await dialog.getByLabel("Aliases").evaluate((field) => field === document.activeElement), "the fold opens for the alias that is taken");
  await forgives(dialog.getByLabel("Aliases"), "");
  await dialog.getByLabel("Another email address of the person").fill("");
  step("an address that somebody has is explained at its field");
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
  await page.getByText("The owner can add one on the sign-in page of the webmail").waitFor();
  await page.getByText(`${portals.customer}/mailbox/recovery`, { exact: true }).waitFor();
  await button("Copy page for the owner to add it").waitFor();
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
  await guest.getByText("it was changed less than 7 days ago").waitFor();
  await look("guest-code", guest);
  await forgives(guest.getByLabel("Code from the email"), "1");
  // Phones load a page again after somebody was in the mail program.
  const kept = JSON.parse(await guest.evaluate(() => JSON.stringify(Object.values({ ...window.sessionStorage }).map((one) => JSON.parse(one)))));
  assert.deepEqual(kept.map((one) => Object.keys(one).toSorted()), [["address", "at"]], "only the address and the time are kept");
  await guest.reload();
  await guest.getByRole("heading", { name: "Enter the code" }).waitFor();
  await guest.getByText(address).waitFor();
  assert.equal(await guest.getByLabel("Code from the email").inputValue(), "");
  await button("Another mailbox", guest).click();
  await guest.reload();
  // A new code would end the one that is there.
  const sent = [];
  guest.on("request", (request) => request.url().endsWith("/mailbox-password/forgot") && sent.push(request.url()));
  await button("I have a code already", guest).click();
  await guest.waitForTimeout(200);
  assert.equal(await guest.getByRole("heading", { name: "Enter the code" }).count(), 0, "the address is needed first");
  await guest.getByLabel("Address of your mailbox").fill(address);
  await button("I have a code already", guest).click();
  await guest.getByRole("heading", { name: "Enter the code" }).waitFor();
  assert.deepEqual(sent, [], "no other code is sent");
  // After the time of the code, the page begins anew.
  await guest.evaluate(() => {
    const [[place, text]] = Object.entries({ ...window.sessionStorage });
    window.sessionStorage.setItem(place, JSON.stringify({ ...JSON.parse(text), at: Date.now() - 15 * 60_000 }));
  });
  await guest.reload();
  await guest.getByLabel("Address of your mailbox").fill(address);
  await button("I have a code already", guest).click();
  step("a reload keeps the step with the code for 15 minutes, and a code that is there can be typed");
  const code = await until("a code", async () => (await latestEmail(home)).match(/\b\d{4}[ -]?\d{4}\b/)?.[0]);
  await guest.getByLabel("Code from the email").fill(code);
  await button("Continue", guest).click();
  await guest.getByRole("heading", { name: "Choose your password" }).waitFor();
  await choosePassword(guest, `${PASSWORD} again`);
  await guest.getByText("App passwords do not work any more").waitFor();
  assert.equal(await guest.evaluate(() => window.sessionStorage.length), 0, "nothing is kept once the code was used");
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
  await guest.getByRole("heading", { name: "Confirm the private address" }).waitFor();
  await guest.goto("about:blank");
  await guest.goto(linkIn(await latestEmail(one)));
  await button("Confirm private address", guest).waitFor();
  assert.equal((await boxOf(box.address)).recovery, null, "opening the page alone confirms nothing");
  await look("guest-confirm", guest);
  await button("Confirm private address", guest).click();
  await guest.getByRole("heading", { name: "The private address is confirmed" }).waitFor();
  const from = (await boxOf(box.address)).recovery.usable_from;
  const day = new Intl.DateTimeFormat("en-IN", { dateStyle: "long" }).format(new Date(from));
  await guest.getByText(new RegExp(`^Codes go to o•••@\\S+ from ${day}\\. Until then only your administrator can help`)).waitFor();
  await look("guest-confirmed", guest);
  assert((await boxOf(box.address)).recovery.usable_from > new Date().toISOString(), "a new address has to wait");
  step("a private address is asked for in the mailbox, and confirmed at the new address");

  // Only an address that worked can come back, and a new one works after 7 days.
  if (!MOCK) sql(`UPDATE mail.mailbox_recovery SET usable_from = now() WHERE mailbox_id = '${box.id}'`);
  await change(two);
  await guest.getByRole("heading", { name: "Confirm the private address" }).waitFor();
  await guest.goto("about:blank");
  await guest.goto(linkIn(await latestEmail(two)));
  await button("Confirm private address", guest).click();
  await guest.getByRole("heading", { name: "The private address is confirmed" }).waitFor();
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

  await button("Remove private address").click();
  await button("Remove private address", dialog).click();
  await gone();
  await page.getByText("The owner can add one on the sign-in page of the webmail").waitFor();
  assert.equal((await boxOf(box.address)).recovery, null);
  step("an administrator can remove the address");
  if (!MOCK) return;

  // Nobody has used this mailbox yet, so there is nobody to protect.
  const fresh = await visitor();
  const { guest: owner } = fresh;
  await owner.goto(`${portals.customer}/mailbox/recovery`);
  await owner.getByLabel("Address of your mailbox").fill(at("unused"));
  await button("Send me a link", owner).click();
  await owner.getByRole("heading", { name: "Look into your mailbox" }).waitFor();
  await owner.goto("about:blank");
  await owner.goto(await linkInside(at("unused")));
  await owner.getByRole("textbox", { name: /private address/ }).fill(outside("uma"));
  await button("Send a link there", owner).click();
  await owner.getByRole("heading", { name: "Confirm the private address" }).waitFor();
  await owner.goto("about:blank");
  await owner.goto(linkIn(await latestEmail(outside("uma"))));
  await button("Confirm private address", owner).click();
  await owner.getByText("It works from now on.").waitFor();
  await fresh.leave();
  step("a private address that works at once says so");
});

await part("bulk", async () => {
  const boxes = [];
  // Those of a run just before are still being destroyed, so only the own ones are searched for.
  const own = `bulk-${mark}`;
  for (const one of ["a", "b", "c", "d"]) boxes.push(await make(`${own}-${one}`));
  const box = (address, on = page) => on.getByRole("checkbox", { name: `Choose ${address}`, exact: true });
  const bar = page.locator("[data-slot=selection]");
  await listed(`users-${own}`);
  // With the keyboard only, and across two searches.
  await box(boxes[0].address).focus();
  await page.keyboard.press("Space");
  await bar.getByText("1 chosen").waitFor();
  const all = bar.getByLabel("Choose all shown");
  assert(await all.evaluate((one) => one.indeterminate), "some are chosen, not all");
  await page.getByLabel("Search addresses").fill(named(`${own}-b`));
  await row(boxes[0].address).waitFor({ state: "detached" });
  await box(boxes[1].address).check();
  await bar.getByText("2 chosen, 1 of them not shown now").waitFor();
  await page.getByLabel("Search addresses").fill(`users-${own}`);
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
  await dialog.getByRole("group", { name: "What should stop?" }).waitFor();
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
  await row(box.address).getByText(`Away until ${new Intl.DateTimeFormat("en-IN", { day: "numeric", month: "short" }).format(last)}`).waitFor();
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

  await listed("soon");
  await row(at("soon")).getByText(/^Away from \d+ \w+$/).waitFor();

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
  const programs = page.locator("[data-slot=card]", { has: page.getByRole("heading", { name: "Set up a mail program" }) });
  await programs.getByText(box.address).waitFor();
  await button("Suspend").click();
  await dialog.getByRole("group", { name: "What should stop?" }).waitFor();
  await look("suspend");
  await page.keyboard.press("Escape");
  await gone();
  await button("Change address").click();
  await dialog.getByLabel(/^New address/).fill(at(named("name")));
  await button("Change address", dialog).click();
  await dialog.getByText("This is the present address.").waitFor();
  await dialog.getByText("This ends when you remove the old address.").waitFor();
  await look("address");
  await forgives(dialog.getByLabel(/^New address/), named("newname"));
  assert.equal(await dialog.getByLabel("Name (optional)").inputValue(), "Asha Sen");
  await dialog.getByLabel("Name (optional)").fill("Asha Kumar");
  await button("Change address", dialog).click();
  await gone();
  await page.getByRole("heading", { name: at(named("newname")), level: 1 }).waitFor();
  const { aliases, display_name } = await call("GET", `/mailboxes/${box.id}`);
  assert.deepEqual([aliases, display_name], [[box.address], "Asha Kumar"], "the old address stays as an alias, and the name is new");
  await programs.getByText(at(named("newname"))).waitFor();
  await ready(at(named("newname")));
  // Only the name.
  await button("Change address").click();
  await dialog.getByLabel("Name (optional)").fill("Asha Kumar-Sen");
  await button("Change address", dialog).click();
  await gone();
  await notice("The name was changed.");
  step("a mailbox gets a new address and name, keeps the old address as an alias, and mail programs read the new one");

  await ready(at(named("newname")));
  await button(`Remove ${box.address}`).click();
  await dialog.getByText(`Nobody can sign in as ${box.address} any more.`).waitFor();
  await dialog.getByText("The password stays the same.").waitFor();
  await look("alias-remove");
  await button("Cancel", dialog).click();
  await gone();
  step("whoever removes the old address reads that sign-ins with it end");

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
  await go(`/mailboxes/${box.id}`);
  await page.getByText(`The address ${at(named("newname"))} is free.`).waitFor();
  await look("free");
  await button("Create a mailbox with it").click();
  assert.equal(await dialog.getByLabel("Name before the @").inputValue(), named("newname"));
  await dialog.getByLabel("Name", { exact: true }).fill("Bela Roy");
  await dialog.getByLabel("Another email address of the person").fill(outside("bela"));
  await look("free-create");
  await button("Create mailbox", dialog).click();
  await gone();
  const holder = page.locator("#content").getByRole("link", { name: at(named("newname")) });
  await holder.waitFor();
  await page.getByText("now belongs to the mailbox").waitFor();
  await page.getByText("of Bela Roy. New mail to it arrives there.").waitFor();
  assert.equal(await page.getByText("mail to it is refused").count(), 0, "mail to it arrives at somebody else");
  await look("released");
  await holder.click();
  await page.waitForURL((url) => !url.pathname.endsWith(box.id));
  await page.getByText("Bela Roy").first().waitFor();
  await go(`/mailboxes/${box.id}`);
  step("a free address goes to somebody new at once, and the page says who has it");

  await button("Restore").click();
  await dialog.getByText(`${at(named("newname"))} belongs to Bela Roy now.`).waitFor();
  await look("restore-other-address");
  await dialog.getByLabel(/^New address/).fill(named("newname"));
  await button("Restore mailbox", dialog).click();
  await dialog.getByText("is the address of Bela Roy.").waitFor();
  await forgives(dialog.getByLabel(/^New address/), named("back"));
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
  if (!MOCK) return;
  await go(`/mailboxes/${(await boxOf(at("team"))).id}`);
  await page.getByText("is taken: a list or a forwarding address has it now").waitFor();
  assert.equal(await button("Create a mailbox with it").count(), 0);
  await look("released-list");
});

await part("handover", async () => {
  const box = await make("leaver", { display_name: "Kiran Bose" });
  const mate = await make("mate");
  await go(`/mailboxes/${box.id}`);
  await button("Hand over").click();
  await button("Hand over", dialog).click();
  await dialog.getByText("Choose at least one person.").waitFor();
  const search = dialog.getByLabel("Search mailboxes");
  await search.fill(box.address);
  await dialog.getByText("Nothing found.").waitFor();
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
  // The mailbox of the test is new, so the real mail server has nothing to copy.
  await page.getByText(MOCK ? "3,480 messages were copied. They are in the folder “Kiran Bose” of the shared mailbox." : "There was no old mail to copy.").waitFor({ timeout: 120_000 });
  const tell = `Tell ${mate.address}: they get no message by themselves.`;
  await page.getByText(tell).waitFor();
  await page.getByText("and then click the address there").waitFor();
  await look("handed-over-done");
  const shared = (await call("GET", `/mailboxes/${box.id}`)).handed_over.to;
  await go(`/shared-mailboxes/${shared}`);
  await page.getByText(mate.address).first().waitFor();
  await page.getByText(tell).waitFor();
  await page.getByText(`This shared mailbox took over the address ${box.address} of Kiran Bose`).waitFor();
  await look("came-from");
  await page.getByRole("link", { name: "Open the old mailbox" }).click();
  await page.waitForURL(`**/mailboxes/${box.id}`);
  step("a mailbox is handed over with its old mail, and its address is a shared mailbox now");

  await go(`/mailboxes/${box.id}`);
  await button("Delete").click();
  await dialog.getByText(`Mail to ${box.address} still arrives in the shared mailbox.`).waitFor();
  await dialog.getByText("You can restore it for 30 days.").waitFor();
  assert.equal(await dialog.getByText("new mail is refused").count(), 0, "mail to the address is not refused");
  await look("delete-handed-over");
  await button("Delete mailbox", dialog).click();
  await gone();
  await page.getByText("The address now belongs to the shared mailbox").waitFor();
  await page.locator("#content").getByRole("link", { name: box.address }).waitFor();
  assert.equal(await page.getByText("mail to it is refused").count(), 0);
  assert.equal(await button("Use the address again").count() + await button("Create a mailbox with it").count(), 0);
  await look("deleted-handed-over");
  await button("Restore").click();
  await dialog.getByText("The mailbox stays closed, with the mail that it had.").waitFor();
  await look("restore-handed-over");
  await button("Restore mailbox", dialog).click();
  await gone();
  await page.getByText("This mailbox was handed over.").waitFor();
  step("a handed-over mailbox is deleted and restored, and its address stays with the colleagues");

  await button("Take back").click();
  await dialog.getByText("Send an invitation afterwards").waitFor();
  await look("take-back");
  await dialog.getByLabel(/^New address of the shared mailbox/).fill(named("leaver-team"));
  await button("Give the address back", dialog).click();
  await gone();
  await page.getByText("This mailbox was handed over.").waitFor({ state: "detached" });
  await page.getByText("The owner has not chosen a password yet.").waitFor();
  assert.equal((await call("GET", `/mailboxes/${shared}`)).address, at(named("leaver-team")));
  step("the person gets the address back, and the shared mailbox stays under another one");
  if (!MOCK) return;
  const empty = await make("empty", { display_name: "Omar Ali" });
  await call("POST", `/mailboxes/${empty.id}/handover`, { members: [mate.id], old_mail: true, reason: "Open orders" });
  await go(`/mailboxes/${empty.id}`);
  await page.getByText("There was no old mail to copy.").waitFor({ timeout: 30_000 });
});

/** The end of a long window: its buttons stay in sight, and cover nothing that has the focus (WCAG 2.4.11). */
await part("window", async () => {
  const box = await boxOf(at("arjun"));
  const end = dialog.locator("[data-slot=dialog-actions]");
  const before = page.viewportSize();
  const covered = () => dialog.evaluate((popup) => {
    const one = document.activeElement;
    const box = one.getBoundingClientRect();
    const window_ = popup.getBoundingClientRect();
    // Of a tall element some part has to be seen.
    const seen = [0.05, 0.25, 0.5, 0.75, 0.95].filter((part) => {
      const [x, y] = [box.x + Math.min(12, box.width / 2), box.y + box.height * part];
      const at = y > window_.top && y < window_.bottom ? document.elementFromPoint(x, y) : null;
      return at && (one.contains(at) || at.contains(one)) && !(at.closest("[data-slot=dialog-actions]") && !one.closest("[data-slot=dialog-actions]"));
    });
    return seen.length > 0 ? null : `${one.tagName} ${one.getAttribute("name") ?? one.textContent.trim().slice(0, 40)}`;
  });
  // A screen of a notebook, phones upright and on their side, and 200 and 400 % of 1280 by 800.
  for (const [width, height, stays] of [[1280, 720, true], [390, 844, true], [320, 568, true], [844, 390, false], [640, 400, false], [320, 256, false]]) {
    const size = `${width} by ${height}`;
    await page.setViewportSize({ width, height });
    await go(`/mailboxes/${box.id}`);
    await button("Hand over").click();
    await dialog.getByRole("radio", { name: /^New and old mail/ }).check();
    await dialog.locator("[role=option]").first().waitFor();
    await dialog.evaluate((popup) => popup.scrollTo(0, 0));
    const [inside, buttons] = [await dialog.boundingBox(), await end.boundingBox()];
    const shown = buttons.y >= inside.y && buttons.y + buttons.height <= inside.y + inside.height + 1;
    assert.equal(shown, stays, `${size}: the buttons ${stays ? "are in sight at the top of the window" : "leave the room to the text"}`);
    if (stays) assert(Math.abs(buttons.y + buttons.height - inside.y - inside.height) <= 2, `${size}: nothing shows below the buttons`);
    if (stays) assert(buttons.height < inside.height / 3, `${size}: the buttons take ${buttons.height} of ${inside.height}`);
    if (folder) await page.screenshot({ path: path.join(folder, `window-${width}x${height}.png`) });
    for (const key of ["Tab", "Shift+Tab"]) {
      const seen = new Set();
      for (let i = 0; i < 22; i++) {
        await page.keyboard.press(key);
        await page.waitForTimeout(30);
        if (!(await dialog.evaluate((popup) => popup.contains(document.activeElement)))) continue;
        assert.equal(await covered(), null, `${size}, ${key}: what has the focus is covered`);
        seen.add(await page.evaluate(() => document.activeElement.getAttribute("name") ?? document.activeElement.textContent));
      }
      assert(seen.has("display_name") && seen.has("reason") && seen.has("Hand over"), `${size}: ${key} reaches everything, found ${[...seen]}`);
    }
    // An error is seen by whoever has just pressed the button, also at the top of the window.
    await dialog.evaluate((popup) => popup.scrollTo(0, 0));
    await button("Cancel", dialog).click();
    await gone();
  }
  // An error that belongs to no field stands next to the buttons.
  await page.setViewportSize({ width: 1280, height: 600 });
  await listed("a");
  await page.getByRole("checkbox", { name: "Choose all shown" }).check();
  await button("Change", page.locator("[data-slot=selection]")).click();
  await button(await end.getByRole("button").last().innerText(), dialog).click();
  const error = end.getByText("Nothing is chosen yet.");
  await error.waitFor();
  const [inside, words] = [await dialog.boundingBox(), await error.boundingBox()];
  assert(words.y >= inside.y && words.y + words.height <= inside.y + inside.height, "the error is in sight");
  await dialog.evaluate((popup) => popup.scrollTo(0, 0));
  assert((await error.boundingBox()).y < inside.y + inside.height, "and stays there");
  if (folder) await page.screenshot({ path: path.join(folder, "window-error.png") });
  await page.keyboard.press("Escape");
  await gone();
  await page.setViewportSize(before);
  step("the buttons of long windows stay in sight, and cover nothing that has the focus");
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
    for (const name of ["away", "invited", "late", "nolink", "sunil", "office"]) {
      const box = await boxOf(at(name));
      await go(`/mailboxes/${box.id}`);
      if (name !== "nolink") await look(`details-${name}`);
    }
    await go("/reports/nearly-full");
    await page.getByText("Storage is measured at least once a day.").waitFor();
    await look("nearly-full");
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
