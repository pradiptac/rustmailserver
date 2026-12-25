#!/usr/bin/env bash
# The firewall of a production server: lets in SSH, the web and mail, nothing else.
#   scripts/firewall.sh show      prints the rules, changes nothing
#   scripts/firewall.sh apply     puts them in place, now and after every start
#   scripts/firewall.sh apply --keep   without the question at the end
#   scripts/firewall.sh status    whether they are in place
#   scripts/firewall.sh remove
#
# The usual firewalls (ufw, or rules for `input` only) do not hold for ports that Docker
# publishes, because those packets are forwarded and never reach `input`. These rules look at
# both ways, IPv4 and IPv6. They are in a table of their own: Docker's rules and those of
# others stay as they are, and a packet has to pass all of them. Do not use `ufw` or the
# service `nftables` beside it: that one removes the rules of Docker when it starts.
#
# SSH stays open on the ports that sshd uses and on the one you are using now. If it would be
# cut off all the same: without your answer the rules are gone after a minute.
#
# FIREWALL_MORE, in .env: further open ports, for example "2222,51820/udp".
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
fail() { echo "$*" >&2; exit 1; }
rules=/etc/resellermail/firewall.nft
unit=/etc/systemd/system/resellermail-firewall.service
# Web, and mail: from other servers (25), from mail programs (465, 587, 993, 995), and for
# filters (4190).
open=(80 443 25 465 587 993 995 4190)

ssh_ports() {
  {
    sshd -T 2>/dev/null | sed -n 's/^port //p'
    # "address port address port": the last one is ours.
    [[ -z "${SSH_CONNECTION:-}" ]] || echo "${SSH_CONNECTION##* }"
  } | sort -nu | grep . || echo 22
}
more() { # tcp|udp
  local port
  for port in $(setting FIREWALL_MORE | tr , ' '); do
    [[ "$port" =~ ^[0-9]{1,5}(-[0-9]{1,5})?(/(tcp|udp))?$ ]] || fail "FIREWALL_MORE: not a port: $port"
    [[ "$port" == */* ]] || port="$port/tcp"
    [[ "$port" != */"$1" ]] || echo "${port%/*}"
  done
}
make_rules() {
  local tcp udp ssh
  ssh="$(ssh_ports)"
  tcp="$(printf '%s\n' "$ssh" "${open[@]}" "$(more tcp)" | grep . | sort -nu | paste -sd, | sed 's/,/, /g')"
  udp="$(more udp | paste -sd, | sed 's/,/, /g')"
  cat <<RULES
#!/usr/sbin/nft -f
# Made by scripts/firewall.sh. SSH: $(echo $ssh)
table inet resellermail
delete table inet resellermail
table inet resellermail {
  # Before Docker's own chains. Whatever is dropped here is gone; whatever is accepted
  # still has to pass the others.
  chain allowed {
    # Containers and this machine itself.
    iifname { "lo", "docker*", "br-*", "veth*" } accept
    ct state established,related accept
    ct state invalid drop
    meta l4proto { icmp, ipv6-icmp } accept
    # The port that the visitor asked for: Docker has already put in the one of the
    # container.
    ct original proto-dst { $tcp } meta l4proto tcp accept
RULES
  [[ -z "$udp" ]] || echo "    ct original proto-dst { $udp } meta l4proto udp accept"
  cat <<'RULES'
    # An address for this machine by DHCP, IPv4 and IPv6.
    udp sport 67 udp dport 68 accept
    udp sport 547 udp dport 546 accept
    counter drop
  }
  chain input {
    type filter hook input priority -5; policy accept;
    jump allowed
  }
  chain forward {
    type filter hook forward priority -5; policy accept;
    jump allowed
  }
}
RULES
}
active() { nft list table inet resellermail >/dev/null 2>&1; }
remove() {
  if [[ -e "$unit" ]] && systemctl is-system-running >/dev/null 2>&1; then
    systemctl disable resellermail-firewall.service >/dev/null 2>&1 || true
  fi
  rm -f "$unit" "$rules"
  ! active || nft delete table inet resellermail
}

command -v nft >/dev/null || fail "nft is missing: apt-get install nftables (and leave its service off)"
case "${1:-}" in
  show) make_rules ;;
  status)
    active || { echo "The firewall is NOT in place: scripts/firewall.sh apply"; exit 1; }
    echo "The firewall is in place. Open: $(nft list chain inet resellermail allowed | sed -n 's/.*proto-dst { \(.*\) } accept.*/\1/p; s/.*proto-dst { \(.*\) } meta.*/\1/p' | paste -sd' ')"
    [[ -e "$unit" ]] || echo "It is gone after the next start: there is no $unit."
    ;;
  apply)
    [[ "$(id -u)" == 0 ]] || fail "Only root can do this."
    [[ "${2:-}" =~ ^(--keep)?$ ]] || fail "Unknown: $2"
    if systemctl is-enabled ufw >/dev/null 2>&1 || systemctl is-enabled nftables >/dev/null 2>&1; then
      fail "ufw or the service nftables is switched on. Switch it off first: systemctl disable --now ufw nftables, then systemctl restart docker"
    fi
    new="$(mktemp)"
    trap 'rm -f "$new"' EXIT
    make_rules > "$new"
    nft --check -f "$new" || fail "nft does not take the rules. Nothing was changed."
    nft -f "$new"
    if [[ "${2:-}" != --keep ]]; then
      echo "The rules are in place. Now open a SECOND connection with SSH to this server."
      read -rt "${FIREWALL_WAIT:-60}" -p "Does it work? Type yes within a minute: " answer || answer=''
      if [[ "$answer" != yes ]]; then
        # Back to what there was before.
        if [[ -s "$rules" ]]; then nft -f "$rules"; else nft delete table inet resellermail; fi
        fail "
Without your answer the rules were taken back."
      fi
    fi
    install -d -m 700 "$(dirname "$rules")"
    install -m 600 "$new" "$rules"
    if [[ -d /run/systemd/system ]]; then
      cat > "$unit" <<UNIT
[Unit]
Description=Firewall of ResellerMail
DefaultDependencies=no
Before=network-pre.target docker.service
Wants=network-pre.target
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=$(command -v nft) -f $rules
[Install]
WantedBy=multi-user.target
UNIT
      systemctl daemon-reload
      systemctl enable resellermail-firewall.service >/dev/null 2>&1
    else
      echo "This machine has no systemd. Run at every start: nft -f $rules" >&2
    fi
    echo "Kept in $rules. Open: SSH, the web and mail."
    ;;
  remove)
    [[ "$(id -u)" == 0 ]] || fail "Only root can do this."
    remove
    echo "The firewall is gone."
    ;;
  *) sed -n '2,8p' "$0" >&2; exit 2 ;;
esac
