#!/usr/bin/env bash
# The mail log with 30 days of 10,000 mailboxes, 45 messages a day each, 13.5 million rows: how long
# searches take, and whether 800 reports a second are taken in. In a database of its own, which needs 10 GB for a
# quarter of an hour. Compare with docs/18-load.md.
#   scripts/test-mail-log-load.sh
# TEST_NAME and TEST_PG_PORT as for scripts/test-db.sh. LOAD_CPUS (2) and LOAD_MEMORY (2g)
# limit the database. LOAD_MESSAGES (450000) are those of one day.
set -euo pipefail
cd "$(dirname "$0")/.."
name="${TEST_NAME:-resellermail-test}-log-load" port="${TEST_PG_PORT:-15470}"
free="$(df --output=avail -BG "$(docker info -f '{{.DockerRootDir}}')" | tail -1 | tr -dc 0-9)"
export LOAD_MESSAGES="${LOAD_MESSAGES:-450000}"
needs=$((LOAD_MESSAGES * 30 / 1350000 + 2))
((free >= needs)) || { echo "Only $free GB are free, and this needs $needs." >&2; exit 1; }
stop() { docker rm -fv "$name" >/dev/null 2>&1 || true; }
trap stop EXIT
stop
# With a disk, unlike the other tests. What is written is lost if the machine fails.
docker run -d --name "$name" --cpus "${LOAD_CPUS:-2}" --memory "${LOAD_MEMORY:-2g}" --shm-size 512m \
  -p "127.0.0.1:$port:5432" -e POSTGRES_PASSWORD=test -e PLATFORM_OWNER_PASSWORD=test -e PLATFORM_APP_PASSWORD=test \
  -v "$PWD/infrastructure/postgres/init.sh:/docker-entrypoint-initdb.d/init.sh:ro" \
  docker.io/library/postgres:18 -c shared_buffers=512MB -c max_wal_size=1GB -c wal_level=minimal -c max_wal_senders=0 >/dev/null
until docker exec "$name" pg_isready -qh 127.0.0.1 -U postgres; do sleep 0.5; done
base="127.0.0.1:$port/resellermail_platform"
export SQLX_OFFLINE=true
RM__ENVIRONMENT=development RM__DATABASE__URL="postgres://platform_app:test@$base" RM__REDIS__URL=redis://127.0.0.1:1/0 \
  RM__DATABASE__MIGRATION_URL="postgres://platform_owner:test@$base" cargo run -q -p resellermail-api -- migrate
LOAD_ADMIN_URL="postgres://postgres:test@$base" LOAD_DATABASE_URL="postgres://platform_app:test@$base" \
  cargo test -q -p resellermail-mail-log --test load -- --ignored --nocapture
