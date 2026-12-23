#!/usr/bin/env bash
# Starts throwaway PostgreSQL and Redis containers for the integration tests and
# prints their settings. `stop` removes them. Needs no other service.
#   eval "$(scripts/test-db.sh)"
set -euo pipefail
cd "$(dirname "$0")/.."

docker rm -f resellermail-test-pg resellermail-test-redis >/dev/null 2>&1 || true
[[ "${1:-}" == "stop" ]] && exit

docker run -d --name resellermail-test-pg --tmpfs /var/lib/postgresql \
  -p "127.0.0.1:${TEST_PG_PORT:-15432}:5432" \
  -e POSTGRES_PASSWORD=test -e PLATFORM_OWNER_PASSWORD=test \
  -e PLATFORM_APP_PASSWORD=test -e STALWART_DB_PASSWORD=test \
  -v "$PWD/infrastructure/postgres/init.sh:/docker-entrypoint-initdb.d/init.sh:ro" \
  docker.io/library/postgres:18 -c fsync=off -c max_connections=400 >/dev/null
docker run -d --name resellermail-test-redis \
  -p "127.0.0.1:${TEST_REDIS_PORT:-16379}:6379" docker.io/library/redis:8 >/dev/null

# Over TCP: the temporary server of the init phase listens on a socket only.
for _ in $(seq 60); do
  docker exec resellermail-test-pg pg_isready -qh 127.0.0.1 -U postgres && break
  sleep 0.5
done
docker exec resellermail-test-pg pg_isready -qh 127.0.0.1 -U postgres

base="127.0.0.1:${TEST_PG_PORT:-15432}/resellermail_platform"
cat <<EOF
export DATABASE_URL=postgres://platform_owner:test@$base
export TEST_DATABASE_URL=postgres://platform_app:test@$base
export TEST_ADMIN_DATABASE_URL=postgres://postgres:test@127.0.0.1:${TEST_PG_PORT:-15432}/postgres
export TEST_REDIS_URL=redis://127.0.0.1:${TEST_REDIS_PORT:-16379}/0
EOF
