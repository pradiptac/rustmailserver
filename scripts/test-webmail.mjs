// The webmail in a real browser against the running development environment, and
// what its address lets through. Needs Playwright:
//   node scripts/test-webmail.mjs [folder for screenshots]
//   ONLY=people,borders,bans,brands,nodes,twoSteps runs some parts.
// `nodes` needs two mail servers: scripts/dev-up.sh --nodes 2
// Creates its own customer and administrator, and removes and blocks them.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHmac, randomInt, randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { request } from "node:http";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)("playwright");
const folder = process.argv[2];
const PASSWORD = "orbit-lantern-violet-42";
const RUN = randomUUID().slice(0, 8);
const ANNA = `anna@w${RUN}.example`;
const BEN = `ben@w${RUN}.example`;
const EVE = `eve@x${RUN}.example`;
// On the second mail server, and on a domain that moves there.
const CARA = `cara@y${RUN}.example`;
const FAY = `fay@v${RUN}.example`;

const docker = (...args) =>
  execFileSync("docker", args, {
    cwd: new URL("..", import.meta.url),
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
  });
const compose = (...args) =>
  docker("compose", ...args);
const port = (service, inside) => compose("port", service, String(inside)).trim().split(":").pop();
const sql = (text) =>
  compose("exec", "-T", "postgres", "psql", "-U", "postgres", "-d", "resellermail_platform",
    "-v", "ON_ERROR_STOP=1", "-tAc", text).trim();
const step = (text) => console.log(`ok    ${text}`);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function until(what, check, seconds = 60) {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(400)) {
    const value = await check();
    if (value) return value;
  }
  throw new Error(`no result in ${seconds} s: ${what}`);
}

const API = `http://127.0.0.1:${port("api", 8000)}/api/v1`;
const PROXY = Number(port("proxy", 8080));
const HOST = `webmail.localhost:${PROXY}`;
const WEBMAIL = `http://${HOST}`;

let token;
async function call(method, path, body, status = 200) {
  const reply = await fetch(API + path, {
    method,
    headers: {
      ...(body && { "content-type": "application/json" }),
      ...(token && { authorization: `Bearer ${token}` }),
    },
    body: body && JSON.stringify(body),
  });
  const text = await reply.text();
  if (reply.status === 403 && text.includes("CONFIRMATION_NEEDED")) {
    sql("UPDATE identity.user_sessions SET confirmed_at = now() WHERE revoked_at IS NULL");
    return call(method, path, body, status);
  }
  assert.equal(reply.status, status, `${method} ${path}: ${text}`);
  return text ? JSON.parse(text).data : undefined;
}

function totp(secret) {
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

const admin = `webmail-${RUN}@platform.test`;
async function signIn() {
  const output = compose("exec", "-T", "api", "resellermail-api", "create-admin", admin);
  const link = output.match(/#token=(\S+)/)[1];
  await call("POST", "/auth/invitation/accept", { token: link, password: PASSWORD }, 204);
  token = (await call("POST", "/auth/login", { email: admin, password: PASSWORD })).access_token;
  const setup = compose("exec", "-T", "api", "resellermail-api", "mfa-setup-code", admin);
  const { secret } = await call("POST", "/me/mfa/setup", { email_code: setup.trim().split("\n").at(-1) });
  token = (await call("POST", "/me/mfa/confirm", { code: totp(secret) })).sign_in.access_token;
}

const settled = (id) =>
  until("change on the server", async () => {
    const mailbox = await call("GET", `/mailboxes/${id}`);
    return !mailbox.pending && mailbox;
  });

async function makeMailbox(address, node = "node01") {
  const name = address.split("@")[1];
  if (sql(`SELECT count(*) FROM mail.domains WHERE name = '${name}'`) === "0") {
    const { id } = await call("POST", "/domains", { customer, name }, 201);
    // The domain does not exist, so nobody can prove or check anything.
    sql(`UPDATE mail.domains SET status = 'verified', verified_at = now(), next_run_at = now(),
         leased_until = NULL, sending_since = now(),
         mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = '${node}') WHERE id = '${id}'`);
    await until("domain", async () => (await call("GET", `/domains/${id}`)).status === "active");
  }
  const { id } = await call("POST", "/mailboxes", { address, password: PASSWORD }, 202);
  await settled(id);
  return id;
}

/** A request that no browser would send: any path and any host. */
function raw(path, { user, password = PASSWORD, method = "GET", body, headers = {} } = {}) {
  return new Promise((resolve, reject) => {
    const all = { host: HOST, ...headers };
    if (user) all.authorization = `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}`;
    if (body) all["content-type"] ??= "application/json";
    const sent = request({ host: "127.0.0.1", port: PROXY, path, method, headers: all }, (reply) => {
      const parts = [];
      reply.on("data", (part) => parts.push(part));
      reply.on("end", () =>
        resolve({
          status: reply.statusCode,
          headers: reply.headers,
          text: Buffer.concat(parts).toString(),
        }),
      );
    });
    sent.on("error", reject);
    sent.end(body);
  });
}

const MAIL = "urn:ietf:params:jmap:mail";
const accountOf = async (user) =>
  JSON.parse((await raw("/jmap/session", { user })).text).primaryAccounts[MAIL];
async function jmap(user, method, args) {
  const using = [MAIL, "core", "submission", "vacationresponse", "principals"].map((name) =>
    name.startsWith("urn:") ? name : `urn:ietf:params:jmap:${name}`,
  );
  const body = { using: [...using, "urn:stalwart:jmap"], methodCalls: [[method, args, "0"]] };
  const { text } = await raw("/jmap/", { user, method: "POST", body: JSON.stringify(body) });
  const [name, result] = JSON.parse(text).methodResponses[0];
  return name === "error" ? { error: result.type } : result;
}
async function subjects(user) {
  const accountId = await accountOf(user);
  const { ids } = await jmap(user, "Email/query", { accountId });
  const { list } = await jmap(user, "Email/get", { accountId, ids, properties: ["subject"] });
  return list.map((email) => email.subject);
}

const browser = await chromium.launch({ args: ["--no-proxy-server"] });
const hosts = new Set();
async function open(address, origin = WEBMAIL, code) {
  const context = await browser.newContext({
    viewport: { width: 1400, height: 1000 },
    locale: "en-US",
  });
  const page = await context.newPage();
  page.setDefaultTimeout(30_000);
  page.on("request", (sent) => hosts.add(new URL(sent.url()).host));
  await page.goto(`${origin}/en/login?login_hint=${address}`);
  await page.locator("input[type=password]").fill(PASSWORD);
  await page.keyboard.press("Enter");
  if (code) {
    await page.locator("input[autocomplete=one-time-code]").first().fill(code());
    await page.keyboard.press("Enter");
  }
  await page.waitForURL(/mail\/folder/);
  const hint = page.getByText("Got it");
  await hint.click({ timeout: 4000 }).catch(() => {});
  return page;
}
const shot = (page, name) => folder && page.screenshot({ path: `${folder}/webmail-${name}.png` });

async function write(page, to, subject) {
  await page.locator('button:has-text("Compose")').first().click();
  await page.locator('input[placeholder^="Recipient"], input[aria-label^="Recipient"]').first().fill(to);
  await page.keyboard.press("Enter");
  await page.locator('input[placeholder="Subject"]').first().fill(subject);
  await page.locator("[contenteditable=true]").first().click();
  await page.keyboard.type("Written in the browser.");
  await shot(page, "compose");
  await page.locator('button:has-text("Send")').first().click();
}

async function people() {
  const page = await open(ANNA);
  await shot(page, "inbox");
  await write(page, BEN, "From the browser");
  await until("mail to Ben", async () => (await subjects(BEN)).includes("From the browser"));
  step("sign in and send in the browser");

  const other = await open(BEN);
  await write(other, ANNA, "Back to Anna");
  await page.getByText("Back to Anna").first().waitFor({ timeout: 60_000 });
  step("new mail appears without reloading the page");
  await page.getByText("Back to Anna").first().click();
  await page.getByText("Written in the browser.").first().waitFor();
  await shot(page, "read");

  await page.goto(`${WEBMAIL}/en/settings/vacation`);
  await page.locator("main button[role=switch]").first().click();
  await page.locator('input[placeholder="Out of Office"]').fill("Away until Monday");
  await page.locator("main [contenteditable=true], main textarea").first().click();
  await page.keyboard.type("I am away.");
  const accountId = await accountOf(ANNA);
  await until("autoresponder", async () => {
    const { list } = await jmap(ANNA, "VacationResponse/get", { accountId, ids: null });
    return list[0]?.isEnabled && list[0].subject === "Away until Monday";
  });
  await write(other, ANNA, "Are you there?");
  await until("the answer", async () =>
    (await subjects(BEN)).some((subject) => subject.includes("Away until Monday")),
  );
  step("the autoresponder answers");
  await page.getByText("About", { exact: true }).first().click();
  await page.locator('a[href^="https://github.com/bulwarkmail/webmail/"]').waitFor();
  await shot(page, "about");
  step("the webmail links to its source code");
  assert.deepEqual([...hosts], [HOST]);
  step("the browser talks to the address of the webmail only");

  // Sending off covers the webmail; the page itself stays usable.
  await call("PATCH", `/mailboxes/${ids[ANNA]}`, { allowed: { sending: false, imap: false } });
  await settled(ids[ANNA]);
  const { list } = await jmap(ANNA, "Identity/get", { accountId, ids: null });
  const refused = await jmap(ANNA, "EmailSubmission/set", {
    accountId,
    create: { a: { identityId: list?.[0]?.id ?? "a", emailId: "a" } },
  });
  assert.equal(refused.error, "forbidden", JSON.stringify(refused));
  assert((await subjects(ANNA)).includes("Back to Anna"));
  step("sending switched off covers the webmail, IMAP switched off does not");
}

/** What the owner does on the page "Security of my mailbox", with a link of the administrator. */
async function secondStep(address) {
  const { security_link } = await call("POST", `/mailboxes/${ids[address]}/two-step/link`, { link: true }, 202);
  let cookie;
  const page = async (path, body) => {
    const reply = await fetch(`${API}/mailbox-security${path}`, {
      method: "POST",
      headers: { "content-type": "application/json", ...(cookie && { cookie }) },
      body: JSON.stringify(body),
    });
    const text = await reply.text();
    assert.equal(reply.status, 200, `${path}: ${text}`);
    cookie = reply.headers.get("set-cookie")?.split(";")[0] ?? cookie;
    return JSON.parse(text).data;
  };
  await page("/open", { token: security_link.split("#token=")[1], password: PASSWORD });
  const { secret } = await page("/two-step/begin", { password: PASSWORD });
  await page("/two-step/confirm", { code: totp(secret) });
  // A code is good once.
  await sleep(30_000 - (Date.now() % 30_000));
  return secret;
}

/** Mail users switch on two-step sign-in themselves. The webmail then works with tokens. */
async function twoSteps() {
  const past = await jmap(BEN, "x:AccountPassword/set", {
    accountId: await accountOf(BEN),
    update: { singleton: { currentSecret: PASSWORD, secret: `${PASSWORD}-new` } },
  });
  assert.equal(past.error, "forbidden", "an open webmail cannot change the password");
  const secret = await secondStep(BEN);
  assert.equal((await raw("/jmap/session", { user: BEN })).status, 402);
  // Without an app or the phone, "Help" under the form is the way on.
  const lost = await browser.newPage();
  await lost.goto(`${WEBMAIL}/en/login?login_hint=${BEN}`);
  await lost.locator("input[type=password]").fill(PASSWORD);
  await lost.keyboard.press("Enter");
  await lost.locator("input[autocomplete=one-time-code]").first().waitFor();
  await shot(lost, "code");
  const help = await lost.getByRole("link", { name: /^Help/ }).getAttribute("href");
  // Where the link in the settings leads, too.
  assert.equal((await raw("/mailbox-security")).headers.location, help);
  assert.match(help, /\/mailbox\/security$/);
  const forgot = await lost.getByRole("link", { name: "Forgot your password?" }).getAttribute("href");
  await lost.goto(help);
  await lost.getByRole("button", { name: "Lost your phone? Use a recovery code" }).waitFor();
  await lost.goto(forgot);
  await lost.getByRole("link", { name: "Security of my mailbox" }).waitFor();
  await lost.close();
  step("while the webmail asks for a code, two links lead on without the phone");
  const page = await open(BEN, WEBMAIL, () => totp(secret));
  await page.reload();
  await page.locator('button:has-text("Compose")').first().waitFor();
  assert.match(page.url(), /mail\/folder/);
  await shot(page, "two-steps");
  await page.context().close();
  // This browser has a private address, as our own programs, so the list leaves it empty.
  // `bans` looks at public ones.
  await until("the sign-in in the list", async () => {
    await sleep(2500); // the API answers only so many of these questions a minute
    const { sign_ins } = await call("GET", `/mailboxes/${ids[BEN]}/sign-ins`);
    const found = sign_ins.filter(({ way, address }) => way === "webmail" && !address);
    return ["ok", "code_missing"].every((result) => found.some((one) => one.result === result));
  });
  step("two-step sign-in: with a code, and still signed in after a reload");
}

async function borders() {
  const [own, same, foreign] = [await accountOf(ANNA), await accountOf(BEN), await accountOf(EVE)];
  for (const accountId of [same, foreign]) {
    for (const method of ["Mailbox/get", "Email/get", "Identity/get", "VacationResponse/get",
      "x:AppPassword/get", "x:MailRule/get", "x:AccountPassword/get"]) {
      const { error } = await jmap(ANNA, method, { accountId, ids: null });
      assert.equal(error, "accountNotFound", method);
    }
    const found = await jmap(ANNA, "Principal/get", { accountId: own, ids: [accountId] });
    assert.deepEqual(found.list ?? [], [], "Principal/get");
  }
  assert.equal((await jmap(ANNA, "Principal/query", { accountId: own })).error, "forbidden");
  step("other mailboxes are not reachable, nor their names");
  for (const object of ["Account", "Domain", "Role", "QueuedMessage", "NetworkListener", "Security",
    "BlockedIp", "AllowedIp", "Tracer", "Log", "SystemSettings", "MtaRoute", "DkimSignature", "Http"]) {
    for (const [action, args] of [["get", { ids: null }], ["set", { create: { a: {} } }]]) {
      const { error } = await jmap(ANNA, `x:${object}/${action}`, args);
      assert(["forbidden", "unknownMethod"].includes(error), `x:${object}/${action}: ${error}`);
    }
  }
  const more = { update: { [own]: { quotas: { maxDiskQuota: 1e12 } } } };
  assert.equal((await jmap(ANNA, "x:Account/set", more)).error, "forbidden");
  step("a mailbox password opens no management method");

  for (const path of ["/admin", "//admin", "/%61dmin", "/ADMIN", "/setup", "/api/setup/status",
    "/api/admin/config", "/api/%61dmin/config", "/api/admin/branding/../config", "/api/metrics",
    "/api/admin/plugins", "/api/admin/plugins/other/bundle", "/api/admin/plugins/resellermail-warning",
    "/api", "/api/schema", "/api/auth", "/auth/token", "/auth/register", "/account", "/metrics",
    "/healthz/live", "/.well-known/openid-configuration", "/jmap/../api/schema",
    "/jmap/%2e%2e/admin"]) {
    const { status } = await raw(path, { user: ANNA });
    assert.equal(status, 404, path);
  }
  for (const host of [`localhost:${PROXY}`, "127.0.0.1", "other.example", "unknown-mail.localhost"]) {
    assert.equal((await raw("/api/config", { headers: { host } })).status, 404, host);
  }
  const config = await raw("/api/config", { headers: { "x-forwarded-host": "other.example" } });
  const { jmapServers, sourceCodeUrl, allowCustomJmapEndpoint } = JSON.parse(config.text);
  assert.deepEqual(jmapServers.map(({ url }) => url), [WEBMAIL]);
  assert.equal(allowCustomJmapEndpoint, false);
  assert.match(sourceCodeUrl, /^https:\/\/github\.com\/bulwarkmail\/webmail\//);
  const wrong = await raw("/jmap/session", { user: ANNA, password: "wrong" });
  assert.equal(wrong.status, 401);
  assert.equal(wrong.headers["www-authenticate"], undefined);
  assert.match(wrong.headers["content-security-policy"], /sandbox/);
  step("nothing else of the mail server and of Bulwark is reachable, no other host answers");

  const size = 20 * 1024 * 1024;
  const headers = { "content-type": "application/octet-stream", "content-length": size };
  const sent = await raw(`/jmap/upload/${own}/`, {
    user: ANNA, method: "POST", body: Buffer.alloc(size, 7), headers,
  });
  assert.equal(JSON.parse(sent.text).size, size);
  step("an attachment of 20 MB passes");
}

/**
 * Bans one visitor and looks at all others. They have public addresses, as real ones: private
 * ones are those of our own programs, and the list of sign-ins leaves them out.
 */
async function bans() {
  const network = `webmail-visitors-${RUN}`;
  const name = compose("ps", "-q", "proxy").trim();
  docker("network", "create", "--internal", "--subnet", `${near}0/24`, network);
  try {
    docker("network", "connect", network, name);
    const { IPAddress } = JSON.parse(docker("inspect", name))[0].NetworkSettings.Networks[network];
    await guessing(network, IPAddress);
  } finally {
    try {
      docker("network", "disconnect", "-f", network, name);
    } finally {
      docker("network", "rm", network);
    }
  }
}

const near = "198.51.100.";

async function guessing(network, IPAddress) {
  // Somebody new: for an hour the mail server does not report the same password again.
  const visitor = `visitor@w${RUN}.example`;
  ids[visitor] = await makeMailbox(visitor);
  const image = JSON.parse(docker("inspect", compose("ps", "-q", "api").trim()))[0].Config.Image;
  const from = (address, script) =>
    docker("run", "--rm", "--network", network, "--ip", address, "--entrypoint", "sh", image, "-c", script).trim();
  const curl = `curl -s -o /dev/null -w '%{http_code} ' -H 'Host: ${HOST}'`;
  const url = `http://${IPAddress}:8080/jmap/session`;
  const first = randomInt(100, 170);
  const [guesser, victim] = [`${near}${first}`, `${near}${first + 80}`];
  // It pretends to be the victim, as an attacker would.
  const guess = `for i in $(seq 105); do ${curl} -H "X-Forwarded-For: ${victim}" -u ${BEN}:wrong$i ${url}; done`;
  const right = `${curl} -u ${visitor}:${PASSWORD} ${url}`;
  const codes = from(guesser, `${guess}; ${right}`).split(" ");
  assert.equal(codes[0], "401");
  // The mail server takes no connection any more, so the gateway answers.
  assert(["403", "502"].includes(codes.at(-1)), `never banned: ${codes}`);
  assert.equal(from(victim, right), "200");
  // Each with the own address, and not with what the guesser claimed.
  const seen = async (address, result) => {
    const mailbox = result === "ok" ? ids[visitor] : ids[BEN];
    await sleep(2500); // the API answers only so many of these questions a minute
    const { sign_ins } = await call("GET", `/mailboxes/${mailbox}/sign-ins`);
    return sign_ins.some((one) => one.way === "webmail" && one.result === result && one.address === address);
  };
  await until("the sign-in of the victim", () => seen(victim, "ok"));
  await until("the attempts of the guesser", () => seen(guesser, "wrong_password"));
  assert.equal(await seen(victim, "wrong_password"), false);
  assert.equal((await raw("/jmap/session", { user: ANNA })).status, 200);
  // Bulwark, the proxy and the workers share none of it.
  await call("PATCH", `/mailboxes/${ids[ANNA]}`, { display_name: "After the ban" });
  await settled(ids[ANNA]);
  await (await open(BEN)).close();
  step("guessing passwords bans the address of the guesser and nobody else");
}

/** A brand gets a webmail at its own address, and loses it when switched off. */
async function brands() {
  const letters = [...RUN].map((c) => String.fromCharCode(97 + parseInt(c, 16))).join("");
  const [old, name] = [`q${letters}`, `z${letters}`];
  const body = { kind: "reseller", name: `Webmail ${RUN}` };
  const { id } = await call("POST", "/resellers", body, 201);
  const look = { name: `Zeta ${letters}`, color: "#b91c1c" };
  await call("PUT", `/brands/${id}`, { ...look, subdomain: old });
  await call("PUT", `/brands/${id}`, { ...look, subdomain: name });
  // Without a logo: only the name, and nothing of Bulwark.
  const plain = await until("the brand without a logo", async () => {
    const { status, text } = await raw("/api/config", { headers: { host: `${name}-mail.localhost:${PROXY}` } });
    return status === 200 && JSON.parse(text);
  });
  for (const key of ["loginLogoLightUrl", "loginLogoDarkUrl", "faviconUrl"]) {
    const drawn = await raw(plain[key], { headers: { host: `${name}-mail.localhost:${PROXY}` } });
    assert.match(plain[key], /^\/api\/admin\/branding\//, key);
    assert.equal(drawn.headers["content-type"], "image/svg+xml", key);
  }
  // One pixel.
  const logo = Buffer.from(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
    "base64",
  );
  const sent = await fetch(`${API}/brands/${id}/logo`, {
    method: "PUT",
    headers: { "content-type": "image/png", authorization: `Bearer ${token}` },
    body: logo,
  });
  assert(sent.ok, await sent.text());

  const host = `${name}-mail.localhost:${PROXY}`;
  const settings = (at) => raw("/api/config", { headers: { host: at } });
  const seen = [];
  const config = await until("the webmail of the brand", async () => {
    const { status, text } = await settings(host);
    seen.push(status === 200 && JSON.parse(text).jmapServers.length);
    return status === 200 && /\.png$/.test(JSON.parse(text).loginLogoLightUrl) && JSON.parse(text);
  });
  // Never the list of all brands, also not at the first moment.
  assert.equal(seen.at(-1), 1);
  assert.equal(config.appName, look.name);
  assert.equal(config.jmapServers[0].url, `http://${host}`);
  const image = await raw(config.loginLogoLightUrl, { headers: { host } });
  assert.equal(image.headers["content-type"], "image/png");
  const main = (await settings(HOST)).text;
  assert(!main.includes(name) && !main.includes(look.name), "the platform's page names a brand");
  const moved = await raw("/en/login?a=b", { headers: { host: `${old}-mail.localhost:${PROXY}` } });
  assert.equal(moved.headers.location, `http://${host}/en/login?a=b`);
  const page = await open(BEN, `http://${host}`);
  assert.match(await page.title(), new RegExp(look.name));
  await shot(page, "brand");
  await page.close();
  step("a brand has a webmail with its name, colour and logo; an old address leads there");

  await call("POST", `/brands/${id}/block`, { reason: "Test of the webmail" }, 204);
  await until("the end of the address", async () => {
    const { status, text } = await settings(host);
    assert(status === 404 || JSON.parse(text).jmapServers.length === 1, "it shows all brands");
    return status === 404;
  });
  await call("POST", `/resellers/${id}/close`);
  step("a brand that is switched off has none");
}

/** Management of a mail server, with a key of the move worker and from its network. */
function manage(node, method, args) {
  const settings = Object.fromEntries(
    readFileSync(new URL("../.env.move", import.meta.url), "utf8").trim().split("\n")
      .map((line) => line.split(/=(.*)/s)),
  );
  const [url, key] = ["BASE_URL", "PROVISIONING_KEY"]
    .map((name) => settings[`RM__MOVE_NODES__${node.toUpperCase()}__${name}`]);
  const body = { using: ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"], methodCalls: [[method, args, "0"]] };
  const config = `url = "${url}/jmap/"\nheader = "Authorization: Bearer ${key}"\n` +
    `header = "Content-Type: application/json"\ndata = ${JSON.stringify(JSON.stringify(body))}\n`;
  const reply = execFileSync("docker", ["compose",
    "exec", "-T", "api", "curl", "-sS", "-m", "30", "-K", "-"],
  { cwd: new URL("..", import.meta.url), encoding: "utf8", input: config });
  const [, result] = JSON.parse(reply).methodResponses[0];
  assert(result.created || result.destroyed, reply);
  return result.created?.new.id;
}

/** Puts a message into the inbox without sending it. */
async function put(user, subject) {
  const accountId = await accountOf(user);
  const { list } = await jmap(user, "Mailbox/get", { accountId, ids: null });
  const inbox = list.find(({ role }) => role === "inbox").id;
  const email = { mailboxIds: { [inbox]: true }, subject, from: [{ email: user }],
    bodyValues: { t: { value: "Hello" } }, textBody: [{ partId: "t", type: "text/plain" }] };
  const made = await jmap(user, "Email/set", { accountId, create: { email } });
  assert(made.created, JSON.stringify(made));
}

/** Customers of two mail servers at the same address. */
async function nodes() {
  const page = await open(CARA);
  await write(page, ANNA, "From the second server");
  await until("mail to Anna", async () => (await subjects(ANNA)).includes("From the second server"));
  // Anna may not send any more after `people`.
  const other = await open(EVE);
  await write(other, CARA, "From the first server");
  await page.getByText("From the first server").first().waitFor({ timeout: 60_000 });
  await other.context().close();
  step("people of two servers sign in at one address and write to each other");

  // The same answer for a wrong password on each server and for a domain that nobody has.
  const answers = [];
  for (const user of [ANNA, CARA, `anna@unknown${RUN}.example`]) {
    const { status, headers, text } = await raw("/jmap/session", { user, password: "wrong" });
    delete headers.date;
    answers.push(JSON.stringify([status, headers, text]));
  }
  assert.equal(JSON.parse(answers[0])[0], 401);
  assert.deepEqual(answers, Array(3).fill(answers[0]));
  step("an answer does not tell which domains exist");

  const letters = [...RUN].map((c) => String.fromCharCode(97 + parseInt(c, 16))).join("");
  const { id: reseller } = await call("POST", "/resellers", { kind: "reseller", name: `Nodes ${RUN}` }, 201);
  const look = { name: `Theta ${letters}`, color: "#b91c1c", subdomain: `t${letters}` };
  await call("PUT", `/brands/${reseller}`, look);
  const host = `t${letters}-mail.localhost:${PROXY}`;
  await until("the webmail of the brand", async () =>
    (await raw("/api/config", { headers: { host } })).status === 200);
  const secret = await secondStep(CARA);
  for (const origin of [`http://${host}`, WEBMAIL]) {
    const branded = await open(CARA, origin, () => totp(secret));
    await branded.reload();
    await branded.getByText("From the first server").first().waitFor();
    assert.match(branded.url(), /mail\/folder/);
    await branded.context().close();
    // The same code is not accepted twice.
    if (origin !== WEBMAIL) await sleep(30_000 - (Date.now() % 30_000));
  }
  await page.context().close();
  await call("POST", `/resellers/${reseller}/close`);
  step("two-step sign-in on the second server, also at the address of a new brand");

  // The move itself is not part of this: a mailbox of the same name waits there.
  await put(FAY, "Only on the old server");
  const [name, domain] = FAY.split("@");
  const domainId = manage("node02", "x:Domain/set", {
    create: { new: { name: domain, dkimManagement: { "@type": "Manual" } } },
  });
  let account;
  try {
    const credentials = { 0: { "@type": "Password", secret: PASSWORD } };
    account = manage("node02", "x:Account/set", {
      create: { new: { "@type": "User", name, domainId, credentials } },
    });
    const before = await open(FAY);
    // An upload to the first server is under way meanwhile.
    const size = 2_000_000;
    const own = await accountOf(ANNA);
    let finish;
    const upload = new Promise((resolve, reject) => {
      const authorization = `Basic ${Buffer.from(`${ANNA}:${PASSWORD}`).toString("base64")}`;
      const sent = request({ host: "127.0.0.1", port: PROXY, path: `/jmap/upload/${own}/`, method: "POST",
        headers: { host: HOST, authorization, "content-type": "application/octet-stream", "content-length": size } },
      (reply) => { reply.resume(); reply.on("end", () => resolve(reply.statusCode)); });
      sent.on("error", reject);
      sent.write(Buffer.alloc(size / 2, 1));
      finish = () => sent.end(Buffer.alloc(size / 2, 2));
    });
    sql(`UPDATE mail.domains SET mail_node_id =
         (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node02') WHERE name = '${domain}'`);
    // The switch can fall between two requests; the second one then names an unknown account.
    const now = () => subjects(FAY).catch(() => undefined);
    await until("the new server", async () => (await now())?.length === 0, 15);
    await put(FAY, "Only on the new server");
    finish();
    assert.equal(await upload, 200);
    await before.goto(WEBMAIL);
    await before.getByText("Only on the new server").first().waitFor();
    await before.context().close();
  } finally {
    // As a move does it: the worker visits the domain at once, else its names rest for longer.
    sql(`UPDATE mail.domains SET next_run_at = now(), mail_node_id =
         (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01') WHERE name = '${domain}'`);
    if (account) manage("node02", "x:Account/set", { destroy: [account] });
    manage("node02", "x:Domain/set", { destroy: [domainId] });
  }
  step("a domain that moved is open at its new server within seconds; nothing under way breaks");
}

let customer;
const ids = {};
await signIn();
try {
  ({ id: customer } = await call("POST", "/customers", { name: `Webmail ${RUN}` }, 201));
  sql(`UPDATE customer.customers SET billing_exempt = true WHERE id = '${customer}'`);
  for (const address of [ANNA, BEN, EVE]) ids[address] = await makeMailbox(address);
  const chosen = (name) => process.env.ONLY?.split(",").includes(name) ?? true;
  if (chosen("nodes")) {
    ids[CARA] = await makeMailbox(CARA, "node02");
    ids[FAY] = await makeMailbox(FAY);
  }
  // Two-step sign-in comes last: Ben's password alone opens nothing afterwards.
  const parts = { people, borders, bans, brands, nodes, twoSteps };
  for (const [name, part] of Object.entries(parts)) {
    if (chosen(name)) await part();
  }
} finally {
  await browser.close();
  for (const id of Object.values(ids)) {
    await call("DELETE", `/mailboxes/${id}?permanent=true`, undefined, 202);
  }
  const left = `SELECT count(*) FROM mail.addresses WHERE customer_id = '${customer}'`;
  // As if the 15 minutes were over in which an address rests before it is free.
  const rested = `UPDATE mail.mailboxes SET next_run_at = now(),
      rested = CASE WHEN refused_since IS NULL THEN rested ELSE mail.name_rest() END
    WHERE customer_id = '${customer}' AND status = 'purging' AND rested < mail.name_rest()`;
  await until("removed mailboxes", () => { sql(rested); return sql(left) === "0"; }, 90);
  for (const { id } of await call("GET", `/domains?customer=${customer}`)) {
    await call("DELETE", `/domains/${id}`, undefined, 204);
  }
  await until("removed domains", async () => (await call("GET", `/domains?customer=${customer}`)).length === 0);
  await call("POST", `/customers/${customer}/close`);
  sql(`UPDATE identity.users SET status = 'blocked' WHERE email = '${admin}'`);
}
step("everything removed");
