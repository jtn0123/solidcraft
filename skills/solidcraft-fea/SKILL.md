---
name: solidcraft-fea
description: Use when running a finite element, CFD or topology study on a SolidCraft design over MCP (stress, modes, buckling, heat, nonlinear, dynamics, fatigue, airflow, assemblies), checking a result can be trusted, or iterating a design to a target.
---

# SolidCraft FEA

Studies live in the design; the `fea-worker` process solves them. Call `sim.*` with `call_command`. SI units: m, Pa, N, °C, s, Hz.

## Before the first call
1. `sim.ping`: `worker_available` must be true, else stop, say so.
2. `sim.study.list`: reuse or update a study before creating one.
3. `body_topology` gives face `name`s. Bind by `face_names` only, never by nearness; `inferred_face_warnings` means rebind.
4. Material: the CAD material with elastic data, else `material`. With neither it solves as steel and `warnings` names the body: assign one or ask; never invent values.

## Study types (`analysis.kind`)
- `static`; `modal`; `buckle`; `thermal`; `thermal_stress`.
- `nonlinear_static`: `nonlinear_geometry`, increments, plasticity (`yield_pa`), `contacts`; `arc_length` traces snap-through; `preload_loads` names bolt loads ramped first (not with `arc_length`).
- `transient_thermal`; `harmonic` (`start_hz`, `stop_hz`, `damping_ratio`).
- `drop_test`: `drop_height_m`, `floor_normal`, `duration_s`.
- `random_vibration`: `psd_table` `[[hz, g²/Hz]]`, `direction`; 1σ and 3σ frames.
- `topology_opt`: `volume_fraction`, `penalty`, `preserve_bc_regions` (default true), `symmetry_plane` (`x`/`y`/`z`), `crisp_edges` (default true), `min_member_thickness_m` (0 = none). Single solid only.
- `cfd_flow`: `mode` `external` (drag, lift) or `internal` (pressure drop; `inlet_faces`/`outlet_faces`), `flow_axis`, `inlet_velocity_m_s`; `thermal_coupling` + `solid_heat_power_w` for solid–air heat transfer. Needs no supports or loads.

Study extras: `fatigue` (`ultimate_pa`, `endurance_pa`, `mean_stress`) gives S–N life; `shell` (`thickness_m`, `face_names`, `offset`) idealizes a thin wall (static, modal): name one skin (`offset` 0.5 puts the wall behind it) or each wall's mid-surface, never both skins or every face.

## Assemblies
`bodies` keyed `{"definition","occurrence_path"}`; faces as `face_refs` `{"body":i,"face"}`. `sim.ties.suggest` is read-only: confirm pairs before writing `ties` or `contacts`.

## Solve and verify
1. `sim.solve {"study_id"}`: read `summary`, `cached` and `warnings`. In the app window, solve, converge, sweep and optimize return a `job_id` at once: poll `sim.status {"job_id"}` every few seconds (`progress`, then `result`); `sim.cancel` stops it; `"wait": true` blocks.
2. `sim.converge` on the peak, a `face_name` or `probe_point_m`. A peak rising at a sharp corner is a singularity: report stress away from it.
3. Check a hand estimate: 10× off is a setup error.
4. `sim.report.html` for the record; `sim.export.vtu` for other tools; `sim.export.stl` (`threshold` 0.5) saves a topology result as a closed STL (mm).

## Design iteration
- Change user parameters, never raw dimensions; only stale stages re-solve.
- `sim.sweep`: one parameter over values. `sim.optimize`: up to 4 `variables`, an `objective`, `constraints`; apply the best values with `parameters.change`.
- Report the winner, its margin, each candidate and whether it converged.

## Red flags

| Thought | Do instead |
|---|---|
| "The face nearest the load" | Bind by `body_topology` name. |
| "Peak stress is the answer" | `sim.converge` first. |
| "Steel is about 200 GPa" | CAD material or ask. |
| "The topology layout is the part" | Export STL, remodel, re-solve as `static`. |
