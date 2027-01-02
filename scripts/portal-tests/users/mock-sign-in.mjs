// Signing in, as the made-up API of mock.mjs has it: the own password once more, the rules of a
// company, countries, and the page where owners of mailboxes look after their sign-in.
import { randomBytes, randomUUID } from "node:crypto";

const DAY = 86_400_000;
/** The only right one, from every app of these tests. */
export const CODE = "123456";
export const SOURCE = { text: "IP geolocation by DB-IP", url: "https://db-ip.com", date: "2026-12-01" };
export const MINE = "203.0.113.20";
const inside = (networks, address) => networks.length === 0 || networks.some((one) => one.replace(/\/\d+$/, "").split(".").slice(0, 3).join(".") === address.split(".").slice(0, 3).join("."));

export function signInRoutes({ boxes, one, person, link, opened, links, mail, hint, shown, later, strong, holder, at, Refused, conflict, invalid, PEOPLE, ACCOUNTS, brand, WEBMAIL, CUSTOMER, phones, selling, rules }) {
  /** What a test changes to get to a state: people with a second step, who comes from a forbidden network. */
  const world = {
    confirmed: new Set(), tries: 0, second: new Set(), elsewhere: new Set(), required_from: null, warnings: true, countries: true, server: "mail.bluewave.example",
    portal: { two_step: "optional", networks: [] }, boxes: { two_step_days: null, networks: [] }, sent: [], slow: 0,
  };
  /** Refuses until the own password was sent once. */
  function confirm(who, body) {
    if (world.confirmed.has(who)) return;
    const needs = world.second.has(who);
    const given = body?.confirm;
    const ask = (fields) => new Refused(403, "CONFIRMATION_NEEDED", "Enter your own password again.", fields);
    if (!given) throw ask({ password: "Enter your password.", ...(needs ? { code: "Enter the code from your app." } : {}) });
    if (world.tries >= 3) throw new Refused(429, "RATE_LIMITED", "Too many attempts. Try again in 10 minutes.");
    if (given.password !== ACCOUNTS[who].password) {
      world.tries += 1;
      throw ask({ password: "This is not your password." });
    }
    if (needs && given.code !== CODE) throw ask({ code: "This code is wrong or was already used." });
    world.confirmed.add(who);
  }
  const networks = (list) => {
    if (list.length > 20) throw invalid({ networks: "At most 20 networks." });
    const bad = list.find((entry) => !/^\d{1,3}(\.\d{1,3}){3}(\/\d{1,2})?$/.test(entry));
    if (bad) throw invalid({ networks: `“${bad}” is not a network.` });
    return list.map((entry) => (entry.includes("/") ? entry : `${entry}/32`));
  };
  const source = () => (world.countries ? SOURCE : null);
  const owners = () => boxes.filter((box) => box.kind === "person" && box.status !== "deleting");
  const missing = (box) => box.two_step !== "on" && !box.two_step_locked && !box.two_step_exempt;
  const mailboxRules = () => ({
    ...world.boxes, people: owners().length, set_up: owners().filter((box) => box.two_step === "on").length, missing: owners().filter(missing).length,
    locked: owners().filter((box) => box.two_step_locked).length, exempt: owners().filter((box) => box.two_step_exempt && box.two_step !== "on").length,
    networks_exempt: owners().filter((box) => box.networks_exempt).length,
  });
  const portalRules = () => ({ ...world.portal, people: 5, without_two_step: 3, your_address: MINE, covers_you: inside(world.portal.networks, MINE) });
  const setPortal = (body, _, __, who) => {
    if (PEOPLE[who].role.endsWith("_STAFF")) throw new Refused(403, "FORBIDDEN", "Only an administrator can change this.");
    confirm(who, body);
    const list = networks(body.networks);
    if (PEOPLE[who].kind === "customer" && !inside(list, MINE)) throw invalid({ networks: "Add the network where you are now. Otherwise you shut yourself out." });
    world.portal = { two_step: body.two_step, networks: list };
    return [200, portalRules()];
  };

  const RULES = "/api/v1/customers/{id}/sign-in-rules";
  const people = Object.keys(PEOPLE).slice(0, 2).map((who, index) => ({
    id: `01900000-0000-7000-8000-0000000001${index}0`, email: ACCOUNTS[who].email, display_name: PEOPLE[who].name, status: "active", role: PEOPLE[who].role, permissions: [],
    tenant: { kind: "customer", id: CUSTOMER }, tenant_name: "Northwind Traders", mfa_enabled: false, created_at: at(-60 * DAY), last_sign_in_at: index ? null : at(-3_600_000),
  }));
  const somebody = (id) => people.find((user) => user.id === id) ?? people[0];

  // --- the page of the owner ---
  const sessions = new Map();
  const secrets = (box) => (box.own ??= { password: "the password of the owner", codes: [], apps: [] });
  const wrong = () => new Refused(401, "INVALID_CREDENTIALS", "The address, the password or the code is wrong.");
  const usable = (box) => box.recovery && new Date(box.recovery.usable_from) <= new Date();
  const session = (cookies) => {
    const found = sessions.get(/rm_mailbox=([\w-]+)/.exec(cookies)?.[1]);
    if (!found || found.ends < Date.now()) throw new Refused(401, "UNAUTHENTICATED", "Sign in again.");
    return found;
  };
  const state = ({ box, came, ends }) => {
    const on = box.two_step === "on";
    const asked = world.boxes.two_step_days !== null && !box.two_step_exempt;
    const proof = came ? "none" : on ? "code" : usable(box) ? "private" : box.two_step_locked ? "administrator" : asked ? "mailbox" : "none";
    return {
      address: box.address, product: brand.name, display_name: box.display_name, webmail_url: WEBMAIL, mail_server: world.server, two_step: on, asked, due_at: box.two_step_due_at ?? null,
      locked: Boolean(box.two_step_locked), recovering: came === "recovery", proof, recovery_codes_left: secrets(box).codes.length, recovery_hint: usable(box) ? box.recovery.email_hint : null,
      networks_limited: world.boxes.networks.length > 0 && !box.networks_exempt, app_passwords: secrets(box).apps, app_passwords_allowed: on || !asked,
      may_use: { imap: box.allowed.imap, pop3: box.allowed.pop3, sending: box.allowed.sending, dav: box.allowed.dav, active_sync: phones().on(box) }, phones: phones().settings(box), copied_to: rules().copiedTo(box), pending: Date.now() < box.busy, ends_at: new Date(ends).toISOString(),
    };
  };
  const proven = (box, body) => {
    if (body.password !== secrets(box).password) throw wrong();
    if (box.two_step !== "on") return;
    if (!body.code) throw new Refused(403, "MFA_REQUIRED", "Enter the code of your app as well.");
    if (body.code !== CODE) throw wrong();
  };
  const newCodes = (box) => (secrets(box).codes = Array.from({ length: 10 }, () => randomBytes(8).toString("hex").match(/.{4}/g).join("-")));
  const OWN = "/api/v1/mailbox-security";

  const routes = {
    [`GET ${RULES}/portal`]: () => [200, portalRules()],
    [`PUT ${RULES}/portal`]: setPortal,
    "GET /api/v1/resellers/{id}/sign-in-rules/portal": () => [200, portalRules()],
    "PUT /api/v1/resellers/{id}/sign-in-rules/portal": setPortal,
    [`GET ${RULES}/mailboxes`]: () => [200, mailboxRules()],
    [`PUT ${RULES}/mailboxes`](body, _, __, who) {
      confirm(who, body);
      world.boxes = { two_step_days: body.two_step_days, networks: networks(body.networks) };
      for (const box of owners().filter(missing)) box.two_step_due_at = body.two_step_days === null ? null : at(body.two_step_days * DAY);
      if (body.two_step_days === null) for (const box of owners()) box.two_step_locked = false;
      return [200, mailboxRules()];
    },
    [`POST ${RULES}/mailboxes/preview`](body, _, __, who) {
      const list = networks(body.networks);
      const seen = PEOPLE[who].permissions.includes("mail-log:read");
      const rows = list.length === 0 ? [] : owners().slice(-3).map((box, index) => ({ mailbox: box.id, address: box.address, way: ["webmail", "imap", "sending"][index], network: `198.51.100.${index}/32`, last_address: `198.51.100.${index}`, last_at: at(-index * DAY), country: ["IN", "DE", null][index], refused: index === 1, also_at: index === 0 ? "2001:db8:1::7" : null }));
      return [200, { networks: list, your_address: MINE, covers_you: inside(list, MINE), days: 30, mailboxes_limited: owners().length, mailboxes_outside: rows.length, sign_ins: seen ? rows : null, total: seen ? rows.length : null, country_source: seen ? source() : null }];
    },
    [`GET ${RULES}/countries`]: () => [200, { warnings: world.warnings, country_source: source() }],
    [`PUT ${RULES}/countries`](body, _, __, who) {
      confirm(who, body);
      world.warnings = body.warnings;
      return [200, { warnings: world.warnings, country_source: source() }];
    },
    "POST /api/v1/mailboxes/{id}/two-step/link"(body, [id], __, who) {
      confirm(who, body);
      const box = person(id);
      if (!body.link && !/^\S+@\S+\.\S+$/.test(body.email ?? "")) throw invalid({ "invite.email": "This is not an email address." });
      if (body.email === box.address) throw invalid({ "invite.email": "The person cannot read this mailbox now. Enter another address." });
      for (const [token, { box: of, purpose }] of links) if (of === box && purpose === "security") links.delete(token);
      const way = link(box, "security", "security", DAY);
      if (body.email) mail(body.email, "Set up two-step sign-in", `Open this link:\n\n${way}\n`);
      return [202, { ...shown(box), ...(body.link ? { security_link: way } : {}) }];
    },
    "GET /api/v1/mailboxes/{id}/sign-ins": () => [200, {
      kept_days: 30, since: at(-20 * DAY), gaps: [], delayed: false, country_source: source(),
      last: [{ way: "webmail", at: at(-3_600_000) }],
      sign_ins: [["webmail", "ok", MINE, "IN", 1], ["imap", "wrong_network", "198.51.100.7", "DE", 2], ["imap", "code_missing", "198.51.100.8", null, 3]]
        .map(([way, result, address, country, hours]) => ({ day: at(-hours * 3_600_000).slice(0, 10), way, result, address, country, count: 1, first_at: at(-hours * 3_600_000), last_at: at(-hours * 3_600_000) })),
      countries: [{ country: "IN", first_at: at(-19 * DAY), last_at: at(-3_600_000) }],
    }],
    "GET /api/v1/users": (_, __, query) => [200, selling().users(query) ?? people, { page: { next_cursor: null } }],
    "POST /api/v1/users"(body, _, __, who) {
      confirm(who, body);
      const made = { ...people[1], id: randomUUID(), email: body.email, display_name: body.display_name, role: body.role, status: "invited", last_sign_in_at: null };
      people.push(made);
      return [201, made];
    },
    "GET /api/v1/users/{id}": (_, [id]) => [200, somebody(id)],
    "GET /api/v1/users/{id}/permissions": (_, [id]) => [200, { granted: somebody(id).permissions, grantable: ["mailboxes:read", "domains:read"] }],
    "PUT /api/v1/users/{id}/permissions"(body, [id], __, who) {
      confirm(who, body);
      return [200, Object.assign(somebody(id), { permissions: body.permissions })];
    },
    "GET /api/v1/roles": () => [200, [{ role: "CUSTOMER_ADMIN", permissions: [] }, { role: "CUSTOMER_STAFF", permissions: ["mailboxes:read"] }]],
    "GET /api/v1/audit-logs": () => [200, [], { page: { next_cursor: null } }],
    "GET /api/v1/api-keys": () => [200, [], { page: { next_cursor: null } }],
    "GET /api/v1/me/sessions": () => [200, [
      { id: randomUUID(), ip: MINE, country: "IN", user_agent: "Mozilla/5.0 (X11; Linux) Chrome/140.0", created_at: at(-DAY), last_seen_at: at(), current: true },
      { id: randomUUID(), ip: "198.51.100.7", country: "DE", user_agent: "Mozilla/5.0 (iPhone) Safari/605", created_at: at(-2 * DAY), last_seen_at: at(-DAY), current: false },
    ], { country_source: source() }],
    "GET /api/v1/me/login-history": () => [200, [["success", MINE, "IN"], ["wrong_network", "198.51.100.7", "DE"]].map(([outcome, ip, country], index) => ({ id: randomUUID(), outcome, ip, country, user_agent: "Mozilla/5.0 (X11; Linux) Chrome/140.0", created_at: at(-index * DAY) })), { page: { next_cursor: null }, country_source: source() }],

    [`POST ${OWN}/link`]({ token }) {
      const { box, expires } = opened(token, "security");
      return [200, { address: box.address, product: brand.name, expires_at: new Date(expires).toISOString() }];
    },
    [`POST ${OWN}/open`](body) {
      const found = body.token ? opened(body.token, "security").box : holder(String(body.address).toLowerCase());
      if (!found) throw wrong();
      let came = body.token ? "link" : null;
      if (body.recovery_code) {
        const { password, codes } = secrets(found);
        if (body.password !== password || !codes.includes(body.recovery_code)) throw wrong();
        codes.splice(codes.indexOf(body.recovery_code), 1);
        came = "recovery";
      } else if (body.token) {
        if (body.password !== secrets(found).password) throw wrong();
      } else proven(found, body);
      const token = randomUUID();
      sessions.set(token, { box: found, came, ends: Date.now() + 900_000, link: body.token });
      return [200, state(sessions.get(token)), null, `rm_mailbox=${token}; Path=/api/v1/mailbox-security; HttpOnly`];
    },
    [`GET ${OWN}`]: (_, __, ___, ____, cookies) => [200, state(session(cookies))],
    [`POST ${OWN}/close`](_, __, ___, ____, cookies) {
      sessions.delete(/rm_mailbox=([\w-]+)/.exec(cookies)?.[1]);
      return [204];
    },
    [`POST ${OWN}/two-step/link`](_, __, ___, ____, cookies) {
      const now = session(cookies);
      const { proof, address, recovery_hint } = state(now);
      if (proof !== "mailbox" && proof !== "private") throw conflict("No link is needed.");
      mail(proof === "private" ? now.box.outside : address, "Your link to set up two-step sign-in", `Open this link:\n\n${link(now.box, "security", "security", 3_600_000)}\n`);
      return [202, { to: proof, hint: proof === "private" ? recovery_hint : null }];
    },
    [`POST ${OWN}/two-step/begin`](body, __, ___, ____, cookies) {
      const now = session(cookies);
      if (now.came === "recovery") {
        if (body.password !== secrets(now.box).password) throw wrong();
        if (!body.new_password) throw invalid({ new_password: "Choose a new password." });
        if (body.new_password.length < 12) throw invalid({ new_password: "At least 12 characters." });
      } else if (now.came === "link") {
        if (body.password !== secrets(now.box).password) throw wrong();
      } else proven(now.box, body);
      if (["mailbox", "private", "administrator"].includes(state(now).proof)) throw new Refused(403, "FORBIDDEN", "A link is needed first.");
      Object.assign(now, { setting: Date.now() + 900_000, next: body.new_password });
      return [200, { secret: "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP", url: `otpauth://totp/${encodeURIComponent(brand.name)}:${now.box.address}?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=${encodeURIComponent(brand.name)}`, expires_at: new Date(now.setting).toISOString() }];
    },
    [`POST ${OWN}/two-step/confirm`]({ code }, __, ___, ____, cookies) {
      const now = session(cookies);
      if (!now.setting || now.setting < Date.now()) throw conflict("This took too long. Begin again.");
      if (code !== CODE) throw new Refused(422, "INVALID_CODE", "This code is wrong.");
      if (now.next) Object.assign(secrets(now.box), { password: now.next, apps: [] });
      Object.assign(now.box, { two_step: "on", two_step_locked: false, two_step_due_at: null });
      later(now.box);
      if (now.link) links.delete(now.link);
      Object.assign(now, { came: null, setting: null, next: null });
      return [200, { recovery_codes: newCodes(now.box), state: state(now) }];
    },
    [`POST ${OWN}/two-step/remove`](body, __, ___, ____, cookies) {
      const now = session(cookies);
      proven(now.box, body);
      if (state(now).asked) throw conflict("Your company asks for two-step sign-in.");
      Object.assign(now.box, { two_step: "off" });
      secrets(now.box).codes = [];
      return [200, state(now)];
    },
    [`POST ${OWN}/recovery-codes`](body, __, ___, ____, cookies) {
      const now = session(cookies);
      proven(now.box, body);
      return [200, { recovery_codes: newCodes(now.box), state: state(now) }];
    },
    [`POST ${OWN}/app-passwords`](body, __, ___, ____, cookies) {
      const now = session(cookies);
      if (!state(now).app_passwords_allowed) throw conflict("Set up two-step sign-in first.");
      proven(now.box, body);
      if (!body.description) throw invalid({ description: "Enter 1 to 60 letters." });
      if (body.active_sync && !phones().on(now.box)) throw conflict("This mailbox may not be used by ActiveSync. Phones can use IMAP, CalDAV and CardDAV.");
      const made = { active_sync: body.active_sync === true, id: randomBytes(3).toString("hex"), kind: "app_password", description: body.description, created_at: at(), expires_at: body.days ? at(body.days * DAY) : null };
      secrets(now.box).apps.push(made);
      return [201, { id: made.id, password: `app_${randomBytes(16).toString("base64url")}`, address: now.box.address, state: state(now) }];
    },
    [`DELETE ${OWN}/app-passwords/{app_password}`](_, [id], __, ___, cookies) {
      const now = session(cookies);
      const own = secrets(now.box);
      own.apps = own.apps.filter((entry) => entry.id !== id);
      return [200, state(now)];
    },
    [`DELETE ${OWN}/app-passwords`](_, __, ___, ____, cookies) {
      const now = session(cookies);
      secrets(now.box).apps = [];
      return [200, state(now)];
    },
    [`POST ${OWN}/password`](body, __, ___, ____, cookies) {
      const now = session(cookies);
      proven(now.box, body);
      try {
        strong(body.new_password);
      } catch {
        throw invalid({ new_password: "At least 12 characters." });
      }
      Object.assign(secrets(now.box), { password: body.new_password, apps: [] });
      return [200, state(now)];
    },
  };
  return { world, routes, confirm, session, sessions, secrets, find: (local) => boxes.find((box) => box.address.startsWith(`${local}@`)), one };
}
