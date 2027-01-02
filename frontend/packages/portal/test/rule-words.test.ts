import assert from "node:assert/strict";
import { test } from "node:test";
import { endingsIn, errorsAt, namesIn } from "../src/features/mail/rule-words.ts";

test("endings of files are found in everything that people type", () => {
  assert.deepEqual(endingsIn(".EXE, *.js;bat\n exe  "), ["exe", "js", "bat"]);
  assert.deepEqual(endingsIn("  "), []);
});

test("empty rows of names are left out, and errors still find their row", () => {
  const { people, places } = namesIn([
    { key: 1, name: " Ann Director ", allowed: "ann@a.example, home@b.example" },
    { key: 2, name: "", allowed: " " },
    { key: 3, name: "Carla", allowed: "" },
  ]);
  assert.deepEqual(people, [
    { name: "Ann Director", allowed: ["ann@a.example", "home@b.example"] },
    { name: "Carla", allowed: [] },
  ]);
  assert.deepEqual(errorsAt({ "names.people.1.allowed": "Enter one.", spam: "No." }, places), { "names.people.2.allowed": "Enter one.", spam: "No." });
});
