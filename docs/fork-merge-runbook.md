# Merging upstream SolidCraft into the fork's `main`

This fork keeps its FEA work in `crates/fx-*` plus a small seam in upstream files. That seam is the list in `scripts/check-seam-ledger.sh`. Upstream (tangency-labs/solidcraft) lands hundreds of commits a day, so merge often: conflicts grow with the gap. A rough estimate is a handful of hunks after a day and well over ten after a week.

The weekly rehearsal, `.github/workflows/fx-upstream-merge.yml`, shows in its job summary what a merge would conflict on today. It runs every Monday; run it by hand from Actions ("Run workflow") or with:
`gh workflow run fx-upstream-merge.yml -R jtn0123/solidcraft --ref main`.

## Once per clone

```sh
git remote add upstream https://github.com/tangency-labs/solidcraft.git
git remote set-url --push upstream DISABLED
git config rerere.enabled true        # git reuses each conflict resolution you record
git config rerere.autoupdate true
```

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
4. **Check.** Run these, then commit the merge (`git commit --no-edit`):
   ```sh
   ./scripts/check-seam-ledger.sh upstream/main
   cargo xtask skills && cargo xtask layers --base upstream/main && cargo xtask lists
   cargo clippy --profile ci --all-targets -p fx-engine-fea -p fx-ui-fea -p solidcraft-ui-egui -- -D warnings
   # One invocation, so the shared code builds once. end_to_end needs a release fea-worker:
   # FX_FEA_WORKER_BIN=<fea-worker>/target/release/fea-worker
   cargo test -p fx-fea-types -p fx-fea-exchange -p fx-engine-fea -p fx-ui-fea
   cargo test -p solidcraft-ui-egui --lib -- fx_fea workspace::tests
   ```
5. **Push.** Run `git push origin main`, then watch `.github/workflows/fx-fea.yml` go green. A merge changes upstream code, so every job runs, the ui-egui and command-label builds included (up to an hour). Never push to `upstream`; its push URL is disabled.

## When the worker's protocol changes

The fea-worker commit CI tests against is pinned in `crates/fx-engine-fea/fea-worker.rev`. CI checks that `crates/fx-fea-types/tests/fixtures` and the worker's `crates/fx-sim-wire/tests/fixtures` are byte-identical at that commit. To bump the pin, copy the worker's fixtures and update the SHA in the same commit.
