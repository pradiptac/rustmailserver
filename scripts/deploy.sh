#!/usr/bin/env bash
# Runs a production system on this server. Everything is in the folder of the release, for
# example /opt/resellermail. As root:
#   scripts/deploy.sh install [--from FOLDER]    a new system. Asks for what it needs. Can be
#                                                started again at any time, also after an error
#   scripts/deploy.sh upgrade VERSION [--from FOLDER]
#   scripts/deploy.sh rollback [--anyway]        back to the version before. --anyway: also if it
#                                                does not know lists, second domains and the like
#   scripts/deploy.sh status
#   scripts/deploy.sh apply                      after a change in .env
#   scripts/deploy.sh mail                       gives the mail server all settings and new keys again
#   scripts/deploy.sh certificate                the mail server tries again to get one
#   scripts/deploy.sh records                    the DNS records to set
#
# --from FOLDER: takes the release (resellermail-VERSION.tar.gz, images-VERSION.tar.gz and
# SHA256SUMS) from this folder and nothing from the registry.
#
# .env has all settings and secrets. Only root can read it. docs/10-docker-deployment.md
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
. scripts/lib.sh
fail() { echo; echo "$*" >&2; exit 1; }
step() { echo; echo "==> $*"; }
usage() { sed -n '2,18p' "$0" >&2; exit 2; }

# --- Settings

secret() { openssl rand -hex 24; }
has() { [[ -n "$(sed -n "s/^$1=//p" .env 2>/dev/null)" ]]; }
# Without a value: takes it out.
put() { # name [value]
  if (($# < 2)); then store .env "$1" < /dev/null; else store .env < <(printf '%s=%s\n' "$1" "$2"); fi
}
add() { has "$1" || put "$1" "$("${@:2}")"; } # name command...
answer='' # of the last question
about='' # what comes before the next question
question() { # text
  [[ -z "$about" ]] || echo "$about"
  about=''
  read -rp "$1" answer || fail "No answer. Start this again; what is done stays done."
}
# Asks only for what is not in .env yet.
ask() { # name text pattern [default]
  has "$1" && return
  while true; do
    question "$2${4:+ [$4]}: "
    answer="${answer:-${4:-}}"
    [[ ! "$answer" =~ $3 ]] || break
    [[ -t 0 ]] || fail "Not possible for $1: \"$answer\""
    echo "  That is not possible. Please try again."
  done
  put "$1" "$answer"
}
# Nobody sees it on the screen, and it is no argument of a program, which others could see.
ask_secret() { # name text [optional]
  # Also an empty one is an answer.
  ! grep -q "^$1=" .env || return 0
  [[ -z "$about" ]] || echo "$about"
  about=''
  while true; do
    read -rsp "$2: " answer || fail "No answer. Start this again; what is done stays done."
    echo
    [[ -z "$answer" && -z "${3:-}" ]] || [[ "$answer" =~ [[:space:]] ]] || break
    [[ -t 0 ]] || fail "Nothing was given for $1"
  done
  put "$1" "$answer"
}
yes() { # text
  question "$1 [yes/no]: "
  [[ "$answer" == yes ]]
}
name='^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}$'
email='^[^[:space:]@]+@[^[:space:]@]+\.[^[:space:]@]+$'

# --- One at a time

lock() {
  exec 8>.deploy.lock
  # Something that a killed run has started may still be at work.
  flock -w "${DEPLOY_WAIT:-60}" 8 || fail "Another run of this script is going on. Wait for it."
  # And never during a restore.
  exec 9<scripts/restore.sh
  flock -n 9 || fail "scripts/restore.sh or scripts/after-restore.sh is going on. Wait for it."
}
sql() { compose exec -T postgres psql -XAtq -v ON_ERROR_STOP=1 -U postgres -d resellermail_platform -c "$1"; }
not_restored() {
  local restored
  restored="$(sql "SELECT array_to_string(infrastructure.recovery_needed(), ', ')")" ||
    fail "The database of the platform does not answer. Does it run? docker compose ps -a postgres
If everything is off, for example after a crash of Docker: docker compose up -d
If only the database is: docker compose logs postgres"
  [[ -z "$restored" ]] || fail "Restored and not compared yet: $restored. First run scripts/after-restore.sh"
}

# --- The machine

check_machine() {
  local missing=() tool version free memory
  [[ "$(id -u)" == 0 ]] || fail "Only root can do this."
  [[ "$(uname -m)" == x86_64 ]] || fail "The images are for x86_64 only, and this is $(uname -m)."
  grep -qE '^ID=(debian|ubuntu)$' /etc/os-release || fail "Only Debian and Ubuntu were tried. This is another system."
  for tool in openssl:openssl python3:python3 curl:curl nft:nftables flock:util-linux; do
    command -v "${tool%%:*}" >/dev/null || missing+=("${tool#*:}")
  done
  ((${#missing[@]} == 0)) || fail "Missing on this server. Install it with:
  apt-get update && apt-get install ${missing[*]}"
  version="$(docker version --format '{{.Server.Version}}' 2>/dev/null)" || fail "Docker is missing or does not run.
Install Docker Engine from Docker's own packages: https://docs.docker.com/engine/install/"
  ((${version%%.*} >= 28)) || fail "Docker is too old: $version. At least 28 is needed, from https://docs.docker.com/engine/install/"
  # Without it, a crash of Docker leaves every container off until a person comes.
  [[ "$(docker info -f '{{.LiveRestoreEnabled}}')" == true ]] || fail "The containers of this server would stay off after a crash of Docker.
Write this into /etc/docker/daemon.json, beside what is there:
  { \"live-restore\": true }
Then: systemctl reload docker"
  version="$(docker compose version --short 2>/dev/null || echo 0)"
  version="${version#v}"
  [[ "$(printf '%s\n' 2.30 "$version" | sort -V | head -1)" == 2.30 ]] ||
    fail "Docker Compose is missing or too old. At least 2.30 is needed: apt-get install docker-compose-plugin"
  # Not on the first run only: an older one may have left them open.
  chmod 700 .
  free="$(($(df --output=avail -k "$(docker info -f '{{.DockerRootDir}}')" | tail -1) / 1000000))"
  ((free >= ${DEPLOY_LEAST_GB:-30})) || fail "Only $free GB are free where Docker keeps its data. At least ${DEPLOY_LEAST_GB:-30} are needed."
  memory="$(awk '/^MemTotal/ { print int($2 / 1000000) }' /proc/meminfo)"
  ((memory >= 15)) || echo "Note: this server has $memory GB of memory. For real customers it should have 16 or more."
  [[ "$(timedatectl show -p NTPSynchronized --value 2>/dev/null || true)" != no ]] ||
    echo "Note: the clock of this server is not synchronized. Sign-in with a second step and certificates need the right time."
}
# Before the first start only: later our own containers use them.
check_ports() {
  [[ -z "$(compose ps -q 2>/dev/null)" ]] || return 0
  local used
  used="$(python3 - <<'PY'
import socket
for port in (25, 80, 443, 465, 587, 993, 995, 4190):
    with socket.socket() as s:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            s.bind(("0.0.0.0", port))
        except OSError:
            print(port, end=" ")
PY
)"
  [[ -z "$used" ]] || fail "Something else on this server uses port ${used% }. Often it is a mail program: systemctl disable --now postfix exim4"
}
has_ipv6() { [[ -n "$(ip -6 route show default 2>/dev/null)" && "$(cat /proc/sys/net/ipv6/conf/all/disable_ipv6 2>/dev/null)" == 0 ]]; }
own_address() { # -4|-6
  ip "$1" route get "$([[ "$1" == -4 ]] && echo 1.1.1.1 || echo 2606:4700:4700::1111)" 2>/dev/null | sed -n 's/.* src \([^ ]*\).*/\1/p'
}

# --- Images and releases

version_here() { cat VERSION 2>/dev/null || fail "There is no file VERSION. Unpack a release into this folder."; }
# Where a release is in the registry, from the lock file of the one that is here.
registry() { sed -n 's/^IMAGE_PLATFORM \(.*\)-platform@.*/\1/p' images.lock; }
log_in() { # address
  local host="${1%%/*}"
  [[ "$host" == *.* ]] || return 0
  ! grep -q "\"$host\"" "${DOCKER_CONFIG:-$HOME/.docker}/config.json" 2>/dev/null || return 0
  echo "The images are in the private registry $host. Use a token that can only read packages."
  question "User name there: "
  local user="$answer"
  read -rsp "Token: " answer || fail "No answer."
  echo
  docker login "$host" -u "$user" --password-stdin <<<"$answer" 2> >(grep -v -i 'unencrypted\|credential' >&2) || fail "$host does not accept them."
}
sums() { # folder files...
  (cd "$1" && for file in "${@:2}"; do grep -E "  $file\$" SHA256SUMS || { echo "$file is not in SHA256SUMS" >&2; exit 1; }; done | sha256sum --check --quiet) ||
    fail "The checksums in $1 are wrong. Nothing was changed."
}
# Gets all images of an unpacked release, and writes down in images.env which ones to use.
get_images() { # folder-of-the-release version [folder-with-files]
  local folder="$1" version="$2" from="${3:-}" name locked local_name reference label new="$1/images.env.new"
  : > "$new"
  if [[ -n "$from" ]]; then
    sums "$from" "images-$version.tar.gz"
    gunzip -c "$from/images-$version.tar.gz" | docker load -q >/dev/null || fail "Docker cannot load $from/images-$version.tar.gz"
  else
    log_in "$(sed -n 's/^IMAGE_PLATFORM \([^ ]*\).*/\1/p' "$folder/images.lock")"
  fi
  while read -r name locked local_name; do
    [[ -n "$name" && "$name" != \#* ]] || continue
    reference="$locked"
    if [[ -n "$from" ]]; then
      reference="$local_name"
    elif ! docker image inspect "$reference" >/dev/null 2>&1; then
      echo "    ${reference%@*}"
      docker pull -q "$reference" >/dev/null || fail "Cannot get $reference. Nothing was changed."
    fi
    [[ "$(docker image inspect -f '{{.Os}}/{{.Architecture}}' "$reference" 2>/dev/null)" == linux/amd64 ]] ||
      fail "$reference is missing or not for this machine. Nothing was changed."
    case "$name" in
      IMAGE_PLATFORM | IMAGE_*_PORTAL | IMAGE_BACKUP_FILES)
        label="$(docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.version"}}' "$reference")"
        [[ "$label" == "$version" ]] || fail "$reference is version ${label:-unknown} and not $version. Nothing was changed."
        ;;
    esac
    echo "$name=$reference" >> "$new"
  done < "$folder/images.lock"
  # It can be started, and it is what it should be.
  docker run --rm --network none "$(sed -n 's/^IMAGE_PLATFORM=//p' "$new")" resellermail-api openapi >/dev/null ||
    fail "The program in the new image does not start. Nothing was changed."
  mv "$new" "$folder/images.env"
}
# Makes these images the ones that Compose uses, in one step. `docker compose` and all
# scripts find them in .env.
use_images() { # folder-of-the-release [names to leave as they are...]
  local folder="$1" kept
  shift
  kept="$(printf '%s\n' "$@" | paste -sd'|')"
  store .env < <(grep -vE "^(${kept:-none})=" "$folder/images.env")
}
# The parts of a release that are used from this folder. A file that is the same is not
# touched: whoever uses it goes on.
place_files() { # folder-of-the-release
  local part file mode files
  for part in infrastructure docs scripts; do
    mapfile -t files < <(cd "$1" && find "$part" -type f | sort)
    ((${#files[@]})) || fail "$1/$part is empty. Nothing in $part was changed."
    for file in "${files[@]}"; do
      # Containers read them as other users. The folder above is closed.
      mode=644
      [[ ! -x "$1/$file" ]] || mode=755
      if cmp -s "$1/$file" "$file" && [[ "$(stat -c %a "$file")" == "$mode" ]]; then continue; fi
      place_file "$1/$file" "$file" "$mode"
    done
    # Asks the release itself, so nothing goes because a list is not complete.
    find "$part" -type f | while IFS= read -r file; do [[ -e "$1/$file" ]] || rm -f "$file"; done
    find "$part" -type d -empty -delete
    find "$part" -type d -exec chmod 755 {} +
  done
  for file in images.lock CHANGELOG.md API.md FEATURES.md VERSION; do
    ! [[ -e "$1/$file" ]] || place_file "$1/$file" "$file" "$(stat -c %a "$1/$file")"
  done
  # Versions before 0.12 do not have them, and those of another version would be wrong.
  for file in API.md FEATURES.md; do [[ -e "$1/$file" ]] || rm -f "$file"; done
}
place_file() { # from to mode
  { mkdir -p "$(dirname "$2")" && cp "$1" "$2.new" && chmod "$3" "$2.new" && cmp -s "$1" "$2.new" && mv "$2.new" "$2"; } 2>/dev/null ||
    { rm -f "$2.new"; not_written "$2"; }
}
# The release that was unpacked here, for the way back.
keep_release() {
  local file version; version="$(version_here)"
  [[ ! -d "releases/$version/scripts" ]] || return 0
  rm -rf "releases/$version.new"
  mkdir -p "releases/$version.new"
  cp -a scripts infrastructure docs images.lock VERSION "releases/$version.new/"
  for file in CHANGELOG.md API.md FEATURES.md; do
    [[ ! -e "$file" ]] || cp "$file" "releases/$version.new/"
  done
  mv "releases/$version.new" "releases/$version"
}

# --- Starting

all_services() { compose config --services | grep -vx migrate; }
# Compose makes the new container of a service under another name before it removes the old
# one. If it is cut off there, it takes the unfinished one for the right one afterwards.
clear_unfinished() {
  local id name
  while read -r id name; do
    [[ ! "$name" =~ ^[0-9a-f]{12}_ ]] || docker rm "$id" >/dev/null
  done < <(docker ps -a --filter "label=com.docker.compose.project.working_dir=$PWD/infrastructure/compose" \
    --filter status=created --format '{{.ID}} {{.Names}}')
}
up() { clear_unfinished; compose up -d --wait "$@" 2> >(without_progress >&2); }
start_all() {
  local all restarted=''; mapfile -t all < <(all_services)
  # A program with a wrong password is ill until it gets the file with the right one.
  up --remove-orphans "${all[@]}" || { restart_outdated && [[ -n "$restarted" ]]; } || return 1
  restart_outdated
  up "${all[@]}"
}
# Its volumes belong to root when they are new.
prepare_volumes() {
  compose run --rm --no-deps -T --user 0:0 --cap-add CHOWN --cap-add FOWNER --entrypoint sh proxy \
    -c 'chown 65532:65532 /acme && chmod 700 /acme' 2> >(without_progress >&2) || fail "The volume of the proxy cannot be prepared."
}
end_recovery() {
  unset STALWART_RECOVERY_ADMIN STALWART_RECOVERY_PASSWORD
  # Without the variable the container is made anew, and the administrator is gone. If that
  # does not work, better no mail server than one that is open.
  up --no-deps stalwart || { compose stop stalwart; return 1; }
}
# Runs a function while the mail server has an administrator with a password for this time
# only.
with_administrator() {
  local password; password="$(secret)"
  trap end_recovery EXIT
  up mail-postgres resolver
  export STALWART_RECOVERY_ADMIN="recovery:$password"
  up --no-deps stalwart
  export STALWART_RECOVERY_PASSWORD="$password"
  "$@"
  trap - EXIT
  end_recovery
}
# The mail server signs in with it from its first start on.
new_mail_password() {
  scripts/render-secrets.py >/dev/null
  up mail-postgres
  MAIL_NODE=node01 MAIL_NODE_PASSWORD="$(setting STALWART_DB_PASSWORD)" psql_as_admin -q < infrastructure/postgres/mail-node.sql ||
    fail "The database of the mail server does not take its password: docker compose logs mail-postgres"
}
restart_node() { compose restart stalwart 2>/dev/null; compose up -d --no-deps --wait stalwart 2>/dev/null; }
psql_as_admin() { compose exec -T -e MAIL_NODE -e MAIL_NODE_PASSWORD mail-postgres psql -U postgres "$@"; }
stalwart() {
  STALWART_NODE=node01 STALWART_HOSTNAME="$(setting STALWART_HOSTNAME)" \
    STALWART_PLATFORM_DOMAIN="$(setting STALWART_PLATFORM_DOMAIN)" \
    STALWART_URL="http://$(setting DOCKER_SUBNET 10.213).1.111:8080" python3 scripts/stalwart_bootstrap.py "$@"
}
mail_certificate() {
  local zone; zone="$(setting MAIL_NAMES_ZONE)"
  ACME_DIRECTORY="$(setting ACME_DIRECTORY)" ACME_EMAIL="$(setting ACME_EMAIL)" ACME_RENEW_BEFORE="$(setting ACME_RENEW_BEFORE)" \
    stalwart own-certificate "$(setting MAIL_DNS_ZONE)" /run/secrets/mail_dns_token \
    "$(setting STALWART_HOSTNAME)" ${zone:+"*.$zone"}
}
set_up_mail_server() {
  local subnet host; subnet="$(setting DOCKER_SUBNET 10.213)" host="$(setting STALWART_HOSTNAME)"
  export -f compose restart_node psql_as_admin
  if ! grep -q '^node01 ' .mail-nodes 2>/dev/null; then
    echo "node01 http://$subnet.1.111:8080 $host $(setting PUBLIC_IPV4)$(has PUBLIC_IPV6 && echo ",$(setting PUBLIC_IPV6)") https://$host" > .mail-nodes
  fi
  # Never banned: our processes, and the way of our own containers to the public address.
  STALWART_PLATFORM_DOMAIN="$(setting STALWART_PLATFORM_DOMAIN)" MAIL_TRUSTED="$subnet.1.0/24 $subnet.2.1" \
    MAIL_MOVE_FROM="$subnet.1.0/24" MAIL_RESTART=restart_node MAIL_PSQL=psql_as_admin \
    MAIL_EVENTS_URL=http://monitoring-worker:8000 MAIL_GATEWAY="$subnet.6.253" \
    scripts/add-node.sh node01 2> >(grep -vE '^(The certificate of node01|Customers cannot use the permanent names)' >&2)
  stalwart resolver "$subnet.1.253"
  mail_certificate
  # New keys: this has to be the last step.
  put STALWART_SETUP "$(mail_setup_wanted)"
}
# Every time, so that a new password in .env needs nothing else. Those of the platform itself
# are not among them: PLATFORM_APP_PASSWORD and PLATFORM_OWNER_PASSWORD are changed by hand.
metrics_roles() {
  # With &&, because `apply` calls this where bash goes on after an error.
  up postgres mail-postgres &&
    metrics_role postgres METRICS_DB_PASSWORD &&
    metrics_role mail-postgres MAIL_METRICS_DB_PASSWORD
}
metrics_role() { # service password
  METRICS_PASSWORD="$(setting "$2")" compose exec -T -e METRICS_PASSWORD -e PGOPTIONS=-cclient_min_messages=warning "$1" \
    psql -U postgres -q < infrastructure/postgres/monitoring.sql
}
# The last error that a program has written, in one line and without codes for the terminal.
# Ours write JSON, and what a check finds only as a warning. Two lines say nothing: that the
# answer to the check was an error, and that nobody could look yet whether a database was restored.
last_error() { # service
  compose logs --no-log-prefix --no-color --tail 200 "$1" 2>/dev/null | python3 -c '
import json, re, sys
found = ""
for line in sys.stdin.buffer.read().decode(errors="replace").splitlines():
    try:
        entry = json.loads(line)
        fields = entry["fields"]
        if entry["level"] in ("ERROR", "WARN") and fields.get("message") != "response failed" and fields.get("error") != "not compared":
            found = ": ".join(str(fields[name]) for name in ("message", "error") if fields.get(name))
    except (ValueError, KeyError, TypeError, AttributeError):
        if re.search(r"\b(error|fatal|panic|refused|denied|invalid|failed|cannot|no space)\b", line, re.I):
            found = line
print(" ".join("".join(c if c.isprintable() else " " for c in found).split())[:200])'
}
# What is wrong with a part, or nothing.
trouble() { # service
  local id state said=''
  # The one that runs, if there is also one that a cut has left.
  id="$(compose ps -q "$1" 2>/dev/null | head -1)"
  [[ -n "$id" ]] || id="$(compose ps -aq "$1" 2>/dev/null | head -1)"
  [[ -n "$id" ]] || { echo "is not there"; return; }
  state="$(docker inspect -f '{{.State.Status}} {{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}' "$id" 2>/dev/null)"
  case "$state" in
    "running healthy" | "running none") return ;;
    created*) echo "was not started: it waits for another part"; return ;;
    running\ starting) state="is still starting" ;;
    running*) state="runs, but its check fails" ;;
    restarting*) state="starts again and again" ;;
    *) state="has stopped" ;;
  esac
  said="$(last_error "$1")"
  if [[ -n "$said" ]]; then
    state+=". Last error: $said"
  else
    said="$(docker inspect -f '{{if .State.Health}}{{range .State.Health.Log}}{{println .Output}}{{end}}{{end}}' "$id" 2>/dev/null | grep . | tail -1 | tr -cd '[:print:]' | cut -c1-200)"
    [[ -z "$said" ]] || state+=". Its check says: $said"
  fi
  echo "$state"
}
# Whether the whole system does its work, seen from outside. Names all parts that do not.
healthy() {
  local name host code wrong broken=() lines=()
  for name in $(all_services); do
    wrong="$(trouble "$name")"
    [[ -z "$wrong" ]] || { broken+=("$name"); lines+=("  $name $wrong"); }
  done
  if ((${#broken[@]})); then
    printf '%s\n' "These parts do not work:" "${lines[@]}" "More about one of them: docker compose logs --tail 50 ${broken[0]}" >&2
    return 1
  fi
  compose exec -T api curl -fsS -m 10 http://127.0.0.1:8000/health/ready >/dev/null ||
    { echo "The API is not ready. Last error: $(last_error api)" >&2; return 1; }
  for host in ADMIN_HOST RESELLER_HOST CUSTOMER_HOST; do
    host="$(setting "$host")"
    # Longer than the first answer of a portal takes.
    code="$(curl -sS -m 30 -o /dev/null -w '%{http_code}' --noproxy '*' --resolve "$host:443:127.0.0.1" -L "https://$host/")" || code="$code no connection"
    [[ "$code" == 200 ]] || { echo "https://$host answers with $code." >&2; broken+=("$host"); }
  done
  ((${#broken[@]} == 0))
}
wait_for_web_certificate() {
  local host; host="$(setting ADMIN_HOST)"
  echo "waiting for the certificate of the portals"
  for _ in $(seq 100); do
    ! curl -s -m 10 -o /dev/null --noproxy '*' --resolve "$host:443:127.0.0.1" "https://$host/" || return 0
    sleep 3
  done
  compose logs --no-log-prefix --tail 400 proxy | grep -i 'acme\|certificate' | grep -E 'ERR|WRN' | tail -5 >&2 || true
  fail "The portals have no valid certificate after five minutes. Above is what the proxy says. Often the token for DNS is wrong
(WEB_DNS_TOKEN in .env). Correct it, then start this again."
}

# --- install

# Finds the zone of a name, and so also whether the token is right.
dns_zone() { # name token-setting
  local zone="$1" found
  while [[ "$zone" == *.* ]]; do
    found="$(curl -sS -m 20 --config <(echo "header = \"Authorization: Bearer $(setting "$2")\"") \
      "https://api.cloudflare.com/client/v4/zones?name=$zone" |
      python3 -c 'import json, sys; answer = json.load(sys.stdin); print(answer["result"][0]["name"] if answer.get("success") and answer["result"] else "refused" if not answer.get("success") else "")')" || return 1
    [[ "$found" != refused ]] || return 1
    [[ -z "$found" ]] || { echo "$found"; return 0; }
    zone="${zone#*.}"
  done
  return 1
}
questions() {
  local web zone
  about="
Names. All of them must be your own, in domains that are at Cloudflare. Press Enter for what
is in [ ]."
  ask BRAND_ZONE "Domain of the portals. Every brand gets a name directly below it, such as acme.example.com" "$name"
  web="$(setting BRAND_ZONE)"
  ask ADMIN_HOST "Address of the admin portal" "$name" "admin.$web"
  ask RESELLER_HOST "Address of the reseller portal" "$name" "reseller.$web"
  ask CUSTOMER_HOST "Address of the customer portal" "$name" "my.$web"
  ask WEBMAIL_HOST "Address of the webmail" "$name" "webmail.$web"
  ask STALWART_HOSTNAME "Name of the mail server. It must also be the name of its address (reverse DNS)" "$name" "mail1.$web"
  ask STALWART_PLATFORM_DOMAIN "Domain for mail of the platform itself, used by nothing else" "$name" "post.$web"
  ask MAIL_REPORTS_TO "Address in that domain for reports of others about mail. A program reads them" "$email" "reports@$(setting STALWART_PLATFORM_DOMAIN)"
  ask MAIL_POSTMASTER_TO "Address of a person elsewhere, for mail to postmaster@ and abuse@" "$email"
  # What arrives there may be about this mail server not working.
  [[ "$(setting MAIL_POSTMASTER_TO | tr '[:upper:]' '[:lower:]')" != *[@.]"$(setting STALWART_PLATFORM_DOMAIN)" ]] || {
    put MAIL_POSTMASTER_TO
    fail "The address for postmaster@ and abuse@ must be outside of $(setting STALWART_PLATFORM_DOMAIN). Start this again and give another one."
  }
  ask PUBLIC_IPV4 "Public IPv4 address of this server" '^([0-9]{1,3}\.){3}[0-9]{1,3}$' "$(own_address -4)"
  if ! grep -q '^IPV6=' .env; then
    if has_ipv6; then put IPV6 true; else put IPV6 false; fi
  fi
  if [[ "$(setting IPV6)" == true ]]; then
    ask PUBLIC_IPV6 "Public IPv6 address of this server" '^[0-9a-f:]+$' "$(own_address -6)"
  fi

  if ! grep -q '^MAIL_NAMES_ZONE=' .env; then
    question "Domain for the permanent names of customers' domains, or nothing: "
    [[ -z "$answer" || "$answer" =~ $name ]] || fail "Not possible: $answer"
    put MAIL_NAMES_ZONE "$answer"
  fi

  about="
Tokens of Cloudflare, with the rights \"Zone: Read\" and \"DNS: Edit\" for these domains only. You
do not see what you type."
  ask ACME_EMAIL "Your email address, for the authority that makes the certificates" "$email"
  ask_secret WEB_DNS_TOKEN "Token for the domain of $web"
  ask_secret MAIL_DNS_TOKEN "Token for the domain of $(setting STALWART_HOSTNAME)$(has MAIL_NAMES_ZONE && echo " and that of $(setting MAIL_NAMES_ZONE)")"
  if has MAIL_NAMES_ZONE; then
    ask_secret MAIL_NAMES_CLOUDFLARE_TOKEN "Token for $(setting MAIL_NAMES_ZONE), with which the platform sets them"
  fi

  about="
Emails of the platform itself. They need a provider elsewhere: whoever forgot a password
must get an email also when our mail server does not work."
  ask SMTP_HOST "Its mail server" "$name"
  ask SMTP_PORT "Port" '^(465|587|2525)$' 465
  has SMTP_TLS || put SMTP_TLS "$([[ "$(setting SMTP_PORT)" == 465 ]] && echo implicit || echo starttls)"
  ask SMTP_USERNAME "User name" '^[^[:space:]]+$'
  ask_secret SMTP_PASSWORD "Password"
  ask SMTP_FROM "Sender of these emails" "$email" "no-reply@$web"

  about="
Alarms. Without them nobody hears of a problem."
  ask ALERT_EMAIL_TO "Email address for alarms, not on this server" "$email" "$(setting MAIL_POSTMASTER_TO)"
  has ALERT_EMAIL_HOST || {
    put ALERT_EMAIL_HOST "$(setting SMTP_HOST):$(setting SMTP_PORT)"
    put ALERT_EMAIL_FROM "$(setting SMTP_FROM)"
    put ALERT_EMAIL_USERNAME "$(setting SMTP_USERNAME)"
    put ALERT_EMAIL_PASSWORD "$(setting SMTP_PASSWORD)"
  }
  if ! grep -q '^ALERT_WATCHDOG_URL=' .env; then
    question "Address of a watchdog service that is called every minute (such as healthchecks.io), or nothing: "
    [[ -z "$answer" || "$answer" =~ ^https?://[^[:space:]/]+[^[:space:]]*$ ]] || fail "Not possible: $answer. It begins with https://. Start this again."
    put ALERT_WATCHDOG_URL "$answer"
  fi

  about="
Backup storage, compatible with S3, at another company or place. The bucket must keep older
versions, and its key must not be able to delete them: docs/15-monitoring-and-recovery.md"
  ask BACKUP_S3_ENDPOINT "Address of the storage, without https://" '^[a-z0-9.-]+(:[0-9]+)?$'
  ask BACKUP_S3_REGION "Region" '^[A-Za-z0-9-]+$' us-east-1
  ask BACKUP_S3_BUCKET "Name of the bucket" '^[a-z0-9.-]+$'
  ask BACKUP_S3_KEY_ID "ID of the key" '^[^[:space:]]+$'
  ask_secret BACKUP_S3_KEY_SECRET "Its secret part"
  about=''
  zone="$(dns_zone "$web" WEB_DNS_TOKEN)" || { put WEB_DNS_TOKEN; fail "Cloudflare does not let the first token read the domain of $web. Start this again and give another one."; }
  zone="$(dns_zone "$(setting STALWART_HOSTNAME)" MAIL_DNS_TOKEN)" || { put MAIL_DNS_TOKEN; fail "Cloudflare does not let the second token read the domain of $(setting STALWART_HOSTNAME). Start this again and give another one."; }
  put MAIL_DNS_ZONE "$zone"
  ! has MAIL_NAMES_ZONE || dns_zone "$(setting MAIL_NAMES_ZONE)" MAIL_DNS_TOKEN >/dev/null ||
    { put MAIL_DNS_TOKEN; fail "Cloudflare does not let the second token read the domain of $(setting MAIL_NAMES_ZONE). Start this again and give another one."; }
}
signing_key() { openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A; }
encryption_key() { echo "$1:$(openssl rand -base64 32)"; }
make_secrets() {
  local setting
  for setting in POSTGRES_PASSWORD PLATFORM_OWNER_PASSWORD PLATFORM_APP_PASSWORD STALWART_DB_PASSWORD \
    MAIL_POSTGRES_PASSWORD REDIS_PASSWORD WEBMAIL_SESSION_SECRET ALERTS_SECRET METRICS_DB_PASSWORD \
    MAIL_METRICS_DB_PASSWORD GRAFANA_PASSWORD BACKUP_REPORT_PASSWORD_PLATFORM BACKUP_REPORT_PASSWORD_FILES \
    BACKUP_REPORT_PASSWORD_NODE01 BACKUP_CIPHER_PLATFORM BACKUP_CIPHER_NODE01; do
    add "$setting" secret
  done
  add AUTH_SIGNING_KEY signing_key
  add WEBMAIL_ADDON_KEY signing_key
  add AUTH_ENCRYPTION_KEYS encryption_key "k$(date +%Y%m)"
  add EMAILS_ENCRYPTION_KEYS encryption_key "e$(date +%Y%m)"
  add IMPORTS_ENCRYPTION_KEYS encryption_key "i$(date +%Y%m)"
  add MAILBOXES_ENCRYPTION_KEYS encryption_key "m$(date +%Y%m)"
}
# The key that opens the copies of the settings must not stay here: whoever takes over this
# server would have it, and if the server is lost, so would be the key.
offline_key() {
  ! has BACKUP_AGE_RECIPIENT || return 0
  local key public
  step "The key for the backup of the settings"
  key="$(docker run --rm --network none --entrypoint age-keygen "$(setting IMAGE_BACKUP_FILES)" 2>/dev/null)" || fail "No key could be made."
  public="$(sed -n 's/^# public key: //p' <<<"$key")"
  cat <<TEXT

Without this key nobody can open the backup of the settings, and without them the other
backups are worth nothing. It is shown now and never again. Put it on paper into a safe, or
into a password manager that does not depend on this server:

$(sed 's/^/    /' <<<"$key")

TEXT
  question "Type its last six characters: "
  [[ "$answer" == "${key: -6}" ]] || fail "That is not right. Start this again; you get a new key."
  put BACKUP_AGE_RECIPIENT "$public"
}
dns_records() {
  local web type address host
  web="$(setting BRAND_ZONE)"
  echo "DNS records to set at your DNS provider. Not through its proxy (\"DNS only\")."
  for type in A:PUBLIC_IPV4 AAAA:PUBLIC_IPV6; do
    address="$(setting "${type#*:}")"
    [[ -n "$address" ]] || continue
    printf '%s\t%s\t%s\n' "*.$web" "${type%%:*}" "$address"
    # What the record above does not cover.
    for host in ADMIN_HOST RESELLER_HOST CUSTOMER_HOST WEBMAIL_HOST; do
      host="$(setting "$host")"
      [[ "${host#*.}" == "$web" ]] || printf '%s\t%s\t%s\n' "$host" "${type%%:*}" "$address"
    done
    [[ -x scripts/own-dns.sh ]] || printf '%s\t%s\t%s\n' "$(setting STALWART_HOSTNAME)" "${type%%:*}" "$address"
  done
  if [[ -x scripts/own-dns.sh ]]; then
    scripts/own-dns.sh
  else
    printf '%s\t%s\t%s\n' "$(setting STALWART_PLATFORM_DOMAIN)" MX "10 $(setting STALWART_HOSTNAME)"
  fi
  echo "Lines with PTR are set where you rent the server (\"reverse DNS\")."
}
first_administrator() {
  [[ "$(sql "SELECT count(*) FROM identity.user_roles WHERE role = 'SUPER_ADMIN'")" == 0 ]] || return 0
  step "The first administrator"
  question "Email address of the first administrator: "
  [[ "$answer" =~ $email ]] || fail "Not an email address: $answer. Start this again."
  compose exec -T api resellermail-api create-admin "$answer"
  echo "To set up two-step sign-in, it asks for a code that comes by email. If no email arrives yet:
  docker compose exec api resellermail-api mfa-setup-code $answer"
}
know_mail_server() {
  local ipv6=NULL
  ! has PUBLIC_IPV6 || ipv6="'$(setting PUBLIC_IPV6)'"
  for _ in $(seq 60); do
    # The monitoring worker enters it.
    [[ -z "$(sql "UPDATE infrastructure.mail_nodes SET ipv4 = coalesce(ipv4, '$(setting PUBLIC_IPV4)'), ipv6 = coalesce(ipv6, $ipv6),
      status = CASE WHEN status = 'new' AND ipv4 IS NULL THEN 'active' ELSE status END WHERE name = 'node01' RETURNING 1")" ]] || return 0
    sleep 1
  done
  fail "The platform does not know its mail server: docker compose logs monitoring-worker"
}
install() {
  local from="${1:-}" version
  check_machine
  lock
  version="$(version_here)"
  [[ ! -s .upgrade ]] || fail "An upgrade was cut off. Finish it with: scripts/deploy.sh upgrade $(sed -n 's/^TO=//p' .upgrade)"
  # Also those of another machine, or of a person who has filled in some of them.
  [[ ! -s .env ]] || check_settings
  touch .env
  chmod 600 .env
  [[ -z "$(tail -c 1 .env)" ]] || echo >> .env
  add COMPOSE_FILE echo infrastructure/compose/base.yml:infrastructure/compose/prod.yml
  production || fail ".env belongs to a development system. Use an empty folder."
  if ! has VERSION; then
    put RM_ENVIRONMENT production
    put STALWART_SETUP 0
  else
    [[ "$(setting VERSION)" == "$version" ]] || fail "This system has version $(setting VERSION), and here is $version. Use: scripts/deploy.sh upgrade"
  fi
  questions
  put STALWART_URL "https://$(setting STALWART_HOSTNAME)"
  add PROMETHEUS_URL echo http://prometheus:9090
  add COMPOSE_PROFILES echo monitoring,grafana,backup
  make_secrets
  add BACKUP_LOG echo on
  # With the answers.
  check_settings

  step "Images of version $version"
  keep_release
  [[ -s "releases/$version/images.env" ]] || get_images "releases/$version" "$version" "$from"
  use_images "releases/$version"
  put VERSION "$version"
  compose config -q || fail "The settings in .env do not fit."
  check_ports
  offline_key
  scripts/render-secrets.py >/dev/null
  # Before any port is open.
  step "Firewall"
  if scripts/firewall.sh status >/dev/null 2>&1; then
    scripts/firewall.sh status
  else
    scripts/firewall.sh show
    if yes "Put these rules in place?"; then
      scripts/firewall.sh apply
    else
      echo "Then use another one that also holds for ports of Docker. Go on without."
    fi
  fi
  scripts/render-monitoring.py 2>/dev/null
  prepare_volumes

  step "Databases"
  if ! up postgres mail-postgres redis resolver; then
    # The settings came from the backup of another machine, and its data is not here yet.
    ! compose logs --tail 20 postgres mail-postgres 2>/dev/null | grep 'there are backups of it' >/dev/null || fail "The settings are from a backup. Now bring back the data, one after the other:
  scripts/restore.sh platform --newest
  scripts/restore.sh node01 --newest
  scripts/after-restore.sh
  scripts/deploy.sh install         this again: it goes on from here"
    fail "A database does not start: docker compose logs postgres mail-postgres redis resolver"
  fi
  compose run --rm --no-deps -T migrate >/dev/null 2>&1 || {
    compose run --rm --no-deps -T migrate 2>&1 | tail -5 >&2
    fail "The database could not be prepared."
  }
  not_restored

  if [[ "$(setting STALWART_SETUP)" != "$(mail_setup_wanted)" ]]; then
    step "Mail server"
    with_administrator set_up_mail_server
    scripts/render-secrets.py >/dev/null
  fi
  step "Monitoring"
  scripts/render-monitoring.py
  metrics_roles
  step "Starting everything"
  start_all || { healthy || true; fail "Not everything works yet. Start this again when the cause is gone."; }
  scripts/backup-reporters.sh
  # From now on an empty volume is an accident.
  if ! has BACKED_UP_SERVERS; then
    put BACKED_UP_SERVERS platform,node01
    start_all
  fi
  # Its keys are in use from here on.
  save_settings
  # They read their settings again. A mistake there is only in their log.
  reload_monitoring
  wait_for_web_certificate
  know_mail_server
  healthy || fail "Not everything works yet. Start this again when the cause is gone."
  first_administrator
  step "DNS"
  dns_records
  cat <<TEXT

Version $version is installed.
  Admin portal   https://$(setting ADMIN_HOST)
  Next           set the DNS records above, then look at everything:
                 scripts/deploy.sh status$([[ ! -x scripts/doctor.sh ]] || echo "
                 scripts/doctor.sh")
  First backup   runs now: docker compose logs -f backup-platform backup-node01
TEXT
}

# --- upgrade and rollback

numbers() { [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Not a version: \"$1\". It looks like 0.10.1"; }
newer() { [[ "$1" != "$2" && "$(printf '%s\n' "$1" "$2" | sort -V | tail -1)" == "$1" ]]; }
# Nothing, if there is none or the container does not answer.
last_backup_hours() { # container
  local newest
  newest="$(compose exec -T "$1" sh -c 'cat /var/lib/pgbackrest/full /var/lib/pgbackrest/differential 2>/dev/null' 2>/dev/null | sort -n | tail -1)" || true
  [[ -z "$newest" ]] || echo $((($(date +%s) - newest) / 3600))
}
get_release() { # version [folder]
  local version="$1" from="${2:-}" archive="resellermail-$1.tar.gz" folder id
  folder="releases/$version"
  [[ ! -d "$folder/scripts" ]] || return 0
  rm -rf "$folder.new" "$folder.archive"
  mkdir -p "$folder.new" "$folder.archive"
  if [[ -n "$from" ]]; then
    cp "$from/$archive" "$from/SHA256SUMS" "$folder.archive/" || fail "$archive or SHA256SUMS is not in $from."
  else
    # The archive lies beside the images, so the server needs one token only, that reads.
    log_in "$(registry)"
    docker pull -q "$(registry)-release:$version" >/dev/null || fail "There is no version $version in the registry."
    id="$(docker create "$(registry)-release:$version" none)"
    docker cp -q "$id:/." "$folder.archive/" || { docker rm "$id" >/dev/null; fail "The release cannot be read."; }
    docker rm "$id" >/dev/null
  fi
  sums "$folder.archive" "$archive"
  tar -xzf "$folder.archive/$archive" -C "$folder.new" --strip-components=1 --no-same-owner
  [[ "$(cat "$folder.new/VERSION")" == "$version" ]] || fail "The archive has another version. Nothing was changed."
  rm -rf "$folder.archive"
  mv "$folder.new" "$folder"
}
upgrade() { # version [folder]
  local version="${1:-}" from="${2:-}" now hours free checked
  [[ "$(id -u)" == 0 ]] || fail "Only root can do this."
  lock
  [[ ! -s .env ]] || check_settings
  if [[ -s .upgrade ]]; then
    [[ "$version" == "$(sed -n 's/^TO=//p' .upgrade)" ]] ||
      fail "An upgrade to $(sed -n 's/^TO=//p' .upgrade) was cut off. Finish it first: scripts/deploy.sh upgrade $(sed -n 's/^TO=//p' .upgrade), or go back: scripts/deploy.sh rollback"
    echo "The upgrade to $version was cut off. It goes on."
    exec scripts/deploy.sh finish-upgrade
  fi
  numbers "$version"
  now="$(setting VERSION)"
  [[ -n "$now" ]] || fail "Nothing is installed here. Use: scripts/deploy.sh install"
  newer "$version" "$now" || fail "This system has version $now. $version is not newer."
  step "From $now to $version. Before anything changes"
  not_restored
  healthy || fail "First repair what does not work now. An upgrade would hide it."
  free="$(($(df --output=avail -k "$(docker info -f '{{.DockerRootDir}}')" | tail -1) / 1000000))"
  ((free >= ${DEPLOY_UPGRADE_GB:-10})) || fail "Only $free GB are free. The new images need up to ${DEPLOY_UPGRADE_GB:-10}."
  if [[ "$(setting BACKUP_LOG)" == on ]]; then
    for server in platform node01; do
      hours="$(last_backup_hours "backup-$server")"
      [[ -n "$hours" ]] || fail "There is no backup of $server yet. Wait for the first one: docker compose logs backup-$server"
      ((hours <= 26)) || fail "The last backup of $server is $hours hours old. First find out why: docker compose logs backup-$server"
    done
  else
    yes "THERE ARE NO BACKUPS. Go on without?" || fail "Nothing was changed."
  fi
  keep_release
  get_release "$version" "$from"
  # The new version may want more of them than this one.
  ! grep -q -- --check "releases/$version/scripts/render-secrets.py" || "releases/$version/scripts/render-secrets.py" --check .env
  step "Images"
  [[ -s "releases/$version/images.env" ]] || get_images "releases/$version" "$version" "$from"
  # Whether the new files and the settings fit, before anything stops.
  checked="$(mktemp)"
  grep -vE '^IMAGE_|^BACKUP_POSTGRES_IMAGE=' .env > "$checked"
  cat "releases/$version/images.env" >> "$checked"
  (cd "releases/$version" && docker compose --project-directory infrastructure/compose --env-file "$checked" -f infrastructure/compose/base.yml \
    -f infrastructure/compose/prod.yml config -q) || { rm -f "$checked"; fail "The new version needs other settings, see CHANGELOG.md in releases/$version. Nothing was changed."; }
  rm -f "$checked"
  if [[ "$(setting BACKUP_LOG)" == on ]]; then
    step "A new backup"
    compose exec -T backup-platform backup.sh full || fail "The backup did not work. Nothing was changed."
    compose exec -T backup-files files.sh now || fail "The backup of the settings did not work. Nothing was changed."
    # The program of the mail server changes its database itself.
    if ! grep -qx "IMAGE_STALWART=$(setting IMAGE_STALWART)" "releases/$version/images.env"; then
      compose exec -T backup-node01 backup.sh differential || fail "The backup of the mail server did not work. Nothing was changed."
    fi
  fi
  printf 'FROM=%s\nTO=%s\n' "$now" "$version" > .upgrade.new
  mv .upgrade.new .upgrade
  # From here on the new version does it: it knows what it needs.
  place_files "releases/$version"
  exec scripts/deploy.sh finish-upgrade
}
# In the order in which they need each other. Nothing stops that stays the same.
start_in_order() {
  up --no-deps postgres mail-postgres redis resolver &&
    { [[ -n "$(setting MIGRATE_WITH)" ]] || migrate; } &&
    up --no-deps stalwart &&
    known api provisioning-worker billing-worker monitoring-worker usage-worker notification-worker import-worker &&
    known admin-portal reseller-portal customer-portal webmail-gateway webmail proxy &&
    start_all
}
# On the way back, the files are those of the version before, and it may not have all of them.
known() { # service...
  local there; mapfile -t there < <(printf '%s\n' "$@" | grep -xF -f <(all_services))
  up --no-deps "${there[@]}"
}
migrate() {
  local said
  # The version before works on meanwhile: migrations only add.
  said="$(compose run --rm --no-deps -T migrate 2>&1)" || { without_progress <<<"$said" | tail -5 >&2; return 1; }
}
finish_upgrade() {
  local version from lost
  lock
  [[ -s .upgrade ]] || fail "No upgrade is going on."
  version="$(sed -n 's/^TO=//p' .upgrade)" from="$(sed -n 's/^FROM=//p' .upgrade)"
  # A kill may have come in the middle of it.
  place_files "releases/$version"
  use_images "releases/$version"
  put MIGRATE_WITH
  step "Starting version $version"
  if scripts/deploy.sh renew-settings && start_in_order && healthy; then
    # Perhaps up again after a way back: each of them would wait for its day.
    knows_groups "$from" || sql "SELECT infrastructure.write_groups_again()" >/dev/null ||
      echo "Note: second domains and lists come back one by one, within a day."
    put VERSION "$version"
    echo "$from" > releases/previous
    rm -f .upgrade
    clean_up "$version" "$from"
    # A new version can bring new keys.
    save_settings
    echo
    echo "Version $version works. If you find a mistake: scripts/deploy.sh rollback"
  else
    # Going back removes the containers, and what they said.
    compose logs --no-color --tail 500 > releases/failed.log 2>&1 || true
    step "Version $version does not work. Back to $from"
    # After a cut a program can be slow to become well once, and that is no reason to frighten.
    scripts/deploy.sh go-back "$from" || { step "Once more"; scripts/deploy.sh go-back "$from"; } ||
      fail "ALSO $from DOES NOT WORK NOW. See: docker compose ps -a. Then start again: scripts/deploy.sh rollback"
    rm -f .upgrade
    lost="$(unknown_to "$from")" || true
    fail "Version $from works again. The database has what version $version added; $from does not mind.${lost:+
$lost}
What the programs said is in releases/failed.log. Then try again."
  fi
}
# This and the way back run in a process of their own: after `if` or before `||`, bash goes on
# after an error.
renew_settings() {
  # Settings that are new in this version.
  make_secrets
  scripts/render-secrets.py >/dev/null
  scripts/render-monitoring.py 2>/dev/null
  [[ "$(setting STALWART_SETUP)" == "$(mail_setup_wanted)" ]] || {
    step "New settings for the mail server"
    scripts/deploy.sh mail-settings
  }
}
# The images and files of the version before. The databases stay: all migrations only add, so
# it can use them. Two programs keep their new version, because they may have changed their own data.
go_back() { # version
  local stays=(IMAGE_STALWART BACKUP_POSTGRES_IMAGE)
  place_files "releases/$1"
  use_images "releases/$1" "${stays[@]}"
  put MIGRATE_WITH true
  scripts/render-secrets.py >/dev/null
  scripts/render-monitoring.py 2>/dev/null
  start_in_order && healthy || return 1
  put VERSION "$1"
}
# The version before does not know that a domain moves together with its second domains, and it
# cannot copy shared mailboxes and lists. It would work on each row by itself and could delete
# what belongs to the main domain. Read through JSON: after an upgrade that was cut off the
# columns may be missing.
moves_in_the_way() {
  sql "SELECT string_agg(DISTINCT d.name, ', ') FROM infrastructure.mail_moves m
    JOIN mail.domains d ON d.id = m.domain_id
    WHERE m.status IN ('copying', 'closing', 'redirecting')
      OR (m.status = 'planned' OR m.status = 'cancelled' AND m.clean_at IS NOT NULL) AND (
        to_jsonb(m)->>'main_move_id' IS NOT NULL
        OR to_jsonb(d)->>'catch_all_mailbox_id' IS NOT NULL
        OR EXISTS (SELECT 1 FROM infrastructure.mail_moves f
                   WHERE to_jsonb(f)->>'main_move_id' = m.id::text)
        OR EXISTS (SELECT 1 FROM mail.domains o WHERE to_jsonb(o)->>'main_domain_id' = d.id::text)
        OR EXISTS (SELECT 1 FROM mail.mailboxes b
                   WHERE b.domain_id = d.id AND to_jsonb(b)->>'kind' = 'shared')
        OR EXISTS (SELECT 1 FROM mail.mail_forwarders l
                   WHERE l.domain_id = d.id AND to_jsonb(l)->>'kind' = 'list'))"
}
# Lists, second domains, shared mailboxes and imports came with these settings of the mail server.
knows_groups() { # version
  local settings; settings="$(sed -n 's/^mail_setup=//p' "releases/$1/scripts/lib.sh")"
  ((${settings:-0} >= 14))
}
# Automatic replies came with these.
knows_absences() { # version
  local settings; settings="$(sed -n 's/^mail_setup=//p' "releases/$1/scripts/lib.sh")"
  ((${settings:-0} >= 18))
}
# Rules for signing in, two-step sign-in of mailboxes from the portal, and phones came with these.
knows_sign_in_rules() { # version
  local settings; settings="$(sed -n 's/^mail_setup=//p' "releases/$1/scripts/lib.sh")"
  ((${settings:-0} >= 22))
}
# Plans from another portal came with this setting. The mail server has no part in them.
knows_given_plans() { # version
  grep -q RM__SELLING__ELSEWHERE "releases/$1/infrastructure/compose/base.yml" 2>/dev/null
}
# Rules of a company for its mail came with these.
knows_mail_rules() { # version
  local settings; settings="$(sed -n 's/^mail_setup=//p' "releases/$1/scripts/lib.sh")"
  ((${settings:-0} >= 23))
}
# What the version before does to them, as tried with 0.11.0: scripts/test-way-back.sh. Says
# nothing if there are none, or if the upgrade never came to the database.
unknown_to() { # version
  local what count found
  ! { knows_given_plans "$1" && knows_mail_rules "$1"; } || return 0
  found="$(sql "SELECT to_regprocedure('infrastructure.unknown_before()') IS NOT NULL")" || return 1
  [[ "$found" == t ]] || return 0
  found="$(sql "SELECT what, how_many FROM infrastructure.unknown_before()")" || return 1
  local newest='companies and resellers with rules|two-step sign-in|companies whose phones|mailboxes whose last change|plan or a total|rules for their mail'
  if knows_sign_in_rules "$1"; then
    found="$(grep -E 'plan or a total|rules for their mail' <<<"$found" || true)"
  elif knows_absences "$1"; then
    found="$(grep -E "$newest" <<<"$found" || true)"
  elif knows_groups "$1"; then
    found="$(grep -E "^automatic replies\||$newest" <<<"$found" || true)"
  fi
  [[ -n "$found" ]] || return 0
  echo "Version $1 does not know all that people have here:"
  while IFS='|' read -r what count; do
    case "$what" in
      "second domains") what+=". Within a day, mail to the names in them goes back to its sender" ;;
      lists) what+=". Members who come or go no longer change them. A list that also has addresses elsewhere reaches only those within a day, and nobody tells its members" ;;
      "shared mailboxes") what+=". They go on, but nobody can add or take out people" ;;
      "imports of old mail") what+=". They stand still" ;;
      "automatic replies") what+=". Those that are on answer until their last day, but none begins, and filters of their owners that rest for them do not come back" ;;
      "companies and resellers with rules for signing in") what+=". Nobody enforces them until the next upgrade, except the networks and locks that the mail server has already" ;;
      "mailboxes whose last change is not on the mail server yet, perhaps the end of such a rule") what+=". Wait some minutes and begin again: what the mail server still has of a rule stays there, and nobody but the next upgrade takes it away" ;;
      "companies with rules for their mail") what+=". The mail server applies what it has, until somebody runs scripts/deploy.sh mail there: then only filters of people that are for the inside stay closed. Nobody can see or change the rules, and a mailbox that gets a new address, moves or comes back is not meant any more" ;;
      "companies whose phones synchronize by ActiveSync") what+=". These phones get nothing until the next upgrade" ;;
      "customers and resellers that got a plan or a total from another portal") what+=". Their limits stay, but nobody can change them, and that version does not show them. It sells here again, and renews and blocks by the subscriptions that are still open. The other portal gets errors" ;;
      "mailboxes that wait for the password of their owner") what+=". Their links do not work until the next upgrade, and may have expired by then. An administrator can set a password" ;;
    esac
    echo "  $count $what."
  done <<<"$found"
  echo "Nothing of it is deleted. The next upgrade brings it back, but not the mail that was refused or did not reach somebody meanwhile."
}
rollback() {
  local to moving='' lost
  [[ "$(id -u)" == 0 ]] || fail "Only root can do this."
  lock
  if [[ -s .upgrade ]]; then
    to="$(sed -n 's/^FROM=//p' .upgrade)"
  else
    [[ -s releases/previous ]] || fail "There is no version to go back to. Only one step back is possible."
    to="$(cat releases/previous)"
  fi
  [[ -s "releases/$to/images.env" ]] || fail "The files of version $to are not here any more."
  not_restored
  if ! knows_groups "$to"; then
    moving="$(moves_in_the_way)" || fail "The database did not say whether domains are being moved."
  fi
  [[ -z "$moving" ]] || fail "Domains are on their way to another mail server, and version $to cannot finish that: $moving
Cancel these moves in the portal under Moves, or wait until they are done. After a cancelled one its copy has to be deleted, which takes a few minutes. Then start this again."
  lost="$(unknown_to "$to")" || fail "The database did not say what version $to does not know."
  [[ -z "$lost" || -n "$anyway" ]] || fail "$lost
Better repair what is wrong with version $(setting VERSION), or wait for the next one. If going back is still right: scripts/deploy.sh rollback --anyway"
  check_settings
  step "Back from $(setting VERSION) to $to"
  scripts/deploy.sh go-back "$to" || fail "Not everything works yet, see above and docker compose ps -a. Start this again when the cause is gone."
  rm -f releases/previous .upgrade
  echo
  if [[ -z "$lost" ]]; then
    echo "Version $to works. Nothing that people have done since was lost."
  else
    echo "Version $to works. $lost
Go up again as soon as you can: scripts/deploy.sh upgrade VERSION"
  fi
}
# Keeps this version and the one before.
clean_up() { # versions to keep
  local folder image
  for folder in releases/*/; do
    folder="${folder%/}"
    [[ " $* " != *" ${folder#releases/} "* ]] || continue
    if [[ -s "$folder/images.env" ]]; then
      while IFS='=' read -r _ image; do
        grep -qF "=$image" .env releases/*/images.env --exclude-dir="${folder#releases/}" 2>/dev/null &&
          [[ "$(grep -lF "=$image" .env releases/*/images.env | grep -vc "^$folder/")" != 0 ]] ||
          docker image rm "$image" >/dev/null 2>&1 || true
      done < "$folder/images.env"
    fi
    rm -rf "$folder"
  done
}

# --- the rest

ends() { # address name [starttls options]
  timeout 10 openssl s_client -connect "$1" -servername "$2" </dev/null 2>/dev/null | openssl x509 -noout -enddate -issuer 2>/dev/null | paste -sd' ' || true
}
status() {
  local bad='' name restored hours full
  [[ -s .env ]] && production || fail "There is no production system in this folder."
  docker info -f ' ' >/dev/null 2>&1 || fail "Docker does not run, so nothing does: systemctl status docker"
  echo "Version      $(setting VERSION)$([[ ! -s releases/previous ]] || echo ", before it $(cat releases/previous)")"
  [[ ! -s .upgrade ]] || { echo "UPGRADE      to $(sed -n 's/^TO=//p' .upgrade) was cut off: scripts/deploy.sh upgrade $(sed -n 's/^TO=//p' .upgrade)"; bad=yes; }
  restored="$(sql "SELECT array_to_string(infrastructure.recovery_needed(), ', ')" 2>/dev/null)" || true
  [[ -z "$restored" ]] || { echo "RESTORED     $restored, not compared yet: scripts/after-restore.sh"; bad=yes; }
  if healthy; then echo "Services     all work"; else bad=yes; fi
  echo "Portals      https://$(setting ADMIN_HOST)  $(ends 127.0.0.1:443 "$(setting ADMIN_HOST)")"
  echo "Mail server  $(setting STALWART_HOSTNAME)  $(ends 127.0.0.1:993 "$(setting STALWART_HOSTNAME)")"
  if [[ "$(setting BACKUP_LOG)" == on ]]; then
    for name in platform node01; do
      hours="$(last_backup_hours "backup-$name")"
      if [[ -z "$hours" ]]; then
        echo "Backup       $name: none yet. The first one can take a while: docker compose logs backup-$name"
      elif ((hours > 26)); then
        echo "BACKUP       $name: the last one is $hours hours old: docker compose logs backup-$name"; bad=yes
      else
        echo "Backup       $name: $hours hours ago"
      fi
    done
  else
    echo "BACKUP       there is none"; bad=yes
  fi
  echo "Firewall     $(scripts/firewall.sh status 2>&1 || true)"
  name="$(docker info -f '{{.DockerRootDir}}')"
  full="$(df --output=pcent / "$name" | tr -dc '0-9\n' | sort -n | tail -1)"
  if ((full > ${DEPLOY_DISK_FULL:-$disk_full})); then
    echo "DISK         $full% full. Databases stop when it is full. Make room (docker system df) or get a bigger one"; bad=yes
  else
    echo "Disk         $full% full, $(df -h --output=avail "$name" | tail -1 | tr -d ' ') free"
  fi
  [[ -z "$bad" ]]
}
# Before `apply` and `mail` change anything.
may_change() {
  local restored
  [[ -s .env ]] && production || fail "There is no production system in this folder."
  [[ ! -s .upgrade ]] || fail "An upgrade was cut off. Finish it first: scripts/deploy.sh upgrade $(sed -n 's/^TO=//p' .upgrade)"
  check_settings
  compose config -q || fail "The settings in .env do not fit. Nothing was changed."
  # It would open a restored mail server before anybody has compared it. A database that does
  # not answer says nothing here: perhaps this repairs it.
  restored="$(sql "SELECT array_to_string(infrastructure.recovery_needed(), ', ')" 2>/dev/null)" || true
  [[ -z "$restored" ]] || fail "Restored and not compared yet: $restored. First run scripts/after-restore.sh. It takes the settings from .env as they are now. Nothing was changed."
}
apply() {
  local works=yes
  lock
  may_change
  # Something was changed that the mail server gets only together with its other settings, see
  # lib.sh. With ACTIVE_SYNC it closes the other addresses of Exchange before it lets phones in.
  if [[ "$(setting STALWART_SETUP)" =~ ^[0-9]+(-phones)?(-[0-9]+)?$ && "$(setting STALWART_SETUP)" != "$(mail_setup_wanted)" ]]; then
    step "New settings for the mail server"
    with_administrator set_up_mail_server
  fi
  scripts/render-secrets.py >/dev/null
  scripts/render-monitoring.py
  metrics_roles && scripts/backup-reporters.sh && start_all || works=''
  [[ -z "$works" ]] || reload_monitoring
  # Also when something does not work: the mail server may have the new keys already.
  save_settings
  healthy && [[ -n "$works" ]] || fail "Not everything works yet. Correct .env if it is one of its settings, then start this again: scripts/deploy.sh apply"
  echo "The settings in .env are in use."
}

command="${1:-}" version='' from='' anyway=''
shift || usage
case "$command" in upgrade | go-back) version="${1:-}"; shift || usage ;; esac
while (($#)); do
  case "$1" in
    --from) from="$(cd "${2:?}" 2>/dev/null && pwd)" || fail "There is no folder $2"; shift 2 ;;
    --anyway) [[ "$command" == rollback ]] || usage; anyway=yes; shift ;;
    *) usage ;;
  esac
done
case "$command" in
  install) install "$from" ;;
  upgrade) upgrade "$version" "$from" ;;
  finish-upgrade) finish_upgrade ;;
  mail) lock; may_change; new_mail_password; with_administrator set_up_mail_server; apply ;;
  mail-settings) with_administrator set_up_mail_server; scripts/render-secrets.py >/dev/null ;;
  renew-settings) renew_settings ;;
  go-back) go_back "$version" ;;
  rollback) rollback ;;
  status) status ;;
  apply) apply ;;
  certificate) lock; with_administrator mail_certificate ;;
  records) dns_records ;;
  *) usage ;;
esac
