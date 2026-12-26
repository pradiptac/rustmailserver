#!/usr/bin/env bash
# The DNS records of the platform's own domain and of its mail servers, one in each line:
# name, type and value, with tabs between them. Changes nothing.
#   scripts/own-dns.sh
#
# Reads .mail-nodes and .env, and asks every mail server for the public part of its
# signing keys. scripts/doctor.sh compares the lines with what DNS says.
#
# - The own domain (STALWART_PLATFORM_DOMAIN) is one that only the platform uses for
#   mail, for example a part of the company's domain. If a provider sends the emails of
#   the platform with this domain, add its part to the line with v=spf1, before "-all",
#   and its signing key.
# - PTR records are not set in the own DNS but where the server was rented ("reverse DNS").
# - The names in MAIL_NAMES_ZONE are set by the platform itself.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
fail() { echo "$*" >&2; exit 1; }
line() { printf '%s\t%s\t%s\n' "$@"; }
[[ -f .mail-nodes ]] || fail "There is no mail server in .mail-nodes yet: $(production && echo scripts/deploy.sh mail || echo scripts/add-node.sh)"
domain="$(setting STALWART_PLATFORM_DOMAIN platform.test)"
reports="$(setting MAIL_REPORTS_TO)"

reverse() { # address
  python3 -c 'import ipaddress, sys; print(ipaddress.ip_address(sys.argv[1]).reverse_pointer)' "$1"
}
found='' keys=''
while read -r name url host addresses _; do
  [[ -n "$name" && "$name" != \#* ]] || continue
  found=yes
  for address in ${addresses//,/ }; do
    line "$host" "$([[ "$address" == *:* ]] && echo AAAA || echo A)" "$address"
    line "$(reverse "$address")" PTR "$host"
  done
  # Messages about mail that could not be delivered have an empty sender. Receivers then
  # look at the name of the server.
  line "$host" TXT "v=spf1 a -all"
  line "$domain" MX "10 $host"
  prefix="$([[ "$name" == node01 ]] && echo STALWART || echo "STALWART_${name^^}")"
  keys+="$(STALWART_URL="$url" STALWART_KEY="$(setting "${prefix}_API_KEY")" STALWART_HOSTNAME="$host" \
    STALWART_NODE="$name" STALWART_PLATFORM_DOMAIN="$domain" python3 scripts/stalwart_bootstrap.py own-keys)"$'\n' ||
    fail "$name does not tell its signing keys. Is it running, and is ${prefix}_API_KEY in .env?"
done < .mail-nodes
[[ -n "$found" ]] || fail "There is no mail server in .mail-nodes"
line "$domain" TXT "v=spf1 mx -all"
line "_dmarc.$domain" TXT "v=DMARC1; p=quarantine${reports:+; rua=mailto:$reports}"
# Every server signs with keys of its own.
while IFS='=' read -r name value; do
  [[ -z "$name" ]] || line "$name" TXT "$value"
done <<<"$keys"
