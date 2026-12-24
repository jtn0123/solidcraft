# Bonded joints: limits, set before the final runs

Exploratory runs came first (33 flat cases, 13 curved or Tet4 cases, 16 supported laps). The limits below were
written after them and before the final runs. The final cases of B use mesh sizes that no exploratory run used.
A limit is never changed after a miss.

"True tie error": the largest difference in nodal von Mises stress at the joint between the dual and the
standard condition on the same mesh, over the joint's highest stress. In A3 it is the difference from the exact
solution instead. "Check": the number the warning reports.

## A. Accurate (standard) condition, worker unit tests in `consistent.rs`

| # | What | Limit |
|---|---|---|
| A1 | Uniform and linear traction; partial overlap; supports on the joint; tilted; both tie directions; nested and non-nested: displacement, energy, stress at integration points and at the joint, force and moment balance | each <= 1e-8 relative |
| A2 | Exact bending solution for bodies with unequal E and unequal Poisson ratio: same quantities | each <= 1e-8 relative |
| A3 | Check against the exact solution of A2, on the dual tie | ratio check/true 0.85 to 1.25 where true >= 1% |

## B. The warning, worker unit tests in `tied.rs`

| # | What | Limit |
|---|---|---|
| B1 | Flat Tet10 joints without a support on the joint: check/true, where true >= 1% | 0.85 to 1.25 |
| B2 | Curved, Tet4 and supported joints: check/true, where true >= 1% | 0.70 to 1.50 |
| B3 | Every case with a true tie error above 6% | warns |
| B4 | Every case with a true tie error below 3% | silent |
| B5 | Uniform traction (dual tie), linear static studies with the accurate condition, tied free expansion | silent |

## C. Whole studies, fork end-to-end tests (`tests.rs`)

| # | What | Limit |
|---|---|---|
| C1 | Offset boss on a plate (partial overlap), linear static: force and moment balance | <= 1e-8 relative |
| C2 | Same study: joint warnings | none |
| C3 | Flexure with a coarse secondary side, nonlinear static: warning names the joint | exactly one |
| C4 | Same flexure, linear static: joint stress against F L z / I at the joint | <= 5% of the outer-fibre stress there, no joint warning |

## Results

Final runs, release build at `effb100` plus `worker.patch`. No limit was changed.

| # | Limit | Result | |
|---|---|---|---|
| A1 | <= 1e-8 | largest of 71 solves 4.3e-9 (support on one side of the joint, 5/7 cells) | pass |
| A2 | <= 1e-8 | largest of 18 solves 7.7e-10; the dual tie gives 0.5 to 7.6% at the joint | pass |
| A3 | 0.85 to 1.25 | 0.98 and 1.00 in the two cases with a true error >= 1% (1.02 and 1.06%); the other 16 are below 1% | pass |
| A3, also on the bending cases of A1 | same | 1.00 in the four cases >= 1% (3.21, 3.75, 4.82, 11.01%) | pass |
| B1 | 0.85 to 1.25 | 0.89 to 1.07 | pass |
| B2 | 0.70 to 1.50 | 0.88 to 1.19 | pass |
| B3 | > 6% warns | all 11 warn | pass |
| B4 | < 3% silent | all 5 silent | pass |
| B5 | silent | silent | pass |
| C1 | <= 1e-8 | force 3.8e-14, moment 9.0e-15 | pass |
| C2 | none | none | pass |
| C3 | exactly one | one, naming 'Bond', "about 23%"; the true error against beam theory is 24.3% | pass |
| C4 | <= 5%, silent | 0.52%, silent | pass |

The first run of A3 missed (0.29, 1.02% read as 0.30%). The fault was in the test: it passed the check FieldCraft's
raw tie rows, which name other secondary nodes, where the worker passes weights on main nodes only. The test now
eliminates them; the check itself and the limit did not change.

Between 3 and 6% no limit applies: 4.18 and 4.43% are silent, 4.75 and 4.83% warn (threshold 4.5%).

Check against true tie error, each case of B:

| Case | True | Check | |
|---|---:|---:|---|
| flexure 4.4/3.1 mm, main flexure | 4.43% | 4.41% | silent |
| flexure 4.4/3.1 mm, main beam | 8.52% | 7.97% | warns |
| soft flexure 2.2/3.1 mm, main flexure | 29.35% | 26.04% | warns |
| soft flexure 2.2/3.1 mm, main beam | 2.02% | 1.99% | silent |
| soft flexure 2.1/4.5 mm, main flexure | 12.53% | 11.87% | warns |
| soft flexure 2.1/4.5 mm, main beam | 1.14% | 1.13% | silent |
| post 4.5/3.2 mm, pulled | 4.75% | 4.86% | warns |
| post 4.5/3.2 mm, pushed, soft plate | 6.71% | 6.91% | warns |
| post 2.8/3.6 mm, pulled | 4.83% | 4.91% | warns |
| post 2.8/3.6 mm, pushed, soft plate | 7.50% | 8.00% | warns |
| lap 3.5/2.6 mm, support beside the main side | 2.83% | 2.80% | silent |
| lap 3.5/2.6 mm, support on the secondary side | 28.82% | 34.35% | warns |
| lap 3.5/2.6 mm, support on both | 10.98% | 11.43% | warns |
| lap 2.4/3.4 mm, support on both | 15.70% | 14.84% | warns |
| sleeve 3.5/2.5 mm, main core | 1.15% | 1.12% | silent |
| sleeve 3.5/2.5 mm, main sleeve | 15.18% | 16.63% | warns |
| sleeve 2.5/3.6 mm, main core | 2.21% | 2.23% | silent |
| linear flexure 3/2.2 mm, main flexure | 4.18% | 4.06% | silent |
| linear flexure 3/2.2 mm, main beam | 7.57% | 6.63% | warns |
| linear post 2.8/2.3 mm, pushed, soft plate | 9.52% | 8.97% | warns |

# Second round, after the independent review

Exploratory runs came first here too. The limits below were written after them and before the final runs. The final
meshes of D1, D2 and D3 were not used in any exploratory run. The limits above stay
in force, and their tests ran again.

"Exact" now means: nodal values of a closed-form displacement field are made the solution of the discrete model. The
forces for it are the stiffness times those values, less the traction `σ n` over the joint, which the test integrates
itself. The integration subdivides the secondary faces until each piece lies on one main face, and shares only the list
of faces and the Gauss points with the ties and the check. D3 uses the exact bending solution of A2. The fields are a uniform stress in all six components, bending, and a stress that varies along a curved joint.

"True" in B1 to B4 came from solving the same model with this worker's own standard condition. Those rows are a
consistency check of the estimate, not an independent one. D2 and D3 are independent.

| # | What | Limit |
|---|---|---|
| D1 | Flat joints with a round outline, standard condition: error of the von Mises stress at the joint against the exact solution, over the highest there. Boss on a plate | <= 0.1% |
| D1 | Same, two round bars or quarter tubes end to end, either side main | <= 0.5% |
| D2 | Check/true against the exact solution, where true >= 1%: round outlines, a cylindrical joint, linear elements | 0.85 to 1.25 |
| D2 | Every such case above 6%; below 3% | warns; silent |
| D2 | Cases with true >= 1%, so that the ratio is tested | at least 8 in all, at least 2 each of round, cylindrical and linear |
| D3 | Unequal E and Poisson ratio, check/true against the exact solution where true >= 1% | 0.97 to 1.03 |
| D3 | Such cases | at least 8 above 1%, at least 4 above 3% |
| D4 | Factor of the joint's own matrix with the mesher's node labels, about 2,400 secondary nodes | <= 50 entries per node |
| D5 | Main side 100 times softer than a coarser secondary side: error of the joint's stress against the exact solution | <= 0.1% |
| D6 | Random vibration, two joints without a common mode: both named; the weaker one's percentage against a study of it alone | within 2 points |
| D7 | A main side 1000 times softer (isolated, full overlap) | solved accurately, no joint warning |

## Results of the second round

Final runs, release build. No limit was changed and none was missed. D1, D2, D3 and D5 had not run on these
meshes before. D4, D6 and D7 had run in exploration on the same or nearly the same models, so they are regression
checks, not predictions.

| # | Limit | Result | |
|---|---|---|---|
| D1 boss | <= 0.1% | largest of 6 is 0.017% | pass |
| D1 bars and tubes | <= 0.5% | largest of 10 is 0.30% (tubes 4.5/2.6 mm, the finer one main, bending) | pass |
| D2 round | 0.85 to 1.25 | 0.93 to 1.22 in 12 cases of 1.16 to 5.68% | pass, near the upper limit |
| D2 cylindrical | 0.85 to 1.25 | 0.95 to 1.01 in 4 cases of 1.80 to 5.58% | pass |
| D2 linear | 0.85 to 1.25 | 1.09 and 1.23 in 2 cases, 3.41 and 13.25% | pass, near the upper limit |
| D2 warns / silent | > 6% / < 3% | only one case is above 6% (13.25%), and it warns; all below 3% are silent | pass |
| D3 | 0.97 to 1.03 | 0.99 to 1.00 in 8 cases of 1.27 to 24.82%, 6 of them above 3% | pass |
| D4 | <= 50 | 29 (70,343 entries, 2,407 nodes) | pass |
| D5 | <= 0.1% | 0.003% | pass |
| D6 | within 2 points | 16% alone, 16% beside the other | pass |
| D7 | accurate, silent | 1.5% of the outer-fibre stress from beam theory (the test allows 5%, as C4), silent | pass |

D7's "accurately" gave no number before the run; the 5% stood in the test only.

The old limits again, with the changed code: A1 largest of 71 solves 4.3e-9; A2 largest of 18 solves 7.7e-10; A3 and
every row of B as in the tables above. C1 force 2.6e-14 and
moment 6.5e-15; C2 none; C3 one warning, "about 23%", against 24.3%; C4 0.52%, silent.

Exploratory measurements behind D4 and D5, not repeated as tests:

- 12,588 secondary nodes with the mesher's labels: the joint's factor had 58.6 million entries and took 7.2 s; in a
  fill-reducing order it has 0.52 million and takes 9 ms. A joint of 2,000 nodes held by supports adds 1.6 s.
- The worst case built for the iteration (54,237 equations, very soft main side, coarse stiff secondary one): 400 steps
  took 14.3 s against 0.77 s for the factorization. It now stops at an error of 1e-6 after 128 to 135 steps, about 5 s.
  The limit is 200 steps, and a failure uses the same factor for the dual tie. An ordinary joint takes about 25 steps.
