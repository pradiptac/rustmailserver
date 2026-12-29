#!/usr/bin/env bash
# Sets up mail servers, and tells all of them about each other. Safe to run again.
#   scripts/add-node.sh node02 [more names]
#   scripts/add-node.sh --check     only looks at the certificates of all servers
#   scripts/add-node.sh --restored node01=http://10.0.0.2:8080 [more]
#                                   after its database went back in time: gives a server,
#                                   reached at this address, all settings and new keys.
#                                   scripts/after-restore.sh does it
# See "A further mail server" in docs/10-docker-deployment.md.
#
# .mail-nodes has one line for each mail server, also for those that exist:
#   <name> <address of its HTTP port> <public name> <public address>[,<address>]
# and a fifth field if our processes reach that port at another address.
# STALWART_RECOVERY_PASSWORD: all servers have to run with
#   STALWART_RECOVERY_ADMIN=recovery:<this password> meanwhile, and without it
#   afterwards.
#
# Optional. Those marked with * are kept in .env, for the next time and for --restored:
#   MAIL_PSQL         command that runs psql as administrator of the PostgreSQL of
#                     the mail server $MAIL_NODE. Each has one of its own, so that it
#                     can go back in time alone. Without it, the SQL to run is shown.
#   MAIL_RESTART      command that restarts the server with the given name.
#                     Without it, you are asked to do it.
# * MAIL_TRUSTED      addresses and networks of our own processes, with commas
# * MAIL_MOVE_FROM    network of the move worker and of the import worker. Without it, they get
#                     no keys.
# * MAIL_EVENTS_URL   where the mail servers reach the monitoring worker, for example
#                     http://10.0.0.5:8000. In a private network only. Without it,
#                     nobody notices a stolen mailbox.
# * MAIL_GATEWAY      address from which the gateway of the webmail reaches the mail servers.
#                     Without it, nobody can use the webmail.
#   MAIL_REPORTS_TO   address for complaints and DMARC reports of others, also read
#                     from .env. Without it, none are taken in.
#   MAIL_POSTMASTER_TO  address of a person, not in the platform's own domain, who gets
#                     what is sent to postmaster@ and abuse@ there; also from .env.
#                     Without it MAIL_REPORTS_TO, if that is outside.
#   MAIL_FORWARDED_PER_HOUR  most forwarded messages to one domain; also from .env
# * MAIL_CERTIFICATES folder with <name>.crt and <name>.key for the servers. Each
#                     has to cover the public name, and with MAIL_NAMES_ZONE (also
#                     read from .env) every name in that zone.
# * MAIL_AUTHORITY    certificate of the authority, if it is not a public one
#   STALWART_DB_HOST, STALWART_DB_PORT
# * STALWART_PLATFORM_DOMAIN  the platform's own domain. Each server has it, with keys of
#                     its own. scripts/own-dns.sh shows the DNS records that it needs.
# * DEV_RELAY, DEV_DNS, STALWART_PEER_CERTIFICATES  development: the mail catcher, and the DNS server
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077

fail() { echo "$*" >&2; exit 1; }
(($#)) || fail "Usage: scripts/add-node.sh <name>... | --check | --restored <name>=<address>..."
[[ -f .mail-nodes ]] || fail "Describe the mail servers in .mail-nodes first, see the top of this script."

declare -A url host address inside
names=()
while read -r name at public addresses within rest; do
  [[ -n "$name" && "$name" != \#* ]] || continue
  [[ "$name" =~ ^[a-z][a-z0-9]{0,29}$ && -n "$addresses" && -z "$rest" ]] || fail ".mail-nodes: wrong line for $name"
  [[ -z "${url[$name]:-}" ]] || fail ".mail-nodes: $name is there twice"
  names+=("$name") url[$name]="$at" host[$name]="$public" address[$name]="$addresses" inside[$name]="${within:-$at}"
done < .mail-nodes

. scripts/lib.sh
kept=(MAIL_TRUSTED MAIL_MOVE_FROM MAIL_EVENTS_URL MAIL_GATEWAY MAIL_CERTIFICATES MAIL_AUTHORITY
  STALWART_PEER_CERTIFICATES STALWART_PLATFORM_DOMAIN DEV_RELAY DEV_DNS)
for name in "${kept[@]}"; do
  value="$(setting "$name")"
  # Without spaces, because cargo reads .env too.
  [[ -z "$value" ]] || export "$name=${value// /,}"
done
zone="$(setting MAIL_NAMES_ZONE)"
# What is wrong with the certificate on standard input for this server. Mail
# programs of customers connect to <code>.<zone>, and any domain can move here.
problems() { # name
  local pem wanted chain=(-CApath /etc/ssl/certs)
  [[ -z "${MAIL_AUTHORITY:-}" ]] || chain=(-CAfile "$MAIL_AUTHORITY")
  pem="$(cat)"
  openssl x509 -noout <<<"$pem" 2>/dev/null || { echo "$1 shows no certificate"; return; }
  for wanted in "${host[$1]}" ${zone:+"any-code.$zone"}; do
    openssl x509 -noout -checkhost "$wanted" <<<"$pem" | grep ' does match ' >/dev/null ||
      echo "The certificate of $1 does not cover ${wanted/#any-code./*.}"
  done
  openssl x509 -noout -checkend 0 <<<"$pem" >/dev/null || echo "The certificate of $1 has expired"
  openssl verify "${chain[@]}" -untrusted <(echo "$pem") <(echo "$pem") >/dev/null 2>&1 ||
    echo "The certificate of $1 is not from an authority that mail programs know"
}
# As a mail program sees it.
shown() { # name
  local ask="${host[$1]}"
  [[ -z "$zone" ]] || ask="any-code.$zone"
  { timeout 10 openssl s_client -showcerts -connect "${address[$1]%%,*}:465" -servername "$ask" </dev/null 2>/dev/null || true; } |
    sed -n '/^-----BEGIN CERT/,/^-----END CERT/p'
}
check() {
  local name found=""
  for name in "${names[@]}"; do found+="$(shown "$name" | problems "$name")"$'\n'; done
  grep . <<<"$found" >&2 || { echo "The certificates of all mail servers cover${zone:+ *.$zone and} their names."; return; }
  [[ -z "$zone" ]] || echo "Customers cannot use the permanent names in $zone yet. See docs/10-docker-deployment.md." >&2
  return 1
}
if [[ "$1" == --check ]]; then check; exit; fi

if [[ -z "${STALWART_RECOVERY_PASSWORD:-}" ]]; then
  command=scripts/dev-up.sh
  ! production || command='scripts/deploy.sh mail'
  fail "This needs an administrator of the mail server, which exists only for a moment.
For the mail servers of this machine use: $command
For one on another machine, start all with STALWART_RECOVERY_ADMIN=recovery:PASSWORD and give this
script the same password as STALWART_RECOVERY_PASSWORD: \"A further mail server\" in
docs/10-docker-deployment.md. Nothing was changed."
fi
restored=''
if [[ "$1" == --restored ]]; then
  restored=yes
  shift
  for pair in "$@"; do
    [[ -n "${url[${pair%%=*}]:-}" && "$pair" == *=http* ]] || fail "Expected NAME=http://ADDRESS of a server in .mail-nodes, not $pair"
    url[${pair%%=*}]="${pair#*=}"
  done
  set -- "${@%%=*}"
fi
for name in "$@"; do [[ -n "${url[$name]:-}" ]] || fail "$name is not in .mail-nodes"; done
# Before anything changes.
if [[ -n "${MAIL_CERTIFICATES:-}" ]]; then
  for name in "${names[@]}"; do
    wrong="$(problems "$name" < "$MAIL_CERTIFICATES/$name.crt")"
    [[ -z "$wrong" ]] || { [[ -n "$restored" ]] && echo "$wrong" >&2; } || fail "$wrong"
  done
fi

# Settings of node01 have the names from the time when it was the only one.
prefix() { [[ "$1" == node01 ]] && echo STALWART || echo "STALWART_${1^^}"; }
stalwart() { # node command...
  STALWART_FORWARDED_PER_HOUR="$(setting MAIL_FORWARDED_PER_HOUR)" \
    STALWART_NODE="$1" STALWART_URL="${url[$1]}" STALWART_HOSTNAME="${host[$1]}" \
    python3 scripts/stalwart_bootstrap.py "${@:2}"
}
restart() {
  if [[ -n "${MAIL_RESTART:-}" ]]; then
    $MAIL_RESTART "$1"
  else
    read -rp "Restart the mail server $1 now, then press Enter. "
  fi
}

settings() { # node
  local name="$1" variable secret password person
  stalwart "$name" limits
  stalwart "$name" sending
  # shellcheck disable=SC2046 # several words
  stalwart "$name" bans $(tr , ' ' <<<"${MAIL_TRUSTED:-}")
  stalwart "$name" webmail
  if [[ -n "${MAIL_GATEWAY:-}" ]]; then
    stalwart "$name" visitors "$MAIL_GATEWAY"
    stalwart "$name" phones "$(setting ACTIVE_SYNC off)" "$MAIL_GATEWAY"
  else
    echo "Without MAIL_GATEWAY nobody of $name can use the webmail." >&2
  fi
  # shellcheck disable=SC2046 # none, or one
  stalwart "$name" reports $(setting MAIL_REPORTS_TO)
  person="$(setting MAIL_POSTMASTER_TO)"
  if [[ -z "$person" && "$(setting MAIL_REPORTS_TO)" != *"@${STALWART_PLATFORM_DOMAIN:-platform.test}" ]]; then
    person="$(setting MAIL_REPORTS_TO)"
  fi
  [[ -n "$person" ]] || echo "Without MAIL_POSTMASTER_TO nobody gets what is sent to postmaster@ and abuse@ of the platform." >&2
  # shellcheck disable=SC2086 # none, or one
  stalwart "$name" own-domain $person
  if [[ -n "${MAIL_EVENTS_URL:-}" ]]; then
    variable="$(prefix "$name")_EVENT_SECRET"
    secret="$(setting "$variable")"
    if [[ -z "$secret" ]]; then
      secret="$(openssl rand -hex 32)"
      echo "$variable=$secret" | store .env
    fi
    STALWART_EVENT_SECRET="$secret" stalwart "$name" events "$MAIL_EVENTS_URL/hooks/mail-events/$name"
    STALWART_EVENT_SECRET="$secret" stalwart "$name" mail-log "$MAIL_EVENTS_URL/hooks/mail-log/$name"
  else
    echo "Without MAIL_EVENTS_URL nobody notices when a mailbox of $name is stolen." >&2
  fi
  # Prometheus signs in with it and can do nothing else.
  variable="$(prefix "$name")_METRICS_PASSWORD"
  password="$(sed -n "s/^$variable=//p" .env)"
  if [[ -z "$password" ]]; then
    password="$(openssl rand -hex 24)"
    echo "$variable=$password" | store .env
  fi
  STALWART_METRICS_PASSWORD="$password" stalwart "$name" metrics
}
# What a server knows about the others.
others() { # node
  local name="$1" other others=()
  [[ -z "${DEV_RELAY:-}" ]] || stalwart "$name" relay "$DEV_RELAY"
  [[ -z "${DEV_DNS:-}" ]] || stalwart "$name" dns "$DEV_DNS"
  for other in "${names[@]}"; do
    [[ "$other" == "$name" ]] || others+=("$other=${host[$other]}=${address[$other]}")
  done
  stalwart "$name" peers "${others[@]}"
  if [[ -n "${MAIL_CERTIFICATES:-}" ]]; then
    stalwart "$name" certificate "$MAIL_CERTIFICATES/$name.crt" "$MAIL_CERTIFICATES/$name.key"
  fi
}
# Stored at once: the old ones stop working here.
keys() { # node
  local name="$1" keys
  keys="$(stalwart "$name" create-keys)"
  store .env <<<"$keys"
  if [[ -n "${MAIL_MOVE_FROM:-}" ]]; then
    # Opens every mailbox: a file of its own, for the move worker only.
    # shellcheck disable=SC2086
    keys="$(stalwart "$name" create-move-keys ${MAIL_MOVE_FROM//,/ })"
    store .env.move <<<"RM__MOVE_NODES__${name^^}__BASE_URL=${inside[$name]}"$'\n'"$keys"
    # Adds mail to every mailbox, and reads none.
    # shellcheck disable=SC2086
    keys="$(stalwart "$name" create-import-keys ${MAIL_MOVE_FROM//,/ })"
    store .env.import <<<"RM__IMPORT_NODES__${name^^}__BASE_URL=${inside[$name]}"$'\n'"$keys"
    # Sets automatic replies, for the provisioning worker, which is in the same network.
    # shellcheck disable=SC2086
    stalwart "$name" create-absence-keys ${MAIL_MOVE_FROM//,/ } | store .env.absence
  fi
}
if [[ -n "$restored" ]]; then
  for name in "$@"; do
    echo "==> $name"
    settings "$name"
    others "$name"
    keys "$name"
  done
  exit
fi
for name in "${kept[@]}"; do [[ -z "${!name:-}" ]] || echo "$name=${!name}" | store .env; done

for name in "$@"; do
  echo "==> $name"
  variable="$(prefix "$name")_DB_PASSWORD"
  password="$(sed -n "s/^$variable=//p" .env 2>/dev/null || true)"
  if [[ -z "$password" ]]; then
    password="$(openssl rand -hex 24)"
    echo "$variable=$password" | store .env
  fi
  if [[ -n "${MAIL_PSQL:-}" ]]; then
    MAIL_NODE="$name" MAIL_NODE_PASSWORD="$password" $MAIL_PSQL -q < infrastructure/postgres/mail-node.sql
  else
    echo "Run infrastructure/postgres/mail-node.sql there, with MAIL_NODE=$name and"
    echo "MAIL_NODE_PASSWORD set to $variable from .env. The mail server needs the same"
    read -rp "password as STALWART_DB_PASSWORD. Then press Enter. "
  fi
  stalwart "$name" init
  # The server leaves bootstrap mode only when it restarts.
  restart "$name"
  settings "$name"
done

# Each server knows all others, so the ones that exist change as well.
for name in "${names[@]}"; do
  echo "==> $name and the other mail servers"
  others "$name"
done

# Last, because the old ones stop working here.
for name in "$@"; do keys "$name"; done
if [[ "$(setting BACKUP_LOG)" == on ]]; then
  for name in "$@"; do
    for variable in "BACKUP_CIPHER_${name^^}" "BACKUP_REPORT_PASSWORD_${name^^}"; do
      [[ -n "$(setting "$variable")" ]] || echo "$variable=$(openssl rand -hex 24)" | store .env
    done
  done
  [[ -n "${MAIL_RESTART:-}" ]] || echo "Give each new server a backup container, then run scripts/backup-reporters.sh."
fi
# Not an error yet: the certificate may come later.
check || true
if [[ -z "${MAIL_RESTART:-}" ]]; then
  echo
  echo "Now start all mail servers without STALWART_RECOVERY_ADMIN, and our processes"
  echo "with the new keys from .env."
fi
