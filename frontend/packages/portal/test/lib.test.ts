import assert from "node:assert/strict";
import { test } from "node:test";
import { brandColors } from "../src/lib/brand-colors.ts";
import { ago, bytes, date, money, paise, words } from "../src/lib/format.ts";
import { safeNext } from "../src/lib/next-page.ts";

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
