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
# Two tests kill the real program. MOVE_STORM=2 is another bad day.
SQLX_OFFLINE=true cargo build --locked -p resellermail-move-worker
MOVE_WORKER="${CARGO_TARGET_DIR:-$PWD/target}/debug/resellermail-move-worker"
export MOVE_WORKER
scripts/test-integration.sh --test-threads 1 moves_live moves_storm --nocapture
