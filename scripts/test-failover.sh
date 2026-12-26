#!/usr/bin/env bash
# What happens when one part fails: every part is killed, stopped or made to hang, while
# mail, sign-ins and jobs go on. Then it counts: nothing lost, nothing done twice, and which
# alarm came after how long. Everything is its own and removed.
#   scripts/test-failover.sh [PART...]      without names all of them, about two hours
#   database  redis  mail  mail-database  workers  api  front  storage  monitoring  machine
#   disk      full disks of both databases and of the mail server
#   tmp       a full /tmp in every container
#   provider  the email provider of the platform: away, slow, refuses one address, refuses all
#   dns       the DNS server that the mail servers ask, and Unbound as in production
#   twice     two APIs, and two of every worker
#   clock     a container whose clock is ten minutes wrong (needs libfaketime, see below)
#   events    what the monitoring worker never hears of
#   shutdown  how long every process needs to stop
#   upgrade   a new PostgreSQL with scripts/accept-database.sh, with and without a loss
#   restore-room  a restore on a disk that is too small, or gets full while the log is repeated
# KEEP=1 leaves the environment running, and the next call takes it: target/test-failover/.
# FAILOVER_NAME, _SUBNET (two numbers), _PORTS (three digits) and _IMAGE_TAG allow a second
# one on this machine. FAILOVER_FAKETIME names libfaketime.so.1; without it `clock` is left out.
# Needs root: the full disks are small file systems in files.
set -euo pipefail
cd "$(dirname "$0")/.."
NAME="${FAILOVER_NAME:-test-failover}" SUBNET="${FAILOVER_SUBNET:-10.240}" PORTS="${FAILOVER_PORTS:-290}"
TAG="${FAILOVER_IMAGE_TAG:-dev}"
known=(shutdown database redis mail mail-database workers api front provider dns twice clock events tmp disk
  storage monitoring restore-room upgrade machine)
parts=()
for word in "$@"; do
  [[ " ${known[*]} " == *" $word "* ]] || { sed -n '2,22p' "$0" >&2; exit 2; }
  parts+=("$word")
done
((${#parts[@]})) || parts=("${known[@]}")
for image in platform admin-portal reseller-portal customer-portal; do
  docker image inspect "resellermail/$image:$TAG" >/dev/null 2>&1 ||
    { echo "resellermail/$image:$TAG is missing: scripts/build-images.sh" >&2; exit 1; }
done
folder="target/$NAME"
small=(postgres mail-postgres stalwart-data)

remove() {
  local kind
  docker ps -aq --filter "label=com.docker.compose.project=$NAME-filler" | xargs -r docker rm -fv >/dev/null 2>&1 || true
  docker ps -aq --filter "label=com.docker.compose.project=$NAME" | xargs -r docker rm -fv >/dev/null 2>&1 || true
  for kind in volume network; do
    docker "$kind" ls -q --filter "label=com.docker.compose.project=$NAME" | xargs -r docker "$kind" rm >/dev/null 2>&1 || true
  done
  losetup -a | sed -n "s|^\(/dev/loop[0-9]*\):.*($PWD/$folder/disks/.*|\1|p" | xargs -r -n 1 losetup -d || true
  rm -rf "$folder"
}
make() {
  local name device i=1
  remove
  mkdir -p "$folder/disks"
  cp -a scripts infrastructure "$folder/"
  # What the outside got must survive the outside, and all of it.
  cat > "$folder/infrastructure/compose/failover.yml" <<'YAML'
services:
  mailpit:
    user: "0:0"
    environment: { MP_DATABASE: /mails/mailpit.db, MP_MAX_MESSAGES: "0" }
    volumes: ["mailpit:/mails"]
volumes:
  mailpit:
YAML
  # Disks that can be filled without filling that of this machine.
  for name in "${small[@]}"; do
    truncate -s 4000M "$folder/disks/$name"
    mkfs.ext4 -q -m 0 "$folder/disks/$name"
    device="$(losetup -f --show "$PWD/$folder/disks/$name")"
    docker volume create --label "com.docker.compose.project=$NAME" --label "com.docker.compose.volume=$name" \
      --opt type=ext4 --opt "device=$device" "${NAME}_$name" >/dev/null
  done
  # Docker copies the owner of a folder of the image only into a volume that is empty.
  for name in "${small[@]}"; do
    docker run --rm --user 0 --entrypoint rmdir -v "${NAME}_$name:/v" docker.io/library/postgres:18 /v/lost+found
  done
  (
    umask 077
    {
      echo "COMPOSE_PROJECT_NAME=$NAME"
      echo "IMAGE_TAG=$TAG"
      echo "DOCKER_SUBNET=$SUBNET"
      echo "DEV_GRAFANA=no"
      echo "COMPOSE_FILE=infrastructure/compose/base.yml:infrastructure/compose/dev.yml:infrastructure/compose/failover.yml"
      for name in ADMIN RESELLER CUSTOMER WEBMAIL API MAIL_ADMIN SMTPS IMAPS MAIL2_ADMIN SMTPS2 IMAPS2 MAILPIT \
        STORAGE SUBMISSION SUBMISSION2 PROMETHEUS ALERTMANAGER GRAFANA; do
        printf 'DEV_%s_PORT=%s%02d\n' "$name" "$PORTS" "$i"
        i=$((i + 1))
      done
    } >"$folder/.env"
  )
  # From here the copy decides, not what this shell was given.
  (cd "$folder" && scripts/dev-up.sh --backup --monitoring --nodes 2 >dev-up.log 2>&1) ||
    { tail -30 "$folder/dev-up.log" >&2; exit 1; }
}

unset COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_PROFILES
[[ "$(id -u)" == 0 ]] || { echo "Needs root." >&2; exit 1; }
if [[ -n "${KEEP:-}" && -s "$folder/ready" ]]; then
  cp -a scripts/. "$folder/scripts/"
else
  make
  date > "$folder/ready"
fi
result=0
(cd "$folder" && python3 scripts/test-failover.py "${parts[@]}") || result=$?
if [[ -n "${KEEP:-}" ]]; then echo "The environment stays: $folder"; else remove; fi
exit "$result"
