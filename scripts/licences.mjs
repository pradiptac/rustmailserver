#!/usr/bin/env node
// Licences of the npm packages, and what the page "Licences" of the portals shows.
//   node scripts/licences.mjs           fails if a package has a licence that is not in the
//                                       list, or if the page is not current
//   node scripts/licences.mjs --write   makes the page current
// The Rust crates are checked by cargo-deny, see deny.toml.
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";

const root = path.join(import.meta.dirname, "..");
const texts = path.join(root, "frontend/packages/portal/licences");
const page = path.join(root, "frontend/packages/portal/src/lib/licences.json");

/** They ask for nothing but their own text, which the page shows. */
const ALLOWED = new Set(["0BSD", "Apache-2.0", "BlueOak-1.0.0", "BSD-2-Clause", "BSD-3-Clause", "CC0-1.0", "ISC", "MIT", "Python-2.0"]);
/** Others, each for one package and with a reason. */
const EXCEPTIONS = {
  // A list of browsers, used while building. The licence asks to name the source, as the page does.
  "caniuse-lite": "CC-BY-4.0",
  // For tests only. We do not change it.
  "axe-core": "MPL-2.0",
  // Makes the style sheet while building. We do not change it.
  "lightningcss": "MPL-2.0",
  "lightningcss-linux-x64-gnu": "MPL-2.0",
  "lightningcss-linux-x64-musl": "MPL-2.0",
  // Comes with Next.js for pictures, as a library of its own that anybody can replace. Unchanged,
  // and only on our server.
  "@img/sharp-libvips-linux-x64": "LGPL-3.0-or-later",
  "@img/sharp-libvips-linuxmusl-x64": "LGPL-3.0-or-later",
};

/** Parts whose source we copied into the portals, the font, and the list of countries. No package manager knows them. */
const COPIED = [
  // Not in the portals but in the image. The licence asks for the name with a link, which stands
  // wherever a country is shown as well.
  { file: "db-ip", name: "DB-IP Country Lite", role: "Countries of sign-ins", license: "CC-BY-4.0", homepage: "https://db-ip.com" },
  // A font can be sold with a product, not by itself.
  { file: "geist", name: "Geist", role: "Font", license: "OFL-1.1", homepage: "https://vercel.com/font" },
  // MIT, but its parts cannot be sold by themselves. They are inside a product here.
  { file: "react-bits", name: "React Bits", role: "Background of the sign-in", license: "MIT and Commons Clause", homepage: "https://reactbits.dev" },
  { file: "reui", name: "ReUI", role: "Look of badges, notes and steps", license: "MIT", homepage: "https://reui.io" },
  { file: "shadcn-ui", name: "shadcn/ui", role: "Look of buttons, fields, windows and menus", license: "MIT", homepage: "https://ui.shadcn.com" },
];

/** Needed only for building, but parts of them are in the style sheets. */
const IN_STYLES = ["tailwindcss", "tw-animate-css"];

function packages(...options) {
  const answer = execFileSync("pnpm", ["licenses", "list", "--json", ...options], {
    cwd: path.join(root, "frontend"), encoding: "utf8", maxBuffer: 64 * 1024 * 1024,
  });
  return Object.values(JSON.parse(answer)).flat();
}

/** `(MIT OR CC0-1.0)`: one of them is enough. Everything more complicated needs an exception. */
const accepted = ({ name, license }) =>
  EXCEPTIONS[name] === license || license.replace(/^\((.*)\)$/, "$1").split(" OR ").some((one) => ALLOWED.has(one));

const all = packages();
if (all.length < 100) throw new Error(`Only ${all.length} packages: run pnpm install first`);
const refused = all.filter((one) => !accepted(one));
for (const { name, versions, license } of refused) console.error(`${name} ${versions}: ${license} is not in the list`);
const known = new Set(all.map(({ name }) => name));
const unused = Object.keys(EXCEPTIONS).filter((name) => !known.has(name));
for (const name of unused) console.error(`${name} is not used any more: remove its exception`);

/** What the package says itself. Two versions of one package can say different things. */
function text(folders) {
  const found = folders.flatMap((folder) =>
    readdirSync(folder, { withFileTypes: true })
      .filter((file) => file.isFile() && /^(licen[cs]e|copying|notice)/i.test(file.name))
      .map((file) => readFileSync(path.join(folder, file.name), "utf8").replaceAll("\r\n", "\n").trim()));
  return [...new Set(found)].join("\n\n");
}
const argument = (file, name) => {
  const value = readFileSync(path.join(root, file), "utf8").match(new RegExp(`^ARG ${name}=(\\S+)`, "m"))?.[1];
  if (!value) throw new Error(`${file} has no ${name}`);
  return value;
};
const stalwart = "infrastructure/stalwart/Dockerfile";
const bulwark = argument("infrastructure/webmail/Dockerfile", "BULWARK_VERSION");
const current = `${JSON.stringify({
  mailServer: { version: argument(stalwart, "STALWART_VERSION").replace(/^v/, ""), commit: argument(stalwart, "STALWART_COMMIT") },
  webmail: { version: bulwark },
  // Ours, and part of what people use over the network: with its whole source.
  addon: readFileSync(path.join(root, "infrastructure/webmail/addons/resellermail-warning/index.js"), "utf8").trim(),
  copied: COPIED.map(({ file, ...one }) => ({ ...one, text: readFileSync(path.join(texts, `${file}.txt`), "utf8").trim() })),
  packages: [...packages("--prod"), ...all.filter(({ name }) => IN_STYLES.includes(name))]
    .map(({ name, versions, paths, license, homepage }) => ({ name, versions, license, homepage: homepage ?? "", text: text(paths) }))
    .sort((a, b) => (a.name < b.name ? -1 : 1)),
}, null, 1)}\n`;

// Bulwark links to its source itself, from "About".
const compose = readFileSync(path.join(root, "infrastructure/compose/base.yml"), "utf8");
const linked = compose.includes(`SOURCE_CODE_URL: https://github.com/bulwarkmail/webmail/tree/${bulwark}\n`);
if (!linked) console.error("SOURCE_CODE_URL in base.yml is not the version of the webmail that we ship");

const unnamed = readdirSync(texts).filter((file) => !COPIED.some((one) => file === `${one.file}.txt`));
for (const file of unnamed) console.error(`${file} is a licence that the page does not name`);

if (process.argv.includes("--write")) writeFileSync(page, current);
const old = readFileSync(page, "utf8") !== current;
if (old) console.error("The page is not current: node scripts/licences.mjs --write");
if (refused.length || unused.length || unnamed.length || !linked || old) process.exit(1);
console.log(`${all.length} packages, all with a licence from the list`);
