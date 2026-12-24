# Acceptance limits: plastic strain recovery, unloading, reversed yielding, plastic sphere

Written 2026-12-21, after the prototypes listed at the end and before the final test runs.
The limits come from the derivations here or from the task (5 % at 1.0 mm, 8 % at 1.5 mm); none was
changed after a final run. Several prototype results were already known, and are listed, so these
limits are not blind predictions.

Notation: E = 200 GPa, σy = 200 MPa, H = 20 GPa (slope of stress against plastic strain),
Et = EH/(E+H), beam 80 × 4 × 10 mm (h = 10 mm), κy = 2σy/(Eh). "PEEQ" is equivalent plastic strain.

## Y. Outer-fibre plastic strain in bending (existing bending test, tightened)
εp(outer) = (E/(E+H)) (κh/2 − σy/E). A relative curvature error δ gives the relative PEEQ error
δ κ/(κ − κy), so 3δ at κ = 1.5 κy. With the test's own curvature limits (1 % at 1.0 mm, 2 % at
1.5 mm) that is 3 % and 6 %. Linear recovery is exact inside fully plastic elements; 2 % is left for
strain jumps between elements.
- Y1. 1.0 mm: 5 %. Y2. 1.5 mm: 8 %. Both for the mean of the nodal values on the top and bottom
  faces within 0.6 mesh sizes of mid-span, and for the straight-line fit used before.
- Y3. The summary maximum is not below the largest value of the surface field (f32 rounding 1e-6).

## U. Unloading the bent beam: +M as preload, then −M, with M = M(3 κy)
Section analysis with fibres integrated by a 1D return map (no plane-strain or shear effects, ν = 0).
Nothing yields again on unloading (elastic change at the outer fibre M h/(2I) = 1.586 σy, below
σy + σ(peak) = 2.18 σy), so κr = κ1 − M/(EI) = 1.4141 κy and σr = σ(z) − M z/I.
- U1. Curvature in the preload frame (load factor 0.5): 1 % at 1.0 mm, 2 % at 1.5 mm (as the
  existing test).
- U2. Residual curvature: the U1 error times κ1/κr = 2.12: 2 % at 1.0 mm, 4 % at 1.5 mm.
- U3. Residual stress at the outer fibre (theory −80.7 MPa): it is the difference of 236 and
  317 MPa; 1 % of the larger is 3.2 MPa, so 2 % of σy (4 MPa) for the mean over mid-span.
- U4. Residual stress over the depth, side-face nodes over mid-span, RMS error over σy: the profile
  has a kink at the core edge with slope change (E − Et)κ1 = 109 MPa/mm. Linear recovery across an
  element of size s can miss a kink by about 0.21 × slope × s = 23 MPa (11 % of σy) at 1.0 mm, on
  the nodes within about one element of the two kinks (a third of the depth at 1.0 mm, half at
  1.5 mm), decaying to zero there (RMS about half the peak): 0.11 × 0.5 × √0.33 = 3 % at 1.0 mm,
  0.17 × 0.5 × √0.5 = 6 % at 1.5 mm. Limits 3 % and 5 %.
- U5. Outer PEEQ after unloading equals the value at the peak: 5 % and 8 % (as Y).

## R. Reversed yielding: +M as preload, then −2M (net −M), 1.5 mm
Same fibre integration with isotropic hardening: κ = −1.2970 κy, outer stress ∓271.5 MPa, outer
PEEQ 3.574e-3 (it was 1.818e-3 at +M).
- R1. Curvature: the FE beam is too stiff in both legs, by at most 2 % of the plastic part of each.
  The second leg spans 4.30 κy, of which 2.71 κy is plastic: 0.054/1.297 = 4 %. Limit 4 %.
- R2. Outer stress 2 % of σy. R3. Outer PEEQ 8 %.

## B. Uniaxial bar (40 × 10 × 10 mm, ν = 0.3, rollers)
Uniform stress, so the FE answer is exact to solver and f32 precision: 1e-4 relative on everything.
- B1. 1.25 σy, then to zero: axial strain εp = 2.5e-3, lateral −εp/2 (no volume change), PEEQ 2.5e-3.
- B2. 1.25 σy, then −1.2 σy: no new plastic strain, since isotropic hardening moved the yield stress
  to 1.25 σy both ways. (Kinematic hardening would yield again at −0.75 σy.)
- B3. 1.25 σy, then −1.5 σy: PEEQ (1.5 − 1)σy/H = 5e-3, axial plastic strain 2.5e-3 − 2.5e-3 = 0.
- B4. The bar bonded to an identical bar without a hardening modulus (stays elastic), pulled to
  1.25 σy: PEEQ is exactly 0 at every node of the elastic bar, and within 1 % of 2.5e-3 on the far,
  loaded face of the yielding one, four widths from the joint. (Corrected before any run: the two
  bars contract differently, so the strain next to the joint is not uniform.)

## S. Thick spherical shell under internal pressure, perfectly plastic (H = 0)
a = 10 mm, b = 20 mm, ν = 0.3, octant with symmetry planes, plastic to c = 14 mm (Hill 1950, ch. V).
On a radial path |σθ − σr| is the equivalent stress for Mises and Tresca alike, so the solution is
exact for the solver's Mises law; no error bound for the yield criterion is needed.
p = 2σy ln(c/a) + (2σy/3)(1 − c³/b³) = 222.19 MPa. PEEQ = 2(1 − ν)(σy/E)(c³/r³ − 1).
- S1. Mean radial and hoop stress on the bore, and mean hoop stress outside: 2 % of σy.
- S2. RMS error of both stresses over all surface nodes (bore, outside, symmetry planes): 2 % of σy
  at 1.25 mm, 3 % at 2 mm.
- S3. Elastic-plastic radius from the PEEQ field (fit of PEEQ against 1/r³ over r < c − 1 mm): 2 %.
- S4. Displacement of the outer surface, u(b) = (1 − ν)σy c³/(E b²): 2 %.
- S5. Bore PEEQ (mean): linear interpolation error f″s²/8 of c³/r³ at r = a is 2.4 % × (s/mm)² of
  the bore value: 3.7 % at 1.25 mm, 9.4 % at 2 mm. Limits 5 % and 10 %.
- S6. Unloading (p, then −p): p is below twice the first-yield pressure (233.3 MPa), so the unloading
  is elastic and the residual state is the loaded one less Lamé's. Bore residual hoop stress
  (−180.9 MPa) 2 % of σy; RMS of both stresses 3 % of σy at 2 mm; residual u(b) 1 % × 4.80/1.47 = 3 %.

## Prototype history (seen before these limits were fixed)
All with the new recovery, through the application's command line (`runs/`, `py/`).
- Bending κ/κy = 1.5, 1.0 mm: integration points within 2 % of the outer value (RMS); outer face mean
  −17.3 % with the old recovery, −2.2 % with the new; side fit −10.8 % and −0.1 %.
- 1.5 mm: outer face −25.9 % and −2.2 %; side fit −25.4 % and −1.1 %. κ/κy = 3, 1.0 mm: −8.3 %, −0.6 %.
- Unload from 3 κy: κr −0.8 % (1.5 mm), −0.7 % (1.0 mm); outer residual within 0.2 % of σy;
  depth RMS 2.2 % and 1.4 % of σy (all nodes); largest single error 19 % and 12 %, at the kinks.
- Reversed: κ +0.9 % (1.5 mm), +0.7 % (1.0 mm); outer stress +0.2 %; outer PEEQ −0.4 %.
- Bar: all within 1e-12.
- Sphere 2 mm and 1.25 mm: bore stresses within 0.4 % of σy, RMS 0.7 % and 0.4 %, c within 0.02 %,
  u(b) within 0.04 %, bore PEEQ −0.6 % and −0.4 % (old recovery −12.3 % and −10.6 %). Unloaded, 2 mm:
  bore hoop +0.2 % of σy, u(b) −0.1 %.
- Not run before this list: B4, and Y3 in the application.

## After the limits were fixed
- First run of the final tests: all limits passed. No limit was changed.
- The unloading test took 144 s on a busy machine (13 increments at 1.0 mm). Its initial increment
  was changed from 0.25 to 0.5 for speed; curvature and stress moved by at most 0.13 % of σy. It passed
  again.
- The same tests with the previous recovery fail where expected: bending −17.2 %, unloading −8.6 %,
  sphere plastic radius +6.4 % and bore PEEQ −12.3 %. The bar passes with both, being uniform.
- U4 at 1.5 mm measured 2.7 %, against the 5 % limit; R has no depth limit (3.3 % measured).
