// Colours come from the theme, because a brand changes them, and every class exists: a class
// with a typing error, of another library or with a colour of its own would simply do nothing.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { __unstable__loadDesignSystem as loadDesignSystem } from "tailwindcss";
import ts from "typescript";

const here = path.join(import.meta.dirname, "..");
const files = ["src", "../../admin-portal/src", "../../reseller-portal/src", "../../customer-portal/src"].flatMap((folder) =>
  readdirSync(path.join(here, folder), { recursive: true, encoding: "utf8" })
    .filter((file) => file.endsWith(".tsx"))
    .map((file) => path.join(here, folder, file)));

/** Texts inside an attribute or a call that say how something looks; not the `"month"` of `interval === "month"`. */
function* texts(node: ts.Node): Generator<string> {
  if (ts.isStringLiteralLike(node) || ts.isTemplateHead(node) || ts.isTemplateMiddle(node) || ts.isTemplateTail(node)) yield node.text;
  if (ts.isBinaryExpression(node) && /^[!=]==$/.test(node.operatorToken.getText())) return;
  // `buttonLook({ variant: "ghost" })` names a look, only `className` in it has classes.
  if (ts.isPropertyAssignment(node) && ts.isCallExpression(node.parent.parent) && node.name.getText() !== "className") return;
  for (const child of node.getChildren()) yield* texts(child);
}
function* looks(node: ts.Node): Generator<string> {
  if (ts.isJsxAttribute(node) && /class(name)?$/i.test(node.name.getText()) && node.initializer) yield* texts(node.initializer);
  else if (ts.isCallExpression(node) && /^(cn|cva)$/.test(node.expression.getText())) {
    for (const child of node.getChildren()) for (const one of node.expression.getText() === "cva" ? all(child) : texts(child)) yield one;
  } else for (const child of node.getChildren()) yield* looks(child);
}
/** The variants of `cva`, without the names of the preset ones. */
function* all(node: ts.Node): Generator<string> {
  if (ts.isPropertyAssignment(node) && node.name.getText() === "defaultVariants") return;
  if (ts.isStringLiteralLike(node)) yield node.text;
  for (const child of node.getChildren()) yield* all(child);
}

test("every class of the portals exists in the theme", async () => {
  const resolve = createRequire(path.join(here, "src/styles.css")).resolve;
  const own = path.join(here, "src/styles.css");
  const place = (id: string) =>
    id === "tailwindcss" ? resolve("tailwindcss/index.css") : path.join(here, "node_modules/tw-animate-css/dist/tw-animate.css");
  const theme = await loadDesignSystem(readFileSync(own, "utf8"), {
    base: path.dirname(own),
    loadStylesheet: async (id: string, base: string) => ({ path: place(id), base, content: readFileSync(place(id), "utf8") }),
  });
  const used = new Map<string, string>();
  for (const file of files) {
    const source = ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    for (const text of looks(source)) for (const name of text.split(/\s+/)) if (name) used.set(name, path.relative(here, file));
  }
  assert(used.size > 300, `only ${used.size} classes found`);
  const names = [...used.keys()].filter((name) => !/^(group|peer)(\/\w+)?$/.test(name));
  const css = theme.candidatesToCss(names);
  const unknown = names.filter((_, at) => css[at] === null).map((name) => `${name} in ${used.get(name)}`);
  assert.deepEqual(unknown, []);
});

test("no page has a colour or a style of its own", () => {
  const wrong = files.flatMap((file) => {
    const text = readFileSync(file, "utf8");
    // The example next to the field of the page "Brand" is a text for people.
    const colors = text.match(/\[(#|rgb|hsl|oklch)[^\]]*\]|(fill|stroke)="(?!none|currentColor)[^"]*"/g) ?? [];
    // Charts are never in a page that the server prepares, where the security policy refuses styles.
    const styles = file.endsWith("components/chart.tsx") ? [] : (text.match(/\sstyle=\{/g) ?? []);
    return [...colors, ...styles].map((one) => `${one.trim()} in ${path.relative(here, file)}`);
  });
  assert.deepEqual(wrong, []);
});

// Sent before the scripts have arrived, a form would otherwise put what was typed into the address.
test("every form is sent by post", () => {
  const wrong = files.filter((file) => /<form(?! method="post")/.test(readFileSync(file, "utf8")));
  assert.deepEqual(wrong.map((file) => path.relative(here, file)), []);
});
