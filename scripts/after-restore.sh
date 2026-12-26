#!/usr/bin/env bash
# After scripts/restore.sh: compares the platform with the mail servers, shows what does
# not fit, sets it right and lets everything work again. Until then the platform refuses
# all changes, its jobs do nothing, and a restored mail server is closed. Can be started
# again at any time.
#   scripts/after-restore.sh            first shows everything, then asks
#   scripts/after-restore.sh --yes      without the question, for tests
#   scripts/after-restore.sh --show     changes nothing, except that a restored mail server
#                                       gets its settings and new keys, as every time
#   --series-jump NUMBER                numbers left out in each series of documents (1000)
#   --since SERVER=2026-05-01T12:00:00Z if a server does not say how far it went back
#   --without-list                      go on although the list of erased customers cannot be
#                                       read. Then you have to know who was erased
#   --without-keys                      go on although an old key of two-step sign-in is gone.
#                                       Whoever needs it has to set that up again
#
# For what it leaves to you, before or after its end:
#   scripts/after-restore.sh settle DOMAIN --on SERVER | --go-on
#   scripts/after-restore.sh adopt DOMAIN --on SERVER --customer ID
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
closed() { COMPOSE_FILE="$(setting COMPOSE_FILE):infrastructure/compose/closed.yml" docker compose "$@"; }
fail() { echo "$*" >&2; exit 1; }
# One command of a worker, in a container of its own.
once() { compose run --rm --no-deps -T "$@" 2> >(without_progress >&2); }
worker() { once provisioning-worker resellermail-provisioning-worker "$@"; }
# Whether domains can move here: that needs two mail servers, and the move worker their keys.
moves() { [[ -s .env.move ]] && (($(grep -c '__PROVISIONING_KEY=.' .env.move || true) > 1)); }
sql() { compose exec -T postgres psql -XAtq -v ON_ERROR_STOP=1 -U postgres -d resellermail_platform -c "$1"; }

case "${1:-}" in
  settle)
    shift
    # Only the move worker can also change which server passes the mail on. It works between two.
    if moves; then
      once move-worker resellermail-move-worker settle "$@"
    else
      worker settle-domain "$@"
    fi
    exit ;;
  adopt) shift; worker adopt-domain "$@"; exit ;;
esac
yes='' show='' without='' without_keys='' options=()
while (($#)); do
  case "$1" in
    --yes) yes=yes ;;
    --show) show=yes ;;
    --without-list) without=yes ;;
    --without-keys) without_keys=yes ;;
    --series-jump | --since) options+=("$1" "${2:?}"); shift ;;
    *) sed -n '6,20p' "$0" >&2; exit 2 ;;
  esac
  shift
done

# With scripts/restore.sh: one of them at a time. The wait is for what a killed one leaves.
exec 9<scripts/restore.sh
flock -w 5 9 || fail "A restore or another run of this script is going on. Wait for it."

running="$(compose ps --services --status running)"
grep -qx postgres <<<"$running" || fail "The PostgreSQL of the platform does not run: docker compose up -d postgres"
# Its backup can be from before the last release, when the others reported in another way.
if [[ "$(sql "SELECT 'platform' = ANY (infrastructure.recovery_needed())")" == t ]]; then
  once migrate >/dev/null || fail "The schema of the platform cannot be brought up to date."
  # Keys that were replaced after the backup. With what `.env` says now.
  render_secrets
  if ! keys="$(once api resellermail-api check-encryption)" && [[ -z "$without_keys" ]]; then
    [[ -n "$keys" ]] || fail "Nothing was changed: the encryption keys cannot be checked."
    fail "
Nothing was changed. The platform went back to before a change of its keys:
$keys
Put the old key behind the new one in .env, and start this again (docs/10-docker-deployment.md,
\"Encryption keys\"). If nobody has it any more: --without-keys. Whoever needs it then has to set up
two-step sign-in again."
  fi
  scripts/backup-reporters.sh || fail "The backup containers get no way to report."
fi
# Before anything is touched: a new database that nobody has compared yet would get new keys,
# and the old one, if it comes back, would not know them.
announced="$(sql "SELECT coalesce(min(server), '') FROM infrastructure.planned_upgrades WHERE ended_at IS NULL")"
[[ -z "$announced" ]] || fail "Nothing was changed: an upgrade of the database of $announced was announced. End it with one of these:
  scripts/accept-database.sh accept $announced   after the upgrade
  scripts/accept-database.sh cancel $announced   if nothing was upgraded, or the old database is back
  scripts/accept-database.sh lost $announced     if something is missing or it was restored, then this again"
for backup in $(compose config --services | grep '^backup-' | grep -vE 'storage|files'); do
  grep -qx "$backup" <<<"$running" || fail "$backup does not run. Without it nobody knows whether its server was restored."
  compose exec -T "$backup" backup.sh report || fail "$backup cannot report: docker compose logs $backup"
done
on_node() { compose exec -T "$(mail_database "$1")" psql -XAtq -v ON_ERROR_STOP=1 -U postgres -c "$2"; }
# Mail servers that were restored, now or some time ago.
restored_once() {
  local node
  for node in $(compose config --services | sed -n 's/^backup-\(node[0-9]*\)$/\1/p'); do
    [[ -z "$(on_node "$node" "SELECT current_setting('resellermail.restore_id', true)")" ]] || echo "$node"
  done
}
# Not running, or only for this script.
closed_now() {
  local id
  id="$(compose ps -q "$(mail_service "$1")")"
  [[ -z "$id" ]] || docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$id" | grep '^STALWART_RECOVERY_ADMIN=.' >/dev/null
}
# When both sides are the same again.
open_all() {
  local node now all
  echo "==> Opening"
  for node in $(restored_once); do
    # It knows everything until now. If later only the platform goes back, to a moment before
    # this, the server must not count as the older one: what it has is right.
    now="$(date -u +%FT%TZ)"
    on_node "$node" "ALTER SYSTEM SET resellermail.restored_to = '$now'" >/dev/null &&
      on_node "$node" 'SELECT pg_reload_conf()' >/dev/null || fail "The database of $node does not answer. Start this again."
    # It gets its networks and ports back, and forgets the administrator.
    ! closed_now "$node" || compose rm -sf "$(mail_service "$node")" >/dev/null 2>&1
  done
  mapfile -t all < <(compose config --services | grep -vx migrate)
  # So that no process waits for its next look.
  start_and_wait "${all[@]}" ||
    fail "The platform is set right, but not everything runs yet: docker compose ps -a"
  # Those that ran all the time still have the old keys.
  ! production || { restart_outdated && start_and_wait "${all[@]}"; } ||
    fail "The platform is set right, but not everything runs yet: docker compose ps -a"
  echo "Everything works again."
}
# Whether an earlier run was cut off between its last step and the opening.
still_closed() {
  local node
  for node in $(restored_once); do ! closed_now "$node" || return 0; done
  return 1
}
mapfile -t restored < <(sql 'SELECT unnest(infrastructure.recovery_needed())')
if ((${#restored[@]} == 0)); then
  if [[ -z "$show" ]] && still_closed; then
    echo "The last run has set everything right, but a mail server is still closed."
    open_all
  else
    echo "No database was restored. Nothing to do."
  fi
  exit
fi
echo "==> Restored: ${restored[*]}"

# Customers who were erased after the moment are back in the platform, and it does not know
# that. The list of them is outside of its database.
gone=''
if [[ -z "$without" && " ${restored[*]} " == *' platform '* ]] &&
  grep -qx backup-files-reports <<<"$(compose config --services)"; then
  status=0
  gone="$(once --entrypoint sh backup-files-reports -c '
    for old in /gone/customers.broken-*; do [ ! -e "$old" ] || echo "This older list could not be read: $old" >&2; done
    [ -e /gone/customers ] || exit 3
    cat /gone/customers' </dev/null)" || status=$?
  # Without one, the report asks who it was.
  ((status == 0 || status == 3)) || fail "The list of erased customers cannot be read. Nothing was changed."
  ((status == 3)) || options+=(--gone-customers)
fi
after_restore() { worker after-restore "$@" "${options[@]}" <<<"$gone"; }

nodes=()
for server in "${restored[@]}"; do [[ "$server" == platform ]] || nodes+=("$server"); done
if ((${#nodes[@]})); then
  echo "==> Starting closed: ${nodes[*]}"
  mapfile -t services < <(for node in "${nodes[@]}"; do mail_service "$node"; done)
  # Gone with the container that has it, at the end or if this is cut off.
  password="$(openssl rand -hex 24)"
  trap 'closed stop "${services[@]}" >/dev/null 2>&1; compose rm -sf "${services[@]}" >/dev/null 2>&1' EXIT
  STALWART_RECOVERY_ADMIN="recovery:$password" \
    closed up -d --no-deps --force-recreate --wait "${services[@]}" >/dev/null 2>&1 ||
    fail "A restored mail server does not start: docker compose logs ${services[*]}"
  # Its ports are not published, but this machine reaches it.
  declare -A at
  pairs=()
  for node in "${nodes[@]}"; do
    address="$(docker inspect -f '{{range $name, $net := .NetworkSettings.Networks}}{{$name}} {{$net.IPAddress}}{{"\n"}}{{end}}' \
      "$(closed ps -q "$(mail_service "$node")")" | sed -n 's/^.*mail-admin //p')"
    at[$node]="http://$address:8080" pairs+=("$node=http://$address:8080")
  done
  # It has the settings of its backup: an old secret for its events, so that nobody would
  # notice a stolen mailbox, old limits, and keys that were replaced since.
  echo "==> Settings and new keys of ${nodes[*]}"
  STALWART_RECOVERY_PASSWORD="$password" scripts/add-node.sh --restored "${pairs[@]}" ||
    fail "The settings of a restored mail server cannot be changed. Everything stays locked."
  render_secrets
fi

# Domains that the mail servers pass on to each other.
if moves; then
  if passed="$(once move-worker resellermail-move-worker redirections)"; then
    while IFS= read -r line; do [[ -z "$line" ]] || options+=(--redirected "$line"); done <<<"$passed"
  else
    echo "The move worker cannot look which domains the mail servers pass on." >&2
  fi
fi

echo "==> What does not fit"
after_restore || fail "
Nothing was changed. If it is the list of erased customers: an older one is in the copies of the
settings (scripts/backup-secrets.sh open), in the folder gone, and belongs into the volume
backup-gone. If there is none: --without-list"
platform=''
if [[ " ${restored[*]} " == *' platform '* ]]; then
  platform=yes
  echo "==> Payments that the platform does not know"
  once billing-worker resellermail-billing-worker compare-payments
fi
[[ -z "$show" ]] || { echo; echo "Nothing was changed."; exit; }
if [[ -z "$yes" ]]; then
  cat <<'TEXT'

Keep what is above: some of it is only for you. "change" is done now, "check" and "DECIDE"
stay as they are until you do something. Nothing is destroyed.
TEXT
  read -rp "Type yes to go on: " answer
  [[ "$answer" == yes ]] || fail "Nothing was changed. The platform stays locked."
fi

for node in "${nodes[@]}"; do
  done_before="$(sql "SELECT count(*) FROM infrastructure.recovery_steps s JOIN infrastructure.recoveries r
    ON r.id = s.recovery_id WHERE r.finished_at IS NULL AND s.step = 'imap:$node'")"
  if [[ "$done_before" == 0 ]]; then
    echo "==> New numbers for IMAP on $node"
    STALWART_NODE="$node" STALWART_URL="${at[$node]}" STALWART_RECOVERY_PASSWORD="$password" \
      python3 scripts/stalwart_bootstrap.py new-imap-numbers
  fi
  options+=(--imap-renewed "$node")
done
echo "==> Setting it right"
# It ends without success if it waits for what only other workers have the keys for.
if ! said="$(after_restore --apply 2>&1)"; then
  if [[ -n "$platform" ]]; then
    once billing-worker resellermail-billing-worker compare-payments --apply || {
      tail -5 <<<"$said" >&2
      fail "The payments could not be compared. Everything stays locked. Start this again when the cause is gone."
    }
  fi
  # A restored mail server no longer knows which domains have moved away since. It stays
  # closed until it passes their mail on again.
  if [[ -n "${nodes[*]}" ]] && moves; then
    once move-worker resellermail-move-worker pass-on ||
      echo "The move worker cannot let the restored mail servers pass on what has moved away." >&2
  fi
  after_restore --apply || fail "
Everything stays locked. Start this again when the cause is gone; what is done stays done."
else
  echo "$said"
fi

trap - EXIT
open_all
# The mail servers got new keys.
save_settings
