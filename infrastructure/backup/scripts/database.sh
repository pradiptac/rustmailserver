#!/bin/bash
# Entry point of a database container. PostgreSQL makes a new, empty database when its
# volume is empty. If there are backups of this server, that is never what is wanted.
set -euo pipefail
if [[ "${1:-}" == postgres && " ${BACKED_UP_SERVERS:-} " == *" ${PGBACKREST_STANZA:-none} "* &&
  ! -s "$PGDATA/PG_VERSION" ]]; then
  echo "The volume of this database is empty, but there are backups of it." >&2
  echo "Restore them with: scripts/restore.sh $PGBACKREST_STANZA --newest" >&2
  echo "Only if it is meant to start from nothing, take $PGBACKREST_STANZA out of BACKED_UP_SERVERS in .env." >&2
  # Docker starts it again and again.
  sleep 10
  exit 1
fi
exec docker-entrypoint.sh "$@"
