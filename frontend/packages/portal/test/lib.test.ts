import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { actionsFor, actionText } from "../src/features/security/actions.ts";
import { brandColors } from "../src/lib/brand-colors.ts";
import { ago, bytes, country, date, initials, money, network, paise, words } from "../src/lib/format.ts";
import { networkError } from "../src/lib/networks.ts";
import { messagesIn, periodsIn, rangeOf } from "../src/lib/periods.ts";
import { ApiFailure } from "../src/lib/failure.ts";
import { barFor, closedPage, fromBefore, menuFor, type MenuItem } from "../src/lib/portal.ts";
import { planRefusal } from "../src/lib/refusals.ts";
import { safeNext } from "../src/lib/next-page.ts";
import { grantFor, untilOf } from "../src/lib/support.ts";

test("money is exact in both directions", () => {
  assert.equal(money(12_345_600), "₹1,23,456.00");
  assert.equal(money(-5), "-₹0.05");
  assert.equal(paise("1.15"), 115);
  assert.equal(paise("₹1,23,456.7"), 12_345_670);
  assert.equal(paise("0.1"), 10);
  for (const wrong of ["", "-1", "1.234", "1e3", "abc", "."]) assert.equal(paise(wrong), null);
  for (let minor = 0; minor < 20_000; minor++) {
    assert.equal(paise(`${Math.floor(minor / 100)}.${String(minor % 100).padStart(2, "0")}`), minor);
  }
});

test("a billing day is the same day in every time zone", () => {
  assert.match(date("2026-04-01"), /^0?1 Apr 2026$/);
});

test("sizes and times are short", () => {
  assert.equal(bytes(5 * 1024 ** 3), "5 GB");
  assert.equal(bytes(1536), "1.5 KB");
  assert.equal(bytes(0), "0 B");
  const now = Date.parse("2026-12-23T12:00:00Z");
  assert.equal(ago("2026-12-23T11:59:30Z", now), "just now");
  assert.equal(ago("2026-12-22T10:00:00Z", now), "yesterday");
  assert.equal(words("past_due"), "Past due");
});

test("the page after the sign-in is always one of this portal", () => {
  assert.equal(safeNext("/customers/1?tab=mail"), "/customers/1?tab=mail");
  for (const evil of [
    "https://example.com", "//example.com", "/\\example.com", "/\t/example.com", "javascript:alert(1)",
    "\\\\example.com", "/sign-in", "/api/v1/me", "", null,
  ]) {
    assert.equal(safeNext(evil), "/", String(evil));
  }
});

test("a brand colour is kept if it can be seen, and moved if not", () => {
  const teal = brandColors("#0f766e");
  assert.equal(teal?.light.color, "#0f766e");
  assert.equal(teal?.light.text, "#ffffff");
  const yellow = brandColors("#facc15");
  assert.equal(yellow?.dark.color, "#facc15");
  assert.equal(yellow?.dark.text, "#0a0a0a");
  assert.notEqual(yellow?.light.color, "#facc15");
  for (const wrong of ["#777777", "teal", "#fff", ""]) assert.equal(brandColors(wrong), null, wrong);
});

test("periods of the usage are complete, also where nothing was recorded", () => {
  // Already the next day in India.
  const now = Date.parse("2026-12-23T19:00:00Z");
  const days = rangeOf("day", {}, now);
  assert.deepEqual(days, { from: "2026-11-25", to: "2026-12-24" });
  assert.equal(periodsIn("day", days).length, 30);
  const months = rangeOf("month", {}, now);
  assert.deepEqual(months, { from: "2026-01-01", to: "2026-12-24" });
  assert.equal(periodsIn("month", months).length, 12);
  assert.deepEqual(rangeOf("month", { to: "2027-03-05" }, now).from, "2026-04-01");
  assert.deepEqual(periodsIn("month", { from: "2026-11-30", to: "2027-01-01" }), ["2026-11-01", "2026-12-01", "2027-01-01"]);
  assert.deepEqual(periodsIn("day", { from: "2026-12-24", to: "2026-12-23" }), []);
  assert.deepEqual(rangeOf("day", { from: "nonsense", to: "2026-02-30" }, now).to.length, 10);
});

test("messages that nobody counted are not zero", () => {
  const now = Date.parse("2026-12-23T12:00:00Z");
  const point = (period: string, messages_sent: number | null) => ({ period, messages_sent });
  assert.deepEqual(messagesIn([point("2026-12-22", null), point("2026-12-23", null)], now), { sum: null, missing: 1 });
  // The platform counts a day an hour after its end. Until then it is late, not lost.
  const late = [point("2026-12-22", null), point("2026-12-23", null)];
  assert.equal(messagesIn(late, Date.parse("2026-12-22T19:00:00Z")).missing, 0);
  assert.equal(messagesIn(late, Date.parse("2026-12-22T22:00:00Z")).missing, 1);
  assert.deepEqual(messagesIn([point("2026-12-21", 0), point("2026-12-22", 4), point("2026-12-23", null)], now), { sum: 4, missing: 0 });
});

test("the grant of support goes only to what is about the opened customer", () => {
  const opened = { id: "g", customer: "c", name: "C", reason: "Ticket 4711", until: Date.now() + 1000 };
  for (const path of ["/customers/c", "/domains?limit=5", "/mailboxes/1/sending", "/search?q=x", "/invoices/1/pdf"]) {
    assert.equal(grantFor("GET", `/api/v1${path}`, opened), opened, path);
    assert.equal(grantFor("GET", `/api/v1${path}`, null), null, path);
  }
  for (const path of ["/me", "/me/brand", "/support/customers?limit=5", "/support-grants", "/summary", "/mail-nodes/1", "/service-alerts?open=true"]) {
    assert.equal(grantFor("GET", `/api/v1${path}`, opened), null, path);
  }
  assert.equal(grantFor("POST", "/api/v1/domains", opened), null);
  assert.equal(grantFor("GET", "/api/status", opened), null);
});

test("the hour of a new grant does not depend on the clock of the computer", () => {
  const grant = { created_at: "2026-12-23T12:00:00Z", expires_at: "2026-12-23T13:00:00Z" };
  const wrong = Date.parse("2026-12-23T15:00:00Z");
  assert.equal(untilOf(grant, true, wrong), wrong + 3_600_000);
  assert.equal(untilOf(grant, false, wrong), Date.parse(grant.expires_at));
});

test("the filter of the audit log offers only what the log can contain", () => {
  const offered = (kind: "platform" | "reseller" | "customer") => actionsFor(kind).flatMap(([, actions]) => actions.map(([action]) => action));
  for (const kind of ["platform", "reseller", "customer"] as const) {
    assert(actionsFor(kind).every(([, actions]) => actions.length > 0), `${kind}: a group without actions`);
    assert(offered(kind).every(actionText));
  }
  assert(offered("platform").includes("mail_queue.viewed"));
  assert(offered("reseller").includes("wallet.adjusted") && !offered("reseller").includes("plan.created"));
  assert(offered("customer").includes("customer.changed") && offered("customer").includes("mailbox.created"));
  for (const action of ["customer.moved_away", "reseller.closed", "price.set", "wallet.adjusted", "brand.changed"]) {
    assert(!offered("customer").includes(action), action);
  }
});

test("the file of the audit log says the same words as the page", () => {
  const source = readFileSync(new URL("../../../../crates/audit/src/lib.rs", import.meta.url), "utf8");
  const actions = [...source.matchAll(/= "([a-z_.]+)",\s+"(?:security|admin)",\s+"([^"]+)";/g)].map(([, action = "", words]) => [action, words]);
  assert(actions.length > 90, `${actions.length} actions found`);
  assert.equal(actions.length, source.match(/^ {4}\w+ =\s+"/gm)?.length);
  assert.deepEqual(actions, actions.map(([action = ""]) => [action, actionText(action)]));
});

test("a look at something and a file of it have different words", () => {
  const words = ["mail_log.searched", "mail_log.unknown_viewed", "mail_log.sign_ins_viewed", "mail_log.sign_ins_exported"].map(actionText);
  assert.equal(new Set(words).size, 4);
  assert(words.every(Boolean));
});

test("people are shown by their initials, in any script", () => {
  for (const [name, letters] of [["Asha Verma", "AV"], ["  priya  k. sharma ", "PS"], ["Administrator", "A"], ["आशा वर्मा", "आव"], ["😀 Bo", "😀B"], ["", ""]] as const) {
    assert.equal(initials(name), letters);
  }
});

test("the bar of phones has the first four pages that a person may see", () => {
  const item = (href: string) => ({ label: href, href }) as MenuItem;
  const portal = { bar: ["/", "/a", "/b", "/c", "/d"] } as unknown as Parameters<typeof barFor>[0];
  const bar = (...menu: Parameters<typeof barFor>[1]) => barFor(portal, menu).map(({ href }) => href);
  assert.deepEqual(bar(item("/d"), item("/c"), item("/b"), item("/a"), item("/")), ["/", "/a", "/b", "/c"], "in the order of the bar");
  // The menu holds only what the person may see; the next ones move up, also out of a section.
  const icon = {} as MenuItem["icon"];
  assert.deepEqual(bar(item("/"), { label: "Mail", icon, items: [item("/b"), item("/d")] }, item("/x")), ["/", "/b", "/d"]);
});

test("another portal that sells takes the pages about money out of the menu", () => {
  const item = (href: string, billing?: MenuItem["billing"], needs?: MenuItem["needs"]) => ({ label: href, href, billing, needs }) as MenuItem;
  const portal = { menu: [item("/"), item("/prices", "here"), item("/invoices", "past"), item("/total", "elsewhere"), item("/plans", "here", ["plans:manage"])], inner: [item("/prices/new", "here")] } as unknown as Parameters<typeof menuFor>[0];
  const me = (billing_elsewhere: boolean) => ({ billing_elsewhere, permissions: [], tenant: { kind: "reseller", id: "x" } }) as unknown as Parameters<typeof menuFor>[1];
  const home = {} as Parameters<typeof menuFor>[2];
  const menu = (elsewhere: boolean) => menuFor(portal, me(elsewhere), home).map((entry) => (entry as MenuItem).href);
  assert.deepEqual(menu(false), ["/", "/prices", "/invoices"]);
  assert.deepEqual(menu(true), ["/", "/total"]);
  const closed = (elsewhere: boolean, page: string) => closedPage(portal, me(elsewhere), home, page);
  assert.equal(closed(true, "/prices")?.moved, true, "says where billing is now");
  assert.equal(closed(true, "/prices/new")?.moved, true);
  assert.equal(closed(true, "/plans")?.moved, true, "nobody is told to ask for a role that does not help");
  assert.equal(closed(false, "/plans")?.moved, false);
  assert.equal(closed(true, "/invoices"), null, "old papers can still be read");
  assert.equal(fromBefore(portal, me(true), home, "/invoices"), true);
  assert.equal(fromBefore(portal, me(false), home, "/invoices"), false);
  assert(closed(false, "/total"), "nobody sees a total while we sell");
});

test("refusals about a plan never speak of a subscription if another portal sells", () => {
  const refused = (code: string, message: string) => new ApiFailure(409, code, message);
  const ours = "The subscription of this customer is not paid. Nothing can be added until it is paid or a new one is ordered.";
  const company = { elsewhere: true, customer: true };
  assert.equal(planRefusal(refused("UNPAID", ours), { elsewhere: false, customer: true }), ours);
  assert.match(planRefusal(refused("UNPAID", ours), company) ?? "", /^Your plan is not paid/);
  assert.match(planRefusal(refused("UNPAID", ours), { elsewhere: true, customer: false }) ?? "", /^The plan is not paid/);
  const exact = "The total of this reseller has not so much left.";
  assert.equal(planRefusal(refused("LIMIT_REACHED", exact), company), exact, "what fits is said as the API says it");
  assert.equal(planRefusal(refused("CONFLICT", ours), company), null);
});

test("one address is written without the size of its network, and countries have names", () => {
  assert.deepEqual(["203.0.113.7/32", "203.0.113.0/24", "2001:db8::1/128", "2001:db8::/48"].map(network), ["203.0.113.7", "203.0.113.0/24", "2001:db8::1", "2001:db8::/48"]);
  assert.deepEqual(["IN", "??"].map(country), ["India", "??"]);
});

test("a wrong network is named where it is typed", () => {
  for (const right of ["203.0.113.7", "203.0.113.0/24", "172.15.0.1", "2001:db8:1::/48", "2001:db8::7", "8.0.0.0/8"]) assert.equal(networkError(right), null, right);
  for (const wrong of ["", "hello", "203.0.113", "203.0.113.256", "203.0.113.07", "203.0.113.0/33", "203.0.113.0/", "1.2.3.4/8/8", "2001:db8:::1", "2001:db8::/129", "[::1]", "a:b"]) {
    assert.match(networkError(wrong) ?? "", /is not an address/, wrong);
  }
  for (const wide of ["0.0.0.0/0", "64.0.0.0/7", "::/0", "2000::/3"]) assert.match(networkError(wide) ?? "", /too large/, wide);
  for (const own of ["192.168.1.5", "10.0.0.0/8", "172.31.0.1", "100.64.0.1", "127.0.0.1"]) assert.match(networkError(own) ?? "", /inside your own network/, own);
});
