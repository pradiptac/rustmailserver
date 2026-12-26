#!/bin/bash
# For a file of the log that is damaged in the storage: where it is, and the last moment
# that can be restored without it.
#   last-moment.sh NAME [LABEL]    two lines: its place in the bucket, and that moment in
#                                  seconds since 1970, or `none`. LABEL: with this backup
# PostgreSQL ends at a moment only when it sees a change after it. So the moment comes from
# the last changes before the damage, read from the log itself. It works because
# restore-database.sh keeps PostgreSQL from reading ahead. Needs the restored data.
set -euo pipefail
. storage.sh
folder="$(mktemp -d)"
trap 'rm -rf "$folder"' EXIT
{ read -r path; mapfile -t files; } <<<"$(storage-state.pl before "$1")"
[[ -n "$path" ]]
echo "${PGBACKREST_REPO1_PATH#/}/$path"
for file in "${files[@]}"; do
  if ! get-log.sh "$file" "$folder/$file" 2> "$folder/said"; then
    [[ -n "$(damaged_in "$folder/said")" ]] || { cat "$folder/said" >&2; exit 1; }
    continue
  fi
  # A record that goes on in the next file is an error for it, after all others.
  last="$(TZ=UTC pg_waldump --rmgr=Transaction "$folder/$file" 2>/dev/null |
    sed -nE 's/.*desc: COMMIT ([0-9-]+ [0-9:.]+) UTC.*/\1/p' | sort | tail -1)" || true
  rm "$folder/$file"
  [[ -n "$last" ]] || continue
  time="$(date -u -d "$last UTC" +%s)"
  [[ "$last" =~ \.0*[1-9] ]] || time=$((time - 1))
  # In the second in which a backup ended, it may not be whole yet.
  for moment in "$time" $((time - 1)); do
    read -r _ stop _ _ timeline _ <<<"$(storage-state.pl usable "$moment" "${@:2}" 2> "$folder/said")"
    [[ -n "$stop" ]] || case "$(tail -1 "$folder/said")" in
      storage) cat "$folder/said" >&2; exit 1 ;;
      *) echo none; exit ;;
    esac
    # Just after a restore, that moment can still belong to what was left with it.
    ((stop < moment && timeline == 16#${file:0:8})) || continue
    echo "$moment"
    exit
  done
done
echo none
