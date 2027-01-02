#!/usr/bin/env bash
# How much one machine carries. A whole platform of its own, with the limits of production:
# 100 resellers, 5,000 customers, 10,000 domains and 100,000 mailboxes, a month of what they
# did and a year of bills. Then it measures and compares with the targets in docs/18-load.md.
#   scripts/test-load.sh                 everything: start, fill, measure, remove
#   scripts/test-load.sh start           only start and fill
#   scripts/test-load.sh measure [PART]  api, jobs, suspend, mail (several with spaces)
#   scripts/test-load.sh restore MB      a mail server with so much mail goes back. Needs
#                                        five times as much disk
#   scripts/test-load.sh stop            remove everything
# Full size needs about 6 GB of disk and 8 GB of memory, and nothing else on the machine
# that works. Settings:
#   SMALL=1              a fiftieth of it, without targets of time: does it still run?
#   LOAD_IMAGE_TAG=x     the images to test, `dev` otherwise. LOAD_IMAGE_PLATFORM=name:tag
#                        tests other programs with the same portals
#   LOAD_NAME, LOAD_SUBNET (two numbers), LOAD_PORTS (three digits)  for a second one
#   LIMIT_POSTGRES_MEMORY, POSTGRES_BUFFERS, POSTGRES_CACHE and the other limits, as in .env
set -euo pipefail
cd "$(dirname "$0")/.."
NAME="${LOAD_NAME:-test-load}" SUBNET="${LOAD_SUBNET:-10.240}" PORTS="${LOAD_PORTS:-290}"
folder="$PWD/target/$NAME"
part=1
[[ -z "${SMALL:-}" ]] || part=0.02

inside() (
  unset COMPOSE_FILE COMPOSE_PROJECT_NAME COMPOSE_PROFILES
  cd "$folder" && "$@"
)
sql() { inside docker compose exec -T postgres psql -XqAt -v ON_ERROR_STOP=1 -U postgres -d resellermail_platform "$@"; }

stop() {
  [[ ! -s "$folder/.env" ]] || inside docker compose --profile '*' down -v --remove-orphans >/dev/null 2>&1 || true
  # What is left of a run whose folder is gone.
  docker ps -aq --filter "label=com.docker.compose.project=$NAME" | xargs -r docker rm -fv >/dev/null
  docker volume ls -q --filter "label=com.docker.compose.project=$NAME" | xargs -r docker volume rm >/dev/null
  docker network ls -q --filter "label=com.docker.compose.project=$NAME" | xargs -r docker network rm >/dev/null
  rm -rf "$folder"
}

# The scripts and settings of this folder, for one that runs already.
renew() {
  cp -a scripts infrastructure "$folder/"
  # Everybody signs in from an address of their own, so this machine names them.
  sed -i "s|RM__HTTP__TRUSTED_PROXIES: 172|RM__HTTP__TRUSTED_PROXIES: $SUBNET.0.0/16,172|" "$folder/infrastructure/compose/dev.yml"
  # The limits for each sender, and for new connections of one address, are not what a
  # machine can do. They are lifted here only.
  python3 - "$folder/scripts/stalwart_bootstrap.py" "$SUBNET.2.1" <<'PYTHON'
import re, sys
text = open(sys.argv[1]).read()
begin, end = text.index("LIMITS = ("), text.index("FORWARDED = (")
limits, count = re.subn(r"\b\d+(,\s*(?:24 \* )?HOUR)", r"1000000\1", text[begin:end])
assert count == 6, count
address = '    ("Sender IP throttle", ["remoteIp"], "true", 1000000, HOUR),\n'
limits = limits.replace("LIMITS = (\n", "LIMITS = (\n" + address)
# scripts/test-load.py answers what the mail server asks about the foreign senders.
done = '    print("sending is limited")\n'
assert text.count(done) == 1
rest = text[end:].replace(done, done + f"""    server = {{"address": "{sys.argv[2]}", "port": 5453, "protocol": "udp"}}
    asks = {{"@type": "Custom", "servers": {{"0": server}}, "tcpOnError": False}}
    call("x:DnsResolver/set", {{"update": {{"singleton": asks}}}})
""")
open(sys.argv[1], "w").write(text[:begin] + limits + rest)
PYTHON
}

system() { # argument of dev-up.sh...
  stop
  mkdir -p "$folder"
  renew
  (
    umask 077
    {
      echo "COMPOSE_PROJECT_NAME=$NAME"
      echo "IMAGE_TAG=${LOAD_IMAGE_TAG:-dev}"
      [[ -z "${LOAD_IMAGE_PLATFORM:-}" ]] || echo "IMAGE_PLATFORM=$LOAD_IMAGE_PLATFORM"
      echo "DOCKER_SUBNET=$SUBNET"
      env | grep -E '^(LIMIT_|POSTGRES_(BUFFERS|CACHE)=)' || true
      i=1
      for name in ADMIN RESELLER CUSTOMER WEBMAIL API MAIL_ADMIN SMTPS IMAPS MAILPIT STORAGE SUBMISSION; do
        printf 'DEV_%s_PORT=%s%02d\n' "$name" "$PORTS" "$i"
        i=$((i + 1))
      done
    } >"$folder/.env"
  )
  echo "==> A platform of its own"
  inside scripts/dev-up.sh "$@" >"$folder/dev-up.log" 2>&1 || { tail -30 "$folder/dev-up.log" >&2; exit 1; }
  # Nobody looks at pages here.
  inside docker compose stop admin-portal reseller-portal customer-portal webmail webmail-gateway proxy 2>/dev/null
}

start() {
  system
  echo "==> Data"
  inside docker compose stop api {provisioning,billing,monitoring,usage,notification}-worker 2>/dev/null
  # Nothing here is worth keeping if the machine fails.
  restart_with fsync=off full_page_writes=off shared_preload_libraries=pg_stat_statements
  sql -v part="$part" <scripts/load-data.sql
  sql -c "CREATE EXTENSION IF NOT EXISTS pg_stat_statements"
  restart_with shared_preload_libraries=pg_stat_statements
  inside docker compose up -d --wait api {provisioning,billing,monitoring,usage,notification}-worker >/dev/null 2>&1
  inside python3 scripts/test-load.py people
}
# Settings beside those of Compose. Without one, it is as in production.
restart_with() { # name=value...
  local setting
  sql -c "ALTER SYSTEM RESET ALL"
  for setting in "$@"; do sql -c "ALTER SYSTEM SET ${setting%%=*} = '${setting#*=}'"; done
  inside docker compose restart postgres >/dev/null 2>&1
  inside docker compose up -d --wait postgres >/dev/null 2>&1
}

# Gives work to the jobs that are done with the data: the invoices of last month are not
# written yet, and a customer with many mailboxes, whom nobody uses in this test, is gone
# and wants to be erased. The messages of three days are not counted, nothing old was
# deleted for a day, and 200,000 records are older than their years. Only in this database:
# elsewhere no invoice is ever deleted.
work_to_do() {
  sql <<'SQL'
BEGIN;
SET session_replication_role = replica;
CREATE TEMP TABLE gone AS SELECT id FROM billing.documents
    WHERE kind = 'invoice' AND month = (date_trunc('month', billing.today()) - interval '1 month')::date;
DELETE FROM billing.document_items WHERE document_id IN (SELECT id FROM gone);
DELETE FROM billing.document_advances WHERE document_id IN (SELECT id FROM gone);
DELETE FROM billing.document_files WHERE document_id IN (SELECT id FROM gone);
DELETE FROM billing.document_file_work WHERE document_id IN (SELECT id FROM gone);
DELETE FROM billing.documents WHERE id IN (SELECT id FROM gone);
UPDATE tenant.usage_daily SET messages_sent = NULL WHERE day BETWEEN billing.today() - 3 AND billing.today() - 1;
INSERT INTO abuse.sending_counts
    SELECT mailbox_id, customer_id, hour - interval '31 days', messages, recipients, outside, refused, unknown, limited,
        sign_ins, failed_sign_ins, judged_recipients, judged_outside, judged_refused, judged_unknown, judged_limited
    FROM abuse.sending_counts WHERE hour > now() - interval '1 day' ON CONFLICT DO NOTHING;
INSERT INTO abuse.sign_in_networks
    SELECT mailbox_id, customer_id, day - 31, network, sign_ins, last_at - interval '31 days'
    FROM abuse.sign_in_networks WHERE last_at > now() - interval '1 day' ON CONFLICT DO NOTHING;
-- The same ID as if it had been made then.
CREATE FUNCTION pg_temp.earlier(id uuid, at timestamptz) RETURNS uuid LANGUAGE sql AS $$
    SELECT (substr(hex, 1, 8) || '-' || substr(hex, 9) || substr(id::text, 14))::uuid
    FROM lpad(to_hex((extract(epoch FROM at) * 1000)::bigint), 12, '0') hex $$;
INSERT INTO identity.login_history
    SELECT pg_temp.earlier(id, created_at - interval '2 years'), user_id, outcome, ip, user_agent, created_at - interval '2 years'
    FROM identity.login_history ORDER BY id DESC LIMIT 100000 ON CONFLICT DO NOTHING;
INSERT INTO audit.audit_logs
    SELECT pg_temp.earlier(id, created_at - interval '4 years'), created_at - interval '4 years', category, action,
        actor_user_id, resource_type, resource_id, reseller_id, customer_id, ip, request_id, detail
    FROM audit.audit_logs ORDER BY id DESC LIMIT 100000 ON CONFLICT DO NOTHING;
-- Every company has just asked for two-step sign-in. Most owners have been reminded, 300 not yet, and 300 are about
-- to be locked. Everybody signs in from two countries, and 500 from a third one since this morning.
INSERT INTO customer.sign_in_rules (customer_id, mailbox_two_step_days, mailbox_start_told, mailbox_summary_at)
    SELECT id, 14, true, now() - interval '2 days' FROM customer.customers WHERE status <> 'deleted';
CREATE TEMP TABLE owners AS SELECT id, customer_id, row_number() OVER (ORDER BY id) AS n FROM mail.mailboxes WHERE status = 'active';
UPDATE mail.mailboxes m SET two_step = o.n % 5 = 0, two_step_due_at = now() + interval '5 days', two_step_told_at = now() - interval '3 days',
    two_step_told = 7, two_step_reminded_at = now() - interval '2 days' FROM owners o WHERE o.id = m.id;
UPDATE mail.mailboxes m SET two_step = false, two_step_told = CASE WHEN o.n % 2 = 0 THEN 7 END,
    two_step_due_at = now() + CASE WHEN o.n % 2 = 0 THEN interval '2 days' ELSE interval '14 days' END
    FROM owners o WHERE o.id = m.id AND o.n > (SELECT count(*) FROM owners) - 600;
UPDATE customer.customers SET countries_since = now() - interval '60 days';
INSERT INTO trace.sign_in_countries (mailbox_id, customer_id, country, first_at, last_at, new_at, way, judged)
    SELECT id, customer_id, country, now() - interval '50 days', now(), now() - interval '50 days', 'imap', true
    FROM owners, unnest('{IN,AE}'::text[]) country;
INSERT INTO trace.sign_in_countries (mailbox_id, customer_id, country, first_at, last_at, new_at, way)
    SELECT id, customer_id, 'BR', now() - interval '1 hour', now(), now() - interval '1 hour', 'imap' FROM owners ORDER BY n DESC LIMIT 500;
SET session_replication_role = origin;
CREATE TEMP TABLE leaving AS
    SELECT c.id FROM customer.customers c JOIN mail.mailboxes m ON m.customer_id = c.id
    WHERE c.status = 'active' AND NOT c.billing_exempt
      AND NOT EXISTS (SELECT 1 FROM identity.users u WHERE u.customer_id = c.id AND u.email LIKE '%@load.test')
    GROUP BY 1 ORDER BY count(*) DESC, 1 LIMIT 1;
DELETE FROM mail.addresses WHERE customer_id = (SELECT id FROM leaving);
UPDATE mail.mailboxes SET status = 'deleted', deleted_at = now() WHERE customer_id = (SELECT id FROM leaving) AND status <> 'deleted';
UPDATE mail.mail_forwarders SET status = 'deleted', deleted_at = now() WHERE customer_id = (SELECT id FROM leaving) AND status <> 'deleted';
UPDATE mail.domains SET status = 'deleted', deleted_at = now(), name_taken = false WHERE customer_id = (SELECT id FROM leaving) AND status <> 'deleted';
UPDATE customer.customers SET status = 'closed', erase_requested_at = now() WHERE id = (SELECT id FROM leaving);
COMMIT;
SQL
}
jobs() {
  local address password
  address="$(docker inspect -f "{{(index .NetworkSettings.Networks \"${NAME}_data\").IPAddress}}" "$NAME-postgres-1")"
  password="$(sed -n 's/^PLATFORM_APP_PASSWORD=//p' "$folder/.env")"
  # The workers would do the same at the same time.
  inside docker compose stop {provisioning,billing,monitoring,usage,notification}-worker 2>/dev/null
  work_to_do
  local result=0
  LOAD_DATABASE_URL="postgres://platform_app:$password@$address/resellermail_platform" \
    ${LOAD_JOBS_PROGRAM:-cargo test -q $([[ -n "${SMALL:-}" ]] || echo --release) -p resellermail-api --test load --} --ignored --nocapture || result=$?
  inside docker compose up -d --wait {provisioning,billing,monitoring,usage,notification}-worker >/dev/null 2>&1
  return "$result"
}

# How long a mail server with real mail takes to come back, in a system of its own.
restore() { # megabytes
  local size began
  NAME+=-restore folder="$PWD/target/$NAME"
  trap stop EXIT
  system --backup
  echo "load average $(cut -d' ' -f1 /proc/loadavg)"
  inside python3 scripts/test-load.py fill "$1"
  size="$(inside docker compose exec -T mail-postgres du -sm /var/lib/postgresql/18/docker/base | cut -f1)"
  # Less only means that something was sent, but not so much.
  ((size > $1 / 2)) || { echo "FAILED: only $size of $1 MB arrived" >&2; exit 1; }
  timed() { # name command...
    began="$(date +%s)"
    "${@:2}" >"$folder/step.log" 2>&1 || { tail -20 "$folder/step.log" >&2; exit 1; }
    awk -v name="$1" -v size="$size" -v taken="$(($(date +%s) - began))" -v load="$(cut -d' ' -f1 /proc/loadavg)" \
      'BEGIN { printf "| %s | %.0f | %.0f | %s |\n", name, taken, size / (taken ? taken : 1), load }'
  }
  echo "The database of the mail server has $size MB."
  echo "| step | seconds | MB a second | load |"
  echo "| --- | ---: | ---: | ---: |"
  timed "full backup" inside docker compose exec -T backup-node01 backup.sh full
  timed "restore.sh, with a new full backup at its end" inside scripts/restore.sh node01 --newest --yes
  grep '^Copied in' "$folder/step.log"
  timed "after-restore.sh" inside scripts/after-restore.sh --yes
  inside python3 scripts/test-load.py filled
}

measure() { # part...
  local one failed=()
  [[ -s "$folder/.env" ]] || { echo "First: scripts/test-load.sh start" >&2; exit 1; }
  for one in "$@"; do
    case "$one" in
      jobs) jobs || failed+=("$one") ;;
      api | suspend | mail) inside python3 scripts/test-load.py "$one" || failed+=("$one") ;;
      *) echo "unknown part: $one" >&2; exit 2 ;;
    esac
  done
  ((${#failed[@]} == 0)) || { echo "FAILED: ${failed[*]}" >&2; return 1; }
}

case "${1:-all}" in
  start) start ;;
  renew) renew ;;
  measure) shift; if (($#)); then measure "$@"; else measure api jobs suspend mail; fi ;;
  restore) restore "${2:-1000}" ;;
  stop) stop ;;
  all) trap stop EXIT; start; measure api jobs suspend mail ;;
  *) sed -n '2,23p' "$0" >&2; exit 2 ;;
esac
