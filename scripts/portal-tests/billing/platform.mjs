// A second platform on this machine, only for the test of the billing screens:
// throwaway databases, the API and two workers from the platform image, a simulated
// Razorpay, a mailbox for all emails and the three portals from this source. It shares nothing
// with the development environment and needs no mail server.
import { execFileSync, spawn } from "node:child_process";
import { generateKeyPairSync, randomBytes, randomUUID } from "node:crypto";
import { existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { KEY_ID, KEY_SECRET, startRazorpay, WEBHOOK_SECRET } from "./razorpay.mjs";

const root = path.join(import.meta.dirname, "../../..");
const NAME = "resellermail-billing-test";
const IMAGE = process.env.PLATFORM_IMAGE ?? "resellermail/platform:dev";
/** Not cleaned up at the end, and used again by the next run. For work on the screens. */
const KEEP = Boolean(process.env.KEEP);
const PG = 25432;
const REDIS = 26379;
const API_PORT = 8100;
const RAZORPAY_PORT = 3103;
const SMTP_PORT = 3105;
const MAIL_PORT = 3106;
const FOLDER = path.join(tmpdir(), NAME);
const FILE = path.join(FOLDER, "accounts.json");
export const PASSWORD = "orbit-lantern-violet-42";
export const API = `http://127.0.0.1:${API_PORT}`;
export const PORTALS = {
  admin: "http://localhost:3100",
  reseller: "http://localhost:3101",
  customer: "http://localhost:3102",
};
// `common.mjs` reads them when it is loaded, which comes later.
process.env.DEMO_ACCOUNTS = FILE;
process.env.API = API;
process.env.MAILPIT = `http://127.0.0.1:${MAIL_PORT}`;

const docker = (args, options = {}) => execFileSync("docker", args, { encoding: "utf8", stdio: ["pipe", "pipe", "pipe"], ...options });

/** Runs SQL as superuser, for example to let time pass. */
export const sql = (text) =>
  docker(["exec", "-i", `${NAME}-pg`, "psql", "-U", "postgres", "-d", "resellermail_platform", "-qtA", "-v", "ON_ERROR_STOP=1"], { input: text }).trim();
/** Rows as objects. */
export const rows = (text) => JSON.parse(sql(`SELECT coalesce(json_agg(r), '[]') FROM (${text}) r`));

export async function until(what, check, seconds = 30) {
  const end = Date.now() + seconds * 1000;
  let last;
  while (Date.now() < end) {
    try {
      const value = await check();
      if (value) return value;
    } catch (error) {
      last = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`no result in ${seconds} s: ${what}`, { cause: last });
}

function startPlatform() {
  const base = `127.0.0.1:${PG}/resellermail_platform`;
  const secrets = {
    signing: generateKeyPairSync("ed25519").privateKey.export({ type: "pkcs8", format: "der" }).toString("base64"),
    twoStep: `t1:${randomBytes(32).toString("base64")}`,
    emails: `e1:${randomBytes(32).toString("base64")}`,
  };
  const common = {
    RM__ENVIRONMENT: "development",
    RM__DATABASE__URL: `postgres://platform_app:test@${base}`,
    RM__REDIS__URL: `redis://127.0.0.1:${REDIS}/0`,
  };
  const portals = {
    RM__PORTALS__ADMIN_URL: PORTALS.admin,
    RM__PORTALS__RESELLER_URL: PORTALS.reseller,
    RM__PORTALS__CUSTOMER_URL: PORTALS.customer,
    RM__PORTALS__BRAND_URL: PORTALS.customer.replace("localhost", "{brand}.localhost"),
    RM__PORTALS__WEBMAIL_URL: "http://webmail.localhost:3104",
    RM__PORTALS__BRAND_WEBMAIL_URL: "http://{brand}-mail.localhost:3104",
  };
  const run = (name, command, settings, options = ["-d"]) =>
    docker([
      "run", ...options, "--name", `${NAME}-${name}`, "--network", "host",
      ...Object.entries({ ...common, ...settings }).flatMap(([key, value]) => ["-e", `${key}=${value}`]),
      IMAGE, ...command,
    ]);
  execFileSync(path.join(root, "scripts/test-db.sh"), {
    env: { ...process.env, TEST_NAME: NAME, TEST_PG_PORT: PG, TEST_REDIS_PORT: REDIS },
  });
  run("migrate", ["resellermail-api", "migrate"], { RM__DATABASE__MIGRATION_URL: `postgres://platform_owner:test@${base}` }, ["--rm"]);
  run("api", ["resellermail-api"], {
    ...portals,
    RM__HTTP__BIND: `127.0.0.1:${API_PORT}`,
    RM__AUTH__SIGNING_KEY: secrets.signing,
    RM__AUTH__ENCRYPTION_KEYS: secrets.twoStep,
    RM__EMAILS__ENCRYPTION_KEYS: secrets.emails,
    // Nobody is there. Only the mail queue would need it.
    RM__MAIL_NODES__NODE01__BASE_URL: "http://127.0.0.1:9",
    RM__MAIL_NODES__NODE01__API_KEY: "none",
    RM__RAZORPAY__WEBHOOK_SECRET: WEBHOOK_SECRET,
  });
  run("worker", ["resellermail-billing-worker"], {
    ...portals,
    RM__HTTP__BIND: `127.0.0.1:${API_PORT + 1}`,
    RM__EMAILS__ENCRYPTION_KEYS: secrets.emails,
    RM__RAZORPAY__API_URL: `http://127.0.0.1:${RAZORPAY_PORT}/v1`,
    RM__RAZORPAY__KEY_ID: KEY_ID,
    RM__RAZORPAY__KEY_SECRET: KEY_SECRET,
  });
  // Without a code from an email nobody can set up two-step sign-in.
  docker([
    "run", "-d", "--name", `${NAME}-mail`, "--network", "host", "axllent/mailpit:v1.35.1",
    "--smtp", `127.0.0.1:${SMTP_PORT}`, "--listen", `127.0.0.1:${MAIL_PORT}`,
  ]);
  run("emails", ["resellermail-notification-worker"], {
    ...portals,
    RM__HTTP__BIND: `127.0.0.1:${API_PORT + 2}`,
    RM__EMAILS__ENCRYPTION_KEYS: secrets.emails,
    RM__SMTP__HOST: "127.0.0.1",
    RM__SMTP__PORT: SMTP_PORT,
    RM__SMTP__TLS: "none",
    RM__SMTP__FROM: "ResellerMail <no-reply@platform.test>",
  });
}

const removePlatform = () => docker(["rm", "-f", ...["api", "worker", "emails", "mail", "pg", "redis"].map((part) => `${NAME}-${part}`)]);
export const worker = (action) => docker([action, `${NAME}-worker`]);

const answers = (address) =>
  fetch(address, { redirect: "manual" }).then((response) => response.status < 500, () => false);

function startPortals() {
  return Object.entries(PORTALS).map(([name, address]) => {
    const log = openSync(path.join(FOLDER, `${name}.log`), "w");
    const folder = path.join(root, `frontend/${name}-portal`);
    const portal = spawn(path.join(folder, "node_modules/.bin/next"), ["dev", "-p", new URL(address).port], {
      cwd: folder,
      detached: true,
      env: { ...process.env, API_BASE_URL: API, NEXT_TELEMETRY_DISABLED: "1" },
      stdio: ["ignore", log, log],
    });
    // Does not keep this program running.
    portal.unref();
    return portal;
  });
}

let token = null;
/** Calls the API as the administrator. */
export async function call(method, address, body, key) {
  const response = await fetch(`${API}/api/v1${address}`, {
    method,
    headers: {
      ...(body === undefined ? {} : { "content-type": "application/json" }),
      ...(token ? { authorization: `Bearer ${token}` } : {}),
      ...(key ? { "idempotency-key": key } : {}),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  if (!response.ok) throw new Error(`${method} ${address}: ${response.status} ${text}`);
  return text ? JSON.parse(text).data : undefined;
}

const read = () => (existsSync(FILE) ? JSON.parse(readFileSync(FILE, "utf8")) : {});
const remember = (name, account) => writeFileSync(FILE, JSON.stringify({ ...read(), [name]: account }, null, 2));

/** The administrator, signed in for `call`. Its second factor is kept for the browser. */
async function administrator(freshCode) {
  const email = "admin@billing.test";
  if (!read().admin) {
    const link = docker(["exec", `${NAME}-api`, "resellermail-api", "create-admin", email]);
    await call("POST", "/auth/invitation/accept", { token: /#token=(\S+)/.exec(link)[1], password: PASSWORD });
  }
  const signIn = await call("POST", "/auth/login", { email, password: PASSWORD });
  token = signIn.access_token;
  if (signIn.stage === "mfa_setup") {
    const setup = docker(["exec", `${NAME}-api`, "resellermail-api", "mfa-setup-code", email]);
    const { secret } = await call("POST", "/me/mfa/setup", { email_code: setup.trim().split("\n").at(-1) });
    remember("admin", { email, password: PASSWORD, secret });
    token = (await call("POST", "/me/mfa/confirm", { code: await freshCode("admin") })).sign_in.access_token;
  } else {
    token = (await call("POST", "/auth/mfa/verify", { code: await freshCode("admin") })).access_token;
  }
}

/** Somebody who can sign in, with the password of the administrator. */
export function person(name, role, kind, tenant) {
  const id = randomUUID();
  const email = `${name.toLowerCase()}@billing.test`;
  const column = { platform: "NULL, NULL", customer: `NULL, '${tenant}'` }[kind] ?? `'${tenant}', NULL`;
  sql(`INSERT INTO identity.users (id, tenant_kind, reseller_id, customer_id, email, display_name, status, password_hash)
       SELECT '${id}', '${kind}', ${column}, '${email}', '${name}', 'active', password_hash
       FROM identity.users WHERE email = 'admin@billing.test';
       INSERT INTO identity.user_roles (user_id, tenant_kind, role) VALUES ('${id}', '${kind}', '${role}')`);
  remember(name, { email, password: PASSWORD, role });
}

/** Starts everything that does not run yet. */
export async function start() {
  const running = KEEP && (await answers(`${API}/health/live`));
  if (!running) {
    removePlatform();
    rmSync(FOLDER, { recursive: true, force: true });
    mkdirSync(FOLDER, { recursive: true });
  }
  const razorpay = await startRazorpay({ port: RAZORPAY_PORT, api: API });
  let portals = [];
  const stop = async () => {
    await razorpay.stop();
    if (KEEP) return;
    for (const portal of portals) {
      try {
        process.kill(-portal.pid);
      } catch {
        // It has ended by itself.
      }
    }
    removePlatform();
    rmSync(FOLDER, { recursive: true, force: true });
  };
  try {
    if (!running) startPlatform();
    // The limits of the last run.
    docker(["exec", `${NAME}-redis`, "redis-cli", "FLUSHALL"]);
    await until("the API", () => answers(`${API}/health/live`));
    if (!(await answers(PORTALS.customer))) portals = startPortals();
    for (const address of Object.values(PORTALS)) await until(address, () => answers(address), 120);
    const { freshCode } = await import("../common.mjs");
    await administrator(freshCode);
  } catch (error) {
    await stop();
    throw error;
  }
  return { razorpay, stop };
}
