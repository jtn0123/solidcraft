# Acceptance limits: nonlinear analytical benchmarks

Written before the final test runs (timestamp at the top of this file's history below).
Prototype runs were made earlier to choose geometry, meshes and the measurement method;
their results are listed in "Prototype history" so the record is complete.

## Benchmark 1: elastic-plastic bending (`analytical_elastoplastic_bending_moment_curvature`)

Set-up: cantilever `L = 80 mm`, `b = 4 mm`, `h = 10 mm`, clamped at `F1:-x`, pure tip moment
`M` (remote_load, moment about y) on `F1:+x`. `E = 200 GPa`, `ν = 0`, `σy = 200 MPa`,
`H = 20 GPa` (plastic modulus, slope of stress against plastic strain).
Tangent modulus `Et = E H / (E + H)`. Pure bending: no shear, so the curvature is uniform
away from the clamp and the tip load.

Theory: `κy = 2σy/(E h)`, `c = σy/(E κ)`, `M(κ) = 2b [E κ c³/3 + A(h²/8 − c²/2) + Et κ (h³/24 − c³/3)]`
with `A = σy E/(E + H)`. Outer-fibre plastic strain `εp = (σ(h/2) − σy)/H`.

Limits:
- L1. Elastic control (κ = 0.5 κy, linear static, 1.0 mm mesh): `|κ_meas/κ − 1| ≤ 1 %`
  and `max PEEQ ≤ 1e-6`.
- L2. Elastic control tip deflection: `|w_tip / (M L²/(2EI)) − 1| ≤ 2 %` (the tip face
  carries the moment distribution, so the tip is checked more loosely than mid-span κ).
- L3. Plastic κ at 1.0 mm (κ/κy = 1.5 and 3): `|κ_meas/κ − 1| ≤ 1 %`.
- L4. Plastic κ at 1.5 mm: `≤ 2 %`.
- L5. Outer-fibre PEEQ at 1.0 mm (linear fit extrapolated to the outer fibre): `≤ 15 %`.
  Derivation: PEEQ is a nodal average; across one 1 mm element the plastic strain
  changes by `h · ETAN κ / H` (about 2.7e-4 at κ = 1.5 κy), which is about 60 % of the
  outer value, so the nodal average can be biased by tens of percent. 15 % is the
  limit this discretisation can support; the mesh pair checks convergence direction (L6).
- L6. Outer-fibre PEEQ error at 1.0 mm is not larger than at 1.5 mm.
- L7. Elastic core half-depth (zero crossing of the linear fit): `|c_fit − c_th| ≤ 0.5 mm`
  at 1.0 mm (half the quadratic-node spacing), `≤ 0.75 mm` at 1.5 mm.
- L8. Global moment equilibrium of the solved model: `moment_equilibrium_error_rel ≤ 1e-6`.

## Benchmark 2: plane-strain Hertz line contact (`analytical_hertz_contact_force_approach_and_contact_size`)

Set-up: steel cylinder segment (`R = 40 mm`, height 2.5 mm, `E = 200 GPa`, `ν = 0.3`) pressed
onto a polymer block (`E = 3 GPa`, `ν = 0.3`, 40 × 20 mm), slab thickness `t = 0.7 mm`,
plane strain (`u_z = 0` on both z faces of each body), frictionless penalty contact,
approach prescribed `δ` on the segment's top, block base fixed, nonlinear static.
Hertz (Johnson 1985, §4.3): `E* = [(1−ν1²)/E1 + (1−ν2²)/E2]⁻¹`,
`b = sqrt(4 F' R / (π E*))`, `p0 = 2 F' / (π b)`, `F' = F / t`.
Half-space checks: `b/R = 0.05`, `b/D = 0.1` (block depth 20 mm), `b/W = 0.1`.

Limits:
- H1. Force consistency: integral of contact pressure over the block top vs the solver's
  contact normal force: `≤ 2 %`.
- H2. Peak pressure vs `p0` evaluated at the FE force: `|p_max/p0 − 1| ≤ 3 %`.
- H3. Contact half-width from the core of the pressure profile (nodes with `p ≥ 0.3 p_max`,
  fit of `p² = p0² (1 − x²/b²)`) vs `b(F_FE)`: `≤ 3 %` at 0.7 mm.
  At 1.0 mm the same fit scatters by about ±2 % (prototype), so 1.0 mm is reported only.
- H4. Load scaling: for two approaches, `(b2²/b1²) / (F2'/F1') − 1 ≤ 3 %` (Hertz: `b² ∝ F'`).
- H5. Mesh convergence: 1.0 mm vs 0.7 mm `p_max` and `b` agree within 3 %.
- H6. Total half-space error (finite depth, width and curvature) reported as the sum of
  H2–H4 errors; the limit above is the single acceptance criterion for that error.

## What is not limited here
- Full 3D bending of a rectangular section: the uniaxial beam theory assumes free lateral
  strain. The FE discrepancy at 1.0 mm (outer PEEQ −11 %, slope −20 %) shrinks at 0.7 mm
  (−7 %, −8 %) in a scratch run; it is reported as discretisation, not as a 3D effect.
- Sphere (3D) Hertz with F ∝ δ^1.5 is not tested: a 3D cap model was too costly at
  affordable mesh sizes (factorisation limit, see the prototype history).

## Prototype history (seen before the limits above were fixed)
- Bending 1.0 mm, κ/κy = 1.5: κ err −0.19 %; outer PEEQ (fit) −11 %; core −0.19 mm; ~14.5 s nonlinear solve.
- Bending 0.7 mm, κ/κy = 1.5 (scratch): κ err −0.1 %; outer PEEQ −7 %; core −0.03 mm; 80 s solve.
- Hertz 3D sphere cap (R = 20 mm): killed (CPU and factor limit); not used.
- Hertz plane strain, force control, 0.5 mm: contact carried 72 of 128 N; the rest went through
  stabilising springs (solver warning). Abandoned: force control on a contact-only body.
- Hertz plane strain, displacement control, 0.7 mm, δ = 150 µm: F 179.8 N (∫p) / 179.4 N (summary),
  p_max +0.8 %, b +0.4 % (core fit); 54 s solve.
- Hertz plane strain, 1.0 mm, δ = 150 µm: F 257.8 / 256.1 N/m·t, p_max +0.3 %, b core +2.0 %; 39 s.
- Hertz plane strain, 1.0 mm, δ = 75 µm: p_max +0.1 %, b core −2.1 %; 32 s.

## Later: the same cases at the settings of a new study (worker tests `solid_cases.rs`)

Large deformation on, default load steps, the solver's own mesh. Limits as above for the beam and the sphere, 3 % for the elastica (that of the case at PL²/(EI) = 1),
0.5 % for the squeezed bar. Written before the first run, which was blind.

- Sphere, elastica at 5 and 10, squeezed bar: all met on the first run.
- Beam: **missed on the solver's own mesh** (4 mm in a 10 mm deep beam): outer stress +6.9, +4.5 and −4.3 % of σy against 2 %, outer PEEQ −13.5 % against 8 %,
  RMS after unloading 8.5 % against 5 %, curvature bent back +4.7 % against 4 %. At 3 mm two limits are still missed: outer stress +2.4 % at 1.5 κy, with a warning, and RMS after unloading 5.9 %, without one. At 2 and 1.5 mm all are met.
  At 1.2 κy the outer PEEQ is 57 % too low on the solver's own mesh and 21 % at 2 mm, both with the warning.
  The limits stand. The automatic mesh was not refined for every study at that time, because of the cost.
- Next round: the solver now meshes the yielded zone finer by itself and solves again, so the beam is held to **all** the limits above on its own mesh, and meets them: outer stress +0.53, −0.15, +0.49, −0.15 % of σy, outer PEEQ −2.0, −1.2, −1.2, −0.5 %, curvature −0.14, −0.89, −1.62, +2.36 %, RMS after unloading 3.0 %.
  The refinement was developed on this beam and on the steel strip below, so these rows are not blind. A first version looked at the depth of the zone only; it missed five limits at 3 κy (curvature −2.8, unloaded −6.1, bent back +8.3 %) and was given the thickness of the part as a second measure.
- Unloading the sphere with large deformation on: not possible. A pressure that follows its face cannot be ramped after a preload, and the study is refused.

## Later still: strips that harden by 1 % of E (the app's default), at the settings of a new study

Limit, written before the runs: 10 % on movement, curvature, outer stress (of σy) and outer PEEQ over the middle half, and no word about the mesh. Theory: uniaxial fibres, plane sections; end movement of an arc for a couple, `∫ κ(P x) x dx + 6PL/(5GA)` for a force.

| Case | Movement | Curvature | Outer stress | Outer PEEQ | |
|---|---:|---:|---:|---:|---|
| Steel 100 × 10 × 6 mm, σy 250 MPa, couple 20.718 N m (2 κy) | −3.44 % | −2.68 % | +2.06 % | −5.21 % | a reviewer's case, known: −28 % in the movement before |
| Aluminium 80 × 8 × 4 mm, σy 120 MPa, couple, 1.6 κy | −2.52 % | −1.41 % | +4.32 % | −7.81 % | blind, met on the first run |
| Steel 120 × 12 × 8 mm, σy 235 MPa, end force, 2.2 κy at the clamp | −3.68 % | | | | blind, met on the first run |

Survey, not in a test, steel strip on its own mesh, movement / outer stress / outer PEEQ: 1.2 κy −1.7, +6.5, **−31 %** (warned); 1.5 κy −0.7, +3.9, −3.7 %; 2.5 κy −6.1, +1.9, −7.3 %; 3 κy −8.7, +1.7, −9.5 %.

The sizes in the warning come from the steel strip at 1.2, 1.5, 2 and 3 κy with 1 and 10 % hardening on meshes of 5, 3, 2 and 1.5 mm. At worst: 3 and 5 mm, zone under one element: PEEQ −99 %, stress +34 % of σy, movement −38 %; 1.5 and 2 mm, zone under 0.7 elements: −53, +10, −1.3 %; above 0.8 elements: −11, +4, −10 %. The message used to name neither the movement nor errors of that size.
