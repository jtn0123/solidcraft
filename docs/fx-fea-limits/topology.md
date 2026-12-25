# Shape optimisation: checks and pass limits

Written on 2026-12-24. The limits were written down before the first run of the cases they judge and do not change after a miss; the miss is reported.

All cases go through the product path: a `topology_opt` study solved by `fea-worker run` at the default settings (automatic mesh, 100 iterations, supported and loaded faces kept, crisp edges), except the kept volume, which is the paper's. Loads and supports given at a point act on a patch one cell of the paper's grid wide. Plates are a sixtieth of their length thick, in plane stress through a symmetry plane on one flat face.

"Known" means development runs had already shown the result; "blind" means never run with any version.

## What is judged

- Plates: c = C E t / F², with C the compliance (the load times its travel), E Young's modulus, t the thickness and F the load.
- Cantilevers from Sigmund and others: Φ = c f a, with f the kept share of the volume and a = 2.
- Both the optimiser's figure and that of the final shape, cut to 0 or 1 and solved again. **Limit: 10% either way.** Kept volume: within 0.01.

## References

- **A**: Andreassen, Clausen, Schevenels, Lazarov, Sigmund, Struct. Multidiscip. Optim. 43 (2011) 1–16, fig. 8, projection filter, 150 × 50 cells: 191.49. On 60 × 20 and 300 × 100 cells 189.14 and 193.24.
- **S**: Sigmund, Aage, Andreassen, Struct. Multidiscip. Optim. 54 (2016) 361–373, table 1 (flat; load over the middle fifth of the free edge, Poisson's ratio 0) and table 3 (1:2:¼).
- **Y**: Yin, Li, Lin, arXiv:2611.20664 (2026), tables 4 to 8, results without control of the topology.

Values only were taken from the papers, none of their code.

## Round 1, first version

| Case | Reference | Status | Optimiser, final shape | |
|---|---:|---|---:|---|
| Cantilever 2:1, 40% | Y 75.08 | **blind** | +6.0%, +6.3% | pass |
| Bridge 10:4, 40% | Y 21.75 | **blind** | −13.4%, −13.2% | miss, stiffer |
| L-shaped beam, 30% | Y 129.59 | **blind** | −2.7%, −2.3% | pass |
| Quarter ring 5/10, 30% | Y 98.16 | **blind** | +0.4%, +3.2% | pass |
| Cantilever 1:2:¼, 40% | S 52.51 | **blind** | +19.9%, +20.3% | miss |
| Cantilever 1:2:¼, 20%, expected to be hard | S 50.31 | **blind** | +48.7%, +53.3% | miss |

The half MBB beam was known from the start.

## Round 2, second version

The penalty on partly dense material now rose from 1 to 3 at the start instead of being 3 throughout. That was chosen on box, block and MBB cases by the stiffness of the final shape.

| Case | Reference | Status | Optimiser, final shape | |
|---|---:|---|---:|---|
| Cantilever 1:2, 50% | S 58.14 | **blind** | +11.4%, +11.8% | miss |
| Cantilever 1:2, 25% | S 54.55 | **blind** | +32.3%, +35.0% | miss |
| Short beam, load at the lower corner, 20% | Y 178.94 | **blind** | +3.9%, +9.0% | pass |
| Block cantilever 4:2:2, 20% | Y 111.38 | **blind** | −25.6%, −25.2% | miss, stiffer |

## Final version

The run now finds its layout first, with a plain filter and the rising penalty, and only then sharpens the edges. The schedule was chosen from several on eight cases: the cantilever 1:2 at 25 and 50%, the cantilever 2:1, the half MBB beam, the L-shaped beam, a 100 × 30 × 10 mm box at 20 and 30% and a 60 × 60 × 40 mm block. Only the final shape's stiffness counted, compared with the second version and not with the published figures. With the chosen one, compliance was 4.6% lower on average and at worst 5.7% higher.

The half MBB beam then came out 11% stiffer than published at the default settings: outside the limit, so a miss. The paper's problem includes a filter radius, 0.03 of the beam's length. A second run with that radius was written down before it was made, with the same limit. It passed.

No published case was left that had never been run and whose load and units are clear, so all cases of the last run are known.

| Case | Optimiser, final shape | |
|---|---:|---|
| Half MBB beam, default | −11.3%, −11.2% | **miss**, stiffer |
| Half MBB beam, paper's filter radius | −8.2%, −8.0% | pass |
| Cantilever 2:1, 40% | +3.6%, +3.9% | pass |
| L-shaped beam, 30% | −5.2%, −4.9% | pass |
| Quarter ring, 30% | −6.3%, −0.2% | pass |
| Cantilever 1:2, 50% | +7.2%, +7.4% | pass |
| Cantilever 1:2, 25% | +19.4%, +31.6% | **miss** |
| Bridge 10:4, 40% | −15.4%, −15.2% | **miss**, stiffer |
| Short beam, 20% | +4.2%, +16.9% | **miss** on the final shape |
| Block cantilever 4:2:2, 20% | −21.5%, −21.0% | **miss**, stiffer |
| Cantilever 1:2:¼, 40% | +19.5%, +19.9% | **miss** |
| Cantilever 1:2:¼, 20% | +45.4%, +47.3% | **miss** |

Every run settled and every volume was within 0.0003. The short beam was within the limit on the second version and is outside it on the final one.

# Round 3

Written on 2026-12-25. Limits as before: 10% either way on both figures, 0.01 on the volumes.

## Fourth version: an iterative solver

The systems were now solved by iteration, so the automatic mesh could aim at 80,000 elements instead of 12,000. The method of finding the layout was unchanged. Four cases never run before were written down, then run once.

| Case | Reference | Status | Optimiser, final shape | |
|---|---:|---|---:|---|
| Thick cantilever 1:2:¼, 30% | S 50.30 | **blind** | +16.9%, +17.4% | miss |
| Thick cantilever 1:2:¼, 50% | S 55.14 | **blind** | +3.9%, +4.0% | pass |
| Rod in torsion, R 10 mm, L 40 mm, 40% | theory, 1.5625 × the solid rod | **blind** | +8.9%, +9.0% | pass |
| Block MBB beam 6:2:2, 40% | Y 57.14 | **blind** | about −35% | miss, stiffer |

The theory for the rod: the stiffest use of the material is a closed tube at the outer radius, whose compliance is 1/(1 − (1 − f)²) times the solid rod's, with f the kept share.

## Fifth version: the surface of the exported shape

The mesh was therefore not the only cause. Three changes followed, chosen on the cantilever, block, box, bracket and MBB cases above by the stiffness of the final shape:

1. The penalty on half-dense material rises to 2 while the layout forms and falls back to 1.5 while the edges sharpen. The full 3 shut out thin walls, of which stiff thick parts are made.
2. In the last phase the surface of the shape itself moves, by its own derivatives. Elements it cuts count with the stiffness of their inside. What is solved is then what is exported.
3. Supported and loaded faces are kept solid by the elements that have a whole side on them, not by all that touch them with a corner.

The method was frozen at this point (commit 652ae71 of the worker). Six cases never run before were written down with their limits, then run once.

| Case | Reference | Status | Optimiser, final shape | |
|---|---:|---|---:|---|
| Thick cantilever 1:2:¼, 15% | S 51.38 | **blind** | +8.4%, +9.7% | pass |
| Thick cantilever 1:2:¼, 10%, expected to miss | S 53.31 | **blind** | +6.9%, +9.2% | pass |
| Cantilever 1:2, 75% | S 64.28 | **blind** | −3.3%, −3.3% | pass |
| Cantilever 1:2, 12.5%, expected to miss | S 54.71 | **blind** | +3.5%, +5.8% | pass |
| Rod in torsion, 25% | theory, 2.2857 × the solid rod | **blind** | +9.5%, +9.7% | pass |
| Thick cantilever, 30%, supported and loaded faces not kept | S 50.30 | **blind** | +1.6%, none | half a pass |

In the last case the loaded face lost some of its material, so the final shape could not be solved. The result says so and gives no figure for it.

## Two checks for the stiffer cases

- **Best possible.** With any density allowed to carry in proportion and no filter, the problem has a single best answer, which no layout on the same mesh can beat. Limit, written before the first of these runs: the final shape within 10% of it. The [verification page](../fx-fea-verification.md#shape-optimisation) gives the results. One miss: the 60 × 60 × 40 mm block at 30% came out 23% above it. How much of that a real layout could win back is not known.
- **The paper's own member thickness** for the half MBB beam. Its filter allows no member thinner than 6 mm on this beam. With 6 mm asked for, the result is −10.2%, −10.0%: a miss, just.
