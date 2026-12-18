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
- **Nonlinear points in `sim.sweep` and `sim.optimize`:** a `nonlinear_static` design point that stops short of the requested load (or goes past it) reports no displacement, stress or safety factor; its `error` gives the load factor λ it reached. `sim.optimize` treats such a point as infeasible, so a partial-load result is never ranked against full-load designs. With arc-length control the requested load is `arc_length.max_load_factor`.

### 6. Bodies, loads and the result cache

- **A single-body study stays on its placement.** In an assembly with several copies of one part, a single-body study remembers the copy it was set up on (in the design metadata `com.jtn0123.fea.body-keys`, beside the study list). Renaming or reordering copies keeps it on that copy, and so does an update that sends the study's stored `body` back unchanged; the panel's face picks are taken on that copy too. If that copy is deleted, the study refuses to solve rather than solving the copy that took its name: select the body again (`sim.study.update` with `body`, or the Simulation panel's Bodies list) and check the supports and loads. A study saved before this binding existed binds by body name until it is next updated.
- **A load lists each face once.** A load whose faces (`face_names`, or the same body and face in `face_refs`) repeat a face is refused when the study is created or updated, because the load would apply twice to that face. To load a face twice, add a second load. Two loads may share a face. A study saved before this check that repeats a face is refused at solve with the same message until its loads are rewritten (`sim.study.update` with `loads`).
- **Identical studies share one cached result.** Two studies that differ only in names (study, load, support) key the same solve and share its cache entry. The result each one reads carries its own `study_id`, and, in an assembly, its own body names in `body_summaries` and warnings.
- **Cache entries are checked before use.** Each cached result records the length and SHA-256 of its field files (`fields.meta.json`). A field file that is missing, damaged, or copied from another result is not used: the study solves again. Results cached by builds before this record existed solve again once.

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

## Exporting results for ParaView (`sim.export.vtu`)

- **Which solve is exported:** `sim.export.vtu`, `sim.export.stl` and `sim.report.html` read the study's cached result for the settings it was last solved with in this session, including its tolerance (`tolerance_relative` or `tolerance_absolute_mm`), which changes how curved faces are meshed and so which result is read. After a restart, or for a solve run elsewhere, pass the tolerance it was solved with; otherwise the default tolerance is used and a curved part may solve again. Pass the solve's `solve_hash` to make sure the export is of that solve: if the study, the design, the tolerance or the worker changed since, the export is refused instead of writing a different result.
- **Background jobs:** these exports and the HTML report take `wait` as `sim.solve` does. In the desktop app the default is `wait: false`: the command checks its parameters, returns a `job_id` at once, and `sim.status` gives the export's reply when it is done (`sim.cancel` stops it). Pass `wait: true` to hold the call until the file is written. Scripts and the CLI wait by default.
- **Surface (default):** one `.vtu` of the exterior surface at the default frame (the one the panel opens on). The panel's Export .vtu saves the frame on screen instead.
- **Volume (`volumetric: true`):** the whole volume mesh. Where the cache holds the worker's full-resolution `mesh.vtu`, that file is exported as the worker wrote it. Every CFD (airflow) solve asks the worker for it, so a CFD result exports at full solver resolution without a re-solve. That mesh is one `VTK_VOXEL` cell per solver cell (fluid and solid), with velocity (vector), speed, pressure, temperature (with heat), and `solid` and `body_id` cell markers. A solid study without a cached `mesh.vtu` is re-solved once to get one; if the worker still writes none, rebuild `fea-worker`.
- **CFD result without the full grid:** a result cached before the worker wrote `mesh.vtu`, or a grid too large for a volume `.vtu`, exports from its cached section field instead. That field is a coarse tetrahedral grid (at most 22 × 18 × 18 vertices) with speed, velocity x/y/z, pressure and, with heat, temperature; CFD results have no heat flux. The response then carries a `note` saying it is coarse. To get the full grid, solve the study again with `bypass_cache: true`; a grid too large for a volume `.vtu` stays coarse. A cached `mesh.vtu` that fails its integrity check is solved afresh once, which rewrites it.
- **Shell studies have no volume mesh.** `volumetric: true` on a `shell` study is refused: export the surface `.vtu` instead.
- **Every frame (`all_frames: true`):** one surface `.vtu` per frame (per load increment, time step, frequency, drop-test time, PSD level, or mode shape), with a ParaView `.pvd` collection. `out_path` must name the collection: a missing extension gets `.pvd` (`out` becomes `out.pvd`); `run.vtu`, another extension, a folder (`out/`) or an empty name is refused before anything is written. The default is `<cache>/exports/<study>.pvd`; when a frame name is already taken (a single export of a study named `<study>_0000` took `<study>_0000.vtu`), the series takes the next free name, such as `<study>-<solve>-1.pvd`. The frame files sit beside the `.pvd` as `<stem>_0000.vtu`, `<stem>_0001.vtu`, and so on. An explicit series replaces earlier files of its names: every file is written beside its target first, then the frames and lastly the `.pvd` are moved into place. If any step fails, the earlier series (collection and frames) is put back as it was and the new files are removed, so ParaView never opens a mix of old and new frames. The result's `frames` field gives the count. `all_frames` is surface only; combining it with `volumetric` is refused.
- **Timesteps (what ParaView shows as time):** each frame's timestep is its label's number when every frame has one and they strictly increase; otherwise it is the frame's index (0-based). A time is always in **seconds**, whatever unit its label uses, so a drop test that switches from µs to ms at 1 ms keeps one unit (`t = 263.16 µs` is `0.00026316`, `t = 1.053 ms` is `0.001053`). Per study type:
  - Nonlinear static: the load factor (`λ = 0.50` is `0.5`).
  - Transient thermal: seconds since the start (`t = 12.00 s`).
  - Drop test: seconds since the drop started (`t = 0`).
  - Harmonic: the frequency in Hz (`204.0 Hz` is `204`).
  - Topology optimisation: the iteration index (0 is the uniform start). Its labels are `iter N` and `final`, so the index is used, not N.
  - Modal and buckling mode shapes, random vibration (`1σ RMS`, `3σ Peak`), and CFD: the frame index (0 is the first frame).
  - Labels are rounded (`λ = 0.50`, `t = 12.00 s`), so frames closer together than the rounding step fall back to the index.
- **Panel:** Export .vtu saves the frame on screen. Export All Frames appears beside it for frame-series and mode-shape results and saves the full series with the same `.pvd` naming.

## Quick pre-decision checklist

1. Read every entry in `summary.warnings` and `inferred_face_warnings`.
2. Confirm every loaded body has explicit material properties and `yield_pa` (no fallback steel).
3. Run `sim.converge` and confirm node and element counts actually increase across levels.
4. Check displacement, stress, reaction force, or frequency against a hand estimate (a 10× gap usually means a unit or boundary-condition error).
5. Confirm the active frame/level (`1σ` vs. `3σ`, mode index, time step) in both the viewer and any exported HTML/VTU file, and verify critical margins independently.

## Local macOS packaging note

`scripts/bundle-fea-macos.sh` checks that `../fea-worker` is clean and matches the full commit SHA in `crates/fx-engine-fea/fea-worker.rev` before running `--locked` builds, signs `SolidCraft-FEA.app`, runs a packaging-time smoke check against an isolated `Application Support/SolidCraft-FEA` directory, and writes the exact revisions into `BUNDLE-INFO.txt`. For local solver development only, pass `--allow-unpinned-worker` (the override is recorded in `BUNDLE-INFO.txt`).
