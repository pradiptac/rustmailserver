#!/usr/bin/env bash
# Gives the mail servers of the development environment a PostgreSQL of their own.
# Until version 0.8 they shared that of the platform. Does nothing if that is done.
#   scripts/split-mail-databases.sh node01 [node02]
# The old databases stay where they were, under the name <old name>_before_0_9.
set -euo pipefail
cd "$(dirname "$0")/.."
compose() { docker compose --env-file .env -f infrastructure/compose/dev.yml "$@"; }
volumes="$(docker volume ls -q --filter "label=com.docker.compose.project=$(compose config --format json |
  python3 -c 'import json, sys; print(json.load(sys.stdin)["name"])')")"
# A new environment.
grep -q '_postgres$' <<<"$volumes" || exit 0

started=""
psql_in() { compose exec -T "$1" psql -qtA -U postgres -v ON_ERROR_STOP=1 "${@:2}"; }
for node in "$@"; do
  server=mail-postgres mail=stalwart
  [[ "$node" == node01 ]] || server=mail-postgres2 mail=stalwart2
  if [[ -z "$started" ]]; then
    # Asking costs seconds, so not on every start.
    if grep -q "_$server\$" <<<"$volumes" && ! grep -qx "MAIL_SPLIT=begun" .env; then continue; fi
    compose up -d --wait postgres >/dev/null 2>&1
    started=yes
  fi
  database="stalwart_mail_$node"
  [[ "$(psql_in postgres -c "SELECT count(*) FROM pg_database WHERE datname = '$database'")" == 1 ]] || continue
  echo "==> A PostgreSQL of its own for $node"
  grep -qx "MAIL_SPLIT=begun" .env || echo "MAIL_SPLIT=begun" >> .env
  compose rm -sf "$mail" >/dev/null 2>&1
  compose up -d --wait "$server"
  # Begins anew if it was cut off before.
  psql_in "$server" -c "DROP DATABASE IF EXISTS $database WITH (FORCE)" \
    -c "CREATE DATABASE $database OWNER stalwart_$node" \
    -c "REVOKE ALL ON DATABASE $database FROM PUBLIC"
  compose exec -T postgres pg_dump -U postgres -Fc "$database" |
    compose exec -T "$server" pg_restore -U postgres --exit-on-error -d "$database"
  count="SELECT sum((xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM %I.%I',
    schemaname, tablename), false, true, '')))[1]::text::bigint) FROM pg_tables
    WHERE schemaname NOT IN ('pg_catalog', 'information_schema')"
  before="$(psql_in postgres -d "$database" -c "$count")" after="$(psql_in "$server" -d "$database" -c "$count")"
  [[ -n "$before" && "$before" == "$after" ]] || { echo "$node: $before rows before, $after after" >&2; exit 1; }
  # Not deleted, and nobody can write to it by mistake.
  psql_in postgres -c "ALTER DATABASE $database RENAME TO ${database}_before_0_9"
  echo "    $after rows copied"
done
sed -i '/^MAIL_SPLIT=/d' .env
