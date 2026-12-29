// Everything can be read with every brand that the API accepts. The colours are those of styles.css.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { brandColors, companion, contrast, toLab, toRgb } from "../src/lib/brand-colors.ts";

type Lab = readonly [number, number, number];
const css = readFileSync(path.join(import.meta.dirname, "../src/styles.css"), "utf8");
const start = css.indexOf("@media (prefers-color-scheme: dark)");
const themes = { light: css.slice(css.indexOf(":root {"), start), dark: css.slice(start, css.indexOf("[data-brand=")) };
const HEX = (text: string) => [1, 3, 5].map((at) => parseInt(text.slice(at, at + 2), 16)) as unknown as Lab;

/** A colour of the theme in OKLab: `oklch(…)`, black, white, or the brand mixed with one of them. */
function read(text: string, brand: Lab, value: (name: string) => string): Lab {
  const other = /^var\(--(.*)\)$/.exec(text)?.[1];
  if (other) return other === "brand" ? brand : read(value(other), brand, value);
  const mix = /^color-mix\(in oklab, var\(--brand\) (\d+)%, (.*)\)$/.exec(text);
  if (mix) {
    const [part, other] = [Number(mix[1]) / 100, read(mix[2]!, brand, value)];
    return [0, 1, 2].map((at) => brand[at]! * part + other[at]! * (1 - part)) as unknown as Lab;
  }
  if (text === "black") return [0, 0, 0];
  if (text === "white") return [1, 0, 0];
  const [, l, c, h] = /^oklch\(([\d.]+)% ([\d.]+) ([\d.]+)\)$/.exec(text) ?? assert.fail(text);
  const hue = (Number(h) * Math.PI) / 180;
  return [Number(l) / 100, Number(c) * Math.cos(hue), Number(c) * Math.sin(hue)];
}
const PAIRS = [
  ["brand-text", "background", 4.5], ["brand-text", "card", 4.5], ["brand-text", "popover", 4.5],
  ["brand-text", "accent", 4.5], ["brand-text", "sidebar", 4.5], ["brand-text", "sidebar-accent", 4.5],
  ["accent-foreground", "accent", 4.5], ["foreground", "accent", 4.5], ["muted-foreground", "accent", 4.5],
  ["brand", "background", 3], ["brand", "card", 3], ["brand", "popover", 3], ["brand", "muted", 3],
  ["tile", "card", 3], ["chart-2", "card", 3],
] as const;
/** Without the colour of a brand, so once for all of them. */
const FIXED = [
  ["muted-foreground", "muted", 4.5], ["muted-foreground", "background", 4.5], ["muted-foreground", "card", 4.5],
  ["foreground", "muted", 4.5], ["sidebar-foreground", "sidebar", 4.5],
  ["secondary-foreground", "secondary", 4.5], ["destructive-ink", "destructive", 4.5],
  // On the rows of a table too, which are muted in the dark version.
  ...["destructive", "destructive-foreground", "success-foreground", "warning-foreground", "info-foreground"].flatMap((name) => [
    [name, "card", 4.5] as const, [name, "background", 4.5] as const, [name, "muted", 4.5] as const,
  ]),
  ["input", "card", 3], ["input", "background", 3],
  ["green", "card", 3], ["blue", "card", 3], ["chart-3", "card", 3], ["chart-4", "card", 3], ["chart-5", "card", 3],
] as const;

for (const scheme of ["light", "dark"] as const) {
  const value = (name: string) => new RegExp(`--${name}: (.*);`).exec(themes[scheme])?.[1] ?? assert.fail(name);

  test(`our own colours can be read, ${scheme}`, () => {
    const brand = read(value("brand"), [0, 0, 0], value);
    const shown = (name: string) => toRgb(read(value(name), brand, value));
    const wrong = [...PAIRS, ...FIXED, ["brand-ink", "brand", 4.5] as const].flatMap(([front, back, least]) => {
      const found = contrast(shown(front), shown(back));
      return found < least ? [`${front} on ${back}: ${found.toFixed(2)}`] : [];
    });
    assert.deepEqual(wrong, []);
  });

  test(`every brand can be read, ${scheme}`, () => {
    // What server/branded.tsx says next to the brand itself.
    const branded = (brand: string) => (name: string) =>
      name === "brand-text" ? "var(--any-brand-text)" : name === "tile" ? "var(--brand)" : name === "chart-2" ? `var(--${companion(brand)})` : value(name);
    const wrong = new Map<string, string>();
    let brands = 0;
    for (let r = 0; r <= 255; r += 17) for (let g = 0; g <= 255; g += 17) for (let b = 0; b <= 255; b += 17) {
      const colors = brandColors(`#${[r, g, b].map((one) => one.toString(16).padStart(2, "0")).join("")}`);
      if (!colors) continue;
      brands++;
      const { color } = colors[scheme];
      const brand = toLab(HEX(color));
      const of = branded(color);
      const shown = (name: string) => (name === "brand" ? HEX(color) : toRgb(read(of(name), brand, of)));
      for (const [front, back, least] of PAIRS) {
        const found = contrast(shown(front), shown(back));
        const key = `${front} on ${back}`;
        if (found < least && !(found >= Number(wrong.get(key)?.split(" ")[0] ?? 99))) wrong.set(key, `${found.toFixed(2)} with ${colors.color}`);
      }
    }
    assert(brands > 3000, `${brands}`);
    assert.deepEqual([...wrong], []);
  });
}

test("the second line of a chart has another colour than the brand", () => {
  for (const [brand, other] of [["#1f74bd", "green"], ["#22a98c", "blue"], ["#39ff14", "blue"], ["#7a4bd0", "green"], ["#0a0a0a", "green"], ["#f5f0a0", "blue"], ["#8b0000", "green"]] as const) {
    assert.equal(companion(brand), other, brand);
  }
});

test("a surface is never darker than --muted in the light version, or lighter in the dark one", () => {
  // The API makes a brand visible on that one, and nowhere else is it checked.
  for (const [scheme, sign] of [["light", 1], ["dark", -1]] as const) {
    const of = (name: string) => read(new RegExp(`--${name}: (.*);`).exec(themes[scheme])?.[1] ?? assert.fail(name), [0, 0, 0], () => "")[0];
    for (const name of ["background", "card", "popover", "sidebar", "muted"]) {
      assert(sign * (of(name) - (scheme === "light" ? 0.962 : 0.27)) >= 0, `${name}, ${scheme}`);
    }
  }
});
