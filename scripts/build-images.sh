#!/usr/bin/env bash
# Builds the images. The first Stalwart build compiles the whole mail server.
# Usage: scripts/build-images.sh [stalwart|platform|portal ...]   (default: all)
# `portal` builds all three portals.
set -euo pipefail
cd "$(dirname "$0")/.."

args=(--progress "${BUILD_PROGRESS:-auto}")
# Behind an HTTPS proxy, pass it on together with its CA.
if [[ -n "${HTTPS_PROXY:-}" ]]; then
  args+=(--network host --build-arg HTTPS_PROXY --build-arg NO_PROXY)
fi
if [[ -n "${BUILD_CA_FILE:-${SSL_CERT_FILE:-}}" ]]; then
  args+=(--secret "id=ca,src=${BUILD_CA_FILE:-$SSL_CERT_FILE}")
fi

(($#)) || set -- stalwart platform portal
for image in "$@"; do
  case "$image" in
    stalwart)
      # Lighter link settings than production; same source and features.
      docker build "${args[@]}" \
        --build-arg CARGO_PROFILE_RELEASE_LTO="${STALWART_LTO:-off}" \
        --build-arg CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${STALWART_CODEGEN_UNITS:-16}" \
        -t resellermail/stalwart:1.3.2-agpl infrastructure/stalwart ;;
    platform)
      docker build "${args[@]}" -f infrastructure/docker/rust.Dockerfile \
        -t resellermail/platform:dev . ;;
    portal)
      for app in admin-portal reseller-portal customer-portal; do
        docker build "${args[@]}" -f infrastructure/docker/portal.Dockerfile \
          --build-arg APP="$app" -t "resellermail/$app:dev" .
      done ;;
    *) echo "unknown image: $image" >&2; exit 2 ;;
  esac
done
