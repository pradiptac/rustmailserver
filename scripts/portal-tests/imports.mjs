// The import of old mail in a real browser, with the accounts of scripts/demo-data.py:
//   node scripts/portal-tests/imports.mjs [folder for screenshots]
// Asks for a server that does not exist, so no mail is copied: that is the task of the
// tests of the worker. Here people see every step, and no password stays behind.
import { assert, fits, open, settled, shoot, step, unique, WINDOW } from "./common.mjs";

const BRANDED = process.env.BRANDED ?? "http://bluewave.localhost:3002";
const RESELLER = process.env.RESELLER ?? "http://localhost:3001";
const ADMIN = process.env.ADMIN ?? "http://localhost:3000";
const DOMAIN = "northwind-demo.example";
const SECRET = `old-${unique()}-password`;
const folder = process.argv[2];

const browser = await open(BRANDED);
const { page, close } = await browser.as("customer");
const button = (name, inside = page) => inside.getByRole("button", { name, exact: true });
const go = async (path) => {
  await page.goto(BRANDED + path);
  await settled(page);
};
/** Nothing of the old password in the page, its address or what the browser keeps. */
const nothingKept = async (where) =>
  assert.equal(await page.evaluate((secret) =>
    [location.href, document.documentElement.outerHTML, JSON.stringify(localStorage), JSON.stringify(sessionStorage), JSON.stringify(history.state),
      ...[...document.querySelectorAll("input")].map((input) => input.value)].some((text) => text.includes(secret)), SECRET), false, `the old password is still there: ${where}`);

// --- the providers and their steps ---
await go("/imports");
await page.getByRole("link", { name: "New import" }).click();
await page.getByRole("heading", { name: "New import", level: 1 }).waitFor();
await settled(page);
for (const name of [/^Google/, /^Microsoft 365/, /^Zoho/, /^GoDaddy/, /IMAP/, /POP3/]) {
  assert.equal(await page.getByRole("radio", { name }).count(), 1, `the provider ${name} is missing or there twice`);
}
await page.getByRole("radio", { name: /^Google/ }).check({ force: true });
assert(await page.locator("#content ol li").count() > 2, "the steps for Google are missing");
await fits(page);
step("providers with their steps");

// --- set up ---
await page.getByLabel("Your domain").selectOption({ label: DOMAIN });
await page.getByRole("radio", { name: /IMAP/ }).check({ force: true });
await page.getByLabel("Server for incoming mail").fill("imap.nobody.invalid");
const old = page.locator("#content input[type=password]");
await old.first().waitFor();
await old.first().fill(SECRET);
await shoot(page, folder, "import-new");
await button("Check the sign-ins").click();
await page.waitForURL(/\/imports\/[0-9a-f-]{36}$/);
await page.getByRole("heading", { name: `Old mail for ${DOMAIN}`, level: 1 }).waitFor();
await settled(page);
await nothingKept("the page after sending");
await page.goBack();
await settled(page);
await nothingKept("the way back");
await page.goForward();
await settled(page);
const address = page.url();
step("an import is set up, and the old password is nowhere in the browser");

// --- what it needs ---
const boxes = page.getByRole("region", { name: "Mailboxes of the import" });
await boxes.waitFor();
assert.equal(await button("Start the import").count(), 0, "it starts without one sign-in that works");
await button("Change the server").click();
const host = page.locator(WINDOW).getByLabel("Server for incoming mail");
assert.equal(await host.inputValue(), "imap.nobody.invalid", "the present server is not shown");
await host.fill("https://pop.nobody.invalid/");
await page.locator(WINDOW).getByLabel("Kind").selectOption("pop3");
await button("Save and check").click();
await page.locator(WINDOW).waitFor({ state: "detached" });
await page.getByText("pop.nobody.invalid, port 995, POP3").first().waitFor();
assert.equal(page.url(), address, "another server makes another import");
await boxes.getByRole("button", { name: /^(Change(?! server)|Enter again)/ }).first().click();
const field = page.locator(`${WINDOW} input[type=password]`);
assert.equal(await field.inputValue(), "", "an old password is shown again");
await page.keyboard.press("Escape");
await page.locator(WINDOW).waitFor({ state: "detached" });
await shoot(page, folder, "import-checking");
step("what is missing can be corrected, and a password is never shown again");

// --- stop ---
await page.goto(address);
await settled(page);
await button("Stop").first().click();
await button("Stop import").click();
await page.getByText("This import was stopped.").waitFor();
assert.equal(await button("Stop").count(), 0, "a stopped import can be stopped again");
await go("/imports?status=stopped");
await page.getByRole("link", { name: DOMAIN }).first().waitFor();
step("stopped after a question, and it stays in the list");

await close();
await browser.finish();

// The others see the same import, with the name of the customer.
for (const [who, portal] of [["reseller", RESELLER], ["admin", ADMIN]]) {
  const theirs = await open(portal);
  const { page: list, close: end } = await theirs.as(who);
  await list.goto(`${portal}/imports`);
  await settled(list);
  await list.getByRole("table").getByRole("columnheader", { name: "Customer" }).waitFor();
  if (who === "admin") {
    await list.getByText(/^Imports are running|gives no sign of life|^All imports of old mail are stopped/).first().waitFor();
    const stop = list.getByRole("button", { name: "Stop all imports" });
    if (await stop.count()) {
      await stop.click();
      await list.getByLabel("Reason").waitFor();
      await list.keyboard.press("Escape");
    }
  }
  await fits(list);
  await shoot(list, folder, `imports-${who}`);
  await end();
  await theirs.finish();
  step(`${who}: imports of all customers`);
}
