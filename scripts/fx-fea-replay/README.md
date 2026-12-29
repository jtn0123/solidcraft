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

## Air and water examples

The default local and hosted FEA checks run `--inspect` and `--limits`.
The numerical comparisons below are optional and can take much longer.

The [flow replay](flow_examples.py) creates original CAD designs, saves and
reopens them, and runs one study at a time. It defaults to two solver threads.
Use `--threads 1` to reduce CPU use. With the matching CLI and worker on your PATH,
run these commands from the repository root.

```sh
python3 scripts/fx-fea-replay/flow_examples.py --inspect --save flow-designs
python3 scripts/fx-fea-replay/flow_examples.py --models flow-designs --case wing-plus-6
python3 scripts/fx-fea-replay/flow_examples.py --limits
python3 scripts/fx-fea-replay/flow_examples.py --step-limits
python3 scripts/fx-fea-replay/flow_examples.py --case submerged-sphere
python3 scripts/fx-fea-replay/flow_examples.py --case submerged-cylinder-100 --case submerged-cylinder-200
python3 scripts/fx-fea-replay/flow_examples.py --compare-wing --refine-wing
python3 scripts/fx-fea-replay/flow_examples.py --all --refine-wing --compare-capsule --save flow-results
python3 scripts/fx-fea-replay/flow_examples.py --case heated-bar-2650 --case heated-bar-3869 --case heated-plate --case heated-cylinder
```

- `--inspect` reopens the CAD studies and checks the body volumes, wing angles,
  spans and study settings without solving them. Open the `.sc` files under
  the new output folder in the FEA app.
- `--limits` checks that a one-metre chord wing in air at 30 m/s and a seven-metre
  capsule in water at 2 m/s both report the grid stability limit on Auto and the
  reporting-grid limit at 1.6 mm. It also requires cooling to stop before
  time stepping on three heat sinks with 0.04, 0.6 and 3 mm air gaps. The
  last case checks both lost wall refinement and a reporting grid that
  cannot fit. The advice must avoid sending the user back to Auto.
  Finally, a 3 mm channel with 1 mm walls must give the same cooling refusal
  on a 1 mm grid whether built as one piece, two halves, fins touching a base
  or fins extending 0.1 mm into that base. The same command checks the
  [square-section annulus](../../docs/fx-fea-limits/cooling.md#rechecking-the-ring-geometry)
  on the automatic and manual grids. A 20 × 0.35 × 10 mm foil visible on the
  reporting grid must also stop the solve if the working grid misses it.
  Two more checks give the foil 3 mm thick supports at one end or both ends.
  The supports must not mask the loss of the thin span. The worker checks
  the wall links on each body, then looks for them near samples on its
  exposed surface. At 4.5 and 5 mm reporting spacing, a fluid cell near a
  support can appear to cover the middle. The solid end of its link must
  also be close to the sampled surface. A finer grid can recover the foil.
- The optional `--step-limits` runs seven short, deliberately incomplete
  solves. It checks for spurious residuals either side of two flow windows
  on a submerged sphere, a temperature jump at the first thermal sample
  on a plate, and missing warnings on the saved reports. Allow several
  minutes on two threads. These checks test reporting and continuity.
- Without a case name the default is a 20 mm sphere in water. The sphere checks
  use computed drag divided by dynamic pressure and projected area. The limits are
  5% of the reference drag coefficient at Re 100 and 10% at Re 20,000.
- The two optional submerged cylinders check water moving along +Z and −Z.
  The 20 × 60 mm body has flat ends. Check drag against the [D6 reference](../../docs/fx-fea-limits/drag.md)
  at Re 100 and 200 within 8%. A longer interval for oscillating force, when
  present, must survive the trip to the cached report.
- `--all --refine-wing` runs all six designs and repeats the +6° wing on a finer
  grid. Allow time for the fast-air and finer-grid solves. The wing and capsule
  check force direction and symmetry. Each solve also checks the effective turbulence
  model and time averaging in a saved HTML report. Producing the report must reuse
  that solve and preserve its warnings. See the [verification notes](../../docs/fx-fea-verification.md#drag-in-the-wind-tunnel)
  for the references and limits.
- `--compare-capsule` adds a 1 m/s water run on Auto and at 1.50 mm. Compare
  the signed transverse components, even when the average drag converges.
- `--compare-wing` repeats each selected angle at 7.579 m/s in air. This gives
  Reynolds number 10,000 on the chord and 20,000 on the span. With no case
  specified it runs all three angles. Add `--refine-wing` to repeat +6° at
  both speeds and 0° at the higher speed on the 0.750 mm grid.
  At low speed the level wing must have less than 1% of drag in signed Y
  force magnitude. The faster run prints each diagnostic and the number
  of misses. Its targets are 1% of drag for the level wing, 10% of the
  pair mean for the difference in magnitudes at ±6°, and 10% for the
  change in drag and Y force when refining +6°. A miss is reported even
  if the time averages have converged. Both speeds leave the thin trailing
  edge unresolved.
- The two optional heated-bar checks use separate generated CAD models. Each
  compares heat loss with the [published bar measurements](../../docs/fx-fea-limits/cooling.md)
  at the fixed 15% tolerance. Allow about an hour or more per case on two
  threads. `heated-plate` checks a 50 × 50 × 2 mm plate at 2 m/s against both
  the original C11 reference and the flat-plate solution. `heated-cylinder`
  compares a 20 × 180 mm round bar in crossflow with the published fit for
  a uniform stream. The six flow-only studies in `--all` leave the thermal
  checks out.

Pass `--cli PATH --worker PATH` to select local binaries. Use a new directory
for `--save` each time. Otherwise the helper removes its temporary files.
Give `--models DIR` to reuse an exported example pack or a previous `--save`
folder. Each selected design must appear once, either directly in that
directory or in its same-named subdirectory. The original files stay unchanged.
