#!/usr/bin/env bash
# How much one machine carries. A whole platform of its own, with the limits of production:
# 100 resellers, 5,000 customers, 10,000 domains and 100,000 mailboxes, a month of what they
# did and a year of bills. Then it measures and compares with the targets in docs/09-tests.md.
#   scripts/test-load.sh                 everything: start, fill, measure, remove
#   scripts/test-load.sh start           only start and fill
#   scripts/test-load.sh measure [PART]  api, jobs, suspend, mail (several with spaces)
#   scripts/test-load.sh stop            remove everything
# Full size needs about 6 GB of disk and 8 GB of memory, and nothing else on the machine
# that works. Settings:
#   SMALL=1              a fiftieth of it, without targets of time: does it still run?
#   LOAD_IMAGE_TAG=x     the images to test, `dev` otherwise. LOAD_IMAGE_PLATFORM=name:tag
#                        tests other programs with the same portals
#   LOAD_NAME, LOAD_SUBNET (two numbers), LOAD_PORTS (three digits)  for a second one
#   LIMIT_POSTGRES_MEMORY, LIMIT_STALWART_MEMORY and the others, as in .env
set -euo pipefail
cd "$(dirname "$0")/.."
NAME="${LOAD_NAME:-test-load}" SUBNET="${LOAD_SUBNET:-10.240}" PORTS="${LOAD_PORTS:-290}"
folder="$PWD/target/$NAME"
part=1
[[ -z "${SMALL:-}" ]] || part=0.02

inside() (
  unset COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_PROFILES
  cd "$folder" && "$@"
)
sql() { inside docker compose exec -T postgres psql -XqAt -v ON_ERROR_STOP=1 -U postgres -d resellermail_platform "$@"; }

stop() {
  [[ ! -s "$folder/.env" ]] || inside docker compose --profile '*' down -v --remove-orphans >/dev/null 2>&1 || true
  # What is left of a run whose folder is gone.
  docker ps -aq --filter "label=com.docker.compose.project=$NAME" | xargs -r docker rm -fv >/dev/null
  docker volume ls -q --filter "label=com.docker.compose.project=$NAME" | xargs -r docker volume rm >/dev/null
  docker network ls -q --filter "label=com.docker.compose.project=$NAME" | xargs -r docker network rm >/dev/null
  rm -rf "$folder"
}

# The scripts and settings of this folder, for one that runs already.
renew() {
  cp -a scripts infrastructure "$folder/"
  # Everybody signs in from an address of their own, so this machine names them.
  sed -i "s|RM__HTTP__TRUSTED_PROXIES: 172|RM__HTTP__TRUSTED_PROXIES: $SUBNET.0.0/16,172|" "$folder/infrastructure/compose/dev.yml"
  # The limits for each sender, and for new connections of one address, are not what a
  # machine can do. They are lifted here only.
  python3 - "$folder/scripts/stalwart_bootstrap.py" <<'PYTHON'
import re, sys
text = open(sys.argv[1]).read()
begin, end = text.index("LIMITS = ("), text.index("FORWARDED = (")
limits, count = re.subn(r"\b\d+(,\s*(?:24 \* )?HOUR)", r"1000000\1", text[begin:end])
assert count == 5, count
address = '    ("Sender IP throttle", ["remoteIp"], "true", 1000000, HOUR),\n'
limits = limits.replace("LIMITS = (\n", "LIMITS = (\n" + address)
open(sys.argv[1], "w").write(text[:begin] + limits + text[end:])
PYTHON
}

start() {
  stop
  mkdir -p "$folder"
  renew
  (
    umask 077
    {
      echo "COMPOSE_PROJECT_NAME=$NAME"
      echo "IMAGE_TAG=${LOAD_IMAGE_TAG:-dev}"
      [[ -z "${LOAD_IMAGE_PLATFORM:-}" ]] || echo "IMAGE_PLATFORM=$LOAD_IMAGE_PLATFORM"
      echo "DOCKER_SUBNET=$SUBNET"
      env | grep '^LIMIT_' || true
      i=1
      for name in ADMIN RESELLER CUSTOMER WEBMAIL API MAIL_ADMIN SMTPS IMAPS MAILPIT SUBMISSION; do
        printf 'DEV_%s_PORT=%s%02d\n' "$name" "$PORTS" "$i"
        i=$((i + 1))
      done
    } >"$folder/.env"
  )
  echo "==> A platform of its own"
  inside scripts/dev-up.sh >"$folder/dev-up.log" 2>&1 || { tail -30 "$folder/dev-up.log" >&2; exit 1; }
  # Nobody looks at pages here.
  inside docker compose stop admin-portal reseller-portal customer-portal webmail webmail-gateway proxy 2>/dev/null
  echo "==> Data"
  inside docker compose stop api {provisioning,billing,monitoring,usage,notification}-worker 2>/dev/null
  # Nothing here is worth keeping if the machine fails.
  restart_with fsync=off full_page_writes=off shared_buffers=2GB shared_preload_libraries=pg_stat_statements
  sql -v part="$part" <scripts/load-data.sql
  sql -c "CREATE EXTENSION IF NOT EXISTS pg_stat_statements"
  restart_with shared_preload_libraries=pg_stat_statements
  inside docker compose up -d --wait api {provisioning,billing,monitoring,usage,notification}-worker >/dev/null 2>&1
  inside python3 scripts/test-load.py people
}
# Settings beside those of Compose. Without one, it is as in production.
restart_with() { # name=value...
  local setting
  sql -c "ALTER SYSTEM RESET ALL"
  for setting in "$@"; do sql -c "ALTER SYSTEM SET ${setting%%=*} = '${setting#*=}'"; done
  inside docker compose restart postgres >/dev/null 2>&1
  inside docker compose up -d --wait postgres >/dev/null 2>&1
}

jobs() {
  local address password
  address="$(docker inspect -f "{{(index .NetworkSettings.Networks \"${NAME}_data\").IPAddress}}" "$NAME-postgres-1")"
  password="$(sed -n 's/^PLATFORM_APP_PASSWORD=//p' "$folder/.env")"
  # The workers would do the same at the same time.
  inside docker compose stop {provisioning,billing,monitoring,usage,notification}-worker 2>/dev/null
  local result=0
  LOAD_DATABASE_URL="postgres://platform_app:$password@$address/resellermail_platform" \
    ${LOAD_JOBS_PROGRAM:-cargo test -q --release -p resellermail-api --test load --} --ignored --nocapture || result=$?
  inside docker compose up -d --wait {provisioning,billing,monitoring,usage,notification}-worker >/dev/null 2>&1
  return "$result"
}

measure() { # part...
  local one failed=()
  [[ -s "$folder/.env" ]] || { echo "First: scripts/test-load.sh start" >&2; exit 1; }
  for one in "$@"; do
    case "$one" in
      jobs) jobs || failed+=("$one") ;;
      api | suspend | mail) inside python3 scripts/test-load.py "$one" || failed+=("$one") ;;
      *) echo "unknown part: $one" >&2; exit 2 ;;
    esac
  done
  ((${#failed[@]} == 0)) || { echo "FAILED: ${failed[*]}" >&2; return 1; }
}

case "${1:-all}" in
  start) start ;;
  renew) renew ;;
  measure) shift; if (($#)); then measure "$@"; else measure api jobs suspend mail; fi ;;
  stop) stop ;;
  all) trap stop EXIT; start; measure api jobs suspend mail ;;
  *) sed -n '2,20p' "$0" >&2; exit 2 ;;
esac
