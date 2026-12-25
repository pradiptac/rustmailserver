#!/bin/bash
# The list of customers who were closed or whose data had to be erased, outside of the
# platform's database: after a restore that has them again and does not know it. IDs and
# times, no names. scripts/after-restore.sh reads it, `backup-files` copies it.
#   gone.sh        asks the platform, and adds what is new
# It only grows. After a restore the platform tells nothing until it is set right.
set -euo pipefail
export LC_ALL=C
. reports.sh
server="${REPORTS_OF:?}"
folder="${GONE_FOLDER:-/gone}"
list="$folder/customers"

time='[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}Z'
whole() { # file
  [[ "$(head -1 "$1")" =~ ^customers\ 1\ $time$ ]] || return 1
  [[ "$(tail -1 "$1")" == "end $(($(wc -l < "$1") - 2))" ]] || return 1
  [[ -z "$(sed '1d;$d' "$1" | grep -vE "^(closed|erased) [0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12} $time$")" ]]
}
known() { [[ ! -e "$list" ]] || sed '1d;$d' "$list"; }

# One at a time: scripts/restore.sh asks once more before it stops the database.
exec 8> "$folder/lock"
flock -w 20 8
answer="$(platform_sql <<<'SELECT infrastructure.gone_customers()')"
[[ -n "$answer" ]] || exit 0 # It was restored.
if [[ -e "$list" ]] && ! whole "$list"; then
  # Not by the hand of this script. What the platform still knows is in the new one.
  broken="$list.broken-$(date -u +%Y%m%dT%H%M%SZ)"
  echo "The list of gone customers cannot be read. It is kept as $broken, and a new one begins." >&2
  mv "$list" "$broken"
fi
{
  head -1 <<<"$answer"
  # Of several times the last one.
  { known; tail -n +2 <<<"$answer"; } | sort -u |
    awk '{ key = $1 $2 } key != last && NR > 1 { print line } { last = key; line = $0 } END { if (NR) print line }'
} > "$list.new"
echo "end $(($(wc -l < "$list.new") - 1))" >> "$list.new"
# Whole and on the disk before it takes the place of the old one.
whole "$list.new"
chmod 644 "$list.new"
sync "$list.new"
mv "$list.new" "$list"
sync "$folder"
