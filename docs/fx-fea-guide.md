# SolidCraft FEA Practical Guide: Interpreting Results and Limits

This guide explains how to tell validated SolidCraft FEA outputs from indicative estimates, what warnings mean, and what to verify before making a design decision. All command inputs and results use canonical SI units (`m`, `Pa`, `N`, `°C`, `s`, `Hz`, `W`, `kg/m³`).

## Validated outputs vs. indicative estimates

| Study / output | Status | What to check |
|---|---|---|
| Linear static, modal, buckling, steady/transient conduction on smooth geometry | Quantitative within model assumptions | `warnings`, `equilibrium_error_rel`, `min_scaled_jacobian`, and `sim.converge` |
| Peak stress at a sharp corner, point load, or edge support | **Unbounded (singularity)** | Run `sim.converge`; `ProbablySingular` withholds safety factor |
| CHT solid temperature (`cfd_flow` with `thermal_coupling: true`), new solves | Benchmarked for laminar, steady flow on a coarse grid; mesh sensitivity of a few kelvin | `summary.cfd.convergence`, `summary.warnings`, `min_temperature_c` |
| CHT from results saved before the real-air solver (`fluid_conductivity_factor > 1`) | **Indicative only** | `summary.cfd.fluid_conductivity_factor`, `summary.warnings`, `#cfd-temperature-indicative` in HTML report; solve again |
| CFD run with `steady_converged: false` | **Unsettled transient snapshot** | `summary.cfd.convergence.stop_reason` (`step_limit`) and `"Not converged"` warning |
| Topology optimisation (`topology_opt`) | **Conceptual layout only** | Export STL (`sim.export.stl`), remodel with real CAD features, re-solve as `static` |

### 1. Conjugate heat transfer (CHT)

When `cfd_flow` runs with `thermal_coupling: true`, `fea-worker` solves the air and the solid together. The air enters at `inlet_temp_c` and carries heat with its real conductivity (about 0.0257 W/(m·K) at 20 °C). Every solid body with a density, a conductivity and a specific heat generates its share of `solid_heat_power_w`. New results therefore leave `summary.cfd.fluid_conductivity_factor` absent and carry no indicative-only warning.

- **What is checked:** on the 20 mm aluminium cube (5 W, 2 m/s air), the worker's self-test gives a solid temperature rise of about 42 K over the inlet, a global energy balance that closes to 1.7 × 10⁻¹², and no temperature below the inlet. The worker's benchmarks are the Shah & London laminar square-duct Nusselt number (within 5.5 %) and a 1-D advection–diffusion problem solved up to a cell Péclet number of 1000.
- **Scope:** a coarse Cartesian lattice-Boltzmann grid over voxelised CAD. It is validated for laminar, steady flow. It is not validated for turbulence (a flow too fast for the grid switches on a Smagorinsky subgrid model and warns; treat those numbers as estimates), for radiation, or for features much smaller than `cell_size_m`.
- **Mesh sensitivity:** the coarser end-to-end gate gives about 57.8 °C (a rise of about 38 K) against about 42 K on the finer self-test grid. Refine `cell_size_m` before using a part temperature as a design number.
- **Older results:** a result saved before this solver change may carry `fluid_conductivity_factor > 1`. The old solver raised the air's conductivity (about 31.5× for the cube) to keep the coarse grid stable. That overstated the heat the air takes from the part, so the cube's solid rise came out near 9 K instead of about 42 K. Such results stay marked indicative only: the Simulation panel shows `Max Solid T (indicative only: ...)`, and `sim.report.html` carries `#cfd-temperature-indicative`. Solve the study again to get the real-air result.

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

## Worked examples: a verified solve and a checked CHT result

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

### Checked CHT result (heated 20 mm aluminium cube in 2 m/s air)

Setup: `cfd_flow` (`mode: "external"`, `thermal_coupling: true`, `inlet_velocity_m_s: 2.0`, `inlet_temp_c: 20.0`, `solid_heat_power_w: 5.0`) on a 20 mm aluminium cube, with the air at its real conductivity.

- **Coarse end-to-end gate** (`max_steps: 2500`): drag coefficient `Cd ≈ 1.14`, peak solid temperature `≈ 57.8 °C` (a rise of about 38 K), coldest air `20.0 °C` (no undershoot), and the solid hotter than the air.
- **Worker self-test** (finer grid): solid rise `≈ 42 K`, `Cd ≈ 1.11`, energy-balance error `1.7 × 10⁻¹²`.
- **Why this is a usable estimate:** the energy balance closes, the air never drops below its inlet, and the drag is in the range expected for a cube (about 1.05, raised by wind-tunnel blockage). These checks test the solver's numerics; they do not measure the physical cube. Refine the grid and compare before relying on a temperature margin.

## Quick pre-decision checklist

1. Read every entry in `summary.warnings` and `inferred_face_warnings`.
2. Confirm every loaded body has explicit material properties and `yield_pa` (no fallback steel).
3. Run `sim.converge` and confirm node and element counts actually increase across levels.
4. Check displacement, stress, reaction force, or frequency against a hand estimate (a 10× gap usually means a unit or boundary-condition error).
5. Confirm the active frame/level (`1σ` vs. `3σ`, mode index, time step) in both the viewer and any exported HTML/VTU file, and verify critical margins independently.

## Local macOS packaging note

`scripts/bundle-fea-macos.sh` checks that `../fea-worker` is clean and matches the full commit SHA in `crates/fx-engine-fea/fea-worker.rev` before running `--locked` builds, signs `SolidCraft-FEA.app`, runs a packaging-time smoke check against an isolated `Application Support/SolidCraft-FEA` directory, and writes the exact revisions into `BUNDLE-INFO.txt`. For local solver development only, pass `--allow-unpinned-worker` (the override is recorded in `BUNDLE-INFO.txt`).
