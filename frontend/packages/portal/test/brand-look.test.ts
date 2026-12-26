// Everything can be read with every brand that the API accepts. The colours are those of styles.css.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { brandColors, contrast, toLab, toRgb } from "../src/lib/brand-colors.ts";

type Lab = readonly [number, number, number];
const css = readFileSync(path.join(import.meta.dirname, "../src/styles.css"), "utf8");
const start = css.indexOf("@media (prefers-color-scheme: dark)");
const themes = { light: css.slice(css.indexOf(":root {"), start), dark: css.slice(start, css.indexOf("[data-brand=")) };
const HEX = (text: string) => [1, 3, 5].map((at) => parseInt(text.slice(at, at + 2), 16)) as unknown as Lab;

/** A colour of the theme in OKLab: `oklch(…)`, black, white, or the brand mixed with one of them. */
function read(text: string, brand: Lab): Lab {
  const mix = /^color-mix\(in oklab, var\(--brand\) (\d+)%, (.*)\)$/.exec(text);
  if (mix) {
    const [part, other] = [Number(mix[1]) / 100, read(mix[2]!, brand)];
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
  ["brand-text", "accent", 4.5], ["brand-text", "sidebar-accent", 4.5],
  ["accent-foreground", "accent", 4.5], ["foreground", "accent", 4.5], ["muted-foreground", "accent", 4.5],
  ["muted-foreground", "muted", 4.5], ["muted-foreground", "background", 4.5],
  ["secondary-foreground", "secondary", 4.5], ["destructive-ink", "destructive", 4.5],
  ["brand", "background", 3], ["brand", "card", 3], ["brand", "popover", 3], ["brand", "muted", 3],
  ["input", "card", 3], ["input", "background", 3],
] as const;

for (const scheme of ["light", "dark"] as const) {
  test(`every brand can be read, ${scheme}`, () => {
    const value = (name: string) => new RegExp(`--${name}: (.*);`).exec(themes[scheme])?.[1] ?? assert.fail(name);
    const wrong = new Map<string, string>();
    let brands = 0;
    for (let r = 0; r <= 255; r += 17) for (let g = 0; g <= 255; g += 17) for (let b = 0; b <= 255; b += 17) {
      const colors = brandColors(`#${[r, g, b].map((one) => one.toString(16).padStart(2, "0")).join("")}`);
      if (!colors) continue;
      brands++;
      const brand = toLab(HEX(colors[scheme].color));
      const shown = (name: string) => (name === "brand" ? HEX(colors[scheme].color) : toRgb(read(value(name), brand)));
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
