// All three portals against WCAG 2.2 A and AA with axe-core, in a real browser,
// with the accounts of scripts/demo-data.py:
//   node scripts/portal-tests/accessibility.mjs [folder for the report]
// Opens every entry of the menu of every kind of person, pages of details with
// their tabs, and the dialogs, in light and dark, wide and on a phone. Checks
// besides what axe cannot see: focus, errors of forms, notices and titles.
// Mail servers and moves for the platform are made for the time of the run
// (servers.mjs). Otherwise changes nothing: dialogs are closed again, and answers to forms are made up.
//   ONLY=admin,clerk  only these people; `guest` stands for the pages before the sign-in
//   SERVERS=no        without the servers and moves, which let a worker of the system rest
//   AT_ONCE=2         how many people at the same time, 4 without it
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { assert, BUSY, find, menuEntries, NOTICES, open, settled, step, WINDOW } from "./common.mjs";
import { FIGURES, manyServers } from "./servers.mjs";
import { caller, forgetGrants, signs, TICKET } from "./signs.mjs";

// The scripts have no packages of their own; those of the portals are installed anyway.
const packages = createRequire(path.join(import.meta.dirname, "../../frontend/package.json"));
const axe = readFileSync(packages.resolve("axe-core/axe.min.js"), "utf8");
const folder = process.argv[2];
const ADMIN = process.env.ADMIN ?? "http://localhost:3000";
const RESELLER = process.env.RESELLER ?? "http://localhost:3001";
const SHARED = process.env.SHARED ?? "http://localhost:3002";
const BRANDED = process.env.BRANDED ?? "http://bluewave.localhost:3002";

const PEOPLE = {
  admin: ADMIN, support: ADMIN, master: RESELLER, reseller: RESELLER, staff: RESELLER,
  customer: BRANDED, clerk: BRANDED, direct: SHARED,
};
const TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22a", "wcag22aa"];
const ALL = { runOnly: { type: "tag", values: TAGS }, rules: { "target-size": { enabled: true } } };
const CONTRAST = { runOnly: { type: "rule", values: ["color-contrast"] } };
// Everything once wide and once on a phone. Only contrast depends on the theme too.
const LOOKS = [["light", 1280, ALL], ["dark", 1280, CONTRAST], ["dark", 390, ALL], ["light", 390, CONTRAST]];
const ACCOUNT = ["/account", "/account/security", "/account/sessions"];
/** For owners of mailboxes, who have no account. Only the customer portal has them; users.mjs looks at what comes after. */
const OF_OWNERS = ["/mailbox/password", "/mailbox/password#token=x", "/mailbox/forgot", "/mailbox/recovery", "/mailbox/recovery/confirm#token=x", "/mailbox/recovery/undo#token=x", "/mailbox/security", "/mailbox/security#token=x"];
const NOBODY = "00000000-0000-7000-8000-000000000000";
/** Buttons that open a dialog. Others may act at once, so they are never pressed. */
const OPENERS = new RegExp(`^(${[
  "New (customer|reseller|plan|settings|API key|recovery codes)", "Invite someone", "Invite again", "Cancel invitation", "Change",
  "Change (name|role)", "Move", "Move to another app", "Suspend", "Restore", "Reopen", "Close", "Switch (off|on)",
  "End sessions", "Reset two-step sign-in", "Block", "Lift block", "Add domain", "Create (mailbox|forwarding)", "Delete", "Edit",
  "Set new password", "Destroy now", "Set them at Cloudflare", "Revoke( all)?", "Set (a )?price", "Retire", "Offer again",
  "Replace", "Enter a payment", "Correction", "Credit limit", "Take back", "Top up", "Details", "Cancel subscription",
  "Take the cancellation back", "Remove logo", "Turn off", "Set up", "Pay back", "Credit note", "Retry", "Cancel",
  "Put into use", "Start maintenance", "Empty server", "Stop emptying", "Plan (a move|the moves)", "Remove", "Choose a server",
  "Create (shared mailbox|list)", "(Choose|Change) members", "Change (addresses outside|who may write)", "Make it a second name",
  "Collect it in a mailbox", "Refuse it", "End", "Change time", "Cancel move", "Block sending", "Allow sending", "Close case", "Only the platform decides", "Open customer", "End now",
  "Add mailboxes", "Change the server", "Finish now", "Stop", "Enter again", "Stop all imports", "Let imports go on",
  "Change (address|reply)", "Hand over", "Invite the owner", "Send a link for a new password", "Remove private address", "Set automatic reply",
  "Add a sender", "Remove all senders", "End (all copies|the copies)", "Send copies", "Limit to the company", "Allow mail from outside again",
  "Switch off ?: .*", "(Give|Change) the (plan|total|share)", "Give a (plan|total|share)", "End the (plan|total)", "Take the share back", "Block for not paying",
  "Invite the first administrator", "Enter the address", "New secret",
  "Use (it|the address) again", "End it now", "Turn it (on|off)",
].join("|")})$`);

/** One entry for each rule and element: { rule, impact, help, target, html, why, places }. */
const found = new Map();
const unsure = new Map();
let checks = 0;

// Each page that is loaded renews the session, and the API allows 120 of that
// in a minute from one address. Some are left for other people.
const loads = [];
async function mayLoad() {
  for (;;) {
    const now = Date.now();
    while (loads[0] < now - 60_000) loads.shift();
    if (loads.length < 100) return loads.push(now);
    await new Promise((resolve) => setTimeout(resolve, loads[0] + 60_100 - now));
  }
}
async function go(page, address) {
  await mayLoad();
  await page.goto(address);
}

/** Nothing fades, so that the colours are there at once. A style element would need a nonce. */
const still = (page) =>
  page.addInitScript(() => {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync("*, ::before, ::after, ::backdrop { transition: none !important; animation: none !important }");
    document.adoptedStyleSheets = [sheet];
  });
const painted = (page) =>
  page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));

async function look(page, colorScheme, width) {
  await page.emulateMedia({ colorScheme, reducedMotion: "reduce" });
  await page.setViewportSize({ width, height: 844 });
  await painted(page);
}

/** Runs axe on what is shown now, in all looks. `inside` limits it, for example to a dialog. */
async function check(page, place, inside) {
  for (const [scheme, width, options] of LOOKS) {
    await look(page, scheme, width);
    if (!(await page.evaluate(() => "axe" in window))) await page.evaluate(axe);
    const { violations, incomplete } = await page.evaluate(
      ([context, wanted]) =>
        window.axe.run(context ? { include: [context] } : document, { ...wanted, resultTypes: ["violations", "incomplete"] }),
      [inside, options],
    );
    checks += 1;
    const note = (all, results) => {
      for (const { id, impact, help, nodes } of results) {
        for (const { target, html, failureSummary } of nodes) {
          // IDs of React differ from page to page.
          const key = `${id} ${html.replace(/(id|for|href|aria-\w+)="[^"]*"/g, "").slice(0, 200)}`;
          const entry = all.get(key) ?? { rule: id, impact, help, target: target.flat().join(" "), html: html.slice(0, 400), why: failureSummary, places: [] };
          entry.places.push(`${place} (${scheme}, ${width})`);
          all.set(key, entry);
        }
      }
    };
    note(found, violations);
    note(unsure, incomplete);
  }
  await look(page, "light", 1280);
}

/** Opens each kind of dialog of the page once. */
async function dialogs(page, place, seen) {
  const buttons = page.locator("#content button[type=button]:visible");
  const names = await buttons.evaluateAll((all) =>
    all.map((one) =>
      [...one.childNodes].filter((node) => !node.classList?.contains("sr-only")).map((node) => node.textContent).join("").trim()
        || (one.getAttribute("aria-label") ?? "").split(" ")[0]));
  const kind = place.replace(/\?.*/, "").replace(/[0-9a-f-]{36}/, "id");
  for (const [index, name] of names.entries()) {
    if (!OPENERS.test(name) || seen.has(`${kind} ${name}`)) continue;
    seen.add(`${kind} ${name}`);
    await buttons.nth(index).click();
    const dialog = page.locator(WINDOW);
    // Some buttons of this name change the page instead.
    if (!(await dialog.waitFor({ timeout: 1500 }).then(() => true, () => false))) {
      await go(page, page.url());
      await settled(page);
      continue;
    }
    await dialog.locator(BUSY).first().waitFor({ state: "detached" });
    await check(page, `${place} “${name}”`, WINDOW);
    // The first one may only close a list of choices in the dialog.
    for (let i = 0; i < 3 && (await dialog.count()) > 0; i++) {
      await page.keyboard.press("Escape");
      await page.waitForTimeout(100);
    }
    assert.equal(await dialog.count(), 0, `${place}: Escape closes “${name}”`);
  }
}

/** Everybody with a keyboard sees which entry of the menu has the focus, also if it is the current one. */
async function menuFocus(page, name) {
  const current = page.locator("aside a[aria-current=page]");
  const box = await current.boundingBox();
  const clip = { x: box.x - 6, y: box.y - 6, width: box.width + 12, height: box.height + 12 };
  for (const scheme of ["light", "dark"]) {
    await look(page, scheme, 1280);
    await page.evaluate(() => document.activeElement?.blur());
    const before = await page.screenshot({ clip });
    // Browsers mark the focus only after a key was pressed.
    await page.keyboard.press("Tab");
    await current.focus();
    await painted(page);
    assert(!(await page.screenshot({ clip })).equals(before), `${name}: the focus on the current menu entry cannot be seen (${scheme})`);
    const unmarked = await page.locator("aside nav :is(a, summary):visible").evaluateAll((all) =>
      all.filter((entry) => {
        entry.focus();
        const { outlineStyle, outlineWidth } = getComputedStyle(entry);
        return outlineStyle === "none" || parseFloat(outlineWidth) < 2;
      }).map((entry) => entry.textContent));
    assert.deepEqual(unmarked, [], `${name}: menu entries without a line around them when focused (${scheme})`);
  }
  await look(page, "light", 1280);
}

/** A form outside a dialog leads to its first wrong field, which names its error. */
async function wrongField(page, name) {
  await page.getByLabel("Current password", { exact: true }).fill("does not matter here");
  await page.getByLabel("New password", { exact: true }).fill("one long enough password");
  await page.getByLabel("Repeat the new password").fill("another password");
  // Compared in the browser, so nothing is sent.
  await page.getByRole("button", { name: "Change password" }).click();
  await page.locator("[aria-invalid=true]").waitFor();
  const { field, note } = await page.evaluate(() => ({
    field: document.activeElement.name,
    note: document.getElementById(document.activeElement.getAttribute("aria-describedby"))?.textContent,
  }));
  assert.equal(field, "repeat", `${name}: the wrong field gets the focus`);
  assert.match(note ?? "", /different/, `${name}: the wrong field names its error`);
}

/** A new page begins at its title, and the title of the window has its name. */
async function follow(page, name) {
  const link = page.locator("#content table a[href^='/']").first();
  if ((await link.count()) === 0) return;
  await link.focus();
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => /[0-9a-f-]{36}/.test(window.location.pathname));
  await settled(page);
  await page.waitForFunction(() => document.activeElement === document.querySelector("#content h1"), undefined, { timeout: 5000 })
    .catch(() => assert.fail(`${name}: the focus is lost on the way to ${page.url()}`));
}

/** A message about success is read aloud, so it must not come while a dialog hides everything else. */
async function notice(page, name) {
  const [first] = await page.locator("#content table a[href^='/customers/']").evaluateAll((all) => all.map((link) => link.getAttribute("href").split("/")[2]));
  if (!first) return;
  await page.route("**/api/v1/customers", (route) =>
    route.request().method() === "POST" ? route.fulfill({ status: 201, json: { data: { id: first, name: "Nobody" } } }) : route.continue());
  await page.evaluate(([notices, dialog]) => {
    new MutationObserver(() => {
      if (window.behind === undefined && document.querySelector(notices)?.textContent) {
        window.behind = document.querySelector(dialog) !== null;
      }
    }).observe(document.body, { childList: true, subtree: true });
  }, [NOTICES, WINDOW]);
  await page.getByRole("button", { name: "New customer" }).click();
  await page.getByLabel("Name", { exact: true }).fill("Nobody");
  await page.getByRole("button", { name: "Create customer" }).click();
  await page.getByText("Nobody was created.").waitFor();
  assert.equal(await page.evaluate(() => window.behind), false, `${name}: the message came behind the open dialog`);
  await page.unrouteAll();
}

const visitor = (page, name, portal, seen = new Set()) => async (address) => {
  await go(page, new URL(address, portal).href);
  await settled(page).catch((error) => assert.fail(`${address} is still loading: ${error.message}`));
  await check(page, `${name} ${address}`);
  await dialogs(page, `${name} ${address}`, seen);
};

/** Abuse, a blocklist, reports about a domain and the usage of a year, for the platform. */
async function abuse() {
  const browser = await open(ADMIN);
  const { page, context, close } = await browser.as("admin");
  await still(page);
  const visit = visitor(page, "admin", ADMIN);
  const world = await signs(caller(context, ADMIN, "admin"));
  try {
    for (const address of ["/abuse", `/abuse/${world.case}`, `/mailboxes/${world.mailbox.id}`, "/abuse?tab=blocklists", `/domains/${world.domain.id}`, "/usage?of=customers&by=month"]) {
      await visit(address);
    }
    // Behind the customers that other tests have left.
    const history = page.getByRole("button", { name: "Show history of Northwind Traders" });
    const more = page.getByRole("button", { name: "Show more" });
    while (!(await history.count()) && (await more.count())) {
      await more.click();
      await settled(page);
    }
    await history.click();
    await check(page, "admin /usage with charts");
  } finally {
    await world.end();
  }
  await close();
  await browser.finish();
  step("admin: abuse and usage looked at");
}

async function person(name, portal) {
  const browser = await open(portal);
  const { page, context, close } = await browser.as(name);
  await still(page);
  const visit = visitor(page, name, portal);

  // The frame: menu of phones, account menu, results of the search.
  await go(page, portal);
  await settled(page);
  await menuFocus(page, name);
  await look(page, "light", 390);
  await page.getByRole("button", { name: "Open menu" }).click();
  await check(page, `${name} menu on a phone`, "[data-slot=sheet]");
  await page.keyboard.press("Escape");
  await page.locator("header [aria-haspopup=menu]").click();
  await page.getByRole("menuitem", { name: "Sign out" }).waitFor();
  await check(page, `${name} account menu`, "[data-slot=menu]");
  await page.keyboard.press("Escape");
  await page.locator("header [data-slot=bell]").click();
  await page.locator("[data-slot=popover]").waitFor();
  await check(page, `${name} bell`, "[data-slot=popover]");
  await page.keyboard.press("Escape");
  await find(page, "no");
  await check(page, `${name} search`, WINDOW);
  await page.keyboard.press("Escape");

  const entries = (await menuEntries(page)).map(([, address]) => address);
  const details = new Map();
  for (const address of [...entries, ...ACCOUNT]) {
    await visit(address);
    if (address === "/account/security") await wrongField(page, name);
    // The newest and the oldest entry of a list are often in different states.
    const links = await page.locator("#content table a[href^='/']").evaluateAll((all) => all.map((link) => link.getAttribute("href")));
    for (const link of new Set([links[0], links.at(-1), ...links])) {
      const kind = link?.replace(/[0-9a-f-]{36}.*/, "");
      const known = details.get(kind) ?? [];
      if (link && kind !== link && !known.includes(link) && known.length < 2) details.set(kind, [...known, link]);
    }
    if (address === "/customers" && (await page.getByRole("button", { name: "New customer" }).count())) {
      await notice(page, name);
      await go(page, new URL(address, portal).href);
      await settled(page);
    }
    if (["/customers", "/mailboxes"].includes(address)) await follow(page, name);
  }
  if (name === "admin" && world) {
    const { nodes, moves, domains } = world;
    for (const node of [nodes.testnew, nodes.testold, nodes.node01]) await visit(`/mail-nodes/${node}`);
    for (const move of Object.values(moves)) await visit(`/mail-moves/${move}`);
    for (const domain of [domains.waiting, domains.movable, domains.closed]) await visit(`/domains/${domain}`);
  }
  if (["admin", "support"].includes(name)) {
    // The development system may run without Prometheus.
    await page.route(/\/monitoring\/figures/, (route) => route.fulfill({ json: { data: FIGURES } }));
    await go(page, `${portal}/monitoring`);
    await settled(page);
    await page.locator("summary", { hasText: "Waiting mail" }).click();
    await page.getByRole("slider").first().focus();
    await check(page, `${name} charts`);
    await page.unrouteAll();
  }
  for (const link of [...details.values()].flat()) {
    await visit(link);
    const tabs = await page.locator("#content nav[data-slot=tabs] a").evaluateAll((all) => all.slice(1).map((tab) => tab.getAttribute("href")));
    for (const tab of tabs) await visit(tab);
  }
  if (name === "support") await oneCustomer(page);
  // Refused if the person may not see domains, and otherwise a domain that does not exist.
  await visit(`/domains/${NOBODY}`);
  await close();
  await browser.finish();
  step(`${name}: ${entries.length + ACCOUNT.length} pages and ${[...details.values()].flat().length} pages of details looked at`);
}

/** The customer that support opens. Loading a page would close it, so everything is a click. */
async function oneCustomer(page) {
  forgetGrants();
  await go(page, `${ADMIN}/support?search=Northwind`);
  await settled(page);
  await page.getByRole("button", { name: "Open customer Northwind Traders" }).click();
  const box = page.locator(WINDOW);
  await box.getByLabel("Why do you open it?").fill(`${TICKET} accessibility`);
  await check(page, "support “Open customer”", WINDOW);
  await box.getByRole("button", { name: "Open customer" }).click();
  const banner = page.getByRole("region", { name: "Support access" });
  await banner.waitFor();
  try {
    for (const [name, address] of await menuEntries(page)) {
      await page.evaluate((to) => document.querySelector(`aside a[href="${to}"]`).click(), address);
      await page.waitForURL((url) => url.pathname === address.split("?")[0]);
      await settled(page);
      await check(page, `support with a customer: ${name}`);
    }
  } finally {
    await banner.getByRole("button", { name: "End now" }).click();
    await banner.waitFor({ state: "detached" });
    forgetGrants();
  }
}

/**
 * axe cannot say which colour is behind a text if a picture is there, so it only said that it was
 * unsure. The light behind these pages has every colour and moves: all text has to stand on a
 * surface that lets nothing through. Once that is sure, the light can go for the check.
 */
async function calm(page, place) {
  for (const scheme of ["light", "dark"]) {
    await look(page, scheme, 1280);
    const through = await page.locator("main").evaluate((main) => {
      const brush = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
      const solid = (one) => {
        const { backgroundColor, opacity } = getComputedStyle(one);
        brush.clearRect(0, 0, 1, 1);
        brush.fillStyle = backgroundColor;
        brush.fillRect(0, 0, 1, 1);
        return opacity === "1" && brush.getImageData(0, 0, 1, 1).data[3] === 255;
      };
      const bare = [];
      const texts = document.createTreeWalker(main, NodeFilter.SHOW_TEXT);
      while (texts.nextNode()) {
        const text = texts.currentNode;
        let one = text.parentElement;
        if (!text.data.trim() || one.closest("[data-slot=backdrop]")) continue;
        while (one !== main && !solid(one)) one = one.parentElement;
        if (one === main) bare.push(text.data);
      }
      return main.querySelector("[data-slot=backdrop]") ? bare : [];
    });
    assert.deepEqual(through, [], `${place}: text that the light shines through (${scheme})`);
  }
  await page.evaluate(() => document.querySelector("[data-slot=backdrop]")?.setAttribute("hidden", ""));
}

async function guest() {
  for (const portal of [ADMIN, RESELLER, SHARED, BRANDED]) {
    const browser = await open(portal);
    const page = browser.watch(await browser.browser.newPage());
    await still(page);
    for (const address of ["/sign-in", "/forgot-password", "/reset-password#token=x", "/accept-invitation#token=x", "/confirm-email#token=x", "/licences",
      ...(portal === SHARED || portal === BRANDED ? OF_OWNERS : []), "/no/such/page"]) {
      // Only the fragment differs for some, and that alone loads nothing.
      await page.goto("about:blank");
      await go(page, portal + address);
      await page.locator("h1").waitFor();
      await page.locator("footer").getByText("Altis Infonet Private Limited").waitFor();
      await calm(page, portal + address);
      await check(page, portal + address);
    }
    await page.getByRole("link", { name: "Go to the start page" }).click();
    await page.getByRole("heading", { name: "Sign in" }).waitFor();

    await page.getByRole("link", { name: "Forgot your password?" }).click();
    // The page before has a field "Email" as well.
    await page.getByRole("button", { name: "Send link" }).waitFor();
    // The form shows no errors next to its field, so it has to say them itself.
    await page.route("**/password/forgot", (route) =>
      route.fulfill({ status: 422, json: { error: { code: "VALIDATION_FAILED", message: "Check the fields.", fields: { email: "This address is too odd." } } } }));
    await page.getByLabel("Email").fill("somebody@example.com");
    await page.getByRole("button", { name: "Send link" }).click();
    await page.getByRole("alert").getByText("This address is too odd.").waitFor();
    await browser.finish();
  }
  step("pages before the sign-in looked at");
}

const wanted = process.env.ONLY?.split(",") ?? ["guest", ...Object.keys(PEOPLE)];
for (const name of wanted) assert(name === "guest" || name in PEOPLE, `nobody is called ${name}`);
const failed = [];
const tried = (name, look) => look().catch((error) => {
  console.error(`FAIL  ${name}: ${error.message}`);
  failed.push(name);
});
if (wanted.includes("admin")) await tried("abuse", abuse);
// Pages about mail servers and moves would be nearly empty without this.
const world = wanted.some((name) => ["admin", "support"].includes(name)) && process.env.SERVERS !== "no" ? manyServers() : null;
const waiting = [...wanted];
await Promise.all(
  Array.from({ length: Number(process.env.AT_ONCE ?? 4) }, async () => {
    for (let name = waiting.shift(); name; name = waiting.shift()) {
      await tried(name, () => (name === "guest" ? guest() : person(name, PEOPLE[name])));
    }
  }),
);

world?.end();

const report = [...found.values()].sort((a, b) => b.places.length - a.places.length);
if (folder) {
  mkdirSync(folder, { recursive: true });
  const file = path.join(folder, `accessibility-${wanted.join("-")}.json`);
  writeFileSync(file, JSON.stringify({ checks, violations: report, unsure: [...unsure.values()] }, null, 2));
}
for (const { rule, impact, help, target, why, places } of report) {
  console.error(`\n${rule} (${impact}): ${help}\n  ${target}\n  ${why.replaceAll("\n", "\n  ")}\n  ${places.length} times, first: ${places[0]}`);
}
console.log(`${report.length} violations of WCAG 2.2 A or AA in ${checks} checks. axe was unsure about ${unsure.size} elements; people have to look at those.`);
// Browsers of failed people may still be open.
process.exit(report.length > 0 || failed.length > 0 ? 1 : 0);
