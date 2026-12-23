#!/usr/bin/env bash
# Runs the tests that need PostgreSQL and Redis, against throwaway containers.
#   scripts/test-integration.sh [test name filter]
set -euo pipefail
cd "$(dirname "$0")/.."

eval "$(scripts/test-db.sh)"
[[ "${KEEP:-}" ]] || trap 'scripts/test-db.sh stop' EXIT

# Uses the committed query metadata, because a compiler connection would keep
# the tests from copying the database.
export SQLX_OFFLINE=true
RM__ENVIRONMENT=development RM__DATABASE__URL=$TEST_DATABASE_URL RM__DATABASE__MIGRATION_URL=$DATABASE_URL \
  RM__REDIS__URL=$TEST_REDIS_URL cargo run -q -p resellermail-api -- migrate
cargo test -p resellermail-api --test integration -- --ignored "$@"
