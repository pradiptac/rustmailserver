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

# --- Production only

production() { [[ "$(setting COMPOSE_FILE)" == *prod.yml* ]]; }
# After a change of .env: containers read their secrets from files there.
render_secrets() { ! production || scripts/render-secrets.py >/dev/null; }
# A container keeps the files with which it was started. Starts those again that use one
# that has changed: a secret, or a file of a new version.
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
  # The mail servers first, while the monitoring worker runs: what a mail server has not told
  # it yet, about sent mail and sign-ins, is gone when it stops.
  for service in "${outdated[@]}"; do
    if [[ "$service" == stalwart* ]]; then mail+=("$service"); else others+=("$service"); fi
  done
  ((${#mail[@]} == 0)) || compose restart "${mail[@]}" 2> >(without_progress >&2) || return
  ((${#others[@]} == 0)) || compose restart "${others[@]}" 2> >(without_progress >&2)
}
