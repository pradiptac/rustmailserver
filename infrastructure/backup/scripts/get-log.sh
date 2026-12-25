#!/bin/bash
# The restore_command of every restore: brings one file of the log out of the storage.
#   get-log.sh NAME PATH
# PostgreSQL takes a wrong checksum in the log for the end of it, and opens without all that
# comes after. pgBackRest hands damaged files over without a word. So this compares each
# file with the sum in its name in the storage.
#
# Ends with 0, with 1 if the storage has no such file, which PostgreSQL takes for the end,
# and with 255 for everything else. Over 125 stops PostgreSQL: it tries again when it is
# started again, and loses nothing.
result=255
trap 'exit "$result"' EXIT
name="${1:?}" path="${2:?}" archive="archive/${PGBACKREST_STANZA:?}"
folder="${name:0:16}"
known="${TMPDIR:-/tmp}/log-files-$PGBACKREST_STANZA-$folder"

fetch() {
  local said status=0
  said="$(pgbackrest archive-get "$name" "$path" 2>&1)" || status=$?
  [[ -z "$said" ]] || echo "$said" >&2
  # The storage gave it, but it cannot be decrypted or unpacked.
  ((status != 42)) || [[ ! "$said" =~ \[(Crypto|Format|Checksum)Error\] ]] || return 200
  return "$status"
}
# The names of all files of this folder, in every archive: an upgrade of PostgreSQL begins a new one.
list() {
  local ids id
  ids="$(pgbackrest repo-ls "$archive")" || return 1
  for id in $ids; do
    [[ ! "$id" =~ ^[0-9.]+-[0-9]+$ ]] || pgbackrest repo-ls "$archive/$id/$folder" || return 1
  done
}
# One list is enough for the 256 files of a folder. It is read again when a name or a sum
# is not in it.
sums() { grep -oE "^$name-[0-9a-f]{40}" <<<"$files" | cut -d- -f2; }
right() {
  local sum files
  sum="$(sha1sum < "$path")" || return 1
  sum="${sum%% *}"
  files="$(cat "$known" 2>/dev/null)"
  ! grep -qx "$sum" <<<"$(sums)" || return 0
  files="$(list)" || return 1
  { echo "$files" > "$known.$$" && mv "$known.$$" "$known"; } 2>/dev/null
  # Then the storage has two minds about it, and that is no damage.
  [[ -n "$(sums)" ]] || return 1
  grep -qx "$sum" <<<"$(sums)" || return 200
}

# Twice, because the way here can be what was wrong.
for try in 1 2; do
  fetch; status=$?
  if ((status == 1)); then result=1; exit; fi
  if ((status == 0)); then
    [[ "$name" =~ ^[0-9A-F]{24}$ ]] || { result=0; exit; }
    right; status=$?
    if ((status == 0)); then result=0; exit; fi
  fi
  ((status == 200)) || break
done
rm -f "$path"
# scripts/restore.sh and backup.sh look for this line.
((status != 200)) || echo "The file $name of the log is damaged in the backup storage." >&2
