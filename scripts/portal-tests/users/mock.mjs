// An API for users.mjs that is made up: enough of the mailboxes of one customer to walk through
// the screens where the real one is not there yet, or where its states are hard to reach. Each
// answer is compared with the description of the API. It speaks for the email server as well.
import { randomBytes, randomUUID } from "node:crypto";
import { createServer } from "node:http";
import { phoneRoutes } from "./mock-phones.mjs";
import { ruleRoutes } from "./mock-rules.mjs";
import { sellingRoutes } from "./mock-selling.mjs";
import { signInRoutes } from "./mock-sign-in.mjs";
import { wrongAnswer, wrongRequest } from "./shape.mjs";

const GIB = 1024 ** 3;
const DAY = 86_400_000;
export const DOMAIN = "northwind-demo.example";
/** Addresses that belong to no mailbox. */
const LISTS = [`team@${DOMAIN}`];
const at = (offset = 0) => new Date(Date.now() + offset).toISOString();
const CUSTOMER = "01900000-0000-7000-8000-000000000001";
const RESELLER = "01900000-0000-7000-8000-000000000002";
const DOMAIN_ID = "01900000-0000-7000-8000-000000000003";
const READS = ["users:read", "audit:read", "customers:read", "domains:read", "mailboxes:read", "mail-log:read", "billing:read"];
const PEOPLE = {
  customer: { name: "Neha Kapoor", role: "CUSTOMER_ADMIN", kind: "customer", id: CUSTOMER, permissions: [...READS, "users:manage", "domains:manage", "mailboxes:manage", "api-keys:manage"] },
  clerk: { name: "Vikram Rao", role: "CUSTOMER_STAFF", kind: "customer", id: CUSTOMER, permissions: ["mailboxes:read"] },
  reseller: { name: "Bluewave Admin", role: "RESELLER_ADMIN", kind: "reseller", id: RESELLER, permissions: [...READS, "users:manage", "customers:manage", "domains:manage", "mailboxes:manage", "abuse:read"] },
  admin: { name: "Platform Admin", role: "SUPER_ADMIN", kind: "platform", permissions: [...READS, "resellers:read", "customers:manage", "domains:manage", "mailboxes:manage", "abuse:read", "abuse:manage", "monitoring:read"] },
};
export const ACCOUNTS = Object.fromEntries(Object.keys(PEOPLE).map((name) => [name, { email: `${name}@portal.test`, password: `${name}-of-the-mock` }]));

class Refused extends Error {
  constructor(status, code, message, fields) {
    super(message);
    Object.assign(this, { status, code, fields });
  }
}
const conflict = (message, code = "CONFLICT") => new Refused(409, code, message);
const invalid = (fields) => new Refused(422, "VALIDATION_FAILED", "Some fields are not valid.", fields);
const missing = () => new Refused(404, "NOT_FOUND", "Not found.");
const badLink = () => new Refused(422, "INVALID_LINK", "This link does not work any more.");
const hint = (email) => email && `${email[0]}•••${email.slice(email.indexOf("@"))}`;

/** `portals` has the origin of each portal; `problems` collects what the real API would never say. */
export async function mockApi(port, portals, problems) {
  const boxes = [];
  const outbox = [];
  const links = new Map();
  const imports = new Map();
  let help = true;
  const mail = (to, subject, text) => outbox.unshift({ ID: randomUUID(), To: [{ Address: to }], Subject: subject, Text: text });

  function add(local, more = {}) {
    const box = {
      id: randomUUID(), kind: "person", customer: CUSTOMER, customer_name: "Northwind Traders", domain: DOMAIN_ID, address: `${local}@${DOMAIN}`,
      display_name: null, aliases: [], status: "active", access: "full", allowed: { imap: true, pop3: false, manage_sieve: true, dav: true, active_sync: true, sending: true },
      domain_suspended: false, moving: false, quota_bytes: GIB, used_bytes: null, checked_at: null, created_at: at(), two_step: "off", two_step_due_at: null, two_step_exempt: false, two_step_locked: false, networks_exempt: false, inside_only: false, purge_at: null,
      suspension_reason: null, awaiting_password: false, address_released: false, address_releasing: false, invitation: null, recovery: null,
      handed_over: null, absence: null, address_with: null, address_taken: false, came_from: null, busy: 0, members: null, people: [], ...more,
    };
    boxes.unshift(box);
    return box;
  }
  const holder = (address) => boxes.find((box) => !box.address_released && [box.address, ...box.aliases].includes(address));
  /** Who has the address of a mailbox that gave it away, and from whom a shared one has its own. */
  const now = (box) => {
    const has = box.address_released ? holder(box.address) : undefined;
    const old = boxes.find((one) => one.handed_over?.to === box.id && one.status !== "deleting");
    return {
      address_with: has ? { mailbox: has.id, address: has.address, display_name: has.display_name, kind: has.kind } : null,
      address_taken: Boolean(has) || (box.address_released && LISTS.includes(box.address)),
      came_from: old ? { mailbox: old.id, address: old.address, display_name: old.display_name, at: old.handed_over.at } : null,
    };
  };
  const shown = ({ busy, people, reply, outside, password, own, reminded, ...box }) => ({ ...box, ...now(box), pending: Date.now() < busy });
  const later = (box) => Object.assign(box, { busy: Date.now() + 1200 });
  /** The words of the API for an address that somebody has. */
  const taken = (address) => {
    const has = holder(address);
    if (!has) return LISTS.includes(address) ? `${address} is a list.` : null;
    if (has.address_releasing) return `${address} is being freed. This usually takes 15 to 30 minutes.`;
    if (has.status === "deleting") return `${address} belongs to a deleted mailbox. To give it to somebody new, open that mailbox and choose “Use the address again”.`;
    if (has.address !== address) return `${address} is an alias of ${has.address}.`;
    if (has.kind === "shared") return `${address} is a shared mailbox.`;
    return has.display_name ? `${address} is the address of ${has.display_name}.` : `${address} belongs to another mailbox.`;
  };
  const free = (address, but, code = "CONFLICT", field = "address") => {
    const text = holder(address) === but && but ? null : taken(address);
    if (text) throw new Refused(409, code, text, { [field]: text });
  };
  const usable = (address, field = "address") => {
    const wanted = String(address ?? "").toLowerCase();
    if (!/^[a-z0-9][a-z0-9._-]*@/.test(wanted)) throw invalid({ [field]: "This is not an address." });
    if (!wanted.endsWith(`@${DOMAIN}`)) throw invalid({ [field]: "The new address must be in the same domain." });
    return wanted;
  };
  const one = (id) => boxes.find((box) => box.id === id) ?? (() => { throw missing(); })();
  const person = (id) => {
    const box = one(id);
    if (box.kind === "shared") throw conflict("This is not possible for a shared mailbox.");
    return box;
  };
  const link = (box, purpose, page, valid, more = {}) => {
    const token = randomBytes(32).toString("base64url");
    links.set(token, { box, purpose, expires: Date.now() + valid, ...more });
    return `${portals.customer}/mailbox/${page}#token=${token}`;
  };
  const opened = (token, ...purposes) => {
    const found = links.get(token);
    if (!found || found.expires < Date.now() || !purposes.includes(found.purpose)) throw badLink();
    return found;
  };
  const strong = (password) => {
    if (String(password).length < 12) throw invalid({ password: "At least 12 characters." });
  };
  function invite(box, { email, link: show }) {
    if (!email && !show) throw invalid({ invite: "Enter an address, or ask for a link." });
    if (email !== undefined && !/^\S+@\S+\.\S+$/.test(email)) throw invalid({ "invite.email": "This is not an email address." });
    if (email === box.address) throw invalid({ "invite.email": "The person cannot read this mailbox yet. Enter another address." });
    for (const [token, { box: of, purpose }] of links) if (of === box && purpose === "invite") links.delete(token);
    const way = link(box, "invite", "password", 3 * DAY, { email });
    box.invitation = { sent_to: email ?? null, expires_at: at(3 * DAY), expired: false };
    if (email) mail(email, "Choose the password of your mailbox", `Open this link:\n\n${way}\n`);
    return show ? { invitation_link: way } : {};
  }
  function setPassword(box) {
    Object.assign(box, { awaiting_password: false, invitation: null });
    for (const [token, { box: of }] of links) if (of === box) links.delete(token);
    later(box);
  }
  const change = (box, { display_name, quota_bytes, allowed, two_step_exempt, networks_exempt, inside_only }) => {
    if (inside_only !== undefined) rules.inside(box, inside_only);
    if (two_step_exempt !== undefined) Object.assign(box, { two_step_exempt, two_step_locked: false, two_step_due_at: null });
    if (networks_exempt !== undefined) Object.assign(box, { networks_exempt });
    if (quota_bytes > 5 * GIB) throw new Refused(422, "VALIDATION_FAILED", "The plan allows 5 GB for each mailbox.", { quota_bytes: "The plan allows 5 GB for each mailbox." });
    if (display_name !== undefined) box.display_name = display_name || null;
    if (quota_bytes) box.quota_bytes = quota_bytes;
    Object.assign(box.allowed, allowed);
    later(box);
  };
  const act = {
    suspend(box, reason = "admin") {
      if (box.status === "deleting") throw conflict("This mailbox is deleted. Restore it first.");
      Object.assign(box, { status: "suspended", suspension_reason: reason, access: reason === "abuse" ? "refused" : "blocked" });
    },
    restore(box, address) {
      if (box.address_released && !box.handed_over) {
        const wanted = address ? usable(address) : box.address;
        free(wanted, box, "ADDRESS_TAKEN");
        Object.assign(box, { address: wanted, address_released: false });
      }
      Object.assign(box, { status: "active", suspension_reason: null, access: "full", purge_at: null });
    },
    remind(box) {
      if (box.two_step === "on") throw conflict("It has two-step sign-in already.");
      if (!box.two_step_due_at && !box.two_step_locked) throw conflict("Nobody asks for two-step sign-in of this mailbox.");
      if (box.reminded) throw conflict("The owner was reminded in the last 24 hours.");
      box.reminded = true;
    },
    delete(box) {
      Object.assign(box, { status: "deleting", access: "blocked", purge_at: at(30 * DAY) });
    },
  };
  const replyOf = (box) => {
    const { reply } = box;
    if (!reply) return { absence: null };
    return { absence: { ...reply, pending: Date.now() < box.busy, state: Date.now() < box.busy && reply.enabled ? "waiting" : reply.state } };
  };

  const membersOf = (box) => ({
    most: 20,
    members: box.people.map((who) => {
      const { address, display_name, status } = one(who);
      return { id: who, address, display_name, status, active: status === "active" };
    }),
  });

  const M = "/api/v1/mailboxes";
  /** The body, the parts of the path and who asks. Answers [status, data, more]. */
  const routes = {
    [`GET ${M}`](_, __, query) {
      const wanted = (box) =>
        (!query.kind || box.kind === query.kind) && (!query.status || box.status === query.status) && (!query.search || box.address.includes(query.search.toLowerCase()))
        && (query.awaiting_password !== "true" || box.awaiting_password) && (query.absence !== "true" || box.absence?.enabled) && (query.inside_only !== "true" || box.inside_only) && (!query.import || box.import === query.import)
        && (!query.two_step || { on: box.two_step === "on", locked: box.two_step_locked, exempt: box.two_step_exempt, missing: box.kind === "person" && box.two_step !== "on" && !box.two_step_locked && !box.two_step_exempt }[query.two_step])
        && (query.nearly_full !== "true" || (box.used_bytes ?? 0) >= 0.8 * box.quota_bytes);
      const all = boxes.filter(wanted);
      const from = query.cursor ? all.findIndex(({ id }) => id === query.cursor) + 1 : 0;
      const rows = all.slice(from, from + Number(query.limit ?? 50));
      return [200, rows.map(shown), { page: { next_cursor: from + rows.length < all.length ? rows.at(-1).id : null } }];
    },
    [`POST ${M}`](body) {
      const address = usable(body.address);
      free(address);
      for (const alias of body.aliases ?? []) free(alias.includes("@") ? alias : `${alias}@${DOMAIN}`, undefined, "CONFLICT", "aliases");
      if (body.kind !== "shared" && Boolean(body.password) === Boolean(body.invite)) throw invalid({ password: "Choose either a password or an invitation." });
      if (body.password) strong(body.password);
      const box = add(address.split("@")[0], { kind: body.kind ?? "person", display_name: body.display_name ?? null, status: "provisioning", quota_bytes: body.quota_bytes ?? GIB });
      Object.assign(box.allowed, body.allowed);
      if (box.kind === "shared") Object.assign(box, { people: body.members ?? [], members: body.members?.length ?? 0 });
      let more = {};
      if (body.invite) {
        try {
          more = invite(box, body.invite);
        } catch (error) {
          boxes.splice(boxes.indexOf(box), 1);
          throw error;
        }
        box.awaiting_password = true;
      }
      later(box);
      setTimeout(() => (box.status = box.status === "provisioning" ? "active" : box.status), 1200);
      return [202, { ...shown(box), ...more }];
    },
    [`POST ${M}/bulk`]({ mailboxes, action, reason, change: wanted }) {
      if (mailboxes.length < 1 || mailboxes.length > 100) throw invalid({ mailboxes: "Choose 1 to 100 mailboxes." });
      const results = mailboxes.map((id) => {
        const box = boxes.find((row) => row.id === id);
        try {
          if (!box) throw missing();
          if (action === "change") change(box, wanted);
          else act[action](box, action === "suspend" ? reason : undefined);
          later(box);
          return { mailbox: id, address: box.address, ok: true };
        } catch ({ code, message }) {
          return { mailbox: id, address: box?.address ?? null, ok: false, error: { code, message } };
        }
      });
      return [200, { results }];
    },
    [`POST ${M}/import`]({ csv }) {
      const [head, ...lines] = csv.trim().split(/\r?\n/).map((line) => line.split(","));
      const id = randomUUID();
      const made = lines.map((cells) => {
        const row = Object.fromEntries(head.map((name, index) => [name, cells[index] ?? ""]));
        const box = add(row.address.split("@")[0], { import: id, display_name: row.name || null });
        if (row.invite) {
          invite(box, { email: row.invite });
          box.awaiting_password = true;
        }
        return { id: box.id, address: box.address, password: row.invite || row.password ? null : "abcde-fghjk-mnpqr-stuvw", invited: Boolean(row.invite) };
      });
      imports.set(id, { id, customer: CUSTOMER, created_at: at(), total: made.length, done: made.length });
      return [202, { ...imports.get(id), mailboxes: made }];
    },
    [`GET ${M}/imports/{id}`]: (_, [id]) => [200, imports.get(id)],
    [`GET ${M}/{id}`]: (_, [id]) => [200, shown(one(id))],
    [`PATCH ${M}/{id}`]: (body, [id], _, who) => ((body.two_step_exempt || body.networks_exempt) && signIn.confirm(who, body), change(one(id), body), [200, shown(one(id))]),
    [`DELETE ${M}/{id}`](body, [id], query, who) {
      if (query.permanent === "true" || query.release_address === "true") signIn.confirm(who, body);
      const box = one(id);
      if (query.permanent === "true") {
        boxes.splice(boxes.indexOf(box), 1);
        return [202, { ...shown(box), status: "purging" }];
      }
      if (query.release_address === "true") {
        if (box.sending_block) throw conflict("Sending is blocked for abuse. Lift that first.");
        Object.assign(box, { address_releasing: true });
        setTimeout(() => Object.assign(box, { address_releasing: false, address_released: true, aliases: [] }), 1000);
      }
      act.delete(box);
      return [202, shown(later(box))];
    },
    [`POST ${M}/{id}/restore`]: (body, [id]) => (act.restore(one(id), body?.address), [200, shown(later(one(id)))]),
    [`POST ${M}/{id}/suspend`]: ({ reason }, [id]) => (act.suspend(one(id), reason), [202, shown(later(one(id)))]),
    [`POST ${M}/{id}/password`]: ({ password, keep_recovery, confirm }, [id], _, who) => (strong(password), signIn.confirm(who, { confirm }), setPassword(person(id)), keep_recovery || Object.assign(one(id), { recovery: null, outside: null }), [202, shown(one(id))]),
    [`PUT ${M}/{id}/aliases`]({ aliases, confirm }, [id], _, who) {
      const wanted = aliases.map((name) => (name.includes("@") ? name : `${name}@${DOMAIN}`));
      if (one(id).aliases.some((alias) => !wanted.includes(alias))) signIn.confirm(who, { confirm });
      for (const alias of wanted) free(alias, one(id), "CONFLICT", "aliases");
      return [202, shown(later(Object.assign(one(id), { aliases: wanted })))];
    },
    [`POST ${M}/{id}/address`]({ address }, [id]) {
      const box = one(id);
      const wanted = usable(address);
      free(wanted, box);
      Object.assign(later(box), { aliases: [box.address, ...box.aliases.filter((alias) => alias !== wanted)], address: wanted });
      return [202, shown(box)];
    },
    [`POST ${M}/{id}/invitation`]({ lock, keep_recovery, confirm, ...way }, [id], _, who) {
      signIn.confirm(who, { confirm });
      const box = person(id);
      if (box.status !== "active") throw conflict("Restore the mailbox first.");
      const more = invite(box, way);
      if (!keep_recovery && way.email !== box.outside) Object.assign(box, { recovery: null, outside: null });
      if (lock) box.awaiting_password = true;
      return [202, { ...shown(box), ...more }];
    },
    [`DELETE ${M}/{id}/invitation`](_, [id]) {
      const box = person(id);
      for (const [token, { box: of, purpose }] of links) if (of === box && purpose === "invite") links.delete(token);
      box.invitation = null;
      return [200, shown(box)];
    },
    [`DELETE ${M}/{id}/recovery`]: (_, [id]) => (Object.assign(person(id), { recovery: null, outside: null }), [200, shown(one(id))]),
    [`GET ${M}/{id}/absence`]: (_, [id]) => [200, replyOf(person(id))],
    [`PUT ${M}/{id}/absence`](body, [id]) {
      const box = person(id);
      if (Buffer.byteLength(body.text) > 2047) throw invalid({ text: "The text is too long: at most 2,047 bytes, about 2,000 English letters." });
      if (body.ends_at && new Date(body.ends_at) < new Date()) throw invalid({ ends_at: "This day is over." });
      if (body.ends_at && body.starts_at && body.ends_at <= body.starts_at) throw invalid({ ends_at: "The last day is before the first." });
      const waits = body.starts_at && new Date(body.starts_at) > new Date();
      const state = box.address.startsWith("filters") && !body.replace_filters ? "own_filters" : waits ? "waiting" : "on";
      box.reply = {
        enabled: true, state, paused: false, subject: body.subject, text: body.text, starts_at: body.starts_at ?? null, ends_at: body.ends_at ?? null,
        replace_filters: body.replace_filters ?? false, filters_resting: Boolean(body.replace_filters) && state === "on", set_at: at(), ended_at: null, ended_by: null,
      };
      box.absence = { enabled: true, state, paused: false, starts_at: box.reply.starts_at, ends_at: box.reply.ends_at };
      later(box);
      return [202, replyOf(box)];
    },
    [`DELETE ${M}/{id}/absence`](_, [id]) {
      const box = person(id);
      if (box.reply?.enabled) Object.assign(box.reply, { enabled: false, state: "ended", filters_resting: false, ended_at: at(), ended_by: "person" });
      box.absence = null;
      return [202, replyOf(box)];
    },
    [`POST ${M}/{id}/handover`]({ members, old_mail, reason, display_name, confirm }, [id], _, who) {
      signIn.confirm(who, { confirm });
      const box = person(id);
      if (members.length < 1 || members.length > 20) throw invalid({ members: "Choose 1 to 20 people." });
      if (old_mail && !reason) throw invalid({ reason: "Say why the old mail is needed." });
      box.address_released = true;
      const shared = add(box.address.split("@")[0], { kind: "shared", display_name: display_name ?? null, members: members.length, people: members });
      box.handed_over = { to: shared.id, address: shared.address, at: at(), old_mail: old_mail ? "waiting" : "none", copied: old_mail ? 0 : null, total: null };
      if (old_mail) {
        // Whoever has "empty" in the address never got any mail.
        const total = box.address.includes("empty") ? 0 : 3480;
        setTimeout(() => Object.assign(box.handed_over ?? {}, { old_mail: "copying", copied: Math.min(total, 1200), total }), 1500);
        setTimeout(() => Object.assign(box.handed_over ?? {}, { old_mail: "done", copied: total }), 6000);
      }
      return [202, shown(later(box))];
    },
    [`DELETE ${M}/{id}/handover`]({ address_for_shared, confirm }, [id], _, who) {
      signIn.confirm(who, { confirm });
      const box = person(id);
      const shared = one(box.handed_over.to);
      const wanted = usable(address_for_shared, "address_for_shared");
      if (holder(wanted)) throw invalid({ address_for_shared: "This address is in use already." });
      shared.address = wanted;
      Object.assign(box, { awaiting_password: box.handed_over.old_mail !== "none", handed_over: null, address_released: false });
      return [202, shown(later(box))];
    },
    [`GET ${M}/{id}/members`]: (_, [id]) => [200, membersOf(one(id))],
    [`PUT ${M}/{id}/members`]: ({ members, confirm }, [id], _, who) => (members.some((added) => !one(id).people.includes(added)) && signIn.confirm(who, { confirm }), Object.assign(later(one(id)), { people: members, members: members.length }), [200, membersOf(one(id))]),
    [`GET ${M}/{id}/memberships`]: (_, [id]) => [200, { shared: boxes.filter((box) => box.people.includes(id)).map((box) => ({ id: box.id, address: box.address })), lists: [], catch_all: null }],
    [`GET ${M}/{id}/connection`]: (_, [id]) => [200, { username: one(id).address, webmail_url: "http://mail.bluewave.localhost:8090", servers: [["imap", 993], ["smtp", 465]].map(([protocol, port]) => ({ protocol, host: "mail.bluewave.localhost", port, encryption: "tls" })), phones: phones.settings(one(id)) }],
    [`GET ${M}/{id}/app-passwords`]: () => [200, { items: [], checking: false, revoking: false, checked_at: at() }],
    [`GET ${M}/{id}/sending`]: () => [200, { hours: [], days: [] }],

    "GET /api/v1/customers/{id}/password-help": () => [200, { enabled: help }],
    "PUT /api/v1/customers/{id}/password-help": ({ enabled }) => ((help = enabled), [200, { enabled }]),
    "GET /api/v1/customers/{id}": () => [200, { id: CUSTOMER, name: "Northwind Traders", status: "active", created_at: at(-90 * DAY), reseller: RESELLER, reseller_name: "Bluewave Hosting", contact_email: "neha@portal.test" }],
    "GET /api/v1/domains": () => [200, [{
      id: DOMAIN_ID, customer: CUSTOMER, customer_name: "Northwind Traders", name: DOMAIN, status: "active", name_taken: false, being_prepared: false, moving: false,
      mailboxes: boxes.length, created_at: at(-80 * DAY), sending_since: at(-79 * DAY), dns_ok: true,
    }], { page: { next_cursor: null } }],
    // What the start page and the menu ask besides: nothing is there.
    "GET /api/v1/imports": () => [200, [], { page: { next_cursor: null } }],
    "GET /api/v1/usage/total": () => [200, []],
    "GET /api/v1/monitoring/figures": (_, __, { range = "24h" }) => [200, { available: false, range, from: at(-7 * DAY), step_seconds: 3600, figures: [] }],
    "GET /api/v1/customers": () => [200, [], { page: { next_cursor: null } }],
    "GET /api/v1/abuse-cases": () => [200, [], { page: { next_cursor: null } }],
    "GET /api/v1/service-alerts": () => [200, [], { page: { next_cursor: null } }],
    "GET /api/v1/subscriptions": () => [200, [], { page: { next_cursor: null } }],
    "GET /api/v1/summary": (_, __, ___, who) => [200, selling.summary(who, {
      kind: "customer",
      usage: {
        mailboxes: boxes.length, mailboxes_included: 100, shared_mailboxes: 1, shared_mailboxes_included: 5, storage_used_bytes: GIB, storage_allotted_bytes: 40 * GIB,
        aliases: 2, aliases_included: 100, aliases_per_mailbox: 10, forwarders: 0, forwarders_included: 10, forwarders_per_domain: 10,
      },
    })],
    "GET /api/v1/me": (_, __, ___, who) => {
      const { name, role, kind, id, permissions } = PEOPLE[who];
      return [200, selling.me(who, { id: randomUUID(), email: ACCOUNTS[who].email, display_name: name, role, permissions, tenant: { kind, id: id ?? null }, tenant_name: kind === "customer" ? "Northwind Traders" : kind === "reseller" ? "Bluewave Hosting" : null, direct: kind === "platform" ? null : false, mfa_enabled: signIn.world.second.has(who), mfa_required: false, stage: "active", two_step_required_from: signIn.world.required_from })];
    },
    "GET /api/v1/me/brand": (_, __, ___, who) => [200, { ...look, portal_url: portals[PEOPLE[who].kind], webmail_url: "http://mail.bluewave.localhost:8090" }],
    "GET /api/v1/me/tenant": () => [200, { id: CUSTOMER, kind: "customer", name: "Northwind Traders", direct: false, contact_email: "neha@portal.test", contact_phone: null }],
    "GET /api/v1/brand": (_, __, { host }) => [200, { ...look, is_brand: host?.startsWith("bluewave"), portal_url: `http://${host}` }],

    "POST /api/v1/auth/login": ({ email, password }) => {
      const who = Object.keys(ACCOUNTS).find((name) => ACCOUNTS[name].email === email && ACCOUNTS[name].password === password);
      if (!who) throw new Refused(401, "INVALID_CREDENTIALS", "Email or password is wrong.");
      near(who);
      return [200, { access_token: who, expires_in: 900, stage: "active" }, null, `rm_refresh=${who}; Path=/api/v1/auth; HttpOnly`];
    },
    "POST /api/v1/auth/refresh": (_, __, ___, ____, cookies) => {
      const who = /rm_refresh=(\w+)/.exec(cookies)?.[1];
      if (!who) throw new Refused(401, "UNAUTHENTICATED", "Your session has ended.");
      near(who);
      return [200, { access_token: who, expires_in: 900, stage: "active" }];
    },

    "POST /api/v1/auth/logout": () => [204, undefined, null, "rm_refresh=; Path=/api/v1/auth; Max-Age=0"],

    "POST /api/v1/mailbox-password/open"({ token }) {
      const { box, purpose, email, expires } = opened(token, "invite", "reset");
      return [200, { address: box.address, purpose, product: look.name, webmail_url: "http://mail.bluewave.localhost:8090", expires_at: new Date(expires).toISOString(), sent_to_hint: purpose === "invite" ? hint(email) ?? null : null }];
    },
    "POST /api/v1/mailbox-password/set"({ token, password, keep_recovery }) {
      const { box, email } = opened(token, "invite", "reset");
      strong(password);
      setPassword(box);
      if (keep_recovery && email) Object.assign(box, { outside: email, recovery: { email_hint: hint(email), usable_from: at() } });
      return [204];
    },
    "POST /api/v1/mailbox-password/forgot"({ address }) {
      const box = holder(address.toLowerCase());
      const browser = randomUUID();
      if (help && box?.outside && new Date(box.recovery.usable_from) <= new Date()) {
        const code = String(10_000_000 + Math.floor(Math.random() * 89_999_999));
        links.set(browser, { box, purpose: "code", code, tries: 0, expires: Date.now() + 900_000 });
        mail(box.outside, "Your code for a new password", `Your code:\n\n${code}\n`);
      }
      return [202, undefined, null, `rm_forgot=${browser}; Path=/api/v1/mailbox-password; HttpOnly`];
    },
    "POST /api/v1/mailbox-password/code"({ address, code }, _, __, ___, cookies) {
      const found = links.get(/rm_forgot=([\w-]+)/.exec(cookies)?.[1]);
      if (!found || found.box !== holder(address.toLowerCase()) || ++found.tries > 5 || found.code !== code) throw new Refused(422, "INVALID_CODE", "This code does not work.");
      return [200, { token: link(found.box, "reset", "password", 900_000).split("token=")[1] }];
    },
    "POST /api/v1/mailbox-recovery/request"({ address }) {
      const box = holder(address.toLowerCase());
      if (box) mail(box.address, "Add a private address for a forgotten password", `Open this link:\n\n${link(box, "address", "recovery", 3_600_000)}\n`);
      return [202];
    },
    "POST /api/v1/mailbox-recovery/open"({ token }) {
      const { box, purpose, email, expires } = opened(token, "address", "confirm", "undo");
      return [200, { address: box.address, purpose, product: look.name, expires_at: new Date(expires).toISOString(), email_hint: hint(email ?? box.outside) ?? null }];
    },
    "POST /api/v1/mailbox-recovery/change"({ token, email }) {
      const { box } = opened(token, "address");
      if (email.endsWith(DOMAIN)) throw invalid({ email: "This address is on this platform as well. Choose one elsewhere." });
      mail(email, "Confirm your private address", `Open this link:\n\n${link(box, "confirm", "recovery/confirm", DAY, { email })}\n`);
      links.delete(token);
      return [202];
    },
    "POST /api/v1/mailbox-recovery/confirm"({ token }) {
      const { box, email } = opened(token, "confirm");
      if (box.outside) mail(box.outside, "Your private address was changed", `Not you? Open this link:\n\n${link(box, "undo", "recovery/undo", 7 * DAY, { email: box.outside })}\n`);
      // At once if nobody used the mailbox before.
      Object.assign(box, { outside: email, recovery: { email_hint: hint(email), usable_from: at(box.address.startsWith("unused") ? 0 : 7 * DAY) } });
      links.delete(token);
      return [200, box.recovery];
    },
    "POST /api/v1/mailbox-recovery/undo"({ token }) {
      const { box, email } = opened(token, "undo");
      Object.assign(box, { outside: email, recovery: { email_hint: hint(email), usable_from: at() } });
      links.delete(token);
      return [204];
    },
  };
  const look = { name: "Bluewave Mail", logo_url: null, colors: { color: "#0f6d8c", text_color: "#ffffff", light: { color: "#0f6d8c", text: "#ffffff" }, dark: { color: "#4fb3d1", text: "#06212b" } } };
  const signIn = signInRoutes({ boxes, one, person, link, opened, links, mail, hint, shown, later, strong, holder, at, Refused, conflict, invalid, PEOPLE, ACCOUNTS, brand: look, WEBMAIL: "http://mail.bluewave.localhost:8090", CUSTOMER, phones: () => phones, selling: () => selling, rules: () => rules });
  const phones = phoneRoutes({ boxes, person, later: (box) => shown(later(box)), confirm: signIn.confirm, session: signIn.session, at, conflict, missing, portal: portals.customer });
  const selling = sellingRoutes({ boxes, at, Refused, invalid, conflict, missing, confirm: signIn.confirm, PEOPLE, CUSTOMER, RESELLER });
  const rules = ruleRoutes({ boxes, one, at, Refused, invalid, conflict, confirm: signIn.confirm, PEOPLE, shown, domain: DOMAIN });
  rules.fresh();
  /** People of a company with a rule about networks, who are somewhere else now. */
  const near = (who) => {
    if (signIn.world.elsewhere.has(who)) throw new Refused(401, "NETWORK_NOT_ALLOWED", "Your company allows signing in only from certain networks, and you are in another one. Ask an administrator of your company. If you are the only one, ask Acme Mail (help@acme.test).");
  };
  const table = Object.entries({ ...routes, ...signIn.routes, ...phones.routes, ...selling.routes, ...rules.routes }).map(([name, run]) => {
    const [method, path] = name.split(" ");
    return { method, run, fixed: !path.includes("{"), pattern: new RegExp(`^${path.replaceAll(/\{\w+\}/g, "([^/]+)")}$`) };
  }).toSorted((a, b) => b.fixed - a.fixed);

  // Somebody to choose from, and one of each state.
  for (const [local, name, used] of [["zoya", "Zoya Ali", 0.2], ["sunil", "Sunil Mehta", 0.96], ["rohan", "Rohan Gupta", 0.83], ["meera", "Meera Nair", 0.4], ["priya", "Priya Sharma", 0.1], ["arjun", "Arjun Patel", 0.6]]) {
    add(local, { display_name: name, used_bytes: Math.round(used * GIB), checked_at: at(-3_600_000) });
  }
  add("filters", { display_name: "Farah Khan" });
  const { sent_to } = Object.assign(add("invited", { display_name: "Imran Sheikh", awaiting_password: true }), { invitation: { sent_to: "imran@home.example", expires_at: at(2 * DAY), expired: false } }).invitation;
  Object.assign(add("late", { display_name: "Lata Iyer", awaiting_password: true }), { invitation: { sent_to, expires_at: at(-DAY), expired: true } });
  add("nolink", { awaiting_password: true });
  add("unused", { display_name: "Uma Rao" });
  add("office", { kind: "shared", display_name: "Office", members: 1, people: [boxes.at(-1).id], aliases: [`info@${DOMAIN}`] });
  add("soon", { display_name: "Sonal Shah", absence: { enabled: true, state: "waiting", paused: false, starts_at: at(3 * DAY), ends_at: at(9 * DAY) } });
  // Its address is a list now.
  add("team", { display_name: "Tara Bose", status: "deleting", access: "blocked", purge_at: at(20 * DAY), address_released: true });
  add("away", { display_name: "Anil Das", recovery: { email_hint: "a•••@gmail.com", usable_from: at(5 * DAY) }, absence: { enabled: true, state: "on", paused: false, starts_at: null, ends_at: at(9 * DAY) }, reply: {
    enabled: true, state: "on", paused: false, subject: "Away until 5 January", text: "I am away until 5 January.\nIf it is urgent, please write to office@northwind-demo.example.", starts_at: null, ends_at: at(9 * DAY),
    replace_filters: true, filters_resting: true, set_at: at(), ended_at: null, ended_by: null,
  } });

  const server = createServer(async (request, response) => {
    const url = new URL(request.url, "http://mock");
    const query = Object.fromEntries(url.searchParams);
    const send = (status, body, cookie) => {
      response.writeHead(status, { "content-type": "application/json", ...(cookie ? { "set-cookie": cookie } : {}) });
      response.end(body === undefined ? undefined : JSON.stringify(body));
    };
    // The email server of the development system, as far as the tests ask it.
    if (url.pathname === "/api/v1/search") {
      const [, to, , subject] = /^to:(\S+)( subject:"(.*)")?$/.exec(query.query) ?? [];
      return send(200, { messages: outbox.filter((one) => one.To[0].Address === to && (!subject || one.Subject.includes(subject))) });
    }
    const message = /^\/api\/v1\/message\/(.+)$/.exec(url.pathname);
    if (message) return send(200, outbox.find(({ ID }) => ID === message[1]));

    let text = "";
    for await (const piece of request) text += piece;
    const body = text ? JSON.parse(text) : undefined;
    const route = table.find((one) => one.method === request.method && one.pattern.test(url.pathname));
    const who = request.headers.authorization?.replace("Bearer ", "");
    // The portals ask this themselves, without a person. It has an answer of its own shape.
    if (url.pathname === "/health/ready") return send(200, { status: "up" });
    try {
      if (!route) {
        problems.push(`${request.method} ${url.pathname}: the made-up API does not know this`);
        throw missing();
      }
      problems.push(...wrongRequest(request.method, url.pathname, body));
      if (!who && !/\/(auth|brand|mailbox-password|mailbox-recovery|mailbox-security)/.test(url.pathname)) throw new Refused(401, "UNAUTHENTICATED", "Sign in first.");
      if (who && !url.pathname.endsWith("/auth/logout")) near(who);
      const [status, data, more, cookie] = route.run(body, route.pattern.exec(url.pathname).slice(1), query, who, request.headers.cookie ?? "");
      const answer = data === undefined ? undefined : { data, ...more };
      problems.push(...wrongAnswer(request.method, url.pathname, status, answer));
      send(status, answer, cookie);
    } catch (error) {
      if (!(error instanceof Refused)) throw error;
      send(error.status, { error: { code: error.code, message: error.message, fields: error.fields } });
    }
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return Object.assign(server, { signIn, phones, selling, rules, boxes, refused: (...all) => new Refused(...all) });
}
