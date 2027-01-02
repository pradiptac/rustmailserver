#!/usr/bin/env bash
# Checks properties of the running development environment: database
# isolation, readiness reporting, credential scope and clean logs, with one mail
# server or two, and of the monitoring if it runs. Briefly stops PostgreSQL, Redis and Stalwart.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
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
two="" backup="" monitoring=""
[[ "$(value BACKUP_LOG)" != on ]] || backup=yes
! grep -qE '^COMPOSE_PROFILES=(.*,)?monitoring(,|$)' .env || monitoring=yes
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

if [[ -n "$monitoring" ]]; then
  for target in "postgres METRICS_DB_PASSWORD resellermail_platform" "mail-postgres MAIL_METRICS_DB_PASSWORD stalwart_mail_node01" \
    ${two:+"mail-postgres2 MAIL2_METRICS_DB_PASSWORD stalwart_mail_node02"}; do
    read -r server name database <<<"$target"
    try_db "$server" metrics "$(value "$name")" postgres 'SELECT 1' >/dev/null || fail "the exporter cannot connect to $server"
    out="$(try_db "$server" metrics "$(value "$name")" "$database" 'SELECT 1')" && fail "the exporter reached $database"
    grep -q 'permission denied for database' <<<"$out" || fail "unexpected refusal: $out"
  done
  pass "the exporters see statistics only"
fi

jmap() { # key method arguments
  curl -s --noproxy '*' -H "Authorization: Bearer $(value "STALWART_$1_KEY")" \
    -H 'Content-Type: application/json' "$mail/jmap/" \
    -d "{\"using\":[\"urn:ietf:params:jmap:core\",\"urn:ietf:params:jmap:mail\",\"urn:stalwart:jmap\"],\"methodCalls\":[[\"$2\",$3,\"0\"]]}"
}
allowed() { jmap "$1" "$2" "$3" | grep "\[\[\"$2\"" >/dev/null || fail "$1 key cannot call $2"; }
refused() { jmap "$1" "$2" "$3" | grep '"forbidden"' >/dev/null || fail "$1 key can call $2"; }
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
jmap API x:Account/set "{\"destroy\":[\"$account\"]}" | grep '"destroyed"' >/dev/null || fail "probe account not removed"
for answer in "$mailbox" "$rules"; do
  grep -qE '"(forbidden|accountNotFound)"' <<<"$answer" || fail "provisioning key opens a mailbox: $answer"
done
pass "provisioning key cannot open a customer's mailbox or its rules"

figures() { # server options of curl...
  curl -s --noproxy '*' -o /dev/null -w '%{http_code}' "${@:2}" "http://$(compose port "$1" 8080)/metrics/prometheus"
}
for pair in stalwart:STALWART ${two:+stalwart2:STALWART_NODE02}; do
  password="$(value "${pair##*:}_METRICS_PASSWORD")"
  [[ -n "$password" ]] || fail "no ${pair##*:}_METRICS_PASSWORD"
  [[ "$(figures "${pair%%:*}" -K - <<<"user = metrics:$password")" == 200 ]] || fail "${pair%%:*} gives no figures"
  [[ "$(figures "${pair%%:*}")" == 401 ]] || fail "${pair%%:*} gives figures to everybody"
  [[ "$(figures "${pair%%:*}" -K - <<<"header = \"Authorization: Bearer $(value STALWART_MONITOR_KEY)\"")" == 401 ]] ||
    fail "${pair%%:*} gives figures to a key"
  code="$(curl -s --noproxy '*' -o /dev/null -w '%{http_code}' -K - "http://$(compose port "${pair%%:*}" 8080)/jmap/session" <<<"user = metrics:$password")"
  [[ "$code" == 401 ]] || fail "the password for figures opens JMAP on ${pair%%:*}: $code"
done
pass "a mail server gives its figures to one password, which opens nothing else"

# Each process has its own key and no other. Looks at everything Docker passes
# to the containers, not only at the names we expect.
declare -A passed
for service in $(compose config --services | grep -vxE 'migrate|backup-storage-folders'); do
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
# They add mail to every mailbox.
[[ -s .env.import ]] || fail "there are no keys for the import worker"
[[ "$(stat -c %a .env.import)" == 600 ]] || fail "others can read .env.import"
git check-ignore -q .env.import || fail "git does not ignore .env.import"
while IFS='=' read -r name secret; do
  [[ "$name" == *_KEY ]] || continue
  for other in "${!passed[@]}"; do
    if [[ "$other" == import-worker ]]; then
      [[ "${passed[$other]}" == *"$secret"* ]] || fail "$other lacks $name"
    else
      [[ "${passed[$other]}" != *"$secret"* ]] || fail "$other holds $name"
    fi
  done
done < .env.import
pass "only the import worker holds the keys that add old mail to mailboxes"
# They set the automatic reply of every mailbox.
[[ -s .env.absence ]] || fail "there are no keys for automatic replies"
[[ "$(stat -c %a .env.absence)" == 600 ]] || fail "others can read .env.absence"
git check-ignore -q .env.absence || fail "git does not ignore .env.absence"
while IFS='=' read -r name secret; do
  [[ "$name" == *_KEY ]] || continue
  for other in "${!passed[@]}"; do
    if [[ "$other" == provisioning-worker ]]; then
      [[ "${passed[$other]}" == *"$secret"* ]] || fail "$other lacks $name"
    else
      [[ "${passed[$other]}" != *"$secret"* ]] || fail "$other holds $name"
    fi
  done
done < .env.absence
pass "only the provisioning worker holds the keys for automatic replies"
# With them, somebody could make sessions and codes, or read links in emails to users.
only() { # name service...
  local secret name="$1" other; shift
  secret="$(value "$name")"
  [[ -n "$secret" ]] || fail "no $name"
  for other in "${!passed[@]}"; do
    if [[ " $* " == *" $other "* ]]; then
      [[ "${passed[$other]}" == *"$secret"* ]] || fail "$other lacks $name"
    else
      [[ "${passed[$other]}" != *"$secret"* ]] || fail "$other holds $name"
    fi
  done
}
only AUTH_SIGNING_KEY api
only AUTH_ENCRYPTION_KEYS api
only REDIS_PASSWORD api redis
only IMPORTS_ENCRYPTION_KEYS api import-worker
only MAILBOXES_ENCRYPTION_KEYS api provisioning-worker
senders=(api billing-worker monitoring-worker notification-worker import-worker)
[[ -z "${passed[move-worker]:-}" ]] || senders+=(move-worker)
only EMAILS_ENCRYPTION_KEYS "${senders[@]}"
pass "only the API holds the keys of sessions and of two-step sign-in; emails have a key of their own"
# These secrets are optional.
for pair in billing-worker:RAZORPAY_KEY_SECRET api:RAZORPAY_WEBHOOK_SECRET \
  provisioning-worker:MAIL_NAMES_CLOUDFLARE_TOKEN import-worker:MICROSOFT_CLIENT_SECRET; do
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
only WEBMAIL_ADDON_KEY webmail
for other in "${!passed[@]}"; do
  [[ "$other" == webmail || "${passed[$other]}" != *"$(value WEBMAIL_SESSION_SECRET)"* ]] \
    || fail "$other holds the secret of the webmail"
done
pass "the secret of the webmail sessions and the key of its add-on are held by the webmail only"
# The programs for the monitoring read theirs from files.
for name in ALERTS_SECRET GRAFANA_PASSWORD METRICS_DB_PASSWORD MAIL_METRICS_DB_PASSWORD MAIL2_METRICS_DB_PASSWORD \
  STALWART_METRICS_PASSWORD STALWART_NODE02_METRICS_PASSWORD ALERT_EMAIL_PASSWORD ALERT_TELEGRAM_TOKEN ALERT_WATCHDOG_URL; do
  secret="$(value "$name")"
  [[ -n "$secret" ]] || continue
  for other in "${!passed[@]}"; do
    [[ "$name $other" == "ALERTS_SECRET monitoring-worker" || "${passed[$other]}" != *"$secret"* ]] || fail "$other shows $name"
  done
done
[[ -z "$monitoring" || "$(stat -c %a .monitoring)" == 700 ]] || fail "others can read .monitoring"
pass "no container shows a secret of the monitoring"

if [[ -n "$backup" ]]; then
  # Files, so that `docker inspect` shows them to nobody.
  for name in $(grep -oE '^BACKUP_(CIPHER_[A-Z0-9]+|S3_KEY_SECRET|REPORT_PASSWORD_[A-Z0-9]+)' .env); do
    for other in "${!passed[@]}"; do
      [[ "${passed[$other]}" != *"$(value "$name")"* ]] || fail "docker inspect shows $name of $other"
    done
  done
  secrets_of() { compose exec -T "$1" sh -c 'cat /etc/pgbackrest/conf.d/* /etc/pgbackrest/report.pgpass /etc/storage-key.curl 2>/dev/null' || true; }
  for service in "${!passed[@]}"; do
    case "$service" in mailpit | mail-dns*) continue ;; esac # no shell
    held="$(secrets_of "$service")"
    for name in $(grep -oE '^BACKUP_(CIPHER_[A-Z0-9]+|S3_KEY_SECRET|REPORT_PASSWORD_[A-Z0-9]+)' .env); do
      case "$service $name" in
        "backup-platform BACKUP_CIPHER_PLATFORM" | "backup-node01 BACKUP_CIPHER_NODE01" | "backup-node02 BACKUP_CIPHER_NODE02") wanted=yes ;;
        "backup-platform BACKUP_REPORT_PASSWORD_PLATFORM" | "backup-node01 BACKUP_REPORT_PASSWORD_NODE01" | \
          "backup-node02 BACKUP_REPORT_PASSWORD_NODE02" | "backup-files-reports BACKUP_REPORT_PASSWORD_FILES") wanted=yes ;;
        "backup-storage "* | "backup-files-reports "* | *" BACKUP_CIPHER_"* | *" BACKUP_REPORT_PASSWORD_"*) wanted='' ;;
        "backup-"*) wanted=yes ;;
        *) wanted='' ;;
      esac
      [[ "$held" == *"$(value "$name")"* ]] && has=yes || has=''
      [[ "$has" == "$wanted" ]] || fail "$service: $name is ${has:-not there}"
    done
  done
  pass "each passphrase and each password for reports is held by one container, and no database holds the key of the storage"

  for server in $(sed -n 's/^BACKUP_REPORT_PASSWORD_\([A-Z0-9]*\)=.*/\L\1/p' .env); do
    report() { try_db postgres "backup_of_$server" "$(value "BACKUP_REPORT_PASSWORD_${server^^}")" resellermail_platform "$1"; }
    [[ "$(report 'SELECT current_user')" == "backup_of_$server" ]] || fail "the backup container of $server cannot sign in to report"
    for query in 'SELECT * FROM infrastructure.backup_jobs' 'SELECT * FROM infrastructure.recovery_state' \
      'SELECT * FROM identity.users' 'SELECT infrastructure.recovery_needed()' 'DELETE FROM infrastructure.backup_servers'; do
      out="$(report "$query")" && fail "the role for reports of $server can: $query"
      grep -q 'permission denied' <<<"$out" || fail "unexpected refusal: $out"
    done
    # IDs of closed customers, for the one that keeps them outside of the database.
    out="$(report 'SELECT infrastructure.gone_customers()')" && can=yes || can=''
    [[ "$can" == "$([[ "$server" != files ]] || echo yes)" ]] || fail "the list of erased customers, asked by $server: $out"
  done
  roles="$(compose exec -T postgres psql -XAtq -U postgres -c "SELECT count(*) FROM pg_roles WHERE rolname = 'backup_reporter'")"
  [[ "$roles" == 0 ]] || fail "the role that all backup containers shared still exists"
  pass "the role of each backup container can report, and neither read nor change anything else"

  # Whoever takes over this machine must not be able to destroy the backups.
  storage() { # method path
    compose exec -T backup-files sh -c 'curl -sS -o /dev/null -D - --cacert /etc/storage-ca.crt --config /etc/storage-key.curl \
      --aws-sigv4 "aws:amz:$S3_REGION:s3" -X "$1" ${3:+--data-binary "$3"} "https://$S3_ENDPOINT/$S3_BUCKET$2"' - "$@" | tr -d '\r'
  }
  version="$(storage PUT /probe content | sed -n 's/^x-amz-version-id: //Ip')"
  [[ -n "$version" ]] || fail "the storage keeps no older versions"
  storage DELETE /probe | grep '^HTTP/[0-9.]* 204' >/dev/null || fail "the key cannot delete what is old"
  for path in "/probe?versionId=$version" ''; do
    storage DELETE "$path" | grep '^HTTP/[0-9.]* 403' >/dev/null || fail "the key of the backups can destroy ${path:-the bucket}"
  done
  storage PUT '?versioning=' '<VersioningConfiguration><Status>Suspended</Status></VersioningConfiguration>' |
    grep -q '^HTTP/[0-9.]* 403' || fail "the key of the backups can switch the older versions off"
  storage GET "/probe?versionId=$version" | grep '^HTTP/[0-9.]* 200' >/dev/null || fail "a deleted backup cannot be read any more"
  pass "the key of the backups cannot destroy older versions"
fi

# Whoever reaches this port can claim any address as that of the client. By
# address: a name that is not found says little about the way there.
reaches() { # service address port
  local request="exec 3<>/dev/tcp/$2/$3" run=(bash -c)
  case "$1" in
    # No bash there.
    webmail | *-portal) run=(node -e) request="require('net').connect($3, '$2').on('connect', () => process.exit(0)).on('error', () => process.exit(1))" ;;
    proxy | backup-storage) run=(sh -c) request="nc -z -w 3 $2 $3" ;;
  esac
  timeout 5 docker compose exec -T "$1" "${run[@]}" "$request" >/dev/null 2>&1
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
for service in $(compose config --services | grep -vxE 'migrate|move-worker|postgres|mail-postgres2?|backup-storage-folders'); do
  for database in postgres mail-postgres ${two:+mail-postgres2}; do
    case "$service $database" in
      "stalwart mail-postgres" | "stalwart2 mail-postgres2") wanted=open ;;
      "backup-node01 mail-postgres" | "backup-node02 mail-postgres2") wanted=open ;;
      # Its reports, with a role that can do nothing else.
      "backup-platform postgres" | "backup-node0"[12]" postgres" | "backup-files-reports postgres") wanted=open ;;
      stalwart* | redis* | webmail* | proxy* | *-portal* | backup-*) wanted=closed ;;
      "mailpit "* | mail-dns*) continue ;; # no shell, or only the zone
      "postgres-exporter postgres" | "mail-postgres-exporter mail-postgres" | "mail-postgres2-exporter mail-postgres2") wanted=open ;;
      *-exporter* | prometheus* | alertmanager*) wanted=closed ;;
      grafana*) continue ;; # only in the networks of the monitoring
      *" postgres") wanted=open ;;
      *" mail-postgres"*) wanted=closed ;;
    esac
    echo "$service $database 5432 $wanted"
  done
done | ways_are
pass "a mail server reaches its own PostgreSQL only, and no other process reaches that one"
for server in "${mail_servers[@]}"; do
  for service in api provisioning-worker monitoring-worker webmail-gateway \
    import-worker billing-worker notification-worker usage-worker webmail proxy ${monitoring:+prometheus alertmanager}; do
    case "$service" in
      api | provisioning-worker | monitoring-worker | import-worker | webmail-gateway | prometheus) wanted=open ;;
      *) wanted=closed ;;
    esac
    echo "$service $server 8080 $wanted"
  done
done | ways_are
pass "only processes with a mail key, Prometheus and the gateway of the webmail reach the HTTP port of a mail server"
for service in webmail proxy; do
  [[ "$(ways "$service" webmail-gateway 8080)" == open ]] || fail "$service does not reach the gateway"
done
if [[ -n "$backup" ]] && grep -qx backup-storage <<<"$(compose config --services)"; then
  for service in "${!passed[@]}"; do
    case "$service" in
      mailpit | mail-dns* | backup-storage) continue ;;
      backup-files-reports) echo "$service backup-storage 7070 closed" ;;
      backup-*) echo "$service backup-storage 7070 open" ;;
      *) echo "$service backup-storage 7070 closed" ;;
    esac
  done | ways_are
  pass "only the backup containers reach the storage"
fi
for service in webmail webmail-gateway import-worker provisioning-worker monitoring-worker billing-worker notification-worker \
  usage-worker proxy postgres stalwart ${monitoring:+prometheus}; do
  echo "$service redis 6379 closed"
done | ways_are
[[ "$(ways api redis 6379)" == open ]] || fail "the API does not reach Redis"
pass "only the API reaches Redis"
for target in "postgres 5432" "redis 6379" "api 8000"; do
  # shellcheck disable=SC2086
  [[ "$(ways webmail-gateway $target)" == closed ]] || fail "the gateway reaches $target"
done
pass "the gateway reaches the mail servers and nothing else"
# It connects to servers of strangers, so whoever takes it over must get little from there.
# The API is in the network of the database as well, and treats it like any visitor: production
# believes only the network of the proxy about addresses.
for target in "redis 6379" "webmail-gateway 8080" "proxy 8080"; do
  # shellcheck disable=SC2086
  [[ "$(ways import-worker $target)" == closed ]] || fail "the import worker reaches $target"
done
alone="$(docker network inspect -f '{{range .Containers}}{{.Name}} {{end}}' "$(docker inspect -f '{{range $name, $n := .NetworkSettings.Networks}}{{$name}} {{end}}' \
  "$(compose ps -q import-worker)" | tr ' ' '\n' | grep 'import-out$')")"
[[ "$(wc -w <<<"$alone")" == 1 ]] || fail "others are in the network of the import worker: $alone"
pass "the import worker is alone on its way out, and reaches neither Redis nor the ways of visitors"
# The way into the figures from the internet would be the proxy.
[[ "$(curl -s --noproxy '*' -o /dev/null -w '%{http_code}' -H "Host: webmail.localhost" -K - \
  "http://$(compose port proxy 8080)/metrics/prometheus" <<<"user = metrics:$(value STALWART_METRICS_PASSWORD)")" != 200 ]] ||
  fail "the figures of a mail server are public"
pass "no figures through the proxy"

# A key of ours is no way into the webmail, whatever address somebody claims.
webmail="$(compose port proxy 8080)"
through() { # authorization, more options of curl
  curl -s --noproxy '*' -o /dev/null -w '%{http_code}' -H "Host: webmail.localhost:${webmail##*:}" \
    -H "Authorization: $1" "${@:2}" "http://$webmail/jmap/session"
}
inside="$(docker inspect -f '{{range $name, $n := .NetworkSettings.Networks}}{{$name}}={{$n.IPAddress}} {{end}}' \
  "$(compose ps -q api)" | tr ' ' '\n' | sed -n 's/.*mail-admin=//p')"
for name in STALWART_API_KEY $(cat .env.move .env.import .env.absence 2>/dev/null | grep -o '^[A-Z0-9_]*_KEY'); do
  key="$(cat .env .env.move .env.import .env.absence 2>/dev/null | sed -n "s/^$name=//p")"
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
scripts/check-containers.py || fail "containers with too many rights, or without limits"
for service in $(compose ps --services | grep -vxE 'backup-files|backup-files-reports|backup-storage|mail-dns|mail-dns-records|mailpit'); do
  [[ "$(compose exec -T "$service" id -u)" != 0 ]] || fail "$service runs as root"
done
pass "every container runs without rights that it does not need, and has limits"
for server in "${mail_servers[@]}"; do
  [[ -z "$(compose exec -T "$server" printenv STALWART_RECOVERY_ADMIN || true)" ]] || fail "recovery admin still active on $server"
done
pass "recovery administrator is gone"

ready() { curl -s --noproxy '*' -m 10 -w ' %{http_code}' "$api/health/ready"; }
[[ "$(ready)" == *' 200' ]] || fail "not ready: $(ready)"
# Exactly this component must be down. Without Redis the API works on.
for service in postgres redis; do
  if [[ "$service" == redis ]]; then code=200; else code=503; fi
  compose stop -t 5 "$service" >/dev/null 2>&1
  report="$(ready)"
  compose up -d --wait "$service" >/dev/null 2>&1
  down="$(grep -oE '"(postgres|redis)":"down"' <<<"$report" | cut -d'"' -f2 | sort | paste -sd,)"
  [[ "$report" == *" $code" && "$down" == "$service" ]] || fail "$service stopped, expected $code and only it down: $report"
  for _ in $(seq 20); do [[ "$(ready)" != *':"down"'* ]] && break; sleep 1; done
  pass "stopping $service reports exactly $service down"
done
# One mail server of several must not take the platform with it.
compose stop -t 5 stalwart >/dev/null 2>&1
report="$(ready)"
compose up -d --wait stalwart >/dev/null 2>&1
[[ "$report" == *' 200' ]] || fail "stopping the mail server made the API unready: $report"
pass "the API stays ready without the mail server"
# What the monitoring collects.
grep -q '^resellermail_component_up{component="postgres"} 1' <<<"$(compose exec -T api curl -sf http://127.0.0.1:9000/metrics)" \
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
compose logs --no-color webmail-gateway | grep -E 'gateway-probe|@|sw1|c29tZW9uZ' >/dev/null && fail "the gateway logs who signs in"
pass "the gateway logs requests without people, passwords and tokens"

logs="$(compose logs --no-color 2>&1)"
while IFS='=' read -r name secret; do
  case "$name" in # no secrets
    BACKUP_CIPHER_* | BACKUP_S3_KEY_SECRET | BACKUP_REPORT_PASSWORD_* | BACKUP_STORAGE_OWNER_SECRET) ;;
    BACKUP_* | BACKED_UP_SERVERS | RAZORPAY_KEY_ID) continue ;;
    STALWART_SETUP | STALWART_NODE*_SETUP | STALWART_NODE*_URL | STALWART_NODE*_HOSTNAME | STALWART_URL | STALWART_HOSTNAME | IMAGE_TAG | DOCKER_SUBNET | DEV_* | COMPOSE_* | MAIL_NAMES_ZONE | MAIL_REPORTS_TO | MAIL_POSTMASTER_TO | STALWART_PLATFORM_DOMAIN | MAIL_FORWARDED_PER_HOUR | MAIL_TRUSTED | MAIL_MOVE_FROM | MAIL_GATEWAY | MAIL_EVENTS_URL | MAIL_CERTIFICATES | MAIL_AUTHORITY | ACTIVE_SYNC | BILLING_ELSEWHERE | SELLING_PORTAL_URL | LIMIT_* | POSTGRES_BUFFERS | POSTGRES_CACHE | STALWART_PEER_CERTIFICATES | RM__MOVE_NODES__*_URL | RM__IMPORT_NODES__*_URL | MICROSOFT_CLIENT_ID) continue ;;
    PROMETHEUS_* | ALERT_EMAIL_TO | ALERT_EMAIL_FROM | ALERT_EMAIL_HOST | ALERT_EMAIL_TLS | ALERT_TELEGRAM_CHAT | ALERT_TELEGRAM_API | ALERT_GROUP_* | ALERT_REPEAT | MONITOR_HOSTS) continue ;;
  esac
  [[ -n "$secret" ]] || continue
  grep -qF -- "$secret" <<<"$logs" && fail "$name appears in the logs"
done < <(cat .env .env.move .env.import .env.absence 2>/dev/null)
for name in AUTH_ENCRYPTION_KEYS EMAILS_ENCRYPTION_KEYS IMPORTS_ENCRYPTION_KEYS MAILBOXES_ENCRYPTION_KEYS; do
  # Without the names of the keys, and each of several.
  for secret in $(value "$name" | tr ',' '\n' | cut -d: -f2); do
    grep -qF -- "$secret" <<<"$logs" && fail "a key of $name appears in the logs"
  done
done
grep -q 'live-test-' <<<"$logs" && fail "mailbox password appears in the logs"
# Passwords, access tokens, links and cookies of scripts/test-portal.mjs and
# scripts/test-mailboxes.py and scripts/test-webmail.mjs.
for pattern in orbit-lantern quartz-meadow harbor-copper 'argon2id' 'eyJ[A-Za-z0-9_-]*\.' 'token=' 'rm_refresh=' 'otpauth:'; do
  grep -q -- "$pattern" <<<"$logs" && fail "\`$pattern\` appears in the logs"
done
pass "no secret from .env, no password, token or link in the logs"

# With the usual settings PostgreSQL repeats the values of the row in its log.
compose exec -T postgres psql -XqU postgres -c "CREATE TEMP TABLE one (address text UNIQUE); \
  INSERT INTO one VALUES ('log-probe@log-probe.example'); INSERT INTO one VALUES (lower('LOG-PROBE@log-probe.example'))" >/dev/null 2>&1 || true
said="$(compose logs --no-color --since 1m postgres 2>&1)"
grep -q 'violates unique constraint "one_address_key"' <<<"$said" || fail "the refused row is not in the log of PostgreSQL"
grep -v STATEMENT <<<"$said" | grep 'log-probe@' >/dev/null && fail "PostgreSQL writes the values of a row into its log"
pass "the log of PostgreSQL names no values of a refused row"
echo "All environment checks passed."
