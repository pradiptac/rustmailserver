// Signing in, in a real browser: the own password once more, the rules of a company for its
// portal and its mailboxes, and the page where owners of mailboxes look after their sign-in.
//   MOCK=yes node scripts/portal-tests/sign-in-rules.mjs [folder for pictures]
// Always against a made-up API and portals of its own (users/mock.mjs), after `pnpm build`:
// its states, such as a mailbox whose time is over, are hard to reach elsewhere.
//   PORTS=3330   the first of its ports   ONLY=confirm,portal,rules,mailbox,owner,lost,link,elsewhere,above,lists   some parts
import path from "node:path";
import { looks, pretend } from "./users/stage.mjs";
import { CODE, MINE } from "./users/mock-sign-in.mjs";

const folder = process.argv[2];
const PORT = Number(process.env.PORTS ?? 3330);
const portals = { customer: `http://bluewave.localhost:${PORT}`, reseller: `http://localhost:${PORT + 1}`, platform: `http://localhost:${PORT + 2}` };
const lies = [];
const { signIn: api } = await pretend(PORT, portals, lies);
const { world } = api;
const { accounts, assert, latestEmail, open, settled, step, WINDOW } = await import("./common.mjs");
const { found, look: lookAt, checks } = looks({ folder, check: true, WINDOW });

const wanted = process.env.ONLY?.split(",");
const DOMAIN = "northwind-demo.example";
const at = (local) => `${local}@${DOMAIN}`;
const PASSWORD = "the password of the owner";
const NEW = "four unrelated words here";
const mine = accounts().customer.password;

const customer = await open(portals.customer);
// The window that asks for the own password is what this test is about.
const { page, close } = await customer.as("customer", { asked: true });
const look = (name, on = page) => lookAt(name, on);
const button = (name, inside = page) => inside.getByRole("button", { name, exact: true });
const go = async (where, on = page, portal = portals.customer) => {
  await on.goto(portal + where);
  await settled(on);
};
const notice = (text, on = page) => on.locator("[data-slot=notices]").getByText(text).waitFor();
const focused = (field) => field.evaluate((one) => one === document.activeElement);
const gone = (what) => what.waitFor({ state: "detached" });
const asks = page.getByRole("dialog", { name: "Confirm it is you" });
const own = asks.getByLabel("Your own password");
async function confirm(code) {
  await own.fill(mine);
  if (code) await asks.getByLabel(/^Code from your app/).fill(code);
  await button("Confirm", asks).click();
  await gone(asks);
}
const forget = () => { world.confirmed.clear(); world.tries = 0; };
async function guest() {
  const context = await customer.browser.newContext({ viewport: { width: 390, height: 844 }, reducedMotion: "reduce", hasTouch: true, isMobile: true, permissions: ["clipboard-read", "clipboard-write"], acceptDownloads: true });
  const on = customer.watch(await context.newPage());
  guests.add(on);
  return { on, title: (name) => on.getByRole("heading", { level: 1, name, exact: true }).waitFor(), leave: () => (guests.delete(on), context.close()) };
}
const guests = new Set();

const failed = [];
async function part(name, run) {
  if (wanted && !wanted.includes(name)) return;
  forget();
  try {
    await run();
  } catch (error) {
    failed.push(name);
    console.error(`FAIL  ${name}: ${error.stack}`);
    if (folder) {
      await page.screenshot({ path: path.join(folder, `failed-${name}.png`) }).catch(() => undefined);
      for (const on of guests) await on.screenshot({ path: path.join(folder, `failed-${name}-guest.png`) }).catch(() => undefined);
    }
    guests.clear();
  }
}

await part("confirm", async () => {
  const box = api.find("arjun");
  world.boxes = { two_step_days: 14, networks: [] };
  await go(`/mailboxes/${box.id}`);
  const opener = button("Exempt from two-step sign-in");
  await opener.click();
  const first = page.getByRole("dialog", { name: /^Exempt arjun/ });
  await button("Exempt the mailbox", first).click();
  await asks.waitFor();
  await page.waitForFunction(() => document.activeElement?.getAttribute("name") === "confirm_password");
  await look("confirm");
  // The Tab key does not leave the window.
  for (let i = 0; i < 6; i++) {
    await page.keyboard.press("Tab");
    assert(await asks.evaluate((one) => one.contains(document.activeElement)), "Tab leaves the window that asks for the password");
  }
  await own.fill("not mine");
  await page.keyboard.press("Enter");
  await asks.getByText("This is not your password.").waitFor();
  assert(await focused(own), "the wrong password has the focus");
  await look("confirm-wrong");
  await page.keyboard.press("Escape");
  await gone(asks);
  assert(await first.isVisible(), "Escape closes only the window on top");
  assert.equal(await first.getByRole("alert").innerText(), "", "leaving is no error");
  assert.equal(box.two_step_exempt, false, "nothing is changed without the password");
  assert(await focused(button("Exempt the mailbox", first)), "the focus is back at the button");
  step("the own password is asked for above the window. Escape and Cancel change nothing, and the focus comes back");

  await button("Exempt the mailbox", first).click();
  await own.fill("not mine");
  await button("Confirm", asks).click();
  await asks.getByText("This is not your password.").waitFor();
  await own.fill("not mine either");
  await button("Confirm", asks).click();
  // The third one counts; the text at the field is the same.
  await asks.locator("[aria-invalid=true]").waitFor();
  await own.fill("again not mine");
  await button("Confirm", asks).click();
  await asks.getByText("Too many attempts.").waitFor();
  await look("confirm-too-many");
  await button("Cancel", asks).click();
  await gone(asks);
  assert.equal(box.two_step_exempt, false);
  step("after too many wrong passwords the window says when to go on");

  forget();
  world.second.add("customer");
  await button("Exempt the mailbox", first).click();
  await asks.getByLabel(/^Code from your app/).waitFor();
  await look("confirm-code");
  await own.fill(mine);
  await asks.getByLabel(/^Code from your app/).fill("000000");
  await button("Confirm", asks).click();
  await asks.getByText("This code is wrong or was already used.").waitFor();
  await confirm(CODE);
  await gone(first);
  await notice("The mailbox is exempt.");
  assert.equal(box.two_step_exempt, true);
  world.second.clear();
  await button("End the exemption").click();
  await button("End the exemption", page.getByRole("dialog")).click();
  await gone(page.getByRole("dialog"));
  assert.equal(await asks.count(), 0, "ending an exemption asks for nothing");
  step("people with two-step sign-in enter a code as well, and the change is done once");

  // From a form that is no window, and remembered afterwards.
  forget();
  await go("/staff/01900000-0000-7000-8000-000000000110");
  await page.getByRole("checkbox").first().check();
  await button("Save permissions").click();
  await asks.waitFor();
  await page.keyboard.press("Escape");
  await gone(asks);
  assert(await focused(button("Save permissions")), "the focus is back at the button of the page");
  await button("Save permissions").click();
  await confirm();
  await notice("The permissions were changed.");
  await button("Save permissions").click();
  await page.waitForTimeout(500);
  assert.equal(await asks.count(), 0, "it asks again within ten minutes");
  step("a form of a page asks in the same way, and only once in ten minutes");

  forget();
  await go("/staff");
  await button("Invite someone").click();
  const invite = page.getByRole("dialog", { name: "Invite someone" });
  await invite.getByLabel("Name").fill("Asha Sen");
  await invite.getByLabel("Email").fill("asha@portal.test");
  // Nobody becomes an administrator because a choice was overlooked.
  assert.equal(await invite.getByLabel("Role").inputValue(), "", "no role is chosen at first");
  await look("invite-no-role");
  await button("Send invitation", invite).click();
  assert(await invite.getByLabel("Role").evaluate((field) => field === document.activeElement && !field.validity.valid), "the role is asked for");
  assert.equal(await asks.count(), 0);
  await invite.getByLabel("Role").selectOption("CUSTOMER_STAFF");
  await button("Send invitation", invite).click();
  await asks.waitFor();
  await page.keyboard.press("Escape");
  await gone(asks);
  assert.equal(await invite.getByLabel("Email").inputValue(), "asha@portal.test", "what was typed is still there");
  await button("Send invitation", invite).click();
  await confirm();
  await page.getByRole("heading", { name: "Asha Sen", level: 1 }).waitFor();
  step("whoever invites somebody enters the own password, and the invitation is sent once");
});

await part("portal", async () => {
  world.boxes = { two_step_days: null, networks: [] };
  world.portal = { two_step: "optional", networks: [] };
  await go("/sign-in-rules");
  await page.getByText("3 of 5 people have not set it up yet.").waitFor();
  await look("rules-none");
  await button("Change two-step sign-in").click();
  const dialog = page.getByRole("dialog").first();
  await dialog.getByRole("radio", { name: /^Everybody needs it/ }).check();
  await look("portal-two-step");
  await button("Save", dialog).click();
  await confirm();
  await gone(dialog);
  await notice(/^Everybody needs two-step sign-in from/);
  assert(new Date(world.portal.two_step.required_from) > new Date(), "the day is ahead");
  assert.equal(new Date(world.portal.two_step.required_from).getHours(), 0, "the day begins when it begins for the reader");
  await page.getByText(/They see a notice on every page/).waitFor();
  step("two-step sign-in is required from a day on, and the page says how many have not set it up");

  await button("Change allowed networks").click();
  const field = dialog.getByLabel("Another address or network");
  // What is wrong is said at once, stays in the field, and never gets into the list.
  await field.fill("hello 0.0.0.0/0 198.51.100.0/24");
  await page.keyboard.press("Enter");
  await dialog.getByText("“hello” is not an address or network.").waitFor();
  assert.equal(await field.inputValue(), "hello 0.0.0.0/0");
  assert.equal(await field.getAttribute("aria-invalid"), "true");
  await look("portal-networks-wrong");
  await field.fill("0.0.0.0/0");
  assert.equal(await field.getAttribute("aria-invalid"), null, "an error ends when somebody corrects it");
  await button("Add", dialog).click();
  await dialog.getByText("0.0.0.0/0 is too large.").waitFor();
  assert.equal(await dialog.getByRole("list", { name: "Allowed networks" }).getByRole("listitem").count(), 1);
  // Also what was not added yet.
  await field.fill("192.168.1");
  await button("Save", dialog).click();
  await dialog.getByText("“192.168.1” is not a network.").waitFor();
  await field.fill("");
  await dialog.getByRole("list", { name: "Allowed networks" }).getByText("198.51.100.0/24").waitFor();
  assert(await focused(field), "after Enter the next one can be typed");
  await button("Save", dialog).click();
  await dialog.getByText("Add the network where you are now.").waitFor();
  await button("Add your address", dialog).click();
  await look("portal-networks");
  await button("Save", dialog).click();
  await gone(dialog);
  assert.deepEqual(world.portal.networks, ["198.51.100.0/24", `${MINE}/32`]);
  await page.getByText(`Your address now is ${MINE}, which is allowed.`).waitFor();
  step("networks are typed or added with one press, and nobody shuts themselves out");
});

await part("rules", async () => {
  world.boxes = { two_step_days: null, networks: [] };
  await go("/sign-in-rules");
  await button("Change two-step sign-in of mailboxes").click();
  const dialog = page.getByRole("dialog").first();
  await dialog.getByRole("radio", { name: /^Everybody needs it/ }).check();
  await dialog.getByText(/get an email that explains it step by step/).waitFor();
  await look("mailboxes-two-step");
  await button("Save", dialog).click();
  await confirm();
  await gone(dialog);
  assert.equal(world.boxes.two_step_days, 14);
  step("owners get days to set it up, and before saving the page says what they notice");

  const before = JSON.stringify(world.boxes);
  await button("Change allowed networks of mailboxes").click();
  await dialog.getByText("Your address now").waitFor();
  await dialog.getByText(/blocks an address for an hour/).waitFor();
  // Without the own address: possible, but never by accident.
  await dialog.getByLabel("Another address or network").fill("203.0.114.0/24");
  await button("Next: check who is affected", dialog).click();
  await dialog.getByText("You would shut yourself out.").waitFor();
  const sure = dialog.getByRole("checkbox", { name: /the list is right/ });
  await button("Allow only these networks", dialog).click();
  await page.waitForTimeout(300);
  assert.equal(JSON.stringify(world.boxes), before, "nothing is saved without the tick");
  await look("mailboxes-preview-without-me");
  await sure.check();
  await button("Change the list", dialog).click();
  await button("Remove 203.0.114.0/24", dialog).click();
  await button("Add your address", dialog).click();
  await button("Next: check who is affected", dialog).click();
  await dialog.getByText("Germany").waitFor();
  assert.equal(await sure.count(), 0, "who is in the list has nothing to tick");
  await dialog.getByText("also from 2001:db8:1::7").waitFor();
  await dialog.getByText(/, refused$/).waitFor();
  await page.getByRole("dialog", { name: "Who would be locked out" }).waitFor();
  await dialog.getByText(/were opened from elsewhere in the last 30 days, or refused there/).waitFor();
  await dialog.getByText("Germany").waitFor();
  assert.equal(await dialog.getByRole("link", { name: /DB-IP/ }).getAttribute("href"), "https://db-ip.com");
  assert.equal(JSON.stringify(world.boxes), before, "looking changes nothing");
  await look("mailboxes-preview");
  await button("Change the list", dialog).click();
  await dialog.getByRole("list", { name: "Allowed networks" }).getByText(MINE).waitFor();
  await button("Next: check who is affected", dialog).click();
  await button("Allow only these networks", dialog).click();
  await gone(dialog);
  assert.deepEqual(world.boxes.networks, [`${MINE}/32`]);
  step("who would be locked out is shown before anything is saved");

  await button("Turn it off").click();
  await button("Turn it off", dialog).click();
  await gone(dialog);
  assert.equal(world.warnings, false);
  await button("Turn it on").click();
  await button("Turn it on", dialog).click();
  await gone(dialog);
  world.countries = false;
  await go("/sign-in-rules");
  await page.getByText("This platform has no list of countries").waitFor();
  world.countries = true;
  step("warnings about a new country are turned off and on, and are not offered without a list");

  Object.assign(api.find("rohan"), { two_step_locked: true });
  Object.assign(api.find("priya"), { two_step: "on" });
  Object.assign(api.find("meera"), { two_step_exempt: true, two_step_due_at: null });
  await go("/sign-in-rules");
  await look("rules");
  await button("Remind the others").click();
  await look("remind");
  await button("Send the reminder", dialog).click();
  await notice(/reminders are on the way/);
  assert(api.find("rohan").reminded && api.find("zoya").reminded && !api.find("priya").reminded);
  await page.getByRole("link", { name: /^Waiting/ }).click();
  await page.waitForURL(/only=two-step-locked/);
  await settled(page);
  assert.equal(await page.locator("#content tbody tr").count(), 1);
  await page.locator("#content tr", { hasText: at("rohan") }).getByText("Waits for two-step sign-in").waitFor();
  await go("/mailboxes");
  await look("mailboxes");
  await page.getByRole("checkbox", { name: `Choose ${at("rohan")}`, exact: true }).check();
  await button("Remind of two-step sign-in").click();
  await button("Send the reminder", dialog).click();
  await page.getByText("The owner was reminded in the last 24 hours.").waitFor();
  await go("/");
  await page.getByText("Waits for two-step sign-in: its owner cannot open it").first().waitFor();
  step("all owners who are missing are reminded at once, the list shows who waits, and so does the start page");
});

await part("mailbox", async () => {
  world.boxes = { two_step_days: 14, networks: ["203.0.113.0/24"] };
  const box = Object.assign(api.find("sunil"), { two_step_locked: true });
  await go(`/mailboxes/${box.id}`);
  await page.getByText("This mailbox waits for two-step sign-in.").waitFor();
  await page.getByText(`${portals.customer}/mailbox/security`, { exact: true }).waitFor();
  await look("mailbox-waits");
  await button("Send the owner a link").first().click();
  const dialog = page.getByRole("dialog").first();
  const email = dialog.getByLabel("Another email address of the person");
  await email.fill(box.address);
  await button("Make the link", dialog).click();
  await confirm();
  await dialog.getByText("The person cannot read this mailbox now.").waitFor();
  await look("owner-link");
  await dialog.getByRole("radio", { name: /^Show me the link/ }).check();
  await button("Make the link", dialog).click();
  await page.getByRole("dialog", { name: `Link for ${box.address}` }).waitFor();
  assert.match(await dialog.locator("code").innerText(), /\/mailbox\/security#token=/);
  await look("owner-link-shown");
  await dialog.getByRole("checkbox").check();
  await button("Done", dialog).click();
  await button("Allow from every network").click();
  await button("Allow from every network", dialog).click();
  await gone(dialog);
  assert.equal(box.networks_exempt, true);
  await dialog.waitFor({ state: "detached" });
  const calendars = page.getByText("Calendar and contacts on phones");
  await calendars.waitFor();
  await go(`/mailboxes/${box.id}?tab=sign-ins`);
  await page.getByText("Right password, network not allowed", { exact: true }).waitFor();
  await page.getByText("Germany").waitFor();
  await page.getByRole("link", { name: /DB-IP/ }).waitFor();
  await look("mailbox-sign-ins");
  Object.assign(box, { two_step_locked: false, networks_exempt: false });
  step("a mailbox that waits says why, and its owner gets a link. Sign-ins have a country, with its source");
});

/** Signs in on the page of owners. */
async function enter({ on }, local, password = PASSWORD) {
  await on.goto(`${portals.customer}/mailbox/security`);
  await on.getByLabel("Address of your mailbox").fill(at(local));
  await on.getByLabel("Password of your mailbox").fill(password);
  await button("Sign in", on).click();
}
async function connect({ on, title }, look_ = false) {
  await title("Connect the app");
  if (look_) await look("owner-scan", on);
  assert.doesNotMatch(await on.locator("form").innerText(), /^0$/m, "a lone 0 stands above the button");
  await on.getByLabel("Code that the app shows now").fill("999999");
  await button("Turn on two-step sign-in", on).click();
  await on.getByText("This code is not right.").waitFor();
  await on.getByLabel("Code that the app shows now").fill(CODE);
  await button("Turn on two-step sign-in", on).click();
  await title("Save your recovery codes");
}

await part("owner", async () => {
  world.boxes = { two_step_days: 14, networks: [] };
  const box = Object.assign(api.find("zoya"), { two_step: "off", two_step_due_at: new Date(Date.now() + 9 * 86_400_000).toISOString() });
  const someone = await guest();
  const { on, title } = someone;
  await on.goto(`${portals.customer}/mailbox/security`);
  await title("Security of my mailbox");
  await look("owner-sign-in", on);
  await enter(someone, "zoya", "something wrong");
  await on.getByText("The address, the password or the code is wrong.").waitFor();
  await enter(someone, "zoya");
  await on.getByText(/^Set up two-step sign-in by/).waitFor();
  await look("owner-asked", on);
  await on.getByRole("button", { name: /^App passwords/ }).click();
  await on.getByText("Set up two-step sign-in first.").waitFor();
  await look("owner-app-passwords-closed", on);
  await button("Set up two-step sign-in", on).click();
  await title("Set up two-step sign-in");
  assert(await on.getByRole("heading", { level: 1 }).evaluate((one) => one === document.activeElement), "a new step takes the focus");
  await look("owner-ask-link", on);
  await button("Send me the link", on).click();
  await title("Look into your email");
  await look("owner-link-sent", on);
  step("an owner who has to set it up is told what to do, and gets a link into the mailbox first");

  const way = (await latestEmail(box.address)).match(/https?:\/\/\S+#token=[\w-]+/)[0];
  await on.goto("about:blank");
  await on.goto(way);
  await on.getByText(box.address).waitFor();
  assert(!on.url().includes("token"), "the link stays in the address of the page");
  await look("owner-with-link", on);
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await button("Sign in", on).click();
  await title("Set up two-step sign-in");
  await look("owner-begin", on);
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await button("I have the app, continue", on).click();
  await on.getByRole("link", { name: "Open the app on this phone" }).waitFor();
  assert.match(await on.getByRole("link", { name: "Open the app on this phone" }).getAttribute("href"), /^otpauth:\/\/totp\//);
  await connect(someone, true);
  await look("owner-codes", on);
  await button("Copy", on).click();
  await on.getByText("Copied.").waitFor();
  const copied = await on.evaluate(() => navigator.clipboard.readText());
  for (const code of box.own.codes) assert(copied.includes(code), "all codes are copied");
  const [file] = await Promise.all([on.waitForEvent("download"), button("Save as file", on).click()]);
  assert.equal(file.suggestedFilename(), "recovery-codes.txt");
  await button("Continue", on).click();
  await title("Save your recovery codes");
  await on.getByRole("checkbox").check();
  await button("Continue", on).click();
  await title("Two-step sign-in is on");
  await look("owner-ready", on);
  step("on the phone: the app is connected, the codes are copied or saved, and only then it goes on");

  await button("Make an app password", on).click();
  await title("App passwords");
  await button("Make an app password", on).click();
  await on.getByLabel("Where will you use it?").fill("My phone");
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await on.getByLabel("Code from your app").fill(CODE);
  await look("owner-app-password-make", on);
  await button("Make the password", on).click();
  await title("Your app password");
  assert.match(await on.locator("code").nth(1).innerText(), /^app_/);
  await on.getByText("It asks for a server").click();
  await on.getByText("mail.bluewave.example", { exact: true }).last().waitFor();
  await look("owner-app-password", on);
  await on.getByRole("checkbox").check();
  await button("Done", on).click();
  await title("App passwords");
  await on.getByText("My phone", { exact: true }).first().waitFor();
  await look("owner-app-passwords", on);
  await button("Remove My phone", on).click();
  await button("Remove", on.getByRole("dialog")).click();
  await on.getByText("You have none yet.").waitFor();
  step("an app password is made, shown once with where to type it, and removed");

  await button("Back", on).click();
  await on.getByText("Nobody opens your mailbox with the password alone.").waitFor();
  await on.getByText("so you cannot turn it off").waitFor();
  await look("owner-main", on);
  await on.getByRole("button", { name: /^New password/ }).click();
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await on.getByLabel("Code from your app").fill(CODE);
  await on.getByLabel("New password", { exact: true }).fill(NEW);
  await on.getByLabel("Repeat the new password").fill("another one instead");
  await button("Change the password", on).click();
  await on.getByText("The two passwords are different.").waitFor();
  await on.getByLabel("Repeat the new password").fill(NEW);
  await look("owner-password", on);
  await button("Change the password", on).click();
  await title("Your password was changed");
  await look("owner-password-done", on);
  await button("Back to the overview", on).click();
  await on.getByRole("button", { name: /^Recovery codes/ }).click();
  const old = [...box.own.codes];
  await on.getByLabel("Password of your mailbox").fill(NEW);
  await on.getByLabel("Code from your app").fill(CODE);
  await button("Make new codes", on).click();
  await title("Save your recovery codes");
  assert(!box.own.codes.includes(old[0]));
  await on.getByRole("checkbox").check();
  await button("Continue", on).click();
  await on.getByRole("button", { name: /^Another phone/ }).click();
  await title("Move to another phone");
  await look("owner-other-phone", on);
  await button("Back", on).click();
  await button("Sign out", on).click();
  await on.getByText("You are signed out.").waitFor();
  await someone.leave();
  step("password, recovery codes and phone are changed there too");
});

// --- Lists on a tablet, and the look of a window over the page
await part("lists", async () => {
  await go("/mailboxes");
  await button("Create mailbox").click();
  await page.getByRole("dialog").waitFor();
  const dimmed = await page.evaluate(() => {
    const at = document.elementFromPoint(5, innerHeight / 2);
    return at && !at.closest("main, aside, header") && getComputedStyle(at).backgroundColor;
  });
  assert(dimmed && !/^rgba\(0, 0, 0, 0\)$|^transparent$/.test(dimmed), `a window dims the page: ${dimmed}`);
  await look("window-dims");
  await page.keyboard.press("Escape");
  await gone(page.getByRole("dialog"));

  const box = api.find("zoya");
  const before = { address: box.address, display_name: box.display_name };
  Object.assign(box, { address: at("extraordinarily.long.address.of.the.accounts.receivable"), display_name: "Chitra Venkataraman-Subrahmanyam of the Kolkata office" });
  const size = page.viewportSize();
  await page.setViewportSize({ width: 768, height: 1024 });
  await go("/mailboxes");
  const table = page.getByRole("region", { name: "Mailboxes" });
  await table.waitFor();
  assert(await table.evaluate((one) => one.scrollWidth - one.clientWidth) <= 8, "all columns are in sight on a tablet");
  for (const name of ["Two-step sign-in", "Status"]) assert(await table.getByRole("columnheader", { name }).isVisible(), name);
  await look("mailboxes-wide-names");
  Object.assign(box, before);
  step("a window dims the page, and on a tablet the list of mailboxes shows every state");

  const entry = (resource_type, detail, id) => ({ id, action: "mailbox.created", resource_type, resource_id: id, detail, actor_user_id: null, actor_name: null, actor_email: null, customer_id: null, reseller_id: null, ip: null, request_id: null, created_at: new Date().toISOString() });
  await page.route(/\/api\/v1\/audit-logs(\?|$)/, (route) => route.fulfill({ json: { data: [
    entry("mailbox", { address: "extraordinarily.long.address.of.the.accounts.receivable@northwind-demo.example" }, "01900000-0000-7000-8000-0000000000a1"),
    entry("customer", { name: "Kestrel Joinery and Interior Works Private Limited" }, "01900000-0000-7000-8000-0000000000a2"),
  ] } }));
  await go("/audit-log");
  const name = page.getByText("Kestrel Joinery and Interior Works Private Limited");
  await name.waitFor();
  // Each word is as high as one line, so none is broken in two.
  const broken = await name.evaluate((one) => {
    const text = one.firstChild;
    const range = document.createRange();
    return [...text.data.matchAll(/\S+/g)].filter(({ 0: word, index }) => {
      range.setStart(text, index);
      range.setEnd(text, index + word.length);
      return range.getClientRects().length > 1;
    }).map(([word]) => word);
  });
  assert.deepEqual(broken, [], "names are not broken inside words");
  await look("audit-about");
  await page.unroute(/\/api\/v1\/audit-logs(\?|$)/);
  await page.setViewportSize({ width: 390, height: 844 });
  for (const name of ["Open menu", "More"]) {
    await button(name).click();
    await page.getByRole("dialog", { name: "Menu" }).waitFor();
    await page.keyboard.press("Escape");
    await gone(page.getByRole("dialog", { name: "Menu" }));
    assert(await focused(button(name)), `the focus is back at "${name}"`);
  }
  await page.setViewportSize(size);
  step("the audit log breaks names between words");
});

await part("lost", async () => {
  world.boxes = { two_step_days: null, networks: [] };
  const box = Object.assign(api.find("arjun"), { two_step: "on", two_step_exempt: false, two_step_due_at: null, two_step_locked: false, own: { password: PASSWORD, codes: ["aaaa-bbbb-cccc-dddd", "eeee-ffff-0000-1111"], apps: [1, 2].map((id) => ({ id: String(id), kind: "app_password", description: `Phone ${id}`, created_at: new Date().toISOString(), expires_at: null })) } });
  const someone = await guest();
  const { on, title } = someone;
  // From the webmail, which asks for a code, people come here.
  await on.goto(`${portals.customer}/mailbox/forgot`);
  await look("forgot-way-on", on);
  await on.getByRole("link", { name: "Security of my mailbox" }).click();
  await title("Security of my mailbox");
  await enter(someone, "arjun");
  await on.getByText("The password is right.").waitFor();
  await on.waitForFunction(() => document.activeElement?.getAttribute("name") === "code");
  await look("owner-code", on);
  await on.getByLabel("Code from your app").fill(CODE);
  await button("Continue", on).click();
  await on.getByText("You have only 2 recovery codes left.").waitFor();
  await button("Turn off two-step sign-in", on).click();
  await look("owner-off", on);
  await button("Cancel", on.getByRole("dialog")).click();
  // The quarter of an hour is over.
  for (const one of api.sessions.values()) one.ends = 0;
  await on.getByRole("button", { name: /^Recovery codes/ }).click();
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await on.getByLabel("Code from your app").fill(CODE);
  await button("Make new codes", on).click();
  await on.getByText("this page closes after 15 minutes").waitFor();
  step("two-step sign-in is asked for as a second step, and an old session leads back to the sign-in");

  await button("Lost your phone? Use a recovery code", on).click();
  await on.getByLabel("Address of your mailbox").fill(at("arjun"));
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await on.getByLabel("Recovery code").fill("AAAA-BBBB-CCCC-DDDD");
  await look("owner-recovery-code", on);
  await button("Continue", on).click();
  await on.getByText("Your recovery code was right.").waitFor();
  await on.getByText("Your 2 app passwords end as well when you turn it on.").waitFor();
  await look("owner-recovering", on);
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await on.getByLabel("New password", { exact: true }).fill(NEW);
  await on.getByLabel("Repeat the new password").fill(NEW);
  await button("I have the app, continue", on).click();
  await on.getByText("Your 2 app passwords end as well when you turn it on.").waitFor();
  await look("owner-recovering-scan", on);
  await connect(someone);
  assert.equal(box.own.password, NEW);
  // On paper too.
  await on.emulateMedia({ media: "print" });
  assert(await on.getByText(`Mailbox: ${at("arjun")}`).isVisible(), "printed codes name their mailbox");
  if (folder) await on.screenshot({ path: path.join(folder, "owner-codes-print.png"), fullPage: true });
  await on.emulateMedia({ media: "screen" });
  await on.getByRole("checkbox").check();
  await button("Continue", on).click();
  await title("Two-step sign-in is on");
  await on.getByText("Your 2 old app passwords have ended.").waitFor();
  await look("owner-ready-ended", on);
  await button("Back to the overview", on).click();
  await button("Turn off two-step sign-in", on).click();
  await on.getByRole("dialog").getByLabel("Password of your mailbox").fill(NEW);
  await on.getByRole("dialog").getByLabel("Code from your app").fill(CODE);
  await button("Turn it off", on).click();
  await on.getByText("Two-step sign-in is off.").waitFor();
  await look("owner-off-now", on);
  await someone.leave();
  step("a lost phone: a recovery code leads to another phone and a new password");
});

await part("link", async () => {
  world.boxes = { two_step_days: 14, networks: [] };
  const box = Object.assign(api.find("rohan"), { two_step: "off", two_step_locked: true, recovery: null });
  const someone = await guest();
  const { on } = someone;
  await enter(someone, "rohan");
  await on.getByText("Your mailbox waits for two-step sign-in.").waitFor();
  assert.equal(await on.getByRole("button", { name: /^App passwords/ }).count(), 0, "only what is needed now");
  await look("owner-locked", on);
  await button("Set up two-step sign-in", on).click();
  await on.getByText("Ask the administrator of your company for a link.").waitFor();
  await look("owner-administrator", on);
  world.confirmed.add("customer");
  await go(`/mailboxes/${box.id}`);
  await button("Send the owner a link").first().click();
  const dialog = page.getByRole("dialog").first();
  await dialog.getByRole("radio", { name: /^Show me the link/ }).check();
  await button("Make the link", dialog).click();
  await page.getByRole("dialog", { name: `Link for ${box.address}` }).waitFor();
  const way = await dialog.locator("code").innerText();
  await on.goto("about:blank");
  await on.goto(way);
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await button("Sign in", on).click();
  await on.getByLabel("Password of your mailbox").waitFor();
  await on.getByText("Step 1 of 3.").waitFor();
  await on.getByLabel("Password of your mailbox").fill(PASSWORD);
  await button("I have the app, continue", on).click();
  await connect(someone);
  assert.equal(box.two_step_locked, false);
  // Leaving now would lose the codes.
  await on.goto("about:blank").catch(() => undefined);
  await on.goto(way);
  await on.getByText("This link does not work any more.").waitFor();
  await look("owner-link-used", on);
  await button("sign in here", on).click();
  await on.getByRole("heading", { level: 1 }).waitFor();
  await someone.leave();
  step("a mailbox that waits is opened again with the link of the administrator, which works once");
});

await part("elsewhere", async () => {
  world.required_from = new Date(Date.now() + 5 * 86_400_000).toISOString();
  await go("/");
  await button("Set it up now").waitFor().catch(() => page.getByRole("link", { name: "Set it up now" }).waitFor());
  await look("two-step-soon");
  world.required_from = null;
  await go("/account/sessions");
  await page.getByText(/Germany/).waitFor();
  await page.getByRole("link", { name: /DB-IP/ }).waitFor();
  await look("sessions");
  await go("/account/security");
  await page.getByText("Right password, network not allowed").waitFor();
  await look("own-sign-ins");
  await go("/staff");
  await page.getByText("Last sign-in").first().waitFor();
  await look("staff");
  await go("/mailboxes");
  world.elsewhere.add("customer");
  // In the open session, without loading the page anew.
  await page.getByRole("link", { name: "Dashboard" }).first().click();
  await page.getByText("You cannot use the portal from here").waitFor();
  await page.waitForTimeout(500);
  assert.equal(await page.getByText("Your company allows signing in only from certain networks").count(), 1, "the reason is said once");
  await page.getByText(/ask Acme Mail \(help@acme.test\)/).waitFor();
  await look("elsewhere");
  world.elsewhere.clear();
  await button("Try again").click();
  await settled(page);
  step("a coming date is announced, and another network closes the open portal until people are back");
});

await part("above", async () => {
  world.boxes = { two_step_days: 14, networks: [] };
  for (const [name, portal] of [["reseller", portals.reseller], ["admin", portals.platform]]) {
    const browser = await open(portal);
    const seller = await browser.as(name);
    const id = api.find("arjun").customer;
    await go(`/customers/${id}?tab=sign-in-rules`, seller.page, portal);
    await seller.page.getByText("Two-step sign-in").first().waitFor();
    await seller.page.getByRole("heading", { name: "Its portal" }).waitFor();
    await look(`above-${name}`, seller.page);
    if (name === "reseller") {
      await go("/sign-in-rules", seller.page, portal);
      await look("reseller-own", seller.page);
    }
    await seller.close();
    await browser.finish();
  }
  step("those above reach the rules of a customer, and a reseller those of its own staff");
});

await close();
await customer.finish();
for (const text of found.values()) console.error(`\n${text}`);
console.log(`${found.size} violations of WCAG 2.2 A or AA in ${checks()} checks`);
assert.deepEqual([...new Set(lies)], [], "the made-up API and the portals speak as the description says");
if (failed.length > 0) console.error(`FAILED: ${failed.join(", ")}`);
process.exit(failed.length > 0 || found.size > 0 ? 1 : 0);
