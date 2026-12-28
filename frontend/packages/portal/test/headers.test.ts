import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import config from "../next-config.mjs";

// Node.js does not find this one without its ending.
registerHooks({ resolve: (name, context, next) => next(name === "next/server" ? "next/server.js" : name, context) });
const { NextRequest } = await import("next/server.js");
const { securityPolicy } = await import("../src/server/security-policy.ts");

afterEach(() => { delete process.env.BEHIND_PROXY; });

const answer = (headers: Record<string, string> = {}) =>
  securityPolicy(new NextRequest("http://portal.test/customers", { headers })).headers;

test("a page is never kept by a browser or a cache", () => {
  assert.equal(answer().get("cache-control"), "private, no-store");
});

test("each page has a policy with a nonce of its own", () => {
  const [one, other] = [answer(), answer()].map((h) => h.get("content-security-policy") ?? "") as [string, string];
  assert.match(one, /script-src 'self' 'nonce-[^']+' 'strict-dynamic'/);
  assert.match(one, /object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'/);
  assert.doesNotMatch(one, /unsafe/);
  assert.notEqual(one, other);
});

test("browsers are told to stay on HTTPS only by a proxy that has it", () => {
  const https = { "x-forwarded-proto": "https" };
  assert.equal(answer(https).get("strict-transport-security"), null);
  process.env.BEHIND_PROXY = "true";
  assert.equal(answer().get("strict-transport-security"), null);
  assert.equal(answer(https).get("strict-transport-security"), "max-age=31536000");
});

test("every answer refuses what a portal never needs", async () => {
  const headers = (await config.headers?.())?.[0]?.headers ?? [];
  const value = (name: string) => headers.find((h) => h.key === name)?.value ?? "";
  for (const what of ["camera", "microphone", "geolocation", "payment", "usb"]) assert.ok(value("Permissions-Policy").includes(`${what}=()`), what);
  assert.equal(value("X-Frame-Options"), "DENY");
  assert.equal(value("Cross-Origin-Opener-Policy"), "same-origin");
});

test("no other page learns that somebody opened a link of a mailbox", async () => {
  // The last one that fits wins.
  const last = (await config.headers?.())?.at(-1);
  assert.deepEqual(last, { source: "/mailbox/:path*", headers: [{ key: "Referrer-Policy", value: "no-referrer" }] });
});
