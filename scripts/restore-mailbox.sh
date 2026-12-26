#!/usr/bin/env bash
# Brings back mail that is gone from one mailbox, out of the backup of its mail server.
#   scripts/restore-mailbox.sh ADDRESS --newest --reason "…" --by admin@example.com
#   scripts/restore-mailbox.sh ADDRESS --to "2026-12-24 14:05:00" --reason … --by …     UTC
#   --yes     without the question, for tests
#
# --by is an administrator of the platform. The customer finds the reason in the audit
# trail.
#
# It adds, and does nothing else: what the mailbox had at that moment and has nowhere any
# more comes into the folder "Restored", with the old folders below it. Can be started
# again at any time, and adds nothing twice.
#
# For that the mail server of that moment runs a second time beside the real one, on data
# of its own, without a way to the outside. At the end it is removed with its data. If it
# was left behind because the machine stopped, the next start removes it.
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"
fail() { echo "$*" >&2; exit 1; }
usage() { sed -n '2,5p' "$root/scripts/restore-mailbox.sh" >&2; exit 2; }

address="${1:-}" moment='' newest='' yes='' reason='' by=''
[[ "$address" == *@* ]] || usage
shift
while (($#)); do
  case "$1" in
    --newest) newest=yes ;;
    --to) moment="$(date -u -d "${2:?} UTC" +%s 2>/dev/null)" || fail "Not a time: $2"; shift ;;
    --reason) reason="${2:?}"; shift ;;
    --by) by="${2:?}"; shift ;;
    --yes) yes=yes ;;
    *) usage ;;
  esac
  shift
done
[[ -n "$newest$moment" && -z "${newest:+$moment}" && -n "$reason" && -n "$by" ]] || usage

# One at a time: the copy has one name. What it starts does not hold the lock.
exec 9<"$root/scripts/restore-mailbox.sh"
flock -n 9 || fail "Another run of this script brings mail back. Wait for it."

. scripts/lib.sh
grep -q '^BACKUP_LOG=on$' .env 2>/dev/null || fail "Backups are not switched on in .env."
COPY_OF="$(docker compose config --format json 9<&- |
  sed -n 's/^  "name": "\(.*\)",$/\1/p')"
[[ -n "$COPY_OF" ]] || fail "Cannot read the settings of this environment."
export COPY_OF COPY_NODE=none COPY_SETTINGS=stalwart-etc COPY_CIPHER='' COPY_DB_PASSWORD COPY_ADMIN
COPY_DB_PASSWORD="$(openssl rand -hex 24)" copy_admin="$(openssl rand -hex 24)"
COPY_ADMIN="recovery:$copy_admin"
copy() {
  COMPOSE_PROFILES='' docker compose -p "$COPY_OF-mailbox-copy" --env-file .env \
    -f infrastructure/mailbox-copy/compose.yml "$@" 9<&-
}
folder="$(mktemp -d)"
# Only root opens the folder; the user in the container reads the files.
mkdir "$folder/secrets"
export COPY_SECRETS="$folder/secrets"
echo "postgres://platform_app:$(setting PLATFORM_APP_PASSWORD)@postgres/resellermail_platform" > "$COPY_SECRETS/database_url"
cat .env.move > "$COPY_SECRETS/move_env" 2>/dev/null || true
chmod 444 "$COPY_SECRETS"/*
quiet() { without_progress < "$1" | tail -15 | cut -c1-300 >&2; }
# In the background, so that Ctrl-C is not noticed only when it has finished.
wait_for() { "$@" < "$folder/in" > "$folder/out" 2> "$folder/said" & wait $!; }
: > "$folder/in"
# Nothing here belongs to the platform: neither its networks nor the settings are removed.
remove() { copy down -v --remove-orphans -t 30 >/dev/null 2>"$folder/down"; }
end() {
  local result=$?
  trap '' INT TERM HUP
  if ! remove; then
    quiet "$folder/down"
    echo "THE COPY IS STILL THERE, with the mail of everybody on the server. Start this again." >&2
    ((result)) || result=1
  fi
  rm -rf "$folder"
  exit "$result"
}
trap end EXIT
trap 'echo "Cut off. Removing the copy." >&2; exit 130' INT TERM HUP
remove || { quiet "$folder/down"; fail "Cannot remove what an earlier run has left."; }

iso="${moment:+$(date -u -d "@$moment" +%FT%TZ)}"
what=("$address" --by "$by" --reason "$reason" ${iso:+--to "$iso"})
echo "==> Looking at the mailbox and at the backups"
wait_for copy run --rm -T worker check "${what[@]}" || { quiet "$folder/said"; fail "Nothing was changed."; }
COPY_NODE="$(tail -1 "$folder/out")"
mail_nodes 9<&- | grep -x "$COPY_NODE" >/dev/null || fail "This environment does not run the mail server $COPY_NODE."
COPY_SETTINGS="$(mail_service "$COPY_NODE")-etc"
COPY_CIPHER="$(setting "BACKUP_CIPHER_${COPY_NODE^^}")"
MAIL_AUTHORITY="$(setting MAIL_AUTHORITY)"
if [[ -n "$MAIL_AUTHORITY" ]]; then
  # Compose would look beside its own file.
  MAIL_AUTHORITY="$(realpath "$MAIL_AUTHORITY")"; export MAIL_AUTHORITY
  chmod 644 "$COPY_SECRETS/move_env"
  echo "RM__MOVE_NODES__${COPY_NODE^^}__CA_CERTIFICATE_PATH=/etc/mail-authority.crt" >> "$COPY_SECRETS/move_env"
fi
[[ -s .env.move ]] || fail "There are no keys that open mailboxes. New ones come with: $(production && echo scripts/deploy.sh mail || echo scripts/dev-up.sh)"
wait_for copy run --rm -T restore restore-database.sh check ${moment:+"$moment"} ||
  { quiet "$folder/said"; fail "Nothing was changed."; }
read -r label stop timeline size free _ < "$folder/out"
gb() { awk -v b="$1" 'BEGIN { printf "%.1f GB", b / 1e9 }'; }
# What came in after the backup is not in its size. The copy stops before the disk is full.
needed=$((size + size / 5 + 2000000000))
((free > needed)) || fail "The copy needs $(gb "$needed"), and $(gb "$free") are free. Nothing was changed."

cat <<TEXT

  Mailbox    $address
  Mail of    ${moment:+$(date -u -d "@$moment" +'%F %T UTC')}${newest:+the newest change in the backup storage}
  Backup     $COPY_NODE, $label, finished $(date -u -d "@$stop" +'%F %T UTC'), $(gb "$size")
  Reason     $reason

What the mailbox does not have any more comes into its folder "Restored". The customer
finds this in the audit trail, with the reason.
TEXT
if [[ -z "$yes" ]]; then
  read -rp "Type $address to go on: " answer
  [[ "$answer" == "$address" ]] || fail "Nothing was changed."
fi

began="$(date +%s)"
echo "==> Copying the mail server"
wait_for copy run --rm -T restore copy.sh "$label" "$timeline" ${moment:+"$moment"} ||
  { quiet "$folder/said"; fail "The copy did not work. Nothing was changed."; }
tail -1 "$folder/out"
echo "==> Starting the copy, cut off from everything"
wait_for copy up -d --wait mail || { copy logs --tail 5 mail database >&2; fail "The copy does not start."; }
id="$(copy ps -q mail)"
subnet="$(docker network inspect -f '{{(index .IPAM.Config 0).Subnet}}' "$COPY_OF-mailbox-copy_copy")"
STALWART_NODE="$COPY_NODE" STALWART_CONTAINER="$id" STALWART_URL=http://127.0.0.1:8080 \
  STALWART_RECOVERY_PASSWORD="$copy_admin" STALWART_PLATFORM_DOMAIN="$(setting STALWART_PLATFORM_DOMAIN platform.test)" \
  python3 scripts/stalwart_bootstrap.py create-move-keys "$subnet" > "$folder/in" 9<&- ||
  fail "The copy gives no keys. Nothing was changed."
echo "==> Comparing and adding"
started="$(date +%s)"
wait_for copy run --rm -T worker bring "${what[@]}" --copy http://mailbox-copy:8080 || {
  quiet "$folder/said"
  fail "It did not finish. What was added is right and stays. Start this again when the cause is gone."
}
read -r messages refused < <(tail -1 "$folder/out")
echo
if ((messages)); then
  echo "$messages messages are back, in the folder \"Restored\" of $address."
else
  echo "Nothing was missing in $address."
fi
((refused == 0)) || echo "$refused messages are NOT back: the mail server does not take them. See the log above."
((refused == 0)) || quiet "$folder/said"
echo "Added in $(($(date +%s) - started)) s, all together $(($(date +%s) - began)) s. Removing the copy."
