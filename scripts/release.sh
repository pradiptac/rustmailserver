#!/usr/bin/env bash
# Makes a release: what a server needs, and nothing else. .github/workflows/release.yml runs
# it for every tag. By hand, for a server that cannot reach the registry:
#   scripts/release.sh push VERSION REGISTRY    pushes our images and those of others under
#                                               one prefix, such as ghcr.io/owner/resellermail,
#                                               and writes images.lock with their digests
#   scripts/release.sh archive VERSION FOLDER   resellermail-VERSION.tar.gz and SHA256SUMS
#   scripts/release.sh contents                 of a list of files, those that a release has
#   scripts/release.sh publish VERSION REGISTRY FOLDER
#                                               pushes the archive as a small image beside the
#                                               others, so a server needs one token only
#   scripts/release.sh save VERSION FOLDER      images-VERSION.tar.gz with all images, for
#                                               deploy.sh --from. Without images.lock: of the
#                                               images of this machine
# Our images have to be there: IMAGE_TAG=VERSION scripts/build-images.sh. Another image can be
# named with the variable that prod.yml has for it, such as IMAGE_REDIS.
set -euo pipefail
cd "$(dirname "$0")/.."
fail() { echo "$*" >&2; exit 1; }
command="${1:-}" version="${2:-}"
# Nothing for tests, and nothing that only the development uses: on a real server it does harm.
contents() {
  grep -vE '^scripts/(test-|portal-tests/|live_tests|demo-data|move_engine|dev-up|build-images|release|split-mail-databases|api-|check-|licences|load-data)|^infrastructure/(dns|docker)/|^infrastructure/backup/dev-storage|^infrastructure/monitoring/tests/|^infrastructure/compose/(dev|two-nodes)'
}
if [[ "$command" == contents ]]; then contents; exit; fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { sed -n '2,18p' "$0" >&2; exit 2; }
postgres='resellermail/postgres:18-pgbackrest-2.60.2-4'
grep -qF "$postgres" scripts/build-images.sh || fail "release.sh names another image of PostgreSQL than build-images.sh"

# The images that Compose uses: variable and name, from the files themselves.
images() {
  local name image
  grep -hoE '\$\{(IMAGE_[A-Z_]+|BACKUP_POSTGRES_IMAGE):-.*\}' infrastructure/compose/{base,prod}.yml | sort -u |
    sed -E "s/^\\$\\{([A-Z_]+):-(.*)\\}$/\\1 \\2/; s/\\$\\{IMAGE_TAG:-dev\\}/$version/; s#^BACKUP_POSTGRES_IMAGE .*#BACKUP_POSTGRES_IMAGE $postgres#" |
    while read -r name image; do echo "$name ${!name:-$image}"; done
}
# IMAGE_ADMIN_PORTAL: admin-portal
short() { sed 's/^BACKUP_POSTGRES_IMAGE$/IMAGE_POSTGRES/; s/^IMAGE_//; s/_/-/g' <<<"$1" | tr '[:upper:]' '[:lower:]'; }
lock() { # digests: name -> reference
  echo "# Variable, image by its digest, and its name in images-$version.tar.gz"
}
sums() { (cd "$1" && sha256sum -- *.tar.gz > SHA256SUMS.new && mv SHA256SUMS.new SHA256SUMS); }

case "$command" in
  push)
    registry="${3:?}"
    lock > images.lock.new
    while read -r name image; do
      target="$registry-$(short "$name")"
      docker image inspect "$image" >/dev/null 2>&1 || docker pull -q --platform linux/amd64 "$image" >/dev/null
      docker tag "$image" "$target:$version"
      docker push -q --platform linux/amd64 "$target:$version" >/dev/null
      digest="$(docker buildx imagetools inspect --format '{{.Manifest.Digest}}' "$target:$version")"
      [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "No digest for $target"
      echo "$name $target@$digest resellermail/$(short "$name"):$version" >> images.lock.new
    done < <(images)
    mv images.lock.new images.lock
    ;;
  archive)
    folder="${3:?}"
    mkdir -p "$folder"
    if [[ ! -s images.lock ]]; then
      echo "No images.lock: this release works with --from only." >&2
    fi
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT
    root="$work/resellermail-$version"
    mkdir "$root"
    # Nothing that git does not know.
    git ls-files -- scripts infrastructure docs CHANGELOG.md API.md FEATURES.md | contents | tar -T - -c | tar -x -C "$root"
    echo "$version" > "$root/VERSION"
    if [[ -s images.lock ]]; then cp images.lock "$root/"; else
      { lock; images | while read -r name _; do echo "$name none resellermail/$(short "$name"):$version"; done; } > "$root/images.lock"
    fi
    time="$(git log -1 --format=%cI)"
    tar --sort=name --owner=0 --group=0 --numeric-owner --mode=u+rw,go+r,go-w --mtime="$time" -C "$work" \
      -c "resellermail-$version" | gzip -n > "$folder/resellermail-$version.tar.gz"
    sums "$folder"
    ;;
  publish)
    registry="${3:?}" folder="${4:?}"
    printf 'FROM scratch\nCOPY resellermail-%s.tar.gz SHA256SUMS /\n' "$version" |
      docker build -q -f - --label "org.opencontainers.image.version=$version" -t "$registry-release:$version" "$folder" >/dev/null
    docker push -q "$registry-release:$version"
    ;;
  save)
    folder="${3:?}"
    mkdir -p "$folder"
    all=()
    while read -r name image; do
      there="resellermail/$(short "$name"):$version"
      if [[ -s images.lock ]]; then
        image="$(sed -n "s/^$name \\([^ ]*\\) .*/\\1/p" images.lock)"
        docker image inspect "$image" >/dev/null 2>&1 || docker pull -q "$image" >/dev/null
      fi
      docker tag "$image" "$there"
      all+=("$there")
    done < <(images)
    docker save --platform linux/amd64 "${all[@]}" | gzip -1 > "$folder/images-$version.tar.gz"
    sums "$folder"
    ;;
  *) sed -n '2,18p' "$0" >&2; exit 2 ;;
esac
