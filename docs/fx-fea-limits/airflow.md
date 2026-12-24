# Acceptance limits: airflow benchmarks

Written 2026-12-21 23:43, before the final runs. Prototype results already seen are listed at
the end; quantities marked **blind** had never been run when their limit was set. A limit is not
changed after a miss: the miss is reported here instead (see "Results").

Air: rho = 1.204 kg/m3, mu = 1.825e-5 Pa s, k = 0.0257 W/(m K), cp = 1007 J/(kg K).
"Default" means cell size 0 (automatic) and a 10 000-step limit.

## References

- Square duct, developing laminar flow: Shah and London's correlation as printed in
  arXiv:2502.07678, Eq. 20 (K = 1.43, C = 0.00029, f Re = 56.908).
- Round bore, developing laminar flow: Hagen-Poiseuille (f Re = 64, exact) plus the entrance loss
  from marching the boundary-layer equations from a uniform inlet (`pipe_entry.py`, written for
  this work). Total drop / (rho U2/2) at x/(D Re) = 0.025, 0.05, 0.1, 0.2: 2.726, 4.424, 7.648,
  14.049, unchanged to 0.05 % between 60 and 120 radial cells; the entrance loss tends to 1.249.
- Sphere drag: the Clift, Grace and Weber standard curve (24/Re)(1 + 0.1935 Re^0.6305), as given in
  R. S. Subramanian's Clarkson University notes "Drag on spherical particles":
  2.735, 1.087, 0.776 at Re 20, 100, 200.
- Cube, face-on, Re 300: 0.804 (Saha et al.), 0.833 (Saha), 0.855 (computed there); Re 1000: 0.883
  (Khan et al. 2018, measured), 0.968 (Khan et al. 2020), 0.984 (computed there). All as tabulated in
  arXiv:2512.17534, table SI 5.
- Sphere heat transfer: Ranz-Marshall Nu = 2 + 0.6 Re^1/2 Pr^1/3 as given in Duan, He and Duan,
  Sci. Rep. 5:12304 (2015).

## Limits

- **A1. Duct and bore pressure drop, default grid: within 8 %.** Budget: 10 cells across give a
  second-order wall error of up to about (2/10)2 = 4 %; the inlet and outlet pressures are read one
  cell apart from the ends (1 to 2 % of the length at L/D 10 to 5); the references neglect axial
  diffusion at the inlet (order 1/Re, 1 to 2 %); the steady rule leaves up to 0.4 %. Sum 8 %, and the
  worker's existing Gate 15 already uses 8 % for its square duct.
- **A2. Same on an explicit 16-cell grid: within 6 %** (wall error 1.6 %, the rest as above).
- **A3. Volume flow through the middle of the bore: within 3 % of the study's U A** (the
  threshold at which the worker now warns).
- **A4. A sphere, default grid, Re 20, 100, 200: drag within 14 % of the standard curve, and above
  it.** Budget: the walls of a tunnel of 5 x 5 diameters are blocked by S/C = 3.1 %, which raises the
  dynamic pressure at the body by 6.4 %; the first-order force error at 12 cells is up to
  h/D = 8 %.
- **A5. An external run stops settled before the step limit, without a "Not converged" warning.**
- **A6 (blind). Cube at Re 300, default grid: Cd within 14 % of 0.831** (the mean of the three).
- **A7 (blind). Cube at Re 1000, default grid: Cd within 14 % of the span 0.883 to 0.984**, i.e.
  0.759 to 1.122.
- **A8 (blind). Round bore at Re 400, L/D 10, default grid: pressure drop within 8 %, middle flow
  within 3 %.**
- **A9. Sphere Nusselt number, default grid, Re 20, 100, 200: within 15 % of Ranz-Marshall** (the two
  published correlations in the source differ from each other by 11 % here).
- **A10. Existing Gate 15 cube at Re 2639 (Cd 0.987 to 1.296): unchanged.**

## Prototype results seen before these limits were set

- Pressure drop against Shah's form: square duct Re 50 L/D 10 +1.7 %, Re 100 L/D 5 +5.1 % (24 cells
  +7.9 %); square bore -1.0 % and +7.2 %; round volume -0.2 %, +1.1 %, +1.7 %; round bore +0.9 %,
  +0.5 %, 0.0 % (default), -0.9, +4.8, +4.7 % (8, 12, 16 cells). Middle flow 0.98 to 1.00.
- Sphere drag, default: +6.3, +10.1, +14.5 % at Re 20, 100, 200: **the Re 200 prototype was already
  outside A4**, and the budget was not widened for it.
- Sphere Nusselt number: -5, +6, +8 % against Ranz-Marshall.
- Gate 15 cube: 0.932, **already outside A10**. The gate is left as it is.

## Results that changed the code after the limits were set (2026-12-22 00:35)

- **A8 missed** on the first blind run: +15.5 % (round bore) and +13.4 % (round volume), both stopped by
  the 10 000-step limit with the "Not converged" warning; with 30 000 steps the bore diverged
  (it does in the unpatched worker too). Part of the cause was ours: the inlet pressure was read in the
  first layer of cells, where the uniform inlet meets the wall and the pressure spikes. It is now read
  from the line through the next five layers. The limit stays 8 %.
- **A6 missed**: cube at Re 300, 0.992 (+19 % on 0.831).
- **A7 met** (0.944), but that run hit the 10 000-step limit, so **A5 is missed at Re 1000**.
- Extra limits set now, before their first run: **A11 (blind) round bore at Re 200, L/D 10, default grid:
  drop within 8 %, middle flow within 3 %. A12 (blind) square duct at Re 200, L/D 10, same.**
- 2026-12-22 01:0x: the inlet line, the bore survey fix and the wording of warnings are in; all internal
  cases are run again with that final build. External runs are untouched by them.

## Results (final worker, 2026-12-22)

| Limit | Result | Verdict |
|---|---|---|
| A1 | square volume +1.9, +5.7 % (Re 50, 100); square bore -0.4 % (Re 50), **+8.3 %** (Re 100, L/D 5; +7.2 % with the earlier worker); round volume -0.7, +1.2, +0.6 %; round bore +0.4, +2.3, -1.0 % | **missed by the square bore at Re 100**, met by the rest |
| A2 | round bore +3.3 %, square volume +5.1 % on 16 cells | met |
| A3 | middle flow 0.987 to 1.002 of U A | met |
| A4 | +6.3, +10.1, **+14.5 %** | **missed at Re 200** |
| A5 | settled at Re 20 to 300; **the cube at Re 1000 stopped at 10 000 steps** | **missed at Re 1000** |
| A6 | cube Re 300: 0.992, **+19 %** | **missed** |
| A7 | cube Re 1000: 0.944 | met (unsettled run) |
| A8 | first run +15.5 %; after the inlet-pressure fix +5.5 % (bore), +3.4 % (volume), middle flow 0.994, 1.002 | **missed blind**, met after the fix (no longer blind) |
| A9 | -5.2, +5.8, +7.8 % | met |
| A10 | 0.932, **below 0.987** | **missed**: Gate 15 and the release self-test fail |
| A11, A12 | +4.0 % (middle flow 0.998); +2.7 % (middle flow not recorded) | met for the pressure drop |

A10 in more detail. With 8, 12, 16 and 20 cells across, Cd is 1.028, 0.932, 0.954 and 0.993 (the last
stopped unsettled at 20 000 steps), so the grid leaves about 5 % of scatter. The gate's floor rests on
Cd = 1.05 being constant above Re 1000. The Re 1000 values in A7's source (0.883 to 0.984) and the
plotted measurements of Khan et al. (roughly 0.6 to 0.9 between Re 800 and 50 000; arXiv:2308.05272,
Fig. 9) lie below that. The old reading of 1.110 passed with the drag of a tighter tunnel in it.
Whether to give the gate a reference for Re 2639 is the owner's decision.
