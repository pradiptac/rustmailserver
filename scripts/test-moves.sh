#!/usr/bin/env bash
# Moves domains between two running mail servers, with the API, the provisioning
# workers and the move worker. All containers are its own and are removed.
set -euo pipefail
cd "$(dirname "$0")/.."
export MOVE_PREFIX="${MOVE_PREFIX:-test-moves-}" MOVE_SUBNET="${MOVE_SUBNET:-10.215.0}" MOVE_PORTS="${MOVE_PORTS:-270}"
trap 'scripts/test-move-engine.sh down' EXIT
scripts/test-move-engine.sh up
set -a
# shellcheck disable=SC1090
. "target/$MOVE_PREFIX.env"
set +a
scripts/test-integration.sh moves_live --nocapture
