# SolidCraft FEA Practical Guide: Interpreting Results and Limits

This guide explains how to tell validated SolidCraft FEA outputs from indicative estimates, what warnings mean, and what to verify before making a design decision. All command inputs and results use canonical SI units (`m`, `Pa`, `N`, `°C`, `s`, `Hz`, `W`, `kg/m³`).

## Validated outputs vs. indicative estimates

| Study / output | Status | What to check |
|---|---|---|
| Linear static, modal, buckling, steady/transient conduction on smooth geometry | Quantitative within model assumptions | `warnings`, `equilibrium_error_rel`, `min_scaled_jacobian`, and `sim.converge` |
| Peak stress at a sharp corner, point load, or edge support | **Unbounded (singularity)** | Run `sim.converge`; `ProbablySingular` withholds safety factor |
| CHT solid temperature (`cfd_flow` with `thermal_coupling: true`) when `fluid_conductivity_factor > 1` | **Indicative only** | `summary.cfd.fluid_conductivity_factor`, `summary.warnings`, `#cfd-temperature-indicative` in HTML report |
| CFD run with `steady_converged: false` | **Unsettled transient snapshot** | `summary.cfd.convergence.stop_reason` (`step_limit`) and `"Not converged"` warning |
| Topology optimisation (`topology_opt`) | **Conceptual layout only** | Export STL (`sim.export.stl`), remodel with real CAD features, re-solve as `static` |

### 1. Conjugate heat transfer (raised fluid conductivity)

When `cfd_flow` runs with `thermal_coupling: true`, the Cartesian fluid grid may be too coarse to resolve the fluid's thermal boundary layer at the requested speed (high cell Péclet number). To keep temperatures free of numerical over- and undershoot, `fea-worker` raises the fluid's effective thermal conductivity.

- **Effect on the numbers:** raising fluid conductivity thickens the thermal boundary layer and overstates heat transfer into the air, so **part temperatures come out cooler than in real air**—potentially by several times when the raise is large.
- **How to spot it:**
  - `summary.cfd.fluid_conductivity_factor` is greater than `1.0`.
  - `summary.warnings` contains `"conductivity was raised"` and `"indicative only"`.
  - The Simulation panel marks `Max Solid T` as `(indicative only: ...)`, and `sim.report.html` emits the warning block `#cfd-temperature-indicative`.
- **How to use it:** treat conductivity-raised solid temperatures as rough relative comparisons, not as physical temperature predictions. A finer `cell_size_m` or lower flow speed reduces the raise; size thermal margin from a hand estimate or physical test.

### 2. Unsettled CFD runs

CFD stops early when monitored flow quantities settle (`steady_converged: true`). If the run hits `max_steps` first (`stop_reason: "step_limit"`), `summary.warnings` reports `"Not converged"` with the largest remaining change. Treat forces and pressure drop from an unsettled run as a snapshot in progress; raise `max_steps` (or coarsen the grid) and solve again.

### 3. Mesh convergence and stress singularities (`sim.converge`)

Never trust a single-mesh peak von Mises stress on a part with corners, holes, or local supports. Run `sim.converge`, which solves three meshes (Coarse `1.5×`, Medium `1.0×`, Fine `0.65×` base size):

- **`Converged`:** Medium-to-Fine change is `≤ 2%` in displacement and `≤ 5%` in tracked stress.
- **`Refining`:** results are still changing with mesh size; use a smaller element size or local refinement and re-run.
- **`ProbablySingular`:** displacement settled while corner stress kept climbing. The headline safety factor is withheld. Add a real fillet, spread the load or support over a physical face, or track a face or `probe_point_m` a few elements away from the corner, then re-run `sim.converge`.
- **Check real refinement:** verify that node and element counts actually increase across Coarse → Medium → Fine. If per-body mesh sizes stay fixed across levels, the verdict does not represent mesh refinement.

### 4. Material completeness and fallbacks

- **No fallback steel for real decisions:** if a body has neither a CAD material with elastic properties nor a study `material`, it solves as default Structural Steel and adds a warning to `summary.warnings` naming that body. Assign real material data instead of relying on the fallback.
- **Yield strength coverage (`yield_pa`):** safety factor is `yield_pa / stress`. A body without `yield_pa` has no safety factor. In multi-body assemblies, verify every loaded body has `yield_pa` entered and inspect per-body results rather than relying on a single headline margin if any part lacks strength data.
- **Thermal and CHT properties:** a conducting solid in CHT needs `density_kg_m3`, `conductivity_w_m_k`, and `specific_heat_j_kg_k`; a body missing any of them is treated as an adiabatic wall (warned in `summary.warnings`).

### 5. Other study limits to watch

- **Random vibration (`random_vibration`):** produces both `1σ` (RMS) and `3σ` (`3 × 1σ`) frames. Confirm which statistical level a panel readout, HTML report, or VTU export represents before comparing stress to yield strength.
- **Modal frequency filters (`modal`):** a positive lower frequency filter hides modes below the cutoff. When checking a minimum fundamental frequency requirement (including in `sim.sweep` or `sim.optimize`), verify the unfiltered first elastic mode rather than the first mode above a display filter.
- **Linear vs. nonlinear static:** `static` assumes small displacements, linear-elastic material, and bonded/fixed idealisations. Switch to `nonlinear_static` when deflections are large, yielding occurs, or contacting faces can separate.

## Worked example: verified solve vs. indicative estimate

### Verified linear static solve (100 × 10 × 10 mm axial bar)

- **Model:** `solid.box` `100 × 10 × 10 mm` (`L = 0.1 m`, `A = 1.0 × 10⁻⁴ m²`), fixed on `F1:-x`, axial pull `F = 1,000 N` on `F1:+x`.
- **Material:** `E = 200 GPa`, `ν = 0`, `σ_y = 250 MPa`.
- **Hand check:**
  - `σ = F / A = 1,000 / 10⁻⁴ = 10.0 MPa`
  - `u = F·L / (E·A) = 1,000 × 0.1 / (200 × 10⁹ × 10⁻⁴) = 5.000 × 10⁻⁶ m` (`0.005000 mm`)
  - `R_x = -1,000 N`, strain energy `U = ½ F·u = 0.002500 J`, safety factor `SF = 250 / 10 = 25.0`.
- **Solved output (`sim.solve`, Tet10 `target_size_m: 0.005`):**
  - `max_displacement_m = 5.000 × 10⁻⁶ m` (`0.005000 mm`)
  - `max_von_mises_pa = 10.00 MPa`, `reaction_force_n = [-1000.0, 0, 0] N`, `strain_energy_j = 0.002500 J`
  - `equilibrium_error_rel ≈ 4.1 × 10⁻¹⁴`, `cad_volume_error_rel ≈ 0%`, `min_scaled_jacobian = 0.367`, `warnings = []`.
- **Why this result is trustworthy:** it matches the hand check, `warnings` is empty, equilibrium error is near machine precision, mesh quality is healthy (`min_scaled_jacobian > 0.2`), and `sim.converge` settles well within `2% / 5%`.

### Indicative CHT contrast (heated 20 mm aluminium cube in 2 m/s air)

Running `cfd_flow` (`mode: "external"`, `thermal_coupling: true`, `solid_heat_power_w: 5.0`, `inlet_velocity_m_s: 2.0`) on a 20 mm aluminium cube passes `fea-worker self-test` and the end-to-end gate, **yet reports `fluid_conductivity_factor ≈ 31.5` and emits the indicative-only warning**. Passing the self-test verifies that the warning fired and numerical bounds held—not that the solid temperature equals the physical temperature in real air.

## Quick pre-decision checklist

1. Read every entry in `summary.warnings` and `inferred_face_warnings`.
2. Confirm every loaded body has explicit material properties and `yield_pa` (no fallback steel).
3. Run `sim.converge` and confirm node and element counts actually increase across levels.
4. Check displacement, stress, reaction force, or frequency against a hand estimate (a 10× gap usually means a unit or boundary-condition error).
5. Confirm the active frame/level (`1σ` vs. `3σ`, mode index, time step) in both the viewer and any exported HTML/VTU file, and verify critical margins independently.

## Local macOS packaging note

`scripts/bundle-fea-macos.sh` checks that `../fea-worker` is clean and matches the full commit SHA in `crates/fx-engine-fea/fea-worker.rev` before running `--locked` builds, signs `SolidCraft-FEA.app`, runs a packaging-time smoke check against an isolated `Application Support/SolidCraft-FEA` directory, and writes the exact revisions into `BUNDLE-INFO.txt`. For local solver development only, pass `--allow-unpinned-worker` (the override is recorded in `BUNDLE-INFO.txt`).
