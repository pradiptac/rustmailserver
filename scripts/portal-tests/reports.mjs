// The reports of the customer portal in a real browser, with the accounts of scripts/demo-data.py:
//   node scripts/portal-tests/reports.mjs [folder for screenshots]
import { readFileSync } from "node:fs";
import { assert, ERROR, fits, open, settled, shoot, step } from "./common.mjs";

const BRANDED = process.env.BRANDED ?? "http://bluewave.localhost:3002";
const RESELLER = process.env.RESELLER ?? "http://localhost:3001";
const DOMAIN = "northwind-demo.example";
const folder = process.argv[2];

const browser = await open(BRANDED);
const { page, close } = await browser.as("customer");
const button = (name) => page.getByRole("button", { name, exact: true });
const go = async (path) => {
  await page.goto(BRANDED + path);
  await settled(page);
};
/** Every call of this kind that the page makes from now on. */
const calls = (part) => {
  const all = [];
  page.on("request", (request) => request.url().includes("/api/v1/") && request.url().includes(part) && all.push(request.url()));
  return all;
};

// --- find an email ---
await go("/mailboxes");
const box = (await page.getByRole("link", { name: new RegExp(`@${DOMAIN}$`) }).first().innerText()).trim();
const searches = calls("/mail-log");
await go("/reports/find-email");
await page.getByLabel(/^Address in your company/).fill(box);
await page.waitForTimeout(700);
assert.equal(searches.length, 0, "each search is recorded, so none may happen before the button");
await button("Search").click();
await page.getByRole("heading", { name: "Result" }).waitFor();
assert.equal(searches.length, 1);
assert(!page.url().includes("@") && !page.url().includes("%40"), "the address that was looked for is in the address of the page");
// Something is always said: rows, "none", a gap or "nothing known".
await page.locator("#content table, #content [role=status], #content [data-slot=alert]").first().waitFor();
assert.equal(await page.locator(`#content ${ERROR}`).count(), 0);
await fits(page);
await shoot(page, folder, "find-email");
await page.getByLabel(/^Address in your company/).fill(`nobody-at-all@${DOMAIN}`);
await button("Search").click();
await page.getByText("No mailbox, list or forwarding address has this address.").waitFor();
assert.equal(await page.evaluate(() => document.activeElement.name), "address", "the wrong field gets the focus");
step("find an email: only when asked, and an unknown address is said at its field");

// --- sign-ins ---
const looks = calls("/sign-ins");
await go("/reports/sign-ins");
assert.equal(looks.length, 0, "sign-ins are shown before somebody chose a mailbox");
const choose = page.locator("#content").getByRole("combobox", { name: "Mailbox" });
await choose.fill(box);
await page.getByRole("option", { name: new RegExp(`^${box.replaceAll(".", "\\.")}`) }).first().click();
await page.getByRole("heading", { name: "Sign-ins", level: 2 }).waitFor();
await settled(page);
assert.equal(looks.length, 1, "each look is recorded, so there may be only one");
await shoot(page, folder, "sign-ins");
step("sign-ins of one mailbox, read once");

// --- it is recorded ---
await go("/audit-log");
for (const text of ["Searched for an email", "Looked at the sign-ins of a mailbox"]) {
  await page.getByRole("cell", { name: text }).first().waitFor();
}
step("both are in the audit log");

// --- lists and files ---
await go("/reports/unused");
await page.getByRole("combobox", { name: "Unused for how long" }).selectOption("180");
await settled(page);
assert.equal(await page.locator(`#content ${ERROR}`).count(), 0, "a time that is not known yet is no error");
for (const [path, first] of [["/reports/nearly-full", /address/i], ["/audit-log", /time/i]]) {
  await go(path);
  const waiting = page.waitForEvent("download");
  await button("Download as CSV").click();
  const file = readFileSync(await (await waiting).path(), "utf8");
  assert.match(file.split("\n")[0], first, `${path}: the file has no names of its columns`);
}
step("unused and nearly full mailboxes, and files of the lists");
await close();
await browser.finish();

// --- resellers search from the page of a mailbox only ---
const theirs = await open(RESELLER);
const { page: other, close: end } = await theirs.as("reseller");
await other.goto(`${RESELLER}/mailboxes`);
await settled(other);
assert.equal(await other.locator("aside").getByRole("link", { name: "Find an email", includeHidden: true }).count(), 0);
await other.locator("#content table a[href^='/mailboxes/']").first().click();
await settled(other);
await other.locator("[data-slot=tabs]").getByRole("link", { name: "Find an email" }).click();
assert.equal(await other.getByLabel(/^Address in your company/).count(), 0, "a reseller may look for any address");
await end();
await theirs.finish();
step("a reseller searches in one mailbox at a time");
