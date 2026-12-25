#!/bin/bash
# Tells the platform what was done. Sourced by backup.sh. Started by itself it does so for
# another container, which leaves its reports in the volume of $UNSENT, and keeps the list
# of gone customers for it, see gone.sh.
UNSENT="${UNSENT:-/unsent}"

# The platform knows from the role which server this is, and takes nothing about others.
platform_sql() {
  PGPASSFILE=/etc/pgbackrest/report.pgpass psql -XAtq -v ON_ERROR_STOP=1 \
    "host=platform-postgres dbname=resellermail_platform user=backup_of_$server connect_timeout=5"
}
send() { # file-with-state-or-empty file-with-job-or-empty
  platform_sql <<SQL >/dev/null
\\set state \`cat ${1:-/dev/null}\`
\\set job \`cat ${2:-/dev/null}\`
SELECT infrastructure.report_backup(nullif(:'state', '')::jsonb, nullif(:'job', '')::jsonb);
SQL
}
send_jobs() {
  local file
  for file in "$UNSENT"/*."$server".json; do
    [[ -e "$file" ]] || continue
    # What the platform refuses would block everything behind it.
    if send "" "$file"; then rm -f "$file"
    elif platform_sql <<<'SELECT' 2>/dev/null; then mv "$file" "$file.refused"
    else break; fi
  done
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  set -euo pipefail
  server="${REPORTS_OF:?}"
  while true; do
    send_jobs
    gone.sh || echo "The list of gone customers is not brought up to date." >&2
    sleep 60
  done
fi
