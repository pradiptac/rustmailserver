import assert from "node:assert/strict";
import { test } from "node:test";
import { folderOf } from "../src/features/mail/choosing.ts";
import { away, endOfDay, firstMoment, inputDay } from "../src/features/mail/days.ts";
import { allShown } from "../src/lib/choose.ts";

const rows = (...ids: string[]) => ids.map((id) => ({ id }));
const chosen = (...ids: string[]) => new Map(rows(...ids).map((row) => [row.id, row]));
const ids = (all: { id: string }[]) => all.map(({ id }) => id).join("");

test("all rows that are shown are chosen, and no more than the API takes", () => {
  assert.equal(ids(allShown(chosen(), rows("a", "b"), 100)), "ab");
  // What was chosen in another search stays.
  assert.equal(ids(allShown(chosen("x", "a"), rows("a", "b"), 100)), "xab");
  assert.equal(ids(allShown(chosen("x", "a", "b"), rows("a", "b"), 100)), "x");
  assert.equal(ids(allShown(chosen("x"), rows("a", "b", "c"), 3)), "xab");
  assert.equal(ids(allShown(chosen("x", "y", "z"), rows("a"), 3)), "xyz");
});

test("the last day of an automatic reply counts as a whole, also when the clocks change", () => {
  const zone = process.env.TZ;
  try {
    for (const [place, first, end] of [
      ["Asia/Kolkata", "2026-10-24T18:30:00.000Z", "2026-10-25T18:30:00.000Z"],
      // This day has 25 hours in Berlin.
      ["Europe/Berlin", "2026-10-24T22:00:00.000Z", "2026-10-25T23:00:00.000Z"],
    ] as const) {
      process.env.TZ = place;
      assert.equal(firstMoment("2026-10-25"), first);
      assert.equal(endOfDay("2026-10-25"), end);
      assert.equal(inputDay(first), "2026-10-25");
      assert.equal(inputDay(end, true), "2026-10-25");
    }
  } finally {
    if (zone === undefined) delete process.env.TZ;
    else process.env.TZ = zone;
  }
  assert.equal(firstMoment(""), null);
  assert.equal(inputDay(null), undefined);
});

test("a list says from when or until when somebody is away", () => {
  const day = (typed: string) => new Date(firstMoment(typed) ?? "").getTime();
  const now = day("2026-12-28");
  assert.equal(away({ starts_at: null, ends_at: null }, now), "Away");
  // The reply ends with the last day, not with the day after it.
  assert.equal(away({ ends_at: endOfDay("2027-01-05") }, now), "Away until 5 Jan");
  assert.equal(away({ starts_at: firstMoment("2027-01-04"), ends_at: endOfDay("2027-01-09") }, now), "Away from 4 Jan");
  assert.equal(away({ starts_at: firstMoment("2027-01-04"), ends_at: endOfDay("2027-01-09") }, day("2027-01-04")), "Away until 9 Jan");
});

test("the folder with copied mail is named as the API names it", () => {
  const address = "kiran@example.com";
  assert.equal(folderOf({ address, display_name: "Kiran Bose" }), "Kiran Bose");
  assert.equal(folderOf({ address, display_name: null }), address);
  assert.equal(folderOf({ address, display_name: " Sales / Kiran\\\t\"K\" " }), "Sales Kiran K");
  assert.equal(folderOf({ address, display_name: "../.." }), address);
  assert.equal(folderOf({ address, display_name: "***" }), address);
});
