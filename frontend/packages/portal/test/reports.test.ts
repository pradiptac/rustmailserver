import assert from "node:assert/strict";
import { test } from "node:test";
import { gapText, outcome, periodOf } from "../src/features/reports/words.ts";
import { grantFor } from "../src/lib/support.ts";

const message = { state: "delivered", reason: null, direction: "sent", other_server: false, next_try: null } as const;

test("each email ends in one plain sentence", () => {
  const says = (changes: object, text: RegExp) => assert.match(outcome({ ...message, ...changes }).text, text);
  says({ state: "waiting" }, /^On its way\.$/);
  says({ other_server: true }, /^Accepted by the other server\.$/);
  says({}, /^Delivered\.$/);
  says({ direction: "received" }, /^In the mailbox\.$/);
  says({ direction: "received", reason: "folder" }, /another folder/);
  says({ direction: "received", reason: "duplicate" }, /already/);
  says({ state: "junk" }, /junk folder/);
  says({ state: "to_list" }, /list or forwarding address/);
  says({ state: "refused", reason: "no_such_address" }, /^Not delivered: nobody has this address there\.$/);
  says({ state: "expired", reason: "unreachable" }, /^Given up after many tries: .*\.$/);
  says({ state: "delayed", reason: "try_later", next_try: "2026-12-26T10:00:00Z" }, /^Delayed: .*\. Next try .*2026.*\.$/);
  // A word of a newer API must not show "undefined" or claim that all is well.
  says({ state: "refused", reason: "something_new" }, /^Not delivered: the reason is not known\.$/);
  assert.equal(outcome({ ...message, state: "something_new" as "waiting" }).tone, "neutral");
});

test("a gap names its day once, or both days", () => {
  const one = gapText({ from: new Date(2026, 11, 26, 14, 5).toISOString(), to: new Date(2026, 11, 26, 14, 40).toISOString() });
  assert.match(one, /^On 26 Dec 2026 between 2:05\spm and 2:40\spm the log has a gap\.$/i);
  const two = gapText({ from: new Date(2026, 11, 26, 23, 0).toISOString(), to: new Date(2026, 11, 27, 1, 0).toISOString() });
  assert.match(two, /26 Dec 2026.*27 Dec 2026/);
});

test("the last day of a chosen time counts as a whole", () => {
  assert.deepEqual(periodOf("days", "2026-12-24", "2026-12-24"), {
    from: new Date(2026, 11, 24).toISOString(), to: new Date(2026, 11, 25).toISOString(),
  });
  const now = Date.parse("2026-12-26T10:00:00Z");
  assert.deepEqual(periodOf("7", "", "", now), { from: "2026-12-19T10:00:00.000Z", to: "2026-12-26T10:00:00.000Z" });
});

test("support staff search inside the customer that they opened", () => {
  const opened = { id: "g", customer: "c", name: "C", reason: "Ticket 4711", until: Date.now() + 1000 };
  for (const path of ["/mail-log?address=a@b.example", "/mailboxes/1/sign-ins", "/domains/1/unknown-recipients", "/imports"]) {
    assert.equal(grantFor("GET", `/api/v1${path}`, opened), opened, path);
  }
  assert.equal(grantFor("GET", "/api/v1/import-switch", opened), null);
});
