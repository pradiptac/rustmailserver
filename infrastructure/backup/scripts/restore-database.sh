#!/bin/bash
# Used by scripts/restore.sh, in a container that writes the volume of one database.
# As root, because the folder above the data is not PostgreSQL's own.
#   restore-database.sh check [TIME] [LABEL]    TIME in seconds since 1970; without, or
#                                               with `newest`: the newest change
#   restore-database.sh restore RESTORE_ID LABEL TIMELINE [TIME]
#   restore-database.sh backups [TIME]          those that can be used: label, time of its end
#   restore-database.sh damaged NAME [LABEL]    after a restore that a damaged file of the log
#                                               has stopped: the folder with the old data, and
#                                               what last-moment.sh says; `none` if there is none
# Deletes nothing: the old data stays beside the new.
set -euo pipefail
. storage.sh
data="$PGBACKREST_PG1_PATH" parent="$(dirname "$PGBACKREST_PG1_PATH")"
# While it exists, the data beside it is an unfinished restore of ours: a part of the copy, or
# with `copied` in it, one that repeats the log. PostgreSQL removes recovery.signal when it
# opens the database, and from then on it is the data of people.
mark="$parent/restore-unfinished"
unfinished() {
  [[ -e "$mark" ]] || return 1
  [[ ! -e "$data/recovery.signal" ]] || return 0
  [[ ! -e "$data/global/pg_control" && "$(cat "$mark")" != copied ]]
}
last_old() { find "$parent" -maxdepth 1 -name "${data##*/}.before-*" | sort | tail -1; }

case "${1:-}" in
  check)
    read -r label stop timeline size _ files <<<"$(gosu postgres storage-state.pl usable "${@:2}" || echo failed)"
    [[ "$label" != failed ]] || exit 1
    # An unfinished one will be removed.
    free="$(df --output=avail -B1 /var/lib/postgresql | tail -1)"
    ! unfinished || [[ ! -d "$data" ]] || free=$((free + $(du -sB1 "$data" | cut -f1)))
    old=none there="$data"
    ! unfinished || there="$(last_old)"
    [[ ! -d "$there" ]] || old="$(du -sB1 "$there" | cut -f1)"
    # The log that is repeated stays until PostgreSQL has written its changes down. With a
    # max_wal_size of 2 GB (infrastructure/compose/base.yml), at most 200 files were measured.
    ((files < 256)) || files=256
    echo "$label $stop $timeline $size $free $old $((files * 16 * 1024 * 1024))"
    ;;
  restore)
    id="$2" label="$3" timeline="$4" time="${5:-}"
    mkdir -p "$parent"
    chown postgres "$parent"
    if unfinished; then
      rm -rf "$data"
    elif [[ -d "$data" ]]; then
      # Before the mark, which allows to delete what is there.
      mv "$data" "$data.before-$(date -u +%Y%m%dT%H%M%SZ)"
    fi
    : > "$mark"
    to=(--type=default)
    if [[ -n "$time" ]]; then
      # PostgreSQL would read ahead and stop at a damaged file that lies behind the moment.
      # scripts/restore.sh takes this away again.
      to=(--recovery-option=recovery_prefetch=off --type=time "--target=$(date -u -d "@$time" +'%F %T+00')" --target-action=promote)
      [[ "$timeline" == latest ]] || to+=("--target-timeline=$timeline")
    fi
    gosu postgres pgbackrest --process-max=4 --log-level-console=info "--set=$label" "${to[@]}" \
      --recovery-option="restore_command=get-log.sh %f \"%p\"" \
      --recovery-option="resellermail.restore_id=$id" \
      --recovery-option="resellermail.restored_to=" restore | grep -v 'restore file' >&2
    # If this is started again, the copy may go, and what was there before must stay.
    echo copied > "$mark"
    ;;
  backups) gosu postgres storage-state.pl backups "${@:2}" ;;
  damaged)
    # The next one removes the copy.
    echo copied > "$mark"
    old="$(last_old)"
    echo "${old:-none}"
    gosu postgres last-moment.sh "${@:2}"
    ;;
  *) sed -n '2,11p' "$0" >&2; exit 2 ;;
esac
