#!/usr/bin/env bash
# Launch the SolidCraft-FEA development desktop app with isolated macOS Application Support,
# single-instance socket, recovery, control, and FEA cache paths so it never collides with
# stock SolidCraft.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_SUPPORT="${HOME}/Library/Application Support/SolidCraft-FEA"

export FX_FEA_MACOS=1
export SOLIDCRAFT_SETTINGS_DIR="${SOLIDCRAFT_SETTINGS_DIR:-$APP_SUPPORT}"
export SOLIDCRAFT_RECOVERY_DIR="${SOLIDCRAFT_RECOVERY_DIR:-$APP_SUPPORT/recovery}"
export SOLIDCRAFT_CONTROL_DIR="${SOLIDCRAFT_CONTROL_DIR:-$APP_SUPPORT/control}"
export FX_FEA_CACHE_DIR="${FX_FEA_CACHE_DIR:-$APP_SUPPORT/cache}"

if [[ -z "${FX_FEA_WORKER_BIN:-}" && -x "$ROOT/../fea-worker/target/release/fea-worker" ]]; then
  export FX_FEA_WORKER_BIN="$ROOT/../fea-worker/target/release/fea-worker"
fi

mkdir -p "$SOLIDCRAFT_SETTINGS_DIR" "$SOLIDCRAFT_RECOVERY_DIR" "$SOLIDCRAFT_CONTROL_DIR" "$FX_FEA_CACHE_DIR"

exec cargo run --manifest-path "$ROOT/Cargo.toml" -p solidcraft -- --new-instance "$@"
