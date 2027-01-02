// Another portal that sells, as the made-up API of mock.mjs has it: plans, totals and shares,
// who has not paid, the first administrator, the messages to that portal and its keys.
import { randomUUID } from "node:crypto";

const DAY = 86_400_000;
const GIB = 1024 ** 3;
export const SHOP = "https://shop.acme.example/account";
const id = (last) => `01900000-0000-7000-8000-00000000${last}`;
export const IDS = { lotus: id("0011"), direct: id("0012"), silver: id("0021"), starter: id("0031"), business: id("0032"), retired: id("0033") };
export const PLAN = { starter: { id: IDS.starter, name: "Starter" }, business: { id: IDS.business, name: "Business" }, retired: { id: IDS.retired, name: "Classic" } };
const EVENTS = [
  "customer.suspended", "customer.restored", "customer.closed", "customer.erased", "customer.sending_blocked", "customer.sending_allowed", "abuse_case.opened", "abuse_case.closed",
  "domain.verified", "domain.deleted", "domain.claim_expired", "mailbox.created", "mailbox.deleted", "reseller.suspended", "reseller.restored", "reseller.closed",
  "customer.share_given", "customer.share_changed", "customer.share_ended", "reseller.total_given", "reseller.total_changed", "reseller.total_ended", "platform.restored",
];
const page = { page: { next_cursor: null } };
const NOBODY = id("0000");

export function sellingRoutes({ boxes, at, Refused, invalid, conflict, missing, confirm, PEOPLE, CUSTOMER, RESELLER }) {
  const amount = (mailboxes, gigabytes) => ({ mailboxes, storage_bytes: gigabytes * GIB });
  /** What a test changes. `on`: another portal sells. `old`: there is something from before. */
  const world = {
    on: false, url: SHOP, old: false, master: false, keys: 0, receiver: null, deliveries: [], secret: 0, arrives: true, refuse: null, asked: [],
    customers: [], resellers: [], plans: new Map(), totals: new Map(), admins: new Map(), apiKeys: [],
  };
  const row = (one, name, reseller, more) => ({ id: one, name, status: "active", created_at: at(-90 * DAY), reseller, contact_email: null, contact_phone: null, external_id: null, billing_blocked_at: null, sending_blocked_at: null, suspension_reason: null, subscription_state: null, plan_name: null, ...more });
  function fresh() {
    Object.assign(world, { receiver: null, deliveries: [], arrives: true, refuse: null, old: false, master: false, url: SHOP, keys: 0, apiKeys: [], asked: [] });
    world.customers = [
      row(CUSTOMER, "Northwind Traders", RESELLER, { contact_email: "neha@portal.test", external_id: "K-1001" }),
      row(IDS.lotus, "Lotus Textiles", RESELLER),
      row(IDS.direct, "Direct Foods", null, { external_id: "K-1003" }),
    ];
    world.resellers = [
      row(RESELLER, "Bluewave Hosting", undefined, { kind: "reseller", customers: 2, parent: null, external_id: "R-7" }),
      row(IDS.silver, "Silverline Mail", undefined, { kind: "reseller", customers: 0, parent: null }),
    ];
    world.plans = new Map([
      [CUSTOMER, { plan: PLAN.business, ...amount(25, 120), from: "reseller", reseller: RESELLER, since: at(-40 * DAY) }],
      [IDS.direct, { plan: PLAN.starter, mailboxes: 12, storage_bytes: null, from: "platform", reseller: null, since: at(-20 * DAY) }],
    ]);
    world.totals = new Map([[RESELLER, { plan: PLAN.business, ...amount(100, 500), since: at(-60 * DAY) }]]);
    world.admins = new Map([[CUSTOMER, [["neha@portal.test", "active"]]], [RESELLER, [["bluewave@portal.test", "active"]]], [IDS.direct, [["first@foods.example", "invited"]]]]);
  }
  fresh();
  const customer = (one) => world.customers.find((entry) => entry.id === one) ?? (() => { throw missing(); })();
  const reseller = (one) => world.resellers.find((entry) => entry.id === one) ?? (() => { throw missing(); })();
  const named = ({ external_id, ...entry }, who) => {
    const plan = world.on && world.plans.get(entry.id);
    return { ...(PEOPLE[who]?.kind === "platform" ? { external_id } : {}), ...entry, reseller_name: entry.reseller ? reseller(entry.reseller).name : null, plan_name: plan ? plan.plan.name : entry.plan_name, subscription_state: plan ? (entry.billing_blocked_at ? "blocked" : "active") : entry.subscription_state };
  };
  const use = (one) => (one === CUSTOMER ? { mailboxes: boxes.length, storage_bytes: 20 * GIB, domains: 1 } : one === IDS.direct ? { mailboxes: 3, storage_bytes: 3 * GIB, domains: 1 } : { mailboxes: 0, storage_bytes: 0, domains: 0 });
  const planOf = (one) => {
    const plan = world.plans.get(one);
    if (!plan) throw missing();
    return { ...plan, blocked: Boolean(customer(one).billing_blocked_at), use: use(one) };
  };
  const shares = (of) => [
    ...world.customers.filter((entry) => entry.reseller === of && world.plans.get(entry.id)?.from === "reseller").map((entry) => {
      const { mailboxes, storage_bytes } = world.plans.get(entry.id);
      const { domains, ...used } = use(entry.id);
      return { kind: "customer", id: entry.id, name: entry.name, mailboxes, storage_bytes, use: used };
    }),
    ...world.resellers.filter((entry) => entry.parent === of && world.totals.has(entry.id)).map((entry) => {
      const { mailboxes, storage_bytes } = world.totals.get(entry.id);
      return { kind: "reseller", id: entry.id, name: entry.name, mailboxes, storage_bytes, use: given(entry.id) };
    }),
  ];
  const given = (of) => shares(of).reduce((sum, one) => ({ mailboxes: sum.mailboxes + one.mailboxes, storage_bytes: sum.storage_bytes + one.storage_bytes }), { mailboxes: 0, storage_bytes: 0 });
  const totalOf = (one) => {
    const total = world.totals.get(one);
    if (!total) throw missing();
    return { ...total, blocked: Boolean(reseller(one).billing_blocked_at), given: given(one) };
  };
  /** Takes it out of the total of somebody, as the API does. */
  function take(from, wanted, before = { mailboxes: 0, storage_bytes: 0 }) {
    const total = world.totals.get(from);
    if (!total) throw conflict("This reseller has no total yet, so there is nothing to give a share of.", "NO_PLAN");
    const grows = wanted.mailboxes > before.mailboxes || wanted.storage_bytes > before.storage_bytes;
    if (grows && reseller(from).billing_blocked_at) throw conflict("The total of this reseller is not paid. Until it is, nothing more can be given away; what was given stays.", "UNPAID");
    const now = given(from);
    const fields = {};
    if (now.mailboxes - before.mailboxes + wanted.mailboxes > total.mailboxes) fields.mailboxes = `Only ${total.mailboxes - now.mailboxes + before.mailboxes} are left.`;
    if (now.storage_bytes - before.storage_bytes + wanted.storage_bytes > total.storage_bytes) fields.storage = "So much is not left.";
    if (Object.keys(fields).length > 0) throw new Refused(409, "LIMIT_REACHED", "The total of this reseller has not so much left. Give less, take some back from others, or ask for a larger total.", fields);
  }
  const fits = (used, wanted) => {
    const fields = {};
    if (wanted.mailboxes < used.mailboxes) fields.mailboxes = `${used.mailboxes} are in use.`;
    if (wanted.storage_bytes !== null && wanted.storage_bytes < used.storage_bytes) fields.storage = `${used.storage_bytes / GIB} GB are in use.`;
    if (Object.keys(fields).length > 0) throw new Refused(409, "DOES_NOT_FIT", "More is in use than this plan allows.", fields);
  };
  const numbered = (list, body, self) => {
    const has = body.external_id && list.find((entry) => entry.external_id === body.external_id && entry.id !== self);
    if (has) throw new Refused(409, "CONFLICT", "This number is in use already.", { external_id: has.id });
  };
  const first = (of) => (body, [one], _, who) => {
    of(one);
    confirm(who, body);
    const people = world.admins.get(one) ?? [];
    if (people.some(([, state]) => state === "active")) throw conflict("There is an administrator already.");
    const again = people.some(([email]) => email === body.email);
    world.admins.set(one, [[body.email, "invited"]]);
    return [again ? 200 : 201, person(one, body.email, "invited", body.display_name)];
  };
  const person = (of, email, status, name) => {
    const kind = world.customers.some((entry) => entry.id === of) ? "customer" : "reseller";
    return { id: randomUUID(), email, display_name: name || "The Administrator", status, role: kind === "customer" ? "CUSTOMER_ADMIN" : "RESELLER_ADMIN", permissions: [], tenant: { kind, id: of }, tenant_name: null, mfa_enabled: false, created_at: at(-DAY), last_sign_in_at: null };
  };
  const plan = (one, more) => ({ ...PLAN[one], status: "active", aliases: 10, api_access: true, domains: 5, forwarders: 10, mailboxes: 10, shared_mailboxes: 5, storage_bytes: 10 * GIB, offers: [], created_at: at(-200 * DAY), updated_at: at(-200 * DAY), ...more });
  const paper = { legal_name: "Acme Mail", address: "12 Park Street, Kolkata", state_code: "19", gstin: null };
  const old = (data) => () => [200, world.old ? [data] : [], page];

  const shown = (receiver) => (receiver ? { ...receiver, waiting: world.deliveries.filter(({ state }) => state === "waiting").length, given_up: world.deliveries.filter(({ state, kind }) => state === "given_up" && kind !== "test").length } : null);
  const secret = () => `whsec_${String((world.secret += 1)).padStart(4, "0")}aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789`;
  const deliver = (one) => setTimeout(() => Object.assign(one, world.arrives ? { state: "delivered", status: 200, problem: null, next_attempt_at: null, finished_at: at(), attempts: one.attempts + 1, last_attempt_at: at() } : { state: one.kind === "test" ? "given_up" : "waiting", status: 500, problem: "status", attempts: one.attempts + 1, last_attempt_at: at(), next_attempt_at: one.kind === "test" ? null : at(600_000), finished_at: one.kind === "test" ? at() : null }), 700);
  /** Something that the other portal is told. */
  const tell = (kind, more = {}) => {
    const one = { id: randomUUID(), kind, at: at(), customer: null, reseller: null, resource: { kind: "customer", id: CUSTOMER }, state: "waiting", attempts: 0, last_attempt_at: null, next_attempt_at: at(), finished_at: null, status: null, problem: null, ...more };
    world.deliveries.unshift(one);
    return one;
  };
  const key = (name, days, more = {}) => ({ id: randomUUID(), user_id: NOBODY, name, prefix: "rmk_7Qd2", permissions: ["customers:read", "customers:manage", "plans:assign"], networks: ["192.0.2.7/32"], created_at: at(-60 * DAY), expires_at: at(days * DAY), last_used_at: at(-3_600_000), revoked_at: null, ends_soon: days > 0 && days <= 30, ...more });
  const C = "/api/v1/customers/{id}";
  const R = "/api/v1/resellers/{id}";
  const S = "/api/v1/selling-webhook";
  const routes = {
    "GET /api/v1/customers": (_, __, query, who) => [200, world.on ? world.customers.filter((entry) => (PEOPLE[who].kind === "platform" || entry.reseller === PEOPLE[who].id) && (!query.reseller || entry.reseller === query.reseller) && (!query.external_id || entry.external_id === query.external_id) && (!query.search || entry.name.toLowerCase().includes(query.search.toLowerCase()))).map((entry) => named(entry, who)) : [], page],
    "POST /api/v1/customers"(body, _, __, who) {
      numbered(world.customers, body);
      const made = row(randomUUID(), body.name, PEOPLE[who].kind === "platform" ? (body.reseller ?? null) : PEOPLE[who].id, { contact_email: body.contact_email ?? null, external_id: body.external_id ?? null, created_at: at() });
      world.customers.push(made);
      return [201, named(made, who)];
    },
    [`GET ${C}`]: (_, [one], __, who) => [200, named(customer(one), who)],
    [`PATCH ${C}`](body, [one], __, who) {
      numbered(world.customers, body, one);
      return [200, named(Object.assign(customer(one), body), who)];
    },
    [`POST ${C}/suspend`]: ({ reason }, [one], _, who) => [200, named(Object.assign(customer(one), { status: "suspended", suspension_reason: reason }), who)],
    [`GET ${C}/plan`]: (_, [one]) => [200, (customer(one), planOf(one))],
    [`PUT ${C}/plan`](body, [one]) {
      const wanted = Object.values(PLAN).find((entry) => entry.id === body.plan);
      if (!wanted) throw invalid({ plan: "There is no such plan." });
      const mailboxes = 10 + (body.extra_mailboxes ?? 0);
      fits(use(one), { mailboxes, storage_bytes: body.storage_bytes ?? null });
      Object.assign(customer(one), { billing_blocked_at: null });
      world.plans.set(one, { plan: wanted, mailboxes, storage_bytes: body.storage_bytes ?? null, from: "platform", reseller: null, since: at() });
      return [200, planOf(one)];
    },
    [`DELETE ${C}/plan`]: (_, [one]) => (planOf(one), world.plans.delete(one), [204]),
    [`PUT ${C}/billing-block`]: (_, [one], __, who) => [200, named(Object.assign(customer(one), { billing_blocked_at: at() }), who)],
    [`DELETE ${C}/billing-block`](_, [one], __, who) {
      if (!world.plans.has(one)) throw conflict("This customer has no plan that is paid. Give it one, which also ends the block.", "NO_PLAN");
      return [200, named(Object.assign(customer(one), { billing_blocked_at: null }), who)];
    },
    [`PUT ${C}/share`](body, [one]) {
      if (world.refuse) throw world.refuse;
      const before = world.plans.get(one);
      const from = customer(one).reseller;
      take(from, body, before);
      fits(use(one), body);
      world.plans.set(one, { plan: world.totals.get(from).plan, ...body, from: "reseller", reseller: from, since: before?.since ?? at() });
      return [200, planOf(one)];
    },
    [`DELETE ${C}/share`]: (_, [one]) => (planOf(one), world.plans.delete(one), [204]),
    [`POST ${C}/first-administrator`]: first(customer),
    "GET /api/v1/resellers": (_, __, query) => [200, world.resellers.filter((entry) => !query.search || entry.name.toLowerCase().includes(query.search.toLowerCase())).map((entry) => ({ ...entry, parent_name: entry.parent ? reseller(entry.parent).name : null })), page],
    [`GET ${R}`]: (_, [one]) => [200, { ...reseller(one), balance_minor: world.old ? 125_000 : 0 }],
    [`PATCH ${R}`](body, [one]) {
      numbered(world.resellers, body, one);
      return [200, Object.assign(reseller(one), body)];
    },
    [`GET ${R}/total`]: (_, [one]) => [200, totalOf(one)],
    [`PUT ${R}/total`](body, [one], __, who) {
      const before = world.totals.get(one);
      const { kind, id: own } = PEOPLE[who];
      if (kind !== "platform") take(own, body, before);
      const wanted = body.plan ? Object.values(PLAN).find((entry) => entry.id === body.plan) : (before?.plan ?? world.totals.get(own)?.plan);
      if (!wanted) throw invalid({ plan: "Choose a plan." });
      const gone = given(one);
      if (body.mailboxes < gone.mailboxes) throw new Refused(409, "DOES_NOT_FIT", "More than this was given away already.", { mailboxes: `${gone.mailboxes} are given away.` });
      world.totals.set(one, { plan: wanted, mailboxes: body.mailboxes, storage_bytes: body.storage_bytes, since: before?.since ?? at() });
      return [200, totalOf(one)];
    },
    [`DELETE ${R}/total`](_, [one]) {
      const { given: gone } = totalOf(one);
      if (gone.mailboxes > 0) throw conflict("Parts of this total are given away. Take them back first.");
      world.totals.delete(one);
      return [204];
    },
    [`GET ${R}/shares`]: (_, [one]) => [200, shares(one), page],
    [`PUT ${R}/billing-block`]: (_, [one]) => [200, Object.assign(reseller(one), { billing_blocked_at: at() })],
    [`DELETE ${R}/billing-block`]: (_, [one]) => [200, Object.assign(reseller(one), { billing_blocked_at: null })],
    [`POST ${R}/first-administrator`]: first(reseller),
    "GET /api/v1/plans": () => [200, [plan("starter", { storage_bytes: 5 * GIB, domains: 1 }), plan("business"), plan("retired", { status: "retired" })], page],

    "GET /api/v1/invoices": old({ id: randomUUID(), number: "ACME/26-27/0042", kind: "invoice", buyer: { ...paper, legal_name: "Northwind Traders" }, seller: paper, currency: "INR", net_minor: 100_000, cgst_minor: 0, sgst_minor: 0, igst_minor: 18_000, total_minor: 118_000, issued_on: "2026-11-01", created_at: at(-60 * DAY), customer: null, reseller: null, pdf_ready: true, place_of_supply: "19", place_of_supply_name: "West Bengal", month: null, corrects: null, corrects_date: null, corrects_number: null, payment: null, reason: null }),
    "GET /api/v1/me/support": () => [200, { name: "Bluewave Mail", contact: null }],
    "GET /api/v1/usage": () => [200, [], page],
    "GET /api/v1/aliases": () => [200, [], page],
    "GET /api/v1/lists": () => [200, [], page],
    "GET /api/v1/forwarders": () => [200, [], page],
    "GET /api/v1/import-providers": () => [200, []],
    "GET /api/v1/payments": () => [200, [], page],
    "GET /api/v1/charges": () => [200, [], page],
    "GET /api/v1/subscriptions": () => [200, [], page],
    "GET /api/v1/wallets": () => [200, [], page],

    [`GET ${S}`]: () => [200, { events: EVENTS, receiver: shown(world.receiver) }],
    [`PUT ${S}`](body, _, __, who) {
      confirm(who, body);
      if (!/^https:\/\/[\w-]+(\.[\w-]+)+(\/|$)/.test(body.url)) throw invalid({ url: "Enter an address that begins with https:// and has a name, such as https://shop.example/mail." });
      const before = world.receiver;
      world.receiver = { created_at: at(), former_secret_until: null, last_delivered_at: null, last_problem: null, waiting: 0, given_up: 0, ...before, url: body.url, events: body.events ?? EVENTS };
      return before ? [200, { receiver: shown(world.receiver), secret: null }] : [201, { receiver: shown(world.receiver), secret: secret() }];
    },
    [`DELETE ${S}`](body, _, __, who) {
      confirm(who, body);
      world.receiver = null;
      return [204];
    },
    [`POST ${S}/secret`](body, _, __, who) {
      confirm(who, body);
      if (!world.receiver) throw missing();
      world.receiver.former_secret_until = at(DAY);
      return [200, { secret: secret(), former_secret_until: world.receiver.former_secret_until }];
    },
    [`POST ${S}/test`]() {
      if (!world.receiver) throw missing();
      const one = tell("test", { resource: { kind: "platform", id: NOBODY } });
      const answer = { ...one };
      deliver(one);
      return [202, answer];
    },
    [`GET ${S}/deliveries`]: (_, __, { state }) => [200, world.deliveries.filter((one) => !state || one.state === state), page],
    [`POST ${S}/deliveries/{id}/again`](_, [one]) {
      const found = world.deliveries.find((entry) => entry.id === one);
      if (!found || !world.receiver) throw missing();
      Object.assign(found, { state: "waiting", next_attempt_at: at(), finished_at: null });
      deliver(found);
      return [202, found];
    },
    "GET /api/v1/api-keys": () => [200, world.apiKeys, page],
    "POST /api/v1/api-keys"(body) {
      if (body.permissions.includes("plans:assign") && body.networks.length === 0) throw invalid({ networks: "A key that gives plans needs the address from which it is used." });
      const made = key(body.name, 90, { permissions: body.permissions, networks: body.networks, last_used_at: null });
      world.apiKeys.push(made);
      return [201, { ...made, key: `rmk_${randomUUID().replaceAll("-", "")}` }];
    },
    "POST /api/v1/me/password"(body) {
      const ended = world.keys;
      world.keys = 0;
      if (body.password.length < 12) throw invalid({ password: "At least 12 characters." });
      return [200, { access_token: "admin", expires_in: 900, stage: "active", api_keys_ended: ended }];
    },
  };
  /** `/me` with what this adds, and the figures of the dashboards. */
  const me = (who, before) => ({
    ...before, billing_elsewhere: world.on, selling_portal_url: world.on && before.tenant.kind !== "customer" ? world.url : null, api_keys: world.keys,
    ...(world.on && before.tenant.kind === "platform" ? { permissions: [...before.permissions, "plans:assign", "resellers:manage", "users:manage", "api-keys:manage"] } : {}),
    ...(world.on && before.tenant.kind === "reseller" ? { permissions: [...before.permissions, "resellers:read", ...(world.master ? ["resellers:manage"] : [])], ...(world.master ? { tenant: { ...before.tenant, kind: "master" }, role: "MASTER_RESELLER" } : {}) } : {}),
  });
  const counts = { active: 2, closed: 0, new_this_month: 1, suspended: 0 };
  const summary = (who, before) => {
    const { kind } = PEOPLE[who];
    if (!world.on) return before;
    if (kind === "customer") {
      const plan = world.plans.get(CUSTOMER);
      return { ...before, usage: { ...before.usage, mailboxes_included: plan?.mailboxes ?? 0, storage_included_bytes: plan?.storage_bytes ?? null }, plan: plan ? { plan_name: plan.plan.name, from: plan.from, blocked: Boolean(customer(CUSTOMER).billing_blocked_at) } : null };
    }
    return {
      kind, customers: { ...counts, active: world.customers.length }, domains: { active: 3, being_prepared: 1, deleting: 0, pending: 0, problems: 0, suspended: 0, verified: 3 }, mailboxes: { active: boxes.length, deleting: 0, provisioning: 0, suspended: 0 },
      ...(kind === "platform" ? { resellers: { active: 2, closed: 0, suspended: 0 } } : {}), subscriptions: { active: world.plans.size, blocked: world.customers.filter((entry) => entry.billing_blocked_at).length, grace: 0, pending: 0, renewals_in_7_days: 0 },
      ...(world.old && kind !== "platform" ? { wallet: { balance_minor: 125_000, credit_limit_minor: 0, currency: "INR" } } : {}),
    };
  };
  const users = (query) => (world.on && (query.customer || query.reseller) ? (world.admins.get(query.customer ?? query.reseller) ?? []).map(([email, status]) => person(query.customer ?? query.reseller, email, status)) : null);
  return { world, routes, fresh, me, summary, users, tell, key, IDS };
}
