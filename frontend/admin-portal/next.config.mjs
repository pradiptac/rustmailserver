import { readFileSync } from "node:fs";
import path from "node:path";
import shared from "@resellermail/portal/next-config";

// Read when the portal is built: the image does not contain the file.
const changes = readFileSync(path.join(import.meta.dirname, "../../CHANGELOG.md"), "utf8");

/** @type {import("next").NextConfig} */
const config = { ...shared, env: { ...shared.env, RESELLERMAIL_CHANGES: changes } };
export default config;
