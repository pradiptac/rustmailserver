import assert from "node:assert/strict";
import { test } from "node:test";
import { ChangingAddress } from "../src/lib/changing-address.ts";

test("a second filter does not lose one that is still on its way", () => {
  const address = new ChangingAddress();
  assert.equal(address.change("/backups", "", "server", "node01"), "server=node01");
  assert.equal(address.change("/backups", "", "result", "failed"), "server=node01&result=failed");
  // The first one arrives, the second one not yet.
  address.arrived("/backups", "server=node01");
  assert.equal(address.change("/backups", "?server=node01", "kind", "full"), "server=node01&result=failed&kind=full");
  assert.equal(address.change("/backups", "?server=node01", "server", ""), "result=failed&kind=full");
});

test("what has arrived, belongs to another page or never came counts no more", () => {
  const address = new ChangingAddress();
  address.change("/backups", "", "server", "node01", 0);
  address.arrived("/backups", "server=node01");
  // Back to the page before.
  assert.equal(address.change("/backups", "", "kind", "full", 1), "kind=full");
  assert.equal(address.change("/alarms", "", "severity", "urgent", 2), "severity=urgent");
  assert.equal(address.change("/alarms", "?open=1", "severity", "important", 10_000), "open=1&severity=important");
});
