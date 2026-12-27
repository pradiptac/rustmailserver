import assert from "node:assert/strict";
import { test } from "node:test";
import { addable, beyond, byAddress, domainText, matching, sameChoice, severalCustomers, sharedPrice, toggled } from "../src/features/mail/choosing.ts";

const people = Array.from({ length: 30 }, (_, index) => ({ id: String(index), address: `p${index}@example.com`, display_name: index === 7 ? "Asha Sen" : null }));

test("a person is chosen once, taken out again, and never beyond the limit", () => {
  const [first, second, third] = people;
  assert(first && second && third);
  const two = toggled(toggled([], first, 2), second, 2);
  assert.deepEqual(two, [first, second]);
  assert.deepEqual(toggled(two, third, 2), two);
  assert.deepEqual(toggled(two, first, 2), [second]);
});

test("people stand from A to Z, not by when they came", () => {
  const came = ["neha@a.example", "desk10@a.example", "Arun@a.example", "desk9@a.example"].map((address) => ({ address }));
  assert.deepEqual(byAddress(came).map(({ address }) => address), ["Arun@a.example", "desk9@a.example", "desk10@a.example", "neha@a.example"]);
  assert.equal(came[0]?.address, "neha@a.example");
});

test("all that are shown can be added only if the limit allows all of them", () => {
  assert.equal(addable([], people, 20), null);
  assert.equal(addable([], people, 500)?.length, 30);
  assert.deepEqual(addable(people.slice(0, 28), people, 30), people.slice(28));
  assert.equal(addable(people, people, 500), null);
});

test("people are found by address and by name", () => {
  assert.deepEqual(matching(people, " asha ").map(({ id }) => id), ["7"]);
  assert.deepEqual(matching(people, "P12@").map(({ id }) => id), ["12"]);
  assert.equal(matching(people, "").length, 30);
});

test("the order of a choice does not count", () => {
  assert(sameChoice(people, people.toReversed()));
  assert(!sameChoice(people.slice(0, 2), people.slice(1, 3)));
  assert(!sameChoice(people, people.slice(1)));
});

test("the price of shared mailboxes is said in one sentence", () => {
  assert.equal(
    sharedPrice({ shared_mailboxes: 3, shared_mailboxes_included: 5 }),
    "5 are included in your plan, each further one counts as a mailbox. You have 3.",
  );
  assert.match(sharedPrice({ shared_mailboxes_included: 1 }), /^1 is included.*You have 0\.$/);
  assert.match(sharedPrice({ shared_mailboxes_included: 0 }), /none/);
  assert.match(sharedPrice(undefined), /^Each plan/);
  assert.equal(beyond({ shared_mailboxes: 7, shared_mailboxes_included: 5 }), 2);
  assert.equal(beyond({ shared_mailboxes: 2, shared_mailboxes_included: 5 }), 0);
  assert.equal(beyond({}), 0);
});

test("whoever looks after several customers reads whose domain it is, and chooses it", () => {
  const one = { name: "a.example", customer: "1", customer_name: "Anna Ltd", moving: false };
  const other = { name: "b.example", customer: "2", customer_name: "Ben Ltd", moving: true };
  assert.equal(severalCustomers([one, { ...one, name: "c.example" }]), false);
  assert.equal(severalCustomers([one, other]), true);
  assert.equal(domainText(one, true), "a.example (Anna Ltd)");
  assert.equal(domainText(other, true), "b.example (Ben Ltd, being moved)");
  assert.equal(domainText(other, false), "b.example (being moved)");
  assert.equal(domainText(one, false), "a.example");
});
