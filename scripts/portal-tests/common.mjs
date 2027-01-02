// Shared by the tests of the three portals. They use the accounts that
// scripts/demo-data.py writes, and a real browser (Playwright).
import assert from "node:assert/strict";
import { createHmac, randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import path from "node:path";

const { chromium } = createRequire(import.meta.url)("playwright");
const root = path.join(import.meta.dirname, "../..");
const FILE = process.env.DEMO_ACCOUNTS ?? path.join(root, ".demo-accounts.json");
const STATES = path.join(tmpdir(), "resellermail-portal-tests");
export const API = process.env.API ?? "http://127.0.0.1:8000";
const MAILPIT = process.env.MAILPIT ?? "http://127.0.0.1:8025";

export { assert };
// How the tests know parts of the portals that have no role of their own. behaviour.mjs
// sees each of them appear, so that "there is no error" cannot pass because the mark is gone.
export const ERROR = "[data-slot=alert][data-tone=error]";
export const BUSY = "[data-slot=spinner]";
export const WINDOW = "[data-slot=dialog]";
export const NOTICES = "[data-slot=notices]";
/** The search of the header: opens it, types, and gives the window with what it finds. */
export async function find(page, text) {
  await page.locator("header [data-slot=search]").click();
  const box = page.getByRole("dialog", { name: "Search" });
  await box.getByRole("combobox").fill(text);
  await box.getByRole("status").getByText("Searching").waitFor({ state: "detached" });
  return box;
}
export const accounts = () => JSON.parse(readFileSync(FILE, "utf8"));
export const step = (text) => console.log(`ok    ${text}`);
/** For names that no other run has. */
export const unique = () => randomUUID().slice(0, 8);

/** RFC 6238 */
export function totp(secret) {
  const bits = [...secret.replaceAll(" ", "")]
    .map((c) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(c).toString(2).padStart(5, "0"))
    .join("");
  const key = Buffer.from(bits.match(/.{8}/g).map((byte) => parseInt(byte, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000)));
  const hash = createHmac("sha1", key).update(counter).digest();
  const number = hash.readUInt32BE(hash[19] & 15) & 0x7fffffff;
  return String(number % 1_000_000).padStart(6, "0");
}

/** A code that was not used yet: each works once in its 30 seconds. */
export async function freshCode(name) {
  mkdirSync(STATES, { recursive: true });
  const file = path.join(STATES, `${name}.step`);
  const now = () => Math.floor(Date.now() / 30_000);
  const last = Math.max(
    existsSync(file) ? Number(readFileSync(file, "utf8")) : 0,
    accounts()[name].step ?? 0,
  );
  while (now() <= last) await new Promise((resolve) => setTimeout(resolve, 500));
  writeFileSync(file, String(now()));
  return totp(accounts()[name].secret);
}

/**
 * Some changes need the own password once more. `answer` is what the API said to one without it;
 * gives what to send as `confirm`, or nothing if the answer is about something else.
 */
export async function proof(name, { status, error }) {
  if (status !== 403 || error?.code !== "CONFIRMATION_NEEDED") return undefined;
  return { password: accounts()[name].password, ...(error.fields?.code ? { code: await freshCode(name) } : {}) };
}

/** Two-step sign-in begins with a code from an email. */
export async function enterEmailCode(page, address) {
  const code = (await latestEmail(address, "Your code to set up two-step sign-in")).match(/^\d{8}$/m)[0];
  await page.getByLabel("Code from the email").fill(code);
  await page.getByRole("button", { name: "Continue", exact: true }).click();
}

/** First sign-in of a demo account whose role needs a second factor: its key is kept with the accounts. */
async function setUp(page, name) {
  await enterEmailCode(page, accounts()[name].email);
  const secret = (await page.locator("details code").textContent()).replaceAll(" ", "");
  writeFileSync(FILE, JSON.stringify({ ...accounts(), [name]: { ...accounts()[name], secret } }, null, 2));
  await page.getByLabel("Code from the app").fill(await freshCode(name));
  await page.getByRole("button", { name: "Turn on" }).click();
  await page.getByRole("heading", { name: "Save your recovery codes" }).waitFor();
  await page.getByRole("checkbox").check();
  await page.getByRole("button", { name: "Continue", exact: true }).click();
}

/** Text of the newest email to an address, with this subject if one is given. */
export async function latestEmail(to, subject) {
  for (let i = 0; i < 40; i++) {
    const query = encodeURIComponent(`to:${to}${subject ? ` subject:"${subject}"` : ""}`);
    const { messages } = await (await fetch(`${MAILPIT}/api/v1/search?query=${query}`)).json();
    if (messages.length > 0) {
      return (await (await fetch(`${MAILPIT}/api/v1/message/${messages[0].ID}`)).json()).Text;
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error(`no email "${subject ?? ""}" to ${to}`);
}

/**
 * Opens a browser for one portal. `problems` collects script errors and
 * violations of the security policy; `finish` fails if there were any.
 */
export async function open(portal) {
  // HOSTS="MAP localhost:3000 127.0.0.1:3310" tests portals that run elsewhere under the
  // addresses that the API knows.
  const { HOSTS } = process.env;
  const browser = await chromium.launch({ args: HOSTS ? [`--host-resolver-rules=${HOSTS}`] : [] });
  // Pictures of all open pages if the test fails, where it keeps its others.
  process.once("uncaughtException", async (error) => {
    console.error(error);
    const pages = browser.contexts().flatMap((context) => context.pages());
    for (const [i, page] of pages.entries()) {
      console.error(page.url());
      if (process.argv[2]) await page.screenshot({ path: path.join(process.argv[2], `failure-${i}.png`) }).catch(() => undefined);
    }
    process.exit(1);
  });
  const problems = [];
  const watch = (page) => {
    page.setDefaultTimeout(20_000);
    page.on("pageerror", (error) => problems.push(`${page.url()}: ${error.message}`));
    page.on("console", (message) => {
      // The browser logs every refused call itself; `visit` looks at those.
      if (message.type() === "error" && !/^Failed to load resource/.test(message.text())) {
        problems.push(`${page.url()}: ${message.text()}`);
      }
    });
    page.on("response", (response) => {
      if (response.status() >= 500) problems.push(`${response.status()} ${response.url()}`);
    });
    return page;
  };

  /**
   * Where the API wants the own password once more, it gets it, so that no test has to know which
   * of its steps is the first one. The window that asks for it has a test of its own, sign-in-rules.mjs.
   */
  const confirms = async (context, name) => {
    await context.exposeFunction("ownProof", async (code) => ({ password: accounts()[name].password, ...(code ? { code: await freshCode(name) } : {}) }));
    await context.addInitScript(() => {
      const plain = window.fetch;
      window.fetch = async (where, how) => {
        const response = await plain(where, how);
        if (response.status !== 403) return response;
        const { error } = await response.clone().json().catch(() => ({}));
        if (error?.code !== "CONFIRMATION_NEEDED") return response;
        const body = { ...(how.body ? JSON.parse(how.body) : {}), confirm: await window.ownProof(Boolean(error.fields?.code)) };
        return plain(where, { ...how, headers: { ...how.headers, "Content-Type": "application/json" }, body: JSON.stringify(body) });
      };
    });
  };

  /** A signed-in page. The session is kept between runs, because codes are scarce. */
  async function as(name, { size = { width: 1280, height: 844 }, scheme = "light", asked = false } = {}) {
    mkdirSync(STATES, { recursive: true });
    const file = path.join(STATES, `${name}-${new URL(portal).host.replace(":", "-")}.json`);
    const context = await browser.newContext({
      viewport: size,
      colorScheme: scheme,
      reducedMotion: "reduce",
      // SCALE=2 makes pictures for people.
      deviceScaleFactor: Number(process.env.SCALE ?? 1),
      storageState: existsSync(file) ? file : undefined,
    });
    // `asked`: the test answers the window itself.
    if (!asked) await confirms(context, name);
    const page = watch(await context.newPage());
    await page.goto(portal);
    const inside = page.locator("#content");
    const outside = page.getByRole("heading", { name: "Sign in" });
    await inside.or(outside).first().waitFor({ timeout: 60_000 });
    if (await outside.isVisible()) {
      const { email, password } = accounts()[name];
      await page.getByLabel("Email").fill(email);
      await page.getByLabel("Password").fill(password);
      await page.getByRole("button", { name: "Sign in", exact: true }).click();
      const code = page.getByLabel(/^Code/);
      await inside.or(code).first().waitFor({ timeout: 60_000 });
      if (await page.getByLabel("Code from the email").isVisible()) await setUp(page, name);
      else if (await code.isVisible()) {
        const wrong = page.locator(ERROR);
        for (let attempt = 0; ; attempt++) {
          await code.fill(await freshCode(name));
          await page.getByRole("button", { name: "Continue", exact: true }).click();
          await inside.or(wrong).first().waitFor();
          // Somebody else may have used the code of this half minute.
          if ((await inside.isVisible()) || attempt === 3) break;
        }
      }
      await inside.waitFor({ timeout: 60_000 });
    }
    // The cookie is exchanged with every new page, so the last one is kept.
    const keep = () => context.storageState({ path: file });
    await keep();
    return { page, context, close: async () => { await keep(); await context.close(); } };
  }

  return {
    browser,
    problems,
    watch,
    as,
    async finish() {
      await browser.close();
      assert.deepEqual(problems, []);
      step("no script errors, no server errors, no violations of the security policy");
    },
  };
}

/** Removes the kept sessions, for example after a password was changed. */
export const forget = () => rmSync(STATES, { recursive: true, force: true });

/** Each opened page renews the sign-in, and the API allows 120 of that in a minute from one address. */
export const tooOften = (response) => response.status() === 429 && response.url().endsWith("/auth/refresh");

/** Waits until nothing is loading any more. */
export async function settled(page) {
  const title = page.locator("#content h1").first();
  const limited = page.getByText("Too many attempts.");
  for (let attempt = 0; attempt < 10; attempt++) {
    await title.or(limited).first().waitFor();
    if (!(await limited.isVisible())) break;
    await page.waitForTimeout(6000);
    await page.getByRole("button", { name: "Try again" }).click();
  }
  await title.waitFor();
  await page.waitForFunction(
    (busy) => !document.querySelector(`#content ${busy}`),
    BUSY,
    { timeout: 30_000 },
  );
}

/** The page does not scroll sideways at this width. */
export async function fits(page) {
  const before = page.viewportSize();
  // A phone, a tablet, and just wide enough for the menu.
  for (const width of [390, 700, 1024]) {
    await page.setViewportSize({ width, height: 844 });
    await page.waitForTimeout(100);
    const over = await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    );
    assert.equal(over, 0, `${page.url()} scrolls sideways at ${width} px`);
  }
  if (before) await page.setViewportSize(before);
}

/** Everything the menu of this person shows: [name, address]. */
export async function menuEntries(page) {
  return page
    .locator("aside a[href^='/']")
    .evaluateAll((links) =>
      links
        .filter((link) => link.closest("ul"))
        .map((link) => [link.textContent.trim(), link.getAttribute("href")]),
    );
}

/**
 * Opens every entry of the menu: a title, no refusal, no error, no sideways
 * scrolling on a phone. Gives the names of the entries.
 */
export async function walkMenu(page, portal) {
  const entries = await menuEntries(page);
  assert(entries.length > 0, "the menu is empty");
  for (const [name, address] of entries) {
    const refused = [];
    const listen = (response) => {
      // A new system cannot know yet who signed in 30 days ago. The page says so, and says it without an error.
      const notKnownYet = response.status() === 422 && response.url().includes("unused_since=");
      if (response.url().includes("/api/") && response.status() >= 400 && !tooOften(response) && !notKnownYet) {
        refused.push(`${response.status()} ${response.url()}`);
      }
    };
    page.on("response", listen);
    await page.goto(new URL(address, portal).href);
    await settled(page);
    page.off("response", listen);
    assert.deepEqual(refused, [], `${name} (${address}) asks for something it does not get`);
    const alerts = await page.locator(`#content ${ERROR}`).allInnerTexts();
    assert.deepEqual(alerts, [], `${name} (${address}) shows an error`);
    await fits(page);
  }
  return entries.map(([name]) => name);
}

/** Both looks of a page, for people to look at. Does nothing without a folder. */
export async function shoot(page, folder, name) {
  if (!folder) return;
  mkdirSync(folder, { recursive: true });
  const before = page.viewportSize();
  for (const [scheme, width] of [["light", 1280], ["dark", 390]]) {
    await page.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
    await page.setViewportSize({ width, height: 844 });
    // Colours fade to the new theme.
    await page.waitForTimeout(400);
    await page.screenshot({ path: path.join(folder, `${name}-${scheme}.png`), fullPage: true });
  }
  await page.emulateMedia({ colorScheme: "light" });
  if (before) await page.setViewportSize(before);
}
