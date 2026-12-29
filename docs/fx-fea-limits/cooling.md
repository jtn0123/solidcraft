# Airflow cooling: checks and pass limits

Written on 2026-12-23, before the final runs and before either blind case was run with any version of the solver. A limit here does not change after a miss; the miss is reported.

All cases go through the product path: a `cfd_flow` study with `thermal_coupling`, solved by `fea-worker run`, automatic cell size and 10,000 steps unless stated. Air: density 1.204 kg/m³, viscosity 1.825e-5 Pa·s, conductivity 0.0257 W/(m·K), specific heat 1007 J/(kg·K) (Pr 0.715), one temperature for all properties. Bodies are aluminium (200 W/(m·K)), so nearly at one temperature. Nu = P D / (k A ΔT) with ΔT the hottest solid temperature over the inlet's.

"Known" means development runs had already shown the result about where it is; "blind" means never run.

## References

- **RM, Wh**: Ranz and Marshall, 2 + 0.6 Re^½ Pr^⅓, and Whitaker, 2 + (0.4 Re^½ + 0.06 Re^⅔) Pr^0.4, both as given by Duan, He and Duan, 2015, doi 10.1038/srep12304. They differ from each other by up to 11 % here. A case is compared with the mean of the two.
- **Short**: W. W. Short, "Effect of turbulence on local transport from spheres", Ph.D. thesis, California Institute of Technology, 1958, part II, tables I and II (pp. 76–77), read at source (thesis.caltech.edu/253). A heated 12.7 mm silver sphere on two thin tubes in air at 100 °F, 1.3 % turbulence. Every speed was measured at two surface temperatures and reduced twice, with the air's properties in the stream and at the surface. The solver keeps the properties constant, so the measurement it can be compared with is the one at no temperature difference. Both reductions are carried there in a straight line; they must meet, and do within 3 %. (Tests at slightly other Reynolds numbers are first scaled with Re^0.55.) The mean of the two is the reference.

| Re | stream properties, at 0 K | surface properties, at 0 K | reference |
|---:|---:|---:|---:|
| 885 | 18.88 | 18.44 | 18.7 |
| 1760 | 26.71 | 26.54 | 26.6 |
| 3540 | 33.75 | 33.40 | 33.6 |
| 7050 | 49.95 | 48.48 | 49.2 |

  Uncertainty: heat input within 0.2 % (p. 61), surface temperature 0.1 °F (p. 62); the extrapolation about 2 %; the author puts the results about 10 % below McAdams' correlation (p. 62). The tubes and the 1.3 % turbulence are not modelled.
- **Duct**: laminar flow entering a round tube evenly with an even wall temperature. No closed form exists for flow and heat developing together, so the reference is my own marching solution of the boundary-layer equations, which gives 3.657 far down the tube (exact) and an entrance pressure loss of 1.25 (published 1.2 to 1.3). Square duct far down, even wall temperature: 2.976 (Shah and London, 1978).
- **Creeping flow** past a sphere: 1 + (1 + Pe)^⅓ (Clift, Grace and Weber, 1978), in the exact Stokes flow.

## Accuracy

| # | Case | Compared with | Limit | Status when written |
|---|---|---|---|---|
| A1 | 20 mm sphere, Re 20, 100, 200 | mean of RM and Wh | 10 % | known |
| A2 | 12.7 mm sphere, Re 885 | Short | 10 % | known |
| A3 | 12.7 mm sphere, Re 3540 | Short | 10 % | known |
| A4 | 12.7 mm sphere, Re 1760 | Short | 10 % | **blind** |
| A5 | 12.7 mm sphere, Re 7050 | Short | 10 % | **blind** |
| A6 | round bore D 10 mm in a 16 mm bar, L 30 mm at Re 100 and L 50 mm at Re 200 | marching solution, mean Nu over the length | 10 % | known |
| A7 | square bore 10 mm, Re 100: mean Nu between L 50 and L 100 mm | 2.976 | 10 % | known |
| A8 | creeping flow, Pe 30, 300, 3000, two cells per film (unit test) | published solution | 3 % | known |

**Added on the same day, after the final runs had started but before these had been run with any version of the solver** (a published value for a body with edges was found late):

| # | Case | Compared with | Limit | Status when written |
|---|---|---|---|---|
| A9 | 20 mm cube face-on, Re 100 and 200 on the diameter of the sphere of equal volume (80.6 and 161.2 on the edge) | 5.98 and 7.58, Richter and Nikrityuk's resolved simulations | 10 % | **blind** |

Richter and Nikrityuk, *Int. J. Heat Mass Transfer* 55, 1343 (2012), could not be read at source. The values are read, to about 0.05, off its figure as reproduced on slide 3 of L. He and D. Tafti, NETL workshop, 2017 (mfix.netl.doe.gov). The slide does not say which length Re and Nu use; the diameter of the sphere of equal volume (1.241 edges) is assumed, being usual for such comparisons. This is a comparison with another simulation, at low speed, and not a measurement.

10 % is the aim set for this work, and about what the two sphere correlations disagree by.

## Grid

The change in the solid's temperature rise from the default cells to finer ones. Limit 5 % of the rise.

| # | Case | Default cells | Finer |
|---|---|---:|---:|
| G1 | 20 mm cube, 5 W, 2 m/s (Re 2639) | 32 | 43 |
| G2 | 20 mm sphere, Re 200 | 32 | 43 |
| G3 | 12.7 mm sphere, Re 885 | 32 | 43 |
| G4 | round bore, Re 100, L 30 mm | 16 | 22 |

## Balance, honesty, cost

| # | Check | Limit |
|---|---|---|
| B1 | heat leaving with the air against the power, every external case | 2 % (else the user is warned) |
| B2 | outlet's share in balancing the faces, every external case | reported |
| B3 | plate with 1 mm fins 3 mm apart on the default cells | a warning names the body, the cells it has and what to do |
| B4 | thin film on cells too large for it (unit test) | a warning says the temperature is too low and by how much |
| B5 | default heated cube | under 15 minutes on two threads and under 2 GB |
| B6 | unheated sphere at Re 100, cube at Re 300 | drag within the existing 5 % and 8 % |

No limit is set for the heated cube against measurement: no open source with a cube in a stream of low turbulence could be read at source. Its value is reported beside secondary quotes only.

## What happened after the final runs (no limit was changed)

The blind cases were run once, on the frozen code. The worker's own self-test then failed its 1 % limit on the heat balance of the heated cube (3.8 %): in a restless wake the air made heat of itself. That was fixed, which changes every case whose wake sheds (A2 to A5, G1, G3). They were run again. For A4 and A5 both values are given: the first is the blind one, the second is not blind.

## Second change after the final runs, and what is run because of it

Written before the runs it names. An end-to-end test with the app's own triangles of the 12.7 mm sphere at Re 885 failed: the flow blew up. The same request also blows up in the worker this work started from. Cause: the quadratic wall rule for links whose wall lies beyond their middle grows noise in thin air; a bar turned by 45° shows it in half a second. The linear form of the same rule is used there now. This changes every body with curved or slanted walls, so A1 to A5, A9, G1 to G3, B3 and B6 are run again against the same limits, whatever they give. A4, A5 and A9 are then no longer blind, so two new blind cases are added:

| # | Case | Compared with | Limit | Status when written |
|---|---|---|---|---|
| A10 | 12.7 mm sphere, Re 500 | mean of RM and Wh, 13.6 | 10 % | **blind** |
| A11 | 12.7 mm sphere with the app's own triangles, Re 1200 | mean of RM and Wh, 20.3 | 10 % | **blind** |
| S1 | the app's sphere at Re 640, 885 and 1200 | no result may blow up, and no mean speed may pass 1.6 times the stream's | pass or fail | known to fail before |

## Third change, and the final list

Written before the runs it names. The linear rule was run on S1, A10, A11 and A1 to A4 (part). Nothing blew up, but it lost accuracy: Nu fell by 5 % at Re 885 and by 8 % at Re 1760. The rule was therefore changed once more: quadratic, with the weight that grows the noise capped. The cap was chosen from 21 bars turned against the cells (the largest of 0.1, 0.15 and 0.2 that made no noise in any of them), before its Nusselt numbers were known. The default stays at 32 cells: 43 cells were tried at Re 885 and 1760 and moved Nu by 3.5 % and 1.2 %.

A10 and A11 were blind when the linear rule was run, and are run again with the final one. Two more blind cases are added:

| # | Case | Compared with | Limit | Status when written |
|---|---|---|---|---|
| A12 | 12.7 mm sphere, Re 300 | mean of RM and Wh, 10.85 | 10 % | **blind** |
| A13 | 12.7 mm sphere with the app's own triangles, Re 2500 | mean of RM and Wh, 29.0 | 10 % | **blind** |

The code is now frozen but for the wording of warnings. Every external case above is run on it once more: A1 to A5, A9 to A13, G1 to G3, B3, B5, B6 and S1. The ducts (A6, A7, G4) use another solver, which has not changed since their runs.

## Results on the frozen code (no limit was changed)

| # | Case | Result | Reference | Difference | Limit | |
|---|---|---:|---:|---:|---:|---|
| A1 | sphere, Re 20 / 100 / 200 | 4.04 / 6.90 / 9.06 | 4.17 / 6.99 / 9.14 | −3.1 / −1.2 / −0.9 % | 10 % | pass |
| A2 | sphere, Re 885 | 16.73 | 18.7 | **−10.5 %** | 10 % | **miss** |
| A3 | sphere, Re 3540 | 30.07 | 33.6 | **−10.5 %** | 10 % | **miss** |
| A4 | sphere, Re 1760 | 22.53 | 26.6 | **−15.3 %** | 10 % | **miss** |
| A5 | sphere, Re 7050 | 38.43 | 49.2 | **−21.9 %** | 10 % | **miss** |
| A6 | round bore, Re 100 / 200 | 5.71 / 5.88 | 5.25 / 5.54 | +8.7 / +6.2 % | 10 % | pass |
| A7 | square bore, Re 100 | 3.20 | 2.976 | +7.5 % | 10 % | pass |
| A8 | creeping flow (unit test) | | | within 1.4 % | 3 % | pass |
| A9 | cube, Re 100 / 200 on the equal-volume sphere | 5.99 / 7.68 | 5.98 / 7.58 | +0.1 / +1.3 % | 10 % | pass |
| A10 | sphere, Re 500 | 13.37 | 13.6 | −1.7 % | 10 % | pass |
| A11 | app's sphere, Re 1200 | 19.01 | 20.3 | −6.4 % | 10 % | pass |
| A12 | sphere, Re 300, blind | 10.58 | 10.85 | −2.5 % | 10 % | pass |
| A13 | app's sphere, Re 2500, blind; not settled in 10,000 steps | 26.39 | 29.0 | −9.0 % | 10 % | pass |
| G1 | cube, 5 W, rise | 95.9 to 94.2 K | | −1.8 % | 5 % | pass; the default run had not settled |
| G2 | sphere, Re 200, rise | 10.25 to 10.20 K | | −0.5 % | 5 % | pass |
| G3 | sphere, Re 885, rise | 10.49 to 10.14 K | | −3.4 % | 5 % | pass |
| G4 | round bore, rise | 112.4 to 111.3 K | | −1.0 % | 5 % | pass |
| B1 | heat balance | no run came to the 2 % warning | | | 2 % | pass |
| B2 | outlet's share in balancing the faces | under 0.01 % of the stream's speed | | | reported | |
| B3 | plate with 1 mm fins | warning names the 2.0 cells and a cell size of 0.888 mm | | | warned | pass |
| B4 | thin film (unit test) | warned | | | warned | pass |
| B5 | default heated cube | 653 s, 1654 MB | | | 15 min, 2 GB | pass |
| B6 | drag, sphere Re 100 / cube Re 300 | Cd 1.101 / 0.872 | | +1.3 / +5.0 % | 5 / 8 % | pass |
| S1 | app's sphere, Re 640 / 885 / 1200 | fastest mean speed 1.23 / 1.27 / 1.30 | | | 1.6 | pass |

All four misses lie on the same side: too little heat lost, so the study reads too hot. They are every case that is compared with a measurement. With 43 cells instead of 32, Re 885 reads 17.31 (−7.4 %) and Re 1760 reads 22.80 (−14.3 %), so finer cells do not mend them. The warnings now say how far off such results were.

A4 and A5 were blind on the first frozen code, where they gave −10.3 % (a miss) and −2.3 %. That version's wall rule made noise which carried heat off the wall, so its closer values were partly luck. A10 and A11 were blind on the second, where they gave −2.0 % and −8.5 %.

# Round 3: faster air, bodies with edges, a plate

Limits written on 2026-12-24 at 19:23, before the runs, on a frozen build of the solver; default grid and 10,000 steps throughout. The limit is 15 %, the standard for heat loss in air that this round was judged by. The 10 % of A2 to A5 is given beside it and is still what the automated tests ask for. The change is the shell of finer cells at the walls described in [drag.md](drag.md), round 3; no constant was set to match a heat loss.

| # | Case | Reference Nu | Status when written |
|---|---|---|---|
| C1 | 12.7 mm sphere, Re 885 | 18.7, Short | run with earlier versions only |
| C2 | Re 1760 | 26.6, Short | seen while the change was made |
| C3 | Re 3540 | 33.6, Short | run with earlier versions only |
| C4 | Re 7050 | 49.2, Short | seen, unfinished |
| C5 | Re 5000 | 41.0, mean of RM and Wh | **blind** |
| C6 | 20 mm sphere at 1 m/s, Re 1319, two threads | 21.25, mean of RM and Wh | **blind** |
| C7 | 20 mm cube face-on, Re 408 | 9.29, Culham et al., Table 4 (simulated) | **blind** |
| C8 | cube, Re 1000 | 14.8, their formula | **blind** |
| C9 | cube, Re 2639 | 23.7, their formula | seen; a miss of about 20 % expected |
| C10 | cube, Re 5000 | 32.3, their formula | **blind**; a miss expected |
| C11 | plate 50 × 50 × 2 mm along the stream, 2 m/s | 49.9 on the length, mean of Pohlhausen (48.2) and Culham et al. (51.5) | **blind** |

Culham, Yovanovich, Teertstra and Lee, *J. Electronic Packaging* 123, 182–187, 2001, read at source. Their formula agrees with their own simulations within 6 % up to Re 2041 on the cube's edge and is carried on beyond that for C9 and C10. All values are on the edge.

## Results (no limit was changed)

| # | Result | Reference | Difference | 15 % | 10 % |
|---|---:|---:|---:|---|---|
| C1 | 17.48 | 18.7 | −6.5 % | pass | pass |
| C2 | 24.93 | 26.6 | −6.3 % | pass | pass |
| C3 | 35.87 | 33.6 | +6.8 % | pass | pass |
| C4 | 49.19 | 49.2 | 0.0 % | pass | pass |
| C5 | 39.43 | 41.0 | −3.9 % | pass | pass |
| C6 | 20.95 (not settled) | 21.25 | −1.4 % | pass | pass |
| C7 | 8.00 | 9.29 | −13.9 % | pass | miss |
| C8 | 11.35 | 14.8 | **−23 %** | **miss** | miss |
| C9 | 18.97 | 23.7 | **−20 %** | **miss** | miss |
| C10 | 27.16 | 32.3 | **−16.0 %** | **miss** | miss |
| C11 | 43.45 | 49.9 | −12.9 % | pass | miss |

A sphere at Re 20,000, run for the direction only, lost 7 % more than the mean of the two correlations, which differ there by 15 %.

**The misses.** Cubes from Re 1000 to 5000 lose too little heat, so they read too hot. While the change was made, a shell twice as thick (Nu 19.8 at Re 2639), no turbulence model (18.5) and both together (18.9) all gave about the same, so neither explains the gap. The warning says that a part with sharp edges probably reads too hot and that its real rise is up to about a quarter lower.

Run last, on the final build, for the automated tests and against their limit of 10 %: 12.7 mm sphere at Re 1200, Nu 20.22 against 20.3 (−0.4 %) and Cd 0.460 against 0.456; 20 mm cube at Re 200 on the equal-volume sphere, Nu 7.68 against 7.58 (+1.3 %). Neither was blind.

The first run of C9 on the frozen build was cut off by a time limit of the test script at step 6112, unsettled. It was run again on the same build, and settled; the table gives that run.

# Round 4: measured bodies with edges

Limits written on 2026-12-25 at 03:42, before the runs, on a frozen build of the solver; default grid and 10,000 steps. The limit is 15 % throughout, as in round 3.

**The formula C8 to C10 were judged by is not a measurement.** Culham et al. assume that a cube loses the same heat as a sphere of its area, and compared that with simulations of their own, made with a commercial program. A search found no measurement of a cube standing free in smooth air at Re 1000 to 10,000. Two sources with measurements of bodies with edges were found and read:

- Refai Ahmed and Yovanovich, *J. Heat Transfer* 119, 70–79, 1997. Aluminium bodies at an even temperature in a 0.3 × 0.3 m wind tunnel. Losses by radiation, through the wires and by free convection are taken off, and the blockage is corrected for. The air had 1 to 5 % turbulence. They give the uncertainty as 5.4 % in Nu and 7.2 % in Re.
- Pasternak and Gauvin (1960), as given in *Perry's Chemical Engineers' Handbook*, 7th ed., Table 5-24. Cubes, prisms and other shapes in strongly turbulent air (9 to 10 %): j = 0.692 Re^−0.486 within 15 %, on the surface divided by the perimeter across the stream. For a cube face-on at Re 1319 on its edge this gives Nu 20.

| # | Case | Reference Nu | Status when written |
|---|---|---|---|
| E1 | square ring, 68 mm outside, 34 mm inside, 17 mm thick, axis along the stream, 3.34 m/s | 165.2 on the root of its area, their fit at Re 23,000 on that length | **blind** |
| E2 | square bar 17 × 17 × 155 mm across the stream, face-on, 3.45 m/s (Re 3869 on 17 mm) | 24.2, the three nearest points of their Fig. 7, moved to this Re | **blind** |
| E3 | the same bar at 2.363 m/s (Re 2650) | 19.4, two points (18.5 and 20.3) | seen: about 16.5 |
| E4 | 12.7 mm spheres, Re 885, 1760, 3540, 7050 | 18.7, 26.6, 33.6, 49.2 (Short) | run before, on more cells |
| E5 | 20 mm cube, Re 1000, 1319, 2639, 5000 | none in smooth air; the formula beside it | run before, on more cells |

The changes to the solver before these runs, none set to match a heat loss:

- **The bar and the ring get the finer cells at their walls.** The work allowed for them went from 6 to 7 × 10⁸ cell updates per frontal size of flow. The bar missed the old limit by a sixth. Without them its rise was still about 25.6 K after 28 sizes of flow; with them it came to 21.6 K.
- **Fewer cells in all where the air is slower.** With the finer cells at the walls, a body has 24 cells across and 48 at the walls up to Re 4000, and more above that, up to 32 and 64 from Re 7100. It was 32 and 64 for all. A cube at Re 1319 gave Nu 12.57 on the old cells and 12.65 on the new ones.

**Amended at 04:35, before E2 was run and after E1 (a miss) and most of E3 were seen.** On the default grid the bar has 28 cells across its 17 mm at the walls, where a sphere at its speed gets the 39 its Re asks for. So the bar is run on a cell size of 2.2 mm (41 cells at the walls) as well, to tell too few cells from a fault of the solver:

| # | Case | Reference Nu | Status when written |
|---|---|---|---|
| E2 | as above, on a cell size of 2.2 mm, stopped after 1900 steps (about 68 sizes of flow), in place of the default grid | 24.2 | **blind** |
| E6 | the bar of E3 on a cell size of 2.2 mm | 19.4 | seen as far as 45 sizes of flow |

## Results, round 4 (no limit was changed)

| # | Case | Result | Reference | Difference | 15 % |
|---|---|---:|---:|---:|---|
| E1 | square ring, blind | 114.9 | 165.2 | **−30 %** | **miss** |
| E2 | square bar, Re 3869, cell size 2.2 mm, blind | 21.30, not settled | 24.2 | −12.0 % | pass |
| E3 | square bar, Re 2650, default grid | 16.80 | 19.4 | −13.4 % | pass |
| E4 | sphere, Re 885 | 17.50 | 18.7 | −6.4 % | pass |
| E4 | sphere, Re 1760 | 25.16 | 26.6 | −5.4 % | pass |
| E4 | sphere, Re 3540 | 32.31 | 33.6 | −3.8 % | pass |
| E4 | sphere, Re 7050 | 49.66 | 49.2 | +0.9 % | pass |
| E5 | cube, Re 1000 | 11.36 | none (formula 14.8) | (−23 %) | not judged |
| E5 | cube, Re 1319 | 12.96 | none (formula 17.0) | (−24 %) | not judged |
| E5 | cube, Re 2639 | 18.61 | none (formula 23.7) | (−21 %) | not judged |
| E5 | cube, Re 5000 | 26.45 | none (formula 32.3) | (−18 %) | not judged |
| E6 | square bar, Re 2650, cell size 2.2 mm | 17.11 | 19.4 | −11.8 % | pass |

Not in the list, for the app's automated test: 12.7 mm sphere at Re 1200, 20.15 against 20.3 (−0.7 %).

**Run again on the final code.** Two faults were found after these runs. The cooling took a flat face's plane to go on past its edges, so a cube given with its planes, as the app gives it, lost 4 % more heat (Nu 19.32 at Re 2639) than the same cube without them, as in the runs above. A face now ends at its edges, and both read the same. The other ended long runs; it is described in the limits for the drag. The cases were run again, the spheres with their exact surface, so none is blind any more:

| Case | Result | Reference | Difference | 15 % |
|---|---:|---:|---:|---|
| sphere, Re 885 | 17.50 | 18.7 | −6.4 % | pass |
| sphere, Re 1200 | 20.28 | 20.3 | −0.1 % | pass |
| sphere, Re 1760 | 25.26 | 26.6 | −5.0 % | pass |
| sphere, Re 3540 | 32.46 | 33.6 | −3.4 % | pass |
| sphere, Re 7050 | 49.04 | 49.2 | −0.3 % | pass |
| square bar, Re 2650, default grid | 16.43 | 19.4 | **−15.3 %** | **miss** |
| square bar, Re 2650, cell size 2.2 mm | 17.42 | 19.4 | −10.2 % | pass |
| square ring | 114.5 | 165.2 | **−31 %** | **miss** |
| cube, Re 1000 | 11.60 | none (formula 14.8) | (−22 %) | not judged |
| cube, Re 1319 | 13.14 | none (formula 17.0) | (−23 %) | not judged |
| cube, Re 2639 | 18.50 | none (formula 23.7) | (−22 %) | not judged |
| cube, Re 5000 | 25.95 | none (formula 32.3) | (−20 %) | not judged |

The bar on the default grid passed the first time and just missed the second. The two differ by 2.2 %, which is as much as the mean of a settled run may still wander, so the honest reading is that it lies at the limit. The bar at Re 3869 was not run again.

The rest of this section is about the runs before that.

**C8 to C10 stay misses of the formula they were set against.** What changed is the judgement of that formula. Whether a cube is right in smooth air is still not known from a measurement. The nearest one, the bar of E6 on cells as fine for its speed as a cube gets, says that a part with edges reads 10 to 15 % too little heat.

**E1.** The ring's 17 mm have 24 cells at the walls where its speed asks for 46. By estimate as many do not fit in the 3.5 million cells a heated study may have, so it was not tested how much of the miss comes from that; for the bar it was 1.6 points. The bar on the default grid has 28 of 39. The warning now counts these cells and says so.

**Changed after E1.** The work allowed for the finer cells at the walls went on from 7 to 7.5 × 10⁸, because the bar passed 7 or not depending on where it stood on the grid. A cell size the user gives may take up to 3.5 million cells with heat, for E2 and E6; it was 2 million.

**E6 rose late.** After 25 sizes of flow its rise stood at 18.7 K, which would have been within 5 % of the measurement; it settled at 20.9 K after 60. It is the settled value that counts. The solver's means start after 50.

**Time.** A 20 mm cube with 1 W at the default 1 m/s took 374 s on two threads and 1090 MB, and 324 s and 1110 MB on the final code, where it took about 23 minutes and 1.9 GB before. The aim was 15 minutes.

## Square bars on the revised automatic grid

The 15% limit and both bar references above are unchanged. The
[optional checks](../../scripts/fx-fea-replay/README.md) use 6 W and air at
20 °C. Each run uses the maximum solid temperature for the rise. Width
sets the Reynolds and Nusselt numbers here. The general flow summary
uses the larger transverse extent of 155 mm for its Reynolds number.

| Re on 17 mm | Wall cells across width | Nu | Reference | Difference | Verdict |
|---:|---:|---:|---:|---:|---|
| 2650 | 27.6, previous automatic grid | 16.43 | 19.4 | −15.3% | Miss |
| 2650 | 28, trial rounded grid | 15.90 | 19.4 | −18.1% | Miss |
| 3869 | 28, trial rounded grid | 19.72 | 24.2 | −18.5% | Miss |
| 2650 | 40, revised automatic grid | 17.32 | 19.4 | −10.7% | Pass |
| 3869 | 40, revised automatic grid | 21.57 | 24.2 | −10.9% | Pass |

Rounding the old spacing to a whole number of cells did poorly. The
revised planner spends the available work on resolution at the wall for
heated studies. The 40-cell cases settled after 2,176 and 3,196 steps,
with peak temperatures of 40.608 and 36.553 °C. They took about 59 and
81 minutes on two threads. The earlier 27.6-cell case took 41 minutes.
The Mac was shared with other jobs. These are individual run times.

The automatic grid still falls short of the 47 wall cells requested at
the higher speed. Neither run could add the estimated extra layer of
thermal cells. Keep the resolution warnings and the earlier ring and
cube comparisons. A settled average on one grid cannot show independence
from cell size. The older 2.2 mm manual run at Re 3869 was cut short.
Its numerical difference was within 15%, but it did not demonstrate
convergence.

The 50 × 50 × 2 mm plate in case C11 at 2 m/s settled after 3,744 steps
at 69.752 °C with a 20 °C inlet and 6 W supplied. Nu was 43.45 on the
streamwise length, 12.93% below the original 49.9 and 9.91% below the
laminar flat-plate solution of 48.23. An extra level of thermal refinement
did not fit. The result keeps the resolution warning.

## Passage checks on generated parts

The short `--limits` [CAD replay](../../scripts/fx-fea-replay/README.md#air-and-water-examples)
asks for 6 W in air at 1 m/s. A 40 × 5 × 15 mm channel has a 2 mm
base and two 1 mm fins with a 3 mm gap. On a manual 1 mm grid the gap
meets the three-cell test, but the wall refinement supplies just 5.33
cells across the fins. The estimate for this speed is 6.2 cells and the
cutoff is 95% of that estimate. The worker refuses to give temperatures.

The same refusal is required with two touching L-shaped halves and with
a separate base and two touching fins. Before the fix those arrangements
gave about 181 °C after 50 steps. That was a provisional value on a grid
that should have failed inspection before the first step. The check uses
opposing face contacts, including a connection through another part.
It also checks shared volume. Moving both fin roots 0.1 mm inside the
base used to bypass the wall check and give 193.14 °C after 50 steps.
The same exterior must give the same refusal.
A 0.04 mm clearance stays a gap even when the bounding boxes are close
enough for the solver to group the bodies. Surface probes can miss a
small contact patch. These checks do not establish fin temperature accuracy.

## Additional check on a circular cylinder

Before running this case, fix the acceptable error in the mean heat transfer
coefficient at 15%. Use the same stopping checks and automatic grid as for
the square bars. The [flow replay](../../scripts/fx-fea-replay/flow_examples.py)
calls this case `heated-cylinder`.

Use a 20 mm diameter, 180 mm long aluminium cylinder across the stream at
3.05205480616 m/s with 6 W total power. Include both end faces in the area
A = πD(L + D/2). Re on √A is 22,000, or 4,027 on D. Take the hottest solid
temperature for the rise above the 20 °C inlet as in the bar comparison.

For a uniform inlet, the reference on D is Nu = 35.17672 from
[Refai Ahmed and Yovanovich, 1997, pp. 76–77](https://www.mhtlab.uwaterloo.ca/paperlib/papers/fconv/other/isothermaltoriods.pdf#page=7),
equations 26, 27 and 28a. Use the input air's Pr = 0.71509 and convert Nu
from √A to D by multiplying by D/√A. Their fit to measurements in the tunnel
at 2.2% turbulence (equation 17) gives 30.87138 on D. Record that difference
separately. The two fits are for different inlet conditions. This crossflow
check does not establish the accuracy for a cube.

The crossflow cylinder reached a settled mean after 2,240 steps. Its
maximum temperature was 32.686 °C, giving Nu = 30.830. This is 12.36%
below the fixed uniform-inlet reference, within the 15% limit. It was
0.13% below the separate tunnel fit. The thermal grid could not take the
estimated extra level. The film thickness spanned about 1.3 cells against
the target of 1.5. The two-thread solve took about 55 minutes on a shared
Mac. Keep the resolution warning.

## Rechecking the ring geometry

For the E1 replay use a **round annulus with a square cross section** as
shown in [figure 1](https://www.mhtlab.uwaterloo.ca/paperlib/papers/fconv/other/isothermaltoriods.pdf#page=2).
Revolve a 17 mm square from radius 17 to 34 mm about the flow axis. Use
5 W total in aluminium with conductivity 167 W/(m·K), inlet temperature
20 °C and air speed 3.34 m/s. The two flat annuli and the outer and inner
cylindrical faces give 0.01089504 m². Re based on the square root of this
area is 23,000. A frame with a square outline would give 25,953.

Keep the original 15% criterion and the E1 reference of 165.2 from equation
20 at 2.2% tunnel turbulence. The lower acceptance limit is 140.42. Record
the uniform-flow fit from equation 31 separately (183.34). Use the
maximum solid temperature for the rise above the inlet. The earlier E1
misses stand.

On Auto the worker now refuses the temperature before taking a step.
Only 23.9 cells span the wall where the speed calls for 46.4. The estimated
maximum manual spacing that could resolve it with local wall refinement,
2.05 mm, needs 5,898,816 reporting cells against a limit of 4,000,000.
The `--limits` replay checks both messages. Neither refusal counts as a
pass on the heat transfer coefficient.
