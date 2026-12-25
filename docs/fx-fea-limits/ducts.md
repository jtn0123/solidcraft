# Acceptance limits: pressure drop and cooling in ducts and bores

Written 2026-12-24 for the duct solver that replaced the one in [airflow.md](airflow.md). A limit is not changed after a miss: the
miss is reported here. **Blind** means never run with any version of this solver when the limit was set, and then run once
on finished code. The other cases were used while the solver was built.

Air: 1.204 kg/m³, 1.825e-5 Pa·s, 0.0257 W/(m·K), 1007 J/(kg·K). Everything is at the study's defaults (automatic cells, 10,000 steps)
unless stated. Drops are in dynamic pressures of the inlet speed, K = Δp / (½ρU²).

## References

- **Shah**: R. K. Shah, *J. Fluids Eng.* 100:177, 1978, for developing laminar flow. With x = L / (D Re),
  K = 13.74 √x + (K∞ + 4 fRe x − 13.74 √x) / (1 + C / x²). Constants [fRe, K∞, C]: round [16, 1.25, 2.1e-4], square
  [14.227, 1.43, 2.9e-4], 2:1 [15.548, 1.28, 2.1e-4], 5:1 [19.071, 0.931, 7.6e-5], after Shah and London, 1978. The 2:1
  entries for K∞ and C were remembered and not found again to check; a 10 % error in that K∞ would move the reference by up to 6 %.
- **Marched**: the boundary-layer equations stepped down the passage from an even inlet, written for this work. Far down a
  tube it gives Nu 3.657 (exact) and an entrance loss of 1.249; between plates 0.671 (published 0.674); in the gap round a rod of half the bore's
  diameter 0.684, with the exact friction f Re = 95.25 (Darcy).
- **Borda and Carnot**: the momentum balance of a sudden widening. The narrow part's marched profile carries 1.301 times the
  momentum of an even one. The walls' friction behind the step is only bounded (0 to 0.2), so the reference is 2.34 ± 0.1.
- **Baehr and Stephan**: *Heat and Mass Transfer*, the mean Nusselt number of flow and heat that develop together in a tube with
  evenly warm walls. It is a fit, and 5 to 6 % above the marched solution here.
- **Shah and London**, 1978: Nu far down a duct with evenly warm walls, 2.976 (square) and 3.391 (2:1).

Not used: the paper of Oliveira and Pinho on sudden widenings and the correlation of Shapiro and others (1954), because neither
could be read.

## Limits

| # | Case | Compared with | Limit |
|---|---|---|---|
| D1 | Pressure drop of every straight passage, laminar | Shah; the gap round a rod: marched | 10 % |
| D2 | Pressure drop of a sudden widening | Borda and Carnot | 10 % |
| D3 | Mean Nu of round bores | Baehr and Stephan | 15 % |
| D4 | Nu far down a rectangular bore at Re 100, from two lengths | Shah and London | 10 % |
| D5 | Every default run settles, with no warning about its cells | | |
| D6 | The friction and the film coefficient offered for turbulent flow | Nikuradse, Blasius; Dittus and Boelter | 10 %; 15 % |
| D7 | The release gate: 20 mm square duct at 0.1 m/s on 16 cells (the older limit, kept) | Shah | 8 % |

## Results

| # | Case | Result | Verdict |
|---|---|---|---|
| D1 | bore, 1 m/s (Re 660), Re 1000, 2000 | +3.5, +3.6, +1.2 % | met |
| D1 | square duct 20 mm at 1 m/s (Re 1319); slot 5:1 at Re 300 | +0.9, +2.5 % | met |
| D1 | **blind**: duct 10 × 20 mm at 1 m/s (Re 880) | +1.6 % | met |
| D1 | **blind**: gap round a rod, Re 100 and 1 m/s (Re 660) | +1.9, +3.8 % | met |
| D1 | bores at Re 50 to 2250, length 1 to 40 diameters | +0.2 to +5.3 % | met |
| D1 | square ducts and bores at Re 50, 100, 2250; slot at Re 1500 | +0.6 to +2.1 % | met |
| D2 | **blind**: 10 to 20 mm at Re 200 | −3.9 % | met |
| D3 | bore, Re 100 to 2000 (6 runs) | −5.5 to −7.4 % (marched: −0.3 to −2.8 %); on the hottest point, as the test takes it, −8.6 % at Re 1000 | met |
| D3 | **blind** for the version before the last correction: Re 300, L/D 8; Re 1500, L/D 6 | −5.9, −5.7 %; now −6.5, −5.7 % | met |
| D4 | **blind**: square bore, between 50 and 100 mm | 3.328, **+11.8 %** | **missed** |
| D4 | the same after the correction below | 2.925, −1.7 % | met, no longer blind |
| D4 | **blind**, after the correction: bore 10 × 20 mm, between 70 and 140 mm | 3.334, −1.7 % | met |
| D5 | all of the above | settled after 300 to 5600 steps | met |
| D6 | friction at Re 4000 to 1,000,000; film coefficient at Re 20,000 and 100,000 | within the limits | met |
| D7 | 0.02125 Pa against 0.02067 | +2.8 % | met |

**The miss.** With finer cells the square bore's Nu went up without end (2.96, 3.33 and 3.64 on 10, 20 and 30 cells across). The inlet's
face was held at the inlet temperature, and the walls begin right at it, so heat was conducted out through it: the more, the
smaller the cells. In truth the stream carries that heat back in. No heat now leaves against a stream that comes in. The same
bore then gives 2.87, 2.93 and 2.93. The flow was not touched, and no constant was set. The exact solution that an older unit test
compares with (air warmed evenly along a line) assumed the inlet's face to be cold, and was derived again for the new condition; its 2 % limit
stands, and the solver is within 0.7 %.

## Cells

| Case | Cells across | Difference |
|---|---|---|
| Bore, Re 100, L/D 10 | 8, 10, 12, 14, 16, 18, 20, 25, 26 | +6.1, +13.2, +5.3, +5.3, +1.0, +2.5, +1.7, +1.6, +1.8 % |
| Bore, Re 200, L/D 10 | 12, 22 (default) | +8.7, +3.3 % |
| Bore, Re 1000, L/D 10 | 10, 14, 15, 22 (default) | +51, +16.7, +9.4, +3.6 % |
| Bore, Re 2000, L/D 10 | 16, 22, 29 (default) | +9.9, +6.3, +1.2 % |
| 10 mm square duct with a sharp 90° bend, 1 m/s | 10, 20 (default), 30 | 2.181, 1.923, 1.903 Pa |

The warning about coarse cells starts where 8 % or more is expected. Its estimate for ten cells at Re 1000 was "20 % or more";
the truth is 51 %. It was replaced on 2026-12-25 (below).

## Second round, 2026-12-25

Reviewers found that the automatic cells were sized and limited by the part's box: a 6 mm bore 60 mm deep at 1 m/s read 6 % high in
a 40 mm block, 13 % in a 60 mm one and 41 % in a 100 mm one. The grid now follows the passage. The references and limits below
were written before the runs they judge. The blind ones were run once, on finished code. Only a note's text and the tests were
changed after them.

| # | Case, at the defaults | Reference | Limit |
|---|---|---|---|
| R1 | That bore in 40, 60 and 100 mm blocks (Re 396), the reviewers' setup | Shah: K 2.698 | 10 % |
| R2 | The 100 mm block with 1 W | Baehr and Stephan: Nu 5.85 | 15 % |
| R3 | **blind**: 5 mm square bore 60 mm deep, off the middle of an 80 mm block, 1 m/s (Re 330) | Shah: K 3.342 | 10 % |
| R4 | **blind**: 10 mm square duct with a 90° bend between 100 mm legs, Re 500, bend radius 68.6 mm (a/R = 0.0729) | Shah for the straight length and Shiragami and Inoue's measured law for the bend: K 5.583 in all, 1.983 in the bend | 10 % in all, 15 % in the bend |
| R4 | **blind**: the same, bend radius 17.1 mm (a/R = 0.292) | the same: K 4.204 in all; 0.631 in the bend | 10 % in all; the bend reported only |
| R5 | **blind**: plastic pipe (0.2 W/(m K)), 30 and 10 mm, 200 mm long, 1 W, Re 500: hottest place over the inlet | 13.86 (air) + 13.83 (film, Nu 4.48 at x* = 0.056, Shah and London) + 2.93 (wall) − 1.28 (conducted back) = 29.3 K | 15 % |
| R6 | **blind**, written after R4 had missed: 10 mm square duct, bend radius 150 mm, Re 300, drop between 45 and 80° | developed flow in a curved duct, below: K 0.2483 for each 10 mm | 10 % |

- **Shiragami and Inoue**, *J. Chem. Eng. Japan* 14:173, 1981: laminar flow through 90° bends of square section rubs
  0.291 (Re √(a/R))^0.35 times as much as in a straight duct (a: half the side, R: the bend's radius), for Re √(a/R) from 100 to 400.
- **Developed flow in a curved duct**: the steady equations in cylindrical coordinates, solved for this work on a section of the duct.
  They give 1.3086 and 1.3089 times the straight duct's drop on 24 and 48 cells across at R6. As a check, a nearly straight duct gives 0.998.

| # | Result | Verdict |
|---|---|---|
| R1 | 2.792, 2.844, 2.857: +3.5, +5.4, +5.9 % | met |
| R2 | 5.41: −7.5 % | met |
| R3 | 3.416: +2.2 % | met |
| R4, 68.6 mm | 5.979 in all: +7.1 % | met |
| R4, 68.6 mm | 2.379 in the bend: **+20 %** | **missed** |
| R4, 17.1 mm | 4.999 in all: **+19 %**; 1.426 in the bend, more than twice the reference | **missed** |
| R5 | 29.5 K: +0.5 % | met |
| R6 | 0.2572: +3.6 % | met |

R6's first three starts ended in mistakes of the test's own reading of the results, before it had read a value. The tests hold R1 (without the 40 mm block), R2,
R3, R5 and R6. R4 was run by hand.

**The misses.** The solver was not changed after them. What was found:

- Cells of 0.625, 0.5 and 0.45 mm give 6.077, 5.979 and 5.942 for the 68.6 mm bend, which points to about 5.8 on endless cells: still
  4 % over the reference in all and about 10 % in the bend.
- Straight ducts of the same lengths read 3.8 % high on the same cells.
- In the 17.1 mm bend with 50 mm legs, the energy the air loses is 2.648, 2.617 and 2.616 on 16, 20 and 25 cells across. The friction worked out
  from its velocities is 2.249, 2.379 and 2.452, and the gap closes as the square of the cell size, as it should.
- The exact equations give 1.81 and 2.27 times the straight duct's drop at the two bends' curvature, where the measured law gives 1.62 and 2.07.
- With legs of 250 mm, where the flow reaches the bend fully formed as it did in the measurements, the bends cost 1.35 (68.6 mm) and 1.44
  (17.1 mm) more than a straight duct, and the measured law gives 0.76 and 0.33.

So the measured law is probably low, but this is not proven by a second measurement, and the misses stand.

**Coarse cells.** About 250 runs of round and square ducts, 2.5 to 30 diameters long, on 5 to 20 cells across, at Re 20 to 2000, set the new
estimate. For ten diameters:

| Cells across | 6 | 8 | 10 | 12 | 14 | 16 | 18 | 20 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Round, Re 1000 | +155 % | +41 % | +34 % | +18 % | +10 % | +13 % | +5 % | +5 % |
| Round, Re 2000 | +246 % | +75 % | +60 % | +32 % | +20 % | +23 % | +9 % | +10 % |

The estimate was worse than the truth in ten runs of eleven. Where it is under 100 %, the truth was at most a fifth of it more. It is a fit to
these runs, not a proof.

**Long bores** at the defaults, run while the solver was built: 30 and 60 diameters at Re 2000 +6.2 and +6.6 %, 100 diameters at Re 1500
+5.8 %.

**The older cases,** solved again by the tests on the new grids. The limits are as above and all are met.

| Case | Before | Now |
|---|---:|---:|
| Bore, 1 m/s, Re 1000, Re 2000 | +3.5, +3.6, +1.2 % | +3.8, +4.4, +5.0 % |
| Square duct 20 mm; 10 × 20 mm; slot | +0.9, +1.6, +2.5 % | the same |
| Gap round a rod, Re 100, 1 m/s | +1.9, +3.8 % | +1.8, +3.0 % |
| Sudden widening | −3.9 % | −5.0 % |
| Nu of the bore at Re 1000, on the hottest point | −8.6 % | −8.5 % |
| Nu far down the square and the 10 × 20 mm bore | −1.7, −1.7 % | −4.1, +0.7 % |

## Still not met, or not known

- The bend at 2 m/s (Re 1319) had not settled after 10,000 steps, and says so.
- Turbulent flow is refused, not computed.
- The loss of short bends against measurements: 7 and 19 % high in all, 20 % and more than twice in the bends' own share (R4).
- No tee or valve was compared with a published loss, and no bend was checked with heat.
- The bends' law is the only measurement here. All other references are solutions of the same laminar equations, or balances.
