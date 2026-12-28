#!/usr/bin/env bash
# The encrypted copies of .env, the certificates, the settings of the mail servers, the data
# of the webmail and the list of erased customers. The container backup-files makes one every day.
#   scripts/backup-secrets.sh now                  one more, at once
#   scripts/backup-secrets.sh list                 what there is
#   scripts/backup-secrets.sh open KEY-FILE FOLDER [NAME]
#         the newest one, or the named one, opened into a new folder
#   scripts/backup-secrets.sh place FOLDER         on a new machine: puts what was opened
#         where it belongs. Overwrites nothing
#
# Only the key file opens them (AGE-SECRET-KEY-...). It belongs in a safe, never on this
# machine. `list` and `open` also work on a machine that has nothing but this folder, the
# image backup-files and the BACKUP_S3_* settings, in .env or as variables.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
. scripts/lib.sh
fail() { echo "$*" >&2; exit 1; }
if [[ "${1:-}" == place ]]; then
  from="${2:-}"
  [[ -s "$from/platform/.env" ]] || fail "$from is not an opened copy."
  for name in .env .env.move .env.import .env.absence .mail-nodes .certificates; do
    [[ ! -e "$name" ]] || fail "$name exists already. Nothing was changed."
  done
  check_settings "$from/platform/.env"
  for name in .env .env.move .env.import .env.absence .mail-nodes .certificates; do
    [[ ! -e "$from/platform/$name" ]] || cp -a "$from/platform/$name" "$name"
  done
  # The services below read theirs from files.
  render_secrets
  # Through the services, so that Compose makes the volumes.
  volume() { # folder service path
    [[ -d "$from/$1" ]] || return 0
    tar -C "$from/$1" -cf - . | docker compose run --rm --no-deps -T \
      --user 0 --cap-add CHOWN --cap-add FOWNER --cap-add DAC_OVERRIDE --entrypoint sh "$2" -c 'cd "$0" && [ -z "$(ls -A)" ] && tar -xpf -' "$3" 2> >(without_progress >&2) ||
      fail "The volume of $2 is not empty, or cannot be written."
  }
  for node in $(mail_nodes); do
    volume "$(mail_service "$node")" "$(mail_service "$node")" /etc/stalwart
  done
  volume webmail webmail /app/data
  volume gone backup-files-reports /gone
  if production; then
    echo "The settings are in their place. Now start: scripts/deploy.sh install
It asks nothing that is known already, stops at the empty databases, and says how to bring them back."
  else
    echo "The settings are in their place. Now scripts/restore.sh for each server."
  fi
  exit
fi
[[ -n "$(setting BACKUP_S3_ENDPOINT)" ]] || fail "There is no backup storage in .env (BACKUP_S3_*)."
IMAGE_TAG="$(setting IMAGE_TAG dev)"
image="$(setting IMAGE_BACKUP_FILES "resellermail/backup-files:$IMAGE_TAG")"

folder="$(mktemp -d)"
trap 'rm -rf "$folder"' EXIT
stored() { # command of files.sh
  local ca network=()
  echo "user = \"$(setting BACKUP_S3_KEY_ID):$(setting BACKUP_S3_KEY_SECRET)\"" > "$folder/key"
  ca="$(setting BACKUP_S3_CA_FILE)"
  # Relative to the Compose file, as Compose reads it.
  [[ -z "$ca" ]] && : > "$folder/ca" || (cd infrastructure/compose && cat "$ca") > "$folder/ca"
  # The storage of the development environment is in a network of Docker.
  [[ -z "${BACKUP_NETWORK:-}" ]] || network=(--network "$BACKUP_NETWORK")
  docker run --rm "${network[@]}" -v "$folder/key:/etc/storage-key.curl:ro" -v "$folder/ca:/etc/storage-ca.crt:ro" \
    -e "S3_ENDPOINT=$(setting BACKUP_S3_ENDPOINT)" -e "S3_REGION=$(setting BACKUP_S3_REGION)" \
    -e "S3_BUCKET=$(setting BACKUP_S3_BUCKET)" -e "S3_PATH=$(setting BACKUP_S3_PATH)" "$image" "$@"
}
case "${1:-}" in
  now) exec docker compose exec -T backup-files files.sh now ;;
  list) stored list ;;
  open)
    key="${2:-}" to="${3:-}" name="${4:-}"
    [[ -s "$key" && -n "$to" ]] || fail "Usage: scripts/backup-secrets.sh open KEY-FILE FOLDER [NAME]"
    [[ ! -e "$to" ]] || fail "$to exists already"
    [[ -n "$name" ]] || name="$(stored list | tail -1)"
    [[ -n "$name" ]] || fail "The storage has none."
    stored get "$name" > "$folder/copy"
    mkdir "$to"
    docker run --rm --network none -i -v "$(realpath "$key"):/key:ro" -v "$folder/copy:/copy:ro" \
      --entrypoint age "$image" -d -i /key /copy | tar -xpf - -C "$to" || fail "The key does not open $name."
    echo "$name is in $to"
    ;;
  *) sed -n '2,13p' "$0" >&2; exit 2 ;;
esac
