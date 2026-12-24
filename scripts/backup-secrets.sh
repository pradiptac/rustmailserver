#!/usr/bin/env bash
# The encrypted copies of .env, the certificates, the settings of the mail servers and
# the data of the webmail. The container backup-files makes one every day.
#   scripts/backup-secrets.sh now                  one more, at once
#   scripts/backup-secrets.sh list                 what there is
#   scripts/backup-secrets.sh open KEY-FILE FOLDER [NAME]
#         the newest one, or the named one, opened into a new folder
#
# Only the key file opens them (AGE-SECRET-KEY-...). It belongs in a safe, never on this
# machine. `list` and `open` also work on a machine that has nothing but this folder, the
# image backup-files and the BACKUP_S3_* settings, in .env or as variables.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
setting() { local stored; stored="$(sed -n "s/^$1=//p" .env 2>/dev/null || true)"; echo "${!1:-${stored:-${2:-}}}"; }
fail() { echo "$*" >&2; exit 1; }
[[ -n "$(setting BACKUP_S3_ENDPOINT)" ]] || fail "There is no backup storage in .env (BACKUP_S3_*)."
DEV_IMAGE_TAG="$(setting DEV_IMAGE_TAG dev)"
image="resellermail/backup-files:$DEV_IMAGE_TAG"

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
  now) exec docker compose --env-file .env -f infrastructure/compose/dev.yml exec -T backup-files files.sh now ;;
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
  *) sed -n '2,11p' "$0" >&2; exit 2 ;;
esac
