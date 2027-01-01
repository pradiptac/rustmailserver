// Phones, in a real browser: the switches for ActiveSync, the phones of a mailbox, and "Set up a
// phone" on the page where owners of mailboxes look after their sign-in.
//   MOCK=yes node scripts/portal-tests/phones.mjs [folder for pictures]
// Always against a made-up API and portals of its own (users/mock-phones.mjs), after `pnpm build`.
//   PORTS=3350   the first of its ports   ONLY=without,company,mailbox,iphone,android,own   some parts
import path from "node:path";
import { looks, pretend } from "./users/stage.mjs";
import { SERVER } from "./users/mock-phones.mjs";
import { CODE } from "./users/mock-sign-in.mjs";

const folder = process.argv[2];
const PORT = Number(process.env.PORTS ?? 3350);
const portals = { customer: `http://bluewave.localhost:${PORT}`, reseller: `http://localhost:${PORT + 1}`, platform: `http://localhost:${PORT + 2}` };
const lies = [];
const { signIn: api, phones } = await pretend(PORT, portals, lies);
const { world } = phones;
const { assert, open, settled, step, WINDOW } = await import("./common.mjs");
const { found, look: lookAt, checks } = looks({ folder, check: true, WINDOW });

const wanted = process.env.ONLY?.split(",");
const PASSWORD = "the password of the owner";
const customer = await open(portals.customer);
const { page, close } = await customer.as("customer");
const look = (name, on = page) => lookAt(name, on);
const button = (name, inside = page) => inside.getByRole("button", { name, exact: true });
const dialog = page.getByRole("dialog").first();
const gone = (what) => what.waitFor({ state: "detached" });
const notice = (text) => page.locator("[data-slot=notices]").getByText(text).waitFor();
const card = (title, on = page) => on.locator("section, [data-slot=card]").filter({ has: on.getByRole("heading", { name: title, exact: true }) }).last();
const go = async (where, on = page, portal = portals.customer) => {
  await on.goto(portal + where);
  await settled(on);
};

/** Exchange takes only an app password that was made for it, and that one may a little more. */
const madeFor = (box, exchange, what) => assert.equal(api.secrets(box).apps.at(-1).active_sync, exchange, what);

const guests = new Set();
/** Somebody on a phone, signed in on the page of owners. */
async function owner(local) {
  const context = await customer.browser.newContext({ viewport: { width: 390, height: 844 }, reducedMotion: "reduce", hasTouch: true, isMobile: true, permissions: ["clipboard-read", "clipboard-write"] });
  const on = customer.watch(await context.newPage());
  guests.add(on);
  const box = Object.assign(api.find(local), { two_step: "on", two_step_locked: false, two_step_due_at: null });
  api.secrets(box);
  await on.goto(`${portals.customer}/mailbox/security`);
  await on.getByLabel("Address of your mailbox").fill(box.address);
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await button("Sign in", on).click();
  await on.getByLabel("Code from your app").fill(CODE);
  await button("Continue", on).click();
  await on.getByText("Two-step sign-in is on.").waitFor();
  const title = (name) => on.getByRole("heading", { level: 1, name, exact: true }).waitFor();
  /** The way to the app password, which comes first for every phone. */
  const begin = async (kind) => {
    await on.getByRole("button", { name: /^Set up a phone/ }).click();
    await title("Set up a phone");
    await button(kind, on).click();
    await on.getByRole("heading", { level: 1, name: /^First an app password/ }).waitFor();
    await on.getByLabel("Password of your mailbox").fill(PASSWORD);
    await on.getByLabel("Code from your app").fill(CODE);
  };
  return { on, box, title, begin, leave: () => (guests.delete(on), context.close()) };
}
/** A phone may promise nothing that would erase it. */
const honest = async (on) => assert(!/(^|[^a-z])(erase|wipe) (the|this|your) phone/i.test(await on.locator("body").innerText()), "the page offers to erase a phone");

const failed = [];
async function part(name, run) {
  if (wanted && !wanted.includes(name)) return;
  Object.assign(world, { offered: true, company: true, fails: false, lasts: 600_000 });
  try {
    await run();
  } catch (error) {
    failed.push(name);
    console.error(`FAIL  ${name}: ${error.stack}`);
    if (folder) for (const on of [page, ...guests]) await on.screenshot({ path: path.join(folder, `failed-${name}${on === page ? "" : "-guest"}.png`) }).catch(() => undefined);
    guests.clear();
  }
}

await part("without", async () => {
  Object.assign(world, { offered: false, company: false });
  await go("/sign-in-rules");
  await card("Phones with ActiveSync").getByText("Not offered by this platform").waitFor();
  assert.equal(await page.getByRole("button", { name: /for phones$/ }).count(), 0, "a switch that nobody can turn on");
  await look("company-not-offered");
  const box = api.find("priya");
  await go(`/mailboxes/${box.id}`);
  await page.getByText("Calendar and contacts on phones").waitFor();
  assert.equal(await page.getByText("ActiveSync").count(), 0, "it is spoken of where it is not offered");
  await page.getByText("Android phone by hand").click();
  await page.getByText("https://mail.bluewave.localhost:8090/dav/cal", { exact: true }).waitFor();
  await look("mailbox-without");
  await button("Save").click();
  await notice(/^Saved/);
  assert.equal(box.allowed.active_sync, true, "a switch that is not shown stays as it is");
  await go("/mailboxes");
  await page.getByRole("checkbox", { name: `Choose ${box.address}`, exact: true }).check();
  await button("Change").click();
  await dialog.getByLabel("Calendar and contacts on phones").waitFor();
  assert.equal(await dialog.getByLabel("Phones with ActiveSync").count(), 0);
  await button("Cancel", dialog).click();
  step("without the operator nothing but one card speaks of ActiveSync, and phones still get their help");
});

await part("company", async () => {
  world.company = false;
  await go("/sign-in-rules");
  await look("company-off");
  await button("Turn it on for phones").click();
  await dialog.getByText("You can forbid it for single ones.").waitFor();
  await look("company-turn-on");
  await button("Turn it on", dialog).click();
  await gone(dialog);
  assert.equal(world.company, true);
  await page.getByText(SERVER, { exact: true }).waitFor();
  await look("company-on");
  await button("Turn it off for phones").click();
  await dialog.getByText("What is on the phones stays there").waitFor();
  await button("Turn it off", dialog).click();
  await gone(dialog);
  assert.equal(world.company, false);
  // The operator has stopped offering it: the company can still turn its own switch off.
  Object.assign(world, { offered: false, company: true });
  await go("/sign-in-rules");
  await page.getByText("Your own switch is still on.").waitFor();
  await button("Turn it off for phones").click();
  await button("Turn it off", dialog).click();
  await gone(dialog);
  assert.equal(world.company, false);
  step("the company turns ActiveSync on and off, and off also after the operator has stopped it");
});

await part("mailbox", async () => {
  const box = api.find("priya");
  Object.assign(box.allowed, { active_sync: true });
  world.seen.delete(box.id);
  phones.add(box, "iPhone", "APPL…TZ42");
  phones.add(box, "", "SEC1…9F03");
  await go(`/mailboxes/${box.id}`);
  await page.getByText("ID APPL…TZ42").first().waitFor();
  await page.getByText("Phone without a name").first().waitFor();
  await page.getByText("iPhone or iPad by hand").click();
  await page.getByText(SERVER, { exact: true }).first().waitFor();
  await look("mailbox");
  await button("Remove iPhone, ID APPL…TZ42").click();
  await dialog.getByText("It comes back by itself as long as its password is right.").waitFor();
  await dialog.getByText("Nothing on it is erased").waitFor();
  await honest(page);
  await look("mailbox-remove");
  await button("Remove the phone", dialog).click();
  await gone(dialog);
  await page.getByText("Being removed…").waitFor();
  await gone(page.getByText("ID APPL…TZ42").first());
  assert.equal(box.allowed.active_sync, true);
  await button("Remove Phone without a name, ID SEC1…9F03").click();
  await dialog.getByRole("radio", { name: /^Also turn off ActiveSync/ }).check();
  await button("Remove the phone", dialog).click();
  await gone(dialog);
  await page.getByText("ActiveSync is not allowed for this mailbox.").waitFor();
  assert.equal(box.allowed.active_sync, false);
  assert.equal(await page.getByRole("checkbox", { name: /^Phones with ActiveSync/ }).isChecked(), false, "the switch above shows it too");
  await page.getByRole("checkbox", { name: /^Phones with ActiveSync/ }).check();
  await button("Save").click();
  await notice(/^Saved/);
  assert.equal(box.allowed.active_sync, true);
  phones.add(box, "Pixel", "ANDR…0001");
  api.secrets(box).apps = [{ id: "aa", kind: "app_password", description: "Pixel", created_at: new Date().toISOString(), expires_at: null }];
  await go(`/mailboxes/${box.id}`);
  await button("Remove Pixel, ID ANDR…0001").click();
  await dialog.getByRole("radio", { name: /^Also revoke all app passwords/ }).check();
  await button("Remove the phone", dialog).click();
  await gone(dialog);
  await page.getByText("No phone uses it yet.").waitFor();
  assert.deepEqual(box.own.apps, []);
  step("the phones of a mailbox: removed alone, with all app passwords, or with ActiveSync off");

  await go("/mailboxes");
  await page.getByRole("checkbox", { name: `Choose ${box.address}`, exact: true }).check();
  await button("Change").click();
  await dialog.getByLabel("Phones with ActiveSync").selectOption("off");
  await look("bulk");
  await button("Change 1 mailbox", dialog).click();
  await gone(dialog);
  assert.equal(box.allowed.active_sync, false);
  await button("Create mailbox").click();
  await dialog.getByPlaceholder("name", { exact: true }).fill("phoneless");
  await dialog.getByLabel("Another email address of the person").fill("phoneless@home.example");
  await dialog.getByText("More settings").click();
  const use = dialog.getByRole("checkbox", { name: /^Phones with ActiveSync/ });
  assert(await use.isChecked(), "it is on at first, as the API has it");
  await use.uncheck();
  await look("create");
  await button("Create mailbox", dialog).click();
  await page.getByText("phoneless@").first().waitFor();
  assert.equal(api.find("phoneless").allowed.active_sync, false);
  step("the switch is there for a new mailbox and for many at once");
});

await part("iphone", async () => {
  const { on, box, title, begin, leave } = await owner("zoya");
  Object.assign(box.allowed, { imap: true, dav: true, active_sync: true });
  await look("owner-main", on);
  await on.getByRole("button", { name: /^Set up a phone/ }).click();
  await look("owner-which", on);
  await button("Back", on).click();
  await begin("iPhone or iPad");
  assert.equal(await on.getByLabel("Where will you use it?").inputValue(), "My iPhone");
  await look("owner-app-password", on);
  await button("Make the password", on).click();
  await title("Set up your iPhone");
  const load = on.getByRole("link", { name: "Load the settings on this iPhone" });
  assert.equal(await load.getAttribute("href"), world.profiles.at(-1));
  await on.getByRole("img", { name: /^QR code with the settings/ }).or(on.locator("svg", { has: on.locator("title", { hasText: "QR code with the settings" }) })).first().waitFor();
  await on.getByText("says “Not Signed” in red. That is expected.").waitFor();
  assert.match(await on.locator("code").first().innerText(), /^app_/);
  await honest(on);
  await look("owner-iphone", on);
  madeFor(box, false, "the profile needs no more than IMAP and CalDAV");
  await on.getByText("It does not work?").click();
  await on.getByText("Choose Add Mail Account.").waitFor();
  assert.equal(await on.getByText(SERVER, { exact: true }).count(), 0, "Exchange with a password that does not work there");
  await look("owner-iphone-by-hand", on);
  await button("Done", on).click();
  await title("Set up your iPhone");
  await on.getByRole("checkbox").check();
  await button("Done", on).click();
  await title("Security of my mailbox");
  await on.getByText("You have 1.").waitFor();
  step("an iPhone: first the app password, then the code or the button, and “Not Signed” is explained");

  // Over after a moment, and then not to be had: the app password stays on the screen.
  world.lasts = 1200;
  await begin("iPhone or iPad");
  await button("Make the password", on).click();
  await on.getByText("The code worked for ten minutes, and they are over.").waitFor();
  const password = await on.locator("code").first().innerText();
  await look("owner-iphone-over", on);
  world.fails = true;
  await button("Make a new code", on).click();
  await on.getByText("is not known yet").waitFor();
  world.fails = false;
  world.lasts = 600_000;
  await button("Make a new code", on).click();
  await load.waitFor();
  assert.equal(await on.locator("code").first().innerText(), password, "the app password is lost with the code");
  assert.equal(await load.getAttribute("href"), world.profiles.at(-1));
  await on.getByRole("checkbox").check();
  await button("Done", on).click();
  // Nothing for a profile, so nothing to scan.
  Object.assign(box.allowed, { imap: false, dav: false });
  const before = world.profiles.length;
  await begin("iPhone or iPad");
  await button("Make the password", on).click();
  await title("Set up your iPhone");
  await on.getByText("choose Microsoft Exchange").waitFor();
  madeFor(box, true, "an iPhone that may use only Exchange");
  assert.equal(world.profiles.length, before);
  await look("owner-iphone-only-exchange", on);
  Object.assign(box.allowed, { imap: true, dav: true });
  await leave();
  step("a code that is over is made anew, and the app password stays on the screen");
});

await part("android", async () => {
  const { on, box, title, begin, leave } = await owner("sunil");
  await begin("Android phone");
  await button("Make the password", on).click();
  await title("Set up your Android phone");
  await on.getByText("Choose Exchange.").waitFor();
  madeFor(box, true, "Android with Exchange");
  await on.getByText("We have no function that erases a phone.").waitFor();
  await look("owner-android-exchange", on);
  await on.getByRole("checkbox").check();
  await button("Done", on).click();
  world.company = false;
  await begin("Android phone");
  await button("Make the password", on).click();
  await title("Set up your Android phone");
  await on.getByText("such as DAVx5").waitFor();
  madeFor(box, false, "without ActiveSync");
  assert.equal(await on.getByText("Exchange").count(), 0);
  await on.getByText("https://mail.bluewave.localhost:8090/dav/cal", { exact: true }).waitFor();
  await look("owner-android", on);
  await on.getByRole("checkbox").check();
  await button("Done", on).click();
  await title("Security of my mailbox");
  assert.equal(await on.getByRole("button", { name: /^Phones with my mailbox/ }).count(), 0, "a list that is always empty");
  await leave();
  step("Android: one account with ActiveSync, else mail and an app for calendar and contacts");
});

await part("own", async () => {
  const box = api.find("arjun");
  world.seen.delete(box.id);
  const { on, title, leave } = await owner("arjun");
  api.secrets(box).apps = ["My iPhone", "Old tablet"].map((description, index) => ({ id: `a${index}`, kind: "app_password", description, created_at: new Date().toISOString(), expires_at: null }));
  phones.add(box, "iPhone", "APPL…TZ42");
  await button("Sign out", on).click();
  await on.getByLabel("Address of your mailbox").fill(box.address);
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await button("Sign in", on).click();
  await on.getByLabel("Code from your app").fill(CODE);
  await button("Continue", on).click();
  await on.getByRole("button", { name: /^Phones with my mailbox/ }).click();
  await title("Phones with my mailbox");
  await on.getByText("ID APPL…TZ42").first().waitFor();
  await look("own-phones", on);
  await button("Remove iPhone, ID APPL…TZ42", on).click();
  const window = on.getByRole("dialog");
  await window.getByText("It comes back by itself as long as its password is right.").waitFor();
  await honest(on);
  await look("own-phone-remove", on);
  await window.getByLabel("App password of this phone").selectOption("My iPhone");
  await button("Remove the phone", window).click();
  await gone(window);
  await on.getByText("Being removed…").waitFor();
  await on.getByText("There is none.").waitFor();
  assert.deepEqual(box.own.apps.map(({ description }) => description), ["Old tablet"]);
  await look("own-phones-none", on);
  phones.add(box, "Pixel", "ANDR…0001");
  await button("Back", on).click();
  await on.getByRole("button", { name: /^Phones with my mailbox/ }).click();
  await button("Remove Pixel, ID ANDR…0001", on).waitFor();
  // The quarter of an hour is over.
  for (const one of api.sessions.values()) one.ends = 0;
  await button("Remove Pixel, ID ANDR…0001", on).click();
  await button("Remove the phone", window).click();
  await on.getByText("this page closes after 15 minutes").waitFor();
  await leave();
  step("an owner sees the phones and removes one together with its app password");
});

await close();
await customer.finish();
for (const text of found.values()) console.error(`\n${text}`);
console.log(`${found.size} violations of WCAG 2.2 A or AA in ${checks()} checks`);
assert.deepEqual([...new Set(lies)], [], "the made-up API and the portals speak as the description says");
if (failed.length > 0) console.error(`FAILED: ${failed.join(", ")}`);
process.exit(failed.length > 0 || found.size > 0 ? 1 : 0);
