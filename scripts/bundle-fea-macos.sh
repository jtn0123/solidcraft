#!/usr/bin/env bash
# Build a side-by-side SolidCraft-FEA bundle for macOS: the `solidcraft` app and the out-of-process
# `fea-worker` solver in one folder, so the app finds the worker next to its own executable with no
# environment variables. Optionally ad-hoc codesigns both binaries.
#
# Usage: scripts/bundle-fea-macos.sh [--worker-dir DIR] [--out DIR] [--sign] [--debug]
#   --worker-dir DIR  fea-worker checkout (default: ../fea-worker next to this repository)
#   --out DIR         output folder (default: dist/SolidCraft-FEA)
#   --sign            ad-hoc codesign both binaries (`codesign --sign -`)
#   --debug           build debug binaries instead of release
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORKER_DIR="$ROOT/../fea-worker"
OUT_DIR="$ROOT/dist/SolidCraft-FEA"
SIGN=0
PROFILE="release"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --worker-dir) WORKER_DIR="${2:?--worker-dir needs a folder}"; shift 2 ;;
    --out) OUT_DIR="${2:?--out needs a folder}"; shift 2 ;;
    --sign) SIGN=1; shift ;;
    --debug) PROFILE="debug"; shift ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "bundle-fea-macos.sh builds a macOS bundle; run it on macOS" >&2
  exit 1
fi
if [[ ! -f "$WORKER_DIR/Cargo.toml" ]]; then
  echo "fea-worker checkout not found at $WORKER_DIR (pass --worker-dir)" >&2
  exit 1
fi
WORKER_DIR="$(cd "$WORKER_DIR" && pwd)"

PROFILE_FLAG=()
if [[ "$PROFILE" == "release" ]]; then
  PROFILE_FLAG=(--release)
fi

echo "==> Building fea-worker ($PROFILE) in $WORKER_DIR"
cargo build --manifest-path "$WORKER_DIR/Cargo.toml" "${PROFILE_FLAG[@]}" --bin fea-worker

echo "==> Building solidcraft ($PROFILE) in $ROOT"
cargo build --manifest-path "$ROOT/Cargo.toml" "${PROFILE_FLAG[@]}" -p solidcraft --bin solidcraft

WORKER_TARGET="$(cargo metadata --manifest-path "$WORKER_DIR/Cargo.toml" --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
APP_TARGET="$(cargo metadata --manifest-path "$ROOT/Cargo.toml" --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
WORKER_BIN="${WORKER_TARGET:-$WORKER_DIR/target}/$PROFILE/fea-worker"
APP_BIN="${APP_TARGET:-$ROOT/target}/$PROFILE/solidcraft"

for bin in "$WORKER_BIN" "$APP_BIN"; do
  if [[ ! -x "$bin" ]]; then
    echo "expected binary missing: $bin" >&2
    exit 1
  fi
done

echo "==> Staging into $OUT_DIR"
mkdir -p "$OUT_DIR"
cp -f "$APP_BIN" "$OUT_DIR/solidcraft"
cp -f "$WORKER_BIN" "$OUT_DIR/fea-worker"
chmod 755 "$OUT_DIR/solidcraft" "$OUT_DIR/fea-worker"

if [[ "$SIGN" -eq 1 ]]; then
  echo "==> Ad-hoc codesigning"
  codesign --force --sign - "$OUT_DIR/fea-worker"
  codesign --force --sign - "$OUT_DIR/solidcraft"
fi

echo "==> Checking the worker handshake"
if ! "$OUT_DIR/fea-worker" version --json >/dev/null 2>&1; then
  echo "warning: '$OUT_DIR/fea-worker version --json' failed; the app will report the worker as not found" >&2
fi

APP_SUPPORT="\$HOME/Library/Application Support/SolidCraft-FEA"
cat <<EOF

SolidCraft-FEA bundle ready in $OUT_DIR:
  solidcraft   (app)
  fea-worker   (solver, found next to the app)

Launch with isolated settings and cache:
  SOLIDCRAFT_SETTINGS_DIR="$APP_SUPPORT" SOLIDCRAFT_RECOVERY_DIR="$APP_SUPPORT/recovery" \\
  SOLIDCRAFT_CONTROL_DIR="$APP_SUPPORT/control" FX_FEA_CACHE_DIR="$APP_SUPPORT/cache" \\
  "$OUT_DIR/solidcraft" --new-instance
EOF
