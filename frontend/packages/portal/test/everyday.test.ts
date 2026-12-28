import assert from "node:assert/strict";
import { test } from "node:test";
import { endOfDay, firstMoment, inputDay } from "../src/features/mail/days.ts";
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
