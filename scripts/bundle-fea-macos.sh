#!/usr/bin/env bash
# Build a side-by-side SolidCraft-FEA bundle for macOS: the `solidcraft` app and the out-of-process
# `fea-worker` solver in one folder, so the app finds the worker next to its own executable with no
# environment variables. Verifies the worker (protocol handshake + `fea-worker self-test` oracles)
# and makes sure both binaries carry a valid code signature (ad-hoc when unsigned). Also builds a
# double-clickable `SolidCraft-FEA.app` holding both binaries and a launcher that keeps its
# settings, recovery, control and cache folders under ~/Library/Application Support/SolidCraft-FEA.
#
# Usage: scripts/bundle-fea-macos.sh [--worker-dir DIR] [--out DIR] [--sign] [--debug] [--skip-self-test]
#   --worker-dir DIR   fea-worker checkout (default: ../fea-worker next to this repository)
#   --out DIR          output folder (default: dist/SolidCraft-FEA)
#   --sign             always re-sign both binaries ad-hoc (`codesign --force --sign -`); without it
#                      a binary is signed only when its signature is missing or invalid
#   --debug            build debug binaries instead of release
#   --skip-self-test   skip `fea-worker self-test` (the textbook oracles, ~20 s in release)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORKER_DIR="$ROOT/../fea-worker"
OUT_DIR="$ROOT/dist/SolidCraft-FEA"
FORCE_SIGN=0
PROFILE="release"
SELF_TEST=1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --worker-dir) WORKER_DIR="${2:?--worker-dir needs a folder}"; shift 2 ;;
    --out) OUT_DIR="${2:?--out needs a folder}"; shift 2 ;;
    --sign) FORCE_SIGN=1; shift ;;
    --debug) PROFILE="debug"; shift ;;
    --skip-self-test) SELF_TEST=0; shift ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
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
mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

PROFILE_FLAG=()
if [[ "$PROFILE" == "release" ]]; then
  PROFILE_FLAG=(--release)
fi

echo "==> Building fea-worker ($PROFILE) in $WORKER_DIR"
cargo build --manifest-path "$WORKER_DIR/Cargo.toml" "${PROFILE_FLAG[@]}" --bin fea-worker

echo "==> Building solidcraft ($PROFILE) in $ROOT"
cargo build --manifest-path "$ROOT/Cargo.toml" "${PROFILE_FLAG[@]}" -p solidcraft --bin solidcraft

target_dir() {
  cargo metadata --manifest-path "$1/Cargo.toml" --format-version 1 --no-deps \
    | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p'
}
WORKER_TARGET="$(target_dir "$WORKER_DIR")"
APP_TARGET="$(target_dir "$ROOT")"
WORKER_BIN="${WORKER_TARGET:-$WORKER_DIR/target}/$PROFILE/fea-worker"
APP_BIN="${APP_TARGET:-$ROOT/target}/$PROFILE/solidcraft"

for bin in "$WORKER_BIN" "$APP_BIN"; do
  if [[ ! -x "$bin" ]]; then
    echo "expected binary missing: $bin" >&2
    exit 1
  fi
done

echo "==> Staging into $OUT_DIR"
# Remove first so a running copy's inode (and macOS's cached signature for it) is never reused.
rm -f "$OUT_DIR/solidcraft" "$OUT_DIR/fea-worker"
cp "$APP_BIN" "$OUT_DIR/solidcraft"
cp "$WORKER_BIN" "$OUT_DIR/fea-worker"
chmod 755 "$OUT_DIR/solidcraft" "$OUT_DIR/fea-worker"
# Locally built binaries carry no quarantine flag, but a copied-in download might.
xattr -d com.apple.quarantine "$OUT_DIR/solidcraft" "$OUT_DIR/fea-worker" 2>/dev/null || true

echo "==> Code signatures"
for bin in "$OUT_DIR/fea-worker" "$OUT_DIR/solidcraft"; do
  if [[ "$FORCE_SIGN" -eq 1 ]] || ! codesign --verify --strict "$bin" >/dev/null 2>&1; then
    echo "    ad-hoc signing $(basename "$bin")"
    codesign --force --sign - "$bin"
  fi
  if ! codesign --verify --strict "$bin" >/dev/null 2>&1; then
    echo "error: $bin has no valid code signature after signing" >&2
    exit 1
  fi
  echo "    $(basename "$bin"): signature valid"
done

echo "==> Checking the worker handshake"
APP_PROTOCOL="$(sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9][0-9]*\);.*/\1/p' "$ROOT/crates/fx-fea-types/src/lib.rs")"
if ! WORKER_INFO="$("$OUT_DIR/fea-worker" version --json 2>&1)"; then
  echo "error: '$OUT_DIR/fea-worker version --json' failed: $WORKER_INFO" >&2
  exit 1
fi
WORKER_PROTOCOL="$(printf '%s' "$WORKER_INFO" | sed -n 's/.*"protocol_version":\([0-9][0-9]*\).*/\1/p')"
if [[ -z "$APP_PROTOCOL" || -z "$WORKER_PROTOCOL" ]]; then
  echo "error: could not read protocol versions (app '${APP_PROTOCOL}', worker '${WORKER_PROTOCOL}'): $WORKER_INFO" >&2
  exit 1
fi
if [[ "$APP_PROTOCOL" != "$WORKER_PROTOCOL" ]]; then
  echo "error: protocol mismatch: app speaks $APP_PROTOCOL, worker speaks $WORKER_PROTOCOL; update one checkout" >&2
  exit 1
fi
echo "    $WORKER_INFO"

if [[ "$SELF_TEST" -eq 1 ]]; then
  echo "==> Running fea-worker self-test (textbook oracles)"
  SELF_TEST_LOG="$OUT_DIR/fea-worker-self-test.log"
  if ! "$OUT_DIR/fea-worker" self-test >"$SELF_TEST_LOG" 2>&1; then
    tail -n 20 "$SELF_TEST_LOG" >&2
    echo "error: fea-worker self-test failed; full log: $SELF_TEST_LOG" >&2
    exit 1
  fi
  echo "    passed (log: $SELF_TEST_LOG)"
else
  echo "==> Skipping fea-worker self-test (--skip-self-test)"
fi

echo "==> Building SolidCraft-FEA.app"
APP_BUNDLE="$OUT_DIR/SolidCraft-FEA.app"
APP_MACOS="$APP_BUNDLE/Contents/MacOS"
APP_RESOURCES="$APP_BUNDLE/Contents/Resources"
# Start from an empty bundle so no stale file (or a running copy's inode) survives.
rm -rf "$APP_BUNDLE"
mkdir -p "$APP_MACOS" "$APP_RESOURCES"
cp "$OUT_DIR/solidcraft" "$APP_MACOS/solidcraft"
cp "$OUT_DIR/fea-worker" "$APP_MACOS/fea-worker"
chmod 755 "$APP_MACOS/solidcraft" "$APP_MACOS/fea-worker"

ICON_SRC="$ROOT/assets/icons/app/macos/exports/icon.icns"
ICON_PLIST=""
if [[ -f "$ICON_SRC" ]]; then
  cp "$ICON_SRC" "$APP_RESOURCES/SolidCraft-FEA.icns"
  ICON_PLIST="    <key>CFBundleIconFile</key>
    <string>SolidCraft-FEA</string>"
fi
APP_VERSION="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -n 1)"
APP_VERSION="${APP_VERSION:-0.0.0}"

cat >"$APP_BUNDLE/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>SolidCraft-FEA</string>
    <key>CFBundleDisplayName</key>
    <string>SolidCraft-FEA</string>
    <key>CFBundleIdentifier</key>
    <string>com.jtn0123.solidcraft-fea</string>
    <key>CFBundleExecutable</key>
    <string>solidcraft-fea-launcher</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleShortVersionString</key>
    <string>$APP_VERSION</string>
    <key>CFBundleVersion</key>
    <string>$APP_VERSION</string>
$ICON_PLIST
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
</dict>
</plist>
PLIST
plutil -lint "$APP_BUNDLE/Contents/Info.plist" >/dev/null

# The launcher pins this bundle's worker and keeps the app's state apart from a plain SolidCraft.
cat >"$APP_MACOS/solidcraft-fea-launcher" <<'LAUNCHER'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SUPPORT="$HOME/Library/Application Support/SolidCraft-FEA"
export SOLIDCRAFT_SETTINGS_DIR="$SUPPORT"
export SOLIDCRAFT_RECOVERY_DIR="$SUPPORT/recovery"
export SOLIDCRAFT_CONTROL_DIR="$SUPPORT/control"
export FX_FEA_CACHE_DIR="$SUPPORT/cache"
export FX_FEA_WORKER_BIN="$HERE/fea-worker"
mkdir -p "$SOLIDCRAFT_RECOVERY_DIR" "$SOLIDCRAFT_CONTROL_DIR" "$FX_FEA_CACHE_DIR"
exec "$HERE/solidcraft" --new-instance "$@"
LAUNCHER
chmod 755 "$APP_MACOS/solidcraft-fea-launcher"
bash -n "$APP_MACOS/solidcraft-fea-launcher"

echo "==> Signing SolidCraft-FEA.app"
# Finder metadata or a quarantine flag makes strict verification fail; clear every xattr first.
xattr -cr "$APP_BUNDLE"
for bin in "$APP_MACOS/fea-worker" "$APP_MACOS/solidcraft"; do
  codesign --force --sign - "$bin"
done
if [[ "$FORCE_SIGN" -eq 1 ]] || ! codesign --verify --strict --deep "$APP_BUNDLE" >/dev/null 2>&1; then
  codesign --force --deep --sign - "$APP_BUNDLE"
fi
if ! codesign --verify --strict --deep "$APP_BUNDLE" >/dev/null 2>&1; then
  codesign --verify --strict --deep --verbose=2 "$APP_BUNDLE" >&2 || true
  echo "error: $APP_BUNDLE has no valid code signature after signing" >&2
  exit 1
fi
echo "    SolidCraft-FEA.app: signature valid"

APP_SUPPORT="\$HOME/Library/Application Support/SolidCraft-FEA"
cat <<EOF

SolidCraft-FEA bundle ready in $OUT_DIR:
  SolidCraft-FEA.app  (double-click it, or: open "$APP_BUNDLE")
  solidcraft          (app)
  fea-worker          (solver, found next to the app; protocol $WORKER_PROTOCOL)

The .app keeps its settings, recovery files, control channel and FEA cache in
  $APP_SUPPORT
and always uses the fea-worker inside it.

Launch with isolated settings and cache (FX_FEA_WORKER_BIN pins this bundle's worker over any
value already set in your shell):
  SOLIDCRAFT_SETTINGS_DIR="$APP_SUPPORT" SOLIDCRAFT_RECOVERY_DIR="$APP_SUPPORT/recovery" \\
  SOLIDCRAFT_CONTROL_DIR="$APP_SUPPORT/control" FX_FEA_CACHE_DIR="$APP_SUPPORT/cache" \\
  FX_FEA_WORKER_BIN="$OUT_DIR/fea-worker" \\
  "$OUT_DIR/solidcraft" --new-instance
EOF
