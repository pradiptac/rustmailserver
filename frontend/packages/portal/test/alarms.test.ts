// The filter of the alarms knows every alarm that can be raised, and no other.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { ALARMS } from "../../../admin-portal/src/app/(app)/alarms/names.ts";

const rules = path.join(import.meta.dirname, "../../../../infrastructure/monitoring/rules");

test("every alarm has a name in the portal", () => {
  const raised = readdirSync(rules)
    .flatMap((file) => [...readFileSync(path.join(rules, file), "utf8").matchAll(/^ *- alert: (\w+)/gm)])
    .flatMap(([, name]) => (name && name !== "Watchdog" ? [name] : []));
  assert.deepEqual(ALARMS.flatMap(([, names]) => Object.keys(names)).sort(), raised.sort());
});
