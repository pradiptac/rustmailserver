#!/usr/bin/env bash
# Writes the description of the API, API.md and the types of the portals anew. Run it
# after every change of a route or of a type that a route uses.
set -euo pipefail
cd "$(dirname "$0")/.."
SQLX_OFFLINE=true cargo run -q -p resellermail-api -- openapi > frontend/packages/portal/openapi.json.new
mv frontend/packages/portal/openapi.json.new frontend/packages/portal/openapi.json
scripts/api-md.py
cd frontend && pnpm -s api-types
