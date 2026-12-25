#!/usr/bin/env bash
# What scripts/deploy.sh and scripts/add-node.sh leave behind when the disk is full: never half
# a file, never settings without their secrets. Runs the real scripts in a small file system
# in memory, with more and more room, and with a "docker" that does nothing. Needs root, or a
# system that lets everybody make namespaces.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "${INSIDE:-}" != yes ]]; then
  rights=()
  ((EUID == 0)) || rights=(--user --map-root-user)
  exec env INSIDE=yes unshare "${rights[@]}" --mount --net "$0" "$@"
fi
W="$(mktemp -d)"
trap 'cd /; umount -l "$W/disk" 2>/dev/null; rm -rf "$W"' EXIT
mkdir "$W/disk" "$W/bin"
fail() { echo "FAIL  $*" >&2; exit 1; }
printf '#!/bin/sh\nexit 0\n' > "$W/bin/docker"
chmod 755 "$W/bin/docker"
export PATH="$W/bin:$PATH" DEPLOY_WAIT=1 TMPDIR="$W"

# Two versions that differ in every file, and settings with 60 secrets.
for version in old new; do
  mkdir -p "$W/$version"
  cp -a scripts infrastructure "$W/$version/"
  rm -rf "$W/$version/scripts/__pycache__" "$W/$version/scripts/portal-tests" "$W/$version/infrastructure/stalwart"
  mkdir "$W/$version/docs"
  echo "$version" > "$W/$version/docs/version.md"
  find "$W/$version" -type f \( -name '*.sh' -o -name '*.yml' \) -exec sh -c 'for f; do echo "# '"$version"'" >> "$f"; done' _ {} +
  echo "IMAGE_PLATFORM=$version" > "$W/$version/images.env"
done
for i in $(seq 60); do echo "SECRET_$i=$(openssl rand -hex 24)"; done > "$W/env"
cat >> "$W/env" <<'ENV'
COMPOSE_FILE=infrastructure/compose/base.yml:infrastructure/compose/prod.yml
VERSION=1.0.0
IMAGE_PLATFORM=old
ENV

begin() {
  umount -l "$W/disk" 2>/dev/null || true
  mount -t tmpfs -o size=20m tmpfs "$W/disk"
  mkdir "$W/disk/releases"
  cp -a "$W/new/." "$W/disk/"
  cp -a "$W/old" "$W/disk/releases/1.0.0"
  cp -a "$W/new" "$W/disk/releases/1.1.0"
  cp "$W/env" "$W/disk/.env"
  printf 'FROM=1.0.0\nTO=1.1.0\n' > "$W/disk/.upgrade"
  touch "$W/disk/.deploy.lock"
}
fill() { # KB that stay free
  head -c 200M /dev/zero > "$W/disk/filler" 2>/dev/null || true
  truncate -s "-$1K" "$W/disk/filler"
}
whole() { # what was done
  local file name gone
  gone="$(comm -23 <(cut -d= -f1 "$W/env" | sort) <(cut -d= -f1 "$W/disk/.env" | sort))"
  [[ -z "$gone" ]] || fail "$1: .env has lost $(wc -l <<<"$gone") of $(wc -l < "$W/env") settings"
  [[ "$(grep ^SECRET_ "$W/disk/.env")" == "$(grep ^SECRET_ "$W/env")" ]] || fail "$1: .env has other secrets"
  while IFS= read -r file; do
    name="${file#"$W/old/"}"
    [[ -e "$W/disk/$name" ]] || fail "$1: $name is gone"
    cmp -s "$file" "$W/disk/$name" || cmp -s "$W/new/$name" "$W/disk/$name" || fail "$1: $name is neither the old nor the new one"
  done < <(find "$W/old" -type f ! -name images.env)
}

for command in finish-upgrade rollback; do
  said=''
  for room in 0 4 8 16 32 64 256 1024; do
    begin
    fill "$room"
    (cd "$W/disk" && scripts/deploy.sh "$command") > "$W/said" 2>&1 && fail "$command with $room KB: ends well" || true
    whole "$command with $room KB free"
    [[ -s "$W/disk/.upgrade" ]] || fail "$command with $room KB: forgets that an upgrade was cut off"
    ! grep "works again" "$W/said" >/dev/null || fail "$command with $room KB: says that all is well"
    ((room > 0)) || said="$(grep -i 'disk' "$W/said" | head -1)" || { cat "$W/said"; fail "$command: does not say that the disk is full"; }
  done
  echo "ok    $command on a full disk: all settings and files are whole. It says: $said"
done

begin
printf 'node01 http://10.0.0.1:8080 mail.example.com 192.0.2.1\n' > "$W/disk/.mail-nodes"
fill 0
# The function that keeps the new keys of a mail server.
(cd "$W/disk" && bash -c '. scripts/lib.sh; if echo "SECRET_1=new" | store .env; then echo stored; fi') > "$W/said" 2>&1 || true
! grep -x stored "$W/said" >/dev/null || fail "store says that it kept a key, on a full disk"
whole "a new key on a full disk"
rm "$W/disk/filler"
(cd "$W/disk" && bash -c '. scripts/lib.sh; printf "SECRET_1=new\nMORE=1\n" | store .env')
[[ "$(sed -n 's/^SECRET_1=//p' "$W/disk/.env") $(sed -n 's/^MORE=//p' "$W/disk/.env") $(grep -c '' "$W/disk/.env")" == "new 1 64" ]] || fail "store does not store"
echo "ok    new keys on a full disk: the old ones stay"
[[ "$(stat -c %a "$W/disk/.env")" == 600 ]] || fail "store opens .env for others"

# Leftovers have secrets in them too.
begin
mkdir "$W/disk/.secrets"
fill 0
(cd "$W/disk" && scripts/render-secrets.py) > "$W/said" 2>&1 && fail "secrets are written without room" || true
[[ -z "$(find "$W/disk/.secrets" -name '.*.new')" ]] || fail "half a secret is left behind"
grep "disk full" "$W/said" >/dev/null || { cat "$W/said"; fail "render-secrets.py does not say why"; }
echo "ok    secrets on a full disk: nothing half is left"
