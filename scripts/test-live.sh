#!/usr/bin/env bash
# Runs the tests with real mail against the development environment.
set -euo pipefail
cd "$(dirname "$0")/.."
compose() { docker compose --env-file .env -f infrastructure/compose/dev.yml "$@"; }
host_port() { compose port stalwart "$1" | sed 's/.*://'; }

LIVE_MAIL_URL="http://127.0.0.1:$(host_port 8080)"
LIVE_SMTPS_PORT="$(host_port 465)"
LIVE_IMAP_PORT="$(host_port 993)"
LIVE_MAILPIT_URL="http://127.0.0.1:$(compose port mailpit 8025 | sed 's/.*://')"
key() { sed -n "s/^STALWART_$1_KEY=//p" .env; }
LIVE_MAIL_API_KEY="$(key API)" LIVE_MAIL_QUEUE_KEY="$(key QUEUE)" LIVE_MAIL_MONITOR_KEY="$(key MONITOR)"
export LIVE_MAIL_URL LIVE_SMTPS_PORT LIVE_IMAP_PORT LIVE_MAILPIT_URL \
  LIVE_MAIL_API_KEY LIVE_MAIL_QUEUE_KEY LIVE_MAIL_MONITOR_KEY
# Whatever happens, outside mail is accepted again afterwards.
trap 'curl -sf --noproxy "*" -X PUT -d "{}" "$LIVE_MAILPIT_URL/api/v1/chaos" >/dev/null' EXIT
cargo test --locked -p resellermail-mail-engine --test live -- --ignored --nocapture
