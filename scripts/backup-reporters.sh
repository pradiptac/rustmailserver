#!/usr/bin/env bash
# Gives the backup container of every server its own role in the database of the platform,
# with the passwords BACKUP_REPORT_PASSWORD_<SERVER> from .env. Safe to run again.
# scripts/dev-up.sh and scripts/restore.sh do it; after a further mail server, run it once.
#   PLATFORM_PSQL   command that runs psql as administrator of that database, with the
#                   variable BACKUP_REPORT_PASSWORD. Without it: the one of dev-up.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
in_container() {
  docker compose --env-file .env -f infrastructure/compose/dev.yml exec -T -e BACKUP_REPORT_PASSWORD \
    postgres psql -U postgres -d resellermail_platform "$@"
}
found=''
while IFS='=' read -r name password; do
  found=yes
  name="${name#BACKUP_REPORT_PASSWORD_}"
  BACKUP_REPORT_PASSWORD="$password" ${PLATFORM_PSQL:-in_container} -qX -v server="${name,,}" \
    < infrastructure/backup/reporter.sql >/dev/null
done < <(grep -E '^BACKUP_REPORT_PASSWORD_[A-Z0-9]+=.' .env)
[[ -n "$found" ]] || { echo "There is no BACKUP_REPORT_PASSWORD_... in .env." >&2; exit 1; }
