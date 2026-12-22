#!/usr/bin/env bash
# Runs the mail lifecycle test against the development environment.
set -euo pipefail
cd "$(dirname "$0")/.."
compose() { docker compose --env-file .env -f infrastructure/compose/dev.yml "$@"; }
host_port() { compose port stalwart "$1" | sed 's/.*://'; }

LIVE_MAIL_URL="http://127.0.0.1:$(host_port 8080)"
LIVE_SMTPS_PORT="$(host_port 465)"
LIVE_IMAP_PORT="$(host_port 993)"
LIVE_MAIL_API_KEY="$(sed -n 's/^STALWART_API_KEY=//p' .env)"
export LIVE_MAIL_URL LIVE_SMTPS_PORT LIVE_IMAP_PORT LIVE_MAIL_API_KEY
exec cargo test --locked -p resellermail-mail-engine --test live -- --ignored --nocapture
