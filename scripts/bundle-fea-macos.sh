#!/usr/bin/env bash
# Build a side-by-side SolidCraft-FEA bundle for macOS: the `solidcraft` GUI app and the
# out-of-process `fea-worker` solver in one folder, so the app finds the worker next to its own
# executable with no environment variables. Compares the worker checkout's full git commit and
# dirtiness against `crates/fx-engine-fea/fea-worker.rev` before staging, builds with `--locked`,
# records package revisions and SHA-256 digests in `BUNDLE-INFO.txt`, verifies the worker
# (protocol handshake, strict pin identity + `fea-worker self-test` oracles), ensures valid code
# signatures (ad-hoc when unsigned), builds a double-clickable `SolidCraft-FEA.app` keeping its
# state under ~/Library/Application Support/SolidCraft-FEA, and runs a packaging-time smoke check
# (bundled discovery, version, real solve, explicit async job_id + cancellation and isolated
# Application Support directory).
#
# Usage: scripts/bundle-fea-macos.sh [OPTIONS]
#   --worker-dir DIR           fea-worker checkout (default: ../fea-worker next to this repository)
#   --out DIR                  output folder (default: dist/SolidCraft-FEA)
#   --app-bin PATH             stage an already-built GUI `solidcraft` binary instead of building
#                              solidcraft (verified to link AppKit.framework; refuses CLI-only
#                              binaries; recorded in BUNDLE-INFO.txt)
#   --cli-smoke-only           stage and smoke-test headless `solidcraft-cli` + `fea-worker`
#                              without building or faking `SolidCraft-FEA.app`
#   --cli-bin PATH             stage an already-built `solidcraft-cli` binary (requires
#                              --cli-smoke-only; recorded in BUNDLE-INFO.txt)
#   --worker-bin PATH          stage an already-built fea-worker binary instead of building it
#                              (still checks --worker-dir and binary rev against the pin unless
#                              overridden with --allow-unpinned-worker)
#   --sign                     always re-sign binaries and .app ad-hoc (`codesign --force --sign -`);
#                              without it a binary is signed only when its signature is missing or invalid
#   --debug                    build debug binaries instead of release
#   --skip-self-test           skip `fea-worker self-test` (the textbook oracles, ~20 s in release)
#   --skip-smoke               skip the post-bundle smoke check (discovery, solve, cancel, app data)
#   --allow-unpinned-worker    development override: allow a fea-worker checkout or binary whose
#                              commit differs from crates/fx-engine-fea/fea-worker.rev or has
#                              uncommitted changes (recorded in BUNDLE-INFO.txt)
set -euo pipefail

ROOT="$(cd -P "$(dirname "$0")/.." && pwd)"
WORKER_DIR="$ROOT/../fea-worker"
OUT_DIR="$ROOT/dist/SolidCraft-FEA"
APP_BIN_OVERRIDE=""
CLI_BIN_OVERRIDE=""
CLI_SMOKE_ONLY=0
WORKER_BIN_OVERRIDE=""
FORCE_SIGN=0
PROFILE="release"
SELF_TEST=1
RUN_SMOKE=1
ALLOW_UNPINNED_WORKER=0
WORK_TMP=""

cleanup() {
  if [[ -n "${WORK_TMP:-}" && -d "$WORK_TMP" ]]; then
    rm -rf "$WORK_TMP"
  fi
}
trap cleanup EXIT

while [[ $# -gt 0 ]]; do
  case "$1" in
    --worker-dir) WORKER_DIR="${2:?--worker-dir needs a folder}"; shift 2 ;;
    --out) OUT_DIR="${2:?--out needs a folder}"; shift 2 ;;
    --app-bin) APP_BIN_OVERRIDE="${2:?--app-bin needs a file path}"; shift 2 ;;
    --cli-smoke-only) CLI_SMOKE_ONLY=1; shift ;;
    --cli-bin) CLI_BIN_OVERRIDE="${2:?--cli-bin needs a file path}"; shift 2 ;;
    --worker-bin) WORKER_BIN_OVERRIDE="${2:?--worker-bin needs a file path}"; shift 2 ;;
    --sign) FORCE_SIGN=1; shift ;;
    --debug) PROFILE="debug"; shift ;;
    --skip-self-test) SELF_TEST=0; shift ;;
    --skip-smoke) RUN_SMOKE=0; shift ;;
    --allow-unpinned-worker) ALLOW_UNPINNED_WORKER=1; shift ;;
    -h|--help) sed -n '2,33p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "bundle-fea-macos.sh builds a macOS bundle; run it on macOS" >&2
  exit 1
fi
if [[ -n "$CLI_BIN_OVERRIDE" && "$CLI_SMOKE_ONLY" -eq 0 ]]; then
  echo "error: --cli-bin requires --cli-smoke-only (CLI binaries cannot be packaged as SolidCraft-FEA.app)" >&2
  exit 2
fi
if [[ "$CLI_SMOKE_ONLY" -eq 1 && -n "$APP_BIN_OVERRIDE" ]]; then
  echo "error: --cli-smoke-only and --app-bin cannot be combined" >&2
  exit 2
fi
if [[ ! -f "$WORKER_DIR/Cargo.toml" ]]; then
  echo "fea-worker checkout not found at $WORKER_DIR (pass --worker-dir)" >&2
  exit 1
fi

canon_dir() {
  (cd -P "$1" && pwd)
}

canon_file() {
  printf '%s/%s\n' "$(canon_dir "$(dirname "$1")")" "$(basename "$1")"
}

# Typed JSON extractors backed by macOS /usr/bin/plutil.
# IMPORTANT: `plutil -extract <key> raw` rounds floating-point numbers to 6 decimal places (%f),
# which would turn 5.4e-6 into 0.000005 and 4.9e-7 into 0.000000. Always use `xml1` for type
# validation and full IEEE-754 numeric precision, and only use `raw` for validated strings.
json_xml_root() {
  local json="$1" key="$2" xml
  xml="$(printf '%s' "$json" | /usr/bin/plutil -extract "$key" xml1 -o - - 2>/dev/null || true)"
  if [[ -z "$xml" ]]; then
    return 0
  fi
  printf '%s\n' "$xml" | /usr/bin/awk '/^<plist /{getline; print; exit}'
}

json_string() {
  local json="$1" key="$2" root
  root="$(json_xml_root "$json" "$key")"
  case "$root" in
    "<string>"*) ;;
    *) return 0 ;;
  esac
  printf '%s' "$json" | /usr/bin/plutil -extract "$key" raw -o - - 2>/dev/null || true
}

json_bool() {
  local json="$1" key="$2" root
  root="$(json_xml_root "$json" "$key")"
  case "$root" in
    "<true/>") printf 'true\n' ;;
    "<false/>") printf 'false\n' ;;
  esac
}

json_int() {
  local json="$1" key="$2" root
  root="$(json_xml_root "$json" "$key")"
  printf '%s\n' "$root" | /usr/bin/sed -n 's/^<integer>\([-+]*[0-9][0-9]*\)<\/integer>$/\1/p'
}

json_number() {
  local json="$1" key="$2" root
  root="$(json_xml_root "$json" "$key")"
  printf '%s\n' "$root" | /usr/bin/sed -n \
    -e 's/^<real>\([^<][^<]*\)<\/real>$/\1/p' \
    -e 's/^<integer>\([-+]*[0-9][0-9]*\)<\/integer>$/\1/p'
}

json_has_key() {
  local json="$1" key="$2"
  printf '%s' "$json" | /usr/bin/plutil -extract "$key" xml1 -o - - >/dev/null 2>&1
}

sha256_file() {
  /usr/bin/shasum -a 256 "$1" | /usr/bin/awk '{print $1}'
}

target_dir() {
  local meta
  meta="$(cargo metadata --manifest-path "$1/Cargo.toml" --format-version 1 --no-deps)"
  json_string "$meta" target_directory
}

is_gui_app_binary() {
  local bin="$1" libs
  if ! libs="$(/usr/bin/otool -L "$bin" 2>/dev/null)"; then
    return 1
  fi
  printf '%s\n' "$libs" | /usr/bin/grep -q '/AppKit\.framework/'
}

WORKER_DIR="$(canon_dir "$WORKER_DIR")"
mkdir -p "$OUT_DIR"
OUT_DIR="$(canon_dir "$OUT_DIR")"
WORK_TMP="$(canon_dir "$(mktemp -d)")"

echo "==> Checking fea-worker revision against pin"
PIN_FILE="$ROOT/crates/fx-engine-fea/fea-worker.rev"
if [[ ! -f "$PIN_FILE" ]]; then
  echo "error: worker pin file missing: $PIN_FILE" >&2
  exit 1
fi
PIN_LINES="$(/usr/bin/grep -Ev '^[[:space:]]*(#|$)' "$PIN_FILE" || true)"
PIN_LINE_COUNT="$(printf '%s\n' "$PIN_LINES" | /usr/bin/sed '/^$/d' | /usr/bin/wc -l | /usr/bin/tr -d '[:space:]')"
if [[ "$PIN_LINE_COUNT" != "1" ]]; then
  echo "error: expected exactly one non-comment SHA line in $PIN_FILE, found ${PIN_LINE_COUNT}" >&2
  exit 1
fi
PINNED_WORKER_REV="$(printf '%s' "$PIN_LINES" | /usr/bin/sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
if ! [[ "$PINNED_WORKER_REV" =~ ^[0-9a-f]{40}$ ]]; then
  echo "error: expected one 40-character lowercase hex commit SHA in $PIN_FILE, found '${PINNED_WORKER_REV}'" >&2
  exit 1
fi

if [[ "$(git -C "$WORKER_DIR" rev-parse --is-inside-work-tree 2>/dev/null || true)" == "true" ]]; then
  WORKER_GIT_REV="$(git -C "$WORKER_DIR" rev-parse --verify HEAD 2>/dev/null || echo unknown)"
  if WORKER_GIT_STATUS="$(git -C "$WORKER_DIR" status --porcelain 2>/dev/null)"; then
    if [[ -n "$WORKER_GIT_STATUS" ]]; then
      WORKER_WORKTREE="dirty"
    else
      WORKER_WORKTREE="clean"
    fi
  else
    WORKER_WORKTREE="git-status-failed"
  fi
else
  WORKER_GIT_REV="not-a-git-repo"
  WORKER_WORKTREE="not-a-git-repo"
fi

if [[ "$(git -C "$ROOT" rev-parse --is-inside-work-tree 2>/dev/null || true)" == "true" ]]; then
  APP_GIT_REV="$(git -C "$ROOT" rev-parse --verify HEAD 2>/dev/null || echo unknown)"
  if APP_GIT_STATUS="$(git -C "$ROOT" status --porcelain 2>/dev/null)"; then
    if [[ -n "$APP_GIT_STATUS" ]]; then
      APP_WORKTREE="dirty"
    else
      APP_WORKTREE="clean"
    fi
  else
    APP_WORKTREE="git-status-failed"
  fi
else
  APP_GIT_REV="not-a-git-repo"
  APP_WORKTREE="not-a-git-repo"
fi

echo "    pin (crates/fx-engine-fea/fea-worker.rev): $PINNED_WORKER_REV"
echo "    checkout ($WORKER_DIR): $WORKER_GIT_REV ($WORKER_WORKTREE)"

MISMATCH_REASONS=()
if [[ "$WORKER_GIT_REV" != "$PINNED_WORKER_REV" ]]; then
  MISMATCH_REASONS+=("commit ${WORKER_GIT_REV} != pin ${PINNED_WORKER_REV}")
fi
if [[ "$WORKER_WORKTREE" != "clean" ]]; then
  MISMATCH_REASONS+=("worktree is ${WORKER_WORKTREE}")
fi

WORKER_PIN_OVERRIDE="none"
if [[ ${#MISMATCH_REASONS[@]} -gt 0 ]]; then
  MISMATCH_SUMMARY="${MISMATCH_REASONS[0]}"
  if [[ ${#MISMATCH_REASONS[@]} -gt 1 ]]; then
    for reason in "${MISMATCH_REASONS[@]:1}"; do
      MISMATCH_SUMMARY+="; $reason"
    done
  fi
  if [[ "$ALLOW_UNPINNED_WORKER" -eq 0 ]]; then
    echo "error: fea-worker checkout does not match the tested pin ($MISMATCH_SUMMARY)" >&2
    echo "  To match the pin: git -C \"$WORKER_DIR\" checkout \"$PINNED_WORKER_REV\" (and clean uncommitted edits)." >&2
    echo "  To adopt a new revision: update crates/fx-engine-fea/fea-worker.rev together with mirrored fixtures." >&2
    echo "  For local development only: re-run with --allow-unpinned-worker (recorded in BUNDLE-INFO.txt)." >&2
    exit 1
  fi
  WORKER_PIN_OVERRIDE="--allow-unpinned-worker ($MISMATCH_SUMMARY)"
  echo "    WARNING: $WORKER_PIN_OVERRIDE (recorded in BUNDLE-INFO.txt)" >&2
else
  echo "    worker checkout matches pin (clean)"
fi

PROFILE_FLAG=()
if [[ "$PROFILE" == "release" ]]; then
  PROFILE_FLAG=(--release)
fi

if [[ -n "$WORKER_BIN_OVERRIDE" ]]; then
  if [[ ! -x "$WORKER_BIN_OVERRIDE" ]]; then
    echo "error: --worker-bin is missing or not executable: $WORKER_BIN_OVERRIDE" >&2
    exit 1
  fi
  WORKER_BIN="$(canon_file "$WORKER_BIN_OVERRIDE")"
  WORKER_BIN_SOURCE="prebuilt:$(basename "$WORKER_BIN")"
  echo "==> Using prebuilt fea-worker: $WORKER_BIN"
else
  echo "==> Building fea-worker ($PROFILE, --locked) in $WORKER_DIR"
  cargo build --locked --manifest-path "$WORKER_DIR/Cargo.toml" ${PROFILE_FLAG[@]+"${PROFILE_FLAG[@]}"} --bin fea-worker
  WORKER_TARGET="$(target_dir "$WORKER_DIR")"
  WORKER_BIN="${WORKER_TARGET:-$WORKER_DIR/target}/$PROFILE/fea-worker"
  WORKER_BIN_SOURCE="built:fea-worker:$PROFILE"
fi

if [[ "$CLI_SMOKE_ONLY" -eq 1 ]]; then
  BUNDLE_KIND="cli-smoke-only"
  STAGED_BIN_NAME="solidcraft-cli"
  if [[ -n "$CLI_BIN_OVERRIDE" ]]; then
    if [[ ! -x "$CLI_BIN_OVERRIDE" ]]; then
      echo "error: --cli-bin is missing or not executable: $CLI_BIN_OVERRIDE" >&2
      exit 1
    fi
    PRIMARY_BIN="$(canon_file "$CLI_BIN_OVERRIDE")"
    PRIMARY_BIN_SOURCE="prebuilt:$(basename "$PRIMARY_BIN")"
    echo "==> Using prebuilt solidcraft-cli (CLI-only smoke): $PRIMARY_BIN"
  else
    echo "==> Building solidcraft-cli ($PROFILE, --locked) in $ROOT"
    cargo build --locked --manifest-path "$ROOT/Cargo.toml" ${PROFILE_FLAG[@]+"${PROFILE_FLAG[@]}"} -p solidcraft-cli --bin solidcraft-cli
    APP_TARGET="$(target_dir "$ROOT")"
    PRIMARY_BIN="${APP_TARGET:-$ROOT/target}/$PROFILE/solidcraft-cli"
    PRIMARY_BIN_SOURCE="built:solidcraft-cli:$PROFILE"
  fi
  if is_gui_app_binary "$PRIMARY_BIN"; then
    echo "error: --cli-smoke-only received a GUI solidcraft binary ($PRIMARY_BIN); omit --cli-smoke-only and use --app-bin to package SolidCraft-FEA.app" >&2
    exit 1
  fi
else
  BUNDLE_KIND="macos-app"
  STAGED_BIN_NAME="solidcraft"
  if [[ -n "$APP_BIN_OVERRIDE" ]]; then
    if [[ ! -x "$APP_BIN_OVERRIDE" ]]; then
      echo "error: --app-bin is missing or not executable: $APP_BIN_OVERRIDE" >&2
      exit 1
    fi
    PRIMARY_BIN="$(canon_file "$APP_BIN_OVERRIDE")"
    PRIMARY_BIN_SOURCE="prebuilt:$(basename "$PRIMARY_BIN")"
    echo "==> Using prebuilt GUI solidcraft binary: $PRIMARY_BIN"
  else
    echo "==> Building solidcraft ($PROFILE, --locked) in $ROOT"
    cargo build --locked --manifest-path "$ROOT/Cargo.toml" ${PROFILE_FLAG[@]+"${PROFILE_FLAG[@]}"} -p solidcraft --bin solidcraft
    APP_TARGET="$(target_dir "$ROOT")"
    PRIMARY_BIN="${APP_TARGET:-$ROOT/target}/$PROFILE/solidcraft"
    PRIMARY_BIN_SOURCE="built:solidcraft:$PROFILE"
  fi
  if ! is_gui_app_binary "$PRIMARY_BIN"; then
    echo "error: $PRIMARY_BIN is not a macOS GUI solidcraft binary (missing AppKit.framework linkage)." >&2
    echo "  SolidCraft-FEA.app must package the desktop solidcraft binary, not solidcraft-cli." >&2
    echo "  For headless CLI+worker smoke testing without building an .app bundle, use --cli-smoke-only --cli-bin \"$PRIMARY_BIN\"." >&2
    exit 1
  fi
fi

for bin in "$WORKER_BIN" "$PRIMARY_BIN"; do
  if [[ ! -x "$bin" ]]; then
    echo "expected binary missing: $bin" >&2
    exit 1
  fi
done

STAGED_PRIMARY="$OUT_DIR/$STAGED_BIN_NAME"
STAGED_WORKER="$OUT_DIR/fea-worker"
if [[ "$PRIMARY_BIN" == "$(canon_file "$STAGED_PRIMARY")" || "$WORKER_BIN" == "$(canon_file "$STAGED_WORKER")" ]]; then
  echo "error: input binary path cannot be the same as the staged destination in $OUT_DIR" >&2
  exit 1
fi

echo "==> Staging into $OUT_DIR ($BUNDLE_KIND)"
# Remove first so a running copy's inode (and macOS's cached signature for it) is never reused.
rm -f "$STAGED_PRIMARY" "$STAGED_WORKER"
cp "$PRIMARY_BIN" "$STAGED_PRIMARY"
cp "$WORKER_BIN" "$STAGED_WORKER"
chmod 755 "$STAGED_PRIMARY" "$STAGED_WORKER"
# Locally built binaries carry no quarantine flag, but a copied-in download might.
xattr -d com.apple.quarantine "$STAGED_PRIMARY" "$STAGED_WORKER" 2>/dev/null || true

echo "==> Code signatures"
for bin in "$STAGED_WORKER" "$STAGED_PRIMARY"; do
  if [[ "$FORCE_SIGN" -eq 1 ]] || ! codesign --verify --strict "$bin" >/dev/null 2>&1; then
    echo "    ad-hoc signing $(basename "$bin")"
    codesign --force --sign - --timestamp=none "$bin"
  fi
  if ! codesign --verify --strict "$bin" >/dev/null 2>&1; then
    echo "error: $bin has no valid code signature after signing" >&2
    exit 1
  fi
  echo "    $(basename "$bin"): signature valid"
done

echo "==> Checking the worker handshake"
APP_PROTOCOL="$(/usr/bin/sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9][0-9]*\);.*/\1/p' "$ROOT/crates/fx-fea-types/src/lib.rs" | /usr/bin/head -n 1)"
WORKER_ERR="$WORK_TMP/worker-version.err"
if ! WORKER_INFO="$("$STAGED_WORKER" version --json 2>"$WORKER_ERR")"; then
  echo "error: '$STAGED_WORKER version --json' failed: $(cat "$WORKER_ERR")" >&2
  exit 1
fi
WORKER_PROTOCOL="$(json_int "$WORKER_INFO" protocol_version)"
WORKER_VERSION="$(json_string "$WORKER_INFO" worker_version)"
WORKER_REPORTED_REV="$(json_string "$WORKER_INFO" worker_git_rev)"
WORKER_FIELDCRAFT_REV="$(json_string "$WORKER_INFO" fieldcraft_rev)"
WORKER_SHA256="$(sha256_file "$STAGED_WORKER")"
PRIMARY_SHA256="$(sha256_file "$STAGED_PRIMARY")"
if [[ -z "$APP_PROTOCOL" || -z "$WORKER_PROTOCOL" || -z "$WORKER_VERSION" || -z "$WORKER_FIELDCRAFT_REV" ]]; then
  echo "error: could not parse worker version JSON (app_proto='${APP_PROTOCOL}', worker_proto='${WORKER_PROTOCOL}', version='${WORKER_VERSION}', fieldcraft='${WORKER_FIELDCRAFT_REV}'): $WORKER_INFO" >&2
  exit 1
fi
if [[ "$APP_PROTOCOL" != "$WORKER_PROTOCOL" ]]; then
  echo "error: protocol mismatch: app speaks $APP_PROTOCOL, worker speaks $WORKER_PROTOCOL; update one checkout" >&2
  exit 1
fi

BIN_MISMATCH_REASON=""
if ! [[ "$WORKER_REPORTED_REV" =~ ^[0-9a-f]{8,40}$ ]]; then
  BIN_MISMATCH_REASON="binary rev '${WORKER_REPORTED_REV}' is not 8..40 lowercase hex chars"
else
  REV_LEN="${#WORKER_REPORTED_REV}"
  if [[ "${PINNED_WORKER_REV:0:$REV_LEN}" != "$WORKER_REPORTED_REV" ]]; then
    BIN_MISMATCH_REASON="binary rev '${WORKER_REPORTED_REV}' != pin ${PINNED_WORKER_REV}"
  elif [[ "$WORKER_GIT_REV" =~ ^[0-9a-f]{40}$ && "${WORKER_GIT_REV:0:$REV_LEN}" != "$WORKER_REPORTED_REV" ]]; then
    BIN_MISMATCH_REASON="binary rev '${WORKER_REPORTED_REV}' != checkout ${WORKER_GIT_REV}"
  fi
fi

if [[ -n "$BIN_MISMATCH_REASON" ]]; then
  if [[ "$ALLOW_UNPINNED_WORKER" -eq 0 ]]; then
    echo "error: fea-worker binary failed strict pin identity check (${BIN_MISMATCH_REASON}); rebuild the worker" >&2
    exit 1
  fi
  if [[ "$WORKER_PIN_OVERRIDE" == "none" ]]; then
    WORKER_PIN_OVERRIDE="--allow-unpinned-worker (${BIN_MISMATCH_REASON})"
  else
    WORKER_PIN_OVERRIDE="${WORKER_PIN_OVERRIDE%)}; ${BIN_MISMATCH_REASON})"
  fi
  echo "    WARNING: $WORKER_PIN_OVERRIDE (recorded in BUNDLE-INFO.txt)" >&2
fi
echo "    $WORKER_INFO"

if [[ "$SELF_TEST" -eq 1 ]]; then
  echo "==> Running fea-worker self-test (textbook oracles)"
  SELF_TEST_LOG="$OUT_DIR/fea-worker-self-test.log"
  if ! "$STAGED_WORKER" self-test >"$SELF_TEST_LOG" 2>&1; then
    tail -n 20 "$SELF_TEST_LOG" >&2
    echo "error: fea-worker self-test failed; full log: $SELF_TEST_LOG" >&2
    exit 1
  fi
  echo "    passed (log: $SELF_TEST_LOG)"
else
  echo "==> Skipping fea-worker self-test (--skip-self-test)"
fi

APP_VERSION="$(/usr/bin/sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml" | /usr/bin/head -n 1)"
if [[ -z "$APP_VERSION" ]]; then
  echo "error: could not read [workspace.package] version from $ROOT/Cargo.toml" >&2
  exit 1
fi
BUILT_UTC="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
BUNDLE_ID="com.jtn0123.solidcraft-fea"
APP_BUNDLE="$OUT_DIR/SolidCraft-FEA.app"
APP_MACOS="$APP_BUNDLE/Contents/MacOS"
APP_RESOURCES="$APP_BUNDLE/Contents/Resources"

write_bundle_info() {
  local dest="$1" bid="$2"
  cat >"$dest" <<NOTES
SolidCraft-FEA macOS package notes
bundle_kind=$BUNDLE_KIND
app_version=$APP_VERSION
app_git_rev=$APP_GIT_REV
app_worktree=$APP_WORKTREE
app_binary_source=$PRIMARY_BIN_SOURCE
app_binary_sha256=$PRIMARY_SHA256
bundle_identifier=$bid
app_support_dir=\$HOME/Library/Application Support/SolidCraft-FEA
worker_pin_rev=$PINNED_WORKER_REV
worker_git_rev=$WORKER_GIT_REV
worker_worktree=$WORKER_WORKTREE
worker_pin_override=$WORKER_PIN_OVERRIDE
worker_binary_source=$WORKER_BIN_SOURCE
worker_binary_sha256=$WORKER_SHA256
worker_version=$WORKER_VERSION
worker_reported_git_rev=${WORKER_REPORTED_REV:-unknown}
worker_fieldcraft_rev=$WORKER_FIELDCRAFT_REV
protocol_version=$WORKER_PROTOCOL
built_utc=$BUILT_UTC
NOTES
}

if [[ "$CLI_SMOKE_ONLY" -eq 0 ]]; then
  echo "==> Building SolidCraft-FEA.app"
  # Start from an empty bundle so no stale file (or a running copy's inode) survives.
  rm -rf "$APP_BUNDLE"
  mkdir -p "$APP_MACOS" "$APP_RESOURCES"
  cp "$STAGED_PRIMARY" "$APP_MACOS/solidcraft"
  cp "$STAGED_WORKER" "$APP_MACOS/fea-worker"
  chmod 755 "$APP_MACOS/solidcraft" "$APP_MACOS/fea-worker"

  ICON_SRC="$ROOT/assets/icons/app/macos/exports/icon.icns"
  ICON_PLIST=""
  if [[ -f "$ICON_SRC" ]]; then
    cp "$ICON_SRC" "$APP_RESOURCES/SolidCraft-FEA.icns"
    ICON_PLIST="    <key>CFBundleIconFile</key>
    <string>SolidCraft-FEA</string>
"
  fi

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
    <string>$BUNDLE_ID</string>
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
${ICON_PLIST}    <key>NSHighResolutionCapable</key>
    <true/>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
</dict>
</plist>
PLIST
  /usr/bin/plutil -lint "$APP_BUNDLE/Contents/Info.plist" >/dev/null
  printf 'APPL????' >"$APP_BUNDLE/Contents/PkgInfo"

  # The launcher pins this bundle's worker and keeps the app's state apart from a plain SolidCraft.
  cat >"$APP_MACOS/solidcraft-fea-launcher" <<'LAUNCHER'
#!/bin/bash
set -euo pipefail
HERE="$(cd -P "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SUPPORT="$HOME/Library/Application Support/SolidCraft-FEA"
export FX_FEA_MACOS=1
export SOLIDCRAFT_SETTINGS_DIR="$SUPPORT"
export SOLIDCRAFT_RECOVERY_DIR="$SUPPORT/recovery"
export SOLIDCRAFT_CONTROL_DIR="$SUPPORT/control"
export FX_FEA_CACHE_DIR="$SUPPORT/cache"
export FX_FEA_WORKER_BIN="$HERE/fea-worker"
mkdir -p "$SOLIDCRAFT_RECOVERY_DIR" "$SOLIDCRAFT_CONTROL_DIR" "$FX_FEA_CACHE_DIR"
if [[ "${1:-}" == "--cli" ]]; then
  exec "$HERE/solidcraft" "$@"
fi
exec "$HERE/solidcraft" --new-instance ${1+"$@"}
LAUNCHER
  chmod 755 "$APP_MACOS/solidcraft-fea-launcher"
  /bin/bash -n "$APP_MACOS/solidcraft-fea-launcher"

  echo "==> Signing SolidCraft-FEA.app"
  # Finder metadata or a quarantine flag makes strict verification fail; clear every xattr first.
  xattr -cr "$APP_BUNDLE"
  # Sign nested Mach-O executables first, then seal the bundle as a whole.
  for bin in "$APP_MACOS/fea-worker" "$APP_MACOS/solidcraft"; do
    codesign --force --sign - --timestamp=none "$bin"
    codesign --verify --strict "$bin"
  done
  # Signing changes Mach-O bytes. Record the nested copies after signing and before sealing.
  NESTED_APP_SHA256="$(sha256_file "$APP_MACOS/solidcraft")"
  NESTED_WORKER_SHA256="$(sha256_file "$APP_MACOS/fea-worker")"
  write_bundle_info "$APP_RESOURCES/BUNDLE-INFO.txt" "$BUNDLE_ID"
  printf 'nested_app_binary_sha256=%s\nnested_worker_binary_sha256=%s\n' \
    "$NESTED_APP_SHA256" "$NESTED_WORKER_SHA256" >>"$APP_RESOURCES/BUNDLE-INFO.txt"
  cp "$APP_RESOURCES/BUNDLE-INFO.txt" "$OUT_DIR/BUNDLE-INFO.txt"
  codesign --force --sign - --timestamp=none "$APP_BUNDLE"
  if ! codesign --verify --strict --deep "$APP_BUNDLE" >/dev/null 2>&1; then
    codesign --verify --strict --deep --verbose=2 "$APP_BUNDLE" >&2 || true
    echo "error: $APP_BUNDLE has no valid code signature after signing" >&2
    exit 1
  fi
  if [[ "$(sha256_file "$APP_MACOS/solidcraft")" != "$NESTED_APP_SHA256" ||
        "$(sha256_file "$APP_MACOS/fea-worker")" != "$NESTED_WORKER_SHA256" ]]; then
    echo "error: nested executable changed during bundle signing" >&2
    exit 1
  fi
  ACTUAL_BUNDLE_ID="$(/usr/bin/plutil -extract CFBundleIdentifier raw "$APP_BUNDLE/Contents/Info.plist")"
  if [[ "$ACTUAL_BUNDLE_ID" != "$BUNDLE_ID" ]]; then
    echo "error: unexpected CFBundleIdentifier '${ACTUAL_BUNDLE_ID}' (expected '${BUNDLE_ID}')" >&2
    exit 1
  fi
  echo "    SolidCraft-FEA.app: signature valid ($ACTUAL_BUNDLE_ID)"
else
  write_bundle_info "$OUT_DIR/BUNDLE-INFO.txt" "none"
fi

verify_ping_json() {
  local label="$1" ping_json="$2" expected_worker="$3" expected_cache="$4"
  local status avail proto worker rev cache
  status="$(json_string "$ping_json" status)"
  avail="$(json_bool "$ping_json" worker_available)"
  proto="$(json_int "$ping_json" protocol_version)"
  worker="$(json_string "$ping_json" worker_path)"
  rev="$(json_string "$ping_json" worker_info.worker_git_rev)"
  cache="$(json_string "$ping_json" cache_dir)"
  if [[ "$status" != "ok" || "$avail" != "true" || "$proto" != "$APP_PROTOCOL" ]]; then
    echo "error: ${label} sim.ping failed (status='${status}', available='${avail}', proto='${proto}'): $ping_json" >&2
    exit 1
  fi
  if [[ -z "$worker" || "$(canon_file "$worker")" != "$expected_worker" ]]; then
    echo "error: ${label} discovered worker '${worker}', expected '${expected_worker}'" >&2
    exit 1
  fi
  if [[ "$rev" != "$WORKER_REPORTED_REV" ]]; then
    echo "error: ${label} worker rev '${rev}' != '${WORKER_REPORTED_REV}'" >&2
    exit 1
  fi
  if [[ "$ALLOW_UNPINNED_WORKER" -eq 0 ]]; then
    if ! [[ "$rev" =~ ^[0-9a-f]{8,40}$ ]] || [[ "${PINNED_WORKER_REV:0:${#rev}}" != "$rev" ]]; then
      echo "error: ${label} worker rev '${rev}' does not match pin ${PINNED_WORKER_REV}" >&2
      exit 1
    fi
  fi
  if [[ "$cache" != "$expected_cache" ]]; then
    echo "error: ${label} cache_dir '${cache}' != isolated '${expected_cache}'" >&2
    exit 1
  fi
}

run_solve_and_cancel_smoke() {
  local smoke_home="$1" expected_cache="$2" stock_support="$3"
  shift 3
  local smoke_err="$WORK_TMP/smoke-run.err"
  local smoke_out
  if ! smoke_out="$(env -i HOME="$smoke_home" PATH=/usr/bin:/bin "$@" run - --results --param-check strict 2>"$smoke_err" <<'JSON'
[
  {"command": "solid.box", "params": {"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}},
  {"command": "sim.study.create", "params": {
    "id": "macos-smoke-bar",
    "name": "macOS Smoke Axial Bar",
    "body": "Bar",
    "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.0, "density_kg_m3": 7850.0, "yield_pa": 250e6},
    "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 100000},
    "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
    "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
  }},
  {"command": "sim.solve", "params": {"study_id": "macos-smoke-bar", "wait": true}},
  {"command": "sim.study.update", "params": {"id": "macos-smoke-bar", "mesh": {"target_size_m": 0.002, "quadratic": true, "max_tets": 200000}}},
  {"command": "sim.solve", "params": {"study_id": "macos-smoke-bar", "wait": false, "bypass_cache": true}},
  {"command": "sim.status", "params": {"job_id": "job-1"}},
  {"command": "sim.cancel", "params": {"job_id": "job-1"}},
  {"command": "sim.status", "params": {"job_id": "job-1"}},
  {"command": "sim.cancel", "params": {"job_id": "job-1"}}
]
JSON
  )"; then
    echo "error: bundled solve+cancel script failed: $(cat "$smoke_err")" >&2
    exit 1
  fi

  local cached solve_hash fp expected_fp proto elem_count u vm rx energy eq vol_err
  cached="$(json_bool "$smoke_out" 2.cached)"
  solve_hash="$(json_string "$smoke_out" 2.staleness.solve_hash)"
  fp="$(json_string "$smoke_out" 2.summary.worker_fingerprint)"
  proto="$(json_int "$smoke_out" 2.summary.protocol_version)"
  elem_count="$(json_int "$smoke_out" 2.summary.element_count)"
  u="$(json_number "$smoke_out" 2.summary.max_displacement_m)"
  vm="$(json_number "$smoke_out" 2.summary.max_von_mises_pa)"
  rx="$(json_number "$smoke_out" 2.summary.reaction_force_n.0)"
  energy="$(json_number "$smoke_out" 2.summary.strain_energy_j)"
  eq="$(json_number "$smoke_out" 2.summary.equilibrium_error_rel)"
  vol_err="$(json_number "$smoke_out" 2.summary.cad_volume_error_rel)"

  expected_fp="p${APP_PROTOCOL}:${WORKER_VERSION}:${WORKER_REPORTED_REV}:${WORKER_FIELDCRAFT_REV}"
  if [[ "$cached" != "false" ]]; then
    echo "error: expected fresh solve (cached=false), got '${cached}'" >&2
    exit 1
  fi
  if [[ "$proto" != "$APP_PROTOCOL" || "$fp" != "$expected_fp" ]]; then
    echo "error: solve worker identity mismatch (proto='${proto}', fp='${fp}', expected '${expected_fp}')" >&2
    exit 1
  fi
  if [[ -z "$solve_hash" || -z "$elem_count" || "$elem_count" -le 0 ]]; then
    echo "error: missing solve_hash ('${solve_hash}') or invalid element_count ('${elem_count}')" >&2
    exit 1
  fi
  if ! /usr/bin/awk -v u="$u" -v vm="$vm" -v rx="$rx" -v en="$energy" -v eq="$eq" -v ve="$vol_err" '
    function abs(x) { return x < 0 ? -x : x }
    function is_num(s) { return s ~ /^[-+]?([0-9]+\.?|[0-9]*\.[0-9]+)([eE][-+]?[0-9]+)?$/ }
    BEGIN {
      if (!is_num(u) || !is_num(vm) || !is_num(rx) || !is_num(en) || !is_num(eq) || !is_num(ve)) exit 1;
      if (abs(u - 5e-6) / 5e-6 >= 1e-3) exit 1;
      if (abs(vm - 10e6) / 10e6 >= 1e-3) exit 1;
      if (abs(rx + 1000.0) >= 1e-2) exit 1;
      if (abs(en - 0.0025) / 0.0025 >= 1e-3) exit 1;
      if (eq < 0 || eq >= 1e-9) exit 1;
      if (ve < 0 || ve >= 1e-6) exit 1;
    }'; then
    echo "error: bundled axial bar solve out of tolerance (u=${u} m, vm=${vm} Pa, rx=${rx} N, U=${energy} J, eq=${eq}, vol_err=${vol_err})" >&2
    exit 1
  fi

  # Explicit async solve job_id lifecycle: running -> status(running) -> cancel(true) -> status(cancelled, no result/error) -> cancel(false).
  local start_id start_cmd start_study start_status
  local pre_id pre_cmd pre_study pre_status
  local cancel1_id cancel1_status cancel1_flag
  local post_id post_cmd post_study post_status
  local cancel2_id cancel2_status cancel2_flag

  start_id="$(json_string "$smoke_out" 4.job_id)"
  start_cmd="$(json_string "$smoke_out" 4.command)"
  start_study="$(json_string "$smoke_out" 4.study_id)"
  start_status="$(json_string "$smoke_out" 4.status)"

  pre_id="$(json_string "$smoke_out" 5.job_id)"
  pre_cmd="$(json_string "$smoke_out" 5.command)"
  pre_study="$(json_string "$smoke_out" 5.study_id)"
  pre_status="$(json_string "$smoke_out" 5.status)"

  cancel1_id="$(json_string "$smoke_out" 6.job_id)"
  cancel1_status="$(json_string "$smoke_out" 6.status)"
  cancel1_flag="$(json_bool "$smoke_out" 6.cancelled)"

  post_id="$(json_string "$smoke_out" 7.job_id)"
  post_cmd="$(json_string "$smoke_out" 7.command)"
  post_study="$(json_string "$smoke_out" 7.study_id)"
  post_status="$(json_string "$smoke_out" 7.status)"

  cancel2_id="$(json_string "$smoke_out" 8.job_id)"
  cancel2_status="$(json_string "$smoke_out" 8.status)"
  cancel2_flag="$(json_bool "$smoke_out" 8.cancelled)"

  if [[ "$start_id" != "job-1" || "$start_cmd" != "sim.solve" || "$start_study" != "macos-smoke-bar" || "$start_status" != "running" ]]; then
    echo "error: async solve start check failed (id='${start_id}', cmd='${start_cmd}', study='${start_study}', status='${start_status}')" >&2
    exit 1
  fi
  if [[ "$pre_id" != "$start_id" || "$pre_cmd" != "sim.solve" || "$pre_study" != "macos-smoke-bar" || "$pre_status" != "running" ]]; then
    echo "error: pre-cancel sim.status check failed (id='${pre_id}', cmd='${pre_cmd}', study='${pre_study}', status='${pre_status}')" >&2
    exit 1
  fi
  if json_has_key "$smoke_out" 5.result || json_has_key "$smoke_out" 5.error; then
    echo "error: running job unexpectedly carried result or error before cancel" >&2
    exit 1
  fi
  if [[ "$cancel1_id" != "$start_id" || "$cancel1_status" != "cancelled" || "$cancel1_flag" != "true" ]]; then
    echo "error: first sim.cancel check failed (id='${cancel1_id}', status='${cancel1_status}', cancelled='${cancel1_flag}')" >&2
    exit 1
  fi
  if [[ "$post_id" != "$start_id" || "$post_cmd" != "sim.solve" || "$post_study" != "macos-smoke-bar" || "$post_status" != "cancelled" ]]; then
    echo "error: post-cancel sim.status check failed (id='${post_id}', cmd='${post_cmd}', study='${post_study}', status='${post_status}')" >&2
    exit 1
  fi
  if json_has_key "$smoke_out" 7.result || json_has_key "$smoke_out" 7.error; then
    echo "error: cancelled job unexpectedly carried result or error after cancel" >&2
    exit 1
  fi
  if [[ "$cancel2_id" != "$start_id" || "$cancel2_status" != "cancelled" || "$cancel2_flag" != "false" ]]; then
    echo "error: repeat sim.cancel check failed (id='${cancel2_id}', status='${cancel2_status}', cancelled='${cancel2_flag}')" >&2
    exit 1
  fi

  local expected_summary="$expected_cache/results/$solve_hash/summary.json"
  if [[ ! -f "$expected_summary" ]]; then
    echo "error: solve did not write expected cached summary '$expected_summary'" >&2
    exit 1
  fi
  local summary_count
  summary_count="$(find "$expected_cache/results" -mindepth 2 -maxdepth 2 -name summary.json 2>/dev/null | /usr/bin/wc -l | /usr/bin/tr -d '[:space:]')"
  if [[ "$summary_count" != "1" ]]; then
    echo "error: expected exactly 1 cached summary.json (completed solve only, not cancelled solve), found ${summary_count}" >&2
    exit 1
  fi
  if [[ -e "$stock_support" ]]; then
    echo "error: solve touched stock SolidCraft support directory '$stock_support'" >&2
    exit 1
  fi
  echo "    real solve ok: u=${u} m, vm=${vm} Pa, rx=${rx} N, U=${energy} J, eq=${eq}; async ${start_id} cancel+status ok"
}

if [[ "$RUN_SMOKE" -eq 1 ]]; then
  echo "==> Running packaging-time macOS smoke check ($BUNDLE_KIND, isolated HOME)"
  SMOKE_HOME="$WORK_TMP/home"
  mkdir -p "$SMOKE_HOME"
  EXPECTED_SUPPORT="$SMOKE_HOME/Library/Application Support/SolidCraft-FEA"
  EXPECTED_CACHE="$EXPECTED_SUPPORT/cache"
  STOCK_SUPPORT="$SMOKE_HOME/Library/Application Support/SolidCraft"
  ERR_FILE="$WORK_TMP/smoke-ping.err"

  if [[ "$CLI_SMOKE_ONLY" -eq 0 ]]; then
    EXPECTED_APP_WORKER="$(canon_file "$APP_MACOS/fea-worker")"
    EXPECTED_TOP_WORKER="$(canon_file "$STAGED_WORKER")"

    # 1. Verify genuine GUI launcher entrypoint (without --cli, exercising --new-instance) and --cli entrypoint.
    if ! GUI_VER="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin "$APP_MACOS/solidcraft-fea-launcher" --version 2>"$ERR_FILE")"; then
      echo "error: GUI launcher --version failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    if [[ "$GUI_VER" != "solidcraft $APP_VERSION" ]]; then
      echo "error: expected GUI launcher --version 'solidcraft ${APP_VERSION}', got '${GUI_VER}'" >&2
      exit 1
    fi
    if ! CLI_VER="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin "$APP_MACOS/solidcraft-fea-launcher" --cli --version 2>"$ERR_FILE")"; then
      echo "error: launcher --cli --version failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    if [[ "$CLI_VER" != "solidcraft-cli $APP_VERSION" ]]; then
      echo "error: expected launcher --cli --version 'solidcraft-cli ${APP_VERSION}', got '${CLI_VER}'" >&2
      exit 1
    fi
    echo "    GUI + CLI argv entrypoints ok: '$GUI_VER' / '$CLI_VER'"

    # 2. Sibling discovery inside SolidCraft-FEA.app and top-level OUT_DIR without env overrides.
    if ! PING_APP="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin "$APP_MACOS/solidcraft" --cli exec sim.ping '{}' 2>"$ERR_FILE")"; then
      echo "error: bundled solidcraft --cli exec sim.ping failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    verify_ping_json "app-sibling" "$PING_APP" "$EXPECTED_APP_WORKER" "$EXPECTED_CACHE"

    if ! PING_TOP="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin "$STAGED_PRIMARY" --cli exec sim.ping '{}' 2>"$ERR_FILE")"; then
      echo "error: top-level solidcraft --cli exec sim.ping failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    verify_ping_json "top-level-sibling" "$PING_TOP" "$EXPECTED_TOP_WORKER" "$EXPECTED_CACHE"
    echo "    sibling discovery ok: $EXPECTED_APP_WORKER (rev $WORKER_REPORTED_REV, protocol $APP_PROTOCOL)"

    # 3. Launcher overrides pre-set env vars, isolates Application Support, and never touches stock SolidCraft.
    BOGUS_WORKER="$WORK_TMP/bogus-worker"
    BOGUS_CACHE="$WORK_TMP/bogus-cache"
    BOGUS_SETTINGS="$WORK_TMP/bogus-settings"
    if ! PING_LAUNCHER="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin \
      FX_FEA_WORKER_BIN="$BOGUS_WORKER" \
      FX_FEA_CACHE_DIR="$BOGUS_CACHE" \
      SOLIDCRAFT_SETTINGS_DIR="$BOGUS_SETTINGS" \
      "$APP_MACOS/solidcraft-fea-launcher" --cli exec sim.ping '{}' 2>"$ERR_FILE")"; then
      echo "error: launcher sim.ping failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    verify_ping_json "launcher" "$PING_LAUNCHER" "$EXPECTED_APP_WORKER" "$EXPECTED_CACHE"
    for sub in recovery control cache; do
      if [[ ! -d "$EXPECTED_SUPPORT/$sub" ]]; then
        echo "error: launcher did not create isolated directory '$EXPECTED_SUPPORT/$sub'" >&2
        exit 1
      fi
    done
    for bogus in "$BOGUS_CACHE" "$BOGUS_SETTINGS"; do
      if [[ -e "$bogus" ]]; then
        echo "error: launcher failed to override pre-set environment path '$bogus'" >&2
        exit 1
      fi
    done
    if [[ -e "$STOCK_SUPPORT" ]]; then
      echo "error: bundle touched stock SolidCraft support directory '$STOCK_SUPPORT'" >&2
      exit 1
    fi
    echo "    CLI launcher directories and worker/cache override ok: $EXPECTED_SUPPORT"

    # 4. Real CAD -> FEA axial bar solve + explicit async job_id & cancellation through bundled launcher.
    run_solve_and_cancel_smoke "$SMOKE_HOME" "$EXPECTED_CACHE" "$STOCK_SUPPORT" \
      "$APP_MACOS/solidcraft-fea-launcher" --cli
  else
    EXPECTED_TOP_WORKER="$(canon_file "$STAGED_WORKER")"

    # 1. Verify direct solidcraft-cli and solidcraft-cli --cli version & sibling discovery.
    if ! CLI_VER_DIRECT="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin "$STAGED_PRIMARY" --version 2>"$ERR_FILE")"; then
      echo "error: solidcraft-cli --version failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    if ! CLI_VER_FLAG="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin "$STAGED_PRIMARY" --cli --version 2>"$ERR_FILE")"; then
      echo "error: solidcraft-cli --cli --version failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    if [[ "$CLI_VER_DIRECT" != "solidcraft-cli $APP_VERSION" || "$CLI_VER_FLAG" != "solidcraft-cli $APP_VERSION" ]]; then
      echo "error: unexpected solidcraft-cli --version outputs ('${CLI_VER_DIRECT}', '${CLI_VER_FLAG}')" >&2
      exit 1
    fi
    if ! PING_DIRECT="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin "$STAGED_PRIMARY" exec sim.ping '{}' 2>"$ERR_FILE")"; then
      echo "error: solidcraft-cli exec sim.ping failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    verify_ping_json "cli-direct" "$PING_DIRECT" "$EXPECTED_TOP_WORKER" "$EXPECTED_CACHE"

    if ! PING_FLAG="$(env -i HOME="$SMOKE_HOME" PATH=/usr/bin:/bin "$STAGED_PRIMARY" --cli exec sim.ping '{}' 2>"$ERR_FILE")"; then
      echo "error: solidcraft-cli --cli exec sim.ping failed: $(cat "$ERR_FILE")" >&2
      exit 1
    fi
    verify_ping_json "cli-with-flag" "$PING_FLAG" "$EXPECTED_TOP_WORKER" "$EXPECTED_CACHE"
    if [[ -e "$STOCK_SUPPORT" ]]; then
      echo "error: CLI smoke touched stock SolidCraft support directory '$STOCK_SUPPORT'" >&2
      exit 1
    fi
    echo "    CLI sibling discovery ok (direct and --cli): $EXPECTED_TOP_WORKER (rev $WORKER_REPORTED_REV, protocol $APP_PROTOCOL)"

    # 2. Real CAD -> FEA axial bar solve + explicit async job_id & cancellation through solidcraft-cli.
    run_solve_and_cancel_smoke "$SMOKE_HOME" "$EXPECTED_CACHE" "$STOCK_SUPPORT" \
      "$STAGED_PRIMARY"
  fi
  if [[ -e "$SMOKE_HOME/Library/Caches/SolidCraft" ]]; then
    echo "error: smoke check touched stock SolidCraft cache" >&2
    exit 1
  fi
else
  echo "==> Skipping packaging-time smoke check (--skip-smoke)"
fi

APP_SUPPORT="\$HOME/Library/Application Support/SolidCraft-FEA"
if [[ "$CLI_SMOKE_ONLY" -eq 0 ]]; then
  cat <<EOF

SolidCraft-FEA bundle ready in $OUT_DIR:
  SolidCraft-FEA.app  (double-click it, or: open "$APP_BUNDLE")
  solidcraft          (GUI app)
  fea-worker          (solver, found next to the app; protocol $WORKER_PROTOCOL)
  BUNDLE-INFO.txt     (recorded revisions and pin status: $WORKER_PIN_OVERRIDE)

The .app keeps its settings, recovery files, control channel and FEA cache in
  $APP_SUPPORT
and always uses the fea-worker inside it.

Launch with isolated settings and cache (FX_FEA_WORKER_BIN pins this bundle's worker over any
value already set in your shell):
  FX_FEA_MACOS=1 SOLIDCRAFT_SETTINGS_DIR="$APP_SUPPORT" SOLIDCRAFT_RECOVERY_DIR="$APP_SUPPORT/recovery" \\
  SOLIDCRAFT_CONTROL_DIR="$APP_SUPPORT/control" FX_FEA_CACHE_DIR="$APP_SUPPORT/cache" \\
  FX_FEA_WORKER_BIN="$OUT_DIR/fea-worker" \\
  "$OUT_DIR/solidcraft" --new-instance
EOF
else
  cat <<EOF

SolidCraft-FEA CLI-only smoke bundle ready in $OUT_DIR (no SolidCraft-FEA.app):
  solidcraft-cli      (headless CLI)
  fea-worker          (solver, found next to solidcraft-cli; protocol $WORKER_PROTOCOL)
  BUNDLE-INFO.txt     (recorded revisions and pin status: $WORKER_PIN_OVERRIDE)
EOF
fi
