#!/usr/bin/env bash
# Upgrade from 0.8: scripts/split-mail-databases.sh is killed at different moments and
# started again. Afterwards each mail server must have all its rows in a PostgreSQL of
# its own. Only databases, in an environment of their own, which is removed.
#   scripts/test-split.sh
# SPLIT_NAME and SPLIT_SUBNET (two numbers) allow a second one on this machine.
set -euo pipefail
cd "$(dirname "$0")/.."
name="${SPLIT_NAME:-test-split}" folder="target/${SPLIT_NAME:-test-split}"
. scripts/lib.sh
psql_in() { compose exec -T "$1" psql -XAtq -U postgres -v ON_ERROR_STOP=1 "${@:2}"; }
fail() { echo "FAIL  $*" >&2; exit 1; }
rows="SELECT count(*), sum(hashtext(content)) FROM mail"

mkdir -p "$folder"
cp -a scripts infrastructure "$folder/"
unset COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_PROFILES
cd "$folder"
trap 'compose --profile "*" down -v --remove-orphans >/dev/null 2>&1; cd ../..; rm -rf "$folder"' EXIT

# As version 0.8 left it.
old_environment() {
  [[ ! -e .env ]] || compose --profile '*' down -v --remove-orphans >/dev/null 2>&1
  {
    echo COMPOSE_FILE=infrastructure/compose/base.yml:infrastructure/compose/dev.yml
    printf 'COMPOSE_PROJECT_NAME=%s\nDOCKER_SUBNET=%s\nCOMPOSE_PROFILES=node02\n' "$name" "${SPLIT_SUBNET:-10.229}"
    for variable in POSTGRES_PASSWORD PLATFORM_OWNER_PASSWORD PLATFORM_APP_PASSWORD STALWART_DB_PASSWORD \
      STALWART_NODE02_DB_PASSWORD MAIL_POSTGRES_PASSWORD MAIL_POSTGRES2_PASSWORD REDIS_PASSWORD \
      AUTH_SIGNING_KEY AUTH_ENCRYPTION_KEYS EMAILS_ENCRYPTION_KEYS WEBMAIL_SESSION_SECRET; do
      echo "$variable=$(openssl rand -hex 8)"
    done
  } > .env
  compose up -d --wait postgres >/dev/null 2>&1
  for node in node01 node02; do
    psql_in postgres -c "CREATE ROLE stalwart_$node LOGIN" -c "CREATE DATABASE stalwart_mail_$node OWNER stalwart_$node"
    psql_in postgres -d "stalwart_mail_$node" -c "SET ROLE stalwart_$node" \
      -c "CREATE TABLE mail AS SELECT id, repeat(md5(id::text || '$node'), 30) AS content FROM generate_series(1, 100000) id" \
      -c "ALTER TABLE mail ADD PRIMARY KEY (id)"
  done
}
container() { docker ps -q --filter "name=^$name-$1-1\$"; }
copying() { docker exec "$name-mail-postgres-1" psql -XAtq -U postgres -d stalwart_mail_node01 -c 'TABLE mail LIMIT 0' >/dev/null 2>&1; }

# How long the first server has been there, or what it does.
for moment in 0 0.2 0.4 0.7 copying second; do
  old_environment
  before="$(for node in node01 node02; do psql_in postgres -d "stalwart_mail_$node" -c "$rows"; done)"
  setsid scripts/split-mail-databases.sh node01 node02 >first.log 2>&1 &
  split=$!
  case "$moment" in
    copying) until copying; do sleep 0.05; done ;;
    second) until [[ -n "$(container mail-postgres2)" ]]; do sleep 0.05; done ;;
    *) until [[ -n "$(container mail-postgres)" ]]; do sleep 0.02; done; sleep "$moment" ;;
  esac
  kill -9 -- "-$split"
  # As when the machine loses its power.
  containers="$(container mail-postgres; container mail-postgres2)"
  # shellcheck disable=SC2086
  docker kill $containers >/dev/null
  { wait "$split"; } 2>/dev/null || true
  grep -qx MAIL_SPLIT=begun .env || fail "the move was over before it was cut off ($moment)"

  scripts/split-mail-databases.sh node01 node02 >second.log 2>&1 ||
    { tail -5 second.log >&2; fail "cut off at $moment, it does not go on"; }
  # As scripts/dev-up.sh does it next.
  compose up -d --wait mail-postgres mail-postgres2 >/dev/null 2>&1
  after="$(psql_in mail-postgres -d stalwart_mail_node01 -c "$rows"; psql_in mail-postgres2 -d stalwart_mail_node02 -c "$rows")"
  [[ "$after" == "$before" ]] || fail "cut off at $moment: $before became $after"
  for server in mail-postgres mail-postgres2; do
    # As the mail server comes: over the network, with its own role.
    # shellcheck disable=SC2016
    compose exec -T "$server" bash -c 'PGPASSWORD="$MAIL_NODE_PASSWORD" psql -XAtq -h "$(hostname -i)" \
      -U "stalwart_$MAIL_NODE" "stalwart_mail_$MAIL_NODE" -c "UPDATE mail SET id = id WHERE id = 1"' ||
      fail "cut off at $moment: the mail server cannot use $server"
  done
  [[ "$(psql_in postgres -c "SELECT string_agg(datname, ' ' ORDER BY datname) FROM pg_database WHERE datname LIKE 'stalwart%'")" == \
    "stalwart_mail_node01_before_0_9 stalwart_mail_node02_before_0_9" ]] || fail "cut off at $moment: the old databases are still in use"
  ! grep -q MAIL_SPLIT .env || fail "cut off at $moment: the mark stayed"
  echo "ok    cut off at $moment, started again, everything there"
done
