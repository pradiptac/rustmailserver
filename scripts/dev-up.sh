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

if [[ ! -f .env ]]; then
  echo "==> Creating .env with random secrets"
  (
    umask 077
    for name in POSTGRES_PASSWORD PLATFORM_OWNER_PASSWORD PLATFORM_APP_PASSWORD \
      STALWART_DB_PASSWORD REDIS_PASSWORD; do
      echo "$name=$(secret)"
    done > .env
  )
fi

echo "==> Images"
exists() { docker image inspect "$1" >/dev/null 2>&1; }
exists resellermail/stalwart:1.3.2-agpl || scripts/build-images.sh stalwart
if [[ "${1:-}" == "--build" ]] || ! exists resellermail/platform:dev; then
  scripts/build-images.sh platform
fi
if [[ "${1:-}" == "--build" ]] || ! exists resellermail/admin-portal:dev; then
  scripts/build-images.sh portal
fi

if ! grep -q '^STALWART_API_KEY=' .env; then
  echo "==> Bootstrapping the mail node"
  recovery_password="$(secret)"
  export STALWART_RECOVERY_ADMIN="recovery:$recovery_password"
  compose up -d --wait postgres stalwart
  port="$(compose port stalwart 8080)"
  export STALWART_URL="http://$port" STALWART_RECOVERY_PASSWORD="$recovery_password"

  python3 scripts/stalwart_bootstrap.py init
  # The server leaves bootstrap mode only when it restarts.
  compose restart stalwart
  compose up -d --wait stalwart
  key="$(python3 scripts/stalwart_bootstrap.py create-key)"
  (umask 077; echo "STALWART_API_KEY=$key" >> .env)
  # The next `up` recreates the container without the recovery administrator.
  unset STALWART_RECOVERY_ADMIN STALWART_RECOVERY_PASSWORD
fi

echo "==> Starting services"
# `migrate` runs as a dependency of the others. Naming it here would make
# --wait fail, because that treats every exited container as an error.
mapfile -t services < <(compose config --services | grep -vx migrate)
compose up -d --wait --remove-orphans "${services[@]}"

cat <<EOF

Ready.
  Admin portal  http://$(compose port admin-portal 3000)
  API health    http://$(compose port api 8000)/health/ready
  OpenAPI       http://$(compose port api 8000)/api/v1/openapi.json
EOF
