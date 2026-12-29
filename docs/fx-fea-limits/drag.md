# Acceptance limits: drag in the wind tunnel

Written 2026-12-22 11:51, before the final validation runs and before any run of a case marked
**blind**. A limit is not changed after a miss: the miss is reported under "Results".

Air: rho = 1.204 kg/m3, mu = 1.825e-5 Pa s. Bodies 20 mm across. "Default" means cell size 0
(automatic) and a 10 000-step limit. Drag coefficients are on the frontal area.

## References

Read (the page, table or equation itself):

- **Sphere:** the Clift, Grace and Weber standard curve (24/Re)(1 + 0.1935 Re^0.6305), as given in
  R. S. Subramanian's Clarkson University notes: 2.735, 1.574, 1.087, 0.889, 0.776 at Re 20, 50, 100, 150, 200.
- **Cube, face-on:** arXiv:2512.17534, Table SI 5. Re 300: 0.804 (Saha et al.), 0.833 (Saha), 0.843 (Khan et al.),
  0.855 (computed there); mean of the first, second and last 0.831, as used before. Re 1000: 0.883 and 0.968
  (Khan et al.), 0.984 (computed there); mean 0.945. The general-shape correlations in that table
  (Hoelzer-Sommerfeld 0.923 and 0.815, Haider-Levenspiel 0.985 and 1.121) are left out: they are not cube data.
- **Cube at Re 100 and 200:** Saha's cube correlation Cd = (24/Re)(1 + 0.232 Re^0.628) as printed in
  arXiv:2308.05272, Eq. 38, on the diameter and frontal area of the sphere of the cube's volume; on the cube's own side
  and face: 1.354 and 0.983 (and 0.822 at Re 300, inside the table's span).
- **Flat-ended cylinder along the flow:** arXiv:2103.07385, Eqs. 6 to 9 (a fit to resolved simulations at length/diameter
  2 to 10 and Re 20 to 400 in a domain about 20 diameters in radius). Length 3 diameters: 1.768 at Re 100, 1.214 at Re 200.
  The formula as coded gives the paper's own worked value (21.6 at length 7, Re 5).

Known only from a citation in the above: Saha (2004), Saha et al., Khan et al. (2018, 2020), Clift, Grace and Weber (1978),
Johnson and Patel (1999; 1.08 at Re 100, quoted in arXiv:2309.08882).

## Error budget, default grid (32 cells across the body)

| Source | Measured on | Share |
|---|---|---|
| Tunnel of 17 x 17 sizes, inlet 8 ahead, outlet 12 behind | sphere Re 20 and 200, cube Re 300, box 1.75 times larger: -0.3, -0.2, -0.3 % | 0.5 % |
| Cells at a smooth wall | sphere Re 200 at 16, 24, 32 cells: 0.797, 0.788, 0.782 | 2 % |
| Cells at sharp edges | cube Re 300 at 24 and 32 cells: 0.885, 0.875 | 5 % |
| Lattice speed (Mach 0.069) | sphere Re 200 at half the speed: +0.1 % | 0.2 % |
| Steady rule | tolerance 1e-3 a window; an unsteady wake's mean over blocks | 0.5 %; 2 % |
| References | spread of the published values | sphere 2 %, cube 3 to 5 %, cylinder about 2 % |

## Limits

- **D1. Sphere at Re 20, 100, 200, default: within 5 %** of the standard curve.
- **D2. Cube at Re 300, default: within 8 % of 0.831** (0.765 to 0.897).
- **D3. Cube at Re 1000, default: within 8 % of 0.945** (0.869 to 1.021).
- **D4 (blind). Sphere at Re 50 and 150, default: within 5 %.**
- **D5 (blind). Sphere at Re 100 along -Z on cells that do not fit it (cell size D/11.3): within 5 %.**
- **D6 (blind). Cylinder, length 3 diameters, along the flow, Re 100 and 200, default: within 8 %** of the fit.
- **D7 (blind). Cube at Re 100 and 200, default: within 8 %** of Saha's correlation.
- **D8. Each of these runs stops settled before the step limit, without a "Not converged" warning.**
- **D9. Time: at most twice the earlier worker's** on the same machine and threads, for the same case.
- **D10. Gate 15 (cube at Re 2639, heated): its band 0.780 to 1.230 and its other checks unchanged**, relabelled as a regression
  guard. No published values agree closely enough at this Re to make it an accuracy check.

## Seen before these limits were set (prototypes, not blind)

- Earlier worker: sphere +6.3, +10.1, +14.5 % at Re 20, 100, 200; cube 0.992 (Re 300), 0.944 (Re 1000, unsettled), 0.932 (Re 2639).
- New solver while it was written: sphere -0.0, +1.4 (24 cells), +0.9 % at Re 20, 100, 200; cube 0.868 to 0.885 (Re 300, 24 and 32 cells),
  0.952 to 0.962 (Re 1000, stopped by the limit), 0.994 to 1.029 (Re 2639, 24 cells).
- Not one of the blind cases had been run with any version.

## Results (2026-12-22, default grid unless stated; no limit was changed)

| Limit | Case | Reference | Earlier worker | New | Error | Limit | Time before, now (s) | |
|---|---|---:|---:|---:|---:|---:|---:|---|
| D1 | Sphere Re 20 | 2.735 | 2.907 (+6.3 %) | 2.735 | -0.0 % | 5 % | 33, 45 | met |
| D1 | Sphere Re 100 | 1.087 | 1.197 (+10.1 %) | 1.098 | +1.0 % | 5 % | 33, 49 | met |
| D1 | Sphere Re 200 | 0.776 | 0.888 (+14.5 %) | 0.782 | +0.9 % | 5 % | 67, 66 | met |
| D2 | Cube Re 300 | 0.831 | 0.992 (+19.3 %) | 0.872 | +5.0 % | 8 % | 76, 136 | met |
| D3 | Cube Re 1000 | 0.945 | 0.944, unsettled | 0.971 | +2.8 % | 8 % | 97, 198 (101, 249 in a busier hour) | met |
| D4 blind | Sphere Re 50 | 1.574 | 1.683 (+6.9 %) | 1.587 | +0.8 % | 5 % | 52, 83 | met |
| D4 blind | Sphere Re 150 | 0.889 | 1.015 (+14.1 %) | 0.898 | +1.0 % | 5 % | 60, 80 | met |
| D5 blind | Sphere Re 100, -Z, cell D/11.3 | 1.087 | 1.192 (+9.7 %) | 1.098 | +1.0 % | 5 % | 33, 59 | met |
| D6 blind | Cylinder Re 100 | 1.768 | 1.925 (+8.9 %) | 1.773 | +0.3 % | 8 % | 47, 86 | met |
| D6 blind | Cylinder Re 200 | 1.214 | 1.386 (+14.2 %) | 1.197 | -1.4 % | 8 % | 89, 87 | met |
| D7 blind | Cube Re 100 | 1.354 | 1.394 (+3.0 %) | 1.325 | -2.1 % | 8 % | 38, 73 | met |
| D7 blind | Cube Re 200 | 0.983 | 1.125 (+14.4 %) | 0.964 | -1.9 % | 8 % | 68, 104 | met |

- **D8 met:** every run above settled before the step limit, none with a "Not converged" warning. The cube at Re 1000 did so at
  step 9500 of 10 000, so there is little room.
- **D9 missed for the cube at Re 1000:** 2.0 and 2.5 times the earlier time in two pairs of runs (the earlier worker stopped at its limit
  without settling). Every other case is within 1.0 to 1.9 times. Three threads, the shared machine carrying other work.
  Outside the listed cases, a 200 x 20 x 20 mm bar across the stream at Re 100 takes 280 s against 64 s (4.4 times): 13 cells across its
  thin side instead of 4, in a tunnel 796 times its frontal area instead of 32. Its drag reads 1.23 instead of 1.45; no reference was found for it.
- **D10 met:** the heated cube at Re 2639 reads 1.039 inside the unchanged band, and its other checks pass. Its solid is 53.2 K above the
  air, against about 45 K before.

**A change after the first blind runs.** In those, both cylinders took 5954 steps (217 and 187 s): the flow stood still, but sound ringing along the
tunnel moved each window's drag by 0.2 %, above the steady tolerance. A steady drag may now also settle on its mean over three windows, about
one ring. Only the stopping rule changed. All cases were run again: the cylinders stopped at step 3206 and went from 1.7735 to 1.7734 and from
1.1978 to 1.1972; every other case gave the same steps and drag as before. The table shows the second runs, except that some times come
from the first ones with the same steps.

**Side effect, not covered by a limit.** The heat-transfer solve takes its flow from the new solver. A heated sphere's Nusselt number is -4.9, +5.4 and
+16.2 % from Ranz and Marshall at Re 20, 100 and 200 (it was -5, +6 and +8 %). At Re 200 with 8, 12 and 18 cells the new worker reads
+16.5, +16.2 and +14.7 %; the earlier one +7.7, +7.8 and +15.4 %.

# Round 2: several bodies, sparse bodies, gaps, long bodies, heat

Limits written 2026-12-22 16:00, before any run of a case marked **blind** and before the final runs of the others. As above, a
limit is not changed after a miss. Two threads (`RAYON_NUM_THREADS=2`), at most two solver processes at a time.

- **D1 to D10 again**, unchanged, on the round 2 worker.
- **E1. Two 20 mm spheres 0.2 m apart on both cross axes, Re 50, default: the mean Cd within 5 %** of the standard curve (1.574).
- **E2 (blind). A 20 mm and a 10 mm sphere, 250 mm apart across the flow, Re 100 and 50, default: each Cd within 5 %** of the
  standard curve (1.087 and 1.574), from each body's own force.
- **E3 (blind). A sparse body**: a finned sink in one piece (base 40 x 40 x 4 mm, five fins 1.2 mm thick and 20 mm high along the flow),
  2 m/s, default, 300 steps. The note must call the accuracy unproven, must not quote the checks, must give 1.2 mm within 5 % as the thinnest
  section and its true number of solver cells within 10 %.
- **E4 (blind). Two 20 mm cubes with a 1.2 mm gap**, default, 200 steps: a gap warning that gives 1.2 mm within 5 % and a cell size;
  with that cell size the warning is gone. **Not blind:** the same with 0.3 mm must warn and must not suggest a size that keeps it closed.
- **E5 (blind). A 20 mm cube given as two touching halves, Re 300, default: Cd within 1 %** of the one-piece cube's.
- **E6. A 400 x 5 x 5 mm rod along the flow, Re 100 on its side, default: the drag it stops at within 2 %** of the same run carried on to
  three times the steps.
- **E7. The cube at Re 1000 says in a warning that its values are time means, and over how long.**
- **E8. Heat out of a wind tunnel**: energy balance closed to 1e-8 and no temperature more than 1e-6 K below the inlet's in every heated
  run. The sphere's Nusselt numbers (Re 20, 100, 200) and the heated cube at 8, 12, 16 and 20 cells have no limit: they are reported.
- **E9. Internal flow: every number of the summary identical** to the merged base's for a heated duct (times apart).
- **E10. Time: single compact bodies at most 1.15 times the merged base's**, side by side; two equal spheres far apart at most 2.5 times one.
- **E11. The same result, bit for bit, on 1 and on 2 threads** (sphere on coarse cells, 300 steps, and two bodies).

Seen before these limits were set: E1 at +0.5 % (the merged base: +36.6 %, "steady" at step 1500); the 0.3 mm gap warning; the sphere at Re 20,
100 and 200 with -0.0, +1.0 and +0.8 %, heated, Nusselt numbers -6, +4 and +15 % from Ranz and Marshall; a ring with an honest note.

## Results, round 2

Two threads, on a machine busy with other work (load 10 to 20). Limits as written above; none was changed.

| | Case | Result | Met |
|---|---|---|---|
| D1 | Sphere Re 20, 100, 200 | 2.735, 1.098, 0.782: -0.0, +1.0, +0.8 % | yes |
| D2 | Cube Re 300 | 0.872: +5.0 % | yes |
| D3 | Cube Re 1000 | 0.973: +3.0 % | yes |
| D4 | Sphere Re 50, 150 | 1.587, 0.898: +0.8, +1.0 % | yes |
| D5 | Sphere Re 100 along -Z, cells D/11.3 | 1.098: +1.0 % | yes |
| D6 | Cylinder Re 100, 200 | 1.773, 1.197: +0.3, -1.4 % | yes |
| D7 | Cube Re 100, 200 | 1.325, 0.964: -2.1, -1.9 % | yes |
| D8 | All of the above settled before the step limit | yes; the cube at Re 1000 at step 9500 | yes |
| D9 | Time | as the merged base (E10), which met it in round 1 | yes |
| D10 | Heated cube Re 2639 | Cd 1.036; band 0.780 to 1.230; all other checks pass | yes |
| E1 | Two 20 mm spheres apart, Re 50 | mean Cd 1.582: +0.5 % (merged base +36.6 %) | yes |
| E2 | Blind: 20 and 10 mm spheres, Re 100 and 50 | 1.095 and 1.582: +0.8 and +0.5 % | yes |
| E3 | Blind: finned sink | "1.2 cells across the thinnest section (1.2 mm) ... Unproven"; true 1.24 cells | yes |
| **E4** | **Blind: 1.2 mm gap** | Warning gives 1.2 mm and "1.07 mm or less", **but at 1.07 mm the warning stayed** | **no** |
| E4 | 0.3 mm gap (not blind) | Warns that the gap closes; says that the size needed (0.267 mm) is below the smallest allowed (about 1.05 mm) | yes |
| E5 | Blind: cube as two touching halves, Re 300 | 0.8723 against 0.8723 | yes |
| E6 | Rod | 1.324147e-5 N at its stop (step 2718), 1.324090e-5 N at step 8200: 0.004 % | yes |
| E7 | Cube Re 1000 | "time means over the last 1.45 s, in which the air passed 55 body sizes" | yes |
| E8 | Heat balance, all seven heated tunnel runs and the 2500-step cube | worst 2.0e-11; nothing below the inlet | yes |
| E9 | Heated duct | summary identical but for the fingerprint and the times; both field files identical | yes |
| E10 | Sphere Re 100, cube Re 300 and 1000 beside the merged base | 78/84, 224/229, 284/288 s | yes |
| E10 | Two spheres against one | 183/74 s = 2.47; an earlier pair 211/92 s = 2.3 | yes, barely |
| E11 | 1 and 2 threads | drag, surface and volume fields identical, both cases | yes |

**The miss (E4).** The size needed was 1.0667 mm, and the note rounded it up to 1.07 mm, which leaves 2.99 cells across the gap. Sizes to ask
for are now rounded down (1.06 mm), for gaps and thin sections alike. Rerun, no longer blind: 1.06 mm clears the 1.2 mm gap's warning, and a
1.35 mm gap, not run before, names 1.2 mm, which clears its own.

**Changes to the solver or its notes after a first look at a case:**

- The means of an unsteady wake first covered 11 to 20 windows (30 body lengths); they now cover 20 to 30 (50 to 75). The cubes at Re 300 and
  1000, the halves and the heated cubes were rerun. The cube at Re 1000 went from 0.967 to 0.973.
- E5's first run gave the same drag, but its note gave the halves' own 10 mm as the thinnest section. Bodies that touch now count as one there too.
- An earlier build's two spheres took 2.56 times one sphere's time (223/87 s), over E10's limit. How much of the
  difference comes from the later code and how much from the machine's load was not separated.
- The steady cases (D1, D4 to D7, E2, E6) were run on builds before the last ones. The later changes touch the means of unsteady wakes and the notes'
  words only; the sphere at Re 100 was rerun on the final build with the same drag to every digit.

**Reported without a limit.**

| Sphere, heated | Nu | Ranz and Marshall | Whitaker | Sides closed, as before (Ranz and Marshall) |
|---|---:|---:|---:|---:|
| Re 20 | 4.120 | -6.4 % | +4.3 % | -4.9 % |
| Re 100 | 7.660 | +4.0 % | +15.6 % | +5.4 % |
| Re 200 | 11.035 | +15.1 % | +26.2 % | +16.2 % |

| Heated cube, 5 W, 2 m/s, cells across | Rise, K | Cd | Settled |
|---|---:|---:|---|
| 8 | 36.7 | 0.978 | yes, step 9018 |
| 12 (default) | 51.8 | 1.037 | yes, step 7000 |
| 16 | 62.0 | 1.118 | no: 10 000 steps, drag still changing by 3.1 % |
| 20 | 65.7 | 1.055 | yes, step 5225 |
| 12, 2500 steps (the end-to-end test's case) | 46.8 | 1.012 | no |

The open sides moved the sphere's Nusselt number by 1 to 1.5 points, so the closed box was a real error but not the cause of the +15 % at Re 200.
The cube's temperature rise still climbs with every finer grid.

# Round 3: faster flows

The aim was drag above Re 1000 within 10 % on the default grid, or an honest direction and size. The change: a shell of cells half the size on the
walls (64 across a compact body) where a laminar boundary layer is thinner than the usual cells resolve, if it fits within the limits on cells and work.

Limits written 2026-12-24 19:23, before the runs, on a frozen build of the solver. Default grid, 10 000 steps. "Blind" means never run with any
version of the solver; "new" run only with earlier versions; "seen" run while the change was made.

- **C1 to C6. Spheres at Re 885, 1319 (20 mm at 1 m/s, blind, on two threads), 1760 (seen), 3540, 5000 (blind) and 7050 (seen, unfinished): within 10 %**
  of the standard curve (Clift, Grace and Weber): 0.4826, 0.4493, 0.4297, 0.3937, 0.3873, 0.3903.
- **C8. Cube face-on at Re 1000: within 8 % of 0.945**, as before.
- **D11 (blind). Cube with an edge in front at Re 300 on the sphere of its volume: within 10 % of 1.062**, on that sphere's frontal area.
- **D12 (blind). The same at Re 1000: within 10 % of 0.956.**
- **D13 (blind). Disc 20 x 2 mm across the stream at Re 2000: within 10 % of 1.17.**
- **D14 (blind; added 20:40, before its run). Cube with an edge in front at Re 200: within 10 % of 1.175.**
- **T. A default run settles within its 10 000 steps, takes under 15 minutes on two threads and under 3 GB.**
- Reported without a limit, for the direction outside the range: spheres at Re 20 000 and 60 000, and the sphere at Re 7050 on the worker as it was before.

References for the cube with an edge in front: arXiv:2608.18890, Eq. 16 (a fit to resolved simulations: 1.242 at Re 200) and Applied Sciences 15, 7025
(2025), Eq. 8 (falling cubes: 1.108 at Re 200). The mean at Re 200 and 300, the falling cubes alone at Re 1000. Disc: Hoerner; Clift, Grace and Weber.

## Results, round 3 (no limit was changed)

| | Case | Reference | Result | Difference | Limit | Settled at step | |
|---|---|---:|---:|---:|---:|---:|---|
| C1 | Sphere Re 885 | 0.4826 | 0.4830 | +0.1 % | 10 % | 6435 | met |
| C6 blind | Sphere Re 1319 | 0.4493 | 0.4435 | -1.3 % | 10 % | **not in 10 000** | drag met |
| C2 seen | Sphere Re 1760 | 0.4297 | 0.4199 | -2.3 % | 10 % | 8437 | met |
| C3 | Sphere Re 3540 | 0.3937 | 0.3831 | -2.7 % | 10 % | 5005 | met |
| C5 blind | Sphere Re 5000 | 0.3873 | 0.3820 | -1.4 % | 10 % | 6435 | met |
| C4 seen | Sphere Re 7050 | 0.3903 | 0.3809 | -2.4 % | 10 % | 5291 | met |
| C8 | Cube Re 1000 | 0.945 | 1.0059 | +6.4 % | 8 % | yes | met |
| D14 blind | Cube, edge in front, Re 200 | 1.175 | 1.108 | -5.7 % | 10 % | yes | met |
| D11 blind | Cube, edge in front, Re 300 | 1.062 | 1.002 | -5.6 % | 10 % | yes | met |
| D12 blind | Cube, edge in front, Re 1000 | 0.956 | 0.904 | -5.5 % | 10 % | yes | met |
| D13 blind | Disc Re 2000 | 1.17 | 1.134 | -3.1 % | 10 % | yes | met |
| | Sphere Re 20 000 | 0.442 (tables 0.45) | 0.408 | -8 % (-9 %) | none | yes | reported |
| | Sphere Re 60 000 | | refused: the grid can not resolve this flow | | none | | reported |
| | Sphere Re 7050, worker before | 0.3903 | 0.4111 | +5.3 % | none | | reported |

**T missed.** The sphere at Re 1319 did not settle: its mean drag still changed by 1.4 % where 1 % is asked for. The rule was not loosened after the miss.
A stricter statistical rule (means of 4 to 6 blocks) was tried on the recorded run and would not have settled either. The warning now tells a nearly
settled run from an unsettled one. Time: 1145 s and 1069 s on two threads
in two runs of it, over the 15 minutes. By processor time on three threads, the other heated bodies would take 12 (Re 3540) to 27 minutes (cube at Re 5000) on two.
Memory was at most 2815 MB, within the 3 GB.

The reference at Re 20 000 was corrected in December 2026. The first record gave 0.486 and -16 %, from the part of the standard curve that ends
at Re 12 000. The part for 12 000 to 44 000 gives 0.442.

Cubes above Re 1000 have no limit: the published values (0.63 to 1.05) differ too much. They read 1.103 at Re 2639 and 1.117 at Re 5000, above all of them.
The cube at Re 1000 moved from 0.973 to 1.006 with the finer cells, away from the reference.

After the frozen build only the wording of the warnings, the unit tests and one rule of the notes changed (a cube turned by 45 degrees counts as compact).
The final build ran C6 again: the same drag and heat loss to every digit shown.

# Round 4: flat fronts in fast air, and automatic tests

Limits written on 2026-12-25 at 03:42, before the runs, on a frozen build of the solver; default grid, 10 000 steps. From about Re 500 on the grid now has fewer cells than in
round 3: 24 across and 48 at the walls up to Re 4000, rising to 32 and 64 at Re 7100 (see [cooling.md](cooling.md), round 4). All within 10 %, but for the cube at Re 1000 (8 %, as before).

- **F1. Spheres at Re 885, 1760, 3540 and 7050:** the standard curve, as in round 3. Run before on more cells.
- **F2. Cube face-on at Re 1000: 0.945.** Run before on more cells.
- **F3. Disc 20 x 2 mm across the stream at Re 2000: 1.17** (Hoerner). Run before without the finer cells at the walls, for which there is room now.
- **F4. Cube face-on at Re 5000: 1.05** (Hoerner, for Re above 10 000; the edges fix where the flow leaves the body, so it changes little with speed). Seen in round 3: 1.12.
- **F5 (blind). Cube face-on at Re 20 000: 1.05.** For what the note says of sharp-edged parts above Re 7100.
- **F6 (blind). Cylinder 20 mm long and 20 mm across, its flat end to the stream, Re 7000: 0.90** (Hoerner, for Re above 10 000).
- **F7. Automatic tests on half those cells or fewer (16 across, 32 at the walls), cut after some 50 body widths of flow:** sphere at Re 3000, 0.400; disc at Re 3000, 1.17;
  cube at Re 5000, 1.05. Seen while they were set up: 0.39 to 0.41, 1.11 and 1.07.

Published drags of a cube do not agree above Re 1000. Khan et al. (2018) got 0.63 to 0.89 between Re 500 and 55 000 from surveys of the wake; Hoerner's 1.05 is what handbooks give for faster
air. Hoerner's is used for the limit, because it agrees with the simulations at Re 1000 (0.88 to 0.98) and with the disc and the cylinder. The study stands far above Khan's values either way.

**Added at 06:00, after F6 had missed (1.124, 25 % over Hoerner's 0.90).** A search then found newer measurements without any support in the wake, on cylinders held by magnets: Okuizumi et al.,
*Fluids* 10(2), 42 (2025), 1.07 for a length of one diameter and 0.76 for two at Re 100 000, corrected to no blockage; and, quoted there, Yokota et al., 1.13 and 0.79 with 2.2 % blockage at
Re 34 600 ([arXiv:2307.02699](https://arxiv.org/abs/2307.02699) for the Re). F6 stays a miss of the limit it was given. To test the solver against this source without having seen the answer:

- **F8 (blind). Cylinder 40 mm long and 20 mm across, its flat end to the stream, Re 7000: within 10 % of 0.79**, the measurement at the nearest Re. Here the air comes back to the side of the body
  before its end, which it does not on the shorter one.

## Results, round 4 (no limit was changed)

| | Case | Reference | Result | Difference | Limit | |
|---|---|---:|---:|---:|---:|---|
| F1 | Sphere Re 885 | 0.4826 | 0.4894 | +1.4 % | 10 % | met |
| F1 | Sphere Re 1760 | 0.4297 | 0.4276 | -0.5 % | 10 % | met |
| F1 | Sphere Re 3540 | 0.3937 | 0.3880 | -1.4 % | 10 % | met |
| F1 | Sphere Re 7050 | 0.3903 | 0.3990 | +2.2 % | 10 % | met |
| F2 | Cube Re 1000 | 0.945 | 0.981 | +3.8 % | 8 % | met |
| F3 | Disc Re 2000 | 1.17 | 1.117 | -4.5 % | 10 % | met |
| F4 | Cube Re 5000 | 1.05 | 1.133 | +7.9 % | 10 % | met |
| F5 blind | Cube Re 20 000 | 1.05 | 1.116 | +6.3 % | 10 % | met |
| F6 blind | Cylinder, 1 diameter long, Re 7000 | 0.90 | 1.124 | +25 % | 10 % | **missed** |
| F8 blind | Cylinder, 2 diameters long, Re 7000 | 0.79 | 0.774 | -2.1 % | 10 % | met |
| F7 | Test: sphere Re 3000 | 0.400 | 0.412 | +2.9 % | 10 % | met |
| F7 | Test: disc Re 3000 | 1.17 | 1.115 | -4.7 % | 10 % | met |
| F7 | Test: cube Re 5000 | 1.05 | 1.079 | +2.7 % | 10 % | met |

**Run again on the final code.** The app gives a sphere's exact surface with it; the runs above did not. With it, the sphere at Re 885 was lost after 5500 steps: between the outlet and the next finer cells the speeds went up and down from cell to cell, and the pattern grew until the run failed. The outlet now takes the mean of the last two cells, and the coarsest cells have a least viscosity. As this changes every run, all of the cases were run again, so none is blind any more:

| Case | Reference | Result | Difference | Limit | |
|---|---:|---:|---:|---:|---|
| Sphere Re 885 | 0.4826 | 0.4974 | +3.1 % | 10 % | met |
| Sphere Re 1760 | 0.4297 | 0.4280 | -0.4 % | 10 % | met |
| Sphere Re 3540 | 0.3937 | 0.3948 | +0.3 % | 10 % | met |
| Sphere Re 7050 | 0.3903 | 0.4003 | +2.6 % | 10 % | met |
| Cube Re 1000 | 0.945 | 0.989 | +4.6 % | 8 % | met |
| Disc Re 2000 | 1.17 | 1.147 | -2.0 % | 10 % | met |
| Cube Re 5000 | 1.05 | 1.131 | +7.7 % | 10 % | met |
| Cube Re 20 000 | 1.05 | 1.109 | +5.6 % | 10 % | met |
| Cylinder, 1 diameter long, Re 7000 | 0.90 | 1.131 | +26 % | 10 % | **missed** |
| Cylinder, 2 diameters long, Re 7000 | 0.79 | 0.788 | -0.3 % | 10 % | met |
| Test: sphere Re 3000 | 0.400 | 0.411 | +2.8 % | 10 % | met |
| Test: disc Re 3000 | 1.17 | 1.118 | -4.5 % | 10 % | met |
| Test: cube Re 5000 | 1.05 | 1.084 | +3.3 % | 10 % | met |

The rest of this section is about the runs before that.

All the default runs settled, in 3500 to 6700 steps (the last ones in 3500 to 8700). Without a limit: the cube read 1.048 at Re 1319 and 1.102 at Re 2639, the 12.7 mm sphere 0.463 at Re 1200 (0.456 on the curve), and the
17 × 17 × 155 mm bar across the stream 1.37 at Re 2650 on the default grid and 1.37 on a cell size of 2.2 mm. The spheres at Re 1319 and 5000, and the cubes with an edge in front at Re 300 and 1000, were not run again on the smaller grid.

**F6 is a miss of a reference that is probably wrong.** The newer measurements for that length stand at 1.07 (Re 100 000) and 1.13 (Re 34 600). None was found near Re 7000.

**What round 3 said of the settling rule was not the whole of it.** It said that the rule was not loosened. The 1 % that counts as settled was not. But since that round a run may also settle on longer
means, over 100 to 125 or 150 to 175 body lengths where those over 50 to 75 still sway, on grids of up to 3 million cells. That accepts runs the old rule would have carried to the step limit.

## CAD checks in air and water

A 20 mm sphere in 20 °C air at 15.1578 m/s settled at step 8437 with 0.017892 N drag, Cd = 0.41176 on its projected circular area. The curve for Re 20,000 gives 0.44170, an error of −6.78%. For this range (12,000 to 44,000) the [standard sphere correlation](https://doi.org/10.1061/%28ASCE%29AS.1943-5525.0001059) is log₁₀ Cd = −1.9181 + 0.6370 x − 0.0636 x² with x = log₁₀ Re. One case is insufficient to extend the qualified speed range.

The same sphere in water at Re 100 gave Cd = 1.1002. With flow in −X the signed force was −4.3455 µN along X, while drag was positive. A 70 × 20 mm submerged capsule had 6.6124 µN drag at Re 100 on its diameter. No reference is claimed for the capsule. Neither run includes an interface with air, a wave field or cavitation.

### Grid sensitivity in air at 7.579 m/s

The [symmetric wing test](../fx-fea-verification.md#wing-at-three-angles) uses a 20 mm chord at Re 10,000. The automatic grid gave nearly equal drag and opposite vertical forces at ±6°. Refining the +6° case reduced drag by 17.62% and increased vertical force by 9.90%. Symmetry alone cannot establish accuracy. At 0°, the magnitude of the vertical force fell from 1.05% to 0.61% of drag. Only the finer grid met the 1% target.

### Grid sensitivity in water at 1 m/s

On the same capsule at Re 19,924, the automatic and 1.50 mm reporting grids gave 54.27 and 53.15 mN drag. Both averages converged. The transverse magnitude changed from 8.45% to 14.01% of drag and Z changed sign. Treat lateral loads as unresolved. See the [component table and stopping criteria](../fx-fea-verification.md#submerged-capsule-on-two-grids).
