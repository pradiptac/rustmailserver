#!/usr/bin/env bash
# What the programs for an administrator say, and that they change nothing when they refuse:
# settings that no program can use, a system of which parts do not work, scripts of the
# development on a production server, the copy of the settings after a change, the way back to a
# version that knows less. Runs the real
# scripts in a folder of its own with a "docker" that only writes down what it is asked. Needs
# root, as deploy.sh does.
#   scripts/test-settings.sh [part of a name...]
set -euo pipefail
cd "$(dirname "$0")/.."
((EUID == 0)) || { echo "Only root can do this." >&2; exit 1; }
W="$(mktemp -d)"
trap 'rm -rf "${W:?}"' EXIT
fail() { echo "FAIL  $*" >&2; [[ ! -s "$W/said" ]] || sed 's/^/      /' "$W/said" >&2; exit 1; }
ok() { echo "ok    $*"; }

mkdir "$W/bin"
cat > "$W/bin/docker" <<'SH'
#!/bin/bash
# States, logs and answers are files of the test. Whatever could change something is noted.
all="$*" last="${@: -1}"
case "$all" in
  "version "*) echo 29.1.0; exit ;;
  "info "*LiveRestore*) echo true; exit ;;
  "info "*) echo /; exit ;;
  "compose version"*) echo 2.40.0; exit ;;
  "compose config --services") cat "$W/world/services"; exit ;;
  "compose config"* | "ps "* | "image inspect "*) exit ;;
  # What a cut may leave beside the one that runs, see clear_unfinished in deploy.sh.
  "compose ps -aq proxy") [[ ! -e "$W/world/unfinished" ]] || echo unfinished; [[ ! -e "$W/world/state-proxy" ]] || echo proxy; exit ;;
  "compose ps "*) [[ ! -e "$W/world/state-$last" ]] || echo "$last"; exit ;;
  "inspect "*Mounts*) exit ;;
  "inspect "*Health.Log*) cat "$W/world/check-$last" 2>/dev/null; exit ;;
  "inspect "*) cat "$W/world/state-$last"; exit ;;
  "compose logs "*) cat "$W/world/log-$last" 2>/dev/null; exit ;;
  *recovery_needed*) cat "$W/world/restored"; exit ;;
  # Which passwords the databases get.
  *METRICS_PASSWORD*psql*) echo "metrics $METRICS_PASSWORD" >> "$W/world/roles"; exit ;;
  *BACKUP_REPORT_PASSWORD*psql*) echo "reporter $BACKUP_REPORT_PASSWORD" >> "$W/world/roles"; exit ;;
  *MAIL_NODE_PASSWORD*psql*) echo "mail $MAIL_NODE_PASSWORD" >> "$W/world/roles"; exit ;;
  # What a version before 0.12 does not know, and what has asked for it again.
  *to_regprocedure*) [[ -e "$W/world/groups" ]] && echo t || echo f; exit ;;
  *unknown_before*) cat "$W/world/groups"; exit ;;
  *mail_moves*) [[ ! -e "$W/world/moves" ]] || cat "$W/world/moves"; exit ;;
  *write_groups_again*) echo "groups written again" >> "$W/world/done"; exit ;;
  *psql*) exit ;;
  # What the first program that needs them finds in the files.
  "compose up"*stalwart*) [[ -e "$W/world/mail-password" ]] || cp .secrets/mail_db_password "$W/world/mail-password" 2>/dev/null ;;
  "compose run"*restore-platform*) [[ -e "$W/world/storage" ]] || cp .secrets/storage_platform.conf "$W/world/storage" 2>/dev/null ;;
  *"/var/lib/pgbackrest/full"*) date +%s; exit ;;
esac
if [[ -e "$W/world/strict" && "$all" == "compose up"* ]]; then
  # Only the new one does not run.
  ! grep -qx IMAGE_PLATFORM=platform:0.11.0 .env || echo running healthy > "$W/world/state-api"
  for word in "${@:3}"; do
    [[ "$word" == -* ]] || grep -qx -- "$word" "$W/world/services" || { echo "no such service: $word" >&2; exit 1; }
  done
fi
echo "$all" >> "$W/world/done"
[[ "$all" != *"files.sh now"* || ! -e "$W/world/no-storage" ]] || exit 1
SH
# Answers of the portals, and how full the disk is.
printf '#!/bin/sh\nprintf 200\n' > "$W/bin/curl"
printf '#!/bin/sh\ncase "$*" in *pcent*) echo Use%%; cat "$W/world/full";; *) echo Avail; echo 90000000;; esac\n' > "$W/bin/df"
printf '#!/bin/sh\nexit 0\n' > "$W/bin/nft"
chmod 755 "$W/bin/"*
export W PATH="$W/bin:$PATH" DEPLOY_WAIT=1 TMPDIR="$W"

key() { openssl rand -base64 32; }
AUTH="k1:$(key)" EMAILS="e1:$(key)" IMPORTS="i1:$(key)" MAILBOXES="m1:$(key)"
begin() {
  rm -rf "${W:?}/site" "${W:?}/world" "${W:?}/said"
  mkdir "$W/site" "$W/world"
  cp -a scripts infrastructure CHANGELOG.md "$W/site/"
  echo 1.0.0 > "$W/site/VERSION"
  echo "IMAGE_PLATFORM none none" > "$W/site/images.lock"
  touch "$W/world/done" "$W/world/restored"
  echo 40% > "$W/world/full"
  printf '%s\n' postgres mail-postgres redis stalwart api billing-worker proxy admin-portal reseller-portal \
    customer-portal backup-platform backup-node01 backup-files > "$W/world/services"
  local name
  while read -r name; do state "$name" running healthy; done < "$W/world/services"
  cat > "$W/site/.env" <<ENV
COMPOSE_FILE=infrastructure/compose/base.yml:infrastructure/compose/prod.yml
VERSION=1.0.0
POSTGRES_PASSWORD=$(openssl rand -hex 24)
PLATFORM_APP_PASSWORD=$(openssl rand -hex 24)
PLATFORM_OWNER_PASSWORD=$(openssl rand -hex 24)
REDIS_PASSWORD=$(openssl rand -hex 24)
AUTH_SIGNING_KEY=$(openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A)
AUTH_ENCRYPTION_KEYS=$AUTH
EMAILS_ENCRYPTION_KEYS=$EMAILS
IMPORTS_ENCRYPTION_KEYS=$IMPORTS
MAILBOXES_ENCRYPTION_KEYS=$MAILBOXES
ALERTS_SECRET=$(openssl rand -hex 24)
BACKUP_REPORT_PASSWORD_PLATFORM=$(openssl rand -hex 24)
BACKUP_REPORT_PASSWORD_FILES=$(openssl rand -hex 24)
BACKUP_S3_KEY_ID=AKIA1234
BACKUP_S3_KEY_SECRET=wJalr/XUtnFEMI+K7MDENG=
BACKUP_LOG=on
ADMIN_HOST=admin.example.com
RESELLER_HOST=reseller.example.com
CUSTOMER_HOST=my.example.com
STALWART_HOSTNAME=mail1.example.com
DOCKER_SUBNET=10.99
ENV
  chmod 600 "$W/site/.env"
}
state() { echo "$2 $3" > "$W/world/state-$1"; } # service state health
set_to() { # name value
  sed -i "/^$1=/d" "$W/site/.env"
  printf '%s=%s\n' "$1" "$2" >> "$W/site/.env"
}
all_files() { (cd "$W/site" && find . -type f ! -name .deploy.lock ! -path '*/__pycache__/*' -exec sha256sum {} + | sort -k2); }
run() { (cd "$W/site" && "$@") > "$W/said" 2>&1 </dev/null; }
says() { grep -F -- "$1" "$W/said" >/dev/null || fail "$what: does not say \"$1\""; }
never_says() { ! grep -F -- "$1" "$W/said" >/dev/null || fail "$what: says \"$1\""; }
# The command refuses, and everything is as before.
refuses() { # command...
  local before; before="$(all_files)"
  : > "$W/world/done"
  ! run "$@" || fail "$what: $* goes on"
  [[ ! -s "$W/world/done" ]] || { sed 's/^/      asked docker: /' "$W/world/done" >&2; fail "$what: $* has done something already"; }
  [[ "$(all_files)" == "$before" ]] || fail "$what: $* has changed files"
}
what='' only=("$@")
part() { # name
  what="$1"
  local wanted chosen="$((${#only[@]} == 0))"
  for wanted in "${only[@]}"; do [[ "$1" != *"$wanted"* ]] || chosen=1; done
  ((chosen)) || return 1
  begin
}

# --- Settings that no program can use

wrong() { # setting value [what it has to say]
  part "$1 that cannot work" || return 0
  local command
  set_to "$1" "$2"
  for command in apply mail install "upgrade 1.1.0"; do
    # shellcheck disable=SC2086 # two words
    refuses scripts/deploy.sh $command
    says "$1"
    says "${3:-openssl rand -hex 24}"
    says "Nothing was changed."
    never_says "$2"
  done
  refuses scripts/render-secrets.py
  ok "$(sed -n "s/^ *\([A-Z_ and]*$1.*\)/\1/p" "$W/said" | head -1 | cut -c1-120)"
}
wrong PLATFORM_APP_PASSWORD "abc/def+ghijklmnopqrstuvwxyz012345678="
wrong PLATFORM_OWNER_PASSWORD "abcdefgh@ijklmnopqrstuvwxyz01234"
wrong REDIS_PASSWORD "abcdefgh#ijklmnopqrstuvwxyz01234"
wrong REDIS_PASSWORD "tooshort1"
wrong BACKUP_REPORT_PASSWORD_PLATFORM "abcdefgh:ijklmnopqrstuvwxyz0123"
wrong ALERTS_SECRET "tooshort1"
wrong AUTH_ENCRYPTION_KEYS "k1:$(openssl rand -hex 32)" "openssl rand -base64 32"
wrong AUTH_ENCRYPTION_KEYS "k2:$(key),k3" "number 2"
wrong AUTH_ENCRYPTION_KEYS "k1:$(key),k1:$(key)" "the ID k1 twice"
wrong EMAILS_ENCRYPTION_KEYS "k1:$(key)" "AUTH_ENCRYPTION_KEYS and EMAILS_ENCRYPTION_KEYS have the ID k1 twice"
wrong EMAILS_ENCRYPTION_KEYS "e1:${AUTH#k1:}" "the same key twice"
wrong IMPORTS_ENCRYPTION_KEYS "i1:${EMAILS#e1:}" "the same key twice"
wrong MAILBOXES_ENCRYPTION_KEYS "m1:${EMAILS#e1:}" "the same key twice"
wrong MICROSOFT_CLIENT_SECRET "$(openssl rand -hex 20)" "is there without MICROSOFT_CLIENT_ID"
wrong ACTIVE_SYNC maybe "neither on nor off"
wrong BILLING_ELSEWHERE maybe "neither on nor off"
wrong SELLING_PORTAL_URL "http://shop.example" "no address that begins with https://"
wrong AUTH_SIGNING_KEY "$(key)" "openssl genpkey"
wrong WEBMAIL_ADDON_KEY "$(key)" "openssl genpkey"
wrong AUTH_PREVIOUS_PUBLIC_KEYS "$(key),abc" "Replacing secrets"
wrong BACKUP_S3_KEY_SECRET 'wJalr"XUtnFEMI' "quotation mark"
wrong ALERT_WATCHDOG_URL "hc-ping.example" "https://"

if part "settings that work"; then
  run scripts/deploy.sh apply || fail "$what: refused"
  # Most of what `openssl rand -base64` gives works.
  set_to PLATFORM_APP_PASSWORD "abc+defghijklmnopqrstuvwxyz0123456789+ab="
  set_to AUTH_ENCRYPTION_KEYS "k2:$(key), $AUTH"
  set_to AUTH_PREVIOUS_PUBLIC_KEYS "$(key),$(key)"
  run scripts/deploy.sh apply || fail "$what: refused"
  ok "$what are not refused"
fi

if part "copied settings that cannot work"; then
  rm -rf "${W:?}/copy"
  mkdir -p "$W/copy/platform"
  set_to REDIS_PASSWORD "a/b/c/d/e/f/g/h/i/j/k/l"
  mv "$W/site/.env" "$W/copy/platform/.env"
  refuses scripts/backup-secrets.sh place "$W/copy"
  says REDIS_PASSWORD
  ok "$what are not put in place"
  sed -i "s/^REDIS_PASSWORD=.*/REDIS_PASSWORD=$(openssl rand -hex 24)/" "$W/copy/platform/.env"
  run scripts/backup-secrets.sh place "$W/copy" || fail "place does not work"
  says "scripts/deploy.sh install"
  never_says "Now scripts/restore.sh"
  ok "after place comes scripts/deploy.sh install"
fi

# --- What does not work

if part "status of a system that works"; then
  run scripts/deploy.sh status || fail "$what: fails"
  says "all work"
  touch "$W/world/unfinished"
  state unfinished created none
  run scripts/deploy.sh status || fail "$what: takes a container that a cut has left for the real one"
  ok "$what"
fi

if part "status with six broken parts"; then
  world="$W/world"
  state api restarting unhealthy
  # As our programs write in production.
  cat > "$world/log-api" <<'LOG'
{"timestamp":"2026-12-26T00:31:12.804862Z","level":"ERROR","fields":{"message":"cannot read or update the work","error":"Temporary failure in name resolution"},"target":"resellermail_runtime"}
{"timestamp":"2026-12-26T00:37:50.877905Z","level":"WARN","fields":{"message":"health check failed","component":"postgres","error":"database error: error returned from database: password authentication failed for user \"platform_app\" at line 317"},"target":"resellermail_api_common::health"}
{"timestamp":"2026-12-26T00:37:50.878217Z","level":"ERROR","fields":{"message":"response failed","classification":"Status code: 503 Service Unavailable","latency":"40 ms"},"target":"tower_http::trace::on_failure"}
{"timestamp":"2026-12-26T00:37:51.487597Z","level":"WARN","fields":{"message":"health check failed","component":"recovery","error":"not compared"},"target":"resellermail_api_common::health"}
{"timestamp":"2026-12-26T00:37:52.487597Z","level":"INFO","fields":{"message":"still here"},"target":"x"}
LOG
  state billing-worker restarting unhealthy
  printf 'starting\nError: database.url is not a valid address\n' > "$world/log-billing-worker"
  state redis exited none
  echo "Fatal error, can't open config file" > "$world/log-redis"
  state stalwart running unhealthy
  echo "curl: (7) Failed to connect to 127.0.0.1" > "$world/check-stalwart"
  state proxy created none
  rm "$world/state-reseller-portal"
  ! run scripts/deploy.sh status || fail "$what: is content"
  for name in api billing-worker redis stalwart proxy reseller-portal; do says "  $name "; done
  for text in "password authentication failed" "database.url is not a valid address" "can't open config file" \
    "Failed to connect" "waits for another" "docker compose logs" "Disk"; do says "$text"; done
  never_says '{"timestamp"'
  ok "$what: names all, each with its reason"
fi

if part "status with a full disk"; then
  echo 80% > "$W/world/full"
  run scripts/deploy.sh status || fail "$what: fails with 80%"
  echo 81% > "$W/world/full"
  ! run scripts/deploy.sh status || fail "$what: is content"
  says "81%"
  ok "$what: fails from where the alarm comes"
fi

if part "status after a restore"; then
  echo platform > "$W/world/restored"
  ! run scripts/deploy.sh status || fail "$what: is content"
  says "scripts/after-restore.sh"
  ok "$what: names the next step"
fi

# --- Scripts of the development, and of mail servers

if part "dev-up.sh in production"; then
  refuses scripts/dev-up.sh
  says "scripts/deploy.sh apply"
  refuses scripts/dev-up.sh --backup
  # A release that has no settings yet.
  rm "$W/site/.env"
  refuses scripts/dev-up.sh
  says "scripts/deploy.sh install"
  ok "$what: refuses"
fi

if part "add-node.sh in production"; then
  echo "node01 http://10.99.1.111:8080 mail1.example.com 192.0.2.1" > "$W/site/.mail-nodes"
  refuses scripts/add-node.sh node01
  says "scripts/deploy.sh mail"
  never_says "parameter null"
  sed -i 's/prod\.yml/dev.yml/' "$W/site/.env"
  refuses scripts/add-node.sh node01
  says "STALWART_RECOVERY_PASSWORD"
  says "scripts/dev-up.sh"
  ok "$what: names what to start"
fi

# --- The copy of the settings

if part "a copy after a change"; then
  copies() { # wanted, when
    local count; count="$(grep -c "files.sh now" "$W/world/done" || true)"
    [[ "$count" == "$1" ]] || fail "$what: $count copies instead of $1 $2"
  }
  applied() { run scripts/deploy.sh apply || fail "$what: apply does not work $1"; }
  applied "at first"; copies 1 "after the first change"
  applied "again"; copies 1 "although nothing has changed"
  sort -o "$W/site/.env" "$W/site/.env"
  applied "in another order"; copies 1 "although only the order has changed"
  mkdir "$W/site/.certificates"
  count=1
  for name in .env .env.move .env.import .env.absence .mail-nodes .certificates/one; do
    echo "# $name" >> "$W/site/$name"
    applied "after a change of $name"; copies "$((++count))" "after a change of $name"
  done
  echo "# again" >> "$W/site/.env"
  touch "$W/world/no-storage"
  applied "because of the copy"
  says "The settings in .env are in use."
  says "ONLY ON THIS MACHINE"
  says "scripts/backup-secrets.sh now"
  rm "$W/world/no-storage"
  applied "after that"; copies "$((count + 2))" "after one that failed"
  never_says "ONLY ON THIS MACHINE"
  [[ "$(stat -c %a "$W/site/.deploy.saved")" == 600 ]] || fail "others can read .deploy.saved"
  set_to BACKUP_LOG off
  applied "without backups"; copies "$((count + 2))" "without backups"
  ok "$what: at once, once, and said clearly when it fails"
fi

# The container makes one every day by itself, and does nothing else in between.
if part "a copy beside the daily one"; then
  box="$W/world/box"
  mkdir -p "$box/bin" "$box/state" "$box/unsent" "$box/files/platform"
  echo "A=1" > "$box/files/platform/.env"
  cp infrastructure/backup/scripts/schedule.sh "$box/bin/"
  sed "s#/var/lib/backup-files#$box/state#; s#^UNSENT=.*#UNSENT=$box/unsent#; s#/files/#$box/files/#g; s#-C /files#-C $box/files#; s#sleep 20#sleep 0.2#" \
    infrastructure/backup/scripts/files.sh > "$box/bin/files.sh"
  printf '#!/bin/bash\ncat > "${@: -1}"\n' > "$box/bin/age"
  # Sending takes a moment. Two at a time would be about the same file.
  printf '#!/bin/bash\n[[ "$*" == *"-X PUT"* ]] || exit 0\nmkdir "%s/sending" || touch "%s/two"\nsleep 1\nrmdir "%s/sending"\necho x >> "%s/sent"\n' "$box" "$box" "$box" "$box" > "$box/bin/curl"
  chmod 755 "$box/bin/"*
  export PLATFORM_FILES=platform/.env AGE_RECIPIENT=x KEEP_DAYS=1 S3_ENDPOINT=x S3_BUCKET=x S3_REGION=x BACKUP_AT=20:00
  PATH="$box/bin:$PATH" "$box/bin/files.sh" loop > "$W/said" 2>&1 & loop=$!
  for _ in $(seq 50); do [[ ! -e "$box/sending" ]] || break; sleep 0.1; done
  [[ -e "$box/sending" ]] || { kill "$loop" || true; fail "$what: the daily one does not begin"; }
  result=0
  PATH="$box/bin:$PATH" timeout 10 "$box/bin/files.sh" now >> "$W/said" 2>&1 || result=$?
  kill "$loop" || true; wait "$loop" 2>/dev/null || true
  ((result == 0)) || fail "$what: it waits for ever, or fails ($result)"
  [[ ! -e "$box/two" && "$(wc -l < "$box/sent")" == 2 ]] || fail "$what: both at the same time"
  ok "$what: one after the other"

  # After more than a day off, the list of erased customers is old for a minute.
  mkdir "$box/files/gone"; touch -d "2 days ago" "$box/files/gone/customers"
  echo 1 > "$box/state/done"
  rm -f "$box/unsent/"*
  PATH="$box/bin:$PATH" "$box/bin/files.sh" loop > "$W/said" 2>&1 & loop=$!
  sleep 1.5
  touch "$box/files/gone/customers"
  for _ in $(seq 100); do ! compgen -G "$box/unsent/*.json" >/dev/null || break; sleep 0.1; done
  kill "$loop" || true; wait "$loop" 2>/dev/null || true
  grep -h '"result":"ok"' "$box/unsent/"*.json >/dev/null || fail "$what: it does not wait for the list of erased customers: $(cat "$W/said")"
  # But not for ever.
  touch -d "2 days ago" "$box/files/gone/customers"
  echo 1 > "$box/state/done"
  rm -f "$box/unsent/"*
  sed 's#sleep 0.2#sleep 0.02#' "$box/bin/files.sh" > "$box/bin/fast.sh"; chmod 755 "$box/bin/fast.sh"
  PATH="$box/bin:$PATH" "$box/bin/fast.sh" loop > "$W/said" 2>&1 & loop=$!
  for _ in $(seq 100); do ! compgen -G "$box/unsent/*.json" >/dev/null || break; sleep 0.1; done
  kill "$loop" || true; wait "$loop" 2>/dev/null || true
  grep -h '"error":"old_list"' "$box/unsent/"*.json >/dev/null || fail "$what: nobody hears of a list that stays old: $(cat "$W/said")"
  ok "$what: it waits for the list of erased customers, and says so if it stays old"
fi

# --- What a changed secret needs

if part "new passwords of the databases"; then
  run scripts/deploy.sh apply || fail "$what: apply does not work"
  for name in METRICS_DB_PASSWORD MAIL_METRICS_DB_PASSWORD BACKUP_REPORT_PASSWORD_PLATFORM; do set_to "$name" "$(openssl rand -hex 24)"; done
  rm -f "$W/world/roles"
  run scripts/deploy.sh apply || fail "$what: apply does not work"
  got() { grep -qx "$1" "$W/world/roles" 2>/dev/null || fail "$what: the database does not get that of ${1% *}"; }
  value() { sed -n "s/^$1=//p" "$W/site/.env"; }
  got "metrics $(value METRICS_DB_PASSWORD)"
  got "metrics $(value MAIL_METRICS_DB_PASSWORD)"
  got "reporter $(value BACKUP_REPORT_PASSWORD_PLATFORM)"
  ok "$what: apply is enough"
fi

if part "a new password of the mail server"; then
  run scripts/deploy.sh apply || fail "$what: apply does not work"
  set_to STALWART_DB_PASSWORD "$(openssl rand -hex 24)"
  rm -f "$W/world/mail-password" "$W/world/roles"
  # The way to a mail server does not exist here.
  run scripts/deploy.sh mail || true
  password="$(sed -n 's/^STALWART_DB_PASSWORD=//p' "$W/site/.env")"
  [[ "$(cat "$W/world/mail-password")" == "$password" ]] || fail "$what: it starts with the old one"
  [[ "$(head -1 "$W/world/roles")" == "mail $password" ]] || fail "$what: its database does not know it"
  ok "$what: the database and the mail server have it before the start"
fi

# The mail server has what .env says. `apply` compares with that.
wanted() { (cd "$W/site" && . scripts/lib.sh && mail_setup_wanted); }
given() { set_to STALWART_SETUP "$(wanted)"; }
if part "phones with ActiveSync, on and off"; then
  given
  # Instead of a mail server: what it is told.
  printf '#!/bin/bash\n. scripts/lib.sh\necho "phones $(setting ACTIVE_SYNC off)" >> "$W/world/told"\n' > "$W/site/scripts/add-node.sh"
  echo > "$W/site/scripts/stalwart_bootstrap.py"
  told() { [[ "$(cat "$W/world/told" 2>/dev/null)" == "$1" ]] || fail "$what: the mail server was told: $(cat "$W/world/told" 2>/dev/null)"; }
  run scripts/deploy.sh apply || fail "$what: apply does not work"
  told ""
  set_to ACTIVE_SYNC on
  run scripts/deploy.sh apply || fail "$what: apply does not work with it on"
  told "phones on"
  grep -qx "STALWART_SETUP=$(wanted)" "$W/site/.env" || fail "$what: the settings are not noted"
  run scripts/deploy.sh apply || fail "$what: apply does not work a second time"
  told "phones on"
  set_to ACTIVE_SYNC off
  run scripts/deploy.sh apply || fail "$what: apply does not work with it off"
  told $'phones on\nphones off'
  grep -qx "STALWART_SETUP=$(wanted)" "$W/site/.env" || fail "$what: the settings are not noted after it is off"
  ok "$what: the mail server is told with every change, and only then"
fi

if part "a limit and two addresses that only the mail server uses"; then
  given
  printf '#!/bin/bash\n. scripts/lib.sh\necho "$(setting MAIL_FORWARDED_PER_HOUR) $(setting MAIL_REPORTS_TO) $(setting MAIL_POSTMASTER_TO)" >> "$W/world/told"\n' > "$W/site/scripts/add-node.sh"
  echo > "$W/site/scripts/stalwart_bootstrap.py"
  rm -f "$W/world/told"
  run scripts/deploy.sh apply || fail "$what: apply does not work"
  [[ ! -e "$W/world/told" ]] || fail "$what: the mail server is set up again although nothing changed"
  times=0
  for change in MAIL_FORWARDED_PER_HOUR=50 MAIL_REPORTS_TO=complaints@post.example.com MAIL_POSTMASTER_TO=somebody@elsewhere.example; do
    set_to "${change%%=*}" "${change#*=}"
    for again in first second; do
      run scripts/deploy.sh apply || fail "$what: apply does not work after ${change%%=*}"
      [[ "$again" == second ]] || ((times += 1))
      [[ "$(wc -l < "$W/world/told" 2>/dev/null || echo 0)" == "$times" ]] || fail "$what: ${change%%=*} did not reach the mail server once ($again time)"
    done
    tail -1 "$W/world/told" | grep -qF -- "${change#*=}" || fail "$what: it was told something else: $(tail -1 "$W/world/told")"
  done
  ok "$what: each change reaches it with apply, and only a change"
fi

if part "a new key of the storage"; then
  run scripts/deploy.sh apply || fail "$what: apply does not work"
  set_to BACKUP_S3_KEY_SECRET NewKeyOfTheStorage
  run scripts/restore.sh platform --newest || true
  grep -q NewKeyOfTheStorage "$W/world/storage" 2>/dev/null || fail "$what: restore.sh uses the old one"
  ok "$what: restore.sh uses it at once"
fi

# --- The way back to a version that knows less

# 1.0.0 runs, and the version before is here with its files. Its services have no import worker.
versions() { # settings of the mail server that the version before has
  local version
  for version in 0.11.0 1.0.0; do
    mkdir -p "$W/site/releases/$version"
    cp -a "$W/site/scripts" "$W/site/infrastructure" "$W/site/releases/$version/"
    mkdir -p "$W/site/docs" "$W/site/releases/$version/docs"
    echo "for $version" > "$W/site/releases/$version/docs/read.md"
    echo "IMAGE_PLATFORM=platform:$version" > "$W/site/releases/$version/images.env"
  done
  cp "$W/site/releases/1.0.0/docs/read.md" "$W/site/docs/"
  sed -i "s/^mail_setup=.*/mail_setup=$1/" "$W/site/releases/0.11.0/scripts/lib.sh"
  # No version before this one knows plans from another portal.
  sed -i '/RM__SELLING__/d' "$W/site/releases/0.11.0/infrastructure/compose/base.yml"
  given
  printf '%s\n' postgres mail-postgres redis resolver stalwart api provisioning-worker billing-worker \
    monitoring-worker usage-worker notification-worker admin-portal reseller-portal customer-portal \
    webmail-gateway webmail proxy > "$W/world/services"
  touch "$W/world/strict"
  local name
  while read -r name; do state "$name" running healthy; done < "$W/world/services"
}

if part "a way back that would cut off lists and second domains"; then
  versions 12
  echo 0.11.0 > "$W/site/releases/previous"
  printf '%s\n' "second domains|2" "lists|3" "shared mailboxes|1" "imports of old mail|4" > "$W/world/groups"
  refuses scripts/deploy.sh rollback
  for words in "0.11.0 does not know" "2 second domains" "3 lists" "1 shared mailboxes" "4 imports of old mail" \
    "goes back to its sender" "scripts/deploy.sh rollback --anyway"; do says "$words"; done
  never_says "automatic replies"
  # The switch is not for domains on their way.
  echo moving.test > "$W/world/moves"
  refuses scripts/deploy.sh rollback --anyway
  says "moving.test"
  rm "$W/world/moves"
  run scripts/deploy.sh rollback --anyway || fail "$what: does not go back although somebody wants it"
  says "Version 0.11.0 works"
  says "2 second domains"
  says "scripts/deploy.sh upgrade"
  never_says "no such service"
  grep -qx "VERSION=0.11.0" "$W/site/.env" || fail "$what: another version runs"
  ok "$what: refused with numbers, and possible for whoever wants it"
fi

if part "a way back that forgets automatic replies"; then
  versions 17
  echo 0.11.0 > "$W/site/releases/previous"
  printf '%s\n' "lists|3" "automatic replies|2" > "$W/world/groups"
  refuses scripts/deploy.sh rollback
  says "2 automatic replies"
  says "filters"
  never_says "3 lists"
  ok "$what: says which, and not what the version before knows"
fi

if part "a way back that forgets rules for signing in, and phones"; then
  versions 19
  echo 0.11.0 > "$W/site/releases/previous"
  printf '%s\n' "lists|3" "automatic replies|2" "companies and resellers with rules for signing in|4" \
    "mailboxes whose last change is not on the mail server yet, perhaps the end of such a rule|6" \
    "companies whose phones synchronize by ActiveSync|5" > "$W/world/groups"
  refuses scripts/deploy.sh rollback
  says "4 companies and resellers with rules for signing in. Nobody enforces them"
  says "5 companies whose phones synchronize by ActiveSync. These phones get nothing"
  says "6 mailboxes whose last change is not on the mail server yet, perhaps the end of such a rule. Wait some minutes"
  never_says "3 lists"
  never_says "2 automatic replies"
  ok "$what: says which, and not what the version before knows"
fi

if part "a way back that forgets plans from another portal"; then
  versions "$(sed -n 's/^mail_setup=//p' scripts/lib.sh)"
  echo 0.11.0 > "$W/site/releases/previous"
  printf '%s\n' "lists|3" "companies whose phones synchronize by ActiveSync|5" \
    "customers and resellers that got a plan or a total from another portal|7" > "$W/world/groups"
  refuses scripts/deploy.sh rollback
  says "7 customers and resellers that got a plan or a total from another portal. Their limits stay"
  says "renews and blocks"
  never_says "3 lists"
  never_says "ActiveSync"
  ok "$what: says what it would do, and not what the version before knows"
fi

if part "a way back that forgets rules for mail"; then
  versions 22
  echo 0.11.0 > "$W/site/releases/previous"
  printf '%s\n' "lists|3" "companies whose phones synchronize by ActiveSync|5" "companies with rules for their mail|7" > "$W/world/groups"
  refuses scripts/deploy.sh rollback
  says "7 companies with rules for their mail. The mail server applies what it has"
  never_says "3 lists"
  never_says "5 companies"
  ok "$what: says so, and not what the version before knows"
fi

if part "a way back that cuts off nothing"; then
  versions 12
  echo 0.11.0 > "$W/site/releases/previous"
  : > "$W/world/groups"
  run scripts/deploy.sh rollback || fail "$what: refused"
  says "Nothing that people have done since was lost"
  # An upgrade that was cut off before the database knew any of it.
  begin
  versions 12
  printf 'FROM=0.11.0\nTO=1.0.0\n' > "$W/site/.upgrade"
  run scripts/deploy.sh rollback || fail "$what: refused after an upgrade that was cut off early"
  # The version before knows all of it, also moves.
  begin
  versions "$(sed -n 's/^mail_setup=//p' scripts/lib.sh)"
  echo 0.11.0 > "$W/site/releases/previous"
  echo "lists|3" > "$W/world/groups"
  echo moving.test > "$W/world/moves"
  run scripts/deploy.sh rollback || fail "$what: refused although the version before knows lists"
  # Version 0.12 has lists, but no automatic replies.
  begin
  versions 17
  echo 0.11.0 > "$W/site/releases/previous"
  echo "lists|3" > "$W/world/groups"
  run scripts/deploy.sh rollback || fail "$what: refused because of lists that the version before knows"
  ok "$what: goes on without a question"
fi

if part "an upgrade after a way back"; then
  versions 12
  printf 'FROM=0.11.0\nTO=1.0.0\n' > "$W/site/.upgrade"
  : > "$W/world/groups"
  run scripts/deploy.sh finish-upgrade || fail "$what: does not work"
  says "Version 1.0.0 works"
  grep -qx "groups written again" "$W/world/done" || fail "$what: names and members of lists would wait for their day"
  # One that fails goes back by itself, and then says what that means.
  begin
  versions 12
  printf 'FROM=0.11.0\nTO=1.0.0\n' > "$W/site/.upgrade"
  echo "lists|3" > "$W/world/groups"
  state api exited none
  ! run scripts/deploy.sh finish-upgrade || fail "$what: is content with an API that does not run"
  says "3 lists"
  ok "$what: mail for second names and lists is not left waiting"
fi

# --- What is in a release

if part "what is in a release"; then
  git ls-files --cached --others --exclude-standard -- scripts infrastructure docs CHANGELOG.md API.md FEATURES.md | sort -u |
    while IFS= read -r name; do [[ ! -e "$name" ]] || echo "$name"; done | scripts/release.sh contents > "$W/said"
  for name in deploy lib add-node restore after-restore doctor; do says "scripts/$name.sh"; done
  for name in API FEATURES CHANGELOG; do says "$name.md"; done
  for name in dev-up.sh build-images.sh test-settings.sh api- check- release.sh; do never_says "scripts/$name"; done
  # Nobody is sent to a script that is not there.
  rm -rf "${W:?}/release"
  mkdir "$W/release"
  tar -T "$W/said" -c | tar -x -C "$W/release"
  (cd "$W/release" && grep -roE '(scripts|infrastructure/backup)/[a-z_-]+\.(sh|py|sql)' scripts infrastructure/monitoring infrastructure/backup | sort -u) |
    while IFS=: read -r file name; do
      # The files of the backup images name theirs from their own folder.
      [[ -e "$W/release/$name" || -e "$W/release/infrastructure/backup/$name" ]] || echo "$file names $name"
      # Those with dev-up.sh say it in a development system only, see above.
    done | grep -vE ' names scripts/test-|^scripts/(add-node|restore-mailbox)\.sh names scripts/dev-up\.sh' > "$W/said" || true
  [[ ! -s "$W/said" ]] || fail "$what: names scripts that are not in it"
  ok "$what: nothing for the development, and no word of it"
fi
