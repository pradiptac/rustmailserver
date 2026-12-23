#!/usr/bin/env bash
# Starts the development environment. Safe to run again at any time.
#   --build   rebuild the platform and portal images first
set -euo pipefail
cd "$(dirname "$0")/.."

for tool in docker openssl python3; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done

compose() { docker compose --env-file .env -f infrastructure/compose/dev.yml "$@"; }
secret() { openssl rand -hex 24; }

# Adds what is missing and never changes a value that exists, so an older .env
# keeps working after an update.
touch .env
chmod 600 .env
add() { # name command...
  grep -q "^$1=" .env || { echo "==> New secret $1"; echo "$1=$("${@:2}")" >> .env; }
}
signing_key() { openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A; }
encryption_key() { echo "dev1:$(openssl rand -base64 32)"; }
for name in POSTGRES_PASSWORD PLATFORM_OWNER_PASSWORD PLATFORM_APP_PASSWORD \
  STALWART_DB_PASSWORD REDIS_PASSWORD; do
  add "$name" secret
done
add AUTH_SIGNING_KEY signing_key
add AUTH_ENCRYPTION_KEYS encryption_key
add WEBMAIL_SESSION_SECRET secret
# From the shell or .env, as Compose does it.
setting() { # name default
  local stored; stored="$(sed -n "s/^$1=//p" .env)"
  echo "${!1:-${stored:-$2}}"
}
DEV_IMAGE_TAG="$(setting DEV_IMAGE_TAG dev)" DEV_SUBNET="$(setting DEV_SUBNET 10.213)"
export DEV_IMAGE_TAG DEV_SUBNET

echo "==> Images"
exists() { docker image inspect "$1" >/dev/null 2>&1; }
exists resellermail/stalwart:1.3.2-agpl || scripts/build-images.sh stalwart
exists resellermail/webmail:1.25.1 || scripts/build-images.sh webmail
if [[ "${1:-}" == "--build" ]] || ! exists "resellermail/platform:$DEV_IMAGE_TAG"; then
  scripts/build-images.sh platform
fi
if [[ "${1:-}" == "--build" ]] || ! exists "resellermail/customer-portal:$DEV_IMAGE_TAG"; then
  scripts/build-images.sh portal
fi

# All keys are issued together. An environment from before a key existed, or with
# an older setup of the mail node, gets a new set; its mail data is not touched.
# Raise the number when stalwart_bootstrap.py sets something new.
mail_setup=3
mail_keys="$(grep -cE '^STALWART_(API|QUEUE|MONITOR)_KEY=.' .env || true)"
if [[ "$mail_keys" != 3 ]] || ! grep -qx "STALWART_SETUP=$mail_setup" .env; then
  echo "==> Setting up the mail node"
  # Without the variable the container is recreated and the administrator gone.
  # Must also happen when a step fails; if it cannot, the server is stopped.
  end_recovery() {
    unset STALWART_RECOVERY_ADMIN STALWART_RECOVERY_PASSWORD
    rm -f .env.new
    compose up -d --wait stalwart || { compose stop stalwart; return 1; }
  }
  trap end_recovery EXIT
  # Containers that stay while Compose changes their networks lose their names in
  # them. The volumes with all data are kept.
  compose down --remove-orphans
  recovery_password="$(secret)"
  export STALWART_RECOVERY_ADMIN="recovery:$recovery_password"
  compose up -d --wait postgres stalwart
  port="$(compose port stalwart 8080)"
  export STALWART_URL="http://$port" STALWART_RECOVERY_PASSWORD="$recovery_password"

  python3 scripts/stalwart_bootstrap.py init
  # The server leaves bootstrap mode only when it restarts.
  compose restart stalwart
  compose up -d --wait stalwart
  python3 scripts/stalwart_bootstrap.py relay mailpit:1025
  python3 scripts/stalwart_bootstrap.py limits
  # Our processes, and this machine, whose tests fail to sign in on purpose.
  python3 scripts/stalwart_bootstrap.py bans \
    "$DEV_SUBNET.1.0/24" "$DEV_SUBNET.2.1" "$DEV_SUBNET.3.1"
  keys="$(python3 scripts/stalwart_bootstrap.py create-keys)"
  # Replaced in one step: an interrupted run leaves an incomplete set, which
  # the next run renews.
  (
    umask 077
    {
      grep -vE '^STALWART_((API|QUEUE|MONITOR)_KEY|SETUP)=' .env
      echo "$keys"
      echo "STALWART_SETUP=$mail_setup"
    } > .env.new
  )
  mv .env.new .env
  trap - EXIT
  end_recovery
fi

echo "==> Starting services"
# `migrate` runs as a dependency of the others. Naming it here would make
# --wait fail, because that treats every exited container as an error.
mapfile -t services < <(compose config --services | grep -vx migrate)
compose up -d --wait --remove-orphans "${services[@]}"

cat <<EOF

Ready.
  Admin portal     http://localhost:$(compose port admin-portal 3000 | sed "s/.*://")
  Reseller portal  http://localhost:$(compose port reseller-portal 3000 | sed "s/.*://")
  Customer portal  http://localhost:$(compose port customer-portal 3000 | sed "s/.*://")
  Webmail          http://webmail.localhost:$(compose port proxy 8080 | sed "s/.*://")
  Emails           http://$(compose port mailpit 8025)
  API health       http://$(compose port api 8000)/health/ready
  OpenAPI          http://$(compose port api 8000)/api/v1/openapi.json
EOF

admins="$(compose exec -T postgres psql -U postgres -d resellermail_platform -tAc \
  "SELECT count(*) FROM identity.user_roles WHERE role = 'SUPER_ADMIN'")"
if [[ "$admins" == 0 ]]; then
  cat <<'EOF'

There is no administrator yet. Create one; it prints a link to set the password:
  docker compose --env-file .env -f infrastructure/compose/dev.yml exec api resellermail-api create-admin you@example.com
EOF
fi
