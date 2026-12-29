#!/usr/bin/env bash
# Local macOS CI runner for the SolidCraft FEA fork.
#
# Usage: scripts/fx-local-ci.sh [OPTIONS]
#   --focused                development check only, FEA libraries and six short CAD tests
#   --quick                  skip CLI build, command label check, replays and CLI smoke check
#   --full                   default checks plus solidcraft-ui-egui lib clippy and full
#                            SolidCraft-FEA.app bundle (dist/SolidCraft-FEA/SolidCraft-FEA.app)
#   --jobs N                 Cargo build jobs (default: CARGO_BUILD_JOBS or 4)
#   --worker-dir PATH        path to fea-worker checkout (default: ../fea-worker)
#   --allow-unpinned-worker  allow fea-worker HEAD/worktree/binary rev mismatch against
#                            crates/fx-engine-fea/fea-worker.rev (warning only)
#   --skip-replay            skip the FEA and flow replays (explicit opt-out)
#   --skip-smoke             skip scripts/bundle-fea-macos.sh --cli-smoke-only check
#   --install-hook           install .git/hooks/pre-push calling scripts/fx-local-ci.sh --quick
#                            and exit
#   -h, --help               show this help message and exit
set -euo pipefail

ROOT="$(cd -P "$(dirname "$0")/.." && pwd)"
MODE="default"
JOBS="${CARGO_BUILD_JOBS:-4}"
WORKER_DIR_ARG=""
ALLOW_UNPINNED_WORKER=0
SKIP_REPLAY=0
SKIP_SMOKE=0
INSTALL_HOOK=0

WORK_TMP=""
TOTAL_START=$SECONDS
STEP_NAMES=()
STEP_STATUSES=()
STEP_DURATIONS=()
CURRENT_STEP=""
CURRENT_STEP_START=0
SUMMARY_PRINTED=0

usage() {
  sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
  echo "FEA tests default to up to three concurrent cases and two threads per solver."
  echo "Set RUST_TEST_THREADS and FIELDCRAFT_THREADS to override. Other test groups default to one thread."
  echo "macOS requires 100 GiB free plus 40 GiB for builds."
  echo "See docs/fork-merge-runbook.md for overrides."
}

canon_dir() {
  (cd -P "$1" && pwd)
}

print_summary() {
  local total_elapsed=$((SECONDS - TOTAL_START))
  local i count="${#STEP_NAMES[@]}"
  SUMMARY_PRINTED=1
  echo ""
  echo "================ SolidCraft FEA Local CI Summary ================"
  printf "%-6s %7s  %s\n" "STATUS" "TIME" "STEP"
  printf "%-6s %7s  %s\n" "------" "-------" "----"
  i=0
  while [[ "$i" -lt "$count" ]]; do
    printf "%-6s %6ss  %s\n" "${STEP_STATUSES[$i]}" "${STEP_DURATIONS[$i]}" "${STEP_NAMES[$i]}"
    i=$((i + 1))
  done
  printf "%-6s %7s  %s\n" "------" "-------" "----"
  printf "%-6s %6ss  %s\n" "TOTAL" "$total_elapsed" "mode=$MODE jobs=$JOBS"
  echo "================================================================="
}

on_exit() {
  local rc=$?
  if [[ -n "${WORK_TMP:-}" && -d "$WORK_TMP" ]]; then
    rm -rf "$WORK_TMP"
  fi
  if [[ "$SUMMARY_PRINTED" -eq 0 && ( "${#STEP_NAMES[@]}" -gt 0 || -n "$CURRENT_STEP" ) ]]; then
    if [[ "$rc" -ne 0 && -n "$CURRENT_STEP" ]]; then
      STEP_NAMES+=("$CURRENT_STEP")
      STEP_STATUSES+=("FAIL")
      STEP_DURATIONS+=("$((SECONDS - CURRENT_STEP_START))")
    fi
    print_summary
  fi
  exit "$rc"
}
trap on_exit EXIT

record_skip() {
  local label="$1" reason="$2"
  echo "==> SKIP: $label ($reason)"
  STEP_NAMES+=("$label ($reason)")
  STEP_STATUSES+=("SKIP")
  STEP_DURATIONS+=("0")
}

# Check the containing filesystem even on a fresh checkout without target/.
check_space() {
  local path="$1" growth="$2" available
  local required=$((RESERVE_GIB + growth))
  if (( required == 0 )); then return; fi
  while [[ ! -e "$path" ]]; do
    if [[ -L "$path" ]]; then
      echo "error: broken output symlink: $path" >&2
      return 1
    fi
    path="$(dirname "$path")"
  done
  if ! available="$(LC_ALL=C df -Pk "$path" | awk 'NR == 2 {print $4}')" ||
     ! [[ "$available" =~ ^[0-9]+$ ]]; then
    echo "error: cannot determine available disk space at $path" >&2
    return 1
  fi
  if (( available < required * 1048576 )); then
    echo "error: $path has $((available / 1048576)) GiB free, need $required GiB ($RESERVE_GIB reserve + $growth growth)" >&2
    return 1
  fi
}

check_build_space() {
  check_space "$APP_TARGET" "$GROWTH_GIB"
  check_space "${TMPDIR:-/tmp}" 0
}

run_step() {
  local label="$1" fn="$2"
  local step_num=$(( ${#STEP_NAMES[@]} + 1 ))
  echo ""
  echo "==> [$step_num] $label"
  CURRENT_STEP="$label"
  CURRENT_STEP_START=$SECONDS
  check_space "$WORK_TMP" 0
  case "$fn" in
    step_repo_checks|step_clippy_*|step_wasm_check|step_tests|step_build_cli)
      check_build_space ;;
    step_full_macos_bundle)
      check_build_space
      check_space "$WORKER_DIR/target" "$GROWTH_GIB"
      check_space "$ROOT/dist" "$GROWTH_GIB" ;;
  esac
  "$fn"
  local elapsed=$((SECONDS - CURRENT_STEP_START))
  CURRENT_STEP=""
  STEP_NAMES+=("$label")
  STEP_STATUSES+=("PASS")
  STEP_DURATIONS+=("$elapsed")
  echo "    done (${elapsed}s)"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --focused|--quick|--full)
      if [[ "$MODE" != "default" && "$MODE" != "${1#--}" ]]; then
        echo "error: choose only one of --focused, --quick and --full" >&2
        exit 2
      fi
      MODE="${1#--}"
      shift
      ;;
    --jobs)
      JOBS="${2:?--jobs requires a positive integer}"
      shift 2
      ;;
    --worker-dir)
      WORKER_DIR_ARG="${2:?--worker-dir requires a directory path}"
      shift 2
      ;;
    --allow-unpinned-worker)
      ALLOW_UNPINNED_WORKER=1
      shift
      ;;
    --skip-replay)
      SKIP_REPLAY=1
      shift
      ;;
    --skip-smoke)
      SKIP_SMOKE=1
      shift
      ;;
    --install-hook)
      INSTALL_HOOK=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option '$1' (run with --help)" >&2
      exit 2
      ;;
  esac
done

if ! [[ "$JOBS" =~ ^[1-9][0-9]*$ ]]; then
  echo "error: --jobs must be a positive integer, got '$JOBS'" >&2
  exit 2
fi

install_pre_push_hook() {
  local hook_path hook_dir marker
  marker="# installed-by: scripts/fx-local-ci.sh"
  hook_path="$(git -C "$ROOT" rev-parse --git-path hooks/pre-push)"
  if [[ "$hook_path" != /* ]]; then
    hook_path="$ROOT/$hook_path"
  fi
  hook_dir="$(dirname "$hook_path")"
  mkdir -p "$hook_dir"

  if [[ -e "$hook_path" ]] && ! /usr/bin/grep -qF "$marker" "$hook_path" 2>/dev/null; then
    echo "error: refusing to overwrite existing pre-push hook not managed by fx-local-ci.sh: $hook_path" >&2
    echo "  Remove or back up '$hook_path' first, or call scripts/fx-local-ci.sh --quick from it manually." >&2
    exit 1
  fi

  cat >"$hook_path" <<'HOOK'
#!/usr/bin/env bash
# installed-by: scripts/fx-local-ci.sh
set -euo pipefail
ROOT="$(git rev-parse --show-toplevel)"
exec "$ROOT/scripts/fx-local-ci.sh" --quick
HOOK
  chmod 755 "$hook_path"
  echo "Installed pre-push hook: $hook_path (runs scripts/fx-local-ci.sh --quick)"
}

if [[ "$INSTALL_HOOK" -eq 1 ]]; then
  install_pre_push_hook
  exit 0
fi

# Nested Cargo commands (including bundling) and test runners have separate limits.
export CARGO_BUILD_JOBS="$JOBS"
export SOLIDCRAFT_TEST_JOBS="${SOLIDCRAFT_TEST_JOBS:-1}"
# Real-worker tests have their own three-lane limiter. Let them use it while leaving
# other test groups serial. A caller's limits always win, including a single-job run.
fea_lanes=3
if (( JOBS < fea_lanes )); then fea_lanes="$JOBS"; fi
fea_lanes="${RUST_TEST_THREADS:-$fea_lanes}"
fea_solver_threads=2
if (( JOBS == 1 )); then fea_solver_threads=1; fi
fea_solver_threads="${FIELDCRAFT_THREADS:-$fea_solver_threads}"
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-1}"
export ACTION_MATRIX_JOBS="${ACTION_MATRIX_JOBS:-1}"
export RAYON_NUM_THREADS="${RAYON_NUM_THREADS:-1}"

RESERVE_GIB=0
GROWTH_GIB=0
if [[ "$(uname -s)" == Darwin ]]; then
  RESERVE_GIB=100
  GROWTH_GIB=40
fi
RESERVE_GIB="${FX_CI_RESERVE_GIB:-$RESERVE_GIB}"
GROWTH_GIB="${FX_CI_BUILD_GIB:-$GROWTH_GIB}"
for amount in "$RESERVE_GIB" "$GROWTH_GIB"; do
  if ! [[ "$amount" =~ ^(0|[1-9][0-9]{0,6})$ ]]; then
    echo "error: FX_CI_RESERVE_GIB and FX_CI_BUILD_GIB must be whole GiB (0..9999999)" >&2
    exit 2
  fi
done
APP_TARGET="${CARGO_TARGET_DIR:-target}"
if [[ "$APP_TARGET" != /* ]]; then APP_TARGET="$ROOT/$APP_TARGET"; fi

if [[ -n "$WORKER_DIR_ARG" ]]; then
  if [[ ! -d "$WORKER_DIR_ARG" ]]; then
    echo "error: --worker-dir does not exist: $WORKER_DIR_ARG" >&2
    exit 1
  fi
  WORKER_DIR="$(canon_dir "$WORKER_DIR_ARG")"
else
  if [[ ! -d "$ROOT/../fea-worker" ]]; then
    echo "error: default fea-worker checkout not found at $ROOT/../fea-worker (pass --worker-dir)" >&2
    exit 1
  fi
  WORKER_DIR="$(canon_dir "$ROOT/../fea-worker")"
fi
WORKER_BIN="$WORKER_DIR/target/release/fea-worker"

ALLOW_UNPINNED_FLAG=()
if [[ "$ALLOW_UNPINNED_WORKER" -eq 1 ]]; then
  ALLOW_UNPINNED_FLAG=(--allow-unpinned-worker)
fi

WORK_TMP="$(canon_dir "$(mktemp -d /tmp/solidcraft-fx-local-ci.XXXXXX)")"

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

json_int() {
  local json="$1" key="$2" root
  root="$(json_xml_root "$json" "$key")"
  printf '%s\n' "$root" | /usr/bin/sed -n 's/^<integer>\([-+]*[0-9][0-9]*\)<\/integer>$/\1/p'
}

step_seam_and_linters() {
  (
    cd "$ROOT"
    ./scripts/check-seam-ledger.sh upstream/main
  )

  local fork_scripts=()
  local s
  for s in \
    "$ROOT/scripts/check-seam-ledger.sh" \
    "$ROOT/scripts/run-fea-dev.sh" \
    "$ROOT/scripts/bundle-fea-macos.sh"; do
    if [[ -f "$s" ]]; then
      fork_scripts+=("$s")
    fi
  done
  for s in "$ROOT"/scripts/fx-*.sh; do
    if [[ -f "$s" ]]; then
      fork_scripts+=("$s")
    fi
  done

  if [[ "${#fork_scripts[@]}" -gt 0 ]]; then
    echo "    bash -n on ${#fork_scripts[@]} fork script(s)"
    for s in "${fork_scripts[@]}"; do
      /bin/bash -n "$s"
    done
    if command -v shellcheck >/dev/null 2>&1; then
      echo "    shellcheck on ${#fork_scripts[@]} fork script(s)"
      shellcheck "${fork_scripts[@]}"
    else
      echo "    NOTE: shellcheck not found in PATH; skipping shellcheck"
    fi
  fi

  python3 "$ROOT/scripts/fx-build-cache-test.py"

  local fx_workflows=()
  local w
  for w in "$ROOT"/.github/workflows/fx-*.yml; do
    if [[ -f "$w" ]]; then
      fx_workflows+=("$w")
    fi
  done
  if [[ "${#fx_workflows[@]}" -gt 0 ]]; then
    if command -v actionlint >/dev/null 2>&1; then
      echo "    actionlint on ${#fx_workflows[@]} fork workflow(s)"
      actionlint "${fx_workflows[@]}"
    else
      echo "    NOTE: actionlint not found in PATH; skipping actionlint"
    fi
  fi
}

step_worker_parity_and_fixtures() {
  local pin_file="$ROOT/crates/fx-engine-fea/fea-worker.rev"
  if [[ ! -f "$pin_file" ]]; then
    echo "error: worker pin file missing: $pin_file" >&2
    exit 1
  fi
  if [[ ! -f "$WORKER_DIR/Cargo.toml" ]]; then
    echo "error: fea-worker Cargo.toml not found under $WORKER_DIR" >&2
    exit 1
  fi

  local pin_lines pin_count pinned_rev
  pin_lines="$(/usr/bin/grep -Ev '^[[:space:]]*(#|$)' "$pin_file" || true)"
  pin_count="$(printf '%s\n' "$pin_lines" | /usr/bin/sed '/^$/d' | /usr/bin/wc -l | /usr/bin/tr -d '[:space:]')"
  if [[ "$pin_count" != "1" ]]; then
    echo "error: expected exactly 1 non-comment SHA line in $pin_file, found $pin_count" >&2
    exit 1
  fi
  pinned_rev="$(printf '%s' "$pin_lines" | /usr/bin/sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
  if ! [[ "$pinned_rev" =~ ^[0-9a-f]{40}$ ]]; then
    echo "error: expected 40-char lowercase hex SHA in $pin_file, found '$pinned_rev'" >&2
    exit 1
  fi

  local worker_git_rev worker_worktree worker_status
  if [[ "$(git -C "$WORKER_DIR" rev-parse --is-inside-work-tree 2>/dev/null || true)" == "true" ]]; then
    worker_git_rev="$(git -C "$WORKER_DIR" rev-parse --verify HEAD 2>/dev/null || echo unknown)"
    if worker_status="$(git -C "$WORKER_DIR" status --porcelain 2>/dev/null)"; then
      if [[ -n "$worker_status" ]]; then
        worker_worktree="dirty"
      else
        worker_worktree="clean"
      fi
    else
      worker_worktree="git-status-failed"
    fi
  else
    worker_git_rev="not-a-git-repo"
    worker_worktree="not-a-git-repo"
  fi

  if [[ ! -x "$WORKER_BIN" ]]; then
    echo "error: release fea-worker binary missing or not executable: $WORKER_BIN" >&2
    echo "  Build it with: cargo build --locked --release --manifest-path \"$WORKER_DIR/Cargo.toml\" --bin fea-worker" >&2
    exit 1
  fi

  local app_protocol worker_err worker_info worker_proto worker_version worker_reported_rev worker_fc_rev
  app_protocol="$(/usr/bin/sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9][0-9]*\);.*/\1/p' "$ROOT/crates/fx-fea-types/src/lib.rs" | /usr/bin/head -n 1)"
  worker_err="$WORK_TMP/worker-version.err"
  if ! worker_info="$("$WORKER_BIN" version --json 2>"$worker_err")"; then
    echo "error: '$WORKER_BIN version --json' failed: $(cat "$worker_err")" >&2
    exit 1
  fi
  worker_proto="$(json_int "$worker_info" protocol_version)"
  worker_version="$(json_string "$worker_info" worker_version)"
  worker_reported_rev="$(json_string "$worker_info" worker_git_rev)"
  worker_fc_rev="$(json_string "$worker_info" fieldcraft_rev)"

  if [[ -z "$app_protocol" || -z "$worker_proto" || -z "$worker_version" || -z "$worker_fc_rev" ]]; then
    echo "error: could not parse worker version JSON: $worker_info" >&2
    exit 1
  fi
  if [[ "$app_protocol" != "$worker_proto" ]]; then
    echo "error: protocol mismatch: app speaks $app_protocol, worker speaks $worker_proto" >&2
    exit 1
  fi

  echo "    pin:      $pinned_rev"
  echo "    checkout: $worker_git_rev ($worker_worktree) [$WORKER_DIR]"
  echo "    binary:   v$worker_version rev=${worker_reported_rev:-unknown} proto=$worker_proto fieldcraft=$worker_fc_rev"

  local mismatches=()
  if [[ "$worker_git_rev" != "$pinned_rev" ]]; then
    mismatches+=("HEAD $worker_git_rev != pin $pinned_rev")
  fi
  if [[ "$worker_worktree" != "clean" ]]; then
    mismatches+=("worktree is $worker_worktree")
  fi
  if ! [[ "$worker_reported_rev" =~ ^[0-9a-f]{8,40}$ ]]; then
    mismatches+=("binary rev '${worker_reported_rev}' is not 8..40 lowercase hex chars")
  else
    local rev_len="${#worker_reported_rev}"
    if [[ "${pinned_rev:0:$rev_len}" != "$worker_reported_rev" ]]; then
      mismatches+=("binary rev '$worker_reported_rev' != pin $pinned_rev")
    elif [[ "$worker_git_rev" =~ ^[0-9a-f]{40}$ && "${worker_git_rev:0:$rev_len}" != "$worker_reported_rev" ]]; then
      mismatches+=("binary rev '$worker_reported_rev' != checkout $worker_git_rev")
    fi
  fi

  if [[ "${#mismatches[@]}" -gt 0 ]]; then
    local summary="${mismatches[0]}"
    local m
    if [[ "${#mismatches[@]}" -gt 1 ]]; then
      for m in "${mismatches[@]:1}"; do
        summary="${summary}; ${m}"
      done
    fi
    if [[ "$ALLOW_UNPINNED_WORKER" -eq 0 ]]; then
      echo "error: fea-worker pin parity failed ($summary)" >&2
      echo "  Match pin: git -C \"$WORKER_DIR\" checkout \"$pinned_rev\" && cargo build --locked --release --manifest-path \"$WORKER_DIR/Cargo.toml\" --bin fea-worker" >&2
      echo "  Or override locally with --allow-unpinned-worker." >&2
      exit 1
    fi
    echo "    WARNING: --allow-unpinned-worker ($summary)" >&2
  else
    echo "    worker pin parity: OK"
  fi

  echo "    checking cross-repo wire fixtures"
  diff -ru "$WORKER_DIR/crates/fx-sim-wire/tests/fixtures" "$ROOT/crates/fx-fea-types/tests/fixtures"
  echo "    wire fixtures: identical"
}

step_repo_checks() {
  (
    cd "$ROOT"
    cargo xtask layers
    cargo xtask lists
    cargo xtask i18n --check --no-registry
    cargo xtask licences --check
    cargo xtask skills
  )
}

is_in_list() {
  local needle="$1"
  shift
  local item
  for item in "$@"; do
    if [[ "$item" == "$needle" ]]; then
      return 0
    fi
  done
  return 1
}

step_rustfmt_check() {
  # Collect locally changed or unpushed FEA Rust files so we strictly fail on any
  # formatting regression we introduce, while formatting each file individually via stdin
  # (avoiding `rustfmt crates/fx-ui-fea/src/lib.rs` recursing into untouched `glyphs.rs`).
  local ref_base=""
  if git -C "$ROOT" rev-parse --verify -q '@{upstream}' >/dev/null 2>&1; then
    ref_base='@{upstream}'
  elif git -C "$ROOT" rev-parse --verify -q 'origin/main' >/dev/null 2>&1; then
    ref_base='origin/main'
  fi

  local changed_raw
  changed_raw="$(
    {
      if [[ -n "$ref_base" ]]; then
        git -C "$ROOT" diff --name-only "$ref_base"..HEAD
      fi
      git -C "$ROOT" diff --name-only
      git -C "$ROOT" diff --name-only --cached
      git -C "$ROOT" ls-files --others --exclude-standard
    } | /usr/bin/sed '/^$/d' | /usr/bin/sort -u
  )"

  local changed_rs=()
  local f
  while IFS= read -r f; do
    [[ -z "$f" ]] && continue
    case "$f" in
      crates/fx-*/*.rs|crates/ui-egui/src/fx_fea_hook.rs)
        if [[ -f "$ROOT/$f" ]]; then
          changed_rs+=("$f")
        fi
        ;;
    esac
  done <<< "$changed_raw"

  local all_fx_rs=()
  while IFS= read -r f; do
    [[ -z "$f" ]] && continue
    all_fx_rs+=("$f")
  done < <(cd "$ROOT" && find crates/fx-* -type f -name '*.rs' | /usr/bin/sort)

  if is_in_list "crates/ui-egui/src/fx_fea_hook.rs" ${changed_rs[@]+"${changed_rs[@]}"}; then
    all_fx_rs+=("crates/ui-egui/src/fx_fea_hook.rs")
  fi

  local fmt_out="$WORK_TMP/rustfmt.out"
  local failed_changed=()
  local drifted_untouched=()

  for f in "${all_fx_rs[@]}"; do
    if ! rustfmt --edition 2024 --config-path "$ROOT/rustfmt.toml" < "$ROOT/$f" > "$fmt_out"; then
      echo "error: rustfmt failed on $f" >&2
      exit 1
    fi
    if ! diff -q "$ROOT/$f" "$fmt_out" >/dev/null 2>&1; then
      if is_in_list "$f" ${changed_rs[@]+"${changed_rs[@]}"}; then
        failed_changed+=("$f")
        diff -u --label "$f" --label "$f (rustfmt)" "$ROOT/$f" "$fmt_out" || true
      else
        drifted_untouched+=("$f")
      fi
    fi
  done

  if [[ "${#drifted_untouched[@]}" -gt 0 ]]; then
    echo "    NOTE: ${#drifted_untouched[@]} untouched FEA file(s) have pre-existing rustfmt drift (not failing):"
    for f in "${drifted_untouched[@]}"; do
      echo "      - $f"
    done
  fi

  if [[ "${#failed_changed[@]}" -gt 0 ]]; then
    echo "error: ${#failed_changed[@]} modified FEA Rust file(s) failed rustfmt --edition 2024 check:" >&2
    for f in "${failed_changed[@]}"; do
      echo "  - $f" >&2
    done
    exit 1
  fi

  echo "    checked ${#all_fx_rs[@]} FEA Rust file(s) (${#changed_rs[@]} locally modified)"
}

step_clippy_fea() {
  (
    cd "$ROOT"
    cargo clippy --locked --offline -j "$JOBS" \
      -p fx-fea-types -p fx-fea-exchange -p fx-engine-fea -p fx-ui-fea \
      --all-targets -- -D warnings
  )
}

step_wasm_check() {
  (
    cd "$ROOT"
    cargo check --locked --offline -j "$JOBS" \
      -p fx-fea-types -p fx-fea-exchange -p fx-engine-fea -p fx-ui-fea \
      --target wasm32-unknown-unknown
  )
}

step_tests() {
  (
    cd "$ROOT"
    export RUST_MIN_STACK=8388608
    export FX_FEA_WORKER_BIN="$WORKER_BIN"
    echo "FEA test threads=$fea_lanes, solver threads per worker=$fea_solver_threads"
    # Both focused commands share Cargo's package selection and dependency features.
    local fea_tests=(
      env RUST_TEST_THREADS="$fea_lanes" FIELDCRAFT_THREADS="$fea_solver_threads"
      cargo test --locked --offline -j "$JOBS"
      -p fx-fea-types -p fx-fea-exchange -p fx-engine-fea -p fx-ui-fea -p solidcraft-engine-app
    )
    if [[ "$MODE" == "focused" ]]; then
      local cases=(
        cad_to_worker_axial_bar_exact_gate
        cad_to_worker_round_cantilever_with_automatic_mesh
        phase2d_axial_bar_mesh_study_converges_and_exports_a_vtu_and_report
        phase2d_plate_hole_converges_and_sharp_l_bracket_flags_singularity_with_sf_withheld
        an_alloy_change_prevents_a_green_fatigue_verdict_on_fresh_and_cached_results
        a_fatigue_life_that_its_loads_or_mesh_make_doubtful_is_reported
      )
      "${fea_tests[@]}" --lib -- --quiet
      check_build_space
      # A renamed or ignored case must fail this check. Libtest exits successfully
      # even if a filter matches zero tests.
      "${fea_tests[@]}" --test end_to_end -- --exact "${cases[@]}" \
        | tee "$WORK_TMP/focused.log"
      if ! grep -Fq "test result: ok. ${#cases[@]} passed; 0 failed; 0 ignored;" "$WORK_TMP/focused.log"; then
        echo "error: expected all ${#cases[@]} focused CAD tests to run and pass" >&2
        exit 1
      fi
      exit 0
    fi
    "${fea_tests[@]}"
    # Share one dependency graph across the seam tests. Libtest matches any
    # filter after --, so fx_fea covers the hook as well as other FEA tests.
    check_build_space
    # As on the hosted seam job, leave the large UI test binary unoptimised.
    # Dependencies and all production binaries keep their usual optimisation.
    cargo test --locked --offline -j "$JOBS" --config 'profile.test.package.solidcraft-ui-egui.opt-level=0' \
      -p solidcraft-ui-egui -p solidcraft-engine -p solidcraft-viewport -p solidcraft-viewport-gpu --lib -- \
      fx_fea workspace::tests command_help::tests sim_study_list_is_read_on_a_copy \
      colour_tokens_tests::analysis_shader_colours_come_from_the_uniform \
      copy_read_audit_tests::every_reading_runs_on_a_copy_or_says_why_it_stays_on_the_window \
      every_preferences_setting_has_a_tooltip preview_modifier_filter_and_help_remain_editable \
      update::tests::a_running_mcp_server_holding_the_installation_is_closed_and_a_window_is_left_alone \
      macos_fea_launchers_isolate_engine_data_and_cache \
      scalar_palette_shader_ids_and_stops_round_trip_cleanly \
      scalar_field_uniform_carries_palette_colours_and_shader_has_no_colour_literals \
      shader_is_valid the_uniform_matches_the_shader_layout opengl_fragment_shaders_omit_invariant_frag_coord
  )
}

step_build_cli() {
  (
    cd "$ROOT"
    cargo build --locked --offline -j "$JOBS" -p solidcraft-cli
    cargo xtask i18n --check --cli "$APP_TARGET/debug/solidcraft-cli"
  )
}

step_replay_harness() {
  local harness="$ROOT/scripts/fx-fea-replay/verify_fea_fixes.py"
  if [[ ! -f "$harness" ]]; then
    echo "error: replay harness missing: $harness" >&2
    echo "  It is tracked in git; restore it (git checkout -- scripts/fx-fea-replay) or pass --skip-replay." >&2
    exit 1
  fi
  local replay_json="$WORK_TMP/verify_fea_fixes.json"
  python3 "$harness" \
    --cli "$APP_TARGET/debug/solidcraft-cli" \
    --solver "$WORKER_BIN" \
    --json-out "$replay_json"
}

step_flow_examples() {
  local examples="$ROOT/scripts/fx-fea-replay/flow_examples.py"
  local cli="$APP_TARGET/debug/solidcraft-cli"
  python3 "$examples" --cli "$cli" --inspect
  python3 "$examples" --cli "$cli" --worker "$WORKER_BIN" --threads 1 --limits
}

step_cli_smoke() {
  local tmp_out="$WORK_TMP/cli-smoke-out"
  mkdir -p "$tmp_out"
  (
    cd "$ROOT"
    ./scripts/bundle-fea-macos.sh \
      --cli-smoke-only \
      --worker-dir "$WORKER_DIR" \
      --out "$tmp_out" \
      --cli-bin "$APP_TARGET/debug/solidcraft-cli" \
      --worker-bin "$WORKER_BIN" \
      --skip-self-test \
      ${ALLOW_UNPINNED_FLAG[@]+"${ALLOW_UNPINNED_FLAG[@]}"}
  )
  rm -rf "$tmp_out"
}

step_clippy_ui_egui() {
  (
    cd "$ROOT"
    cargo clippy --locked --offline -j "$JOBS" \
      -p solidcraft-ui-egui --lib -- -D warnings
  )
}

step_clear_old_builds() {
  python3 "$ROOT/scripts/fx-build-cache.py" --clean --target "$APP_TARGET"
}

step_full_macos_bundle() {
  (
    cd "$ROOT"
    ./scripts/bundle-fea-macos.sh \
      --worker-dir "$WORKER_DIR" \
      ${ALLOW_UNPINNED_FLAG[@]+"${ALLOW_UNPINNED_FLAG[@]}"}
  )
}

echo "SolidCraft FEA local CI (mode=$MODE, jobs=$JOBS, worker=$WORKER_DIR)"

echo "Test binaries=$SOLIDCRAFT_TEST_JOBS threads=$RUST_TEST_THREADS Rayon=$RAYON_NUM_THREADS disk reserve=${RESERVE_GIB}GiB build allowance=${GROWTH_GIB}GiB"
if [[ "$MODE" == "focused" ]]; then
  echo "Development check only. Use the default run for integration, UI, replay and packaging checks."
  run_step "Worker pin parity & wire fixture diff" step_worker_parity_and_fixtures
  run_step "FEA libraries and six CAD tests" step_tests
  print_summary
  exit 0
fi

run_step "Seam ledger & script/workflow linters" step_seam_and_linters
run_step "Clear old build setups" step_clear_old_builds
run_step "Worker pin parity & wire fixture diff" step_worker_parity_and_fixtures
run_step "Repo checks (layers, lists, translations, licences, skills)" step_repo_checks
run_step "Rustfmt check (FEA crates)" step_rustfmt_check
run_step "Clippy (fx-* crates, all targets)" step_clippy_fea
run_step "Wasm32 check (fx-* crates)" step_wasm_check
run_step "Tests (fx-*, engine-app, UI, launcher and viewport seams)" step_tests

if [[ "$MODE" != "quick" ]]; then
  run_step "Build solidcraft-cli and check command labels" step_build_cli

  # A missing harness is a failure here (step_replay_harness exits 1), never a silent skip.
  if [[ "$SKIP_REPLAY" -eq 1 ]]; then
    record_skip "Replay harness (verify_fea_fixes.py)" "--skip-replay"
    record_skip "CFD designs and resolution limits" "--skip-replay"
  else
    run_step "Replay harness (verify_fea_fixes.py)" step_replay_harness
    run_step "CFD designs and resolution limits" step_flow_examples
  fi

  if [[ "$SKIP_SMOKE" -eq 1 ]]; then
    record_skip "macOS CLI bundle smoke" "--skip-smoke"
  else
    run_step "macOS CLI bundle smoke" step_cli_smoke
  fi
else
  record_skip "Build solidcraft-cli and check command labels" "--quick"
  record_skip "Replay harness (verify_fea_fixes.py)" "--quick"
  record_skip "CFD designs and resolution limits" "--quick"
  record_skip "macOS CLI bundle smoke" "--quick"
fi

if [[ "$MODE" == "full" ]]; then
  run_step "Clippy (solidcraft-ui-egui --lib)" step_clippy_ui_egui
  run_step "Full macOS SolidCraft-FEA.app bundle" step_full_macos_bundle
fi

print_summary
