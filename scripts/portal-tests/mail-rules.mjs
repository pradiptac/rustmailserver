// Mail rules of a company, in a real browser: the page of the company, what those above see,
// "only inside the company", copies to a supervisor, and what the owner sees of them.
//   MOCK=yes node scripts/portal-tests/mail-rules.mjs [folder for pictures]
// Always against a made-up API and portals of its own (users/mock-rules.mjs), after `pnpm build`.
//   PORTS=3370   the first of its ports   SCALE=2   sharper pictures   ONLY=rules,senders,above,inside,copies,owner,keyboard   some parts
import path from "node:path";
import { looks, pretend } from "./users/stage.mjs";

const folder = process.argv[2];
const PORT = Number(process.env.PORTS ?? 3370);
const portals = { customer: `http://bluewave.localhost:${PORT}`, reseller: `http://localhost:${PORT + 1}`, platform: `http://localhost:${PORT + 2}` };
const lies = [];
const api = await pretend(PORT, portals, lies);
const { world, fresh } = api.rules;
const { accounts, assert, ERROR, open, settled, step, WINDOW } = await import("./common.mjs");
const { found, look, checks } = looks({ folder, check: true, WINDOW, widths: [1440, 360] });
const NORTHWIND = "01900000-0000-7000-8000-000000000001";
const DOMAIN = "northwind-demo.example";
const box = (local) => api.boxes.find((one) => one.address === `${local}@${DOMAIN}`);

const browser = await open(portals.customer);
// The window that asks for the own password is a part of the copies.
const { page } = await browser.as("customer", { asked: true });
const go = async (where, on = page, portal = portals.customer) => {
  await on.goto(portal + where);
  await settled(on);
};
const button = (name, inside = page) => inside.getByRole("button", { name, exact: true });
const notice = (text, on = page) => on.locator("[data-slot=notices]").getByText(text).first().waitFor();
const dialog = (name, on = page) => on.getByRole("dialog", { name });
const gone = (what) => what.waitFor({ state: "detached" });
const says = (text, on = page) => on.locator("#content").getByText(text).first().waitFor();
const card = (title, on = page) => on.locator("[data-slot=card]").filter({ has: on.getByRole("heading", { name: title, exact: true }) });

const wanted = process.env.ONLY?.split(",");
const failed = [];
async function part(name, run) {
  if (wanted && !wanted.includes(name)) return;
  fresh();
  api.signIn.world.confirmed.clear();
  try {
    await run();
  } catch (error) {
    failed.push(name);
    console.error(`FAIL  ${name}: ${error.stack}`);
    if (folder) await page.screenshot({ path: path.join(folder, `failed-${name}.png`) }).catch(() => undefined);
  }
}
const FULL = {
  footer: { text: "Northwind Traders, 4 Lake Road, Kolkata\nThis message is confidential.", everywhere: false },
  attachments: { blocked: ["bat", "exe", "js"] },
  names: { action: "warn", people: [{ name: "Neha Kapoor", allowed: [`neha@${DOMAIN}`, "neha.k@home.example"] }] },
  spam: "strict",
};

await part("rules", async () => {
  await go("/mail-rules");
  await look("rules-empty", page);
  await page.getByLabel("Add a footer").check();
  const words = page.getByLabel("Text", { exact: true });
  await words.fill(FULL.footer.text);
  const preview = page.getByRole("figure", { name: "So it looks" });
  await preview.getByText("This message is confidential.").waitFor();
  await page.getByLabel("Refuse certain kinds of files").check();
  const kinds = page.getByLabel("Kinds of files", { exact: true });
  assert.match(await kinds.inputValue(), /^ade, apk, .*exe/, "the suggested kinds are there from the start");
  await kinds.fill("exe, .js; not-an-ending");
  await button("Add the suggested kinds").waitFor();
  await page.getByLabel("Look for the names of these people").check();
  await page.getByLabel("Name", { exact: true }).fill("Neha");
  await button("Add a person").click();
  await page.getByLabel("Name", { exact: true }).nth(1).fill("Vikram Rao");
  await page.getByLabel("Addresses that may use the name").nth(1).fill("vikram");
  await page.getByText("You have changes that are not saved yet.").waitFor();
  await look("rules-filled", page);
  await button("Save the mail rules").click();
  await page.getByText("is not the ending of a file name").waitFor();
  await page.getByText("Enter the first and the last name.").waitFor();
  assert.equal(await page.getByText("Enter 1 to 5 complete addresses.").count(), 2);
  assert.equal(world.rules.footer, null, "nothing is saved if one thing is wrong");
  await look("rules-wrong", page);
  step("the four rules are checked together, and each fault stands at its field");

  await kinds.fill("exe, .js, BAT");
  await page.getByLabel("Name", { exact: true }).first().fill("Neha Kapoor");
  await page.getByLabel("Addresses that may use the name").first().fill(`neha@${DOMAIN}, neha.k@home.example`);
  await page.getByLabel("Addresses that may use the name").nth(1).fill(`vikram@${DOMAIN}`);
  await page.getByRole("radio", { name: /^Put it into Junk/ }).check();
  await page.getByRole("radio", { name: /^Strict/ }).check();
  world.later = 3000;
  await button("Save the mail rules").click();
  await page.getByText("The mail server is taking it over").waitFor();
  await look("rules-being-applied", page);
  await gone(page.getByText("The mail server is taking it over"));
  world.later = 1500;
  assert.deepEqual(world.rules, {
    footer: FULL.footer, attachments: { blocked: ["exe", "js", "bat"] }, spam: "strict",
    names: { action: "junk", people: [{ name: "Neha Kapoor", allowed: [`neha@${DOMAIN}`, "neha.k@home.example"] }, { name: "Vikram Rao", allowed: [`vikram@${DOMAIN}`] }] },
  });
  await go("/mail-rules");
  assert.equal(await words.inputValue(), FULL.footer.text);
  step("they are saved together, and the page says until when the mail server is still taking them over");

  await page.getByLabel("Add a footer").uncheck();
  await button("Save the mail rules").click();
  await notice("The mail rules were saved.");
  assert.equal(world.rules.footer, null);
  world.down = true;
  await go("/mail-rules");
  await says("Saved, but not in force yet.");
  await look("rules-waiting", page);
  step("a rule is switched off again, and a mail server that does not answer is said");
});

await part("senders", async () => {
  await go("/mail-rules");
  const add = async (sender, kind) => {
    await button("Add a sender").click();
    const window = dialog("Add a sender");
    await window.getByLabel("Address or domain").fill(sender);
    await window.getByRole("radio", { name: new RegExp(`^${kind}`) }).check();
    await button("Add the sender", window).click();
    return window;
  };
  await gone(await add("shop.example", "Block"));
  await gone(await add("friend@shop.example", "Allow"));
  const window = await add(DOMAIN, "Block");
  await window.getByText("This is your own domain.").waitFor();
  await look("senders-add", page);
  await window.getByLabel("Address or domain").fill("friend@shop.example");
  await button("Add the sender", window).click();
  await window.getByText("This sender is in the other list.").waitFor();
  await button("Cancel", window).click();
  await says("1 blocked and 1 allowed, of 500 each.");
  await look("senders", page);
  await page.getByLabel("Search senders").fill("friend");
  await page.getByRole("row", { name: /^shop\.example/ }).waitFor({ state: "detached" });
  await page.getByLabel("Search senders").fill("");
  await page.getByRole("button", { name: "Remove @shop.example" }).click();
  await button("Remove the sender", dialog("Remove shop.example?")).click();
  await notice("The sender was removed.");
  assert.deepEqual(world.senders.map(({ sender }) => sender), ["friend@shop.example"]);
  step("senders are added, found and removed. An own domain and a sender of the other list are refused");
});

await part("above", async () => {
  const seller = await open(portals.reseller);
  const above = (await seller.as("reseller")).page;
  Object.assign(world.rules, structuredClone(FULL));
  world.copies.set(box("priya").id, { to: [box("meera").id], incoming: true, outgoing: true, since: new Date().toISOString() });
  await go(`/customers/${NORTHWIND}?tab=mail-rules`, above, portals.reseller);
  await says("Only an administrator of the company can change its mail rules.", above);
  assert.equal(await above.getByRole("button", { name: "Save the mail rules" }).count(), 0);
  assert.equal(await above.getByRole("button", { name: "Add a sender" }).count(), 0);
  await look("above", above);
  await above.getByRole("button", { name: /^Switch off ?: attachments/ }).click();
  const window = dialog("Allow all attachments?", above);
  await window.getByText("The administrators of the company get an email").waitFor();
  await look("above-switch-off", above);
  await button("Allow all attachments", window).click();
  await gone(window);
  assert.equal(world.rules.attachments, null);
  await button("End all copies", above).click();
  await button("End all copies", dialog("End all copies?", above)).click();
  await notice("No copies are made any more.", above);
  assert.deepEqual(world.told, ["attachments", "copies"]);
  await go(`/mailboxes/${box("priya").id}`, above, portals.reseller);
  await card("Copies to a supervisor", above).getByText("Only an administrator of the company can change this.").waitFor();
  await seller.finish();
  const staff = (await browser.as("clerk")).page;
  await go("/mail-rules", staff);
  assert.equal(await staff.getByRole("button", { name: "Save the mail rules" }).count(), 0);
  await staff.close();
  step("those above see the rules and can only switch parts off. Staff without the right only read");
});

await part("inside", async () => {
  await go(`/mailboxes/${box("arjun").id}`);
  await button("Limit to the company").click();
  const window = dialog(`Limit ${box("arjun").address} to the company?`);
  await window.getByText("that mail is lost, also if the filter keeps no copy").waitFor();
  await window.getByText("Invitations to meetings for people outside are not sent.").waitFor();
  await look("inside-only-warning", page);
  await button("Limit to the company", window).click();
  await gone(window);
  await button("Allow mail from outside again").waitFor();
  await look("mailbox", page);
  await go("/mail-rules");
  await says("1 mailbox");
  await page.getByRole("link", { name: "Show it" }).click();
  await settled(page);
  await page.getByRole("link", { name: box("arjun").address }).waitFor();
  assert.equal(await page.getByRole("link", { name: box("meera").address }).count(), 0, "the list shows only these");
  await go(`/mailboxes/${box("sunil").id}`);
  await button("Limit to the company").click();
  await button("Limit to the company", page.getByRole("dialog")).click();
  await page.getByRole("dialog").locator(ERROR).getByText("Strangers can write to sales@").waitFor();
  await look("inside-only-refused", page);
  step("only inside the company: says what is lost without a message, and why it is refused while strangers still reach the mailbox");
});

await part("copies", async () => {
  await go(`/mailboxes/${box("priya").id}`);
  await button("Send copies").click();
  const window = dialog(`Copies of the mail of ${box("priya").address}`);
  const who = window.getByRole("combobox");
  await who.fill("meera");
  await page.getByRole("option", { name: /^meera@/ }).click();
  await window.getByRole("button", { name: `Remove ${box("meera").address}` }).waitFor();
  await look("copies", page);
  await button("Send copies", window).click();
  assert(await window.getByLabel("The people concerned were told").evaluate((tick) => tick.matches(":invalid")), "the tick is needed");
  assert.equal(world.copies.size, 0);
  await window.getByLabel("The people concerned were told").check();
  await window.getByLabel("Mail that goes out").uncheck();
  await button("Send copies", window).click();
  const asks = dialog("Confirm it is you");
  await asks.getByLabel("Your own password").fill(accounts().customer.password);
  await button("Confirm", asks).click();
  await gone(window);
  await notice("The owner gets an email about it.");
  const set = world.copies.get(box("priya").id);
  assert.deepEqual([set.to, set.incoming, set.outgoing], [[box("meera").id], true, false]);
  await card("Copies to a supervisor").getByText("Mail that arrives").waitFor();
  await look("mailbox-with-copies", page);
  box("meera").status = "suspended";
  await go(`/mailboxes/${box("priya").id}`);
  await says("Gets nothing at the moment");
  box("meera").status = "active";
  await button("End the copies").click();
  await button("End the copies", page.getByRole("dialog")).click();
  await notice("No more copies are made.");
  assert.equal(world.copies.size, 0);
  step("copies need the own password and the tick that staff were told. They can be ended");
});

await part("owner", async () => {
  world.copies.set(box("priya").id, { to: [box("meera").id, box("rohan").id], incoming: true, outgoing: false, since: new Date().toISOString() });
  const context = await browser.browser.newContext({ viewport: { width: 360, height: 800 }, reducedMotion: "reduce", deviceScaleFactor: Number(process.env.SCALE ?? 1) });
  const own = browser.watch(await context.newPage());
  await own.goto(`${portals.customer}/mailbox/security`);
  await own.getByLabel("Address of your mailbox").fill(box("priya").address);
  await own.getByLabel("Password of your mailbox", { exact: true }).fill("the password of the owner");
  await own.getByRole("button", { name: "Sign in", exact: true }).click();
  await own.getByText("Copies of your mail go to somebody else in your company.").waitFor();
  await own.getByText(box("rohan").address).waitFor();
  await look("owner-sees-copies", own);
  await context.close();
  step("the owner sees on the own page who gets copies, and of what");
});

await part("keyboard", async () => {
  await go("/mail-rules");
  await page.getByLabel("Add a footer").focus();
  await page.keyboard.press("Space");
  await page.keyboard.press("Tab");
  await page.keyboard.type("Best regards from Kolkata");
  await button("Save the mail rules").focus();
  await page.keyboard.press("Enter");
  await notice("The mail rules were saved.");
  assert.equal(world.rules.footer.text, "Best regards from Kolkata");
  step("the rules are changed and saved with the keyboard alone");
});

await browser.finish().catch((error) => { failed.push("browser"); console.error(error.message); });
for (const text of found.values()) console.error(`\n${text}`);
if (lies.length > 0) console.error(`The made-up API answered what the real one does not:\n${[...new Set(lies)].join("\n")}`);
console.log(`${found.size} violations of WCAG 2.2 A or AA in ${checks()} checks; ${new Set(lies).size} wrong answers of the made-up API`);
if (failed.length > 0) console.error(`FAILED: ${[...new Set(failed)].join(", ")}`);
process.exit(failed.length > 0 || found.size > 0 || lies.length > 0 ? 1 : 0);
