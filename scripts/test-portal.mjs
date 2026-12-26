// Walks through the portal's sign-in in a real browser against the running
// development environment, with emails from Mailpit. Needs Playwright:
//   node scripts/test-portal.mjs [folder for screenshots]
// Creates its own administrator and blocks it again at the end.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHmac, randomUUID } from "node:crypto";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)("playwright");
const folder = process.argv[2];
const PORTAL = process.env.PORTAL ?? "http://localhost:3000";
const MAILPIT = process.env.MAILPIT ?? "http://127.0.0.1:8025";
const email = `portal-${randomUUID().slice(0, 8)}@platform.test`;
const FIRST = "orbit-lantern-violet-42";
const SECOND = "quartz-meadow-tangent-9";

const compose = (...args) =>
  execFileSync(
    "docker",
    ["compose", ...args],
    { cwd: new URL("..", import.meta.url), encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] },
  );
const step = (text) => console.log(`ok    ${text}`);

/** RFC 6238; `steps` moves to a neighbouring code, because each works once. */
function totp(secret, steps = 0) {
  const bits = [...secret.replaceAll(" ", "")]
    .map((c) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(c).toString(2).padStart(5, "0"))
    .join("");
  const key = Buffer.from(bits.match(/.{8}/g).map((byte) => parseInt(byte, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + steps));
  const hash = createHmac("sha1", key).update(counter).digest();
  const number = hash.readUInt32BE(hash[19] & 15) & 0x7fffffff;
  return String(number % 1_000_000).padStart(6, "0");
}

async function latestEmail(subject) {
  for (let i = 0; i < 40; i++) {
    const query = encodeURIComponent(`to:${email} subject:"${subject}"`);
    const { messages } = await (await fetch(`${MAILPIT}/api/v1/search?query=${query}`)).json();
    if (messages.length > 0) {
      return (await (await fetch(`${MAILPIT}/api/v1/message/${messages[0].ID}`)).json()).Text;
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error(`no email "${subject}"`);
}

const browser = await chromium.launch();
const problems = [];
const watch = (page) => {
  page.setDefaultTimeout(10_000);
  page.on("pageerror", (error) => problems.push(`page error: ${error.message}`));
  page.on("console", (message) => {
    // The browser logs every 4xx answer; those are expected here.
    if (message.type() === "error" && !/Failed to load resource.*4\d\d/.test(message.text())) {
      problems.push(`console: ${message.text()}`);
    }
  });
  return page;
};
const context = await browser.newContext({ deviceScaleFactor: 2 });
const page = watch(await context.newPage());
const shot = async (name, target = page) => {
  if (!folder) return;
  for (const [mode, width] of [["light", 1280], ["dark", 390]]) {
    await target.emulateMedia({ colorScheme: mode, reducedMotion: "reduce" });
    await target.setViewportSize({ width, height: 844 });
    const overflow = await target.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    );
    // Colours fade to the new theme.
    await target.waitForTimeout(400);
    assert.equal(overflow, 0, `${name} scrolls sideways at ${width}px`);
    await target.screenshot({ path: `${folder}/${name}-${mode}.png`, fullPage: true });
  }
  await target.setViewportSize({ width: 1280, height: 844 });
};
const heading = (name, target = page) => target.getByRole("heading", { name }).waitFor();
const button = (name, target = page) => target.getByRole("button", { name, exact: true });

try {
  await page.goto(PORTAL);
  await heading("Sign in");
  step("the status page asks for a sign-in");

  const output = compose("exec", "-T", "api", "resellermail-api", "create-admin", email);
  const invitation = output.match(/http\S+#token=\S+/)[0];
  await page.goto(invitation);
  await shot("invitation");
  await page.getByLabel("New password").fill("password1234");
  await page.getByLabel("Repeat the password").fill("password1234");
  await button("Create account").click();
  await page.getByText("easy to guess").waitFor();
  await page.getByLabel("New password").fill(FIRST);
  await button("Create account").click();
  await page.getByText("The two passwords are different.").waitFor();
  await page.getByLabel("Repeat the password").fill(FIRST);
  await button("Create account").click();
  await page.getByText("Your account is ready.").waitFor();
  assert(!page.url().includes("token"), "the used token stays in the address");
  step("invitation link sets the password");

  // Keyboard only from here to the end of the sign-in.
  await page.getByRole("link", { name: "Sign in" }).focus();
  await page.keyboard.press("Enter");
  await heading("Sign in");
  await page.getByLabel("Email").waitFor();
  await page.keyboard.type(email);
  await page.keyboard.press("Tab");
  await page.keyboard.type("wrong-password-x");
  await page.keyboard.press("Enter");
  await page.getByText("The address or password is wrong.").waitFor();
  await shot("wrong-password");
  await page.keyboard.press("ControlOrMeta+A");
  await page.keyboard.type(FIRST);
  await page.keyboard.press("Enter");
  await heading("Set up two-step sign-in");
  await page.getByLabel("Code from the email").waitFor();
  await shot("mfa-email-code");
  const emailed = (await latestEmail("Your code to set up two-step sign-in")).match(/^\d{8}$/m)[0];
  await page.keyboard.type(emailed);
  await page.keyboard.press("Enter");
  await page.getByLabel("Code from the app").waitFor();
  await shot("mfa-setup");
  const secret = await page.locator("details code").textContent();
  await page.keyboard.type(totp(secret, -1));
  await page.keyboard.press("Enter");
  await heading("Save your recovery codes");
  await shot("recovery-codes");
  const codes = await page.locator("ul.font-mono li").allTextContents();
  assert.equal(codes.length, 10);
  for (const key of ["Tab", "Tab", "Space", "Tab", "Enter"]) await page.keyboard.press(key);
  await heading("Dashboard");
  // Alarms of this machine, such as a full disk, are not what is tested here.
  const alarms = "**/api/v1/service-alerts**";
  await page.context().route(alarms, async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...(await response.json()), data: [] } });
  });
  await page.locator("aside summary", { hasText: "Infrastructure" }).click();
  await page.locator("aside").getByRole("link", { name: "Status" }).click();
  await heading("System status");
  await page.getByText("All services are running").waitFor();
  // Not while a mail server is down, in maintenance or not checked. The answer is made up.
  for (const [state, title] of [["down", "1 mail server is down"], ["unknown", "1 mail server was not checked lately"], ["maintenance", "1 mail server is in maintenance"]]) {
    await page.route("**/api/v1/summary", async (route) => {
      const response = await route.fetch();
      const body = await response.json();
      body.data.mail_nodes = { up: 1, down: 0, unknown: 0, maintenance: 0, new: 0, [state]: 1 };
      await route.fulfill({ response, json: body });
    });
    await button("Check again").click();
    await page.getByRole("status").getByText(title).waitFor();
    assert.equal(await page.getByText("All services are running").count(), 0, state);
    await page.unrouteAll();
  }
  await button("Check again").click();
  await page.getByText("All services are running").waitFor();
  await page.context().unroute(alarms);
  await shot("status");
  step("sign-in with password and setup of two-step sign-in, keyboard only");

  const stored = await page.evaluate(() => JSON.stringify([localStorage, sessionStorage, document.cookie]));
  assert.equal(stored, '[{},{},""]', "a token is readable by scripts");
  await page.reload();
  await heading("System status");
  step("a reload keeps the session, and no token is readable in the browser");

  const second = watch(await context.newPage());
  const third = watch(await context.newPage());
  await Promise.all([second.goto(`${PORTAL}/account/sessions`), third.goto(`${PORTAL}/status`), page.reload()]);
  await Promise.all([
    heading("My sessions", second),
    heading("System status", third),
    heading("System status"),
  ]);
  step("three tabs refresh at the same time");
  await second.locator("header [aria-haspopup=menu]").click();
  await second.getByRole("menuitem", { name: "Sign out" }).click();
  await Promise.all([heading("Sign in", second), heading("Sign in", third), heading("Sign in")]);
  await Promise.all([second.close(), third.close()]);
  step("signing out in one tab signs out the others");

  const signIn = async (target, password, code) => {
    await target.goto(`${PORTAL}/sign-in?next=/account/sessions`);
    await target.getByLabel("Email").fill(email);
    await target.getByLabel("Password").fill(password);
    await button("Sign in", target).click();
    await heading("Two-step sign-in", target);
    if (code.includes("-")) await button("Use a recovery code", target).click();
    await target.getByLabel(/code/i).fill(code);
    await button("Continue", target).click();
  };
  await signIn(page, FIRST, totp(secret));
  await heading("My sessions");
  const phoneContext = await browser.newContext({ userAgent: "Mozilla/5.0 (iPhone) Safari/605" });
  const phone = watch(await phoneContext.newPage());
  await signIn(phone, FIRST, codes[0]);
  await heading("My sessions", phone);
  await latestEmail("A recovery code was used");
  await page.reload();
  await page.getByText("Safari on iOS").waitFor();
  await shot("sessions");
  await page.getByRole("button", { name: /End session of Safari on iOS/ }).click();
  await page.getByText("The session was ended.").waitFor();
  assert.equal(await page.getByText("Safari on iOS").count(), 0);
  await phone.reload();
  await heading("Sign in", phone);
  step("another device is listed and ended");

  await signIn(phone, FIRST, codes[1]);
  await heading("My sessions", phone);
  await page.reload();
  await page.getByRole("button", { name: "End all others" }).click();
  await page.getByText("Safari on iOS").waitFor({ state: "detached" });
  // This tab continues with the new tokens, also after a reload.
  await page.getByText("This device").waitFor();
  await page.reload();
  await heading("My sessions");
  await phone.reload();
  await heading("Sign in", phone);
  step("ending all others keeps this device signed in");

  await phone.goto(`${PORTAL}/sign-in`);
  await phone.getByRole("link", { name: "Forgot your password?" }).click();
  await heading("Forgot your password?", phone);
  await phone.getByLabel("Email").fill(email);
  await button("Send link", phone).click();
  await phone.getByText("If an account with this address exists").waitFor();
  const link = (await latestEmail("Reset your ResellerMail password")).match(/http\S+#token=\S+/)[0];
  await phone.goto(link);
  await phone.getByLabel("New password").fill(SECOND);
  await phone.getByLabel("Repeat the password").fill(SECOND);
  await button("Change password", phone).click();
  await phone.getByText("Your password was changed.").waitFor();
  await page.reload();
  await heading("Sign in");
  await latestEmail("Your ResellerMail password was changed");
  await signIn(page, SECOND, totp(secret, 1));
  await heading("My sessions");
  step("password reset by email ends every session, the new password works");

  await page.goto(`${PORTAL}/sign-in?next=https://example.com`);
  await heading("Dashboard");
  assert(page.url().startsWith(PORTAL));
  step("the return address cannot lead to another site");

  const year = new Date().getFullYear();
  const footer = page.locator("footer");
  assert.match(await footer.innerText(), new RegExp(`^© ${year} ResellerMail · v\\d+\\.\\d+\\.\\d+\\s+Developed by Altis Infonet Private Limited$`));
  const developer = footer.getByRole("link", { name: "Altis Infonet Private Limited" });
  assert.equal(await developer.getAttribute("href"), "https://www.altisinfonet.com");
  assert.equal(await page.locator("aside footer").count(), 0, "the footer belongs to the page, not to the menu");
  await page.setViewportSize({ width: 390, height: 844 });
  await button("Open menu").click();
  const drawer = page.getByRole("dialog", { name: "Menu" });
  await drawer.locator("summary", { hasText: "Infrastructure" }).click();
  await drawer.getByRole("link", { name: "Status" }).click();
  await heading("System status");
  await drawer.waitFor({ state: "hidden" });
  await button("Open menu").click();
  await page.keyboard.press("Escape");
  await drawer.waitFor({ state: "hidden" });
  step("footer with year, version and developer; menu on a phone");

  assert.deepEqual(problems, []);
  step("no script errors and no content security policy violations");
  console.log("All portal checks passed.");
} catch (error) {
  if (folder) await page.screenshot({ path: `${folder}/failure.png`, fullPage: true });
  console.error(problems.join("\n"));
  throw error;
} finally {
  await browser.close();
  compose(
    "exec", "-T", "postgres", "psql", "-U", "postgres", "-d", "resellermail_platform", "-qc",
    `UPDATE identity.users SET status = 'blocked' WHERE email = '${email}'`,
  );
}
