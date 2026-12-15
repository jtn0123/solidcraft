---
name: solidcraft-fea
description: Use when running a finite element study on a SolidCraft design over MCP (stress, modes, buckling, heat, nonlinear, transient, frequency response, assemblies), checking a result can be trusted, or iterating a design to a target.
---

# SolidCraft FEA

## Overview
Studies live in the design; the `fea-worker` process solves them. Call each `sim.*` command with `call_command` (or in a `batch`). SI units: m, Pa, N, °C, s, Hz.

## Before the first call
1. `sim.ping`: `worker_available` must be true; otherwise stop and say the worker is missing.
2. `sim.study.list`: reuse or `sim.study.update` a study before creating one; `sim.study.delete` only on request.
3. `body_topology` gives face `name`s. Bind loads and constraints by `face_names` only; never guess a face from nearness. A `sim.solve` with `inferred_face_warnings` is not done: rebind.
4. Material: the body's CAD material is used when it has elastic data (`use_cad_material`); a `material` is the override. Never invent values: ask, or name the assumed grade.

## Study types (`analysis.kind`)
- `static`; `modal` (`modes`, `min_hz`, `max_hz`); `buckle` (`modes`, `shift`).
- `thermal`; `thermal_stress` (`reference_temp_c`, material `thermal_expansion_1_k`).
- `nonlinear_static`: `nonlinear_geometry` (large deformation), `initial_increment`, `max_increments`, `line_search`; plasticity from `yield_pa` plus `hardening_modulus_pa` (bilinear); unilateral `contacts`.
- `transient_thermal`: `end_time_s`, `dt_s`, `initial_temp_c`, `theta`; material `specific_heat_j_kg_k`, `density_kg_m3`.
- `harmonic`: `start_hz`, `stop_hz`, `points`, `damping_ratio`, `log_spacing`.

Thermal kinds need `conductivity_w_m_k` and thermal loads (temperature, heat flux, convection, heat generation).

## Assemblies
- `bodies`: one entry per body, keyed `{"definition":…,"occurrence_path":[…]}`; a face is `face_refs` `{"body":i,"face":"…"}`, `i` the index in `bodies`.
- `sim.ties.suggest` is read-only: it lists touching face pairs. Show them; write confirmed ones into `ties` (bonded) or `contacts` (separating, `nonlinear_static` only) with `sim.study.update`. Never tie unconfirmed pairs.

## Solve and verify
1. `sim.solve {"study_id":…}`: read `summary` (peak von Mises, displacement, safety factor, frequencies or load factors) and `cached`.
2. `sim.converge`: three mesh levels on the peak, a `face_name` or `probe_point_m`. A peak that keeps rising at a sharp corner or point load is a singularity: report the stress away from it and say the safety factor is withheld. Never quote an unconverged peak.
3. Compare with a hand estimate (beam formula, Euler load); a factor-of-ten miss is a setup error.
4. `sim.report.html` (`include_convergence:true`) for the record; `sim.export.vtu` (`volumetric` for the full mesh) for other viewers.

## Design iteration
- Change user parameters, never raw dimensions; each change re-solves only what is stale.
- `sim.sweep` runs a study over a list of parameter values; without it, loop `parameters.change` then `sim.solve`, at most 8 candidates.
- Stop at the target; report the winner, its margin, each candidate and whether it converged.

## Red flags

| Thought | Do instead |
|---|---|
| "The face nearest the load point" | `body_topology` names; bind by name. |
| "Peak stress is the answer" | `sim.converge` first; corners lie. |
| "Steel is about 200 GPa" | Use the CAD material or ask. |
| "These faces touch, tie them" | `sim.ties.suggest`, then confirm. |
