#!/usr/bin/env bash
# Checks properties of the running development environment: database
# isolation, readiness reporting, credential scope and clean logs.
# Briefly stops PostgreSQL, Redis and Stalwart.
set -euo pipefail
cd "$(dirname "$0")/.."
compose() { docker compose --env-file .env -f infrastructure/compose/dev.yml "$@"; }
value() { sed -n "s/^$1=//p" .env; }
fail() { echo "FAIL  $*" >&2; exit 1; }
pass() { echo "ok    $*"; }

api="http://$(compose port api 8000)"
mail="http://$(compose port stalwart 8080)"

try_db() { # role password database sql
  compose exec -T -e PGPASSWORD="$2" postgres \
    psql -h 127.0.0.1 -U "$1" -d "$3" -v ON_ERROR_STOP=1 -tAc "$4" 2>&1
}
app="$(value PLATFORM_APP_PASSWORD)" stalwart="$(value STALWART_DB_PASSWORD)"
try_db platform_app "$app" resellermail_platform 'SELECT 1' >/dev/null || fail "app role cannot connect"
out="$(try_db platform_app "$app" stalwart_mail_node01 'SELECT 1')" && fail "app role reached the Stalwart database"
grep -q 'permission denied for database' <<<"$out" || fail "unexpected refusal: $out"
out="$(try_db stalwart_node01 "$stalwart" resellermail_platform 'SELECT 1')" && fail "Stalwart role reached the platform database"
grep -q 'permission denied for database' <<<"$out" || fail "unexpected refusal: $out"
pass "databases are isolated in both directions"
out="$(try_db platform_app "$app" resellermail_platform 'CREATE TABLE identity.x (i int)')" && fail "app role can create tables"
grep -q 'permission denied' <<<"$out" || fail "unexpected refusal: $out"
pass "application role has no DDL rights"

jmap() { # method arguments
  curl -s --noproxy '*' -H "Authorization: Bearer $(value STALWART_API_KEY)" \
    -H 'Content-Type: application/json' "$mail/jmap/" \
    -d "{\"using\":[\"urn:ietf:params:jmap:core\",\"urn:stalwart:jmap\"],\"methodCalls\":[[\"$1\",$2,\"0\"]]}"
}
jmap x:Domain/query '{}' | grep -q '"ids"' || fail "control-plane key does not work"
jmap x:SystemSettings/get '{"ids":["singleton"]}' | grep -q '"forbidden"' || fail "key can read system settings"
domain="$(jmap x:Domain/query '{"filter":{"name":"platform.test"}}' | sed 's/.*"ids":\["\([^"]*\)".*/\1/')"
jmap x:Account/set "{\"create\":{\"a\":{\"@type\":\"User\",\"name\":\"evil\",\"domainId\":\"$domain\",\"roles\":{\"@type\":\"Admin\"}}}}" |
  grep -q '"forbidden"' || fail "key can create administrators"
pass "control-plane key cannot read settings or create administrators"
[[ -z "$(compose exec -T stalwart printenv STALWART_RECOVERY_ADMIN || true)" ]] || fail "recovery admin still active"
pass "recovery administrator is gone"

ready() { curl -s --noproxy '*' -m 10 -w ' %{http_code}' "$api/health/ready"; }
[[ "$(ready)" == *' 200' ]] || fail "not ready: $(ready)"
# Exactly these components must be down. Stalwart keeps its data on the same
# PostgreSQL server here, so it goes down with it.
for pair in postgres:mail_engine,postgres redis:redis stalwart:mail_engine; do
  service="${pair%%:*}" expected="${pair##*:}"
  compose stop -t 5 "$service" >/dev/null 2>&1
  report="$(ready)"
  compose up -d --wait "$service" >/dev/null 2>&1
  down="$(grep -oE '"(postgres|redis|mail_engine)":"down"' <<<"$report" | cut -d'"' -f2 | sort | paste -sd,)"
  [[ "$report" == *' 503' && "$down" == "$expected" ]] || fail "$service stopped, expected $expected down: $report"
  for _ in $(seq 20); do [[ "$(ready)" == *' 200' ]] && break; sleep 1; done
  pass "stopping $service reports exactly $expected down"
done
for _ in $(seq 20); do [[ "$(ready)" == *' 200' ]] && break; sleep 1; done
[[ "$(ready)" == *' 200' ]] || fail "did not recover: $(ready)"
pass "readiness recovers"

logs="$(compose logs --no-color 2>&1)"
while IFS='=' read -r name secret; do
  grep -qF -- "$secret" <<<"$logs" && fail "$name appears in the logs"
done < .env
grep -qF -- "$(value AUTH_ENCRYPTION_KEYS | cut -d: -f2)" <<<"$logs" && fail "encryption key appears in the logs"
grep -q 'live-test-' <<<"$logs" && fail "mailbox password appears in the logs"
# Passwords, access tokens, links and cookies of scripts/test-portal.mjs.
for pattern in orbit-lantern quartz-meadow 'eyJ[A-Za-z0-9_-]*\.' 'token=' 'rm_refresh=' 'otpauth:'; do
  grep -q -- "$pattern" <<<"$logs" && fail "\`$pattern\` appears in the logs"
done
pass "no secret from .env, no password, token or link in the logs"
echo "All environment checks passed."
