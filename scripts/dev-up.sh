#!/usr/bin/env bash
# Starts the development environment. Safe to run again at any time.
#   --build     rebuild the platform and portal images first
#   --nodes 2   start a second mail server, now and from now on
#   --monitoring  start Prometheus, alarms and charts, now and from now on
#   --backup    make backups, now and from now on. The storage is a container here,
#               unless .env has the BACKUP_S3_* settings of another one.
# A second environment on the same machine: docs/10-docker-deployment.md.
set -euo pipefail
cd "$(dirname "$0")/.."

build='' wanted_nodes='' monitoring='' backup=''
while (($#)); do
  case "$1" in
    --build) build=yes ;;
    --monitoring) monitoring=yes ;;
    --backup) backup=yes ;;
    --nodes) wanted_nodes="${2:-}"; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift || { echo "--nodes needs a number" >&2; exit 2; }
done

. scripts/lib.sh
# It would write settings of the development into those of a real system.
if production || [[ -e VERSION || -e images.lock ]]; then
  next=apply
  [[ -s .env ]] || next=install
  echo "This is a production system, and this script is for development only. Use: scripts/deploy.sh $next
Nothing was changed." >&2
  exit 1
fi
for tool in docker openssl python3 curl; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done

secret() { openssl rand -hex 24; }

# Adds what is missing and never changes a value that exists, so an older .env
# keeps working after an update.
touch .env
chmod 600 .env
# An editor may have left the last line open. The next setting would become part of it.
[[ -z "$(tail -c 1 .env)" ]] || echo >> .env
# Their names until 0.9.
sed -i 's/^DEV_SUBNET=/DOCKER_SUBNET=/; s/^DEV_IMAGE_TAG=/IMAGE_TAG=/' .env
change() { echo "$1=$2" | store .env; } # name value
add() { # name command...
  grep -q "^$1=" .env || { echo "==> New secret $1"; change "$1" "$("${@:2}")"; }
}
signing_key() { openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A; }
encryption_key() { echo "$1:$(openssl rand -base64 32)"; }
for name in POSTGRES_PASSWORD PLATFORM_OWNER_PASSWORD PLATFORM_APP_PASSWORD \
  STALWART_DB_PASSWORD MAIL_POSTGRES_PASSWORD REDIS_PASSWORD; do
  add "$name" secret
done
add AUTH_SIGNING_KEY signing_key
# Two different ones: the workers have that of emails, and only the API that of two-step
# sign-in. Emails that wait from before version 0.10 get the new one from the API.
add AUTH_ENCRYPTION_KEYS encryption_key dev1
add EMAILS_ENCRYPTION_KEYS encryption_key emails1
add IMPORTS_ENCRYPTION_KEYS encryption_key imports1
add MAILBOXES_ENCRYPTION_KEYS encryption_key mailboxes1
add WEBMAIL_SESSION_SECRET secret
add WEBMAIL_ADDON_KEY signing_key
add MAIL_REPORTS_TO echo reports@platform.test
# Somebody outside: here Mailpit.
add MAIL_POSTMASTER_TO echo operator@outside.test
add STALWART_HOSTNAME echo mail.localhost
add COMPOSE_FILE echo infrastructure/compose/base.yml:infrastructure/compose/dev.yml
IMAGE_TAG="$(setting IMAGE_TAG dev)" DOCKER_SUBNET="$(setting DOCKER_SUBNET 10.213)"
export IMAGE_TAG DOCKER_SUBNET

# Compose reads them from .env, so every script sees the same services.
add_profile() {
  local known; known="$(sed -n 's/^COMPOSE_PROFILES=//p' .env)"
  [[ ",$known," != *",$1,"* ]] || return 0
  change COMPOSE_PROFILES "${known:+$known,}$1"
}

nodes=(node01)
case "$wanted_nodes" in
  '' | 1 | 2) ;;
  *) echo "One or two mail servers, not $wanted_nodes" >&2; exit 2 ;;
esac
has_second="$(grep -c '^STALWART_NODE02_URL=.' .env || true)"
if [[ "$wanted_nodes" == 1 && "$has_second" != 0 ]]; then
  echo "The second mail server may hold mail, so it stays." >&2
  exit 1
fi
if [[ "$wanted_nodes" == 2 || "$has_second" != 0 ]]; then
  nodes+=(node02)
  add STALWART_NODE02_DB_PASSWORD secret
  add MAIL_POSTGRES2_PASSWORD secret
  add STALWART_NODE02_URL echo http://stalwart2:8080
  add STALWART_NODE02_HOSTNAME echo mail2.localhost
  add MAIL_NAMES_ZONE echo mailzone.test
  add_profile node02
fi
if [[ -n "$monitoring" ]] || grep -qE '^COMPOSE_PROFILES=(.*,)?monitoring(,|$)' .env; then
  monitoring=yes
  add_profile monitoring
  add ALERTS_SECRET secret
  add METRICS_DB_PASSWORD secret
  add MAIL_METRICS_DB_PASSWORD secret
  add GRAFANA_PASSWORD secret
  add PROMETHEUS_URL echo http://prometheus:9090
  # In reality a mail server that is not one of ours, see scripts/render-monitoring.py.
  add ALERT_EMAIL_TO echo alarms@platform.test
  add ALERT_EMAIL_FROM echo monitoring@platform.test
  add ALERT_EMAIL_HOST echo mailpit:1025
  add ALERT_EMAIL_TLS echo none
  if [[ "${#nodes[@]}" == 2 ]]; then
    add_profile monitoring-node02
    add MAIL2_METRICS_DB_PASSWORD secret
  fi
fi

# Every server is backed up on its own, with a passphrase of its own.
[[ -n "$backup" ]] || backup="$(sed -n 's/^BACKUP_LOG=on$/yes/p' .env)"
if [[ -n "$backup" ]]; then
  # At first all containers shared a password, and any could report for another.
  sed -i '/^BACKUP_REPORT_PASSWORD=/d; /^BACKUP_POSTGRES_IMAGE=.*:18-pgbackrest-2.60.2\(-[23]\)\?$/d' .env
  for name in REPORT_PASSWORD_PLATFORM REPORT_PASSWORD_FILES CIPHER_PLATFORM; do add "BACKUP_$name" secret; done
  for node in "${nodes[@]}"; do
    add "BACKUP_REPORT_PASSWORD_${node^^}" secret
    add "BACKUP_CIPHER_${node^^}" secret
  done
  if ! grep -q '^BACKUP_S3_ENDPOINT=.' .env; then
    add BACKUP_S3_ENDPOINT echo storage.platform.test:7070
    add BACKUP_S3_REGION echo us-east-1
    add BACKUP_S3_BUCKET echo backups
    add BACKUP_S3_KEY_ID echo platform-backup
    add BACKUP_S3_KEY_SECRET secret
    add BACKUP_S3_CA_FILE echo ../../.certificates/storage/ca.crt
    add BACKUP_STORAGE_OWNER_SECRET secret
    add_profile backup-storage
  fi
  add BACKUP_POSTGRES_IMAGE echo resellermail/postgres:18-pgbackrest-2.60.2-4
  add_profile backup
  [[ "${#nodes[@]}" == 1 ]] || add_profile backup-node02
fi

# Starting everything would open a restored mail server before anybody compared it.
if [[ "$(setting BACKED_UP_SERVERS '')" == *platform* ]]; then
  compose up -d --no-deps --wait postgres >/dev/null
  restored="$(compose exec -T postgres psql -XAtq -U postgres -d resellermail_platform \
    -c "SELECT array_to_string(infrastructure.recovery_needed(), ', ')")"
  if [[ -n "$restored" ]]; then
    echo "Restored: $restored. First run scripts/after-restore.sh" >&2
    exit 1
  fi
fi

echo "==> Images"
exists() { docker image inspect "$1" >/dev/null 2>&1; }
exists resellermail/stalwart:1.3.2-agpl || scripts/build-images.sh stalwart
exists resellermail/webmail:1.25.1 || scripts/build-images.sh webmail
if [[ -n "$monitoring" ]]; then
  exists resellermail/monitoring:3.17.0-2 || scripts/build-images.sh monitoring
  # Only for looking at charts: all alarms work without it.
  grafana=docker.io/grafana/grafana:13.4.1
  if exists "$grafana" || { [[ "$(setting DEV_GRAFANA yes)" == yes ]] && docker pull -q "$grafana"; }; then
    add_profile grafana
  else
    echo "Grafana cannot be had, so there are no charts. Everything else works."
  fi
fi
if [[ -n "$build" ]] || ! exists "resellermail/platform:$IMAGE_TAG"; then
  scripts/build-images.sh platform
fi
if [[ -n "$build" ]] || ! exists "resellermail/customer-portal:$IMAGE_TAG"; then
  scripts/build-images.sh portal
fi
if [[ -n "$backup" ]]; then
  exists "$(setting BACKUP_POSTGRES_IMAGE '')" && [[ -z "$build" ]] && exists "resellermail/backup-files:$IMAGE_TAG" ||
    scripts/build-images.sh backup
  # In production this is made on another machine, and only the public half comes here.
  if ! grep -q '^BACKUP_AGE_RECIPIENT=.' .env; then
    (umask 077; docker run --rm --network none --entrypoint age-keygen "resellermail/backup-files:$IMAGE_TAG" > .env.backup-key 2>/dev/null)
    change BACKUP_AGE_RECIPIENT "$(sed -n 's/^# public key: //p' .env.backup-key)"
  fi
  # Last, so that a start that was cut off begins here again.
  add BACKUP_LOG echo on
fi

# Until version 0.8 one PostgreSQL held everything.
scripts/split-mail-databases.sh "${nodes[@]}"

# All keys are issued together. An environment from before a key existed, or with
# an older setup of the mail node (mail_setup in lib.sh), gets a new set; its mail data is
# not touched.
incomplete=()
curve=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650)
authority() {
  [[ -s ca.crt ]] || openssl req -x509 "${curve[@]}" -subj "/CN=ResellerMail development" \
    -keyout ca.key -out ca.crt 2>/dev/null
}
for node in "${nodes[@]}"; do
  prefix=STALWART
  [[ "$node" == node01 ]] || prefix="STALWART_${node^^}"
  keys="$(grep -cE "^${prefix}_(API|QUEUE|MONITOR|REPORTS)_KEY=." .env || true)"
  [[ "$keys" == 4 ]] && grep -qx "${prefix}_SETUP=$(mail_setup_wanted)" .env || incomplete+=("$node")
done
if ((${#incomplete[@]})); then
  echo "==> Setting up mail servers: ${incomplete[*]}"
  mapfile -t services < <(for node in "${nodes[@]}"; do mail_service "$node"; done)
  # Without the variable the container is recreated and the administrator gone.
  # Must also happen when a step fails; if it cannot, the server is stopped.
  end_recovery() {
    unset STALWART_RECOVERY_ADMIN STALWART_RECOVERY_PASSWORD
    rm -f .env.new
    compose up -d --wait "${services[@]}" || { compose stop "${services[@]}"; return 1; }
  }
  trap end_recovery EXIT
  # Containers that stay while Compose changes their networks lose their names in
  # them. The volumes with all data are kept.
  compose down --remove-orphans
  recovery_password="$(secret)"
  export STALWART_RECOVERY_ADMIN="recovery:$recovery_password"
  compose up -d --wait "${services[@]}"
  export STALWART_RECOVERY_PASSWORD="$recovery_password"

  restart_node() {
    compose restart "$(mail_service "$1")"
    compose up -d --wait "$(mail_service "$1")"
  }
  psql_as_admin() {
    compose exec -T -e MAIL_NODE -e MAIL_NODE_PASSWORD "$(mail_database "$MAIL_NODE")" psql -U postgres "$@"
  }
  export -f compose number_of mail_service mail_database restart_node psql_as_admin
  # As in production: each server has one for its own name and for the permanent
  # names of all domains, because a domain can move to it.
  certificates() {
    (
      umask 077
      mkdir -p .certificates
      zone="$(setting MAIL_NAMES_ZONE '')"
      cd .certificates
      authority
      for name in "node01 mail.platform.test" "node02 node02.platform.test"; do
        read -r node host <<<"$name"
        [[ -s "$node.crt" ]] || openssl req -x509 "${curve[@]}" -subj "/CN=$host" \
          -addext "subjectAltName=DNS:$host,DNS:*.$zone" \
          -addext "basicConstraints=critical,CA:FALSE" \
          -CA ca.crt -CAkey ca.key -keyout "$node.key" -out "$node.crt" 2>/dev/null
      done
    )
  }
  {
    echo "node01 http://$(compose port stalwart 8080) mail.platform.test $DOCKER_SUBNET.2.11 http://stalwart:8080"
    if [[ "${#nodes[@]}" == 2 ]]; then
      echo "node02 http://$(compose port stalwart2 8080) node02.platform.test $DOCKER_SUBNET.2.12 http://stalwart2:8080"
      export DEV_DNS="$DOCKER_SUBNET.2.53" MAIL_CERTIFICATES=.certificates MAIL_AUTHORITY=.certificates/ca.crt
      certificates
    fi
  } > .mail-nodes
  # Never banned: our processes, and this machine, whose tests fail to sign in on
  # purpose.
  MAIL_TRUSTED="$DOCKER_SUBNET.1.0/24 $DOCKER_SUBNET.2.1 $DOCKER_SUBNET.3.1" \
    MAIL_MOVE_FROM="$DOCKER_SUBNET.1.0/24" MAIL_RESTART=restart_node MAIL_PSQL=psql_as_admin \
    MAIL_EVENTS_URL=http://monitoring-worker:8000 MAIL_GATEWAY="$DOCKER_SUBNET.6.253" STALWART_PEER_CERTIFICATES=any DEV_RELAY=mailpit:1025 \
    scripts/add-node.sh "${incomplete[@]}"
  for node in "${incomplete[@]}"; do
    name=STALWART_SETUP
    [[ "$node" == node01 ]] || name="STALWART_${node^^}_SETUP"
    change "$name" "$(mail_setup_wanted)"
  done
  trap - EXIT
  end_recovery
fi

if [[ -n "$monitoring" ]]; then
  echo "==> Settings of the monitoring"
  scripts/render-monitoring.py
  metrics_role() { # service password
    compose up -d --wait "$1"
    METRICS_PASSWORD="$(setting "$2" '')" compose exec -T -e METRICS_PASSWORD "$1" \
      psql -U postgres -q < infrastructure/postgres/monitoring.sql
  }
  # Before the exporters: they would report a database that is down.
  metrics_role postgres METRICS_DB_PASSWORD
  metrics_role mail-postgres MAIL_METRICS_DB_PASSWORD
  [[ "${#nodes[@]}" == 1 ]] || metrics_role mail-postgres2 MAIL2_METRICS_DB_PASSWORD
fi
profiles="$(setting COMPOSE_PROFILES '')"
if [[ ",$profiles," == *,backup-storage,* ]]; then
  echo "==> Backup storage"
  (
    umask 077
    mkdir -p .certificates/storage
    cd .certificates/storage
    authority
    # The containers that read it have other users.
    chmod 644 ca.crt
    [[ -s storage.crt ]] || openssl req -x509 "${curve[@]}" -subj "/CN=storage.platform.test" \
      -addext "subjectAltName=DNS:storage.platform.test" -addext "basicConstraints=critical,CA:FALSE" \
      -CA ca.crt -CAkey ca.key -keyout storage.key -out storage.crt 2>/dev/null
  )
  compose up -d --wait backup-storage
  infrastructure/backup/dev-storage.sh
fi

echo "==> Starting services"
# A container that runs keeps the files with which it was started, also after an update.
for service in mail-dns-records mail-dns webmail-gateway; do
  id="$(compose ps -q "$service" 2>/dev/null || true)"
  [[ -n "$id" ]] || continue
  mapfile -t mounted < <(docker inspect -f '{{.State.StartedAt}}{{range .Mounts}}{{if eq .Type "bind"}}
{{.Source}}{{end}}{{end}}' "$id")
  newer="$(find "${mounted[@]:1}" -type f -newermt "${mounted[0]}")"
  [[ -z "$newer" ]] || compose restart "$service"
done
# `migrate` runs as a dependency of the others. Naming it here would make
# --wait fail, because that treats every exited container as an error.
mapfile -t services < <(compose config --services | grep -vx migrate)
compose up -d --wait --remove-orphans "${services[@]}"
if [[ -n "$backup" ]]; then
  scripts/backup-reporters.sh
  # From now on an empty volume is an accident for these. See database.sh.
  # Without spaces, because cargo reads .env too.
  backed_up="$(IFS=,; echo "platform,${nodes[*]}")"
  if [[ "$(setting BACKED_UP_SERVERS '')" != "$backed_up" ]]; then
    change BACKED_UP_SERVERS "$backed_up"
    compose up -d --wait "${services[@]}"
  fi
  backup_note="Backups          docker compose logs backup-platform"
else
  backup_note="Backups          none. What is lost stays lost. Start them with scripts/dev-up.sh --backup"
fi

if [[ -n "$monitoring" ]]; then
  # They read their settings again. A mistake there is only in their log.
  reload_monitoring
fi

cat <<EOF

Ready.
  Admin portal     http://localhost:$(compose port admin-portal 3000 | sed "s/.*://")
  Reseller portal  http://localhost:$(compose port reseller-portal 3000 | sed "s/.*://")
  Customer portal  http://localhost:$(compose port customer-portal 3000 | sed "s/.*://")
  Webmail          http://webmail.localhost:$(compose port proxy 8080 | sed "s/.*://")
  Emails           http://$(compose port mailpit 8025)
  API health       http://$(compose port api 8000)/health/ready
  OpenAPI          http://$(compose port api 8000)/api/v1/openapi.json
  $backup_note
EOF
if [[ -n "$monitoring" ]]; then
  cat <<EOF
  Prometheus       http://$(compose port prometheus 9090)
  Alarms           http://$(compose port alertmanager 9093)
EOF
  grep -qE '^COMPOSE_PROFILES=(.*,)?grafana(,|$)' .env &&
    echo "  Charts           http://$(compose port grafana 3000)  (admin, GRAFANA_PASSWORD in .env)"
fi

# Known since the monitoring worker runs. In reality an administrator enters the
# address and lets the server take domains.
address=11
for node in "${nodes[@]}"; do
  for _ in $(seq 60); do
    known="$(compose exec -T postgres psql -U postgres -d resellermail_platform -qtAc \
      "UPDATE infrastructure.mail_nodes SET ipv4 = coalesce(ipv4, '$DOCKER_SUBNET.2.$address'),
         status = CASE WHEN status = 'new' AND ipv4 IS NULL THEN 'active' ELSE status END
       WHERE name = '$node' RETURNING 1")"
    [[ -z "$known" ]] || break
    sleep 1
  done
  [[ -n "$known" ]] || { echo "The platform does not know the mail server $node" >&2; exit 1; }
  address=$((address + 1))
done

admins="$(compose exec -T postgres psql -U postgres -d resellermail_platform -tAc \
  "SELECT count(*) FROM identity.user_roles WHERE role = 'SUPER_ADMIN'")"
if [[ "$admins" == 0 ]]; then
  cat <<'EOF'

There is no administrator yet. Create one; it prints a link to set the password:
  docker compose exec api resellermail-api create-admin you@example.com
EOF
fi
