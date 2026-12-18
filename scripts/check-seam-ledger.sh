#!/usr/bin/env bash
# Enforce the thin-seam fork ledger: fail if any upstream SolidCraft file outside the approved
# seam ledger has been modified compared to BASE_REF (default: upstream/main).
# Judge against upstream itself (the `upstream` remote), never this fork's own `main`, which holds
# the fork's work and would make the ledger compare the fork with itself. CI fetches
# upstream (.github/workflows/fx-fea.yml); docs/fork-merge-runbook.md covers the local remote.
set -euo pipefail

BASE_REF="${1:-upstream/main}"

if ! git rev-parse --verify -q "$BASE_REF" >/dev/null 2>&1; then
  echo "error: base ref '$BASE_REF' not found" >&2
  echo "  git remote add upstream https://github.com/tangency-labs/solidcraft.git  # once" >&2
  echo "  git fetch upstream main" >&2
  exit 2
fi

MERGE_BASE="$(git merge-base HEAD "$BASE_REF")"

# Collect committed changes since merge-base plus staged, unstaged, and untracked files.
CHANGED="$(
  {
    git diff --name-only "$MERGE_BASE"..HEAD
    git diff --name-only
    git diff --name-only --cached
    git ls-files --others --exclude-standard
  } | sed '/^$/d' | sort -u
)"

ALLOWED_EXACT=(
  "AGENTS.md"
  "Cargo.toml"
  "Cargo.lock"
  "THIRD-PARTY-LICENSES.txt"
  "xtask/src/layers.rs"
  "xtask/src/skills.rs"
  "crates/engine/src/cmd/mod.rs"
  "crates/engine-app/Cargo.toml"
  "crates/engine-app/src/lib.rs"
  "crates/ui-egui/Cargo.toml"
  "crates/ui-egui/src/app_plugins.rs"
  "crates/ui-egui/src/fx_fea_hook.rs"
  "crates/ui-egui/src/lib.rs"
  "crates/ui-egui/src/toolbar.rs"
  "crates/ui-egui/src/viewport.rs"
  "crates/ui-egui/src/workspace.rs"
  "crates/viewport/src/analysis.rs"
  "crates/viewport/src/lib.rs"
  "crates/viewport-gpu/shaders/viewport.wgsl"
  "crates/viewport-gpu/src/view.rs"
  "docs/fork-merge-runbook.md"
  "scripts/check-seam-ledger.sh"
  "scripts/run-fea-dev.sh"
  "scripts/bundle-fea-macos.sh"
  "skills/README.md"
)

ALLOWED_PREFIXES=(
  ".github/workflows/fx-"
  "crates/fx-"
  "assets/locales/pending/fx-"
  "docs/fx-"
  "scripts/fx-"
  "skills/solidcraft-fea/"
)

is_allowed() {
  local path="$1"
  for exact in "${ALLOWED_EXACT[@]}"; do
    if [[ "$path" == "$exact" ]]; then
      return 0
    fi
  done
  for prefix in "${ALLOWED_PREFIXES[@]}"; do
    if [[ "$path" == "$prefix"* ]]; then
      return 0
    fi
  done
  return 1
}

VIOLATIONS=()
while IFS= read -r file; do
  [[ -z "$file" ]] && continue
  if ! is_allowed "$file"; then
    VIOLATIONS+=("$file")
  fi
done <<< "$CHANGED"

if [[ ${#VIOLATIONS[@]} -gt 0 ]]; then
  echo "SEAM LEDGER VIOLATION: unapproved upstream file(s) modified relative to $BASE_REF:" >&2
  for v in "${VIOLATIONS[@]}"; do
    echo "  - $v" >&2
  done
  exit 1
fi

echo "OK: seam ledger clean relative to $BASE_REF ($(echo "$CHANGED" | sed '/^$/d' | wc -l | tr -d ' ') file(s) checked)."
