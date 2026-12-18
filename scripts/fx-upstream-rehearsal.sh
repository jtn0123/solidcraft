#!/usr/bin/env bash
# Rehearse merging upstream SolidCraft into a disposable detached git worktree under /tmp.
# Never modifies the main checkout, branches, or remotes.
#
# Usage: scripts/fx-upstream-rehearsal.sh [OPTIONS]
#   --upstream-ref REF   upstream ref to rehearse merging (default: upstream/main)
#   --no-fetch           skip fetching from the upstream remote before merging
#   --keep-worktree      retain the disposable /tmp worktree after exit for inspection
#   -h, --help           show this help message and exit
set -euo pipefail

ROOT="$(cd -P "$(dirname "$0")/.." && pwd)"
UPSTREAM_REF="upstream/main"
DO_FETCH=1
KEEP_WORKTREE=0

TMP_ROOT=""
WORKTREE_DIR=""
WORKTREE_CREATED=0

usage() {
  sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
}

cleanup() {
  local rc=$?
  if [[ "$KEEP_WORKTREE" -eq 1 ]]; then
    if [[ "$WORKTREE_CREATED" -eq 1 && -d "$WORKTREE_DIR" ]]; then
      echo ""
      echo "Kept rehearsal worktree (--keep-worktree): $WORKTREE_DIR"
      echo "Remove later with:"
      echo "  git -C \"$ROOT\" worktree remove --force \"$WORKTREE_DIR\" && rm -rf \"$TMP_ROOT\""
    fi
  else
    if [[ "$WORKTREE_CREATED" -eq 1 ]]; then
      git -C "$ROOT" worktree remove --force "$WORKTREE_DIR" >/dev/null 2>&1 || true
    fi
    if [[ -n "${TMP_ROOT:-}" && -d "$TMP_ROOT" ]]; then
      rm -rf "$TMP_ROOT"
    fi
    git -C "$ROOT" worktree prune >/dev/null 2>&1 || true
  fi
  exit "$rc"
}
trap cleanup EXIT

while [[ $# -gt 0 ]]; do
  case "$1" in
    --upstream-ref)
      UPSTREAM_REF="${2:?--upstream-ref requires a git ref}"
      shift 2
      ;;
    --no-fetch)
      DO_FETCH=0
      shift
      ;;
    --keep-worktree)
      KEEP_WORKTREE=1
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

if [[ "$DO_FETCH" -eq 1 ]]; then
  if ! git -C "$ROOT" remote get-url upstream >/dev/null 2>&1; then
    echo "error: git remote 'upstream' is not configured" >&2
    echo "  git remote add upstream https://github.com/tangency-labs/solidcraft.git" >&2
    echo "  git remote set-url --push upstream DISABLED" >&2
    exit 2
  fi
  echo "==> Fetching upstream ($UPSTREAM_REF)"
  case "$UPSTREAM_REF" in
    upstream/*)
      UPSTREAM_BRANCH="${UPSTREAM_REF#upstream/}"
      git -C "$ROOT" fetch --no-tags upstream "+refs/heads/${UPSTREAM_BRANCH}:refs/remotes/upstream/${UPSTREAM_BRANCH}"
      ;;
    *)
      git -C "$ROOT" fetch --no-tags upstream
      ;;
  esac
else
  echo "==> Skipping fetch (--no-fetch); using local ref '$UPSTREAM_REF'"
fi

if ! git -C "$ROOT" rev-parse --verify -q "$UPSTREAM_REF" >/dev/null 2>&1; then
  echo "error: upstream ref '$UPSTREAM_REF' not found" >&2
  echo "  Fetch it first or pass --upstream-ref <ref>." >&2
  exit 2
fi

HEAD_SHA="$(git -C "$ROOT" rev-parse --short HEAD)"
HEAD_DATE="$(git -C "$ROOT" log -1 --format=%cs HEAD)"
UPSTREAM_SHA="$(git -C "$ROOT" rev-parse --short "$UPSTREAM_REF")"
UPSTREAM_DATE="$(git -C "$ROOT" log -1 --format=%cs "$UPSTREAM_REF")"
MERGE_BASE="$(git -C "$ROOT" merge-base HEAD "$UPSTREAM_REF")"
MERGE_BASE_SHORT="$(git -C "$ROOT" rev-parse --short "$MERGE_BASE")"
MERGE_BASE_DATE="$(git -C "$ROOT" log -1 --format=%cs "$MERGE_BASE")"
AHEAD="$(git -C "$ROOT" rev-list --count "$MERGE_BASE"..HEAD)"
BEHIND="$(git -C "$ROOT" rev-list --count "$MERGE_BASE".."$UPSTREAM_REF")"

echo "==> Commit distance"
echo "    HEAD:       $HEAD_SHA ($HEAD_DATE)"
echo "    upstream:   $UPSTREAM_SHA ($UPSTREAM_DATE) [$UPSTREAM_REF]"
echo "    merge-base: $MERGE_BASE_SHORT ($MERGE_BASE_DATE)"
echo "    distance:   $AHEAD fork commit(s) ahead, $BEHIND upstream commit(s) behind"

TMP_ROOT="$(mktemp -d /tmp/solidcraft-fx-rehearsal.XXXXXX)"
WORKTREE_DIR="$TMP_ROOT/worktree"
MERGE_LOG="$TMP_ROOT/merge.log"

echo "==> Creating disposable detached worktree"
git -C "$ROOT" worktree add --detach --quiet "$WORKTREE_DIR" HEAD
WORKTREE_CREATED=1
echo "    worktree: $WORKTREE_DIR"

echo "==> Trial merge: git merge --no-commit --no-ff $UPSTREAM_REF"
if ! git -C "$WORKTREE_DIR" merge --no-commit --no-ff "$UPSTREAM_REF" >"$MERGE_LOG" 2>&1; then
  echo "CONFLICT: merging $UPSTREAM_REF into HEAD failed with conflicts." >&2
  echo "" >&2
  CONFLICT_FILES=()
  while IFS= read -r cf; do
    [[ -z "$cf" ]] && continue
    CONFLICT_FILES+=("$cf")
  done < <(git -C "$WORKTREE_DIR" diff --name-only --diff-filter=U)

  if [[ "${#CONFLICT_FILES[@]}" -gt 0 ]]; then
    TOTAL_HUNKS=0
    echo "Conflicted file(s): ${#CONFLICT_FILES[@]}" >&2
    for cf in "${CONFLICT_FILES[@]}"; do
      HUNKS="$(/usr/bin/grep -c '^<<<<<<< ' "$WORKTREE_DIR/$cf" 2>/dev/null || true)"
      HUNKS="${HUNKS:-0}"
      TOTAL_HUNKS=$((TOTAL_HUNKS + HUNKS))
      if [[ -f "$WORKTREE_DIR/scripts/check-seam-ledger.sh" ]] && /usr/bin/grep -qF "\"$cf\"" "$WORKTREE_DIR/scripts/check-seam-ledger.sh"; then
        SEAM="ledger"
      else
        SEAM="outside-ledger"
      fi
      printf "  - %-50s (%s hunk(s), %s)\n" "$cf" "$HUNKS" "$SEAM" >&2
    done
    echo "Total conflict hunk(s): $TOTAL_HUNKS" >&2
  else
    cat "$MERGE_LOG" >&2
  fi
  echo "" >&2
  echo "See docs/fork-merge-runbook.md for manual merge resolution." >&2
  exit 1
fi

if git -C "$WORKTREE_DIR" rev-parse --verify -q MERGE_HEAD >/dev/null 2>&1; then
  STAGED_COUNT="$(git -C "$WORKTREE_DIR" diff --cached --name-only | /usr/bin/sed '/^$/d' | /usr/bin/wc -l | /usr/bin/tr -d '[:space:]')"
  echo "    CLEAN MERGE: $STAGED_COUNT file(s) updated from $UPSTREAM_REF with 0 conflicts."
  # Finalize a scratch commit inside the detached throwaway worktree so seam-ledger and
  # xtask layers judge the merged tree relative to $UPSTREAM_REF rather than treating
  # upstream's staged changes as fork edits.
  git -C "$WORKTREE_DIR" \
    -c user.name="fx-merge-rehearsal" \
    -c user.email="fx-merge-rehearsal@local" \
    commit --quiet --no-edit --no-verify
else
  echo "    CLEAN: already up to date with $UPSTREAM_REF (0 upstream commits behind)."
fi

echo "==> Running seam ledger check inside rehearsal worktree"
(
  cd "$WORKTREE_DIR"
  ./scripts/check-seam-ledger.sh "$UPSTREAM_REF"
)

echo "==> Running cargo xtask layers inside rehearsal worktree"
(
  cd "$WORKTREE_DIR"
  CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}" cargo xtask layers --base "$UPSTREAM_REF"
)

echo ""
echo "OK: upstream merge rehearsal succeeded ($UPSTREAM_REF -> $HEAD_SHA; ahead=$AHEAD, behind=$BEHIND)."
