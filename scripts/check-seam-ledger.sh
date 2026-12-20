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
    git diff --no-renames --name-only "$MERGE_BASE"..HEAD
    git diff --no-renames --name-only
    git diff --no-renames --name-only --cached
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

# These paths have narrower limits than the file-level seams above.
# Check each version separately so unstaged edits cannot hide staged changes.
is_scoped_edit() {
  python3 - "$MERGE_BASE" "$1" <<'PY'
from pathlib import Path
import re
import subprocess
import sys

base, path = sys.argv[1:]

def git(*args):
    return subprocess.check_output(["git", *args]).decode()

original = git("cat-file", "blob", base + ":" + path)

def allowed(text):
    if text == original:
        return True
    if path.endswith("/command_help.rs"):
        ids = "converge export.vtu panel ping report.html solve study.create study.list"
        anchor = '    "sketch.arc.center_point",\n'
        lines = "".join(f'    "sim.{name}",\n' for name in ids.split())
        return text == original.replace(anchor, lines + anchor, 1)
    if path.endswith("/control_job.rs"):
        anchor = '    "inspect.silhouette",\n'
        lines = "    // Reads the design's saved FEA study metadata without touching window state.\n"
        lines += '    "sim.study.list",\n'
        test = r"\n    #\[test\]\n    fn sim_study_list_is_read_on_a_copy\(\) \{\n(?:        .*\n){1,65}    }\n(?=}\n\Z)"
        return re.sub(test, "", text) == original.replace(anchor, anchor + lines, 1)
    if path.endswith("/keymap.rs"):
        # Only the preview modifier label and its dropdown get the translated tip.
        before, marker, body = original.partition("fn modifier_keys(")
        label = '    let label = tr!(app, "prefs.preview_reselect_modifier");\n'
        tip = '    let tip = tr!(app, "prefs.preview_reselect_modifier_tip");\n'
        combo = '        });\n        crate::scenario::publish_handle("prefs:preview_modifier",'
        if not marker or label not in body or "ui.label(label);" not in body or combo not in body:
            return False
        body = body.replace(label, label + tip, 1)
        body = body.replace("ui.label(label);", "ui.label(label).backing_on_hover_text(tip);", 1)
        body = body.replace(combo, "            .backing_on_hover_text(tip)\n" + combo, 1)
        return text == before + marker + body
    if path.endswith("/prefs.rs"):
        return text == original.replace('        (11, "Ctrl + modifiers"),\n', "", 1)
    if path.endswith("/update/tests.rs"):
        # Only the disposable sleep copies in the real-process test need signing.
        # Compare the entire file so even a change to one assertion fails.
        test = "fn a_running_mcp_server_holding_the_installation_is_closed_and_a_window_is_left_alone() {\n"
        before, marker, body = original.partition(test)
        loop = '    for name in ["solidcraft-cli", "solidcraft"] {\n'
        copy = '        std::fs::copy(sleep, install.0.join(name)).unwrap();\n'
        setup = '''        let program = install.0.join(name);
        #[cfg(target_os = "macos")]
        std::fs::File::create_new(&program).unwrap();
        std::fs::copy(sleep, &program).unwrap();
        // macOS can kill a relocated system binary at launch. Sign only the disposable copy.
        #[cfg(target_os = "macos")]
        {
            let output =
                std::process::Command::new("/usr/bin/codesign").args(["--force", "--sign", "-", "--timestamp=none"]).arg(&program).output().unwrap();
            assert!(output.status.success(), "codesign {name} failed: {}", String::from_utf8_lossy(&output.stderr));
        }
'''
        if not marker or loop + copy not in body.partition("\n}")[0]:
            return False
        return text == before + marker + body.replace(loop + copy, loop + setup, 1)
    if path.endswith("/EXEMPT"):
        ids = ("cancel converge export.stl export.vtu optimize panel ping report.html solve status "
               "study.create study.delete study.list study.update sweep ties.suggest").split()
        rows = re.findall(r"^sim\.[\w.]+  +\S.*tested in crates/fx-engine-fea/.*\n", text, re.M)
        anchor = "sketch.arc.tangent "
        return ([row.split()[0] for row in rows] == ["sim." + name for name in ids]
                and text == original.replace(anchor, "".join(rows) + anchor, 1))
    if path.endswith("/recovery.rs"):
        # One small helper and its test ahead of data_dir, plus two macOS callers.
        block = r"// FEA launchers isolate .*\n// .*\nfn macos_folder\(.*\n(?:    .*\n){1,10}}\n\n"
        block += r"#\[test\]\nfn macos_fea_launchers_isolate_engine_data_and_cache\(\) \{\n(?:    .*\n){1,10}}\n\n"
        text, added = re.subn(block + r"(?=/// SolidCraft's per-user data folder)", "", text, count=1)
        if not added:
            return False
        for flag, folder in [("false", "Application Support"), ("true", "Caches")]:
            call = f'macos_folder(std::env::var("FX_FEA_MACOS").ok().as_deref(), {flag})'
            if call not in text:
                return False
            text = text.replace(call, f'"Library/{folder}/SolidCraft"', 1)
        return text == original
    return False

if not git("ls-tree", "HEAD", "--", path).startswith("100644 "):
    sys.exit(1)
index = git("ls-files", "--stage", "--", path)
if not re.fullmatch(r"100644 [a-f0-9]+ 0\t.*\n", index):
    sys.exit(1)
file = Path(path)
if file.is_symlink() or not file.is_file() or file.stat().st_mode & 0o111:
    sys.exit(1)
for text in (git("cat-file", "blob", "HEAD:" + path),
             git("cat-file", "blob", ":" + path), file.read_bytes().decode()):
    if not allowed(text):
        sys.exit(1)
PY
}

is_allowed() {
  local path="$1"
  case "$path" in
    "crates/engine/src/recovery.rs" | \
    "crates/ui-egui/src/command_help.rs" | \
    "crates/ui-egui/src/control_job.rs" | \
    "crates/ui-egui/src/keymap.rs" | \
    "crates/ui-egui/src/prefs.rs" | \
    "crates/ui-egui/src/update/tests.rs" | \
    "tests/kernel-cases/EXEMPT")
      is_scoped_edit "$path"
      return $? ;;
  esac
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
