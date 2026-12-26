#!/usr/bin/env bash
# Brings a database back from its backup.
#   scripts/restore.sh platform|NODE --newest
#   scripts/restore.sh platform|NODE --to "2026-12-24 14:05:00"     UTC
#   --backup LABEL   not from the newest backup but from this one, if the newest is damaged
#   --yes            without the question, for tests
# NODE is the name of a mail server, for example node01.
#
# The platform and each mail server go back alone. After it, nothing works on: the
# platform refuses all changes, and a restored mail server stays closed, until
# scripts/after-restore.sh has compared both sides. If both must go back, restore all of
# them first and run that script once.
#
# Nothing is deleted. The old data stays in the volume, and this script says where. It can
# be started again if it was cut off. On a new machine: scripts/backup-secrets.sh first,
# then .env, .mail-nodes, .certificates and the settings of the mail servers in place.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
fail() { echo "$*" >&2; exit 1; }
usage() { sed -n '2,8p' "$0" >&2; exit 2; }

server="${1:-}" moment='' newest='' backup_label='' yes=''
shift || usage
while (($#)); do
  case "$1" in
    --newest) newest=yes ;;
    --to) moment="$(date -u -d "${2:?} UTC" +%s 2>/dev/null)" || fail "Not a time: $2"; shift ;;
    --backup) backup_label="${2:?}"; shift ;;
    --yes) yes=yes ;;
    *) usage ;;
  esac
  shift
done
[[ -n "$newest$moment" && -z "${newest:+$moment}" ]] || usage
utc() { date -u -d "@$1" +'%F %T'; }
again="scripts/restore.sh $server $([[ -n "$newest" ]] && echo --newest || echo "--to \"$(utc "$moment")\"")"
case "$server" in
  platform) database=postgres users=(api provisioning-worker billing-worker move-worker monitoring-worker import-worker
    usage-worker notification-worker mail-dns-records) ;;
  node[0-9][0-9]) database="$(mail_database "$server")" users=("$(mail_service "$server")") ;;
  *) usage ;;
esac
backup="backup-$server"
grep -q '^BACKUP_LOG=on$' .env 2>/dev/null || fail "Backups are not switched on in .env."
known="$(compose config --services)"
grep -qx "$backup" <<<"$known" || fail "This environment has no $server."

# One at a time, and never during scripts/after-restore.sh: a second one would take the data
# of the first for a rest that it may delete. The wait is for what a killed one leaves.
exec 9<scripts/restore.sh
flock -w 5 9 || fail "Another restore, or scripts/after-restore.sh, is going on. Wait for it."

# What is in .env now, such as a new key of the storage.
render_secrets || fail "Nothing was changed."
echo "==> Looking at the backups of $server"
# On a new machine the volumes do not exist yet; Compose makes them.
in_volume() { compose run --rm --no-deps -T "restore-$server" "$@"; }
plan="$(in_volume check "${moment:-newest}" ${backup_label:+"$backup_label"} 2> >(without_progress >&2))" ||
  fail "Nothing was changed."
read -r label stop timeline size free old log <<<"$plan"
gb() { awk -v b="$1" 'BEGIN { printf "%.1f GB", b / 1e9 }'; }
# How much of the log stays at once depends on what was changed: 1.3 GB if little was, 3.2 if much.
least=$((log < 1600000000 ? log : 1600000000)) needed=$((size + size / 10))
((free > needed + least)) || fail "The restored data and its log need $(gb $((needed + least))), and $(gb "$free") are free. Nothing was changed.
How to make room: docs/15-monitoring-and-recovery.md, \"A full disk\"."

# On another machine: if the old one still works, both would write into the same backups, and
# the next restore of either would bring back the other. A database that works hands over its
# log every minute.
if [[ "$old" == none ]]; then
  echo "==> Looking for two minutes whether another machine still uses these backups"
  since="$(date +%s)"
  sleep 130
  ! in_volume check $((since + 30)) >/dev/null 2>&1 || fail "
Another machine still writes to the backups of $server. Is the old one switched off? If you only
want to practise, use a copy of the storage: docs/15-monitoring-and-recovery.md, \"Practise\".
Nothing was changed."
fi

cat <<TEXT

  Server     $server
  Goes back  to ${moment:+$(date -u -d "@$moment" +'%F %T UTC')}${newest:+the newest change in the backup storage}
  Backup     $label, finished $(date -u -d "@$stop" +'%F %T UTC'), $(gb "$size")
  Now        it is $(date -u +'%F %T UTC')
TEXT
if [[ "$old" == none ]]; then
  echo "  Old data   there is none"
else
  echo "  Old data   $(gb "$old"), stays in the volume under another name"
fi
((free > needed + log)) || echo "
The disk can get full: up to $(gb $((needed + log))) are needed, and $(gb "$free") are free. Then this waits
until you make room, and says so."
if [[ "$server" == platform ]]; then
  echo "
Everything that customers, resellers and administrators changed after that moment is
lost: orders, payments, invoices, new mailboxes, passwords of users. No mail is lost."
else
  echo "
All mail that $server got after that moment is lost, and everything that people
changed in their mailboxes there."
fi
if [[ -z "$yes" ]]; then
  read -rp "Type $server to go on: " answer
  [[ "$answer" == "$server" ]] || fail "Nothing was changed."
fi

began="$(date +%s)"
echo "==> Stopping what uses it"
# Also the database: its volume can be written by one only.
running="$(compose ps --services --status running --status restarting)"
active=()
for name in "${users[@]}"; do ! grep -qx "$name" <<<"$running" || active+=("$name"); done
((${#active[@]} == 0)) || compose stop "${active[@]}" >/dev/null 2>&1
if [[ "$server" == platform ]] && grep -qx "$database" <<<"$running"; then
  # Who was erased in the last minutes. The database can be what is broken, so not for long.
  timeout -k 15 60 docker compose run --rm --no-deps -T --entrypoint gone.sh backup-files-reports >/dev/null 2>&1 ||
    echo "    It no longer says which customers were erased in the last minutes."
fi
# First the database: it hands over the last piece of its log, if it still can.
compose rm -sf "$database" >/dev/null 2>&1
compose rm -sf "$backup" >/dev/null 2>&1

echo "==> Copying"
id="$(cat /proc/sys/kernel/random/uuid)"
said="$(in_volume restore "$id" "$label" "$timeline" ${moment:+"$moment"} 2>&1)" || {
  tail -15 <<<"$said" | cut -c1-300 >&2
  echo "
The copy did not finish. The old data is safe. If the storage or the network was away, start this
again when the cause is gone:
  $again${backup_label:+ --backup $backup_label}" >&2
  # Those of the changes since this one need it.
  others="$(in_volume backups "${moment:-newest}" 2>/dev/null | awk -v no="$label" 'index($1, no) != 1')" || others=''
  if [[ -n "$others" ]]; then
    echo "
If it always stops at the same place, this backup is damaged. An older one and the log hold
the same, it only takes longer. These can be used:" >&2
    while read -r name end; do echo "  $name   finished $(utc "$end") UTC"; done <<<"$others" >&2
    before="$(awk -v end="$stop" '$2 < end { print $1; exit }' <<<"$others")"
    echo "Try the one before:
  $again --backup ${before:-$(head -1 <<<"$others" | cut -d' ' -f1)}" >&2
  fi
  exit 1
}
copied="$(date +%s)"

echo "==> Repeating the changes up to that moment"
# First the way to the storage: the database fetches the log through it.
compose up -d --no-deps --wait "$backup" >/dev/null 2>&1 || fail "The backup container does not start: docker compose logs $backup"
compose up -d --no-deps "$database" >/dev/null 2>&1 || fail "The database does not start. Is the disk full? Look: docker compose up -d $database
When the cause is gone, start this again:
  $again${backup_label:+ --backup $backup_label}"
sql() { compose exec -T "$database" psql -XAtq -v ON_ERROR_STOP=1 -U postgres "$@"; }
# Otherwise it would try the same file for ever.
stop_at_damage() { # name of the file
  local old='' path='' last='' folder="/var/lib/postgresql/18"
  compose stop "$database" >/dev/null 2>&1
  { read -r old; read -r path; read -r last; } < <(in_volume damaged "$1" ${backup_label:+"$backup_label"} 2>/dev/null) || true
  cat >&2 <<TEXT

A FILE OF THE LOG IS DAMAGED IN THE BACKUP STORAGE. $server was not opened, because all changes
after this place would be missing.

  File       ${path:-$1}
TEXT
  [[ "${old:-none}" == none ]] || echo "  Old data   still there. In the volume: $folder/${old##*/}" >&2
  cat >&2 <<TEXT

Nothing is lost if the file comes back. The storage keeps older versions of a file, but only for
some days: docs/15-monitoring-and-recovery.md, "A damaged file in the storage". Put back the
version from before the damage, then:
  $again${backup_label:+ --backup $backup_label}
TEXT
  if [[ "$last" =~ ^[0-9]+$ ]]; then
    cat >&2 <<TEXT

Without that file, this is the last moment that can be restored. Everything that changed after it is
lost then, also what the files after the damaged one hold:
  scripts/restore.sh $server --to "$(utc "$last")"${backup_label:+ --backup $backup_label}
TEXT
  elif [[ "$last" == none ]]; then
    echo "
Without that file, no moment before it can be restored: there is no backup that is old enough." >&2
  else
    echo "
Why no other moment can be named: docker compose run --rm --no-deps restore-$server damaged $1" >&2
  fi
  exit 1
}
said='' full=''
until [[ "$(sql -c 'SELECT pg_is_in_recovery()' 2>/dev/null)" == f ]]; do
  sleep 1
  lines="$(compose logs --no-log-prefix --tail 200 "$database" 2>&1)" || true
  damaged="$(sed -nE 's/^The file ([0-9A-F]{24}) of the log is damaged in the backup storage\.$/\1/p' <<<"$lines" | tail -1)"
  [[ -z "$damaged" ]] || stop_at_damage "$damaged"
  if [[ -z "$full" && "$lines" == *'No space left on device'* ]]; then
    full=yes said=yes
    echo "
THE DISK IS FULL. The old data is safe, and nothing of the backup is lost. Make room while this
waits: docs/15-monitoring-and-recovery.md, \"A full disk\". DELETE NO FOLDER docker.before-... NOW:
one of them is the data from before this restore. Within a minute after there is room, it goes on
by itself. To see it: docker compose logs -f $database" >&2
  fi
  if [[ -z "$said" ]] && (($(date +%s) - copied > 60)); then
    said=yes
    echo "    This can take long. If the storage does not answer, it stops, tries again and loses"
    echo "    nothing. To see it: docker compose logs -f $database"
  fi
done
# So that the comparison knows from when on something is missing.
last="$(sql -c "SELECT to_char(coalesce(pg_last_xact_replay_timestamp(), to_timestamp($stop)) AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')")"
sql -c "ALTER SYSTEM SET resellermail.restored_to = '$last'" -c 'ALTER SYSTEM RESET recovery_prefetch' -c 'SELECT pg_reload_conf()' >/dev/null
[[ "$(sql -c "SELECT current_setting('resellermail.restore_id', true)")" == "$id" ]] ||
  fail "The database does not know that it was restored. Do not start anything; run this script again."

# The passwords in the backup can be older than those in .env.
password_of() { # variable of the container, or of its file
  echo "\\set password \`echo \"\${$1:-\$(cat \"\$$1_FILE\")}\"\`"
  echo "SELECT 1 / (length(:'password') > 0)::int AS there_is_a_password \\gset"
}
{ echo '\set ON_ERROR_STOP on'; password_of POSTGRES_PASSWORD; echo "ALTER ROLE postgres PASSWORD :'password';"
  if [[ "$server" == platform ]]; then
    password_of PLATFORM_OWNER_PASSWORD; echo "ALTER ROLE platform_owner PASSWORD :'password';"
    password_of PLATFORM_APP_PASSWORD; echo "ALTER ROLE platform_app PASSWORD :'password';"
  else
    password_of MAIL_NODE_PASSWORD; echo "ALTER ROLE stalwart_$server PASSWORD :'password';"
  fi; } | sql >/dev/null || fail "Cannot set the passwords from .env."
if [[ "$server" == platform ]]; then
  scripts/backup-reporters.sh ||
    echo "The backup containers cannot report yet; scripts/backup-reporters.sh repairs that." >&2
fi
replayed="$(date +%s)"
# This is what stops the platform. Both can be gone: then it is told when both are back.
compose exec -T "$backup" backup.sh report 2>/dev/null ||
  echo "The platform does not know of this restore yet. Do not start the mail servers by hand."

echo "==> A new full backup, because a restored database begins a new history"
backed_up=yes
compose exec -T "$backup" backup.sh full || backed_up=''

cat <<TEXT

$server is back. Its last change is from $last.
Copied in $((copied - began)) s, changes repeated in $((replayed - copied)) s.${backed_up:+ New backup in $(($(date +%s) - replayed)) s.}
TEXT
[[ -n "$backed_up" ]] || echo "
THE NEW BACKUP FAILED. It is tried again every half hour: docker compose logs $backup"
[[ "$old" == none ]] || cat <<TEXT

The old data is still there and needs $(gb "$old"). When nobody needs it any more:
  docker compose exec $database sh -c 'ls -d /var/lib/postgresql/18/docker.before-*'
  and delete that folder with rm -r, also there.
TEXT
cat <<'TEXT'

Nothing uses it yet. Restore other servers now if they must go back as well, then:
  scripts/after-restore.sh
TEXT
