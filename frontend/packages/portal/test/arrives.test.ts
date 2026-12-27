import assert from "node:assert/strict";
import { test } from "node:test";
import { mxHasToWait, nobodyWrote, wayOfMail } from "../src/features/mail/arrives.ts";

const at = "2026-12-26T10:00:00Z";
const mx = { purpose: "mx", state: "incorrect", checked_at: at, failing_since: null } as const;
const domain = { mail_arrives: "elsewhere", copying_import: null, records: [mx] } as const;
const says = (changes: object) => wayOfMail({ ...domain, ...changes })?.text ?? null;

test("where mail goes is said only as far as DNS has told it", () => {
  assert.match(says({}) ?? "", /^Mail for this domain goes to another provider\..*MX record, which names the server/);
  assert.match(says({ mail_arrives: "split" }) ?? "", /^Some mail arrives here already/);
  for (const mail_arrives of ["elsewhere", "split"]) {
    const failing = says({ mail_arrives, records: [{ ...mx, failing_since: at }] }) ?? "";
    assert.match(failing, /do not know.*At its last answer.*went to another provider/);
    assert.match(says({ mail_arrives, records: [{ ...mx, checked_at: null, failing_since: at }] }) ?? "", /^We do not know yet/);
    // A new domain may never have had an old provider.
    assert.doesNotMatch(says({ mail_arrives }) ?? "", /old provider/);
  }
  assert.equal(says({ mail_arrives: "here" }), null);
  assert.equal(says({ mail_arrives: null }), null);
});

test("while old mail is copied, nobody is asked to change the MX record", () => {
  assert.equal(mxHasToWait(domain), false);
  const copying = { ...domain, copying_import: "1" };
  assert.equal(mxHasToWait(copying), true);
  assert.match(says(copying) ?? "", /Do not change it yet/);
  assert.equal(mxHasToWait({ ...copying, records: [{ ...mx, state: "verified" }] }), false);
});

test("nobody is said to have written nothing while we cannot see it", () => {
  assert.equal(nobodyWrote("here"), "Nobody wrote to an unknown address.");
  assert.match(nobodyWrote("elsewhere"), /another provider.*do not see/);
  assert.match(nobodyWrote("split"), /another provider.*do not see/);
});
