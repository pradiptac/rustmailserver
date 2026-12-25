#!/usr/bin/env bash
# Brings lost mail back into one mailbox, on a system of its own with real backups, two
# customers and real mail. Everything is its own and removed.
#   scripts/test-restore-mailbox.sh
# KEEP=1 leaves the environment running in target/NAME/. Started again with REUSE=1, it is
# used once more.
# RESTORE_NAME, _SUBNET (two numbers), _PORTS (three digits) and _IMAGE_TAG allow a second
# one on this machine.
set -euo pipefail
cd "$(dirname "$0")/.."
NAME="${RESTORE_NAME:-test-restore-mailbox}" SUBNET="${RESTORE_SUBNET:-10.225}" PORTS="${RESTORE_PORTS:-225}"
TAG="${RESTORE_IMAGE_TAG:-dev}" FOLDER="target/${RESTORE_NAME:-test-restore-mailbox}"
for image in platform admin-portal reseller-portal customer-portal; do
  docker image inspect "resellermail/$image:$TAG" >/dev/null 2>&1 ||
    { echo "resellermail/$image:$TAG is missing: scripts/build-images.sh" >&2; exit 1; }
done

remove() {
  # First the copy of a mail server, if a run was cut off: it uses the networks of the other.
  local project
  for project in "$NAME-mailbox-copy" "$NAME"; do
    docker ps -aq --filter "label=com.docker.compose.project=$project" | xargs -r docker rm -fv >/dev/null 2>&1 || true
    docker volume ls -q --filter "label=com.docker.compose.project=$project" | xargs -r docker volume rm >/dev/null 2>&1 || true
    docker network ls -q --filter "label=com.docker.compose.project=$project" | xargs -r docker network rm >/dev/null 2>&1 || true
  done
  rm -rf "$FOLDER"
}
finish() { if [[ -n "${KEEP:-}" ]]; then echo "The environment stays: $FOLDER"; else remove; fi; }

if [[ -z "${REUSE:-}" ]]; then
  remove
  # A folder of its own, because every script works with the .env beside it.
  mkdir -p "$FOLDER"
  (
    umask 077
    {
      echo "COMPOSE_PROJECT_NAME=$NAME"
      echo "IMAGE_TAG=$TAG"
      echo "DOCKER_SUBNET=$SUBNET"
      i=1
      for port in ADMIN RESELLER CUSTOMER WEBMAIL API MAIL_ADMIN SMTPS IMAPS MAILPIT STORAGE SUBMISSION; do
        printf 'DEV_%s_PORT=%s%02d\n' "$port" "$PORTS" "$i"
        i=$((i + 1))
      done
    } >"$FOLDER/.env"
  )
fi
cp -a scripts infrastructure "$FOLDER/"
trap finish EXIT
# From here the copy decides, not what this shell was given.
unset COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_PROFILES DATABASE_URL
cd "$FOLDER"
if [[ -z "${REUSE:-}" ]]; then
  scripts/dev-up.sh --backup >dev-up.log 2>&1 || { tail -30 dev-up.log; exit 1; }
fi
python3 scripts/test-restore-mailbox.py
cd - >/dev/null
