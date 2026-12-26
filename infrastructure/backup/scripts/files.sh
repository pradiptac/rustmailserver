#!/bin/bash
# Settings, certificates and the data of the webmail, once a day into the backup
# storage. Encrypted to a public key: only its other half, which is not on this
# machine, opens them.
#   files.sh now | loop | list | get NAME
# The content can be personal, so it is kept KEEP_DAYS days, plus the days that the
# storage keeps deleted objects, plus one until this runs again.
set -euo pipefail
umask 077
. schedule.sh
UNSENT=/unsent
state=/var/lib/backup-files
prefix="${S3_PATH:-}/files"
problem=""

s3() { # method key-or-?query curl-arguments...
  local ca=(); [[ ! -s /etc/storage-ca.crt ]] || ca=(--cacert /etc/storage-ca.crt)
  # The key comes from a file: a command line can be read by others.
  curl -sS --fail-with-body --connect-timeout 10 --max-time 3600 "${ca[@]}" --config /etc/storage-key.curl \
    --aws-sigv4 "aws:amz:${S3_REGION:?}:s3" -X "$1" "https://${S3_ENDPOINT:?}/${S3_BUCKET:?}$2" "${@:3}"
}
names() {
  s3 GET "?list-type=2&prefix=$(sed 's|^/||; s|/|%2F|g' <<<"$prefix/")" | grep -oE '<Key>[^<]+</Key>' |
    sed -E 's|</?Key>||g; s|.*/||' | grep -E '^[0-9T-]+Z\.tar\.age$' | sort
}
# The list of erased customers is renewed every minute, but not while the platform is off.
list_is_old() { [[ -d /files/gone && -e "$state/done" && -z "$(find /files/gone/customers -mmin -1440 2>/dev/null)" ]]; }
now() {
  local file="$state/new.tar.age" what=() name paths
  # Not everything exists in every environment.
  read -ra paths <<<"${PLATFORM_FILES:?}"
  for name in "${paths[@]}"; do [[ ! -e "/files/$name" ]] || what+=("$name"); done
  ((${#what[@]})) || { problem=no_files; return 1; }
  local status=(0)
  tar --warning=no-file-changed -C /files -cf - "${what[@]}" | age -r "${AGE_RECIPIENT:?}" -o "$file" || status=("${PIPESTATUS[@]}")
  # 1: a file changed while it was read. The next one has it whole.
  ((status[0] <= 1 && ${status[1]:-0} == 0)) || { problem=encryption; return 1; }
  s3 PUT "$prefix/$(date -u +%FT%H%M%SZ).tar.age" -T "$file" -H "x-amz-content-sha256: $(sha256sum "$file" | cut -d' ' -f1)" >&2 ||
    { problem=storage; return 1; }
  # The copy is good, but who was erased since would come back with a restore. Not the first
  # time: then the list is about to be made.
  ! list_is_old || problem=old_list
  stored="$(stat -c %s "$file")"
  rm -f "$file"
  date +%s > "$state/done"
  local limit; limit="$(date -u -d "-${KEEP_DAYS:?} days" +%FT%H%M%SZ)"
  for name in $(names || true); do
    [[ "$name" < "$limit" ]] || break
    s3 DELETE "$prefix/$name" >&2 || say "cannot delete $name"
  done
}
# The daily one and one that scripts/deploy.sh wants would write the same file. The lock ends
# with the function: `loop` goes on for ever.
run() {
  local started stored=0; started="$(date +%s)" problem=""
  flock 8
  now || true
  job_report files files "$started" "$problem" "\"stored_bytes\":$stored"
  [[ -z "$problem" || "$problem" == old_list ]]
} 8>"$state/lock"
case "${1:-}" in
  now) run ;;
  list) names ;;
  get) [[ "${2:-}" =~ ^[0-9T-]+Z\.tar\.age$ ]] || exit 2; s3 GET "$prefix/$2" ;;
  loop)
    waited=0
    while sleep 20; do
      (($(cat "$state/done" 2>/dev/null || echo 0) < $(last_slot))) || continue
      # After a day off it is new in a minute. Half an hour is enough for a slow start too.
      if list_is_old && ((waited < 90)); then waited=$((waited + 1)); continue; fi
      waited=0
      run || sleep 1800
    done ;;
  *) sed -n '2,8p' "$0" >&2; exit 2 ;;
esac
