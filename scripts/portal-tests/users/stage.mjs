// The made-up API with portals of its own in front of it, and how every screen is looked at.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import path from "node:path";

const root = path.join(import.meta.dirname, "../../..");

/** Starts them on `port`, the two after it and the ninth. They end with the test. Call it before common.mjs is loaded. */
export async function pretend(port, portals, lies) {
  const { ACCOUNTS, mockApi } = await import("./mock.mjs");
  const ends = [];
  process.on("exit", () => ends.splice(0).forEach((one) => one()));
  const api = await mockApi(port + 9, portals, lies);
  const place = mkdtempSync(path.join(tmpdir(), "users-"));
  writeFileSync(path.join(place, "accounts.json"), JSON.stringify(ACCOUNTS));
  Object.assign(process.env, { API: `http://127.0.0.1:${port + 9}`, MAILPIT: `http://127.0.0.1:${port + 9}`, DEMO_ACCOUNTS: path.join(place, "accounts.json"), TMPDIR: place });
  ends.push(() => api.close(), () => rmSync(place, { recursive: true, force: true }));
  for (const [index, name] of ["customer", "reseller", "admin"].entries()) {
    const here = path.join(root, `frontend/${name}-portal`);
    const next = createRequire(path.join(here, "package.json")).resolve("next/dist/bin/next");
    const portal = spawn(process.execPath, [next, "start", "-p", String(port + index), "-H", "127.0.0.1"], { cwd: here, env: { ...process.env, API_BASE_URL: process.env.API }, stdio: "ignore" });
    ends.push(() => portal.kill());
  }
  for (const address of [0, 1, 2].map((index) => `http://127.0.0.1:${port + index}/healthz`)) {
    for (let i = 0; !(await fetch(address).then(({ ok }) => ok, () => false)); i++) {
      if (i > 100) throw new Error(`${address} does not start. Was "pnpm build" run?`);
      await new Promise((resolve) => setTimeout(resolve, 200));
    }
  }
  return api;
}

const TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22a", "wcag22aa"];
/** `look(name, page)`: pictures into `folder` at these widths in both themes, and axe with `check`. */
export function looks({ folder, check, WINDOW, widths = [1440, 768, 390] }) {
  const axe = check && readFileSync(createRequire(path.join(root, "frontend/package.json")).resolve("axe-core/axe.min.js"), "utf8");
  const found = new Map();
  let checks = 0;
  async function look(name, on) {
    if (!folder && !axe) return;
    const before = on.viewportSize();
    for (const [scheme, width] of widths.flatMap((size) => [["light", size], ["dark", size]])) {
      await on.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
      await on.setViewportSize({ width, height: 900 });
      // Colours fade to the new theme, on a busy machine a little later.
      await on.waitForTimeout(350);
      await on.waitForFunction(() => document.getAnimations().every((one) => !(one instanceof CSSTransition) || one.playState !== "running"));
      const over = await on.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      assert.equal(over, 0, `${name} scrolls sideways at ${width} px`);
      if (axe) {
        if (!(await on.evaluate(() => "axe" in window))) await on.evaluate(axe);
        const inside = (await on.locator(WINDOW).count()) ? { include: [[WINDOW]] } : null;
        const { violations } = await on.evaluate(([context, tags]) =>
          window.axe.run(context ?? document, { runOnly: { type: "tag", values: tags }, rules: { "target-size": { enabled: true } }, resultTypes: ["violations"] }), [inside, TAGS]);
        checks += 1;
        for (const { id, help, nodes } of violations) for (const { html, failureSummary } of nodes) {
          found.set(`${id} ${html.slice(0, 160)}`, `${name} (${scheme}, ${width}): ${help}\n  ${html.slice(0, 300)}\n  ${failureSummary}`);
        }
      }
      if (folder) {
        mkdirSync(folder, { recursive: true });
        // The menu stays at the top of the window, so in a picture of the whole page it has to be there.
        if (!(await on.locator(WINDOW).count())) await on.evaluate(() => window.scrollTo(0, 0));
        await on.screenshot({ path: path.join(folder, `${name}-${width}-${scheme}.png`), fullPage: !(await on.locator(WINDOW).count()) });
      }
    }
    await on.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
    await on.setViewportSize(before);
  }
  return { axe, found, look, checks: () => checks };
}
