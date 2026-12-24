#!/usr/bin/env bash
# Checks properties of the running development environment: database
# isolation, readiness reporting, credential scope and clean logs, with one mail
# server or two. Briefly stops PostgreSQL, Redis and Stalwart.
set -euo pipefail
cd "$(dirname "$0")/.."
compose() { docker compose --env-file .env -f infrastructure/compose/dev.yml "$@"; }
value() { sed -n "s/^$1=//p" .env; }
fail() { echo "FAIL  $*" >&2; exit 1; }
pass() { echo "ok    $*"; }

api="http://$(compose port api 8000)"
mail="http://$(compose port stalwart 8080)"

try_db() { # server role password database sql
  compose exec -T -e PGPASSWORD="$3" "$1" \
    psql -h 127.0.0.1 -U "$2" -d "$4" -v ON_ERROR_STOP=1 -tAc "$5" 2>&1
}
app="$(value PLATFORM_APP_PASSWORD)" stalwart="$(value STALWART_DB_PASSWORD)"
two=""
[[ -z "$(value STALWART_NODE02_URL)" ]] || two=yes
try_db postgres platform_app "$app" resellermail_platform 'SELECT 1' >/dev/null || fail "app role cannot connect"
try_db mail-postgres stalwart_node01 "$stalwart" stalwart_mail_node01 'SELECT 1' >/dev/null || fail "Stalwart role cannot connect"
[[ -z "$two" ]] || try_db mail-postgres2 stalwart_node02 "$(value STALWART_NODE02_DB_PASSWORD)" stalwart_mail_node02 'SELECT 1' >/dev/null || fail "second Stalwart role cannot connect"
for role in "postgres platform_app $app" "mail-postgres stalwart_node01 $stalwart"; do
  # shellcheck disable=SC2086
  out="$(try_db $role postgres 'SELECT 1')" && fail "$role reached the database of the administrator"
  grep -q 'permission denied for database' <<<"$out" || fail "unexpected refusal: $out"
done
pass "each role reaches its own database only"
out="$(try_db postgres platform_app "$app" resellermail_platform 'CREATE TABLE identity.x (i int)')" && fail "app role can create tables"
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
for key in API QUEUE MONITOR REPORTS; do refused "$key" x:SystemSettings/get '{"ids":["singleton"]}'; done
domain="$(jmap API x:Domain/query '{"filter":{"name":"platform.test"}}' | first_id)"
refused API x:Account/set "{\"create\":{\"a\":{\"@type\":\"User\",\"name\":\"evil\",\"domainId\":\"$domain\",\"roles\":{\"@type\":\"Admin\"}}}}"
pass "no mail key reads settings, provisioning cannot create administrators"

# Whoever may "get" queued messages can also download their content, so only
# one key may, and it can do nothing else. The monitoring key may count.
allowed QUEUE x:QueuedMessage/get '{"ids":[]}'
allowed MONITOR x:QueuedMessage/query '{}'
# It sees whether the server masks passwords, by its own one only.
[[ "$(jmap MONITOR x:AccountPassword/get '{"ids":["singleton"]}')" == *'"secret":"****"'* ]] ||
  fail "the monitoring key cannot see that passwords are masked"
refused QUEUE x:AccountPassword/get '{"ids":["singleton"]}'
refused MONITOR x:Account/get '{"ids":null}'
for key in API MONITOR; do refused "$key" x:QueuedMessage/get '{"ids":[]}'; done
refused MONITOR x:QueuedMessage/set '{"destroy":["a"]}'
# Takes back the mail of a blocked mailbox, and must not see what is in it.
allowed API x:QueuedMessage/query '{"filter":{"returnPath":"nobody@platform.test"}}'
allowed API x:QueuedMessage/set '{"destroy":["a"]}'
refused API x:QueuedMessage/set '{"update":{"a":{"notes":"x"}}}'
for key in QUEUE MONITOR; do
  for object in Domain Account MailingList MailRule ApiKey; do refused "$key" "x:$object/query" '{}'; done
  refused "$key" Mailbox/get '{"ids":null}'
done
pass "queue and monitoring keys reach only the queue; monitoring and provisioning cannot read an entry"

# A complaint contains mail of others.
for object in ArfExternalReport DmarcExternalReport; do
  allowed REPORTS "x:$object/get" '{"ids":[]}'
  allowed REPORTS "x:$object/query" '{}'
  for key in API QUEUE MONITOR; do refused "$key" "x:$object/get" '{"ids":[]}'; done
done
for object in Domain Account MailingList MailRule ApiKey QueuedMessage TlsExternalReport WebHook; do
  refused REPORTS "x:$object/query" '{}'
done
for object in QueuedMessage Account ReportSettings; do refused REPORTS "x:$object/get" '{"ids":[]}'; done
refused REPORTS Mailbox/get '{"ids":null}'
pass "the key for reports of others reaches nothing else, and no other key reaches them"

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
pairs=(provisioning-worker:API api:QUEUE monitoring-worker:MONITOR monitoring-worker:REPORTS)
[[ -z "$two" ]] || pairs+=(provisioning-worker:NODE02_API api:NODE02_QUEUE monitoring-worker:NODE02_MONITOR
  monitoring-worker:NODE02_REPORTS)
for pair in "${pairs[@]}"; do [[ -n "$(value "STALWART_${pair##*:}_KEY")" ]] || fail "no ${pair##*:} key"; done
holds() { [[ "${passed[$1]}" == *"$(value "STALWART_$2_KEY")"* ]]; }
for pair in "${pairs[@]}"; do
  service="${pair%%:*}" own="${pair##*:}"
  holds "$service" "$own" || fail "$service lacks its key"
  for other in "${!passed[@]}"; do
    [[ "$other" != "$service" ]] || continue
    ! holds "$other" "$own" || fail "$other holds the key of $service"
  done
done
# With it, anybody in the network could make us block a mailbox.
for name in STALWART_EVENT_SECRET ${two:+STALWART_NODE02_EVENT_SECRET}; do
  [[ -n "$(value "$name")" ]] || fail "no $name"
  for other in "${!passed[@]}"; do
    [[ "$other" == monitoring-worker || "${passed[$other]}" != *"$(value "$name")"* ]] || fail "$other holds $name"
  done
done
pass "each mail key is held by one process; the API has none for provisioning"
# They open every mailbox. The move worker is started only when it is needed.
if [[ -s .env.move ]]; then
  [[ "$(stat -c %a .env.move)" == 600 ]] || fail "others can read .env.move"
  git check-ignore -q .env.move || fail "git does not ignore .env.move"
  while IFS='=' read -r name secret; do
    [[ "$name" == *_KEY ]] || continue
    for other in "${!passed[@]}"; do
      [[ "$other" == move-worker || "${passed[$other]}" != *"$secret"* ]] || fail "$other holds $name"
    done
  done < .env.move
  pass "no running process but the move worker holds a key that opens mailboxes"
fi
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

# Whoever reaches this port can claim any address as that of the client. By
# address: a name that is not found says little about the way there.
reaches() { # service address port
  local request="exec 3<>/dev/tcp/$2/$3" run=(bash -c)
  case "$1" in
    # No bash there.
    webmail | *-portal) run=(node -e) request="require('net').connect($3, '$2').on('connect', () => process.exit(0)).on('error', () => process.exit(1))" ;;
    proxy) run=(sh -c) request="nc -z -w 3 $2 $3" ;;
  esac
  timeout 5 docker compose --env-file .env -f infrastructure/compose/dev.yml exec -T "$1" "${run[@]}" "$request" >/dev/null 2>&1
}
addresses() { docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(compose ps -q "$1")"; }
ways() { # from to port: open or closed
  local address
  for address in $(addresses "$2"); do
    if reaches "$1" "$address" "$3"; then echo open; return; fi
  done
  echo closed
}
# Side by side, because each closed one takes seconds.
ways_are() { # lines on stdin: from to port wanted
  local wrong
  wrong="$(while read -r from to port wanted; do
    while (($(jobs -rp | wc -l) >= 8)); do sleep 0.1; done
    { state="$(ways "$from" "$to" "$port")"; [[ "$state" == "$wanted" ]] || echo "from $from to $to:$port is $state"; } &
  done; wait)"
  [[ -z "$wrong" ]] || fail "the way $wrong"
}
mail_servers=(stalwart ${two:+stalwart2})
for service in $(compose config --services | grep -vxE 'migrate|move-worker|postgres|mail-postgres2?'); do
  for database in postgres mail-postgres ${two:+mail-postgres2}; do
    case "$service $database" in
      "stalwart mail-postgres" | "stalwart2 mail-postgres2") wanted=open ;;
      stalwart* | webmail* | proxy* | *-portal*) wanted=closed ;;
      "mailpit "* | mail-dns*) continue ;; # no shell, or only the zone
      *" postgres") wanted=open ;;
      *" mail-postgres"*) wanted=closed ;;
    esac
    echo "$service $database 5432 $wanted"
  done
done | ways_are
pass "a mail server reaches its own PostgreSQL only, and no other process reaches that one"
for server in "${mail_servers[@]}"; do
  for service in api provisioning-worker monitoring-worker webmail-gateway \
    billing-worker notification-worker usage-worker webmail proxy; do
    case "$service" in
      api | provisioning-worker | monitoring-worker | webmail-gateway) wanted=open ;;
      *) wanted=closed ;;
    esac
    echo "$service $server 8080 $wanted"
  done
done | ways_are
pass "only processes with a mail key and the gateway of the webmail reach the HTTP port of a mail server"
for service in webmail proxy; do
  [[ "$(ways "$service" webmail-gateway 8080)" == open ]] || fail "$service does not reach the gateway"
done
for target in "postgres 5432" "redis 6379" "api 8000"; do
  # shellcheck disable=SC2086
  [[ "$(ways webmail-gateway $target)" == closed ]] || fail "the gateway reaches $target"
done
pass "the gateway reaches the mail servers and nothing else"

# A key of ours is no way into the webmail, whatever address somebody claims.
webmail="$(compose port proxy 8080)"
through() { # authorization, more options of curl
  curl -s --noproxy '*' -o /dev/null -w '%{http_code}' -H "Host: webmail.localhost:${webmail##*:}" \
    -H "Authorization: $1" "${@:2}" "http://$webmail/jmap/session"
}
inside="$(docker inspect -f '{{range $name, $n := .NetworkSettings.Networks}}{{$name}}={{$n.IPAddress}} {{end}}' \
  "$(compose ps -q api)" | tr ' ' '\n' | sed -n 's/.*mail-admin=//p')"
for name in STALWART_API_KEY $([[ -s .env.move ]] && grep -o '^[A-Z0-9_]*_KEY' .env.move); do
  key="$(cat .env .env.move 2>/dev/null | sed -n "s/^$name=//p")"
  # Stalwart reads the first of two headers, and knows a key that was used lately
  # also after the word "Basic".
  for way in "Bearer $key" "Basic $key" "Bearer $key, Basic eDp4"; do
    code="$(through "$way" -H "X-Forwarded-For: $inside")"
    [[ "$code" == 401 ]] || fail "$name through the webmail as ${way%% *}: $code"
  done
  code="$(through "Bearer $key" -H "Authorization: Basic eDp4" -H "X-Forwarded-For: $inside")"
  [[ "$code" == 401 ]] || fail "$name before a second header through the webmail: $code"
done
pass "no key of ours works through the webmail"
for service in webmail webmail-gateway proxy; do
  state="$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}} {{.HostConfig.CapDrop}} {{.Config.User}} {{range .Mounts}}{{.Destination}}={{.RW}} {{end}}' \
    "$(compose ps -q "$service")")"
  [[ "$state" == "true [ALL] "* && "$state" != *docker.sock* ]] || fail "$service: $state"
  [[ "$(compose exec -T "$service" id -u)" != 0 ]] || fail "$service runs as root"
done
pass "webmail, gateway and proxy run read-only, without root, capabilities or a way to Docker"
for server in "${mail_servers[@]}"; do
  [[ -z "$(compose exec -T "$server" printenv STALWART_RECOVERY_ADMIN || true)" ]] || fail "recovery admin still active on $server"
done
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
# What the monitoring collects.
compose exec -T api curl -sf http://127.0.0.1:9000/metrics | grep -q '^resellermail_component_up{component="postgres"} 1' \
  || fail "the API shows no metrics"
[[ "$(curl -s --noproxy '*' -o /dev/null -w '%{http_code}' "$api/metrics")" == 404 ]] || fail "metrics on the public port"
pass "metrics are offered on their own port only"
for _ in $(seq 20); do [[ "$(ready)" == *' 200' ]] && break; sleep 1; done
[[ "$(ready)" == *' 200' ]] || fail "did not recover: $(ready)"
pass "readiness recovers"

# Passwords and tokens on their way through the gateway, right and wrong ones.
through "Basic $(printf 'someone@gateway-probe.example:gateway-probe-password' | base64 -w0)" >/dev/null
through "Bearer sw1.gateway-probe-token.$(printf 'someone@gateway-probe.example' | base64 -w0)" >/dev/null
compose exec -T webmail node -e '
  const send = (path, type, body) => fetch(`http://webmail-gateway:8080${path}?gateway-probe-query`,
    { method: "POST", headers: { "content-type": type }, body });
  Promise.all([
    send("/api/auth", "application/json", JSON.stringify({ type: "authCode",
      accountName: "someone@gateway-probe.example", accountSecret: "gateway-probe-password" })),
    send("/auth/token", "application/x-www-form-urlencoded",
      "grant_type=refresh_token&refresh_token=sw1.gateway-probe-token.eA"),
  ]).catch(() => process.exit(1))' || fail "the webmail cannot reach the gateway"
[[ "$(compose logs --no-log-prefix webmail-gateway | grep -c '^\(GET /jmap\|POST /a[a-z]*\) ')" -ge 4 ]] \
  || fail "the gateway does not log requests"
compose logs --no-color webmail-gateway | grep -qE 'gateway-probe|@|sw1|c29tZW9uZ' && fail "the gateway logs who signs in"
pass "the gateway logs requests without people, passwords and tokens"

logs="$(compose logs --no-color 2>&1)"
while IFS='=' read -r name secret; do
  case "$name" in # no secrets
    STALWART_SETUP | STALWART_NODE*_SETUP | STALWART_NODE*_URL | STALWART_NODE*_HOSTNAME | DEV_* | COMPOSE_* | MAIL_NAMES_ZONE | MAIL_REPORTS_TO | MAIL_FORWARDED_PER_HOUR | RM__MOVE_NODES__*_URL) continue ;;
  esac
  [[ -n "$secret" ]] || continue
  grep -qF -- "$secret" <<<"$logs" && fail "$name appears in the logs"
done < <(cat .env .env.move 2>/dev/null)
grep -qF -- "$(value AUTH_ENCRYPTION_KEYS | cut -d: -f2)" <<<"$logs" && fail "encryption key appears in the logs"
grep -q 'live-test-' <<<"$logs" && fail "mailbox password appears in the logs"
# Passwords, access tokens, links and cookies of scripts/test-portal.mjs and
# scripts/test-mailboxes.py and scripts/test-webmail.mjs.
for pattern in orbit-lantern quartz-meadow harbor-copper 'argon2id' 'eyJ[A-Za-z0-9_-]*\.' 'token=' 'rm_refresh=' 'otpauth:'; do
  grep -q -- "$pattern" <<<"$logs" && fail "\`$pattern\` appears in the logs"
done
pass "no secret from .env, no password, token or link in the logs"
echo "All environment checks passed."
