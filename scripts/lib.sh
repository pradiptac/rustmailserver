# shellcheck shell=bash
# For the scripts that work with the environment of this folder. They source it from
# the main folder. `docker compose` finds everything there by itself: .env says with
# COMPOSE_FILE whether this is a development or a production system.
compose() { docker compose "$@"; }
# From the shell or .env, as Compose does it.
setting() { # name [default]
  local stored; stored="$(sed -n "s/^$1=//p" .env 2>/dev/null | tail -1 || true)"
  echo "${!1:-${stored:-${2:-}}}"
}
# What cannot be written ends the program at once, also inside of `if` and `||`, where bash
# goes on after an error. With a full disk it would else put half a file in the place of a
# whole one. scripts/test-full-disk.sh
not_written() { echo "$1 cannot be written, so it stays as it was. Is the disk full? Make room, then start this again: df -h" >&2; exit 1; }
# Lines NAME=value on standard input replace those of the same names, in one step. The names
# that are given go away. All other lines must still be there afterwards. No text of the file
# goes through <<<, for which bash needs the disk as well.
store() { # file [names...]
  local file="$1" lines names stay=0 now
  lines="$(cat)"
  shift
  names="$(printf '%s\n' "${lines%$'\n'}" "$@" | cut -d= -f1 | sed '/^$/d' | paste -sd'|')"
  [[ -n "$names" ]] || return 1
  [[ ! -e "$file" ]] || stay="$(grep -vcE "^($names)=" "$file")" || [[ "$stay" == 0 ]] || not_written "$file"
  rm -f "$file.new"
  (umask 077; : > "$file.new") 2>/dev/null || not_written "$file"
  (
    ((stay == 0)) || grep -vE "^($names)=" "$file" || exit 1
    [[ -z "$lines" ]] || printf '%s\n' "$lines"
  ) 2>/dev/null > "$file.new" || { rm -f "$file.new"; not_written "$file"; }
  now="$(grep -vcE "^($names)=" "$file.new" || true)"
  if [[ "$now" != "$stay" ]] || { [[ -n "$lines" ]] && [[ "$(grep -E "^($names)=" "$file.new")" != "$lines" ]]; } ||
    ! sync "$file.new" 2>/dev/null || ! mv "$file.new" "$file"; then
    rm -f "$file.new"
    not_written "$file"
  fi
}
# The mail servers that this environment runs, one in each line.
mail_nodes() { compose config --services | sed -nE 's/^stalwart([0-9]*)$/\1/p' | sort -n | sed 's/^$/1/; s/^.$/0&/; s/^/node/'; }
# The services of a mail server. The first one is from the time when it was the only one,
# so its names have no number.
number_of() { local number="$((10#${1#node}))"; ((number == 1)) || echo "$number"; }
mail_service() { echo "stalwart$(number_of "$1")"; }
mail_database() { echo "mail-postgres$(number_of "$1")"; }
# Compose tells on the error output what it does with containers. Nobody needs that.
without_progress() { grep -vE '^ *(Container|Volume|Network) ' || true; }
# From inside: `docker compose kill -s HUP` counts as a stop by hand. Such a container goes on,
# but it does not come back when the machine starts again, and then nobody hears of an alarm.
reload_monitoring() {
  local name
  for name in prometheus alertmanager; do compose exec -T "$name" bash -c 'kill -HUP 1'; done
}

# Raise the number when stalwart_bootstrap.py sets something new: the next start or upgrade
# gives every mail server all settings again.
# shellcheck disable=SC2034 # for dev-up.sh and deploy.sh
mail_setup=23
# What STALWART_SETUP says when a mail server has all of them: the number, and a sum of the lines
# in .env that it gets only with them (scripts/add-node.sh). So a change of one of these gives it
# all settings again.
mail_setup_wanted() {
  local name sum
  sum="$(for name in MAIL_FORWARDED_PER_HOUR MAIL_REPORTS_TO MAIL_POSTMASTER_TO; do
    echo "$name=$(setting "$name")"
  done | cksum)"
  [[ "$(setting ACTIVE_SYNC off)" != on ]] || sum="phones-$sum"
  echo "$mail_setup-${sum%% *}"
}
# Percent of a disk. The alarm (infrastructure/monitoring/rules/servers.yml), doctor.sh and
# `deploy.sh status` say the same about it.
# shellcheck disable=SC2034
disk_full=80

# --- Production only

production() { [[ "$(setting COMPOSE_FILE)" == *prod.yml* ]]; }
# After a change of .env: containers read their secrets from files there.
# Says which settings no program can use, before anything is changed.
check_settings() { # [file]
  scripts/render-secrets.py --check "${1:-.env}"
}
render_secrets() { ! production || scripts/render-secrets.py >/dev/null; }
# A container keeps the files with which it was started. Starts those again that use one
# that has changed: a secret, or a file of a new version. Then it sets `restarted`.
restart_outdated() {
  local id service started sources outdated=() mail=() others=()
  for id in $(compose ps -q); do
    IFS=' ' read -r service started < <(docker inspect -f '{{index .Config.Labels "com.docker.compose.service"}} {{.State.StartedAt}}' "$id")
    mapfile -t sources < <(docker inspect -f '{{range .Mounts}}{{if eq .Type "bind"}}{{println .Source}}{{end}}{{end}}' "$id" |
      grep -E "^$PWD/(infrastructure|\.secrets|\.monitoring|\.certificates)/" || true)
    ((${#sources[@]})) || continue
    [[ -z "$(find "${sources[@]}" -type f -newermt "$started" -print -quit)" ]] || outdated+=("$service")
  done
  ((${#outdated[@]})) || return 0
  # shellcheck disable=SC2034 # for the caller
  restarted=yes
  # The mail servers first, while the monitoring worker runs: what a mail server has not told
  # it yet, about sent mail and sign-ins, is gone when it stops.
  for service in "${outdated[@]}"; do
    if [[ "$service" == stalwart* ]]; then mail+=("$service"); else others+=("$service"); fi
  done
  ((${#mail[@]} == 0)) || compose restart "${mail[@]}" 2> >(without_progress >&2) || return
  ((${#others[@]} == 0)) || compose restart "${others[@]}" 2> >(without_progress >&2)
}

# The newest encrypted copy has to open what is encrypted now: if a machine is lost with keys
# that only it has, the backups of a day are worth little. Makes one at once if the settings
# are others than in the last one. The change itself is done, so a copy that fails is said
# clearly, and is no error.
save_settings() {
  production && [[ "$(setting BACKUP_LOG)" == on ]] || return 0
  local now
  # `store` puts what it writes at the end, so the order says nothing.
  now="$({ sort .env; find .env.move .env.import .env.absence .mail-nodes .certificates -type f -exec sha256sum {} + 2>/dev/null | sort; } | sha256sum || true)"
  [[ "$(cat .deploy.saved 2>/dev/null)" != "$now" ]] || return 0
  # A storage that never answers must not hold up the rest. In the foreground: from a terminal,
  # docker would else be stopped.
  if timeout --foreground 300 docker compose exec -T backup-files files.sh now </dev/null >/dev/null 2>&1; then
    (umask 077; echo "$now" > .deploy.saved.new) && mv .deploy.saved.new .deploy.saved
    echo "The backup storage has an encrypted copy of the new settings."
  else
    cat >&2 <<'TEXT'

THE NEW SETTINGS AND KEYS ARE ONLY ON THIS MACHINE. The change itself is done, but the encrypted
copy of .env, the keys of the mail servers and the certificates could not be made. If this machine
is lost now, a new one has only the old ones. Why it failed:
  docker compose logs --tail 20 backup-files
Then make the copy:
  scripts/backup-secrets.sh now
TEXT
  fi
}

# Starts these parts and waits until all are well. Twice, because the workers begin anew by
# themselves when a lock ends, and Compose gives up if one of them does so while it waits.
start_and_wait() {
  compose up -d --wait "$@" >/dev/null 2>&1 || { sleep 5; compose up -d --wait "$@" >/dev/null 2>&1; }
}
