#!/usr/bin/env bash
# Builds the images. The first Stalwart build compiles the whole mail server.
# Usage: scripts/build-images.sh [stalwart|platform|portal|webmail|monitoring|backup|unbound ...]   (default: all)
# `portal` builds all three portals, `backup` both images for backups.
set -euo pipefail
cd "$(dirname "$0")/.."

# IMAGE_TAG: for a second environment on the same machine.
tag="${IMAGE_TAG:-dev}"
args=(--progress "${BUILD_PROGRESS:-auto}")
# scripts/deploy.sh takes no image of another version.
ours=(--label "org.opencontainers.image.version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)")
# Behind an HTTPS proxy, pass it on together with its CA.
if [[ -n "${HTTPS_PROXY:-}" ]]; then
  args+=(--network host --build-arg HTTPS_PROXY --build-arg NO_PROXY)
fi
if [[ -n "${BUILD_CA_FILE:-${SSL_CERT_FILE:-}}" ]]; then
  args+=(--secret "id=ca,src=${BUILD_CA_FILE:-$SSL_CERT_FILE}")
fi

(($#)) || set -- stalwart platform portal webmail monitoring backup unbound
for image in "$@"; do
  case "$image" in
    stalwart)
      # Lighter link settings than production; same source and features.
      docker build "${args[@]}" \
        --build-arg CARGO_PROFILE_RELEASE_LTO="${STALWART_LTO:-off}" \
        --build-arg CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${STALWART_CODEGEN_UNITS:-16}" \
        -t resellermail/stalwart:1.3.2-agpl infrastructure/stalwart ;;
    platform)
      docker build "${args[@]}" "${ours[@]}" -f infrastructure/docker/rust.Dockerfile \
        --build-arg "CHECKOUT=$(pwd -P | sha256sum | cut -c1-12)" \
        -t "resellermail/platform:$tag" . ;;
    portal)
      for app in admin-portal reseller-portal customer-portal; do
        docker build "${args[@]}" "${ours[@]}" -f infrastructure/docker/portal.Dockerfile \
          --build-arg APP="$app" -t "resellermail/$app:$tag" .
      done ;;
    webmail)
      docker build "${args[@]}" -t resellermail/webmail:1.25.1 infrastructure/webmail ;;
    monitoring)
      docker build "${args[@]}" -t resellermail/monitoring:3.17.0-2 infrastructure/monitoring ;;
    backup)
      # The last number is that of our scripts in it.
      docker build "${args[@]}" -t resellermail/postgres:18-pgbackrest-2.60.2-4 infrastructure/backup
      docker build "${args[@]}" "${ours[@]}" -f infrastructure/backup/files.Dockerfile \
        --build-arg "BASE_IMAGE=resellermail/platform:$tag" \
        -t "resellermail/backup-files:$tag" infrastructure/backup ;;
    unbound)
      # For production only.
      docker build "${args[@]}" -t resellermail/unbound:1.22-1 infrastructure/unbound ;;
    *) echo "unknown image: $image" >&2; exit 2 ;;
  esac
done
