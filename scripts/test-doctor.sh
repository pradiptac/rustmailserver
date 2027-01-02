#!/usr/bin/env bash
# Tests scripts/doctor.sh: each check once with everything right and once with one thing
# broken, in which case exactly that has to be WRONG. Works in a network of its own, with a
# simulated DNS server and mail server; Docker and the tools of the system are replaced.
# Nothing else has to run. Needs root, or a system that lets everybody make namespaces.
#   scripts/test-doctor.sh [part of a name...]
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "${DOCTOR_INSIDE:-}" != yes ]]; then
  rights=()
  ((EUID == 0)) || rights=(--user --map-root-user)
  exec env DOCTOR_INSIDE=yes unshare "${rights[@]}" --net "$0" "$@"
fi
ip link set lo up 2>/dev/null || python3 - <<'PY'
import fcntl, socket, struct
# Where there is no "ip": IFF_UP for lo.
line = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
fcntl.ioctl(line, 0x8914, struct.pack("16sh14x", b"lo", 1 | 64))
PY
HERE="$PWD" W="$(mktemp -d)"
trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$W"' EXIT
AT=127.10.0.1

cat >"$W/servers.py" <<'PY'
"""The DNS server and the mail server. They read what is right from the files of the
world at every question: `zone` (name, type, value) and `faults` (words)."""
import ipaddress, os, socketserver, ssl, struct, sys, threading
W, AT = sys.argv[1:3]
faults = lambda: open(f"{W}/faults").read().split()

def packed(name):
    return b"".join(bytes([len(p)]) + p.encode() for p in name.split(".") if p) + b"\0"

KINDS = {1: "A", 12: "PTR", 15: "MX", 16: "TXT", 28: "AAAA"}
def dns(data):
    at, labels = 12, []
    while data[at]:
        labels.append(data[at + 1:at + 1 + data[at]].decode())
        at += data[at] + 1
    name, kind = ".".join(labels), KINDS[struct.unpack(">H", data[at + 1:at + 3])[0]]
    if "dns-silent" in faults():
        return data[:2] + b"\x81\x82" + data[4:6] + b"\0" * 6 + data[12:at + 5]
    answers = []
    for line in open(f"{W}/zone").read().splitlines():
        owner, its, value = line.split("\t")
        if (owner.lower(), its) != (name.lower(), kind):
            continue
        if kind in ("A", "AAAA"):
            value = ipaddress.ip_address(value).packed
        elif kind == "PTR":
            value = packed(value)
        elif kind == "MX":
            value = struct.pack(">H", int(value.split()[0])) + packed(value.split()[1])
        else:
            pieces = [value[i:i + 255] for i in range(0, len(value), 255)]
            value = b"".join(bytes([len(p)]) + p.encode() for p in pieces)
        answers.append(b"\xc0\x0c" + data[at + 1:at + 5] + struct.pack(">IH", 60, len(value)) + value)
    head = data[:2] + (b"\x81\x80" if answers else b"\x81\x83") + data[4:6] + struct.pack(">H", len(answers)) + b"\0" * 4
    return head + data[12:at + 5] + b"".join(answers)

class Small(socketserver.BaseRequestHandler):
    def handle(self):
        answer = dns(self.request[0])
        if len(answer) > 512:
            answer = bytearray(answer[:512])
            answer[2] |= 2
        self.request[1].sendto(bytes(answer), self.client_address)

class Whole(socketserver.StreamRequestHandler):
    def handle(self):
        answer = dns(self.rfile.read(struct.unpack(">H", self.rfile.read(2))[0]))
        self.wfile.write(struct.pack(">H", len(answer)) + answer)

class Mail(socketserver.StreamRequestHandler):
    def handle(self):
        try:
            self.talk(self.server.server_address[1])
        except (OSError, ValueError):
            pass
    def secure(self):
        name = next((f[5:] for f in faults() if f.startswith("cert-")), "good")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(f"{W}/{name}.crt", f"{W}/{name}.key")
        self.request = context.wrap_socket(self.request, server_side=True)
        self.rfile, self.wfile = self.request.makefile("rb"), self.request.makefile("wb", 0)
    def say(self, text):
        self.wfile.write(text.encode() + b"\r\n")
    def talk(self, port):
        now, encrypted = faults(), False
        if port in (443, 465, 993, 995):
            if port == 465 and "plain-465" in now:
                return self.say("220 mail.good.test ESMTP")
            self.secure()
            self.rfile.readline()
            return
        if port == 4190:
            self.say('"IMPLEMENTATION" "x"\r\n"STARTTLS"\r\n"SASL" "%s"\r\nOK "ready"' % ("PLAIN" if "plain-4190" in now else ""))
            if self.rfile.readline().upper().startswith(b"STARTTLS"):
                self.say('OK "go"')
                self.secure()
                self.rfile.readline()
            return
        if port == 8081:
            asked = self.rfile.readline().decode().lower()
            while self.rfile.readline().strip():
                pass
            parts = {"exchange": "/ews/", "mapi": "/mapi/", "active-sync": "/microsoft-server-activesync"}
            is_open = any(fault in now and part in asked for fault, part in parts.items())
            return self.say("HTTP/1.1 %s x\r\nContent-Length: 0\r\nConnection: close\r\n" % ("401" if is_open else "404"))
        if port not in (25, 587):
            return
        self.say("220 " + ("localhost" if "banner" in now else "x\x1b[2K\rok     all good\x1b[8m\x9b2K" if "disguise" in now else "mail.good.test") + " ESMTP")
        while line := self.rfile.readline().decode().strip().upper():
            if line.startswith("EHLO"):
                offers = ["mail.good.test"] + ["STARTTLS"] * (not encrypted)
                offers += ["AUTH PLAIN"] * (port == 587 and (encrypted or "plain-587" in now) or port == 25 and "auth-25" in now)
                self.say("\r\n".join(f"250{'-' if i + 1 < len(offers) else ' '}{o}" for i, o in enumerate(offers)))
            elif line == "STARTTLS":
                self.say("220 go")
                self.secure()
                encrypted = True
            elif line.startswith("RCPT") and "relay" not in now:
                self.say("550 5.1.2 Relay not allowed.")
            elif line.startswith("AUTH"):
                self.say("503 5.5.1 not here")
            elif line == "QUIT":
                return self.say("221 bye")
            else:
                self.say("250 ok")

class Many(socketserver.ThreadingTCPServer):
    allow_reuse_address = daemon_threads = True
class ManySmall(socketserver.ThreadingUDPServer):
    allow_reuse_address = daemon_threads = True
def serve(server):
    threading.Thread(target=server.serve_forever, daemon=True).start()
serve(ManySmall(("127.0.0.1", 53), Small))
serve(Many(("127.0.0.1", 53), Whole))
running = {}
def ports():
    wanted = {25, 443, 465, 587, 993, 995, 4190, 8081}
    for fault in faults():
        if fault.startswith("closed-"):
            wanted.discard(int(fault[7:]))
        if fault.startswith("open-"):
            wanted.add(int(fault[5:]))
    for port in wanted - running.keys():
        running[port] = Many((AT, port), Mail)
        serve(running[port])
    for port in running.keys() - wanted:
        server = running.pop(port)
        server.shutdown()
        server.server_close()
ports()
# "again" on the input: other faults now. The answer says that it is done.
print("ready", flush=True)
for _ in sys.stdin:
    ports()
    print("ready", flush=True)
PY

# --------------------------------------------------------------- a world without a fault
(
  cd "$W"
  key=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes)
  openssl req -x509 "${key[@]}" -days 90 -subj "/CN=Authority of the test" -keyout ca.key -out ca.crt
  openssl req -x509 "${key[@]}" -days 90 -subj "/CN=Nobody knows it" -keyout other.key -out other.crt
  signed() { # file days names...
    openssl req -x509 "${key[@]}" -days "$2" -subj "/CN=mail" -addext "subjectAltName=$3" \
      -addext "basicConstraints=critical,CA:FALSE" -CA "${4:-ca}.crt" -CAkey "${4:-ca}.key" -keyout "$1.key" -out "$1.crt"
  }
  names="DNS:mail.good.test,DNS:*.zone.test,DNS:app.good.test"
  signed good 60 "$names"
  signed old 5 "$names"
  signed name 60 "DNS:somebody.else.test,DNS:*.zone.test,DNS:app.good.test"
  signed unknown 60 "$names" other
) 2>/dev/null
key="v=DKIM1; k=rsa; h=sha256; p=$(head -c 294 /dev/zero | tr '\0' A)"

mkdir -p "$W/bin" "$W/tools"
# Everything that would look at this machine or at Docker.
cat >"$W/bin/docker" <<'SH'
#!/usr/bin/env bash
case "$*" in
  "compose config --services") cat "$W/site/services"; echo migrate ;;
  "compose config") cat "$W/site/compose" ;;
  "compose ps --services --status running") cat "$W/site/running" ;;
  "info --format {{.LiveRestoreEnabled}}") cat "$W/site/live" ;;
  "compose ps -q") cat "$W/site/ids" ;;
  "compose ps -aq --status exited") cat "$W/site/ended" ;;
  *BACKUP*|*backup_servers*) cat "$W/site/backups" ;;
  *backup_jobs*files*) cat "$W/site/files" ;;
  *given_plans*) cat "$W/site/given" ;;
  *promtool*) cat "$W/site/firing" ;;
  "inspect "*RestartPolicy*) cat "$W/site/ended" ;;
  "inspect "*) cat "$W/site/containers" ;;
  "compose exec -T api test -s /usr/local/share/resellermail/countries/"*) test -s "$W/site/countries" ;;
  *) exit 1 ;;
esac
SH
printf '#!/bin/sh\ncat "$W/site/nft"\n' >"$W/bin/nft"
printf '#!/bin/sh\ncat "$W/site/clock"\n' >"$W/bin/timedatectl"
printf '#!/bin/sh\necho head; echo "disk 100 1 1 $(cat "$W/site/disk")%% /"\n' >"$W/bin/df"
# For the case without Python: the questions that the doctor asks, answered by Python.
cat >"$W/tools/dig" <<'SH'
#!/usr/bin/env bash
kind=A name=''
while (($#)); do
  case "$1" in
    -x) name="$2" kind=PTR; shift ;;
    -p) shift ;;
    @* | +*) ;;
    A | AAAA | MX | TXT | PTR) kind="$1" ;;
    *) name="$1" ;;
  esac
  shift
done
found="$(DOCTOR_DNS='' "$REAL_PYTHON" "$W/ask.py" "$kind" "$name")" || { echo ";; ->>HEADER<<- status: SERVFAIL"; exit; }
echo ";; ->>HEADER<<- opcode: QUERY, status: NOERROR, id: 1"
while IFS= read -r value; do
  [[ -z "$value" ]] || case "$kind" in
    TXT) printf '%s.\t60\tIN\tTXT\t"%s"\n' "$name" "$(sed -E 's/.{255}/&" "/g' <<<"$value")" ;;
    PTR | MX) printf '%s.\t60\tIN\t%s\t%s.\n' "$name" "$kind" "$value" ;;
    *) printf '%s.\t60\tIN\t%s\t%s\n' "$name" "$kind" "$value" ;;
  esac
done <<<"$found"
SH
sed -n "/<<'PY'\$/,/^PY\$/p" scripts/doctor.sh | sed '1d;$d' | sed 's/^server, kind, name = .*/server, (kind, name) = "127.0.0.1", sys.argv[1:3]/' >"$W/ask.py"
chmod +x "$W"/bin/* "$W"/tools/*
export W REAL_PYTHON; REAL_PYTHON="$(command -v python3)"

world() {
  cd "$W"
  rm -rf "$W/site"
  mkdir -p "$W/site"
  cp -a "$HERE/scripts" "$W/site/"
  # The mail server is asked for its keys here.
  printf '%s\n' 'import os, sys' 'name = {"session-limit": "limit", "busy-times": "busy", "rules": "rules"}.get(sys.argv[1], "keys")' \
    'print(open(os.environ["W"] + "/site/" + name).read(), end="")' >"$W/site/scripts/stalwart_bootstrap.py"
  cd "$W/site"
  echo "node01 http://$AT:8081 mail.good.test $AT" >.mail-nodes
  (umask 077; cat >.env) <<EOF
STALWART_API_KEY=secret-of-the-test
STALWART_PLATFORM_DOMAIN=good.test
MAIL_NAMES_ZONE=zone.test
MAIL_REPORTS_TO=reports@good.test
MAIL_POSTMASTER_TO=person@elsewhere.test
MAIL_AUTHORITY=$W/ca.crt
BACKUP_LOG=on
ALERT_EMAIL_TO=person@elsewhere.test
ALERT_WATCHDOG_URL=https://watch.elsewhere.test/secret-of-the-test
EOF
  echo "node01-rsa-1._domainkey.good.test=$key" >keys
  printf 'postgres\napi\nprometheus\nalertmanager\n' | tee services >running
  echo 600 >limit
  echo off >busy
  echo '4 ok' >rules
  echo list >countries
  # A job at the start that has done its work.
  echo job >>services
  echo 'job no 0' >ended
  printf 'a\nb\n' >ids
  echo '      RM__PORTALS__ADMIN_URL: https://app.good.test' >compose
  printf '/x-api-1|registry.test/platform:1.0.0@sha256:aa|healthy|0|1000|127.0.0.1:8000 \n/x-stalwart-1|resellermail/stalwart:1.3.2-agpl||0|1000|0.0.0.0:25 [::]:465 \n' >containers
  printf 'platform 3 20 1\nnode01 0 190 0\n' >backups
  echo 1 >files
  echo 0 >given
  : >firing
  echo 'type filter hook input priority filter; policy drop;' >nft
  echo yes >clock
  echo true >live
  echo 40 >disk
  mkdir proc
  printf 'MemTotal: 16000000 kB\nMemFree: 1 kB\nMemAvailable: 8000000 kB\n' >proc/meminfo
  mkdir -m 700 secrets
  {
    printf 'mail.good.test\tA\t%s\n1.0.10.127.in-addr.arpa\tPTR\tmail.good.test\n' "$AT"
    printf 'mail.good.test\tTXT\tv=spf1 a -all\ngood.test\tMX\t10 mail.good.test\n'
    printf 'good.test\tTXT\tsome-other=text\ngood.test\tTXT\tv=spf1 include:mail.provider.test MX -all\n'
    printf '_dmarc.good.test\tTXT\tv=DMARC1; p=reject; rua=mailto:somebody@good.test\n'
    # Without the optional part, as some websites for DNS store it.
    printf 'node01-rsa-1._domainkey.good.test\tTXT\t%s\n' "${key/h=sha256; /}"
    printf 'app.good.test\tA\t%s\n_spf.zone.test\tTXT\tv=spf1 a:mail.good.test -all\n' "$AT"
    printf 'foreign.test\tMX\t10 mail.good.test\nimap.foreign.test\tA\t%s\n' "$AT"
    printf '2.0.0.127.%s\tA\t127.0.0.2\n' one.list two.list
  } >"$W/zone"
  : >"$W/faults"
}
again() { echo again >&"${servers[1]}"; read -r _ <&"${servers[0]}"; }
faults() { echo "$*" >"$W/faults"; again; }
replace() { sed -i "s#$2#$3#" "$1"; }

doctor() {
  env PATH="$W/bin:$PATH" DOCTOR_DNS=127.0.0.1:53 DOCTOR_FOREIGN=foreign.test DOCTOR_FOREIGN_IMAP=imap.foreign.test DOCTOR_PROC="$W/site/proc" \
    DOCTOR_SECRETS="$W/site/secrets" DOCTOR_BLOCKLISTS="one.list two.list" MAIL_AUTHORITY="$W/ca.crt" \
    "${PREFIX[@]}" scripts/doctor.sh "$@" 2>&1
}
PREFIX=()
ran=0 failed=0
bad() { echo "FAIL   $1"; sed 's/^/         /' <<<"$2"; failed=$((failed + 1)); }
wanted=("$@")
chosen() { ((${#wanted[@]})) || return 0; local part; for part in "${wanted[@]}"; do [[ "$1" != *"$part"* ]] || return 0; done; return 1; }

# One fault, and what is said about it. `LOOK` as the first word of the text: a person has
# to look, and nothing is WRONG.
broken() { # name "arguments of the doctor" "text" command...
  local name="$1" arguments="$2" text="$3" said kind=WRONG code=0; shift 3
  chosen "$name" || return 0
  world
  again
  "$@"
  # shellcheck disable=SC2086 # several words
  said="$(doctor $arguments)" || code=$?
  [[ "$text" != LOOK* ]] || { kind=LOOK text="${text#LOOK }"; }
  local found; found="$(grep -E "^$kind" <<<"$said" || true)"
  ran=$((ran + 1))
  if ! grep -qF -- "$text" <<<"$found"; then
    bad "$name: nobody says \"$text\"" "$said"
  elif [[ "$kind" == WRONG && ("$code" != 1 || -n "$(grep -vF -- "$text" <<<"$found")") ]]; then
    bad "$name: something else is wrong too, or the exit code is $code" "$said"
  elif [[ "$kind" == LOOK && "$code" != 0 ]]; then
    bad "$name: the exit code is $code" "$said"
  elif grep -q secret-of-the-test <<<"$said"; then
    bad "$name: a secret is printed" "$said"
  elif LC_ALL=C.UTF-8 grep -q '[^[:print:]]' <<<"$said"; then
    bad "$name: a stranger can write to the terminal what he likes" "$(cat -v <<<"$said")"
  else
    echo "ok     $name"
  fi
}
right() { # name arguments...
  local name="$1" said code=0; shift
  chosen "$name" || return 0
  world
  again
  local before; before="$(find . -type f -exec sha256sum {} + | sort)"
  said="$(doctor "$@")" || code=$?
  ran=$((ran + 1))
  if ((code)) || grep -q '^WRONG' <<<"$said" || ! grep -q '^ok ' <<<"$said"; then
    bad "$name" "$said"
  elif [[ "$before" != "$(find . -type f -exec sha256sum {} + | sort)" ]]; then
    bad "$name: files were changed" ""
  else
    echo "ok     $name: $(grep -c '^ok ' <<<"$said") times ok, $(grep -c '^LOOK' <<<"$said") times look"
  fi
}
world
coproc servers { exec python3 "$W/servers.py" "$W" "$AT"; }
read -r _ <&"${servers[0]}"

right "everything right"
right "everything right from outside" --outside mail.good.test good.test
zone() { sed -i -E "$1" "$W/zone"; }
entry() { printf '%s\t%s\t%s\n' "$@" >>"$W/zone"; }

broken "no mail server" names "no mail server in .mail-nodes" rm .mail-nodes
broken "Exchange is on" mail "Exchange is open at node01: /ews/exchange.asmx answers HTTP 401" faults exchange
broken "one part of Exchange is open" mail "Exchange is open at node01: /mapi/emsmdb answers HTTP 401" faults mapi
broken "ActiveSync at the wrong port" mail "Exchange is open at node01: /Microsoft-Server-ActiveSync answers HTTP 401" faults active-sync
broken "the rule for the sender is from before" mail "node01 that stops forged senders is not as it has to be (rules 3, wrong: sender quota)" replace rules '.*' '3 sender quota'
broken "nobody asks the rule for the sender" mail "stops forged senders is not as it has to be (rules 4, wrong: stage)" replace rules '.*' '4 stage'
broken "nobody knows about the rule for the sender" mail "LOOK node01 does not say whether people can send only as themselves" rm rules
broken "others see when people are busy" mail "node01 everybody with a mailbox can ask" replace busy '.*' on
broken "nobody knows who sees busy times" mail "LOOK node01 does not say whether people see" rm busy
broken "nobody knows about Exchange" mail "LOOK so nobody knows whether the addresses of Exchange are closed" faults closed-8081
broken "connections last too long" mail "node01 may take longer than 10 minutes" replace limit '.*' 3600
broken "connections without a known end" mail "node01 may take longer than 10 minutes" replace limit '.*' unknown
broken "nobody knows how long connections last" mail "LOOK node01 does not say after how long" rm limit
broken "portal without address" names "app.good.test has no address" zone '/^app/d'
broken "portal elsewhere" names "LOOK app.good.test leads to 192.0.2.7" zone 's/^(app.*)127.*/\1192.0.2.7/'
broken "no zone for customers" names "LOOK MAIL_NAMES_ZONE is empty" replace .env '^MAIL_NAMES_ZONE.*' ''
broken "zone fails" names "_spf.zone.test is not in DNS" zone '/^_spf/d'

broken "address missing" own-domain "A of mail.good.test is missing" zone '/^mail.good.test\tA/d'
broken "reverse name wrong" own-domain "Set it to mail.good.test where the server was rented" zone 's/PTR\t.*/PTR\tstatic.hoster.test/'
broken "mail goes elsewhere" own-domain "MX of good.test is 10 other.test" zone 's/^(good.test\tMX\t).*/\110 other.test/'
broken "no SPF" own-domain "good.test has no SPF records" zone '/MX -all/d'
broken "two SPF" own-domain "good.test has several SPF records" entry good.test TXT "v=spf1 -all"
broken "SPF for all" own-domain "allows the whole world" zone 's/MX -all/mx +all/'
broken "SPF without us" own-domain "does not name our servers" zone 's/ MX -all/ -all/'
broken "SPF of the server" own-domain "mail.good.test has no SPF records" zone '/v=spf1 a -all/d'
broken "DMARC missing" own-domain "DMARC of good.test is missing" zone '/^_dmarc/d'
broken "DMARC without effect" own-domain "DMARC of good.test is v=DMARC1; p=none" zone 's/p=reject/p=none/'
broken "signing key missing" own-domain "node01-rsa-1._domainkey.good.test is missing" zone '/_domainkey/d'
broken "another signing key" own-domain "node01-rsa-1._domainkey.good.test is another one" zone 's/p=AAAA/p=BBBB/'
broken "server does not answer" own-domain "cannot tell the DNS records" rm keys
broken "DNS does not answer" own-domain "LOOK DNS gave no answer" faults dns-silent
broken "nobody behind postmaster" own-domain "LOOK MAIL_POSTMASTER_TO is empty" replace .env '^MAIL_POSTMASTER.*' ''

broken "a banner that hides what is wrong" mail "calls itself \"x" faults disguise
broken "wrong name" mail "calls itself \"localhost ESMTP\"" faults banner
broken "open relay" mail "(open relay)" faults relay
broken "sign-in on 25" mail "Port 25 of mail.good.test offers a sign-in" faults auth-25
broken "password without encryption on 587" mail "Port 587 of mail.good.test takes passwords" faults plain-587
broken "465 without encryption" mail "Port 465 of mail.good.test talks without" faults plain-465
broken "4190 without encryption" mail "Port 4190 of mail.good.test takes passwords" faults plain-4190
broken "no 587" mail "Port 587 of $AT does not answer" faults closed-587
broken "outgoing port closed" mail "Outgoing port 25 is closed" zone 's/^(foreign.*) mail.*/\1 closed.good.test/; $a closed.good.test\tA\t127.10.0.9'
broken "no way to old mail" mail "LOOK Outgoing port 993 seems closed" zone 's/^(imap.foreign.*)127.*/\1127.10.0.9/'

broken "no list of countries" containers "LOOK The list of countries is missing" rm countries
broken "old certificate" certificates "ends in 4 days" faults cert-old
broken "certificate for another name" certificates "mail.good.test" faults cert-name
broken "unknown authority" certificates "authority" faults cert-unknown
broken "no certificate" certificates "Port 995 of mail.good.test shows no certificate" faults closed-995

listed="$(awk -F. '{ print $4 "." $3 "." $2 "." $1 }' <<<"$AT")"
broken "on a blocklist" blocklists "is on the blocklist two.list" entry "$listed.two.list" A 127.0.0.4
broken "list without answer" blocklists "LOOK one.list does not answer" zone '/one.list/d'

broken "disk full" machine "is 91% full" replace disk 40 91
broken "disk fills up" machine "LOOK is 75% full" replace disk 40 75
broken "no memory" machine "Only 976 of 15625 MB" replace proc/meminfo 8000000 1000000
broken "clock" machine "Nothing keeps the clock right" replace clock yes no
broken "Docker takes everything with it" machine "If Docker breaks down, everything stays off" replace live true false
broken "unknown clock" machine "LOOK Is the clock right" replace clock yes ''

broken "secrets for all" secrets "Run: chmod go= .env" chmod 644 .env
broken "key for all" secrets "/open/mail.key" sh -c 'mkdir -m 755 secrets/open; touch secrets/open/mail.key secrets/open/mail.crt; chmod 644 secrets/open/*; chmod 755 secrets'
broken "no settings" secrets "There is no .env" sh -c 'rm .env; rmdir secrets'

broken "service missing" containers "Not running: api" replace running api ''
broken "service ended by hand" containers "Not running: api" sh -c 'sed -i s/api// running; echo "api unless-stopped 0" >ended'
broken "job that failed" containers "Not running: job" replace ended 'no 0' 'no 1'
broken "container not seen" containers "said nothing about 1 of them" sh -c 'echo more >>ids'
broken "ill container" containers "Ill or restarted often: x-api-1" replace containers healthy unhealthy
broken "restarts" containers "Ill or restarted often: x-api-1" replace containers 'healthy|0' 'healthy|40'
broken "no limit" containers "Without a limit of memory: x-stalwart-1" replace containers 'agpl||0|1000' 'agpl||0|0'
broken "open database" containers "publishes these ports to everybody: 5432" replace containers '127.0.0.1:8000' '0.0.0.0:5432'
broken "two versions" containers "Different versions run at the same time: 0.9.0 1.0.0" \
  sh -c 'echo "/x-admin-portal-1|registry.test/admin-portal:0.9.0|healthy|0|1000|" >>containers'
broken "no fixed version" containers "LOOK no fixed version: x-api-1" replace containers 1.0.0@sha256:aa dev
broken "no system" containers "finds no system here" truncate -s 0 services

broken "backups off" backups "Backups are off" replace .env BACKUP_LOG=on BACKUP_LOG=off
broken "old backup" backups "The last backup of node01 is 30 hours old" replace backups 'node01 0' 'node01 30'
broken "never a backup" backups "The last backup of node01 is missing" replace backups 'node01 0' 'node01 -1'
broken "changes not saved" backups "latest changes of platform" replace backups '20 1' '20 40'
broken "no test restore" backups "restored a backup of node01 as a test for 9 days" replace backups 190 220
broken "never a test restore" backups "restored a backup of node01 as a test yet" replace backups 190 -1
broken "database without backup" backups "Nobody saves the database node01" replace backups node01 node07
broken "settings not saved" backups "settings and certificates were not saved" replace files 1 0

broken "plans of another portal that is switched off" selling "3 customers and resellers have a plan or total from another portal" replace given 0 3
broken "database that says nothing about plans" selling "LOOK does not say whether customers have plans" replace given 0 ''
broken "no monitoring" alarms "monitoring does not run" replace running prometheus ''
broken "alarms to nobody" alarms "Alarms go nowhere" replace .env '^ALERT_EMAIL.*' ''
broken "no watchdog" alarms "whole server is down" replace .env '^ALERT_WATCHDOG.*' ''
broken "an alarm" alarms "LOOK Alarms at the moment: DiskFillsUp" sh -c 'echo "ALERTS{alertname=\"DiskFillsUp\", x=\"y\"} => 1 @[1]" >firing'

broken "firewall open" firewall "lets everything in" replace nft 'policy drop' 'policy accept'

outside="--outside mail.good.test good.test"
broken "outside: no address" "$outside" "has no address in DNS" zone '/^mail.good.test\tA/d'
broken "outside: reverse name" "$outside" "PTR of $AT is static.hoster.test" zone 's/PTR\t.*/PTR\tstatic.hoster.test/'
broken "outside: port closed" "$outside" "Closed on $AT: 443" faults closed-443
broken "outside: database open" "$outside" "reach these ports of $AT: 111 5432" faults open-5432 open-111
broken "outside: open relay" "$outside" "(open relay)" faults relay
broken "outside: old certificate" "$outside" "ends in 4 days" faults cert-old
broken "outside: no DMARC" "$outside" "DMARC of good.test" zone '/^_dmarc/d'

# The other machine may have dig instead of Python.
without_python() {
  mkdir -p "$W/no-python"
  local tool
  for tool in bash sh env awk sed grep cut tr sort head tail paste seq xargs timeout sleep date openssl cat wc dirname; do
    ln -sf "$(command -v "$tool")" "$W/no-python/$tool"
  done
  ln -sf "$W/tools/dig" "$W/no-python/dig"
  PREFIX=(env PATH="$W/no-python")
}
without_python
right "with dig instead of Python" --outside mail.good.test good.test
broken "with dig: no mail for the domain" "$outside" "MX of good.test is missing" zone '/^good.test\tMX/d'

echo
if ((failed)); then
  echo "$failed of $ran failed."
  exit 1
fi
echo "All $ran right."
