import assert from "node:assert/strict";
import { test } from "node:test";
import type { MailImport } from "../src/lib/api-types.ts";
import { mailFound, nextOf, passwordEnds, problemOf, problemOfBox, PROBLEMS, progressOf, rowErrors, tableFor } from "../src/features/imports/words.ts";

const item = (changes: Partial<MailImport> = {}, counts: Partial<MailImport["counts"]> = {}): MailImport => ({
  id: "i", customer: "c", customer_name: "Acme", domain: "d", domain_name: "acme.example", provider: "google", protocol: "imap",
  host: "imap.gmail.com", port: 993, recent_mail: "after_switch", include_junk: false, include_trash: false, pop3_read: true,
  state: "running", created_at: "2026-12-26T10:00:00Z", started_at: "2026-12-26T10:05:00Z", switched_at: null, ends_at: null, ended_at: null,
  platform_stopped: false,
  ...changes,
  counts: {
    mailboxes: 3, checking: 0, ready: 0, running: 3, ended: 0, stopped: 0, problems: 0, found_messages: 100, found_bytes: 1000,
    copied_messages: 40, copied_bytes: 400, known_messages: 0, held_messages: 0, failed_messages: 0, ...counts,
  },
});

test("every state of an import says what comes next", () => {
  assert.match(nextOf(item({ state: "checking" }, { checking: 2 })).title, /signing in/);
  assert.match(nextOf(item({ state: "checking" }, { ready: 3 })).title, /You can start/);
  assert.match(nextOf(item({ state: "checking" }, { ready: 1, checking: 2, problems: 2 })).title, /1 of 3/);
  assert.equal(nextOf(item({ state: "checking" }, { checking: 3, problems: 3 })).tone, "warning");
  // Refused ones count as `checking` too, and must not hide the start.
  assert.match(nextOf(item({ state: "checking" }, { checking: 2, ready: 1, problems: 1 })).title, /signing in/);
  assert.match(nextOf(item({ state: "ended" })).title, /ended/);
  assert.match(nextOf(item({ state: "stopped" })).title, /stopped/);
});

test("the MX record is asked for only when the old mail is here, and not again once it is changed", () => {
  assert.match(nextOf(item()).text, /Do not change the MX record yet/);
  const now = nextOf(item({ state: "waiting_for_mx" }));
  assert.equal(now.action, "domain");
  assert.match(now.title, /change the MX record/);
  for (const state of ["running", "waiting_for_mx"] as const) {
    const after = nextOf(item({ state, switched_at: "2026-12-27T10:00:00Z", ends_at: "2027-01-10T10:00:00Z" }));
    assert.equal(after.action, undefined, state);
    assert.match(after.text, /10 Jan 2027/, state);
  }
});

test("until the end, everybody is told to keep the old accounts", () => {
  for (const changes of [{}, { state: "waiting_for_mx" }, { state: "finishing" }, { switched_at: "2026-12-27T10:00:00Z" }] as Partial<MailImport>[]) {
    assert.match(nextOf(item(changes)).text, /[Dd]o not close the old accounts/, JSON.stringify(changes));
  }
});

test("the progress never goes beyond the end, and an empty mailbox is done", () => {
  const of = { found_messages: 10, copied_messages: 9, known_messages: 4, held_messages: 0, failed_messages: 0 };
  assert.deepEqual(progressOf(of), { here: 10, total: 10, share: 1 });
  assert.equal(progressOf({ ...of, found_messages: null }), null);
  assert.equal(progressOf({ ...of, found_messages: 0 })?.share, 1);
  assert.equal(mailFound(1, 1024), "1 message, 1 KB");
});

test("every problem has a sentence that ends, and an unknown one helps as well", () => {
  for (const [word, { what, help }] of Object.entries({ ...PROBLEMS, new_one: problemOf("new_one") })) {
    assert.match(what, /^[A-Z].*\.$/, word);
    assert.match(help, /^[A-Z].*\.$/, word);
    assert.doesNotMatch(`${what}${help}`, /_|your fault|invalid/i, word);
  }
});

test("the table to fill in can be read by a spreadsheet and has no password in it", () => {
  assert.equal(tableFor(["a@x.example"]), "address,user,password\na@x.example,a@x.example,\n");
  assert.equal(tableFor(["a@x.example"], true), "address,user\na@x.example,a@x.example\n");
  assert.equal(tableFor(['"a,b"@x.example']).split("\n")[1], '"""a,b""@x.example","""a,b""@x.example",');
});

test("errors of rows are found by their number, in order", () => {
  assert.deepEqual(rowErrors({ "10.password": "x", "2.address": "y", domain: "z", "server.host": "z" }), [
    { row: 2, column: "address", text: "y" },
    { row: 10, column: "password", text: "x" },
  ]);
});

test("a password is asked for in its last week, and not after the end", () => {
  const now = Date.parse("2027-03-01T00:00:00Z");
  const box = { password_until: "2027-03-07T00:00:00Z", ended_at: null };
  assert.equal(passwordEnds(box, now), box.password_until);
  assert.equal(passwordEnds({ ...box, password_until: "2027-03-09T00:00:00Z" }, now), null);
  assert.equal(passwordEnds({ ...box, password_until: null }, now), null);
  assert.equal(passwordEnds({ ...box, ended_at: "2027-02-01T00:00:00Z" }, now), null);
});

test("after the end nobody is told to wait, and an incomplete import does not look complete", () => {
  assert.equal(problemOfBox({ problem: null, state: "ended" }), null);
  for (const problem of Object.keys(PROBLEMS)) {
    const after = problemOfBox({ problem, state: "ended" });
    assert.match(after?.help ?? "", /Not everything came along/);
    assert.equal(problemOfBox({ problem, state: "running" }), problemOf(problem));
  }
  const counts = { mailboxes: 1, ready: 0, done: 0, problems: 1, found_messages: 5, copied_messages: 4, known_messages: 0, held_messages: 0, failed_messages: 0 };
  assert.match(nextOf({ state: "ended", counts } as never).title, /not everything/);
});
