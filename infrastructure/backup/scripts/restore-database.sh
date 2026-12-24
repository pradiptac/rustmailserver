#!/bin/bash
# Used by scripts/restore.sh, in a container that writes the volume of one database.
# As root, because the folder above the data is not PostgreSQL's own.
#   restore-database.sh check [TIME]      TIME in seconds since 1970; without: the newest
#   restore-database.sh restore RESTORE_ID LABEL TIMELINE [TIME]
# Deletes nothing: the old data stays beside the new.
set -euo pipefail
. storage.sh
data="$PGBACKREST_PG1_PATH" parent="$(dirname "$PGBACKREST_PG1_PATH")"
# While it exists, the data beside it is an unfinished restore of ours.
mark="$parent/restore-unfinished"

case "${1:-}" in
  check)
    read -r label stop timeline size <<<"$(gosu postgres storage-state.pl usable ${2:+"$2"} || echo failed)"
    [[ "$label" != failed ]] || exit 1
    # An unfinished one will be removed.
    free="$(df --output=avail -B1 /var/lib/postgresql | tail -1)"
    [[ ! -e "$mark" || ! -d "$data" ]] || free=$((free + $(du -sB1 "$data" | cut -f1)))
    old=none
    [[ ! -d "$data" || -e "$mark" ]] || old="$(du -sB1 "$data" | cut -f1)"
    echo "$label $stop $timeline $size $free $old"
    ;;
  restore)
    id="$2" label="$3" timeline="$4" time="${5:-}"
    mkdir -p "$parent"
    chown postgres "$parent"
    if [[ -e "$mark" ]]; then
      rm -rf "$data"
    elif [[ -d "$data" ]]; then
      # Before the mark, which allows to delete what is there.
      mv "$data" "$data.before-$(date -u +%Y%m%dT%H%M%SZ)"
    fi
    : > "$mark"
    # The database container fetches the log with it. A result over 1 means that the
    # storage did not answer: PostgreSQL would take it for the end of the log, and go on
    # without the rest. Over 127 stops it instead, and it continues when it starts again.
    get='pgbackrest archive-get %f "%p"; r=$?; [ $r -le 1 ] || exit 255; exit $r'
    to=(--type=default)
    if [[ -n "$time" ]]; then
      to=(--type=time "--target=$(date -u -d "@$time" +'%F %T+00')" --target-action=promote)
      [[ "$timeline" == latest ]] || to+=("--target-timeline=$timeline")
    fi
    gosu postgres pgbackrest --process-max=4 --log-level-console=info "--set=$label" "${to[@]}" \
      --recovery-option="restore_command=$get" \
      --recovery-option="resellermail.restore_id=$id" \
      --recovery-option="resellermail.restored_to=" restore | grep -v 'restore file' >&2
    rm -f "$mark"
    ;;
  *) sed -n '2,6p' "$0" >&2; exit 2 ;;
esac
