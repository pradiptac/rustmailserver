import assert from "node:assert/strict";
import { test } from "node:test";
import { gapText, outcome, periodOf } from "../src/features/reports/words.ts";
import { grantFor } from "../src/lib/support.ts";

const message = { state: "delivered", reason: null, direction: "sent", other_server: false, next_try: null } as const;

test("each email has a word and one plain sentence", () => {
  const says = (changes: object, word: string, text: RegExp) => {
    const found = outcome({ ...message, ...changes });
    assert.equal(found.word, word);
    assert.match(found.text, text);
    assert.match(found.text, /^[A-Z].*\.$/);
  };
  says({ state: "waiting" }, "On its way", /handing it over/);
  // The other server says that it took it, not where it put it.
  says({ other_server: true }, "Accepted", /^Their mail server has it\..*junk mail/);
  says({ direction: "passed_on" }, "Arrived", /passed on.*mailbox of the recipient/);
  says({ direction: "sent" }, "Arrived", /mailbox of the recipient/);
  says({ direction: "received" }, "Arrived", /^It is in the mailbox\.$/);
  says({}, "Arrived", /in the mailbox/);
  says({ direction: "received", reason: "folder" }, "Arrived", /another folder/);
  says({ direction: "received", reason: "duplicate" }, "Arrived", /already/);
  says({ state: "junk" }, "Junk", /junk folder/);
  says({ state: "sorted" }, "Accepted", /rule/);
  says({ state: "to_list" }, "Accepted", /list or forwarding address/);
  says({ state: "refused", reason: "no_such_address" }, "Not delivered", /^Nobody has this address there\.$/);
  says({ state: "expired", reason: "unreachable" }, "Given up", /many tries.*does not answer/);
  says({ state: "delayed", reason: "try_later", next_try: "2026-12-26T10:00:00Z" }, "Delayed", /later\. Next try .*2026/);
  says({ state: "cancelled" }, "Cancelled", /not delivered/);
  says({ state: "cancelled", reason: "sending_stopped" }, "Cancelled", /not allowed to send/);
  // Whoever should have got it reads nothing about the other mailbox.
  assert.doesNotMatch(outcome({ ...message, state: "cancelled", direction: "received" }).text, /mailbox/);
  says({ state: "unknown" }, "Not known", /Ask the recipient/);
  // A word of a newer API must not show "undefined" or claim that all is well.
  says({ state: "refused", reason: "something_new" }, "Not delivered", /^The reason is not known\.$/);
  says({ state: "something_new" }, "Not known", /not known/);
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
