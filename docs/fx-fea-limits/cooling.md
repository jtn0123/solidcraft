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
