#!/bin/bash
# Backups of one PostgreSQL server, in its backup container:
#   backup.sh full|differential|log_check|test_restore   does it now
#   backup.sh report                                     tells the platform its state
#   backup.sh reports|jobs                               the two loops
# All times are UTC. The settings are in infrastructure/compose/base.yml.
set -euo pipefail
. storage.sh
. schedule.sh
server="${PGBACKREST_STANZA:?}"
state=/var/lib/pgbackrest
UNSENT="$state/unsent"
. reports.sh
mkdir -p "$UNSENT"

db() { psql -XAtq -v ON_ERROR_STOP=1 -U postgres "$@"; }
# pgBackRest reports an error as a number.
word() {
  case "$1" in
    28 | 44 | 51 | 58) echo other_database ;; # The backups are of another one.
    29 | 95) echo wrong_passphrase ;;
    39 | 41 | 42 | 49 | 64 | 73 | 101 | 103) echo storage ;;
    56 | 57 | 80) echo database ;;
    82) echo log_not_archived ;;
    *) echo "$2" ;;
  esac
}
problem=""
fail() { problem="$1"; return 1; }
quietly() { # word-if-unknown command...
  local status=0
  "${@:2}" || status=$?
  ((status == 0)) || fail "$(word "$status" "$1")"
}

# --- The jobs. Each sets `problem` and returns 1 if it did not work.

backup() { # full|differential
  quietly backup_failed pgbackrest stanza-create || return 1
  quietly backup_failed pgbackrest "--type=${1:0:4}" "--repo1-retention-full=${KEEP_DAYS:?}" backup || return 1
  # Damaged pages are no error for pgBackRest, only for us.
  local newest
  newest="$(pgbackrest --output=json --log-level-console=error info |
    perl -MJSON::PP -0777 -ne 'print decode_json($_)->[0]{backup}[-1]{error} ? "bad" : "good"')"
  [[ "$newest" == good ]] || fail damaged_pages || return 1
  date +%s > "$state/$1"
  [[ "$1" != full ]] || rm -f "$state/full-wanted"
}

log_check() {
  local found
  found="$(storage-state.pl summary 2> "$state/problem")" || { fail "$(tail -1 "$state/problem")"; return 1; }
  read -r oldest stored log <<<"$found"
  printf '%s %s\n' "$oldest" "$stored" > "$state/range"
  # Only a new full backup makes every moment from now on restorable again.
  [[ "$log" == ok ]] || { touch "$state/full-wanted"; fail gap; return 1; }
}

# Restores up to a point that is set now, so it fails if anything until now is missing.
# Then opens every page and index. The copy never archives, and nobody can reach it.
test_restore() {
  local dir=/scratch/data socket=/scratch/socket name="test_$(date +%s)" before after size free files
  copy() { psql -h "$socket" -XAtq -v ON_ERROR_STOP=1 -U postgres "$@"; }
  stop_copy() { pg_ctl -D "$dir" -m immediate stop >/dev/null 2>&1 || true; rm -rf "$dir" "$socket"; }
  # Without the storage there is no log to repeat, and then that is the reason.
  not_repeated() {
    tail -20 "$state/test-restore.log" >&2; stop_copy
    if [[ -n "$(damaged_in "$state/test-restore.log")" ]]; then
      # What comes after that file can be restored only from a newer backup.
      touch "$state/full-wanted"; fail damaged_log; return
    fi
    ! quietly storage pgbackrest repo-ls >/dev/null || fail replay_failed
  }
  stop_copy
  size="$(db -c 'SELECT (sum(pg_database_size(oid)) / 1024)::bigint FROM pg_database')" || { fail database; return 1; }
  free="$(df --output=avail /scratch | tail -1)"
  # The log that is repeated needs room too, 16 MB for each file: half as many at once as in
  # restore-database.sh, because this copy has the max_wal_size of PostgreSQL, 1 GB.
  read -r _ _ _ _ _ files <<<"$(storage-state.pl usable 2>/dev/null)" || true
  ((${files:=0} < 128)) || files=128
  ((free > size * 5 / 4 + files * 16384)) || { fail no_space; return 1; }
  before="$(facts db)" || { fail database; return 1; }
  db -c "SELECT pg_create_restore_point('$name')" -c 'SELECT pg_switch_wal()' >/dev/null || { fail database; return 1; }
  wait_for_log || { fail log_not_archived; return 1; }
  mkdir -p "$socket"
  # PostgreSQL adds to it.
  rm -f "$state/test-restore.log"
  quietly restore_failed nice -n 10 pgbackrest "--pg1-path=$dir" --archive-mode=off --type=name "--target=$name" \
    --target-action=promote --recovery-option=recovery_target_timeline=latest \
    --recovery-option="restore_command=PGBACKREST_PG1_PATH=$dir get-log.sh %f \"%p\"" restore || { stop_copy; return 1; }
  # With hot_standby the copy would need every limit of the database, like max_connections.
  # Without it, nobody can ask before the log is repeated.
  if ! nice -n 10 pg_ctl -D "$dir" -w -t 86400 -l "$state/test-restore.log" -o "-c listen_addresses='' \
    -c unix_socket_directories=$socket -c shared_buffers=128MB -c autovacuum=off -c archive_mode=off \
    -c hot_standby=off" start >/dev/null; then
    not_repeated; return 1
  fi
  until [[ "$(copy -c 'SELECT pg_is_in_recovery()' 2>/dev/null)" == f ]]; do
    pg_ctl -D "$dir" status >/dev/null || { not_repeated; return 1; }
    sleep 1
  done
  after="$(facts copy)" || { stop_copy; fail check_failed; return 1; }
  if ! perl -e '
    my @before = split /\n/, $ARGV[0]; my @after = split /\n/, $ARGV[1];
    @before == @after or exit 1;
    for (0 .. $#before) {
      my ($what, $was) = split /\|/, $before[$_]; my ($same, $is) = split /\|/, $after[$_];
      # Sizes grow and shrink a little, and what is only added cannot become less.
      my $good = $what eq $same && ($what =~ /^size/ ? abs($is - $was) <= $was / 10 + 5e7 : $is >= $was);
      if (!$good) { print STDERR "$what: $was in the database, $is restored\n"; exit 1 }
    }' "$before" "$after"; then stop_copy; fail not_the_same; return 1; fi
  if ! nice -n 10 pg_amcheck -h "$socket" -U postgres --all --install-missing --heapallindexed -j 2 >&2; then
    stop_copy; fail damaged; return 1
  fi
  stop_copy
  date +%s > "$state/test_restore"
}
# What must be the same in the copy. For the platform: rows that are only ever added.
facts() { # db|copy
  "$1" -c "SELECT 'size ' || datname, pg_database_size(oid) FROM pg_database WHERE NOT datistemplate ORDER BY 1"
  [[ "$server" == platform ]] || return 0
  "$1" -d resellermail_platform -c "SELECT 'audit entries', count(*) FROM audit.audit_logs
    UNION ALL SELECT 'newest entry', coalesce(extract(epoch FROM max(created_at)), 0)::bigint FROM audit.audit_logs
    UNION ALL SELECT 'wallet entries', count(*) FROM reseller.wallet_ledger
    UNION ALL SELECT 'documents', count(*) FROM billing.documents
    UNION ALL SELECT 'reported', coalesce(extract(epoch FROM max(reported_at)), 0)::bigint FROM infrastructure.backup_servers"
}
wait_for_log() {
  local switched; switched="$(db -c 'SELECT pg_walfile_name(pg_current_wal_lsn() - 1)')"
  for _ in $(seq 150); do
    [[ "$(db -c "SELECT count(*) FROM pg_ls_archive_statusdir() WHERE name ~ '^[0-9A-F]{24}\.ready$' AND name <= '$switched.ready'")" != 0 ]] || return 0
    sleep 2
  done
  return 1
}

run() { # kind
  # One at a time, also when a person starts one.
  exec 9> "$state/lock"
  flock 9
  local started; started="$(date +%s)" problem=""
  case "$1" in
    full | differential) backup "$1" || true ;;
    log_check | test_restore) "$1" || true ;;
    *) sed -n '2,6p' "$0" >&2; exit 2 ;;
  esac
  local oldest=0 stored=0 more
  [[ ! -s "$state/range" ]] || read -r oldest stored < "$state/range"
  more="\"oldest_restorable\":$( ((oldest)) && echo "\"$(stamp "$oldest")\"" || echo null),\"stored_bytes\":$stored"
  job_report "$server" "$1" "$started" "$problem" "$more"
  # Also one that a person or restore.sh started: then nothing speaks against the next one.
  if [[ -z "$problem" ]]; then rm -f "$state/failed-$1"; fi
  flock -u 9
  [[ -z "$problem" ]]
}

# --- The loops

changed() { stat -c %Y "$state/$1" 2>/dev/null || echo 0; }
full_wanted() {
  [[ -e "$state/full-wanted" ]] || (($(date +%s) - $(cat "$state/full" 2>/dev/null || echo 0) > (FULL_EVERY_DAYS * 24 - 12) * 3600))
}
last_backup() { cat "$state/full" "$state/differential" 2>/dev/null | sort -n | tail -1 || true; }
# A job that failed is tried again after half an hour.
try() { # kind
  [[ -e "$state/failed-$1" ]] && (($(date +%s) - $(changed "failed-$1") < 1800)) && return 0
  run "$1" || touch "$state/failed-$1"
}
jobs_loop() {
  # What it remembers is lost when its volume is new. Then a full backup comes first.
  while sleep 20; do
    [[ "$(db -c 'SELECT pg_is_in_recovery()' 2>/dev/null)" == f ]] || continue
    local slot; slot="$(last_slot)"
    if [[ -e "$state/full-wanted" ]] || (($(last_backup || echo 0) + 0 < slot)); then
      if full_wanted; then try full; else try differential; fi
      continue
    fi
    # After every backup, so also every day.
    if (($(changed range) < $(last_backup))); then try log_check; continue; fi
    if (($(date +%s) - $(cat "$state/test_restore" 2>/dev/null || echo 0) > (TEST_EVERY_DAYS * 24 - 12) * 3600)); then
      try test_restore
    fi
  done
}

next_backup() {
  local slot; slot="$(last_slot)"
  if (($(last_backup || echo 0) + 0 < slot)); then stamp; else stamp $((slot + 86400)); fi
}
state_now() {
  local oldest=0 stored=0
  [[ ! -s "$state/range" ]] || read -r oldest stored < "$state/range"
  # A file of the log can be a minute old before it is handed over.
  db -v oldest="$oldest" -v stored="$stored" -v next="$(next_backup)" -v storage="${STORAGE_GB:-}" <<'SQL'
WITH waiting AS (
    SELECT count(*) AS files, min(modification) AS since
    FROM pg_ls_archive_statusdir() WHERE name ~ '^[0-9A-F]{24}\.ready$'
), log AS (
    SELECT files, CASE WHEN current_setting('archive_mode') <> 'off'
        THEN coalesce(since, now()) - interval '1 minute' END AS until FROM waiting
)
SELECT jsonb_build_object(
    'timeline', left(pg_walfile_name(pg_current_wal_lsn()), 8),
    'restore_id', nullif(current_setting('resellermail.restore_id', true), ''),
    'restored_to', nullif(current_setting('resellermail.restored_to', true), ''),
    'log_files_waiting', files,
    'log_archived_until', until,
    'oldest_restorable', to_timestamp(nullif(:oldest, 0)),
    'newest_restorable', CASE WHEN :oldest > 0 THEN greatest(until, to_timestamp(:oldest)) END,
    'stored_bytes', nullif(:stored, 0),
    'storage_bytes', nullif(:'storage', '')::bigint * 1000000000,
    'next_backup_at', :'next'
) FROM log
SQL
}
report() {
  local now="$state/now.$BASHPID" status=0
  if ! state_now > "$now" 2> "$now.error"; then
    say "the database does not answer: $(head -c 300 "$now.error")"; status=1
  elif ! send "$now"; then
    say "the platform does not take reports"; status=2
  fi
  rm -f "$now" "$now.error"
  return "$status"
}
reports_loop() {
  while true; do
    report || { [[ $? != 1 ]] || { sleep 5; continue; }; }
    send_jobs
    sleep 60
  done
}

case "${1:-}" in
  report) report ;;
  reports) reports_loop ;;
  jobs) jobs_loop ;;
  *) run "${1:-}" ;;
esac
