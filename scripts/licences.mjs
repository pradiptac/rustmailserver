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
  packages: packages("--prod")
    .map(({ name, versions, paths, license, homepage }) => ({ name, versions, license, homepage: homepage ?? "", text: text(paths) }))
    .sort((a, b) => (a.name < b.name ? -1 : 1)),
}, null, 1)}\n`;

// Bulwark links to its source itself, from "About".
const compose = readFileSync(path.join(root, "infrastructure/compose/base.yml"), "utf8");
const linked = compose.includes(`SOURCE_CODE_URL: https://github.com/bulwarkmail/webmail/tree/${bulwark}\n`);
if (!linked) console.error("SOURCE_CODE_URL in base.yml is not the version of the webmail that we ship");

if (process.argv.includes("--write")) writeFileSync(page, current);
const old = readFileSync(page, "utf8") !== current;
if (old) console.error("The page is not current: node scripts/licences.mjs --write");
if (refused.length || unused.length || !linked || old) process.exit(1);
console.log(`${all.length} packages, all with a licence from the list`);
