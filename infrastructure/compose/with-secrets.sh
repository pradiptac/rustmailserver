#!/bin/sh
# For programs that take their secrets from variables only: reads them from files and starts
# the program with them. `docker inspect` shows the names of the files, never what is inside.
#   SECRETS_FROM       NAME=/path of one value each, with spaces between them
#   ENVIRONMENT_FILE   a file with lines NAME=value
# An empty or missing file counts as absent.
set -eu
for pair in ${SECRETS_FROM:-}; do
  value="$(cat "${pair#*=}" 2>/dev/null || true)"
  [ -z "$value" ] || export "${pair%%=*}=$value"
done
if [ -n "${ENVIRONMENT_FILE:-}" ] && [ -r "$ENVIRONMENT_FILE" ]; then
  while IFS= read -r line; do
    case "$line" in [A-Z]*=?*) export "${line?}" ;; esac
  done < "$ENVIRONMENT_FILE"
fi
unset SECRETS_FROM ENVIRONMENT_FILE
exec "$@"
