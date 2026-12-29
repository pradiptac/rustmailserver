import assert from "node:assert/strict";
import { test } from "node:test";
import { confirmed, currentQuestion, leavePlace, takePlace, type Confirm } from "../src/lib/confirm.ts";
import { ApiFailure } from "../src/lib/failure.ts";

const needed = (fields: Record<string, string> = { password: "Enter your own password." }) =>
  new ApiFailure(403, "CONFIRMATION_NEEDED", "Confirm it is you.", fields);
const soon = () => new Promise((resolve) => setTimeout(resolve, 5));
const failure = (code: string) => (error: unknown) => error instanceof ApiFailure && error.code === code;

/** An API that knows the password "right" and remembers it. */
function api() {
  const sent: (Confirm | undefined)[] = [];
  let known = false;
  const send = (confirm?: Confirm) => {
    sent.push(confirm);
    if (confirm?.password === "right") known = true;
    else if (confirm) return Promise.reject(needed({ password: "This is not your password." }));
    return known ? Promise.resolve("done") : Promise.reject(needed());
  };
  return { sent, send };
}

test("asks only when the API wants it, and sends the same once more", async () => {
  takePlace("window");
  const { sent, send } = api();
  const answer = confirmed(send);
  await soon();
  const question = currentQuestion("window");
  assert.deepEqual(question?.fields, { password: "Enter your own password." });
  await question?.answer({ password: "right" });
  assert.equal(await answer, "done");
  assert.equal(currentQuestion("window"), null, "the window goes");
  assert.deepEqual(sent, [undefined, { password: "right" }]);
  assert.equal(await confirmed(send), "done");
  assert.equal(sent.length, 3, "remembered: nobody is asked again");
  leavePlace("window");
});

test("a wrong password stays in the window, everything else goes back to where it was sent", async () => {
  takePlace("window");
  const { send } = api();
  const answer = confirmed(send);
  await soon();
  await assert.rejects(async () => currentQuestion("window")?.answer({ password: "wrong" }), failure("CONFIRMATION_NEEDED"));
  assert(currentQuestion("window"), "the window is still there");
  await currentQuestion("window")?.answer({ password: "right" });
  assert.equal(await answer, "done");

  let refusal = needed();
  const other = confirmed(() => Promise.reject(refusal));
  await soon();
  refusal = new ApiFailure(429, "RATE_LIMITED", "Too many attempts.");
  await assert.rejects(async () => currentQuestion("window")?.answer({ password: "x" }), failure("RATE_LIMITED"));
  assert(currentQuestion("window"), "too many tries are said in the window");
  refusal = new ApiFailure(409, "CONFLICT", "Not now.");
  const refused = assert.rejects(other, failure("CONFLICT"));
  await currentQuestion("window")?.answer({ password: "x" });
  assert.equal(currentQuestion("window"), null);
  await refused;
  leavePlace("window");
});

test("leaving the window changes nothing", async () => {
  takePlace("window");
  const { sent, send } = api();
  const answer = confirmed(send);
  await soon();
  currentQuestion("window")?.cancel();
  await assert.rejects(answer, failure("CANCELLED"));
  assert.deepEqual(sent, [undefined]);

  // The page goes away, for example because the session has ended.
  const second = confirmed(send);
  await soon();
  leavePlace("window");
  await assert.rejects(second, failure("CANCELLED"));
  // Nobody could answer.
  await assert.rejects(confirmed(send), failure("CONFIRMATION_NEEDED"));
});

test("the newest window asks, and one question waits for the other", async () => {
  takePlace("page");
  takePlace("form");
  const { sent, send } = api();
  const both = [confirmed(send), confirmed(send)];
  await soon();
  assert.equal(currentQuestion("page"), null);
  // The window with the question is a place as well, and must not ask in itself.
  takePlace("question");
  assert.equal(currentQuestion("question"), null);
  await currentQuestion("form")?.answer({ password: "right" });
  leavePlace("question");
  assert.deepEqual(await Promise.all(both), ["done", "done"]);
  assert.equal(sent.filter(Boolean).length, 1, "one answer is enough for both");
  leavePlace("form");
  leavePlace("page");
});
