# Merging upstream SolidCraft into the fork's `main`

This fork keeps its FEA work in `crates/fx-*` plus a small seam in upstream files. That seam is the list in `scripts/check-seam-ledger.sh`. Upstream (tangency-labs/solidcraft) lands hundreds of commits a day, so merge often: conflicts grow with the gap. A rough estimate is a handful of hunks after a day and well over ten after a week.

Run the read-only merge rehearsal on demand before merging. The job summary lists conflicts with upstream. Neither fork workflow runs on a schedule.

```sh
gh workflow run fx-upstream-merge.yml -R jtn0123/solidcraft --ref main
```

**Hosted checks.** Repository checks run first. Docs-only edits stop there. Code changes run Linux FEA tests, pinned-worker replay, labels, kernel command coverage, Clippy and Wasm. Upstream changes also run shared crate, viewport and UI checks. The FEA UI and its pending catalogs trigger UI checks too. Pull requests stay on Linux. Main pushes with app, worker pin or packaging changes also run the macOS bundle smoke check.

For a full manual run including macOS, use `gh workflow run fx-fea.yml -R jtn0123/solidcraft --ref main`. Add `-f macos_smoke=false` to run Linux alone. Add `-f scope=fea` to omit shared, viewport and UI seam tests independently of the Mac choice.

## Once per clone

```sh
git remote add upstream https://github.com/tangency-labs/solidcraft.git
git remote set-url --push upstream DISABLED
git config rerere.enabled true        # git reuses each conflict resolution you record
git config rerere.autoupdate true
```

## Local resource limits

Run one suite at a time. For the FEA checks on macOS, run
`scripts/fx-local-ci.sh` with the pinned release worker already built.
For development, `scripts/fx-local-ci.sh --focused` checks worker and wire parity,
the FEA libraries and six real CAD tests. It omits the UI, extended benchmarks,
linting and packaging. Use the default command for integration. It also reopens
the six flow designs and checks that the worker refuses unresolved grids on
larger models and heat sinks. Long flow benchmarks run separately. The pre-push hook
uses `--quick`, which still builds the UI tests and runs the entire FEA suite.
`--full` adds UI Clippy and a release bundle.

The runner passes four build jobs to Cargo by default, including nested builds.
`--jobs N` takes precedence over `CARGO_BUILD_JOBS`. Test commands run in sequence.
FEA tests default to at most three concurrent cases and two solver threads each,
or one of each with `--jobs 1`. The other test groups, matrix and Rayon default
to one. Set `RUST_TEST_THREADS` and `FIELDCRAFT_THREADS` for explicit test and
solver limits. Explicit overrides can multiply concurrency.

Before each step the script checks the temporary volume for a 100 GiB reserve.
Before builds it also checks the Cargo target volume for that reserve **plus
40 GiB** of estimated growth, including between the two test commands.
The bundle also checks the worker target and distribution volumes.
Set `CARGO_TARGET_DIR` explicitly if Cargo config redirects the app target.
`FX_CI_RESERVE_GIB` and `FX_CI_BUILD_GIB` override the two amounts in whole GiB
(both default to zero off macOS). These are preflight checks. A cold build or
other writers can consume more space during a step. Monitor free space and
stop if it approaches the reserve.

After an update Cargo can keep several builds of the same crate.
`scripts/fx-build-cache.py` shows what fills the target folder. With `--clean`
it considers replaced builds from before the last change to `Cargo.lock` or
`rust-toolchain.toml` (or older than 14 days), always keeping at least a day.
It keeps the dependencies of every retained build, including unchanged tools
such as `xtask`. It sets no size limit. Except in focused mode, `scripts/fx-local-ci.sh` runs it
with `--clean` before it builds. After a merge checked by hand, run it once the
new build has finished. Keep build settings such as `CARGO_PROFILE_*` and
`CARGO_INCREMENTAL` the same between runs: each combination keeps its own copy.

For manual merge checks and the required pre-push `cargo xtask ci`, set these
limits in the same shell first. Script exports only apply to child processes.

```sh
export CARGO_BUILD_JOBS=4 SOLIDCRAFT_TEST_RUNNER=libtest SOLIDCRAFT_TEST_JOBS=1
export RUST_TEST_THREADS=1 ACTION_MATRIX_JOBS=1 RAYON_NUM_THREADS=1
df -Pk . "${CARGO_TARGET_DIR:-.}" "${TMPDIR:-/tmp}"
```

Cargo jobs limit compilation. The libtest runner with `SOLIDCRAFT_TEST_JOBS=1`
serializes test binaries and side commands, including heavy tests. These limits
do not cap every thread created by individual tests. Standalone commands have
no script disk guard. Check free space before each one, using the parent volume
for a missing directory. Budget separately for the full workspace, CI profile,
Wasm artifacts and test output above the 100 GiB reserve. The FEA allowance
does not establish that full CI fits. Use a larger volume if needed.

## Changes with narrow limits

`scripts/check-seam-ledger.sh` uses Python 3 to compare these files with the
upstream merge base. It checks HEAD, the index and the working tree separately.
Review all three if a file fails. When upstream absorbs a fix, remove the
redundant fork patch and its rule. Keep the other rules narrow.

| File | Fork change to check |
|---|---|
| `crates/engine/src/recovery.rs` | The `macos_folder` helper, its path test and the macOS calls in `data_dir` and `cache_dir`. |
| `crates/ui-egui/src/command_help.rs` | Eight documented `sim.*` commands paired with `assets/locales/pending/fx-fea-command-help.json`. |
| `crates/ui-egui/src/control_job.rs` | Read `sim.study.list` on a copy and test its result, document identity and undo history. |
| `crates/ui-egui/src/keymap.rs` | Show the preview modifier tooltip on the label and dropdown using `assets/locales/pending/fx-fea-mac-tooltip.json`. |
| `crates/ui-egui/src/prefs.rs` | Remove only the obsolete `Ctrl + modifiers` tooltip exception. |
| `crates/ui-egui/src/update/tests.rs` | On macOS, create fresh files and apply an ad hoc signature to each disposable copy of `sleep`. Preserve process discovery, the deadline and all assertions. |
| `tests/kernel-cases/EXEMPT` | Sixteen `sim.*` commands with links to their FEA tests. Check those references when a command moves. |

The private FEA panel uses English. Keep panel labels and formatted results in
`fx-ui-fea` with ordinary Rust strings and `format!`. Test the displayed wording,
units and values there. The shared ribbon, command registry, help and preferences
continue to use SolidCraft's language setting and catalogs. The FEA panel must
restore the host language when it finishes drawing.

`scripts/run-fea-dev.sh` and the launcher generated by `scripts/bundle-fea-macos.sh`
set `FX_FEA_MACOS=1`. With that exact value on macOS, engine data goes under
`~/Library/Application Support/SolidCraft-FEA`. The engine uses `app-cache/`
there and the solver defaults to `cache/`. Other values keep the stock engine
paths `~/Library/Application Support/SolidCraft` and `~/Library/Caches/SolidCraft`.

`scripts/fx-local-ci.sh` selects the Unix updater test in quick, default and
full runs. The hosted FEA workflow skips it, including the macOS bundle
smoke check. To verify it separately on macOS, run the exact test below
and confirm one test passed. The updater must leave the window running
and close the server with SIGTERM.

The fixture uses `/usr/bin/codesign` because macOS can terminate relocated
system programs before the updater sees them. The production updater stays
outside the ledger.

## Each merge

1. **Fetch.** Start from a clean `main` (the fork's, `origin/main`; upstream's is `upstream/main`):
   ```sh
   git switch main && git pull --ff-only origin main
   git fetch upstream main
   ```
2. **Merge.** Run `git merge upstream/main`. Any conflict rerere has seen before is already resolved: check it with `git diff`.
3. **Resolve the seam files.** Only files in the ledger should conflict. Keep upstream's version and put the fork's hook back. The hooks are small, marked lines, so look for `fx_fea`, `fx-` and `FEA` with `git diff upstream/main -- <file>`:
   - `Cargo.toml`: the four `fx-*` workspace dependencies. For `Cargo.lock`, take upstream's (`git checkout --theirs Cargo.lock`) and let the next `cargo check` re-add the fx crates.
   - `crates/engine/src/cmd/mod.rs`: `"fea"` in `FAMILY_KEYS`. `crates/engine-app/{Cargo.toml,src/lib.rs}`: the `fx-engine-fea` dependency, its `solidcore` feature and the `("fea", …)` install entry.
   - `crates/ui-egui/src/{lib.rs,app_plugins.rs,toolbar.rs,workspace.rs,viewport.rs}`: calls into `fx_fea_hook`, the Simulate tab and its test-table rows. If upstream adds a ribbon tab, the tab-table length in `workspace.rs` tests (`; 19]`) goes up by one.
   - `crates/viewport/src/analysis.rs`, `crates/viewport-gpu/{src/view.rs,shaders/viewport.wgsl}`: the scalar-field (contour) path.
   - `AGENTS.md`, `skills/README.md`, `xtask/src/layers.rs`: the fork's router row and layer entries.

   If a file outside the ledger conflicts, the fork has leaked out of its seam. Take upstream's version and move the fork's change behind a hook in `crates/fx-*`.
4. **Check.** If the merge stopped for conflicts, review the staged result with
   `git diff --cached upstream/main` and finish the merge with `git commit --no-edit`
   once resolved. The ledger needs the merged HEAD to pick the new upstream base.
   Run these checks before pushing.
   ```sh
   ./scripts/check-seam-ledger.sh upstream/main
   cargo xtask skills && cargo xtask layers --base upstream/main && cargo xtask lists
   cargo clippy --profile ci --all-targets -p fx-engine-fea -p fx-ui-fea -p solidcraft-ui-egui -- -D warnings
   # One invocation, so the shared code builds once. end_to_end needs a release fea-worker:
   # FX_FEA_WORKER_BIN=<fea-worker>/target/release/fea-worker
   cargo test -p fx-fea-types -p fx-fea-exchange -p fx-engine-fea -p fx-ui-fea
   cargo test -p solidcraft-engine --lib macos_fea_launchers_isolate_engine_data_and_cache
   cargo test -p solidcraft-ui-egui --lib -- fx_fea workspace::tests command_help::tests \
     sim_study_list_is_read_on_a_copy colour_tokens_tests::analysis_shader_colours_come_from_the_uniform \
     copy_read_audit_tests::every_reading_runs_on_a_copy_or_says_why_it_stays_on_the_window \
     every_preferences_setting_has_a_tooltip preview_modifier_filter_and_help_remain_editable
   # On macOS, confirm the two signed test programs survive until discovery.
   cargo test -p solidcraft-ui-egui --lib -- --exact \
     update::tests::a_running_mcp_server_holding_the_installation_is_closed_and_a_window_is_left_alone
   ```
5. **Push.** Run `cargo xtask ci` with the limits above. After it passes, run `git push origin main`, then watch `.github/workflows/fx-fea.yml` go green. For an upstream code merge, verify that all jobs ran, including macOS. Never push to `upstream`; its push URL is disabled.

## When the worker's protocol changes

The fea-worker commit CI tests against is pinned in `crates/fx-engine-fea/fea-worker.rev`. CI checks that `crates/fx-fea-types/tests/fixtures` and the worker's `crates/fx-sim-wire/tests/fixtures` are byte-identical at that commit. To bump the pin, copy the worker's fixtures and update the SHA in the same commit.
