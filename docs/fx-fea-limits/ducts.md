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

The warning about coarse cells starts where 8 % or more is expected. Its estimate for ten cells at Re 1000 is "20 % or more";
the truth is 51 %.

## Not met, or not known

- The bend at 2 m/s (Re 1319) had not settled after 10,000 steps, and says so.
- Turbulent flow is refused, not computed.
- No bend, tee or valve was compared with a published loss.
- Nothing was compared with a measurement. All references are solutions of the same laminar equations, or balances.
