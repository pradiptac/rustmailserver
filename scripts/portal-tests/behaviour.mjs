// What people rely on without seeing it, in a real browser: where the focus goes,
// what a window does while it saves, that a secret is not closed by accident.
// Finds everything by its role and name, so it does not depend on how things look.
//   node scripts/portal-tests/behaviour.mjs
// Needs the accounts of scripts/demo-data.py. Changes nothing: answers to forms are made up.
import { assert, BUSY, ERROR, NOTICES, open, settled, step, WINDOW } from "./common.mjs";

const PORTAL = process.env.PORTAL ?? "http://localhost:3001";
const browser = await open(PORTAL);
const { page, close } = await browser.as("master");
page.setDefaultTimeout(8000);
const NOBODY = "00000000-0000-7000-8000-000000000000";

const go = async (address) => {
  await page.goto(PORTAL + address);
  await settled(page);
};
const window_ = page.getByRole("dialog");
const button = (name, from = page) => from.getByRole("button", { name, exact: true });
/** Name of the field or text of the element with the focus. */
const focused = () =>
  page.evaluate(() => {
    const at = document.activeElement;
    return at?.getAttribute("name") ?? (at?.getAttribute("aria-label") || at?.textContent?.trim());
  });
/** The focus arrives there soon: after an animation, for example. */
async function focusOn(wanted, text) {
  let last;
  for (let i = 0; i < 40; i++) {
    last = await focused();
    if (last === wanted) return;
    await page.waitForTimeout(50);
  }
  assert.equal(last, wanted, text);
}
const gone = (text) => window_.waitFor({ state: "detached", timeout: 3000 }).catch(() => assert.fail(text));
const stays = async (text) => {
  await page.waitForTimeout(400);
  assert.equal(await window_.count(), 1, text);
};
/** Answers one kind of request with something made up, and counts how often it was asked. */
async function answer(path, method, reply) {
  const asked = [];
  await page.route(path, async (route) => {
    if (route.request().method() !== method) return route.fallback();
    asked.push(route.request().postDataJSON?.());
    await route.fulfill(await reply(asked.length));
  });
  return asked;
}
const refused = (fields, message = "Check the fields.") => ({ status: 422, json: { error: { code: "VALIDATION_FAILED", message, fields } } });

/** A key as the API describes it. */
const key = { id: NOBODY, name: "Shop", prefix: "rm_abc", key: "rm_abc_made_up", permissions: ["customers:read"], networks: [], created_at: new Date().toISOString(), expires_at: new Date(Date.now() + 9e9).toISOString(), last_used_at: null, revoked_at: null };

// --- Before the scripts have arrived, on a slow connection
{
  const guest = await browser.browser.newPage();
  await guest.route("**/_next/static/**/*.js", (route) => route.abort());
  await guest.goto(`${PORTAL}/sign-in`);
  await guest.getByLabel("Email").fill("nobody@example.com");
  await guest.getByLabel("Password").fill("not-a-password");
  await Promise.all([guest.waitForEvent("framenavigated"), guest.keyboard.press("Enter")]);
  assert(!guest.url().includes("password"), `the password is in the address: ${guest.url()}`);
  await guest.close();
  step("without scripts a password does not get into the address");
}

// --- A form in a window
{
  await go("/customers");
  await button("New customer").click();
  await window_.waitFor();
  assert(await window_.evaluate((element) => element.contains(document.activeElement)), "the focus is in the window");
  for (let i = 0; i < 12; i++) await page.keyboard.press("Tab");
  // The browser may pass its own controls on the way, but nothing of the page behind.
  assert(
    await window_.evaluate((element) => element.contains(document.activeElement) || document.activeElement === document.body),
    "Tab does not leave the window for the page behind it",
  );
  const heading = await window_.evaluate((element) => document.getElementById(element.getAttribute("aria-labelledby"))?.textContent);
  assert.equal(heading, "New customer", "the window has a name");
  // It lies over the page, which is darker meanwhile.
  const over = await page.evaluate(() => {
    const at = document.elementFromPoint(5, innerHeight / 2);
    return at && !at.closest("main, aside, header") && getComputedStyle(at).backgroundColor;
  });
  assert(over && !/^rgba\(0, 0, 0, 0\)$|^transparent$/.test(over), `a window dims the page: ${over}`);
  await page.keyboard.press("Escape");
  await gone("Escape closes a window");
  await focusOn("New customer", "the focus goes back to the button that opened the window");

  await button("New customer").click();
  await page.mouse.click(5, 5);
  await stays("a click beside a window does not throw away what was typed");
  await button("Cancel", window_).click();
  await gone("“Cancel” closes a window");
  await focusOn("New customer", "the focus goes back after “Cancel”");
  step("a window takes the focus, keeps it, and gives it back");

  // On a phone the keyboard would open over the window.
  const phone = await browser.browser.newContext({ storageState: await page.context().storageState(), viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  const small = await phone.newPage();
  await small.goto(`${PORTAL}/customers`);
  await settled(small);
  await button("New customer", small).tap();
  await small.getByRole("dialog").waitFor();
  await small.waitForTimeout(500);
  const at = await small.evaluate(() => ({ tag: document.activeElement?.tagName, inside: !!document.activeElement?.closest("[role=dialog]") }));
  await phone.close();
  assert(at.inside, "on a phone the focus is in the window too");
  assert(!["INPUT", "SELECT", "TEXTAREA"].includes(at.tag), "on a phone no field has the focus at once");
  step("on a phone a window does not open the keyboard");

  let release;
  const asked = await answer("**/api/v1/customers", "POST", async (time) => {
    if (time > 1) return refused({ contact_email: "This is no email address.", odd: "Something is odd." });
    await new Promise((resolve) => (release = resolve));
    return refused({ contact_email: "This is no email address." });
  });
  await button("New customer").click();
  await window_.getByLabel("Name", { exact: true }).fill("Nobody");
  const send = button("Create customer", window_);
  await send.click();
  await page.waitForFunction(() => document.querySelector("[role=dialog] [type=submit], dialog [type=submit]")?.getAttribute("aria-disabled") === "true");
  assert(await page.locator(`${WINDOW} button ${BUSY}`).isVisible(), "the button shows that it works");
  assert.equal(await focused(), "Create customer", "the button keeps the focus while it works");
  await send.click({ force: true });
  await page.keyboard.press("Enter");
  await page.keyboard.press("Escape");
  await button("Cancel", window_).click({ force: true });
  await stays("a window stays while it saves");
  assert.equal(asked.length, 1, "one click more does not send twice");
  release();
  await focusOn("contact_email", "the wrong field gets the focus");
  const field = window_.locator("[name=contact_email]");
  assert.equal(await field.getAttribute("aria-invalid"), "true");
  const note = await field.evaluate((element) => document.getElementById(element.getAttribute("aria-describedby"))?.textContent);
  assert.match(note, /no email address/, "the wrong field names its error");
  assert.equal(await window_.getByLabel("Name", { exact: true }).inputValue(), "Nobody", "what was typed stays");
  await send.click();
  await page.locator(`${WINDOW} ${ERROR}`).getByText("Something is odd.").waitFor();
  assert(!/no email/.test(await window_.getByRole("alert").innerText()), "an error next to its field is not said twice");
  await page.keyboard.press("Escape");
  await gone("after an error the window can be closed");
  await page.unrouteAll();
  step("a form in a window: sends once, stays while it saves, leads to the wrong field, says every error");
}

// --- Choosing one of many
{
  await button("New customer").click();
  const field = window_.getByRole("combobox");
  await field.click();
  const choices = page.getByRole("listbox").getByRole("option");
  await choices.first().waitFor();
  assert.equal(await field.getAttribute("aria-expanded"), "true");
  await page.keyboard.press("Escape");
  await choices.first().waitFor({ state: "hidden" });
  await stays("Escape closes the list and not the window around it");
  await page.keyboard.press("ArrowDown");
  await choices.first().waitFor();
  const wanted = await field.evaluate((element) => document.getElementById(element.getAttribute("aria-activedescendant"))?.firstElementChild?.textContent);
  assert(wanted, "the marked choice is known to screen readers");
  await page.keyboard.press("Enter");
  assert.equal(await field.inputValue(), wanted, "Enter takes the marked choice");
  await stays("Enter in the list does not send the form");
  assert.match(await window_.locator("input[name=reseller]").inputValue(), /^[0-9a-f-]{36}$/, "the form sends the ID");
  await field.fill("no such reseller");
  assert.equal(await window_.locator("input[name=reseller]").inputValue(), "", "other text takes the choice back");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await gone("the second Escape closes the window");
  step("choosing one of many works with the keyboard");
}

// --- A secret that is shown once
{
  const address = await page.locator("aside a", { hasText: "API keys" }).getAttribute("href");
  await go(address);
  await answer("**/api/v1/api-keys", "POST", () => ({ status: 201, json: { data: key } }));
  await button("New API key").click();
  await window_.getByLabel("Name", { exact: true }).fill("Shop");
  await window_.getByRole("checkbox").first().check();
  await window_.getByLabel("Current password").fill("does not matter here");
  if (await window_.getByLabel("Code from your app").count()) await window_.getByLabel("Code from your app").fill("123456");
  await button("Create key", window_).click();
  await window_.getByText("rm_abc_made_up").waitFor();
  // Twice: a browser lets a page refuse only the first one for a window of its own.
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await page.mouse.click(5, 5);
  await stays("a secret is not closed by Escape or a click beside it");
  await button("Done", window_).click();
  await stays("a secret is not closed before somebody says that it is saved");
  await window_.getByRole("checkbox").check();
  await button("Done", window_).click();
  await gone("a saved secret can be closed");
  assert.equal(await page.getByText("rm_abc_made_up").count(), 0, "the secret is gone from the page");
  await page.unrouteAll();
  step("a secret is closed only on purpose");
}

// --- "Show more", and an element that goes away
{
  const row = (index) => ({ id: `00000000-0000-7000-8000-${String(index).padStart(12, "0")}`, name: `Company ${index}`, status: "active", contact_email: null, contact_phone: null, created_at: new Date().toISOString(), reseller: null });
  let broken = false;
  let sample;
  await page.route(/\/api\/v1\/customers(\?|$)/, async (route) => {
    if (broken) return route.fulfill({ status: 500, json: { error: { code: "INTERNAL", message: "It broke." } } });
    const second = route.request().url().includes("cursor=");
    if (!second) {
      const response = await route.fetch();
      // The first request of a page may still have to renew the sign-in.
      if (!response.ok()) return route.fulfill({ response });
      [sample] = (await response.json()).data;
    }
    const rows = Array.from({ length: 3 }, (_, index) => ({ ...sample, ...row(index + (second ? 4 : 1)), reseller: sample.reseller }));
    await route.fulfill({ json: { data: rows, page: { next_cursor: second ? null : "more" } } });
  });
  await go("/customers");
  const more = button("Show more");
  await more.waitFor();
  await more.click();
  await page.getByText("Company 4").waitFor();
  await page.waitForFunction(() => document.activeElement?.textContent.includes("Company 4") && !document.activeElement.textContent.includes("Company 3"), undefined, { timeout: 3000 })
    .catch(() => assert.fail("the first new row gets the focus"));
  await more.waitFor({ state: "detached" });
  step("“Show more” leads to the first new row");
  await page.unrouteAll();

  broken = true;
  await page.route(/\/api\/v1\/customers(\?|$)/, (route) =>
    broken ? route.fulfill({ status: 503, json: { error: { code: "SERVICE_UNAVAILABLE", message: "It broke." } } }) : route.fallback());
  await page.goto(`${PORTAL}/customers`);
  const again = button("Try again");
  await again.waitFor();
  await page.getByRole("alert").getByText("It broke.").waitFor();
  broken = false;
  await again.focus();
  await page.keyboard.press("Enter");
  await again.waitFor({ state: "detached" });
  await focusOn("Customers", "the focus goes to the title when the button with the focus goes away");
  await page.unrouteAll();
  // The answers with 503 were ours.
  for (let i = browser.problems.length - 1; i >= 0; i--) if (browser.problems[i].startsWith("503 ")) browser.problems.splice(i, 1);
  step("the focus is not lost when its element goes away");
}

// --- Windows whose first field has the focus at once
for (const [address, name] of [["/customers", "New customer"], ["/wallet", "Top up"], ["/resellers", "New reseller"]]) {
  await go(address);
  await button(name).click();
  await window_.waitFor();
  await page.keyboard.press("Escape");
  await gone("Escape closes the window");
  await focusOn(name, `the focus goes back to “${name}”`);
}
step("every window gives the focus back to its button");

// --- Menu, account menu, tabs
{
  await go("/domains");
  const aside = page.locator("aside");
  const shown = () => aside.locator("nav a:visible").evaluateAll((all) => all.map((link) => link.textContent.trim()));
  const before = await shown();
  assert(before.includes("Domains"), "the section of the page is open");
  const heads = aside.locator("nav").locator("summary, button[aria-expanded]");
  await heads.filter({ hasText: "Sales" }).click();
  await page.waitForTimeout(400);
  const after = await shown();
  assert(after.includes("Subscriptions") && !after.includes("Domains"), "one section of the menu is open at a time");
  const bare = await aside.locator("nav :is(a, summary, button)").evaluateAll((all) => all.filter((entry) => !entry.querySelector("svg")).map((entry) => entry.textContent));
  assert.deepEqual(bare, [], "every entry of the menu has an icon");
  assert.equal(await aside.locator("a[aria-current=page]").evaluate((link) => link.textContent.trim()), "Domains", "the menu marks the page");
  step("the menu: one section at a time, icons everywhere, the page is marked");

  const account = page.locator("header").locator("summary, button[aria-haspopup=menu]").last();
  const signOut = page.getByText("Sign out", { exact: true });
  await account.click();
  await signOut.waitFor();
  await page.keyboard.press("Escape");
  await signOut.waitFor({ state: "hidden" });
  assert(await account.evaluate((element) => element === document.activeElement), "the focus goes back to the name after Escape");
  await account.click();
  await signOut.waitFor();
  await page.locator("#content h1").click();
  await signOut.waitFor({ state: "hidden" });
  await account.focus();
  await page.keyboard.press("Enter");
  await signOut.waitFor();
  await page.keyboard.press("ArrowDown");
  assert.equal(await page.evaluate(() => getComputedStyle(document.activeElement).outlineStyle), "solid", "the chosen entry can be seen");
  await page.keyboard.press("Escape");
  await signOut.waitFor({ state: "hidden" });
  await account.click();
  await page.getByText("Profile", { exact: true }).last().click();
  await page.waitForURL("**/account");
  await signOut.waitFor({ state: "hidden" });
  step("the account menu closes with Escape, a click beside it and a choice");

  // The person at the bottom of the menu has the same menu.
  const person = aside.locator("[aria-haspopup=menu]");
  await person.click();
  await page.getByRole("menuitem", { name: "Sessions" }).waitFor();
  await page.keyboard.press("Escape");
  await signOut.waitFor({ state: "hidden" });
  assert(await person.evaluate((element) => element === document.activeElement), "the focus goes back to the person");

  // The bell shows on every page what the dashboard shows. Both answers are made up.
  const bell = page.locator("header [data-slot=bell]");
  const list = page.locator("[data-slot=popover]");
  await page.route("**/api/v1/summary", async (route) => {
    const response = await route.fetch();
    const body = await response.json();
    Object.assign(body.data.domains, { problems: 3 });
    Object.assign(body.data.subscriptions, { grace: 0, blocked: 2 });
    await route.fulfill({ response, json: body });
  });
  await go("/account");
  await page.getByRole("button", { name: "Needs attention: 2" }).waitFor();
  await bell.click();
  await list.getByRole("heading", { name: "Needs attention" }).waitFor();
  const told = await list.getByRole("link").evaluateAll((all) => all.map((link) => link.getAttribute("href")));
  assert.deepEqual(told, ["/subscriptions?status=blocked", "/domains?status=problems"], "the worst first, and each leads to where it is solved");
  await page.keyboard.press("Escape");
  await list.waitFor({ state: "hidden" });
  assert(await bell.evaluate((element) => element === document.activeElement), "the focus goes back to the bell");
  await go("/");
  const card = page.locator("#content [data-slot=card]", { has: page.getByRole("heading", { name: "Needs attention" }) });
  assert.deepEqual(await card.getByRole("link").evaluateAll((all) => all.map((link) => link.getAttribute("href"))), told, "the dashboard says the same");
  // What the ring shows is a table next to it.
  const ring = page.getByRole("table", { name: /^Subscriptions: / });
  assert.match(await ring.getByRole("row", { name: /^Blocked/ }).innerText(), /^Blocked\s+2\s+\d+%$/);
  await bell.click();
  await list.getByRole("link").last().click();
  await page.waitForURL("**/domains?status=problems");
  await list.waitFor({ state: "hidden" });
  await page.unrouteAll();
  step("the bell: the same as the dashboard, each entry leads somewhere; the ring has a table");

  await page.setViewportSize({ width: 390, height: 844 });
  const bar = page.getByRole("navigation", { name: "Shortcuts" });
  assert.equal(await bar.getByRole("listitem").count(), 5, "four pages and the menu");
  assert.equal(await bar.locator("svg").count(), 5, "every entry of the bar has an icon");
  await bar.getByRole("link", { name: "Customers" }).click();
  await page.waitForURL("**/customers");
  assert.equal((await bar.locator("[aria-current=page]").innerText()).trim(), "Customers", "the bar marks the page");
  // It covers neither the end of the page nor what gets the focus.
  await settled(page);
  await page.locator("footer a").last().focus();
  const free = await page.evaluate(() => document.querySelector("[data-slot=bar]").getBoundingClientRect().top - document.querySelector("footer a:last-of-type").getBoundingClientRect().bottom);
  assert(free >= 0, `the bar covers the footer: ${free}`);
  await bar.getByRole("button", { name: "More" }).click();
  await window_.waitFor();
  await page.keyboard.press("Escape");
  await window_.waitFor({ state: "hidden" });
  assert(await bar.getByRole("button", { name: "More" }).evaluate((element) => element === document.activeElement), "the focus goes back to “More”");
  await page.setViewportSize({ width: 700, height: 390 });
  assert.equal(await bar.isVisible(), false, "no bar on a phone on its side");
  await page.setViewportSize({ width: 390, height: 844 });
  await go("/domains");
  step("the bar of phones: four pages and the menu, covers nothing");
  await button("Open menu").click();
  await window_.waitFor();
  await page.waitForTimeout(300);
  assert(await window_.evaluate((element) => element.contains(document.activeElement)), "the focus is in the menu of the phone");
  await page.keyboard.press("Escape");
  await window_.waitFor({ state: "hidden" });
  await focusOn("Open menu", "the focus goes back to the button of the menu");
  await button("Open menu").click();
  await window_.getByRole("link", { name: "Dashboard" }).click();
  await page.waitForURL(`${PORTAL}/`);
  await window_.waitFor({ state: "hidden" });
  await page.goBack();
  await settled(page);
  await page.waitForTimeout(300);
  assert.equal(await window_.count(), 0, "the menu does not open again after “back”");
  await page.setViewportSize({ width: 1280, height: 844 });
  step("the menu of a phone opens, closes and follows a link");
}
{
  await go("/customers");
  await page.locator("#content table a[href^='/customers/']").first().click();
  await page.waitForURL(/customers\/[0-9a-f-]{36}/);
  await settled(page);
  const tabs = page.locator("#content nav a[href*='tab=']");
  const name = (await tabs.first().textContent()).trim();
  await tabs.first().click();
  await page.waitForURL(/\?tab=/);
  assert.equal((await page.locator("#content nav a[aria-current=page]").textContent()).trim(), name, "the tab is marked");
  await page.goBack();
  await page.waitForURL((url) => !url.search);
  assert.notEqual((await page.locator("#content nav a[aria-current=page]").textContent()).trim(), name, "“back” leads to the tab before");
  step("tabs are addresses: “back” works");
}

// --- Search in the header
{
  await go("/");
  await page.keyboard.press("Control+k");
  const field = window_.getByRole("combobox");
  await field.fill("north");
  await window_.getByRole("option", { name: "Northwind Traders" }).first().waitFor();
  await page.keyboard.press("Escape");
  await gone("Escape closes the search");
  await page.locator("header").getByRole("button", { name: /^Search/ }).click();
  await field.fill("Statem");
  await window_.getByRole("option", { name: "Statement" }).waitFor();
  await page.keyboard.press("Enter");
  await page.waitForURL("**/statement");
  await gone("a choice closes the search");

  // The pages of the menu are there at once, the rest comes later and stands above them.
  let release;
  await page.route("**/api/v1/search?*", async (route) => {
    await new Promise((resolve) => (release = resolve));
    await route.fulfill({ json: { data: { resellers: [], customers: [{ id: NOBODY, name: "Main Street Traders" }], domains: [], mailboxes: [] } } });
  });
  const marked = window_.locator("[role=option][aria-selected=true]");
  const search = async (words) => {
    release = undefined;
    await page.keyboard.press("Control+k");
    await field.fill(words);
    await window_.getByRole("option", { name: "Domains" }).waitFor();
    for (let i = 0; i < 40 && !release; i++) await page.waitForTimeout(50);
  };
  await search("ma");
  assert.equal(await marked.count(), 0, "nothing is marked that could be another one a moment later");
  await page.keyboard.press("ArrowDown");
  const mine = await marked.innerText();
  release();
  await window_.getByRole("option", { name: "Main Street Traders" }).waitFor();
  assert.equal(await marked.innerText(), mine, "what somebody chose stays chosen");
  await page.keyboard.press("Escape");
  await gone("Escape closes the search");
  await search("ma");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(200);
  assert.equal(await window_.count(), 1, "Enter waits for the answer");
  release();
  await page.waitForURL(`**/customers/${NOBODY}`);
  await page.unrouteAll();
  await page.waitForTimeout(500);
  await page.keyboard.press("Control+k");
  await field.fill("z");
  await window_.getByText("Type at least two characters.").waitFor();
  await page.keyboard.press("Escape");

  await go("/customers");
  await button("New customer").click();
  await window_.getByLabel("Name", { exact: true }).fill("Nobody");
  await page.keyboard.press("Control+k");
  await stays("Ctrl K does not open a second window");
  assert.equal(await window_.getByLabel("Name", { exact: true }).inputValue(), "Nobody", "what was typed is still there");
  await page.keyboard.press("Escape");
  await gone("Escape closes the window");
  step("the search: by Ctrl K and by a click, finds customers and pages, with the keyboard alone");
}

// --- A message about success
{
  await answer(/\/api\/v1\/api-keys\/[0-9a-f-]+$/, "DELETE", () => ({ status: 204 }));
  await page.route(/\/api\/v1\/api-keys(\?|$)/, (route) => route.fulfill({ json: { data: [key], page: { next_cursor: null } } }));
  await go("/api-keys");
  await page.getByRole("button", { name: /^Revoke/ }).click();
  await window_.getByRole("button", { name: /^Revoke/ }).click();
  await page.locator(NOTICES).getByText(/key/).waitFor();
  await page.unrouteAll();
  step("a message says that something worked");
}

await close();
await browser.finish();
