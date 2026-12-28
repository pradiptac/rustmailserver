#!/usr/bin/env bash
# Tests of copying between two mail servers, of adding old mail and of automatic replies, with containers of their own that
# are removed at the end.
#   scripts/test-move-engine.sh [TEST...]   all tests, or those with these names
#   scripts/test-move-engine.sh up|down     only starts or removes the servers
# MOVE_PREFIX, MOVE_SUBNET and MOVE_PORTS allow a second one on this machine.
# MOVE_CPUS and MOVE_MEMORY limit each server, for measurements and small machines.
set -euo pipefail
cd "$(dirname "$0")/.."
P="${MOVE_PREFIX:-move-engine-}" NET="${MOVE_SUBNET:-10.214.0}" PORTS="${MOVE_PORTS:-260}"
IMAGE=resellermail/stalwart:1.3.2-agpl
STATE="target/$P.env"

down() {
  docker rm -fv "$P"{source,target,postgres,mailpit} >/dev/null 2>&1 || true
  docker volume rm "$P"{source,target}-{etc,data} >/dev/null 2>&1 || true
  docker network rm "${P}net" >/dev/null 2>&1 || true
  rm -f "$STATE"
}

ready() { # port
  for _ in $(seq 90); do
    curl -sf --noproxy '*' -o /dev/null -m 2 "http://127.0.0.1:$1/healthz/live" && return
    sleep 1
  done
  echo "the mail server on port $1 does not start" >&2
  return 1
}

up() {
  docker image inspect "$IMAGE" >/dev/null 2>&1 || scripts/build-images.sh stalwart
  down
  mkdir -p target
  (umask 077 && : >"$STATE")
  local password database
  password="$(openssl rand -hex 24)" database="$(openssl rand -hex 24)"
  docker network create --subnet "$NET.0/24" "${P}net" >/dev/null
  docker run -d --name "${P}postgres" --network "${P}net" --network-alias postgres \
    --memory 2g --shm-size 256m -e POSTGRES_PASSWORD="$database" postgres:18 >/dev/null
  docker run -d --name "${P}mailpit" --network "${P}net" --network-alias outside \
    --memory 200m -p "127.0.0.1:${PORTS}25:8025" axllent/mailpit:v1.35.1 >/dev/null
  until docker exec "${P}postgres" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1; do sleep 1; done
  local number=1 name
  for name in source target; do
    docker exec -i "${P}postgres" psql -q -U postgres <<SQL
CREATE ROLE $name LOGIN PASSWORD '$database';
CREATE DATABASE $name OWNER $name;
SQL
    docker run -d --name "$P$name" --init --hostname "mail.$name.test" --network "${P}net" \
      --ip "$NET.1$number" --memory "${MOVE_MEMORY:-2g}" --cpus "${MOVE_CPUS:-2}" \
      -e STALWART_DB_PASSWORD="$database" -e STALWART_RECOVERY_ADMIN="recovery:$password" \
      -v "$P$name-etc:/etc/stalwart" -v "$P$name-data:/var/lib/stalwart" \
      -p "127.0.0.1:${PORTS}8$number:8080" -p "127.0.0.1:${PORTS}2$number:25" \
      -p "127.0.0.1:${PORTS}9$number:993" "$IMAGE" >/dev/null
    number=$((number + 1))
  done
  export STALWART_RECOVERY_PASSWORD="$password" MOVE_NETWORK="$NET.0/24"
  echo "MOVE_ADMIN_PASSWORD=$password" >>"$STATE"
  number=1
  for name in source target; do
    export STALWART_URL="http://127.0.0.1:${PORTS}8$number"
    ready "${PORTS}8$number"
    python3 scripts/move_engine_servers.py init "$name"
    docker restart "$P$name" >/dev/null
    ready "${PORTS}8$number"
    python3 scripts/move_engine_servers.py setup "$name" "$NET.1$((3 - number))" >>"$STATE"
    docker restart "$P$name" >/dev/null
    ready "${PORTS}8$number"
    {
      echo "MOVE_${name^^}_URL=$STALWART_URL"
      echo "MOVE_${name^^}_SMTP=${PORTS}2$number"
      echo "MOVE_${name^^}_IMAPS=${PORTS}9$number"
      echo "MOVE_${name^^}_CONTAINER=$P$name"
    } >>"$STATE"
    number=$((number + 1))
  done
  echo "MOVE_MAILPIT_URL=http://127.0.0.1:${PORTS}25" >>"$STATE"
}

case "${1:-}" in
  up) up; exit ;;
  down) down; exit ;;
esac
if [[ ! -s "$STATE" ]]; then
  trap down EXIT
  up
fi
set -a
# shellcheck disable=SC1090
. "$STATE"
set +a
# One after another: the tests share the servers and stop them.
cargo test --locked -p resellermail-mail-engine --test moving --test importing --test absence -- \
  --ignored --nocapture --test-threads 1 "$@"
