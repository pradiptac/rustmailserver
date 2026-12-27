#!/usr/bin/env bash
# A whole production system on this machine, with everything around it: scripts/deploy.sh is
# tried as on a real server. Nothing leaves the machine, nothing else on it is touched.
#   scripts/test-deploy.sh                    everything, about an hour
#   scripts/test-deploy.sh lab install web    only these parts, in this order. The system
#                                             stays, so that further parts can follow
#   scripts/test-deploy.sh down               removes it
#   scripts/test-deploy.sh server COMMAND...  runs something on the "server"
# Parts: lab install web mail secrets scan settings doctor upgrade offline renew restore machine down
#
# The server is a network of its own with a Docker of its own, so it has the real ports and a
# firewall. The other side of its cable is the "internet" with, as simulations: DNS and the
# API of Cloudflare, an authority (Pebble), storage, a registry, a provider for email, another
# mail server, and visitors with addresses of their own.
#
# Needs root, about 12 GB of disk and 6 GB of memory, iproute2, nftables, and Go for Pebble and
# the registry. TEST_IMAGE_TAG: tag of our images, see scripts/build-images.sh.
# TEST_WITHOUT_GRAFANA=yes: saves 2 GB of disk. TEST_DOCTOR_KNOWS: something that the doctor may find
# wrong, as a regular expression.
set -euo pipefail
cd "$(dirname "$0")/.."
name="${TEST_NAME:-deploy-test}" tag="${TEST_IMAGE_TAG:-dev}"
folder="${TEST_FOLDER:-$PWD/target/$name}"
export TEST_FOLDER="$folder" TEST_NAME="$name"
registry=registry.example.org/resellermail
[[ "$(id -u)" == 0 ]] || { echo "Only root can do this." >&2; exit 1; }
say() { echo "      $*"; }
ok() { echo "ok    $*"; }
fail() { echo "FAIL  $*" >&2; exit 1; }

# --- Inside of one of the two sides

clean=(env -i "PATH=/usr/local/sbin:$PATH" TERM=dumb LANG=C.UTF-8)
on_server() { nsenter -t "$(cat "$folder/server.pid")" -m -n "$@"; }
server() { on_server --wdns=/opt/resellermail "${clean[@]}" HOME=/root "$@"; }
world() { nsenter --net="/run/netns/$name-world" "${clean[@]}" HOME="$folder/world" TEST_FOLDER="$folder" SSL_CERT_FILE="$folder/world/bundle.crt" "$@"; }
sql() { server docker compose exec -T postgres psql -XAtq -U postgres -d resellermail_platform -v ON_ERROR_STOP=1 -c "$1"; }
check() { world python3 "$PWD/scripts/test-deploy.py" "$@"; }

# --- The lab

certificate() { # name...
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 -subj "/CN=$1" \
    -CA ca.crt -CAkey ca.key -addext "subjectAltName=$(printf 'DNS:%s,' "$@" | sed 's/,$//')" \
    -addext "basicConstraints=critical,CA:FALSE" -keyout "$1.key" -out "$1.crt" 2>/dev/null
}
from_image() { # image path
  local id
  id="$(docker create "$1" none)"
  docker cp -q "$id:$2" "$folder/bin/"
  docker rm "$id" >/dev/null
}
programs() {
  local bin="$folder/bin" file
  mkdir -p "$bin"
  [[ -e "$bin/coredns" ]] || from_image docker.io/coredns/coredns:1.12.0 /coredns
  [[ -e "$bin/mailpit" ]] || from_image docker.io/axllent/mailpit:v1.35.1 /mailpit
  [[ -e "$bin/versitygw" ]] || from_image docker.io/versity/versitygw:v1.12.0 /usr/local/bin/versitygw
  # TEST_PROGRAMS: a folder that has them already.
  for file in pebble registry; do
    [[ -e "$bin/$file" || ! -e "${TEST_PROGRAMS:-/none}/$file" ]] || cp "$TEST_PROGRAMS/$file" "$bin/"
  done
  [[ -e "$bin/pebble" ]] || GOBIN="$bin" go install github.com/letsencrypt/pebble/v2/cmd/pebble@v2.10.3
  [[ -e "$bin/registry" ]] || GOBIN="$bin" go install github.com/distribution/distribution/v3/cmd/registry@v3.0.0
}
in_background() { # log [NAME=value...] command...
  local what="$1"
  shift
  setsid nsenter --net="/run/netns/$name-world" "${clean[@]}" HOME="$folder/world" "$@" >"$folder/log/$what" 2>&1 &
  echo $! >> "$folder/pids"
}
lab() {
  local here="$PWD" last side
  [[ ! -e "$folder/server.pid" ]] || fail "There is a lab already. First: scripts/test-deploy.sh down"
  programs
  # `down` removes only what has this mark.
  cat /proc/sys/kernel/random/boot_id > "$folder/.deploy-test"
  mkdir -p "$folder"/{log,world/{zones,storage/{data,versions,iam}},server/{opt,docker,etc,etc-docker,root}}
  # The cable. The addresses are for documentation: nobody has them.
  ip netns add "$name-server"
  ip netns add "$name-world"
  local world=(ip -n "$name-world") server=(ip -n "$name-server")
  ip link add eth0 netns "$name-server" type veth peer name cable netns "$name-world"
  "${server[@]}" addr add 198.51.100.10/24 dev eth0
  # The services, another mail server, and two visitors.
  for last in 1 4 5 6 7 8 25 53 77 78; do "${world[@]}" addr add "198.51.100.$last/24" dev cable; done
  for side in server world; do ip -n "$name-$side" link set lo up; done
  "${world[@]}" link set cable up
  "${server[@]}" link set eth0 up
  "${server[@]}" route add default via 198.51.100.1
  if [[ -e /proc/sys/net/ipv6 ]]; then
    "${server[@]}" -6 addr add 2001:db8:1::10/64 dev eth0 nodad
    for last in 1 25 77; do "${world[@]}" -6 addr add "2001:db8:1::$last/64" dev cable nodad; done
    "${server[@]}" -6 route add default via 2001:db8:1::1
  else
    say "This machine has no IPv6. Everything about IPv6 is left out."
  fi

  cd "$folder/world"
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 -subj "/CN=Authority of the test" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" -keyout ca.key -out ca.crt 2>/dev/null
  certificate api.cloudflare.com
  certificate services.example.org '*.example.org'
  # The password is "read-only-token".
  # shellcheck disable=SC2016
  echo 'test:$2b$05$vNlLf32UwwvPLTe8fSJHk.060ABDxB5Fke3Ymd0arPxcDu6HUEgtK' > registry.users
  cat > registry.yml <<YML
version: 0.1
storage: { filesystem: { rootdirectory: $PWD/registry } }
http:
  addr: 198.51.100.6:443
  tls: { certificate: $PWD/services.example.org.crt, key: $PWD/services.example.org.key }
auth: { htpasswd: { realm: test, path: $PWD/registry.users } }
YML
  printf '. {\n  bind 198.51.100.53\n  auto {\n    directory %s\n    reload 1s\n  }\n}\n' "$PWD/zones" > Corefile
  # The mail server takes no certificate that ends within an hour.
  cat > pebble.json <<JSON
{"pebble": {"listenAddress": "198.51.100.7:14000", "managementListenAddress": "198.51.100.7:15000",
 "certificate": "$PWD/services.example.org.crt", "privateKey": "$PWD/services.example.org.key",
 "httpPort": 80, "tlsPort": 443, "ocspResponderURL": "", "retryAfter": {"authz": 3, "order": 3},
 "profiles": {"default": {"description": "short", "validityPeriod": ${TEST_CERTIFICATE_SECONDS:-3900}}}}}
JSON
  # The password of the provider for email.
  echo "platform:provider-secret" > smtp.users
  in_background cloudflare "TEST_FOLDER=$folder" python3 "$here/scripts/test-deploy.py" cloudflare
  for _ in $(seq 50); do [[ ! -e zones/db.example.com ]] || break; sleep 0.1; done
  in_background dns "$folder/bin/coredns" -conf "$PWD/Corefile"
  in_background pebble PEBBLE_VA_NOSLEEP=1 "$folder/bin/pebble" -config "$PWD/pebble.json" -dnsserver 198.51.100.53:53
  in_background registry OTEL_TRACES_EXPORTER=none "$folder/bin/registry" serve "$PWD/registry.yml"
  in_background provider "$folder/bin/mailpit" --database "$PWD/provider.db" --smtp 198.51.100.8:465 --listen 198.51.100.8:8025 \
    --smtp-require-tls --smtp-tls-cert "$PWD/services.example.org.crt" --smtp-tls-key "$PWD/services.example.org.key" \
    --smtp-auth-file "$PWD/smtp.users"
  in_background others "$folder/bin/mailpit" --database "$PWD/others.db" --smtp 198.51.100.25:25 --listen 198.51.100.25:8025 \
    --smtp-disable-rdns --smtp-tls-cert "$PWD/services.example.org.crt" --smtp-tls-key "$PWD/services.example.org.key"
  in_background storage ROOT_ACCESS_KEY=storage-owner ROOT_SECRET_KEY=storage-owner-secret "$folder/bin/versitygw" \
    --port 198.51.100.5:443 --cert "$PWD/services.example.org.crt" --key "$PWD/services.example.org.key" \
    --iam-dir "$PWD/storage/iam" --quiet posix --versioning-dir "$PWD/storage/versions" "$PWD/storage/data"
  cd "$here"
  cat /etc/ssl/certs/ca-certificates.crt "$folder/world/ca.crt" > "$folder/world/bundle.crt"
  echo "nameserver 198.51.100.53" > "$folder/server/resolv.conf"
  # Pebble makes its authority new at every start.
  for _ in $(seq 100); do
    world curl -sf --resolve acme.example.org:15000:198.51.100.7 https://acme.example.org:15000/roots/0 > "$folder/world/pebble.crt" && break
    sleep 0.2
  done
  [[ -s "$folder/world/pebble.crt" ]] || { cat "$folder/log/pebble"; fail "Pebble does not start"; }
  cat "$folder/world/pebble.crt" >> "$folder/world/bundle.crt"
  check storage

  # The server: its own folders for all that deploy.sh and Docker touch.
  # shellcheck disable=SC2016
  setsid nsenter --net="/run/netns/$name-server" unshare -m bash -c '
    set -e
    mount --make-rprivate /
    mount -t tmpfs tmpfs /run
    mkdir -p /opt/resellermail /etc/resellermail /etc/docker /var/lib/docker
    mount --bind "$1/server/opt" /opt/resellermail
    mount --bind "$1/server/etc" /etc/resellermail
    mount --bind "$1/server/etc-docker" /etc/docker
    mount --bind "$1/server/docker" /var/lib/docker
    mount --bind "$1/world/bundle.crt" /etc/ssl/certs/ca-certificates.crt
    mount --bind "$1/server/resolv.conf" "$(readlink -f /etc/resolv.conf)"
    touch /run/ready
    exec sleep infinity' _ "$folder" >"$folder/log/server" 2>&1 &
  echo $! > "$folder/server.pid"
  for _ in $(seq 50); do on_server test -e /run/ready && break; sleep 0.1; done
  on_server test -e /run/ready || { cat "$folder/log/server"; fail "The server does not start"; }
  start_docker
  images_and_releases
  ok "lab: a server with a Docker of its own, and the internet around it"
}
# HOME is a folder of its own, because sign-ins to registries are kept there.
start_docker() {
  setsid nsenter -t "$(cat "$folder/server.pid")" -m -n "${clean[@]}" HOME=/root dockerd --live-restore --cgroup-parent "$name" >"$folder/log/docker" 2>&1 &
  echo $! > "$folder/docker.pid"
  for _ in $(seq 60); do
    # The one of this machine would answer if its socket were still in sight.
    [[ "$(on_server docker info -f '{{.CgroupDriver}} {{.ID}}' 2>/dev/null)" == "$(docker info -f '{{.CgroupDriver}} {{.ID}}')" ]] && fail "This is the Docker of the machine, not of the lab"
    on_server docker info >/dev/null 2>&1 && return
    sleep 0.5
  done
  tail -5 "$folder/log/docker"
  fail "The Docker of the server does not start"
}

# Versions of the same programs with other numbers: what is tested here is the way between
# them. 0.90.2 has an API that does not start, 0.90.3 a migration that does not work.
images_and_releases() {
  local all=() others=() variable image version source="$folder/world/source"
  while read -r variable image; do
    # With a name of the lab, because this machine may know it only by its digest.
    # Its container is not started then, see part_install.
    [[ "$variable" != IMAGE_GRAFANA || -z "${TEST_WITHOUT_GRAFANA:-}" ]] || image=resellermail/unbound:1.22-1
    docker image inspect "$image" >/dev/null 2>&1 || docker pull -q --platform linux/amd64 "$image" >/dev/null
    docker tag "$image" "$name/${variable,,}:test"
    others+=("$variable=$name/${variable,,}:test")
    all+=("$name/${variable,,}:test")
  done < <(grep -hoE '\$\{IMAGE_[A-Z_]+:-[^$]*\}' infrastructure/compose/{base,prod}.yml | grep -v IMAGE_TAG | sort -u | sed -E 's/^\$\{([A-Z_]+):-(.*)\}$/\1 \2/')
  for image in platform backup-files admin-portal reseller-portal customer-portal; do all+=("resellermail/$image:$tag"); done
  all+=(resellermail/postgres:18-pgbackrest-2.60.2-4)
  say "copying the images"
  docker save --platform linux/amd64 "${all[@]}" | server docker load -q >/dev/null
  docker image rm "${all[@]:0:${#others[@]}}" >/dev/null
  server docker login registry.example.org -u test --password-stdin <<<read-only-token >"$folder/log/login" 2>&1 ||
    { cat "$folder/log/login"; fail "The registry does not work"; }
  # The repository as it is now, also what is not in a commit yet.
  mkdir -p "$source"
  git ls-files -z --cached --others --exclude-standard | tar --null -T - -c --ignore-failed-read 2>/dev/null | tar -x -C "$source"
  local git=(git -C "$source" -c user.name=test -c user.email=test@example.org)
  "${git[@]}" init -q
  "${git[@]}" add -A
  "${git[@]}" commit -qm test
  for version in 0.90.0 0.90.1 0.90.2 0.90.3; do
    say "release $version"
    for image in platform backup-files admin-portal reseller-portal customer-portal; do
      {
        echo "FROM resellermail/$image:$tag"
        [[ "$image" != platform ]] || case "$version" in
          0.90.2) broken '[ "$#" != 0 ] || exit 1' ;;
          0.90.3) broken '[ "$1" != migrate ] || exit 1' ;;
        esac
      } | server docker build -q --label "org.opencontainers.image.version=$version" -t "resellermail/$image:$version" - \
        >"$folder/log/build" 2>&1 || { cat "$folder/log/build"; fail "$image cannot be built"; }
    done
    # Something in the files changes as well, and the mail server needs its settings again.
    [[ "$version" == 0.90.0 ]] || sed -i "s/^mail_setup=.*/mail_setup=9${version##*.}/" "$source/scripts/lib.sh"
    [[ "$version" == 0.90.0 ]] || { echo "# $version" | tee -a "$source/FEATURES.md" >> "$source/infrastructure/monitoring/prometheus.yml" && "${git[@]}" commit -qam "$version"; }
    on_server --wdns="$source" "${clean[@]}" HOME=/root "${others[@]}" bash -ec "
      [[ ! -e images.lock ]] || rm images.lock
      scripts/release.sh push $version $registry
      scripts/release.sh archive $version '$folder/world/releases/$version'
      scripts/release.sh publish $version $registry '$folder/world/releases/$version'" >"$folder/log/release-$version" 2>&1 ||
      { tail -5 "$folder/log/release-$version"; fail "The release $version cannot be made"; }
  done
  server docker logout registry.example.org >/dev/null 2>&1
  # So everything has to come from the registry.
  server docker image prune -af >/dev/null
  server docker builder prune -af >/dev/null
}
broken() { # what the program does first
  echo USER root
  echo 'RUN mv /usr/local/bin/resellermail-api /usr/local/bin/real'
  printf 'COPY --chmod=755 <<"END" /usr/local/bin/resellermail-api\n#!/bin/sh\n%s\nexec real "$@"\nEND\n' "$1"
  echo USER resellermail
}

down() {
  local file pid side
  [[ -e "$folder/.deploy-test" ]] || { say "There is no lab in $folder"; return 0; }
  # After a start of the machine these numbers are those of other programs.
  [[ "$(cat "$folder/.deploy-test")" == "$(cat /proc/sys/kernel/random/boot_id)" ]] || rm -f "${folder:?}"/{pids,server.pid,docker.pid}
  if [[ -e "$folder/server.pid" ]] && on_server test -e /run/ready 2>/dev/null; then
    # shellcheck disable=SC2016
    on_server bash -c 'docker ps -aq | xargs -r docker rm -fv' >/dev/null 2>&1 || true
  fi
  for file in docker.pid server.pid pids; do
    [[ -e "$folder/$file" ]] || continue
    while read -r pid; do kill "$pid" 2>/dev/null || true; done < "$folder/$file"
    sleep 2
  done
  # Places for mounts, which stay empty on the machine itself.
  rmdir /opt/resellermail /etc/resellermail 2>/dev/null || true
  for side in server world; do ip netns del "$name-$side" 2>/dev/null || true; done
  for file in world server log; do rm -rf "${folder:?}/$file"; done
  rm -f "${folder:?}"/{pids,server.pid,docker.pid,.deploy-test}
  # The programs stay for the next time.
  ok "down: removed"
}

# --- The parts

# The disk is that of the machine on which this runs.
deploy() { server DEPLOY_DISK_FULL=99 DEPLOY_LEAST_GB=1 scripts/deploy.sh "$@"; }
# scripts/test-deploy.py is the person on the server: it answers the questions.
person() { python3 scripts/test-deploy.py person "$(cat "$folder/server.pid")" "$@"; }
# Data of version 0.9 takes the way of a real upgrade: its database, then the new programs.
old_data() {
  local image="${TEST_OLD_IMAGE:-resellermail/platform:0.9}"
  docker image inspect "$image" >/dev/null 2>&1 || { say "$image is not here: no data of version 0.9"; return; }
  docker save --platform linux/amd64 "$image" | server docker load -q >/dev/null
  server scripts/render-secrets.py >/dev/null
  server docker compose up -d --wait postgres redis >/dev/null 2>&1
  check old "$image"
  server docker image rm "$image" >/dev/null
}
part_install() {
  # As the instructions say: unpack a release into an empty folder, start the script.
  tar -xzf "$folder/world/releases/0.90.0/resellermail-0.90.0.tar.gz" -C "$folder/server/opt" --strip-components=1
  # Only what the simulation needs. Everything else has to come from the questions.
  mkdir -p "$folder/server/etc/test"
  cp "$folder/world/bundle.crt" "$folder/server/etc/test/"
  python3 scripts/test-deploy.py override "$folder/server/etc/test"
  chmod 755 "$folder/server/etc" "$folder/server/etc/test"
  chmod 644 "$folder"/server/etc/test/*
  cat > "$folder/server/opt/.env" <<ENV
COMPOSE_FILE=infrastructure/compose/base.yml:infrastructure/compose/prod.yml:/etc/resellermail/test/test.yml
ACME_DIRECTORY=https://acme.example.org:14000/dir
ACME_HOURS=1
ACME_RENEW_BEFORE=R12
BACKUP_S3_CA_FILE=/etc/resellermail/test/bundle.crt
MAIL_AUTHORITY=/etc/resellermail/test/bundle.crt
DOCKER_SUBNET=10.234
ENV
  [[ -z "${TEST_WITHOUT_GRAFANA:-}" ]] || echo COMPOSE_PROFILES=monitoring,backup >> "$folder/server/opt/.env"
  local moment
  # Cut off at many moments with a kill that nothing can catch.
  if [[ -z "${TEST_SMOOTH:-}" ]]; then
    for moment in 'Images of version' '==> Firewall' '==> Databases' '==> Mail server' '==> node01 and the other' 'waiting for the certificate of' '==> Starting everything'; do
      person --kill "$moment" "$([[ "$moment" == *Firewall ]] && echo 0.5 || echo 3)" scripts/deploy.sh install > "$folder/log/install-cut" 2>&1 || true
      grep -q '^KILLED' "$folder/log/install-cut" || { tail -20 "$folder/log/install-cut"; fail "The install never came to: $moment"; }
      [[ "$moment" != '==> Firewall' ]] || old_data
    done
    ok "install: killed seven times"
  fi
  person scripts/deploy.sh install > "$folder/log/install" 2>&1 || { tail -30 "$folder/log/install"; fail "install"; }
  grep -q 'is installed' "$folder/log/install" || { tail -30 "$folder/log/install"; fail "install did not reach its end"; }
  # And once more, on a system that works: nothing changes.
  local before; before="$(server docker compose ps -q | sort)"
  person scripts/deploy.sh install > "$folder/log/install-again" 2>&1 || { tail -30 "$folder/log/install-again"; fail "install, once more"; }
  [[ "$(server docker compose ps -q | sort)" == "$before" ]] || fail "A second install made containers anew"
  ok "install: a new system from the registry, and once more without a change"
}
part_web() { check web; }
part_mail() { check mail; }
all_well() {
  for _ in $(seq 60); do deploy status >"$folder/log/status" 2>&1 && return; sleep 3; done
  cat "$folder/log/status"
  fail "Not everything works"
}
part_scan() {
  # Things that somebody has left open: a program, and a container with a published port.
  local redis program before
  redis="$(server sed -n 's/^IMAGE_REDIS=//p' .env)"
  server docker rm -f forgotten >/dev/null 2>&1 || true
  server docker run -d --name forgotten -p 35099:6379 "$redis" >/dev/null
  setsid nsenter -t "$(cat "$folder/server.pid")" -m -n python3 -m http.server -d /run 8088 >/dev/null 2>&1 &
  program=$!
  sleep 1
  server scripts/firewall.sh remove >/dev/null
  check scan 35099 8088
  # Without an answer it takes the rules back.
  ! server FIREWALL_WAIT=1 scripts/firewall.sh apply </dev/null >/dev/null 2>&1 || fail "The firewall stayed without an answer"
  ! server scripts/firewall.sh status >/dev/null || fail "The firewall is still there"
  server scripts/firewall.sh apply --keep >/dev/null
  check scan
  # Docker makes its own rules new when it starts.
  kill "$(cat "$folder/docker.pid")"
  while kill -0 "$(cat "$folder/docker.pid")" 2>/dev/null; do sleep 0.5; done
  start_docker
  server docker start forgotten >/dev/null
  all_well
  check scan
  # It breaks down: nobody notices, and nothing has to be started.
  before="$(started)"
  kill -9 "$(cat "$folder/docker.pid")"
  while kill -0 "$(cat "$folder/docker.pid")" 2>/dev/null; do sleep 0.5; done
  start_docker
  all_well
  [[ "$(started)" == "$before" ]] || fail "After a crash of Docker the containers are not the same: $(diff <(echo "$before") <(started))"
  check scan
  kill "$program"
  server docker rm -f forgotten >/dev/null
  ok "firewall: from outside SSH, web and mail are open and nothing else, also after Docker starts again or breaks down"
}
part_secrets() {
  python3 scripts/test-deploy.py secrets "$(cat "$folder/server.pid")"
  server python3 - < scripts/check-containers.py || fail "a container has too many rights, or none of its limits"
}
started() { on_server --wdns=/opt/resellermail bash -c "docker compose ps -q | xargs docker inspect -f '{{.Name}} {{.State.StartedAt}}' | sort"; }
part_settings() {
  local before after change command copies name_of
  before="$(started)"
  # A new password for the provider of email: only who uses it starts again.
  server sed -i 's/^SMTP_PASSWORD=.*/SMTP_PASSWORD=another-one/' .env
  deploy apply > "$folder/log/apply" 2>&1 || { cat "$folder/log/apply"; fail "apply"; }
  after="$(started)"
  [[ "$(diff <(echo "$before") <(echo "$after") | sed -n 's/^> \([^ ]*\).*/\1/p')" == /resellermail-notification-worker-1 ]] ||
    { diff <(echo "$before") <(echo "$after"); fail "apply started again more or less than the one program"; }
  server sed -i 's/^SMTP_PASSWORD=.*/SMTP_PASSWORD=provider-secret/' .env
  deploy apply >"$folder/log/apply" 2>&1 || { cat "$folder/log/apply"; fail "apply"; }
  # Settings with which nothing would start: nothing is touched.
  server cp -p .env .env.right
  before="$(started)"
  for change in 's|^PLATFORM_APP_PASSWORD=.*|PLATFORM_APP_PASSWORD=ab/cdefghijklmnopqrstuvwxyz+0123=|' \
    's|^EMAILS_ENCRYPTION_KEYS=.*|EMAILS_ENCRYPTION_KEYS=same:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=|; s|^AUTH_ENCRYPTION_KEYS=|&same:BAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=,|'; do
    server sed -i "$change" .env
    for command in apply mail install; do
      ! deploy "$command" >"$folder/log/refused" 2>&1 </dev/null || fail "$command does not notice a setting that cannot work"
      grep -q 'Nothing was changed' "$folder/log/refused" || { cat "$folder/log/refused"; fail "$command does not say what is wrong"; }
      [[ "$(started)" == "$before" ]] || fail "$command has started something with a setting that cannot work"
    done
    server cp -p .env.right .env
  done
  # A typing error, and then it is put right.
  server sed -i 's/^PLATFORM_APP_PASSWORD=.*/PLATFORM_APP_PASSWORD=typing-error-of-somebody/' .env
  ! deploy apply >"$folder/log/apply" 2>&1 || fail "apply does not notice a wrong password"
  ! deploy status >"$folder/log/status-wrong" 2>&1 || fail "status is content with a wrong password"
  # Everybody who uses it is named, and why.
  for name_of in api provisioning-worker billing-worker monitoring-worker usage-worker notification-worker import-worker; do
    grep -qE "^  $name_of .*password authentication failed" "$folder/log/status-wrong" ||
      { cat "$folder/log/status-wrong"; fail "status does not say what is wrong with $name_of"; }
  done
  server mv .env.right .env
  deploy apply >"$folder/log/apply" 2>&1 || { cat "$folder/log/apply"; fail "apply does not repair a wrong password"; }
  all_well
  ok "apply: a changed secret reaches the program that uses it, only that one starts again, and a wrong one can be put right"

  # New passwords of the databases for the monitoring and for the reports, and one command.
  copies="$(server scripts/backup-secrets.sh list | wc -l)"
  for change in METRICS_DB_PASSWORD MAIL_METRICS_DB_PASSWORD BACKUP_REPORT_PASSWORD_PLATFORM; do
    server sed -i "s/^$change=.*/$change=$(openssl rand -hex 24)/" .env
  done
  deploy apply >"$folder/log/apply" 2>&1 || { cat "$folder/log/apply"; fail "apply with new passwords"; }
  [[ "$(server scripts/backup-secrets.sh list | wc -l)" == $((copies + 1)) ]] || fail "apply made no copy of the new settings"
  # Figures from after the change.
  sleep 40
  [[ "$(server docker compose exec -T prometheus promtool query instant http://127.0.0.1:9090 'count(pg_up == 1)' 2>&1)" == *'=> 2 @'* ]] ||
    fail "The monitoring cannot sign in at both databases after a new password"
  server docker compose exec -T backup-platform backup.sh report >/dev/null 2>&1 || fail "The backup container cannot report after a new password"
  deploy apply >"$folder/log/apply" 2>&1 || { cat "$folder/log/apply"; fail "apply"; }
  [[ "$(server scripts/backup-secrets.sh list | wc -l)" == $((copies + 1)) ]] || fail "apply made a copy although nothing has changed"
  # The mail server gets a new password too, and new keys.
  server sed -i "s/^STALWART_DB_PASSWORD=.*/STALWART_DB_PASSWORD=$(openssl rand -hex 24)/" .env
  deploy mail >"$folder/log/mail" 2>&1 || { tail -20 "$folder/log/mail"; fail "deploy.sh mail with a new password"; }
  all_well
  [[ "$(server scripts/backup-secrets.sh list | wc -l)" == $((copies + 2)) ]] || fail "deploy.sh mail made no copy of the new keys"
  ok "settings: new passwords reach the databases, and each change is in the storage at once"

  # A storage that refuses: the change counts, and it is said that nothing has it but this machine.
  server cp -p .env .env.right
  server sed -i 's/^BACKUP_S3_KEY_SECRET=.*/BACKUP_S3_KEY_SECRET=wrong-key-of-the-storage/' .env
  deploy apply >"$folder/log/apply" 2>&1 || { cat "$folder/log/apply"; fail "apply counts as failed because of the copy"; }
  grep -q 'ONLY ON THIS MACHINE' "$folder/log/apply" || { cat "$folder/log/apply"; fail "apply does not say that the copy failed"; }
  server mv .env.right .env
  deploy apply >"$folder/log/apply" 2>&1 || { cat "$folder/log/apply"; fail "apply"; }
  ! grep -q 'ONLY ON THIS MACHINE' "$folder/log/apply" || { cat "$folder/log/apply"; fail "apply makes no copy with the right key"; }
  [[ ! -e "$folder/server/opt/scripts/dev-up.sh" ]] || fail "The release has scripts of the development"
  ok "settings: a copy that fails is said clearly"
}
is_version() { # version when
  local now runs
  now="$(server sed -n 's/^VERSION=//p' .env)"
  runs="$(server docker inspect -f '{{index .Config.Labels "org.opencontainers.image.version"}}' "$(server docker compose ps -q api)")"
  [[ "$now $runs" == "$1 $1" ]] || fail "$2: this is version $now, and $runs runs, not $1"
}
part_upgrade() {
  local holder version moment key
  is_version 0.90.0 "before"
  key="$(server sed -n 's/^STALWART_API_KEY=//p' .env)"
  [[ "$(server sed -n 's/^STALWART_SETUP=//p' .env)" == "$(sed -n 's/^mail_setup=//p' "$folder/server/opt/scripts/lib.sh")" ]] || fail "The mail server does not have the settings of this version"
  check note
  ! deploy upgrade 0.90.0 >"$folder/log/upgrade" 2>&1 || fail "An upgrade to the same version"
  # One at a time.
  setsid nsenter -t "$(cat "$folder/server.pid")" -m -n --wdns=/opt/resellermail flock .deploy.lock -c 'exec sleep 90' &
  holder=$!
  sleep 1
  ! server DEPLOY_WAIT=1 scripts/deploy.sh upgrade 0.90.1 >"$folder/log/upgrade" 2>&1 || fail "Two at a time"
  grep -q 'Another run' "$folder/log/upgrade" || { cat "$folder/log/upgrade"; fail "It does not say why it does not start"; }
  kill -- "-$holder"

  # The API of 0.90.2 does not start, the migration of 0.90.3 does not work.
  for version in 0.90.2 0.90.3; do
    ! person scripts/deploy.sh upgrade "$version" >"$folder/log/upgrade-$version" 2>&1 || fail "The upgrade to $version should not work"
    grep -q 'Version 0.90.0 works again' "$folder/log/upgrade-$version" || { tail -20 "$folder/log/upgrade-$version"; fail "It did not go back from $version"; }
    is_version 0.90.0 "after the failure of $version"
    check same
    ok "upgrade to $version, which does not work: 0.90.0 runs again, with all data"
  done

  for moment in '==> A new backup' '==> Starting version'; do
    person --kill "$moment" 5 scripts/deploy.sh upgrade 0.90.1 >"$folder/log/upgrade-cut" 2>&1 || true
    grep -q '^KILLED' "$folder/log/upgrade-cut" || { tail "$folder/log/upgrade-cut"; fail "The upgrade never came to: $moment"; }
  done
  ! deploy status >"$folder/log/status" 2>&1 || fail "status does not tell of the upgrade that was cut off"
  grep -q '^UPGRADE' "$folder/log/status" || { cat "$folder/log/status"; fail "status does not say what was cut off"; }
  person scripts/deploy.sh upgrade 0.90.1 >"$folder/log/upgrade" 2>&1 || { tail -20 "$folder/log/upgrade"; fail "The upgrade does not go on"; }
  is_version 0.90.1 "after the upgrade"
  server grep -qx '# 0.90.1' FEATURES.md || fail "FEATURES.md is that of the version before"
  all_well
  check same
  [[ "$(server sed -n 's/^STALWART_SETUP=//p' .env)" == 91 ]] || fail "The mail server did not get the settings of the new version"
  [[ "$(server sed -n 's/^STALWART_API_KEY=//p' .env)" != "$key" ]] || fail "The mail server was not set up again"
  check mail
  # With the message that this has brought.
  check note
  ok "upgrade to 0.90.1: killed twice, started again, all data there, the mail server set up again"

  # As if 0.90.1 had added a migration: the program before would refuse this database.
  sql "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (9999, 'test', true, '', 1)"
  # As if the version before were 0.11: it knows no lists, and cannot finish a move.
  server cp -p releases/0.90.0/scripts/lib.sh .lib.right
  server sed -i 's/^mail_setup=.*/mail_setup=12/' releases/0.90.0/scripts/lib.sh
  sql "SET session_replication_role = replica;
    INSERT INTO mail.mail_forwarders (id, domain_id, customer_id, local_part, destinations, kind, everyone, status)
      SELECT '00000000-0000-7000-8000-0000000000f3', id, customer_id, 'way-back', '{}', 'list', true, 'active'
      FROM mail.domains WHERE status = 'active' LIMIT 1"
  ! deploy rollback >"$folder/log/rollback-lists" 2>&1 || fail "A way back that cuts off a list"
  grep -q '  1 lists' "$folder/log/rollback-lists" && grep -q 'rollback --anyway' "$folder/log/rollback-lists" ||
    { cat "$folder/log/rollback-lists"; fail "It does not say what would be cut off"; }
  is_version 0.90.1 "after the refused rollback with a list"
  sql "SET session_replication_role = replica;
    DELETE FROM mail.mail_forwarders WHERE id = '00000000-0000-7000-8000-0000000000f3'"
  sql "SET session_replication_role = replica;
    INSERT INTO infrastructure.mail_nodes (id, name, hostname, status)
      VALUES ('00000000-0000-7000-8000-0000000000f1', 'elsewhere', 'elsewhere.test', 'draining');
    INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id, target_node_id, status, close_at, next_run_at)
      SELECT '00000000-0000-7000-8000-0000000000f2', id, customer_id, mail_node_id, '00000000-0000-7000-8000-0000000000f1', 'copying', now() + interval '2 days', now() + interval '2 days'
      FROM mail.domains WHERE status = 'active' LIMIT 1"
  ! deploy rollback >"$folder/log/rollback-moves" 2>&1 || fail "A way back in the middle of a move"
  grep -q 'on their way to another mail server' "$folder/log/rollback-moves" || { cat "$folder/log/rollback-moves"; fail "It does not say why there is no way back"; }
  is_version 0.90.1 "after the refused rollback"
  sql "SET session_replication_role = replica;
    DELETE FROM infrastructure.mail_moves WHERE id = '00000000-0000-7000-8000-0000000000f2';
    DELETE FROM infrastructure.mail_nodes WHERE id = '00000000-0000-7000-8000-0000000000f1'"
  server mv .lib.right releases/0.90.0/scripts/lib.sh
  person --kill '==> Back from' 5 scripts/deploy.sh rollback >"$folder/log/rollback-cut" 2>&1 || true
  person scripts/deploy.sh rollback >"$folder/log/rollback" 2>&1 || { tail -20 "$folder/log/rollback"; fail "rollback"; }
  is_version 0.90.0 "after the rollback"
  ! server grep -qx '# 0.90.1' FEATURES.md || fail "FEATURES.md is still that of the newer version"
  all_well
  check same
  ! deploy rollback >"$folder/log/rollback-2" 2>&1 || fail "A second step back"
  sql "DELETE FROM _sqlx_migrations WHERE version = 9999"
  ok "rollback to 0.90.0: also cut off, on a database with a newer migration, all data there"
}
part_doctor() {
  local known=(
    # The certificates of the simulation last an hour, and there is no watchdog.
    ' ends in 0 days' 'ALERT_WATCHDOG_URL'
    # Those of the machine on which this runs.
    'The disk of' 'MB memory are free')
  [[ -z "${TEST_DOCTOR_KNOWS:-}" ]] || known+=("$TEST_DOCTOR_KNOWS")
  deploy mail > "$folder/log/mail" 2>&1 || { tail -20 "$folder/log/mail"; fail "deploy.sh mail"; }
  deploy records > "$folder/log/records" 2>&1 || { cat "$folder/log/records"; fail "records"; }
  check enter "$folder/log/records"
  # The first test restore is due only on Sunday.
  server docker compose exec -T backup-platform backup.sh test_restore >/dev/null 2>&1 || fail "test restore of the platform"
  server docker compose exec -T backup-node01 backup.sh test_restore >/dev/null 2>&1 || fail "test restore of node01"
  server env DOCTOR_FOREIGN=partner.example.org scripts/doctor.sh > "$folder/log/doctor" 2>&1 || true
  check doctor "$folder/log/doctor" "${known[@]}"
  world env DOCTOR_DNS=198.51.100.53:53 bash "$PWD/scripts/doctor.sh" --outside mail1.example.com post.example.com > "$folder/log/doctor-outside" 2>&1 || true
  check doctor "$folder/log/doctor-outside" "${known[@]}"
  ok "doctor: from the server and from outside, nothing is wrong that the simulation could have right"
}
part_offline() {
  # Without the registry, from files.
  local files="$folder/server/etc/files"
  mkdir -p "$files"
  on_server --wdns="$folder/world/source" "${clean[@]}" HOME=/root bash -ec "
    cp '$folder'/world/releases/0.90.1/* /etc/resellermail/files/
    tar -xzOf /etc/resellermail/files/resellermail-0.90.1.tar.gz resellermail-0.90.1/images.lock > images.lock
    scripts/release.sh save 0.90.1 /etc/resellermail/files" >"$folder/log/save" 2>&1 || { tail "$folder/log/save"; fail "save"; }
  server docker logout registry.example.org >/dev/null 2>&1
  is_version 0.90.0 "before"
  server rm -r releases/0.90.1
  # One byte is wrong.
  cp "$files/SHA256SUMS" "$folder/world/sums"
  sed -i '/images-/s/^./x/' "$files/SHA256SUMS"
  ! person scripts/deploy.sh upgrade 0.90.1 --from /etc/resellermail/files >"$folder/log/offline" 2>&1 || fail "A damaged file was taken"
  grep -q 'checksums' "$folder/log/offline" || { tail "$folder/log/offline"; fail "It does not say what is wrong"; }
  mv "$folder/world/sums" "$files/SHA256SUMS"
  person scripts/deploy.sh upgrade 0.90.1 --from /etc/resellermail/files >"$folder/log/offline" 2>&1 || { tail -20 "$folder/log/offline"; fail "upgrade from files"; }
  is_version 0.90.1 "from files"
  rm -r "${files:?}"
  all_well
  ok "upgrade from files, without the registry; files that do not fit their checksums are refused"
}
part_renew() { check renew; }
part_restore() {
  check note
  server docker compose exec -T backup-platform backup.sh full
  # Has to be there afterwards as well: it is in the log only.
  sleep 90
  # The database of the platform is lost.
  server docker compose rm -sf postgres backup-platform >/dev/null 2>&1
  server docker volume rm resellermail_postgres >/dev/null
  server scripts/restore.sh platform --newest --yes >"$folder/log/restore" 2>&1 || { tail -20 "$folder/log/restore"; fail "restore.sh"; }
  server scripts/after-restore.sh --yes >"$folder/log/after-restore" 2>&1 || { tail -30 "$folder/log/after-restore"; fail "after-restore.sh"; }
  all_well
  check same
  # And the mail server.
  server docker compose exec -T backup-node01 backup.sh full
  sleep 90
  server scripts/restore.sh node01 --newest --yes >"$folder/log/restore" 2>&1 || { tail -20 "$folder/log/restore"; fail "restore.sh"; }
  server scripts/after-restore.sh --yes >"$folder/log/after-restore" 2>&1 || { tail -30 "$folder/log/after-restore"; fail "after-restore.sh"; }
  ! grep -qi 'error' "$folder/log/after-restore" || { cat "$folder/log/after-restore"; fail "after-restore.sh speaks of an error"; }
  all_well
  check same
  check mail
  # Mail that somebody deleted, out of the backup of the mail server.
  local log; log="$(server docker compose exec -T mail-postgres psql -XAtq -U postgres -c 'SELECT pg_walfile_name(pg_switch_wal())')"
  for _ in $(seq 60); do
    [[ "$(server docker compose exec -T mail-postgres psql -XAtq -U postgres -c "SELECT last_archived_wal >= '$log' FROM pg_stat_archiver")" != t ]] || break
    sleep 1
  done
  check lose
  server scripts/restore-mailbox.sh anna@shop.example.org --newest --reason "Deleted by mistake" --by admin@partner.example.org --yes \
    >"$folder/log/restore-mailbox" 2>&1 || { tail -20 "$folder/log/restore-mailbox"; fail "restore-mailbox.sh"; }
  check found
  ok "restore: both databases are back, new keys reach all programs, mail works"
}
# The server has burnt. The way of docs/15 on an empty one, with the archive, the key from the
# safe and the storage.
part_machine() {
  local opt="$folder/server/opt" what version secrets=()
  version="$(server sed -n 's/^VERSION=//p' .env)"
  check note
  # Nobody will ever say that it is over.
  sql "INSERT INTO monitoring.service_alerts (id, fingerprint, name, severity, summary, action, labels, started_at)
    VALUES (gen_random_uuid(), 'before', 'OldAlarm', 'urgent', 'Something was wrong.', 'Look.', '{}', now())"
  server docker compose exec -T backup-platform backup.sh full >/dev/null 2>&1
  server docker compose exec -T backup-node01 backup.sh full >/dev/null 2>&1
  server scripts/backup-secrets.sh now >/dev/null 2>&1
  sleep 90
  for what in ENDPOINT REGION BUCKET KEY_ID KEY_SECRET CA_FILE; do
    secrets+=("BACKUP_S3_$what=$(sed -n "s/^BACKUP_S3_$what=//p" "$opt/.env")")
  done
  # shellcheck disable=SC2016
  server bash -c 'docker ps -aq | xargs docker rm -fv; docker volume ls -q | xargs docker volume rm; docker network prune -f; nft delete table inet resellermail' >"$folder/log/burnt" 2>&1 || true
  [[ -z "$(server docker volume ls -q)" ]] || fail "The old server is still there"
  find "${opt:?}" -mindepth 1 -delete
  tar -xzf "$folder/world/releases/$version/resellermail-$version.tar.gz" -C "$opt" --strip-components=1
  cp "$folder/world/backup.key" "$folder/server/etc/backup.key"
  server docker login registry.example.org -u test --password-stdin <<<read-only-token >/dev/null 2>&1
  # shellcheck disable=SC2016
  server env "${secrets[@]}" bash -ec '
    export IMAGE_BACKUP_FILES="$(sed -n "s/^IMAGE_BACKUP_FILES \([^ ]*\) .*/\1/p" images.lock)"
    scripts/backup-secrets.sh open /etc/resellermail/backup.key opened
    scripts/backup-secrets.sh place opened
    rm -r opened' >"$folder/log/machine" 2>&1 || { tail "$folder/log/machine"; fail "backup-secrets.sh"; }
  grep -q 'scripts/deploy.sh install' "$folder/log/machine" || { tail "$folder/log/machine"; fail "place does not say what comes next"; }
  rm "$folder/server/etc/backup.key"
  ! person scripts/deploy.sh install >"$folder/log/machine" 2>&1 || fail "install made empty databases where there are backups"
  grep -q 'scripts/restore.sh platform --newest' "$folder/log/machine" || { tail "$folder/log/machine"; fail "install does not say how to go on"; }
  [[ "$(grep -A4 'Now bring back the data' "$folder/log/machine" | tail -4 | awk '{ print $1 ($2 ? " " $2 : "") }' | paste -sd,)" == \
    'scripts/restore.sh platform,scripts/restore.sh node01,scripts/after-restore.sh,scripts/deploy.sh install' ]] ||
    { cat "$folder/log/machine"; fail "install does not name all steps in their order"; }
  for what in platform node01; do
    server scripts/restore.sh "$what" --newest --yes >"$folder/log/restore" 2>&1 || { tail -20 "$folder/log/restore"; fail "restore.sh $what"; }
  done
  # Before that, a restored mail server must not open.
  ! deploy status >"$folder/log/status" 2>&1 || fail "status is content with a restored platform"
  grep -q '^RESTORED .*scripts/after-restore.sh' "$folder/log/status" || { cat "$folder/log/status"; fail "status does not say what to do after a restore"; }
  for what in apply mail; do
    ! deploy "$what" >"$folder/log/refused" 2>&1 || fail "$what opens a restored system"
    grep -q 'First run scripts/after-restore.sh' "$folder/log/refused" || { cat "$folder/log/refused"; fail "$what does not say what to do after a restore"; }
  done
  server scripts/after-restore.sh --yes >"$folder/log/after-restore" 2>&1 || { tail -30 "$folder/log/after-restore"; fail "after-restore.sh"; }
  ! grep -E -- '--apply|1 differences|dev-up' "$folder/log/after-restore" || fail "after-restore.sh says what nobody can do"
  person scripts/deploy.sh install >"$folder/log/machine" 2>&1 || { tail -20 "$folder/log/machine"; fail "install after the restore"; }
  all_well
  [[ "$(sql "SELECT bool_and(resolved_at IS NOT NULL AND end_unknown) FROM monitoring.service_alerts WHERE fingerprint = 'before'")" == t ]] ||
    fail "An alarm from before the restore is still open"
  # Whoever changes a key is told that nothing is left to do, and why.
  server docker compose exec -T api resellermail-api renew-encryption >"$folder/log/renew-encryption" 2>&1 || { cat "$folder/log/renew-encryption"; fail "renew-encryption"; }
  grep -q 'Nothing was left to do. That is right' "$folder/log/renew-encryption" || { cat "$folder/log/renew-encryption"; fail "renew-encryption does not explain a 0"; }
  check same
  check mail
  ok "machine: an empty server has everything again, from the archive, the storage and the key"
}

(($#)) || set -- down lab install web mail secrets scan settings doctor upgrade offline renew restore machine down
if [[ "$1" == server ]]; then shift; server "$@"; exit; fi
for part in "$@"; do
  case "$part" in
    lab | down) "$part" ;;
    *) declare -F "part_$part" >/dev/null || fail "There is no part $part"; "part_$part" ;;
  esac
done
