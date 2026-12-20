---
name: solidcraft-fea
description: Use when running FEA, CFD or topology studies on SolidCraft designs over MCP, checking results or iterating a design to a target.
---

# SolidCraft FEA

Studies live in the design. `fea-worker` solves them. Call `sim.*` via `call_command` in SI (m, Pa, N, °C, s, Hz). See the [practical guide](../../docs/fx-fea-guide.md).

## Setup
1. Stop unless `sim.ping` returns `worker_available: true`. Check `sim.study.list` for studies to reuse.
2. Use face names from `body_topology` in `face_names`. Rebind on `inferred_face_warnings`.
3. Assign CAD material or `material` with `yield_pa` per loaded body. Resolve steel fallback warnings.
4. Assemblies use `bodies[].key` with `definition` and `occurrence_path`, and `face_refs` like `[{"body":0,"face":"F1:+x"}]`. Confirm pairs from read-only `sim.ties.suggest` before writing `ties` or `contacts`.

## Study types (`analysis.kind`)
- `static`, `modal`, `buckle`, `thermal`, `thermal_stress`, `transient_thermal`, `harmonic` (`start_hz`, `stop_hz`, `damping_ratio`).
- `nonlinear_static` (`nonlinear_geometry`, increments, plasticity with `yield_pa`, `contacts`). Never combine `preload_loads` with `arc_length`.
- `drop_test` (`drop_height_m`, `floor_normal`, `duration_s`), `random_vibration` (`psd_table` pairs in Hz and g²/Hz, `direction`, 1σ and 3σ frames).
- `topology_opt` (`volume_fraction`, `penalty`, `preserve_bc_regions`, `symmetry_plane`, `crisp_edges`, `min_member_thickness_m`, single solid).
- `cfd_flow` (`external` or `internal` with `inlet_faces`/`outlet_faces`, `flow_axis`, `inlet_velocity_m_s`). CHT uses `thermal_coupling` and `solid_heat_power_w`. Treat `fluid_conductivity_factor > 1` as indicative and `steady_converged: false` as unsettled. Check CHT against laminar, steady-flow assumptions.
- Extras include `fatigue` (`ultimate_pa`, `endurance_pa`, `mean_stress`) and `shell` for static/modal (`thickness_m`, `face_names`, one skin only with `offset` 0.5 or mid-surface 0).

## Solve and verify
1. `sim.solve` takes `{"study_id":"bar"}`. For desktop jobs poll `sim.status` with `job_id`, use `sim.cancel` or set `wait` to `true` when starting the job.
2. Check `cached`, `summary.warnings` and `safety_assessment` (`status`, `reason`, `diagnostic_safety_factor`, which can be `null`). A single solve gives at most a diagnostic margin. Hand-check loads, units and magnitudes.
3. `sim.converge` checks three meshes (1.5×, 1×, 0.65× base size). For static/thermal stress, each stressed body must gain elements twice and settle within 5% peak stress change from Medium to Fine. A local `face_name` or `probe_point_m` cannot clear a global singularity.
4. For drops, `sim.converge` runs three `dt_scale` values per mesh at fixed duration (default 0.85, then 0.425, 0.2125). Inspect all nine `report.impact.runs`. The sampled factor range cannot bound true peaks. Check each body's peaks for changes above 5% per step or cumulatively in one direction. No contact means no impact margin. Even if `report.verdict` is `converged`, impact safety stays `diagnostic`. Energy balance cannot verify stress. More frames only change sampling.

## Iterate and export
Use `sim.sweep` for one parameter or `sim.optimize` for up to four. Provisional winners cannot be applied. A separate `sim.converge` does not unlock Apply Optimal.

Use `sim.report.html` (`include_convergence: true` for refinement), `sim.export.vtu` (`volumetric` for a volume mesh or `all_frames` for a surface series) or `sim.export.stl` (topology, threshold 0.5, mm). Remodel topology concepts and re-solve as `static`.
