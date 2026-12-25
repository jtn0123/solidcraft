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
