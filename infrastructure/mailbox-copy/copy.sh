#!/bin/bash
# Used by scripts/restore-mailbox.sh, in a container that writes the volume of the copy
# and nothing else. PostgreSQL runs in it without a network, until all changes up to the
# moment are repeated. Nothing of it gets into the backup storage.
#   copy.sh SIZE_LABEL TIMELINE [TIME]      as restore-database.sh check has said
# Reads the new password of the mail server's role from COPY_DB_PASSWORD.
set -euo pipefail
data="${PGBACKREST_PG1_PATH:?}" socket=/tmp/socket log=/tmp/postgres.log
began="$(date +%s)"
restore-database.sh restore "$(cat /proc/sys/kernel/random/uuid)" "$1" "$2" "${@:3}"
copied="$(date +%s)"
. storage.sh
install -d -o postgres -m 0700 "$socket"
# Nobody needs this copy after a power cut. With hot_standby it would need every limit of the
# database, like max_connections.
options=(-c listen_addresses= -c "unix_socket_directories=$socket" -c archive_mode=off -c fsync=off
  -c full_page_writes=off -c autovacuum=off -c max_wal_size=512MB -c shared_buffers=256MB
  -c hot_standby=off)
# The database that people use is on the same disk, and would stop if it were full.
(while sleep 5; do
  (($(df --output=avail -B1 "$data" | tail -1) > 1000000000)) || {
    echo "less than 1 GB is free" >> "$log"
    gosu postgres pg_ctl -D "$data" -m immediate stop >/dev/null
  }
done) &
trap 'kill %1' EXIT
why() {
  local name path moment; name="$(damaged_in "$log")"
  tail -5 "$log" | cut -c1-300 >&2
  [[ -n "$name" ]] || exit 1
  { read -r path; read -r moment; } <<<"$(gosu postgres last-moment.sh "$name")" || true
  echo "Damaged in the bucket of the backups: ${path:-$name}. Put back the version from before the damage." >&2
  [[ ! "$moment" =~ ^[0-9]+$ ]] || echo "Without that file, this works: --to \"$(date -u -d "@$moment" +'%F %T')\"" >&2
  exit 1
}
# If the storage does not answer, or a file in it is damaged, PostgreSQL stops instead of
# doing without the rest.
gosu postgres pg_ctl -D "$data" -w -t 86400 -l "$log" -o "${options[*]@Q}" start >/dev/null || why
sql() { gosu postgres psql -h "$socket" -XAtq -v ON_ERROR_STOP=1 -U postgres "$@"; }
until [[ "$(sql -c 'SELECT pg_is_in_recovery()' 2>/dev/null)" == f ]]; do
  gosu postgres pg_ctl -D "$data" status >/dev/null || why
  sleep 0.5
done
sql <<'SQL'
\getenv node PGBACKREST_STANZA
\getenv password COPY_DB_PASSWORD
SET log_statement = 'none';
SELECT format('ALTER ROLE %I PASSWORD %L', 'stalwart_' || :'node', :'password') \gexec
SQL
gosu postgres pg_ctl -D "$data" -m fast -w -t 600 stop >/dev/null
echo "    Copied in $((copied - began)) s, changes repeated in $(($(date +%s) - copied)) s."
