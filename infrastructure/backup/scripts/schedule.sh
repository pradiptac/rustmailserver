# For the loops of the backup containers. Sourced.

say() { echo "$(date -u +%FT%TZ) $*" >&2; }
stamp() { date -u -d "@${1:-$(date +%s)}" +%FT%TZ; }
# The last time that the clock showed BACKUP_AT (UTC).
last_slot() {
  local today; today="$(date -u -d "today ${BACKUP_AT:?}" +%s)"
  (($(date +%s) >= today)) || today=$((today - 86400))
  echo "$today"
}
# Reports wait in this folder until the platform takes them, so a report that fails
# never stops a backup. Oldest first by name.
job_report() { # server kind started error-word-or-empty [further json members]
  local file; file="$UNSENT/$(date +%s%N).$1"
  local result=ok error=null
  [[ -z "$4" ]] || result=failed error="\"$4\""
  printf '{"kind":"%s","result":"%s","started_at":"%s","finished_at":"%s","error":%s%s}' \
    "$2" "$result" "$(stamp "$3")" "$(stamp)" "$error" "${5:+,$5}" > "$file.new"
  # Another user sends it, if it is from the container for files.
  chmod 644 "$file.new"
  mv "$file.new" "$file.json"
  # A year without the platform must not fill the disk.
  find "$UNSENT" -name '*.json' | sort | head -n -200 | xargs -r rm -f
  say "$1 $2: $result${4:+ ($4)}, $(($(date +%s) - $3)) s"
}
