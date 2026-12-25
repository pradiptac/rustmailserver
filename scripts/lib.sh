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
