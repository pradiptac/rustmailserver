#!/usr/bin/env bash
# Brings old mail from one running mail server to another one, with the real import worker, which
# is killed again and again, over IMAP and POP3. Afterwards every message is compared: content,
# folder, time and flags. Then the same against servers in memory, killed at every single step.
#   scripts/test-imports.sh [TEST...]   all tests, or those with these names
# All containers are its own and are removed. The parts run side by side.
set -euo pipefail
cd "$(dirname "$0")/.."
export MOVE_PREFIX="${MOVE_PREFIX:-test-imports-}" MOVE_SUBNET="${MOVE_SUBNET:-10.216.0}" MOVE_PORTS="${MOVE_PORTS:-280}"
name="${TEST_NAME:-test-imports-db}"
export TEST_NAME="$name"
work="$(mktemp -d)"
clean() {
  docker ps -aq --filter "name=^${MOVE_PREFIX}worker-" | xargs -r docker rm -f >/dev/null 2>&1 || true
  docker network disconnect -f "${MOVE_PREFIX}net" "$name-pg" >/dev/null 2>&1 || true
  [[ -n "${KEEP:-}" ]] || scripts/test-move-engine.sh down
  scripts/test-db.sh stop
  rm -rf "$work"
}
trap clean EXIT
state="target/$MOVE_PREFIX.env"
[[ -s "$state" ]] || scripts/test-move-engine.sh up
set -a
# shellcheck disable=SC1090
. "$state"
set +a

# The old provider has a certificate for its name. The worker knows who made it.
(
  cd "$work"
  curve=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30)
  openssl req -x509 "${curve[@]}" -subj "/CN=Test imports" -keyout ca.key -out ca.crt 2>/dev/null
  openssl req -x509 "${curve[@]}" -subj "/CN=mail.source.test" -addext "subjectAltName=DNS:mail.source.test" \
    -addext "basicConstraints=critical,CA:FALSE" -CA ca.crt -CAkey ca.key -keyout source.key -out source.crt 2>/dev/null
)
chmod 755 "$work" && chmod 644 "$work/ca.crt"
STALWART_URL="$MOVE_SOURCE_URL" STALWART_RECOVERY_PASSWORD="$MOVE_ADMIN_PASSWORD" \
  python3 scripts/stalwart_bootstrap.py certificate "$work/source.crt" "$work/source.key" >/dev/null
docker restart "$MOVE_SOURCE_CONTAINER" >/dev/null
until curl -sf --noproxy '*' -o /dev/null -m 2 "$MOVE_SOURCE_URL/healthz/live"; do sleep 1; done
# The name by which customers know it.
docker network disconnect "${MOVE_PREFIX}net" "$MOVE_SOURCE_CONTAINER"
docker network connect --ip "$MOVE_SUBNET.11" --alias mail.source.test "${MOVE_PREFIX}net" "$MOVE_SOURCE_CONTAINER"

export SQLX_OFFLINE="${SQLX_OFFLINE:-true}"
cargo build --locked -p resellermail-import-worker -p resellermail-api
cargo test --locked -p resellermail-api --test integration --no-run
eval "$(scripts/test-db.sh)"
docker network connect --alias platform-postgres "${MOVE_PREFIX}net" "$name-pg"
RM__ENVIRONMENT=development RM__DATABASE__URL=$TEST_DATABASE_URL RM__DATABASE__MIGRATION_URL=$DATABASE_URL \
  RM__REDIS__URL=$TEST_REDIS_URL cargo run -q -p resellermail-api -- migrate
IMPORT_WORKER="$(realpath "${CARGO_TARGET_DIR:-target}/debug/resellermail-import-worker")"
export IMPORT_WORKER IMPORT_CA="$work/ca.crt" IMPORT_PREFIX="$MOVE_PREFIX" IMPORT_DATABASE=platform-postgres \
  IMPORT_NETWORK="$MOVE_SUBNET.0/24" IMPORT_DOCKER_NETWORK="${MOVE_PREFIX}net" IMPORT_TARGET="http://$MOVE_SUBNET.12:8080" \
  IMPORT_IMAGE="${IMPORT_IMAGE:-resellermail/platform:dev}"
(($#)) || set -- imports_live imports_work recovery_imports
cargo test --locked -p resellermail-api --test integration -- --ignored --nocapture "$@"
