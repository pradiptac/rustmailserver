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

jmap() { # key method arguments
  curl -s --noproxy '*' -H "Authorization: Bearer $(value "STALWART_$1_KEY")" \
    -H 'Content-Type: application/json' "$mail/jmap/" \
    -d "{\"using\":[\"urn:ietf:params:jmap:core\",\"urn:ietf:params:jmap:mail\",\"urn:stalwart:jmap\"],\"methodCalls\":[[\"$2\",$3,\"0\"]]}"
}
allowed() { jmap "$1" "$2" "$3" | grep -q "\[\[\"$2\"" || fail "$1 key cannot call $2"; }
refused() { jmap "$1" "$2" "$3" | grep -q '"forbidden"' || fail "$1 key can call $2"; }
first_id() { sed 's/.*"ids":\["\([^"]*\)".*/\1/'; }

allowed API x:Domain/query '{}'
allowed API x:MailingList/query '{}'
for key in API QUEUE MONITOR; do refused "$key" x:SystemSettings/get '{"ids":["singleton"]}'; done
domain="$(jmap API x:Domain/query '{"filter":{"name":"platform.test"}}' | first_id)"
refused API x:Account/set "{\"create\":{\"a\":{\"@type\":\"User\",\"name\":\"evil\",\"domainId\":\"$domain\",\"roles\":{\"@type\":\"Admin\"}}}}"
pass "no mail key reads settings, provisioning cannot create administrators"

# Whoever may "get" queued messages can also download their content, so only
# one key may, and it can do nothing else. The monitoring key may count.
allowed QUEUE x:QueuedMessage/get '{"ids":[]}'
allowed MONITOR x:QueuedMessage/query '{}'
for key in API MONITOR; do refused "$key" x:QueuedMessage/get '{"ids":[]}'; done
refused MONITOR x:QueuedMessage/set '{"destroy":["a"]}'
for key in QUEUE MONITOR; do
  for object in Domain Account MailingList MailRule ApiKey; do refused "$key" "x:$object/query" '{}'; done
  refused "$key" Mailbox/get '{"ids":null}'
done
pass "queue and monitoring keys reach only the queue; monitoring cannot read an entry"

name="probe$RANDOM"
jmap API x:Account/set "{\"create\":{\"a\":{\"@type\":\"User\",\"name\":\"$name\",\"domainId\":\"$domain\",\"roles\":{\"@type\":\"User\"}}}}" >/dev/null
account="$(jmap API x:Account/query "{\"filter\":{\"name\":\"$name\",\"domainId\":\"$domain\"}}" | first_id)"
mailbox="$(jmap API Mailbox/get "{\"accountId\":\"$account\",\"ids\":null}")"
rules="$(jmap API x:MailRule/get "{\"accountId\":\"$account\",\"ids\":null}")"
jmap API x:Account/set "{\"destroy\":[\"$account\"]}" | grep -q '"destroyed"' || fail "probe account not removed"
for answer in "$mailbox" "$rules"; do
  grep -qE '"(forbidden|accountNotFound)"' <<<"$answer" || fail "provisioning key opens a mailbox: $answer"
done
pass "provisioning key cannot open a customer's mailbox or its rules"

# Each process has its own key and no other. Looks at everything Docker passes
# to the containers, not only at the names we expect.
declare -A passed
for service in $(compose config --services | grep -vx migrate); do
  passed[$service]="$(docker inspect "$(compose ps -q "$service")")" || fail "cannot inspect $service"
done
for key in API QUEUE MONITOR; do [[ -n "$(value "STALWART_${key}_KEY")" ]] || fail "no $key key"; done
holds() { [[ "${passed[$1]}" == *"$(value "STALWART_$2_KEY")"* ]]; }
for pair in provisioning-worker:API api:QUEUE monitoring-worker:MONITOR; do
  service="${pair%%:*}" own="${pair##*:}"
  holds "$service" "$own" || fail "$service lacks its key"
  for other in "${!passed[@]}"; do
    [[ "$other" != "$service" ]] || continue
    ! holds "$other" "$own" || fail "$other holds the key of $service"
  done
done
pass "each mail key is held by one process; the API has none for provisioning"
# These secrets are optional.
for pair in billing-worker:RAZORPAY_KEY_SECRET api:RAZORPAY_WEBHOOK_SECRET \
  provisioning-worker:MAIL_NAMES_CLOUDFLARE_TOKEN; do
  service="${pair%%:*}" secret="$(value "${pair##*:}")"
  [[ -n "$secret" ]] || continue
  for other in "${!passed[@]}"; do
    if [[ "$other" == "$service" ]]; then
      [[ "${passed[$other]}" == *"$secret"* ]] || fail "$service lacks ${pair##*:}"
    else
      [[ "${passed[$other]}" != *"$secret"* ]] || fail "$other holds ${pair##*:}"
    fi
  done
done
pass "the key of Razorpay is held by the billing worker only, the webhook secret by the API only"
for other in "${!passed[@]}"; do
  [[ "$other" == webmail || "${passed[$other]}" != *"$(value WEBMAIL_SESSION_SECRET)"* ]] \
    || fail "$other holds the secret of the webmail"
done
pass "the secret of the webmail sessions is held by the webmail only"

# Whoever reaches this port can claim any address as that of the client.
reaches() { # service
  compose exec -T "$1" curl -s -o /dev/null -m 3 "http://$mail_ip:8080/healthz/live"
}
for service in api provisioning-worker monitoring-worker billing-worker notification-worker usage-worker; do
  mail_ip="" state=closed
  # By address: a name that is not found says little about the way there.
  for mail_ip in $(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' \
    "$(compose ps -q stalwart)"); do
    reaches "$service" && state=open
  done
  case "$service" in
    api | provisioning-worker | monitoring-worker) wanted=open ;;
    *) wanted=closed ;;
  esac
  [[ "$state" == "$wanted" ]] || fail "the way from $service to the mail server is $state"
done
pass "of our processes, only those with a mail key reach the HTTP port of the mail server"
for service in webmail proxy; do
  state="$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}} {{.HostConfig.CapDrop}} {{.Config.User}} {{range .Mounts}}{{.Destination}}={{.RW}} {{end}}' \
    "$(compose ps -q "$service")")"
  [[ "$state" == "true [ALL] "* && "$state" != *docker.sock* ]] || fail "$service: $state"
  [[ "$(compose exec -T "$service" id -u)" != 0 ]] || fail "$service runs as root"
done
pass "webmail and proxy run read-only, without root, capabilities or a way to Docker"
[[ -z "$(compose exec -T stalwart printenv STALWART_RECOVERY_ADMIN || true)" ]] || fail "recovery admin still active"
pass "recovery administrator is gone"

ready() { curl -s --noproxy '*' -m 10 -w ' %{http_code}' "$api/health/ready"; }
[[ "$(ready)" == *' 200' ]] || fail "not ready: $(ready)"
# Exactly this component must be down.
for service in postgres redis; do
  compose stop -t 5 "$service" >/dev/null 2>&1
  report="$(ready)"
  compose up -d --wait "$service" >/dev/null 2>&1
  down="$(grep -oE '"(postgres|redis)":"down"' <<<"$report" | cut -d'"' -f2 | sort | paste -sd,)"
  [[ "$report" == *' 503' && "$down" == "$service" ]] || fail "$service stopped, expected only it down: $report"
  for _ in $(seq 20); do [[ "$(ready)" == *' 200' ]] && break; sleep 1; done
  pass "stopping $service reports exactly $service down"
done
# One mail server of several must not take the platform with it.
compose stop -t 5 stalwart >/dev/null 2>&1
report="$(ready)"
compose up -d --wait stalwart >/dev/null 2>&1
[[ "$report" == *' 200' ]] || fail "stopping the mail server made the API unready: $report"
pass "the API stays ready without the mail server"
for _ in $(seq 20); do [[ "$(ready)" == *' 200' ]] && break; sleep 1; done
[[ "$(ready)" == *' 200' ]] || fail "did not recover: $(ready)"
pass "readiness recovers"

logs="$(compose logs --no-color 2>&1)"
while IFS='=' read -r name secret; do
  [[ "$name" == STALWART_SETUP || "$name" == DEV_* ]] && continue # no secrets
  [[ -n "$secret" ]] || continue
  grep -qF -- "$secret" <<<"$logs" && fail "$name appears in the logs"
done < .env
grep -qF -- "$(value AUTH_ENCRYPTION_KEYS | cut -d: -f2)" <<<"$logs" && fail "encryption key appears in the logs"
grep -q 'live-test-' <<<"$logs" && fail "mailbox password appears in the logs"
# Passwords, access tokens, links and cookies of scripts/test-portal.mjs and
# scripts/test-mailboxes.py and scripts/test-webmail.mjs.
for pattern in orbit-lantern quartz-meadow harbor-copper 'argon2id' 'eyJ[A-Za-z0-9_-]*\.' 'token=' 'rm_refresh=' 'otpauth:'; do
  grep -q -- "$pattern" <<<"$logs" && fail "\`$pattern\` appears in the logs"
done
pass "no secret from .env, no password, token or link in the logs"
echo "All environment checks passed."
