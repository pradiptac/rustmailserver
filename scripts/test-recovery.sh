#!/usr/bin/env bash
# The acceptance test of backup and recovery: real backups, databases that are destroyed
# with their volumes, and what people find afterwards. Everything is its own and removed.
#   scripts/test-recovery.sh [--at-once] [platform] [node] [both] [faults] [again] [moved] [groups]
# Without names all seven, one after another; --at-once needs about 3 GB of memory for each.
#   platform   the platform goes back, the mail servers do not
#   node       one mail server goes back, the platform does not
#   both       all go back to the same moment
#   faults     wrong passphrase, storage away, a gap in the log, damaged files in it and
#              in a backup, workers started too early,
#              programs killed in the middle, a second restore, a new machine
#   again      one restore after another, in the wrong order
#   moved      a domain has moved, then its old server, the platform or both go back
#   groups     a customer with a shared mailbox, lists, second domains, a catch-all and
#              imports of old mail: four restores, in both directions
# KEEP=1 leaves the environments running: target/test-recovery-NAME/.
# RECOVERY_NAME, _SUBNET (two numbers), _PORTS (three digits), _IMAGE_TAG and
# _POSTGRES_IMAGE (the whole name) allow a second one on this machine. The next part at the
# same time gets the next numbers.
set -euo pipefail
cd "$(dirname "$0")/.."
NAME="${RECOVERY_NAME:-test-recovery}" SUBNET="${RECOVERY_SUBNET:-10.230}" PORTS="${RECOVERY_PORTS:-280}"
TAG="${RECOVERY_IMAGE_TAG:-dev}"
at_once='' parts=()
for word in "$@"; do
  case "$word" in
    --at-once) at_once=yes ;;
    platform | node | both | faults | again | moved | groups) parts+=("$word") ;;
    *) sed -n '2,20p' "$0" >&2; exit 2 ;;
  esac
done
((${#parts[@]})) || parts=(platform node both faults again moved groups)
for image in platform admin-portal reseller-portal customer-portal; do
  docker image inspect "resellermail/$image:$TAG" >/dev/null 2>&1 ||
    { echo "resellermail/$image:$TAG is missing: scripts/build-images.sh" >&2; exit 1; }
done

remove() { # part
  local project="$NAME-$1" folder="target/$NAME-$1"
  docker rm -f "$project-razorpay" "$project-old-mail" >/dev/null 2>&1 || true
  [[ ! -s "$folder/.env" ]] || (cd "$folder" && docker compose --profile '*' down -v --remove-orphans >/dev/null 2>&1) || true
  # And the second machine of the part `again`.
  docker ps -aq --filter "label=com.docker.compose.project=$project-new" | xargs -r docker rm -fv >/dev/null 2>&1 || true
  docker volume ls -q --filter "label=com.docker.compose.project=$project-new" | xargs -r docker volume rm >/dev/null 2>&1 || true
  docker network ls -q --filter "label=com.docker.compose.project=$project-new" | xargs -r docker network rm >/dev/null 2>&1 || true
  # What is left of a run whose folder is gone.
  docker ps -aq --filter "label=com.docker.compose.project=$project" | xargs -r docker rm -fv >/dev/null 2>&1 || true
  docker volume ls -q --filter "label=com.docker.compose.project=$project" | xargs -r docker volume rm >/dev/null 2>&1 || true
  docker network ls -q --filter "label=com.docker.compose.project=$project" | xargs -r docker network rm >/dev/null 2>&1 || true
  rm -rf "$folder" "$folder-new"
}
one() { # part number
  local part="$1" project="$NAME-$1" folder="target/$NAME-$1" i=1 name
  local subnet="${SUBNET%.*}.$((${SUBNET#*.} + $2))" ports=$((PORTS + $2))
  remove "$part"
  # A folder of its own, because every script works with the .env beside it.
  mkdir -p "$folder/crates/payments"
  cp -a scripts infrastructure "$folder/"
  cp -a crates/payments/samples "$folder/crates/payments/"
  (
    umask 077
    {
      echo "COMPOSE_PROJECT_NAME=$project"
      echo "IMAGE_TAG=$TAG"
      [[ -z "${RECOVERY_POSTGRES_IMAGE:-}" ]] || echo "BACKUP_POSTGRES_IMAGE=$RECOVERY_POSTGRES_IMAGE"
      echo "DOCKER_SUBNET=$subnet"
      for name in ADMIN RESELLER CUSTOMER WEBMAIL API MAIL_ADMIN SMTPS IMAPS MAIL2_ADMIN SMTPS2 IMAPS2 MAILPIT STORAGE SUBMISSION SUBMISSION2; do
        printf 'DEV_%s_PORT=%s%02d\n' "$name" "$ports" "$i"
        i=$((i + 1))
      done
      # The old mail provider of the part `groups` is a container.
      echo "DEV_IMPORT_NETWORKS=10.0.0.0/8,172.16.0.0/12,192.168.0.0/16"
      echo "RAZORPAY_KEY_ID=rzp_test_simulated"
      echo "RAZORPAY_KEY_SECRET=only-for-tests-0123456789"
      echo "RAZORPAY_WEBHOOK_SECRET=only-for-tests-webhook-secret"
    } >"$folder/.env"
  )
  # The client for payments speaks only HTTPS. The copy of the billing worker trusts this one.
  (
    cd "$folder" && mkdir razorpay && cd razorpay
    key=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30)
    openssl req -x509 "${key[@]}" -subj "/CN=Test of recovery" -keyout ca.key -out ca.crt 2>/dev/null
    openssl req -x509 "${key[@]}" -subj "/CN=razorpay" -addext "subjectAltName=DNS:razorpay" \
      -addext "basicConstraints=critical,CA:FALSE" -CA ca.crt -CAkey ca.key -keyout razorpay.key -out razorpay.crt 2>/dev/null
    sed -i -e "s|^    command: \[\"resellermail-billing-worker\"\]|&\n    volumes: [\"$PWD/ca.crt:/razorpay.crt:ro\"]|" \
      -e 's|^      RM__RAZORPAY__KEY_ID: .*|&\n      RM__RAZORPAY__API_URL: https://razorpay:3103/v1\n      SSL_CERT_FILE: /razorpay.crt|' \
      ../infrastructure/compose/base.yml
    openssl req -x509 "${key[@]}" -subj "/CN=mail.old.test" -addext "subjectAltName=DNS:mail.old.test" \
      -addext "basicConstraints=critical,CA:FALSE" -CA ca.crt -CAkey ca.key -keyout old.key -out old.crt 2>/dev/null
    mkdir old && cat old.crt old.key >old/server.pem && chmod 755 old && chmod 644 old/server.pem
    sed -i -e "s|^    command: \[\"resellermail-import-worker\"\]|&\n    volumes: [\"$PWD/ca.crt:/old.crt:ro\"]|" \
      ../infrastructure/compose/base.yml
    sed -i -e 's|^      RM__IMPORTS__ALLOWED_NETWORKS: .*|&\n      RM__IMPORTS__EXTRA_CA_PATH: /old.crt|' \
      ../infrastructure/compose/dev.yml
  )
  local result=0
  (
    # From here the copy decides, not what this shell was given.
    unset COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_PROFILES
    cd "$folder"
    scripts/dev-up.sh --backup --nodes 2 >dev-up.log 2>&1 || {
      tail -30 dev-up.log
      # What ended with an error says why only in its own log.
      docker compose ps -a --status exited --format '{{.Service}} {{.ExitCode}}' | awk '$2 != 0 { print $1 }' |
        xargs -r docker compose logs --tail 20
      exit 1
    }
    docker run -d --name "$project-razorpay" --network "${project}_data" --network-alias razorpay --user 0 \
      -v "$PWD:/test:ro" --entrypoint node "resellermail/customer-portal:$TAG" \
      /test/scripts/portal-tests/billing/razorpay.mjs 0.0.0.0 3103 http://api:8000 /test/razorpay >/dev/null
    python3 scripts/test-recovery.py "$part" || {
      for name in $(docker compose config --services | grep '^backup-' | grep -vE 'storage|files'); do
        docker compose logs --timestamps --tail 25 "$name" | cut -c1-300
        docker compose exec -T "$name" ls -l --time-style=+%T /var/lib/pgbackrest || true
      done
      exit 1
    }
  ) || result=$?
  if [[ -n "${KEEP:-}" ]]; then echo "The environment stays: $folder"; else remove "$part"; fi
  return "$result"
}

failed=()
if [[ -n "$at_once" ]]; then
  declare -A running
  for i in "${!parts[@]}"; do
    one "${parts[$i]}" "$i" >"target/$NAME-${parts[$i]}.log" 2>&1 &
    running["${parts[$i]}"]=$!
  done
  for part in "${parts[@]}"; do
    wait "${running[$part]}" || failed+=("$part")
    sed "s/^/$part: /" "target/$NAME-$part.log"
  done
else
  for part in "${parts[@]}"; do
    echo "==> $part"
    one "$part" 0 || failed+=("$part")
  done
fi
((${#failed[@]} == 0)) || { echo "FAILED: ${failed[*]}" >&2; exit 1; }
echo "All parts passed: ${parts[*]}"
