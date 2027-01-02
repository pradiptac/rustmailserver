// The notice about a false name in the unmodified webmail, in a real browser.
// Started by `scripts/test-rules.py webmail`, which also starts the webmail:
//   WHO PASSWORD WEBMAIL MAIL PORT  the mailbox, the addresses of both servers, and our port for the browser
//   PICTURES                        a folder for pictures, if somebody wants to see them
// Looks again after another key and without one. It asks for them on stdout and waits for a line.
// Needs Playwright, as scripts/test-webmail.mjs does.
import http from "node:http";
import { createRequire } from "node:module";
import { createInterface } from "node:readline";

const { chromium } = createRequire(import.meta.url)("playwright");
const { WHO, PASSWORD, WEBMAIL, MAIL, PORT } = process.env;
const OWN = `http://127.0.0.1:${PORT}`;
// What the proxy lets through, see CLOSED in apps/usage-worker/src/webmail.rs.
const OPEN = /^\/api\/admin\/(branding\/.*|policy|plugins\/resellermail-warning\/(bundle|bundle\/signature|config))$/;
const closed = new Set();

// One address for both, as the proxy of the platform gives them.
http.createServer((request, answer) => {
  const path = request.url.split("?")[0];
  const mail = /^\/(jmap|\.well-known\/jmap)(\/|$)/.test(path);
  if (/^\/+(admin|setup|connector|api\/(setup|metrics|connector|admin))(\/|$)/i.test(path) &&
      !(OPEN.test(path) && ["GET", "HEAD"].includes(request.method))) {
    closed.add(`${request.method} ${path}`);
    answer.writeHead(404);
    return answer.end();
  }
  const to = new URL(mail ? MAIL : WEBMAIL);
  const onward = http.request({ host: to.hostname, port: to.port, path: request.url, method: request.method,
    headers: { ...request.headers, host: `127.0.0.1:${PORT}`, "accept-encoding": "identity" } }, (found) => {
    const parts = [];
    found.on("data", (part) => parts.push(part));
    found.on("end", () => {
      let body = Buffer.concat(parts);
      const headers = { ...found.headers };
      if (mail && /json/.test(headers["content-type"] ?? "")) {
        body = Buffer.from(body.toString().replaceAll(/https?:\/\/mail\.\w+\.test(:\d+)?/g, OWN)
          .replaceAll(/wss?:\/\/mail\.\w+\.test(:\d+)?/g, OWN.replace("http", "ws")));
        delete headers["content-length"];
        delete headers["transfer-encoding"];
      }
      answer.writeHead(found.statusCode, headers);
      answer.end(body);
    });
  });
  onward.on("error", () => answer.destroy());
  request.pipe(onward);
}).listen(Number(PORT), "127.0.0.1");

const say = (what, value) => console.log(JSON.stringify([what, value]));
const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const browser = await chromium.launch({ args: ["--no-proxy-server"] });
const NOTICE = "This may be a false name";

async function look(page, name, narrow) {
  for (const [subject, what] of [["Please pay", "false name"], ["Your order", "another sender"]]) {
    await page.getByText(subject).first().click();
    await page.getByText(`Text of ${subject}`).first().waitFor({ timeout: 15000 }).catch(() => {});
    await page.getByText(NOTICE).first().waitFor({ timeout: what === "false name" ? 15000 : 3000 }).catch(() => {});
    say(`${name}: ${what}`, await page.getByText(NOTICE).first().isVisible().catch(() => false));
    if (process.env.PICTURES) await page.screenshot({ path: `${process.env.PICTURES}/${name}-${what}.png`.replaceAll(" ", "-") });
    if (narrow) { await page.goBack(); await page.waitForTimeout(1500); }
  }
}
let code = 0;
try {
  for (const [name, viewport] of [["phone", { width: 390, height: 800 }], ["wide", { width: 1300, height: 800 }]]) {
    const context = await browser.newContext({ viewport, locale: "en-US" });
    const page = await context.newPage();
    page.setDefaultTimeout(30000);
    await page.goto(`${OWN}/en/login?login_hint=${WHO}`);
    await page.locator("input[type=password]").fill(PASSWORD);
    await page.keyboard.press("Enter");
    await page.waitForURL(/mail\/folder/);
    await page.getByText("Got it").click({ timeout: 4000 }).catch(() => {});
    await look(page, name, name === "phone");
    if (name === "wide") {
      say("another key", "please");
      await lines.next();
      await page.reload();
      await look(page, "after another key", false);
      say("without a key", "please");
      await lines.next();
      await page.reload();
      await page.getByText("Please pay").first().click();
      await page.getByText("Text of Please pay").first().waitFor({ timeout: 15000 }).catch(() => {});
      say("without a key: the email is there", await page.getByText("Text of Please pay").first().isVisible().catch(() => false)
        || (await page.frames().reduce(async (found, frame) => (await found) || (await frame.content().catch(() => "")).includes("Text of Please pay"), false)));
    }
    await context.close();
  }
} catch (error) {
  say("error", String(error).slice(0, 400));
  code = 1;
}
say("closed", [...closed]);
await browser.close();
process.exit(code);
