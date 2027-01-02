#!/usr/bin/env bash
# Is this server ready for real customers? Looks at everything that a new or changed
# server can have wrong, and changes nothing.
#   scripts/doctor.sh [GROUP...]           on the server, all groups or only these:
#                                          names own-domain mail certificates blocklists
#                                          machine secrets containers backups alarms firewall
#   scripts/doctor.sh --outside HOST [DOMAIN]
#                                          from another machine, as strangers see the mail
#                                          server HOST, and the platform's own DOMAIN. Copy
#                                          only this file there; it needs bash, openssl, and
#                                          python3 or dig.
#
# Every line starts with
#   ok      as it should be
#   WRONG   with the repair in the same line
#   LOOK    this script cannot know; a person has to look
# The exit code is 1 if something is WRONG.
#
# Settings: those of .env and .mail-nodes. DOCTOR_DNS=ADDRESS[:PORT] asks this DNS server
# instead of the one of the machine; give the own resolver for the blocklists.
#
# A good result on the server says nothing about the way to it: always run it from outside too.
set -uo pipefail
self="$(cd "$(dirname "$0")" && pwd)"

wrong=0 look=0
# What sets up the mail server again, and what makes a change of .env count.
set_up=scripts/add-node.sh apply=scripts/render-monitoring.py
# Names, records and greetings come from strangers. Without control characters they cannot
# change what stands in the terminal of root.
plain() { printf '%s\n' "${*//$'\n'/ }" | LC_ALL=C tr -d '\000-\011\013-\037\177' | LC_ALL=C sed 's/\xc2[\x80-\x9f]//g; s/\xe2\x80[\x8e\x8f\xaa-\xae]//g; s/\xe2\x81[\xa6-\xa9]//g'; }
ok() { plain "ok     $*"; }
WRONG() { plain "WRONG  $*"; wrong=$((wrong + 1)); }
LOOK() { plain "LOOK   $*"; look=$((look + 1)); }
title() { printf '\n%s\n' "$*"; }
has() { command -v "$1" >/dev/null 2>&1; }

# ---------------------------------------------------------------------------- lookups
# Values of a record, one in each line. No line: there is none. Fails if nobody answers.
# PTR takes the address itself.
lookup() { # type name
  if has python3; then
    python3 - "${DOCTOR_DNS:-}" "$@" <<'PY'
import ipaddress, os, socket, struct, sys
server, kind, name = sys.argv[1:4]
if not server:
    with open("/etc/resolv.conf") as file:
        server = next((line.split()[1] for line in file if line.startswith("nameserver")), "127.0.0.1")
host, port = server, 53
if server.count(":") == 1 or server.startswith("["):
    host, _, port = server.rpartition(":")
    host = host.strip("[]")
try:
    name = ipaddress.ip_address(name).reverse_pointer
except ValueError:
    pass
kinds = {"A": 1, "PTR": 12, "MX": 15, "TXT": 16, "AAAA": 28}
question = b"".join(bytes([len(p)]) + p.encode() for p in name.rstrip(".").split(".")) + b"\0"
asked = os.urandom(2) + struct.pack(">HHHHH", 0x0100, 1, 0, 0, 0) + question + struct.pack(">HH", kinds[kind], 1)

def read_name(data, at):
    labels, end = [], None
    for _ in range(128):
        size = data[at]
        if size >= 192:
            end = end or at + 2
            at = (size & 63) << 8 | data[at + 1]
        elif size:
            labels.append(data[at + 1:at + 1 + size].decode(errors="replace"))
            at += size + 1
        else:
            break
    return ".".join(labels), end or at + 1

def ask(tcp):
    family = socket.getaddrinfo(host, int(port))[0][0]
    with socket.socket(family, socket.SOCK_STREAM if tcp else socket.SOCK_DGRAM) as line:
        line.settimeout(4)
        line.connect((host, int(port)))
        if not tcp:
            line.send(asked)
            while (data := line.recv(65535))[:2] != asked[:2]:
                pass
            return data
        line.sendall(struct.pack(">H", len(asked)) + asked)
        file = line.makefile("rb")
        return file.read(struct.unpack(">H", file.read(2))[0])

for attempt in range(3):
    try:
        data = ask(False)
        if data[2] & 2:
            data = ask(True)
        break
    except OSError:
        if attempt == 2:
            sys.exit(1)
if data[3] & 15 not in (0, 3):
    sys.exit(1)
at = 12 + len(question) + 4
for _ in range(struct.unpack(">H", data[6:8])[0]):
    _, at = read_name(data, at)
    found, _, _, size = struct.unpack(">HHIH", data[at:at + 10])
    at += 10
    value = data[at:at + size]
    if found == kinds[kind]:
        if kind in ("A", "AAAA"):
            print(ipaddress.ip_address(value))
        elif kind == "PTR":
            print(read_name(data, at)[0])
        elif kind == "MX":
            print(struct.unpack(">H", value[:2])[0], read_name(data, at + 2)[0])
        else:
            text, place = b"", 0
            while place < size:
                text += value[place + 1:place + 1 + value[place]]
                place += value[place] + 1
            print(text.decode(errors="replace").replace("\n", " "))
    at += size
PY
    return
  fi
  local kind="$1" name="$2" server=() answer
  if [[ -n "${DOCTOR_DNS:-}" ]]; then
    server=("@${DOCTOR_DNS%:*}")
    [[ "$DOCTOR_DNS" != *:* ]] || server+=(-p "${DOCTOR_DNS##*:}")
  fi
  local question=("$name" "$kind")
  [[ "$kind" != PTR || "$name" == *.arpa ]] || question=(-x "$name")
  answer="$(dig +noall +comments +answer +time=4 "${server[@]}" "${question[@]}" 2>/dev/null)" || return 1
  grep -qE 'status: (NOERROR|NXDOMAIN)' <<<"$answer" || return 1
  awk -v kind="$kind" '$4 == kind { $1 = $2 = $3 = $4 = ""; sub(/^ +/, ""); print }' <<<"$answer" |
    sed -E 's/" "//g; s/^"//; s/"$//; s/\.$//'
}

# Compares one line of own-dns.sh with what DNS says.
record() { # name type value
  local name="$1" kind="$2" wanted="$3" found
  if ! found="$(lookup "$kind" "$name")"; then
    LOOK "$kind of $name: DNS gave no answer. Try again, or ask the operator of the DNS server."
    return
  fi
  case "$kind $wanted" in
    A* | PTR* | MX*)
      if ! grep -qixF -- "$wanted" <<<"$found" && { [[ "$kind" != MX ]] || ! grep -qiE "^[0-9]+ ${wanted#* }\$" <<<"$found"; }; then
        local where="in the DNS of the domain"
        [[ "$kind" != PTR ]] || where="where the server was rented (\"reverse DNS\")"
        WRONG "$kind of $name is ${found:-missing}. Set it to $wanted $where."
      else
        ok "$kind of $name is $wanted"
      fi ;;
    "TXT v=spf1"*)
      found="$(grep -iE '^v=spf1( |$)' <<<"$found")"
      local need="${wanted#v=spf1 }"; need="${need%% *}"
      if [[ -z "$found" || "$(wc -l <<<"$found")" != 1 ]]; then
        WRONG "$name has $([[ -n "$found" ]] && echo several || echo no) SPF records. Set exactly one: $wanted"
      elif grep -qiE '(^| )\+?all( |$)' <<<"$found"; then
        WRONG "SPF of $name allows the whole world to send. Set it to: $wanted"
      elif ! grep -qiE "(^| )\\+?$need( |\$)" <<<"$found"; then
        WRONG "SPF of $name is \"$found\" and does not name our servers. Add \"$need\" after v=spf1."
      else
        ok "SPF of $name allows our servers"
      fi ;;
    "TXT v=DMARC1"*)
      found="$(grep -i '^v=DMARC1' <<<"$found")"
      if ! grep -qiE '; *p=(quarantine|reject)' <<<"$found"; then
        WRONG "DMARC of ${name#_dmarc.} is ${found:-missing}, so anybody can write in its name. Set $name to: $wanted"
      else
        ok "DMARC of ${name#_dmarc.} protects the name"
      fi ;;
    "TXT v=DKIM1"*)
      if ! grep -qF -- "${wanted##*p=}" <<<"${found// /}"; then
        WRONG "The signing key $name is $([[ -n "$found" ]] && echo another one || echo missing). Set the TXT record to: $wanted"
      else
        ok "Signing key $name"
      fi ;;
  esac
}

# ----------------------------------------------------------------- talking to the server
open_port() { timeout "${3:-5}" bash -c 'exec 3<>"/dev/tcp/$1/$2"' _ "$1" "$2" 2>/dev/null; }
# What the server says to these lines. A pause after each, because it closes the line to
# whoever talks before the answer.
talk() { # host port lines...
  local host="$1" port="$2"; shift 2
  timeout 25 bash -c '
    exec 3<>"/dev/tcp/$1/$2" || exit
    shift 2
    answer() { while IFS= read -r -t 8 line <&3; do line="${line%$'"'\r'"'}"; echo "$line"; [[ "$line" == ???-* ]] || return; done; }
    answer
    for line in "$@"; do printf "%s\r\n" "$line" >&3; answer; done' _ "$host" "$port" "$@" 2>/dev/null
}
# The same after the encryption has begun.
talk_encrypted() { # host port starttls|"" lines...
  local host="$1" port="$2" way=(); [[ -z "$3" ]] || way=(-starttls "$3"); shift 3
  { sleep 1; for line in "$@"; do printf '%s\r\n' "$line"; sleep 1; done; } |
    timeout 25 openssl s_client -quiet -connect "$(bracket "$host"):$port" "${way[@]}" 2>/dev/null
}
bracket() { [[ "$1" == *:* ]] && echo "[$1]" || echo "$1"; }

certificate() { # address port starttls|"" name
  local way=() answer days pem authority=()
  [[ -z "$3" ]] || way=(-starttls "$3")
  [[ -z "${MAIL_AUTHORITY:-}" ]] || authority=(-CAfile "$MAIL_AUTHORITY")
  answer="$(timeout 15 openssl s_client -connect "$(bracket "$1"):$2" "${way[@]}" "${authority[@]}" -servername "$4" -verify_hostname "$4" </dev/null 2>/dev/null)"
  pem="$(sed -n '/^-----BEGIN CERT/,/^-----END CERT/p' <<<"$answer")"
  if [[ -z "$pem" ]]; then
    WRONG "Port $2 of $4 shows no certificate. Look whether the service runs, and give it one (docs/10-docker-deployment.md)."
  elif ! grep -q 'Verify return code: 0 ' <<<"$answer"; then
    WRONG "The certificate of $4 on port $2 is not accepted: $(sed -n 's/.*Verify return code: [0-9]* (\(.*\))/\1/p' <<<"$answer" | head -1). Get one that covers $4 from a public authority."
  else
    days=$((($(date -d "$(openssl x509 -noout -enddate <<<"$pem" | cut -d= -f2)" +%s) - $(date +%s)) / 86400))
    # They are renewed 30 days before the end.
    if ((days < 14)); then
      WRONG "The certificate of $4 on port $2 ends in $days days, so its renewal does not work. Read the log of the proxy, or of the mail server."
    else
      ok "Certificate of $4 on port $2, $days days left"
    fi
  fi
}

# What anybody can try on a mail server.
mail_server() { # address name
  local at="$1" name="$2" said port
  said="$(talk "$at" 25 "EHLO doctor.invalid" "MAIL FROM:<doctor@example.org>" "RCPT TO:<doctor@example.com>" "RCPT TO:<doctor%example.com@$name>" RSET QUIT)"
  if [[ "$said" != 220* ]]; then
    WRONG "Port 25 of $at does not answer, so no mail comes in. Open it in the firewall and look whether the mail server runs."
  else
    if [[ "$(head -1 <<<"$said")" == "220 $name "* ]]; then
      ok "$at calls itself $name"
    else
      WRONG "$at calls itself \"$(head -1 <<<"$said" | cut -c5-70)\". It must use its public name $name: run $set_up again."
    fi
    # The answers: greeting, EHLO, sender, two recipients.
    if [[ "$(grep -cE '^250 ' <<<"$(sed '/^221/,$d' <<<"$said")")" -gt 3 ]]; then
      WRONG "$name takes mail from strangers for strangers (open relay). Close port 25 now, then look at the setting allowRelaying of the mail server."
    else
      ok "$name passes nothing on for strangers"
    fi
    if grep -qE '^250[- ]AUTH' <<<"$said" || grep -qE '^250[- ]AUTH' <<<"$(talk_encrypted "$at" 25 smtp "EHLO doctor.invalid" QUIT)"; then
      WRONG "Port 25 of $name offers a sign-in. Only 465 and 587 may: look at saslMechanisms of the mail server."
    else
      ok "Port 25 of $name offers no sign-in"
    fi
    grep -qE '^250[- ]STARTTLS' <<<"$said" ||
      WRONG "Port 25 of $name offers no encryption. Look at its certificate."
  fi
  said="$(talk "$at" 587 "EHLO doctor.invalid" "AUTH PLAIN AA==" QUIT)"
  if [[ "$said" != 220* ]]; then
    WRONG "Port 587 of $at does not answer. Open it in the firewall, and run: $set_up"
  elif grep -qE '^250[- ]AUTH|^(235|334|535) ' <<<"$said" || ! grep -qE '^250[- ]STARTTLS' <<<"$said"; then
    WRONG "Port 587 of $name takes passwords without encryption. Look at saslMechanisms of the mail server."
  else
    ok "Port 587 of $name takes no password before the encryption"
  fi
  said="$(timeout 3 bash -c 'exec 3<>"/dev/tcp/$1/465"; read -r line <&3 && echo "$line"' _ "$at" 2>/dev/null)"
  if [[ -n "$said" ]]; then
    WRONG "Port 465 of $name talks without encryption. Its listener must have implicitTls."
  fi
  said="$(timeout 5 bash -c 'exec 3<>"/dev/tcp/$1/4190"; while read -r -t 3 line <&3; do echo "$line"; [[ "$line" != OK* ]] || exit; done' _ "$at" 2>/dev/null)"
  if grep -qiE '"SASL" "[^"]' <<<"$said"; then
    WRONG "Port 4190 of $name takes passwords without encryption. Look at its listener."
  fi
}

# Ports of ours that nobody outside may reach: databases, management, monitoring.
readonly OURS="110 143 1025 2375 2376 2379 3000 3001 3002 3100 3101 3102 3103 3104 3105 3306 4000 5432 6379 8000 8025 8080 8090 8443 9000 9090 9093 9100 9187 10465 10587 10993 18080 18081"
ports() { # address
  local at="$1" port open closed=""
  for port in 25 443 465 587 993 995 4190; do
    open_port "$at" "$port" || closed+=" $port"
  done
  if [[ -n "$closed" ]]; then
    WRONG "Closed on $at:$closed. Open them in the firewall, also that of the company the server was rented from."
  else
    ok "All ports for mail and web of $at are open"
  fi
  # Many at the same time: a firewall that says nothing costs the whole waiting time.
  open="$(for port in $(seq 1 1024) $OURS; do echo "$port"; done | sort -un |
    grep -vxE '22|25|80|443|465|587|993|995|4190' |
    xargs -P 200 -I{} timeout 3 bash -c 'exec 3<>"/dev/tcp/$1/{}" && echo {}' _ "$at" 2>/dev/null | sort -n | paste -sd' ')"
  if [[ -n "$open" ]]; then
    WRONG "Anybody can reach these ports of $at: $open. Close them in the firewall."
  else
    ok "Nothing else of $at is open (looked at 1 to 1024 and our own ports; 22 may be)"
  fi
}

blocklists() { # address
  local at="$1" list found name
  [[ "$at" != *:* ]] || return
  name="$(awk -F. '{ print $4 "." $3 "." $2 "." $1 }' <<<"$at")"
  for list in ${DOCTOR_BLOCKLISTS:-zen.spamhaus.org bl.spamcop.net psbl.surriel.com}; do
    # Every list has this entry for tests. Big public resolvers get no answer.
    found="$(lookup A "2.0.0.127.$list")" || found=''
    if ! grep -qE '^127\.0\.' <<<"$found"; then
      LOOK "$list does not answer this resolver. Give the own one with DOCTOR_DNS, or look at the website of the list."
    elif ! found="$(lookup A "$name.$list")"; then
      LOOK "$list gave no answer about $at. Try again."
    elif grep -qE '^127\.0\.' <<<"$found"; then
      WRONG "$at is on the blocklist $list. Find out why at its website, stop the cause, then ask there to be taken off."
    else
      ok "$at is not on $list"
    fi
  done
}

finish() {
  echo
  if ((wrong)); then
    echo "$wrong WRONG, $look to look at."
    exit 1
  fi
  echo "Nothing is wrong, $look to look at."
}

# ---------------------------------------------------------------------------- from outside
if [[ "${1:-}" == --outside ]]; then
  host="${2:-}" domain="${3:-}"
  [[ "$host" == *.* ]] || { echo "Usage: doctor.sh --outside HOST [DOMAIN]" >&2; exit 2; }
  has openssl && { has python3 || has dig; } || { echo "This needs openssl, and python3 or dig." >&2; exit 2; }
  title "Names"
  addresses="$(lookup A "$host"; lookup AAAA "$host")"
  [[ -n "$addresses" ]] || WRONG "$host has no address in DNS. Set its A record."
  reachable=''
  for address in $addresses; do
    record "$address" PTR "$host"
    if [[ "$address" == *:* ]] && ! open_port "$address" 25; then
      # Without IPv6 here nothing can be said about it.
      LOOK "$address cannot be reached from here. Does this machine have IPv6? If yes, open it in the firewall."
    else
      reachable+=" $address"
    fi
  done
  for address in $reachable; do
    title "$address"
    ports "$address"
    mail_server "$address" "$host"
    certificate "$address" 25 smtp "$host"
    certificate "$address" 587 smtp "$host"
    certificate "$address" 4190 sieve "$host"
    for port in 465 993 995; do certificate "$address" "$port" "" "$host"; done
    # Behind it is the proxy, which has the names of the portals.
    LOOK "Port 443 of $address: open the portals in a browser. This script does not know their names."
  done
  if [[ -n "$domain" ]]; then
    title "The domain $domain"
    record "$domain" MX "10 $host"
    record "$domain" TXT "v=spf1 mx -all"
    record "_dmarc.$domain" TXT "v=DMARC1; p=quarantine"
  fi
  finish
  exit
fi

# ------------------------------------------------------------------------- on the server
cd "$self/.." || exit 2
. scripts/lib.sh
nodes=()
if [[ -f .mail-nodes ]]; then
  while read -r name _ public at _; do
    [[ -z "$name" || "$name" == \#* ]] || nodes+=("$name $public $at")
  done <.mail-nodes
fi
MAIL_AUTHORITY="$(setting MAIL_AUTHORITY)"
if production; then set_up="scripts/deploy.sh mail" apply="scripts/deploy.sh apply"; fi
project() { compose ps -q 2>/dev/null; }

# Names of the portals and the webmail, from the settings that the API runs with.
portals() {
  compose config 2>/dev/null | sed -nE 's/^ *RM__PORTALS__[A-Z_]*URL: *"?https:\/\/([^/":]+).*/\1/p' | grep -v '[{]' | sort -u
}

check_names() {
  title "Names"
  local entry name public at address found all=''
  ((${#nodes[@]})) || WRONG "There is no mail server in .mail-nodes. Set one up with $set_up."
  for entry in "${nodes[@]}"; do
    read -r _ _ at <<<"$entry"; all+=" ${at//,/ }"
  done
  local portal none=yes
  for portal in $(portals); do
    none=''
    if ! found="$(lookup A "$portal")" || [[ -z "$found" ]]; then
      WRONG "$portal has no address in DNS. Set its A record to the address of this server."
    elif grep -qxF -- "$found" <<<"$(tr ' ' '\n' <<<"$all")"; then
      ok "$portal leads to $found"
    else
      LOOK "$portal leads to ${found//$'\n'/, }, which is no mail server of ours. Is that right?"
    fi
  done
  [[ -z "$none" ]] || LOOK "The portals have no https:// names. That is right only for development."
  local zone; zone="$(setting MAIL_NAMES_ZONE)"
  if [[ -z "$zone" ]]; then
    LOOK "MAIL_NAMES_ZONE is empty, so customers must change their DNS when their domain moves to another mail server. See docs/10-docker-deployment.md."
  elif ! found="$(lookup TXT "_spf.$zone")" || [[ "$found" != v=spf1* ]]; then
    WRONG "_spf.$zone is not in DNS, and all customers need it. Look at \"Mail servers\" in the portal of the platform for what fails."
  else
    ok "The zone $zone for the names of customers works"
  fi
}

check_own_domain() {
  title "The platform's own domain"
  local lines name kind value
  if ! lines="$("$self/own-dns.sh" 2>&1)"; then
    WRONG "scripts/own-dns.sh cannot tell the DNS records: $(tail -1 <<<"$lines")"
    return
  fi
  while IFS=$'\t' read -r name kind value; do record "$name" "$kind" "$value"; done <<<"$lines"
  [[ -n "$(setting MAIL_POSTMASTER_TO)" ]] ||
    LOOK "MAIL_POSTMASTER_TO is empty. Who reads what is sent to postmaster@ and abuse@ of the own domain?"
}

# Open to a key, they open every mailbox to the one for automatic replies (docs/11). The workers
# then stop using it, but nobody else has to have it either. With ACTIVE_SYNC=on, Exchange is on
# at the mail server, and a rule closes all of this. The gateway alone reaches ActiveSync, at a
# port of its own.
exchange_addresses=(/ews/exchange.asmx /mapi/emsmdb /oab/oab.xml /autodiscover/autodiscover.xml /Microsoft-Server-ActiveSync)
check_exchange() {
  local name at code address
  while read -r name at _; do
    [[ -n "$name" && "$name" != \#* ]] || continue
    for address in "${exchange_addresses[@]}"; do
      code="$(curl -s -k -m 10 -o /dev/null -w '%{http_code}' --noproxy '*' "$at$address" 2>/dev/null)" || code="${code:-000}"
      [[ "$code" == 404 ]] || break
    done
    case "$code" in
      404) ok "The addresses of Exchange are closed at $name" ;;
      000) LOOK "$name does not answer at $at, so nobody knows whether the addresses of Exchange are closed. They have to be." ;;
      *) WRONG "Exchange is open at $name: $address answers HTTP $code. Set up the mail server again with $set_up, which closes it and sets new keys: with it open, the key for automatic replies opens every mailbox." ;;
    esac
  done < <(cat .mail-nodes 2>/dev/null)
}
# The mail server takes all its customers for one company.
check_busy_times() {
  local name url prefix now
  while read -r name url _; do
    [[ -n "$name" && "$name" != \#* ]] || continue
    prefix="$([[ "$name" == node01 ]] && echo STALWART || echo "STALWART_${name^^}")"
    now="$(STALWART_URL="$url" STALWART_KEY="$(setting "${prefix}_API_KEY")" STALWART_NODE="$name" \
      python3 "$self/stalwart_bootstrap.py" busy-times 2>/dev/null)" || now=''
    case "$now" in
      off) ok "Nobody at $name sees when people of another customer are busy" ;;
      on) WRONG "At $name everybody with a mailbox can ask when people of other customers are busy. Set it again with $set_up." ;;
      *) LOOK "$name does not say whether people see when those of other customers are busy. If the key is from an older version, set new keys with $set_up." ;;
    esac
  done < <(cat .mail-nodes 2>/dev/null)
}
# Without the rule for the sender, everybody here could write in the name of everybody else.
check_sender_rule() {
  local name url prefix now
  while read -r name url _; do
    [[ -n "$name" && "$name" != \#* ]] || continue
    prefix="$([[ "$name" == node01 ]] && echo STALWART || echo "STALWART_${name^^}")"
    now="$(STALWART_URL="$url" STALWART_KEY="$(setting "${prefix}_API_KEY")" STALWART_NODE="$name" \
      STALWART_PLATFORM_DOMAIN="$(setting STALWART_PLATFORM_DOMAIN)" python3 "$self/stalwart_bootstrap.py" rules 2>/dev/null)" || now=''
    if [[ "$now" =~ ^[0-9]+\ ok$ ]]; then
      ok "$name lets people send only as themselves (rules ${now% ok})"
    elif [[ "$now" =~ ^([0-9]+)((\ (sender|stage|quota))+)$ ]]; then
      WRONG "The rule at $name that stops forged senders is not as it has to be (rules ${BASH_REMATCH[1]}, wrong:${BASH_REMATCH[2]}). Set it again with $set_up."
    else
      LOOK "$name does not say whether people can send only as themselves. If the key is from an older version, set new keys with $set_up."
    fi
  done < <(cat .mail-nodes 2>/dev/null)
}
# An address that is given away rests for 15 minutes. That is only enough while no connection
# from before can hand in mail for longer than that.
check_session_limit() {
  local name url prefix limit
  while read -r name url _; do
    [[ -n "$name" && "$name" != \#* ]] || continue
    prefix="$([[ "$name" == node01 ]] && echo STALWART || echo "STALWART_${name^^}")"
    limit="$(STALWART_URL="$url" STALWART_KEY="$(setting "${prefix}_API_KEY")" STALWART_NODE="$name" \
      python3 "$self/stalwart_bootstrap.py" session-limit 2>/dev/null)" || limit=''
    if [[ -z "$limit" ]]; then
      LOOK "$name does not say after how long it ends a connection that hands in mail. It has to be 10 minutes. If the key is from an older version, set new keys with $set_up."
    elif [[ "$limit" =~ ^[0-9]+$ ]] && ((limit <= 600)); then
      ok "$name ends every connection that hands in mail after $limit seconds"
    else
      WRONG "$name may take longer than 10 minutes to end a connection that hands in mail (seconds: $limit). Whoever gets the address of somebody else could then get mail for the one before. Set the limit again with $set_up."
    fi
  done < <(cat .mail-nodes 2>/dev/null)
}
check_mail() {
  title "Mail servers"
  local entry public at address
  for entry in "${nodes[@]}"; do
    read -r _ public at <<<"$entry"
    for address in ${at//,/ }; do mail_server "$address" "$public"; done
  done
  check_exchange
  check_sender_rule
  check_busy_times
  check_session_limit
  # Many hosts block it until somebody asks them.
  local there
  there="$(lookup MX "${DOCTOR_FOREIGN:-gmail.com}" | sort -n | head -1)"
  there="$(lookup A "${there#* }" | head -1)"
  if [[ -z "$there" ]]; then
    LOOK "No foreign mail server found in DNS, so the way out on port 25 was not tried."
  elif [[ "$(talk "$there" "${DOCTOR_FOREIGN_PORT:-25}" QUIT | head -1)" == 220* ]]; then
    ok "Outgoing port 25 is open"
  else
    WRONG "Outgoing port 25 is closed, so no mail leaves this server. Ask the company where it was rented to open it."
  fi
  # For customers who bring their old mail along.
  there="$(lookup A "${DOCTOR_FOREIGN_IMAP:-imap.gmail.com}" | head -1)"
  if [[ -n "$there" ]] && open_port "$there" 993; then
    ok "Outgoing port 993 is open"
  else
    LOOK "Outgoing port 993 seems closed, so no old mail comes over from other providers. Ask the company where it was rented to open 993 and 995."
  fi
}

check_certificates() {
  title "Certificates"
  local entry public at port portal found
  found="$("$self/add-node.sh" --check 2>&1)" && ok "$found" ||
    while IFS= read -r line; do WRONG "$line See docs/10-docker-deployment.md."; done < <(grep -v '^Customers cannot' <<<"$found")
  for entry in "${nodes[@]}"; do
    read -r _ public at <<<"$entry"
    at="${at%%,*}"
    certificate "$at" 25 smtp "$public"
    certificate "$at" 587 smtp "$public"
    certificate "$at" 4190 sieve "$public"
    for port in 465 993 995; do certificate "$at" "$port" "" "$public"; done
  done
  for portal in $(portals); do
    at="$(lookup A "$portal" | head -1)"
    # Without an address the group "names" says so.
    [[ -z "$at" ]] || certificate "$at" 443 "" "$portal"
  done
}

check_blocklists() {
  title "Blocklists"
  local entry at address
  # The lists answer the resolver of our mail server.
  ! production || local DOCTOR_DNS="${DOCTOR_DNS:-$(setting DOCKER_SUBNET 10.213).1.253}"
  for entry in "${nodes[@]}"; do
    read -r _ _ at <<<"$entry"
    for address in ${at//,/ }; do blocklists "$address"; done
  done
}

check_machine() {
  title "This machine"
  local place used free total ntp device known=''
  for place in / "$(docker info --format '{{.DockerRootDir}}' 2>/dev/null)"; do
    [[ -d "$place" ]] || continue
    device="$(df -P "$place" | awk 'NR == 2 { print $1 }')"
    [[ "$known" != *" $device "* ]] || continue
    known+=" $device "
    used="$(df -P "$place" | awk 'NR == 2 { print $5 + 0 }')"
    if ((used > disk_full)); then
      WRONG "The disk of $place is $used% full. Make room or get a bigger one: databases stop when it is full."
    elif ((used >= 70)); then
      LOOK "The disk of $place is $used% full. Plan a bigger one."
    else
      ok "The disk of $place is $used% full"
    fi
  done
  total="$(awk '/^MemTotal/ { print int($2 / 1024) }' "${DOCTOR_PROC:-/proc}/meminfo")"
  free="$(awk '/^MemAvailable/ { print int($2 / 1024) }' "${DOCTOR_PROC:-/proc}/meminfo")"
  if ((free * 10 < total)); then
    WRONG "Only $free of $total MB memory are free. Find what uses it with \"docker stats\", or get a bigger server."
  else
    ok "$free of $total MB memory are free"
  fi
  # A wrong clock breaks sign-ins with a second factor, certificates and signatures.
  ntp="$(timedatectl show -p NTPSynchronized --value 2>/dev/null)"
  case "$ntp" in
    yes) ok "The clock is kept right" ;;
    no) WRONG "Nothing keeps the clock right. Run: timedatectl set-ntp true" ;;
    *) LOOK "Is the clock right? It says $(date -u '+%F %T') UTC." ;;
  esac
  case "$(docker info --format '{{.LiveRestoreEnabled}}' 2>/dev/null)" in
    true) ok "The containers go on if Docker breaks down" ;;
    false) WRONG "If Docker breaks down, everything stays off until a person starts it. Set live-restore as in docs/10-docker-deployment.md." ;;
  esac
}

check_secrets() {
  title "Secrets"
  local file mode bad='' seen=''
  # The keys of the certificates are read by the containers, but the folder keeps others out.
  for file in .env .env.* .secrets "$(setting MAIL_CERTIFICATES)" .certificates .backup* "${DOCTOR_SECRETS:-/etc/resellermail}"; do
    [[ -n "$file" && -e "$file" ]] || continue
    seen=yes mode="$(stat -c %a "$file")"
    [[ "$mode" != *00 ]] || continue
    if [[ ! -d "$file" ]]; then
      bad+=" $file"
    else
      # Others may look into it, so each file counts.
      bad+="$(find "$file" -type f -perm /077 \( -name '*.key' -o -name '*.env' -o -path '*secret*' \) -printf ' %p' 2>/dev/null)"
    fi
  done
  if [[ -n "$bad" ]]; then
    WRONG "Others on this machine can read secrets. Run: chmod go=$bad"
  elif [[ -n "$seen" ]]; then
    ok "Only their owner can read the files with secrets"
  else
    WRONG "There is no .env in $PWD. Run this script in the folder of the system."
  fi
}

check_containers() {
  title "Containers"
  local all service missing='' ids image state health restarts memory name ports versions
  all="$(compose config --services 2>/dev/null | grep -vxE 'migrate|restore-.*')"
  if [[ -z "$all" ]]; then
    WRONG "Docker Compose finds no system here. Is Docker running, and is COMPOSE_FILE in .env?"
    return
  fi
  local running; running="$(compose ps --services --status running 2>/dev/null)"
  # Some only do one job at the start: they have ended without an error and never start again.
  ids="$(compose ps -aq --status exited 2>/dev/null)"
  # shellcheck disable=SC2086 # several words
  [[ -z "$ids" ]] || running+=$'\n'"$(docker inspect --format '{{index .Config.Labels "com.docker.compose.service"}} {{.HostConfig.RestartPolicy.Name}} {{.State.ExitCode}}' $ids 2>/dev/null | sed -n 's/ no 0$//p')"
  for service in $all; do grep -qxF "$service" <<<"$running" || missing+=" $service"; done
  if [[ -n "$missing" ]]; then
    WRONG "Not running:$missing. Read \"docker compose logs\" of them."
  else
    ok "All services run"
  fi
  ids="$(project)"
  [[ -n "$ids" ]] || return
  local ill='' unlimited='' published='' floating='' seen=0
  versions=''
  while IFS='|' read -r name image health restarts memory ports release; do
    name="${name#/}" seen=$((seen + 1))
    [[ "$health" != unhealthy ]] && ((restarts < 10)) || ill+=" $name"
    ((memory > 0)) || unlimited+=" $name"
    case "$image" in
      *:latest | *:dev) floating+=" $name" ;;
    esac
    # One release has one tag for all images of ours that change with it.
    # From the registry they have a digest instead, and the version is written in the image.
    if [[ "$image" =~ (platform|admin-portal|reseller-portal|customer-portal)(:([^@]+))?(@|$) ]]; then
      versions+="${BASH_REMATCH[3]:-$release}"$'\n'
    fi
    for port in $ports; do
      [[ "$port" =~ ^(127\.|::1|\[::1) ]] || published+=" ${port##*:}"
    done
  done < <(docker inspect --format '{{.Name}}|{{.Config.Image}}|{{with index .State "Health"}}{{.Status}}{{end}}|{{.RestartCount}}|{{.HostConfig.Memory}}|{{range $p, $b := .HostConfig.PortBindings}}{{range $b}}{{.HostIp}}:{{.HostPort}} {{end}}{{end}}|{{index .Config.Labels "org.opencontainers.image.version"}}' $ids)
  ids=$(($(wc -w <<<"$ids") - seen))
  ((ids <= 0)) || WRONG "Docker said nothing about $ids of them. Run \"docker inspect\" for each to see why."
  [[ -z "$ill" ]] && ok "All containers are healthy" || WRONG "Ill or restarted often:$ill. Read \"docker logs\" of them."
  [[ -z "$unlimited" ]] && ok "All containers have a limit of memory" ||
    WRONG "Without a limit of memory:$unlimited. One of them could take all of it: set mem_limit in the Compose file."
  versions="$(sort -u <<<"$versions" | grep . | paste -sd' ')"
  if [[ "$versions" == *' '* ]]; then
    WRONG "Different versions run at the same time: $versions. Finish the upgrade, or go back."
  elif [[ -n "$floating" ]]; then
    LOOK "These images have no fixed version:$floating. That is right only for development."
  else
    ok "All run version ${versions:-that is fixed}"
  fi
  # It comes with the image, so only a damaged or home-made one has none.
  if compose exec -T api test -s /usr/local/share/resellermail/countries/ipv4.csv 2>/dev/null </dev/null; then
    ok "The list of countries is there"
  else
    LOOK "The list of countries is missing, so nobody is warned about sign-ins from a new country. See \"Updating the list of countries\" in docs/10-docker-deployment.md"
  fi
  published="$(tr ' ' '\n' <<<"$published" | grep . | sort -un | grep -vxE '25|80|443|465|587|993|995|4190' | paste -sd' ')"
  [[ -z "$published" ]] && ok "Docker publishes only the ports for mail and web" ||
    WRONG "Docker publishes these ports to everybody: $published. A firewall on this machine often does not stop that. Bind them to 127.0.0.1."
}

query() { compose exec -T postgres psql -U postgres -d resellermail_platform -AtF' ' -c "$1" 2>/dev/null; }

check_backups() {
  title "Backups"
  if [[ "$(setting BACKUP_LOG)" != on ]]; then
    WRONG "Backups are off. Set them up as in docs/15-monitoring-and-recovery.md before the first customer comes."
    return
  fi
  local rows server full tested late wanted
  # Hours, or -1 for never. The limits are those of the alarms.
  rows="$(query "SELECT s.server,
      coalesce((SELECT extract(epoch FROM now() - max(finished_at)) / 3600 FROM infrastructure.backup_jobs j
                WHERE j.server = s.server AND kind IN ('full', 'differential') AND result = 'ok'), -1)::int,
      coalesce((SELECT extract(epoch FROM now() - max(finished_at)) / 3600 FROM infrastructure.backup_jobs j
                WHERE j.server = s.server AND kind = 'test_restore' AND result = 'ok'), -1)::int,
      coalesce(extract(epoch FROM now() - log_archived_until) / 60, -1)::int
    FROM infrastructure.backup_servers s ORDER BY 1")"
  for wanted in platform "${nodes[@]%% *}"; do
    if ! read -r server full tested late < <(grep "^$wanted " <<<"$rows"); then
      WRONG "Nobody saves the database $wanted. Start its backup container, then run: scripts/backup-reporters.sh"
      continue
    fi
    if ((full < 0 || full > 26)); then
      WRONG "The last backup of $server is $( ((full < 0)) && echo missing || echo "$full hours old"). Run: docker compose exec backup-$server backup.sh full"
    elif ((late < 0 || late > 15)); then
      WRONG "The latest changes of $server are not in the backup storage. Read: docker compose logs backup-$server"
    else
      ok "The last backup of $server is $full hours old"
    fi
    if ((tested < 0 || tested > 8 * 24)); then
      WRONG "Nobody has restored a backup of $server as a test $( ((tested < 0)) && echo yet || echo "for $((tested / 24)) days"). Run: docker compose exec backup-$server backup.sh test_restore"
    else
      ok "A backup of $server was restored as a test $((tested / 24)) days ago"
    fi
  done
  if [[ "$(query "SELECT count(*) FROM infrastructure.backup_jobs WHERE kind = 'files' AND result = 'ok' AND finished_at > now() - interval '26 hours'")" == 0 ]]; then
    WRONG "The settings and certificates were not saved in the last day. Run: scripts/backup-secrets.sh now"
  else
    ok "The settings and certificates were saved in the last day"
  fi
  LOOK "Is the offline key for the backups printed, and in two places outside this server?"
}

check_alarms() {
  title "Alarms"
  local running firing
  running="$(compose ps --services --status running 2>/dev/null)"
  if ! grep -qx prometheus <<<"$running" || ! grep -qx alertmanager <<<"$running"; then
    WRONG "The monitoring does not run, so nobody gets an alarm. Set it up as in docs/15-monitoring-and-recovery.md."
    return
  fi
  if [[ -z "$(setting ALERT_EMAIL_TO)$(setting ALERT_TELEGRAM_CHAT)" ]]; then
    WRONG "Alarms go nowhere. Set ALERT_EMAIL_TO or ALERT_TELEGRAM_CHAT in .env, then run: $apply"
  else
    ok "Alarms go to a person"
  fi
  if [[ -z "$(setting ALERT_WATCHDOG_URL)" ]]; then
    WRONG "Nobody notices when this whole server is down. Set ALERT_WATCHDOG_URL to a watchdog service elsewhere."
  else
    ok "A watchdog outside waits for a sign of life"
  fi
  firing="$(compose exec -T prometheus promtool query instant http://localhost:9090 'ALERTS{alertstate="firing",alertname!="Watchdog"}' 2>/dev/null | sed -nE 's/.*alertname="([^"]+)".*/\1/p' | sort -u | paste -sd' ')"
  [[ -z "$firing" ]] && ok "No alarm at the moment" || LOOK "Alarms at the moment: $firing. The portal of the platform explains them."
}

# Who was given a plan keeps it, whatever the setting says. But nobody can change or end it then,
# and our own billing leaves it alone, so it would go on for ever without being paid.
check_selling() {
  title "Selling"
  local given state
  state="$(setting BILLING_ELSEWHERE off)"
  if ! given="$(query "SELECT (SELECT count(*) FROM billing.given_plans) + (SELECT count(*) FROM billing.reseller_totals)")" ||
    [[ ! "$given" =~ ^[0-9]+$ ]]; then
    LOOK "The database does not say whether customers have plans from another portal."
  elif [[ "$state" == on ]]; then
    ok "Another portal sells and bills: $given customers and resellers have a plan or total from it"
  elif ((given)); then
    WRONG "$given customers and resellers have a plan or total from another portal, but BILLING_ELSEWHERE is off, so nobody can change or end it. Set BILLING_ELSEWHERE=on in .env, then run: $apply"
  else
    ok "This platform sells and bills itself"
  fi
}

check_firewall() {
  title "Firewall"
  local rules
  if ((EUID != 0)); then
    LOOK "Only root can see the firewall. Run this script with sudo."
  elif ! has nft; then
    WRONG "There is no firewall. Set it up as in docs/10-docker-deployment.md."
  else
    rules="$(nft list ruleset 2>/dev/null)"
    if production && rules="$(scripts/firewall.sh status 2>&1)"; then
      ok "${rules%%$'\n'*}"
      [[ "$rules" != *$'\n'* ]] || LOOK "${rules#*$'\n'}"
    # Of those for this machine; Docker has tables of its own.
    elif grep -qE 'hook input .*policy drop' <<<"$rules"; then
      ok "The firewall closes what is not opened"
    else
      WRONG "The firewall lets everything in. Set it up as in docs/10-docker-deployment.md."
    fi
  fi
  LOOK "Only another machine sees what is really open. Run there: doctor.sh --outside $(cut -d' ' -f2 <<<"${nodes[0]:-node01 HOST}") $(setting STALWART_PLATFORM_DOMAIN)"
}

groups=(names own-domain mail certificates blocklists machine secrets containers backups alarms selling firewall)
for group in "${@:-${groups[@]}}"; do
  [[ " ${groups[*]} " == *" $group "* ]] || { echo "There is no group $group. There are: ${groups[*]}" >&2; exit 2; }
done
for group in "${@:-${groups[@]}}"; do "check_${group//-/_}"; done
finish
