#!/usr/bin/env bash
# Around an upgrade of PostgreSQL (from 18 to 19, or with pg_dumpall into a new volume). Such
# a database begins a new history, like a restored one, and the platform would stay locked.
#   scripts/accept-database.sh before platform|NODE --reason "TEXT"
#        locks the platform, stops what uses the database, counts every table, stops it
#   ... now upgrade it: docs/15-monitoring-and-recovery.md, "Upgrading PostgreSQL" ...
#   scripts/accept-database.sh accept platform|NODE
#        counts again. Only if every row is there and the same, everything starts again
#   scripts/accept-database.sh cancel platform|NODE    nothing was upgraded after all
#   scripts/accept-database.sh lost platform|NODE      something is missing: it counts as
#        restored, and scripts/after-restore.sh compares both sides
# NODE is the name of a mail server, for example node01. Every step can be repeated, and is
# in the audit log. Changes no database but the entries of the platform about this.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
fail() { echo "$*" >&2; exit 1; }
usage() { sed -n '4,14p' "$0" >&2; exit 2; }
what="${1:-}" server="${2:-}" reason=''
shift 2 || usage
while (($#)); do
  case "$1" in
    --reason) reason="${2:?}"; shift ;;
    *) usage ;;
  esac
  shift
done
case "$server" in
  platform) database=postgres users=(api provisioning-worker billing-worker move-worker monitoring-worker import-worker
    usage-worker notification-worker mail-dns-records) ;;
  node[0-9][0-9]) database="$(mail_database "$server")" users=("$(mail_service "$server")") ;;
  *) usage ;;
esac
known="$(compose config --services)"
grep -qx "$database" <<<"$known" || fail "This environment has no $server."
backup="backup-$server"
[[ "$(setting BACKUP_LOG)" == on ]] || backup=''

# With scripts/restore.sh and scripts/after-restore.sh: one of them at a time.
exec 9<scripts/restore.sh
flock -w 5 9 || fail "A restore or another run of this script is going on. Wait for it."

sql() { compose exec -T "$database" psql -XAtq -v ON_ERROR_STOP=1 -U postgres "$@"; }
start() { compose up -d --no-deps --wait "$@" >/dev/null 2>&1 || fail "It does not start: docker compose logs $*"; }
# In a container of its own: the worker may be stopped.
platform_says() {
  compose run --rm --no-deps -T provisioning-worker resellermail-provisioning-worker \
    database-upgrade "$1" "$server" "${@:2}" 2> >(without_progress >&2)
}
identity() {
  local system timeline id
  IFS='|' read -r system timeline id < <(sql -c "SELECT (pg_control_system()).system_identifier,
    left(pg_walfile_name(pg_current_wal_lsn()), 8), current_setting('resellermail.restore_id', true)") ||
    fail "The database of $server does not answer: docker compose logs $database"
  who=(--system "$system" --timeline "$timeline")
  [[ -z "$id" ]] || who+=(--restore-id "$id")
}
# Every table: how many rows, and the sum of a number made of each of them, so that their
# order does not matter. And every counter. Without the tables that change meanwhile. Then what
# protects them.
contents() {
  local name
  while IFS= read -r name; do
    sql -d "$name" <<'SQL' || return 1
SET timezone = 'UTC'; SET datestyle = 'ISO'; SET intervalstyle = 'postgres';
SET bytea_output = 'hex'; SET extra_float_digits = 1; SET search_path = pg_catalog;
SELECT format(CASE relkind WHEN 'S' THEN 'SELECT last_value, is_called, %L FROM %I.%I' ELSE
    'SELECT count(*), coalesce(sum((''x'' || left(md5(t::text), 15))::bit(60)::bigint), 0), %L
     FROM ONLY %I.%I t' END, concat_ws('.', current_database(), nspname, relname), nspname, relname)
FROM pg_class c JOIN pg_namespace n ON n.oid = relnamespace
WHERE relkind IN ('r', 'S') AND relpersistence = 'p' AND nspname !~ '^pg_' AND nspname <> 'information_schema'
  AND concat_ws('.', nspname, relname) NOT IN ('infrastructure.planned_upgrades',
      'infrastructure.backup_servers', 'infrastructure.backup_jobs')
ORDER BY nspname, relname \gexec
SQL
    sql -d "$name" < scripts/database-protection.sql || return 1
  done < <(sql -c "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate ORDER BY 1") || return 1
  echo complete
}
counted=''
trap 'rm -f "$counted"' EXIT
count() {
  echo "==> Counting what $server holds"
  counted="$(mktemp)"
  contents > "$counted" || fail "The database of $server cannot be counted: docker compose logs $database"
}
nobody_uses_it() {
  local name others=("${users[@]}")
  for name in "${users[@]}"; do
    grep -qx "$name" <<<"$known" || mapfile -t others < <(printf '%s\n' "${others[@]}" | grep -vx "$name")
  done
  compose stop "${others[@]}" >/dev/null 2>&1 || fail "What uses the database of $server does not stop."
}

new_backup() {
  [[ -n "$backup" ]] || return 0
  echo "==> A new full backup, because the old ones are of the old database"
  compose exec -T "$backup" bash -c '. storage.sh; pgbackrest stanza-upgrade' && compose exec -T "$backup" backup.sh full
}
backup_failed="THE NEW BACKUP FAILED. It is tried again every half hour: docker compose logs $backup"

start postgres
case "$what" in
  before)
    [[ -n "$reason" ]] || fail "Say why: --reason \"PostgreSQL 19\""
    start "$database"
    identity
    # First the lock: from here on nothing begins any more.
    platform_says announce "${who[@]}" --reason "$reason" || fail "Nothing was changed."
    echo "==> Stopping what uses it"
    nobody_uses_it
    count
    platform_says count "${who[@]}" < "$counted" || fail "Start this again."
    # First the database: it hands over the last piece of its log to the backup.
    compose stop "$database" >/dev/null 2>&1
    [[ -z "$backup" ]] || compose stop "$backup" >/dev/null 2>&1
    [[ "$(docker inspect -f '{{.State.ExitCode}}' "$(compose ps -aq "$database")")" == 0 ]] ||
      fail "The database did not stop cleanly. Start this again."
    cat <<TEXT

$server is counted, and its database has stopped. The platform is locked until you say one of:
  scripts/accept-database.sh accept $server     after the upgrade
  scripts/accept-database.sh cancel $server     if nothing was upgraded
TEXT
    ;;
  accept)
    nobody_uses_it
    start "$database"
    identity
    # The platform believes what the backup container says of a mail server.
    if [[ -n "$backup" ]]; then
      start "$backup"
      [[ "$server" == platform ]] || compose exec -T "$backup" backup.sh report || fail "$backup cannot report: docker compose logs $backup"
    fi
    count
    platform_says accept "${who[@]}" < "$counted" || fail "
Everything stays locked. If rows are missing, repeat the upgrade from the old database, or say
that they are lost:  scripts/accept-database.sh lost $server"
    ;;
  cancel)
    start "$database"
    identity
    platform_says cancel "${who[@]}" || fail "Everything stays locked."
    ;;
  lost)
    platform_says lost || fail "Nothing was changed."
    # `before` stopped them, and scripts/after-restore.sh needs both.
    start "$database"
    [[ -z "$backup" ]] || start "$backup"
    new_backup || echo "$backup_failed" >&2
    echo "Now compare both sides. The time is that of its last change, in UTC:
  scripts/after-restore.sh --since $server=$(date -u +%FT%TZ)"
    exit
    ;;
  *) usage ;;
esac
if [[ "$what" != before ]]; then
  echo "==> Starting"
  mapfile -t all < <(grep -vx migrate <<<"$known")
  start_and_wait "${all[@]}" || fail "Not everything runs yet: docker compose ps -a"
  echo "Everything works again."
fi
[[ "$what" != accept ]] || new_backup || fail "$backup_failed"
