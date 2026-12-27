#!/usr/bin/env bash
# What the version before does with lists, second domains and shared mailboxes after
# `scripts/deploy.sh rollback`, and that an upgrade repairs it: with the real provisioning worker
# and the real settings of the mail server of that version. All containers are its own.
#   scripts/test-way-back.sh [GIT-REVISION]   without one, 0.11.0
set -euo pipefail
cd "$(dirname "$0")/.."
revision="${1:-ea8b9d3}"
export MOVE_PREFIX="${MOVE_PREFIX:-test-back-}" MOVE_SUBNET="${MOVE_SUBNET:-10.217.0}" MOVE_PORTS="${MOVE_PORTS:-272}"
VERSION_BEFORE="$(mktemp -d)"
trap 'scripts/test-move-engine.sh down; rm -rf "${VERSION_BEFORE:?}"' EXIT
git archive "$revision" | tar -x -C "$VERSION_BEFORE"
# Never the target folder of this version: cargo would mix the programs of both.
(cd "$VERSION_BEFORE" && SQLX_OFFLINE=true CARGO_TARGET_DIR="${BEFORE_TARGET_DIR:-$VERSION_BEFORE/target}" \
  cargo build --locked -p resellermail-provisioning-worker)
export VERSION_BEFORE MOVE_NETWORK="$MOVE_SUBNET.0/24"
export VERSION_BEFORE_WORKER="${BEFORE_TARGET_DIR:-$VERSION_BEFORE/target}/debug/resellermail-provisioning-worker"
scripts/test-move-engine.sh up
set -a
# shellcheck disable=SC1090
. "target/$MOVE_PREFIX.env"
set +a
scripts/test-integration.sh --test-threads 1 way_back --nocapture
