# FEA fix replay harness

`verify_fea_fixes.py` re-runs the FEA review-fix checks against a built
`solidcraft-cli` and `fea-worker`. `scripts/fx-local-ci.sh` runs it as the
"Replay harness" step in default and `--full` mode.

- **Inputs (tracked):** `evidence/*.input.json` (8 saved scripts). The harness
  checks SHA-256 immutability of this folder before and after every run.
- **Binaries:** `--cli` (default `target/debug/solidcraft-cli`) and `--solver`
  (`fea-worker`). `fx-local-ci.sh` passes both explicitly.
- **Environment:** the harness sets `FX_FEA_WORKER_BIN` and `FX_FEA_CACHE_DIR`
  for each CLI call, so no caller environment is needed.
- **Output:** each run uses a fresh temporary directory, removed on exit. Nothing
  is written into this folder. A JSON report is written only when `--json-out` is given.

Run by hand from the repository root:

```sh
python3 scripts/fx-fea-replay/verify_fea_fixes.py --help
python3 scripts/fx-fea-replay/verify_fea_fixes.py \
  --cli target/debug/solidcraft-cli \
  --solver /path/to/fea-worker \
  --json-out /path/outside/the/repo/report.json
```

Exit codes: `0` all checks passed, `1` a check failed, `2` setup error (missing
binary or evidence file, bad flag).
