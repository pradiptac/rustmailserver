#!/bin/bash
# Entry point of a backup container. It makes the certificates of the link to the
# database container anew at every start, and only the one of the client leaves this
# container. Then it serves the storage to that database, reports, and does its jobs.
set -euo pipefail
umask 077
: "${PGBACKREST_STANZA:?}" "${HOST_NAME:?}"
. storage.sh
own=/run/pgbackrest link=/etc/pgbackrest-link
cd "$own"
req() { openssl req -quiet -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 -subj "/CN=$1" "${@:2}" 2> >(grep -v '^-*$' >&2); }
req backup-ca -x509 -keyout ca.key -out ca.crt
req "$HOST_NAME" -x509 -CA ca.crt -CAkey ca.key -addext "subjectAltName=DNS:$HOST_NAME" -keyout server.key -out server.crt
req "$PGBACKREST_STANZA" -x509 -CA ca.crt -CAkey ca.key -keyout "$link/client.key.new" -out "$link/client.crt.new"
rm ca.key
cp ca.crt "$link/ca.crt.new"
for file in ca.crt client.crt client.key; do mv "$link/$file.new" "$link/$file"; done

pgbackrest server &
backup.sh reports &
backup.sh jobs &
# If one of them ends, Docker starts all of them again.
wait -n
exit 1
