---
name: solidcraft-fea
description: Use when running a finite element, CFD or topology study on a SolidCraft design over MCP (stress, modes, buckling, heat, nonlinear, dynamics, fatigue, airflow, assemblies), checking a result can be trusted, or iterating a design to a target.
---

# SolidCraft FEA

Studies live in the design; `fea-worker` solves them. Call `sim.*` via `call_command`. SI: m, Pa, N, °C, s, Hz. Estimates vs. validated outputs & examples: [docs/fx-fea-guide.md](../../docs/fx-fea-guide.md).

## Before the first call
1. `sim.ping`: `worker_available` must be true or stop.
2. `sim.study.list`: reuse/update a study before creating one.
3. `body_topology` gives face `name`s. Bind by `face_names` only; `inferred_face_warnings` means rebind.
4. Material: CAD elastic material or `material`. Else it falls back to steel and warns: assign real data (`yield_pa` per loaded body) or ask.

## Study types (`analysis.kind`)
- `static`; `modal`; `buckle`; `thermal`; `thermal_stress`.
- `nonlinear_static`: `nonlinear_geometry`, increments, plasticity (`yield_pa`), `contacts`; `arc_length` (snap-through); `preload_loads` (bolts first; not with `arc_length`).
- `transient_thermal`; `harmonic` (`start_hz`, `stop_hz`, `damping_ratio`).
- `drop_test`: `drop_height_m`, `floor_normal`, `duration_s`.
- `random_vibration`: `psd_table` `[[hz, g²/Hz]]`, `direction`; 1σ & 3σ frames.
- `topology_opt`: `volume_fraction`, `penalty`, `preserve_bc_regions` (true), `symmetry_plane` (`x`/`y`/`z`), `crisp_edges` (true), `min_member_thickness_m` (0 = none). Single solid only.
- `cfd_flow`: `mode` `external` (drag, lift) or `internal` (`inlet_faces`/`outlet_faces`), `flow_axis`, `inlet_velocity_m_s`; `thermal_coupling` + `solid_heat_power_w` for CHT (real air conductivity; older results with `fluid_conductivity_factor > 1` => indicative solid T only; `steady_converged: false` => unsettled). No supports/loads needed.

Extras: `fatigue` (`ultimate_pa`, `endurance_pa`, `mean_stress`); `shell` (`thickness_m`, `face_names`, `offset`) for thin walls (`static`, `modal`): one skin (`offset` 0.5) or mid-surface, never both skins or all faces.

## Assemblies
`bodies` keyed `{"definition","occurrence_path"}`; faces via `face_refs` `{"body":i,"face"}`. `sim.ties.suggest` is read-only: confirm pairs before writing `ties`/`contacts`.

## Solve and verify
1. `sim.solve {"study_id"}`: check `summary`, `cached`, `warnings`. In the app, async jobs return `job_id`: poll `sim.status`; `sim.cancel` stops; `"wait": true` blocks.
2. `sim.converge` on peak, `face_name` or `probe_point_m`. Rising corner stress is a singularity: probe away. Mesh counts must grow across levels.
3. Hand check: 10× off = setup error.
4. `sim.report.html`; `sim.export.vtu` (CFD `volumetric`: full grid or coarse + `note`; `all_frames`: `.pvd`); `sim.export.stl` (`threshold` 0.5, mm).

## Design iteration
- Change user parameters, not raw dimensions; only stale stages re-solve.
- `sim.sweep` (one parameter); `sim.optimize` (≤ 4 `variables`, `objective`, `constraints`; apply winner via `parameters.change`). Report winner, margin, candidates, convergence.

## Red flags

| Thought | Do instead |
|---|---|
| "Face nearest the load" | Bind by `body_topology` name. |
| "Peak stress is the answer" | `sim.converge` first. |
| "Steel is ~200 GPa" | CAD material or ask. |
| "Topology layout is the part" | Export STL, remodel, re-solve `static`. |
| "CHT temperature is validated" | Laminar, steady, coarse-grid only; older `fluid_conductivity_factor > 1` results are indicative ([guide](../../docs/fx-fea-guide.md)). |
