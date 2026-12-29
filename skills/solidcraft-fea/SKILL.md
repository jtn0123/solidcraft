---
name: solidcraft-fea
description: Run, check or optimise SolidCraft FEA, CFD and topology studies over MCP.
---

# SolidCraft FEA

Call `sim.*` via `call_command` in SI (m, Pa, N, °C, s, Hz). See the [guide](../../docs/fx-fea-guide.md).

## Setup
1. Require `worker_available: true` from `sim.ping`. Reuse studies from `sim.study.list`.
2. Take `face_names` from `body_topology`. Rebind on `inferred_face_warnings`.
3. Give each body a CAD material or `material` with `yield_pa`. Resolve steel fallback warnings.
4. Assemblies use `bodies[].key` (`definition`, `occurrence_path`) and `face_refs` like `[{"body":0,"face":"F1:+x"}]`. Confirm `sim.ties.suggest` pairs before writing `ties` or `contacts`.

## Study types (`analysis.kind`)
- `static`, `modal`, `buckle`, `thermal`, `thermal_stress`, `transient_thermal`, `harmonic` (`start_hz`, `stop_hz`, `damping_ratio`).
- `nonlinear_static` (`nonlinear_geometry`, increments, plasticity with `yield_pa`, `contacts`). Never combine `preload_loads` with `arc_length`.
- `drop_test` (`drop_height_m`, `floor_normal`, `duration_s`), `random_vibration` (`psd_table` in Hz and g²/Hz, `direction`, 1σ and 3σ frames).
- `topology_opt` (`volume_fraction`, `penalty`, `preserve_bc_regions`, `symmetry_plane`, `crisp_edges`, `min_member_thickness_m`, one solid).
- `cfd_flow` uses `mode`, `flow_axis`, `inlet_velocity_m_s`. For `internal`, bind `inlet_face_refs` and `outlet_face_refs`. For `external`, use signed XYZ `total_force_n`. `lift_force_n` is unsigned. Check grid warnings and `steady_converged`. One fluid, fixed body, no waves, buoyancy or cavitation. Air benchmarks only. For CHT set `thermal_coupling` and `solid_heat_power_w`. Treat `fluid_conductivity_factor > 1` as indicative.
- Set `fatigue` with `ultimate_pa`, `endurance_pa`, `load_ratio` and `surface` (`polished` for a corrected curve, `ground`, `machined`, `hot_rolled` or `forged`). For linear loads name steady terms in `constant`, e.g. `{"loads":["Weight"],"supports":["Fit"],"temperature":true}` or `{}` if all vary. Check `param_warnings` after edits, `summary.fatigue.cycle` and `fatigue_withheld`. After changing material replace the curve or verify it before setting `confirm_fatigue_materials`.
- For `shell` set `thickness_m`, `face_names` and `offset` (0.5 for one outside skin, 0 for mid-surface).

## Solve and verify
1. Call `sim.solve` with `{"study_id":"bar"}`. On desktop poll `sim.status` with `job_id`, use `sim.cancel` or start with `wait: true`.
2. Check `cached`, `summary.warnings` and `safety_assessment`. Single-solve margins are diagnostic. Hand-check units, loads and magnitudes.
3. `sim.converge` uses 1.5×, 1× and 0.65× meshes. For static and thermal stress each stressed body must gain elements twice and settle within 5% peak stress change from Medium to Fine. A local probe cannot clear a global singularity.
4. For drops inspect all nine `report.impact.runs` (three `dt_scale` values per mesh). Check each body's peaks for stepwise or cumulative changes above 5%. No contact means no impact margin. Even converged margins remain diagnostic. Sampling cannot bound peaks. Energy balance cannot verify stress.

## Iterate and export
Use `sim.sweep` for one parameter or `sim.optimize` for up to four. Provisional winners cannot be applied, even after a separate convergence check.

Use `sim.report.html` (`include_convergence: true`), `sim.export.vtu` (`volumetric` or `all_frames`) or `sim.export.stl` (topology, threshold 0.5, mm). Remodel topology concepts and re-solve as `static`.
