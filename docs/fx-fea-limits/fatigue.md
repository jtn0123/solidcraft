# Fatigue checks: limits, sources and results

Sections 1 to 4 were written before the blind runs. Section 5 onwards holds results. No limit was changed after a run.

## 1. Sources and what was read

| Source | Read at the source | Used for |
|---|---|---|
| NACA TN 2324 (Grover, Bishop, Jackson, 1951), NTRS 19930083007 | Table 1 (p. 18), Tables 2–4 (pp. 19–26) | Strengths and smooth-sheet lives |
| NACA TN 2389, NTRS 19930083340 | Text, Table 1 (p. 10), Tables 2–3 (pp. 11–16), Figs 1–2 (pp. 36–37) | Specimens with K_t 2 and 4; 24S-T3 lives |
| NACA TN 2639, NTRS 19930083512 | Text pp. 2–3, Fig. 1 (p. 16) only | Specimen with K_t 1.5 |
| NACA TN 2390, NTRS 19930083075 | Text pp. 2–4, Fig. 1 (p. 14) only | Specimen with K_t 5 |
| NACA TN 3495 (Sines, 1955), NTRS 19930087814 | pp. 12–18 | Amplitude and mean-stress measure; Maier's cylinders |
| NASA TM X-56068 (Crews, Hardrath), NTRS 19660004119 | Text | Drop of the mean stress at a yielded notch |

Stresses in the NACA tables are nominal net-section stresses. Each notched series holds the nominal mean stress S_m, so R = (2 S_m − S_max)/S_max.

## 2. Method fixed for every comparison

- **Only fatigue input:** the smooth R = −1 rows of TN 2324 for the same alloy. The line log N = A + B log S is a least-squares fit to failures inside the critical section, leaving out specimens the table calls buckled. It is entered as two measured points at the shortest and longest fitted life.
- **Endurance limit:** the highest R = −1 run-out stress below every failure (75S-T6: 24 ksi, 4130: 45 ksi). 24S-T3 has no run-out at R = −1, so the line is continued to 10⁸ cycles (12.35 ksi).
- **Stress:** the worker solves the sheet with the notch meshed in 3D, quadratic elements, notch size r/10, symmetric quarter and half thickness. No K_t from the reports and no notch-sensitivity factor enters.
- **Score:** predicted life / measured life for each specimen that failed. An infinite prediction for a specimen that failed is an unsafe miss whatever its size. Run-outs are listed apart: they give only a lower bound.
- Every row of a table is scored unless the table itself says that the specimen buckled, was reloaded, or failed in the grips.

## 3. Exploration (seen before the limits)

24S-T3, smooth and with K_t 2 and 4, scored in a script with solved stress factors:

- Smooth, all R: Smith–Watson–Topper median 1.18, largest 5.8. Goodman median 0.52, largest 7.5. Gerber median 2.9, largest 28. No correction: median 11, largest 1010.
- Notched, 107 failures, elastic mean stress: largest ratio 0.94 for Goodman and Smith–Watson–Topper. Medians fall to 10⁻⁵ (Goodman) and 0.02 (Smith–Watson–Topper) at high mean stress.
- Notched, mean stress lowered by local yielding: largest 1.41 for both. 68 of 107 within a factor 3 with Smith–Watson–Topper.
- Solved factors on net stress: 2.11 hole, 2.17 edge, 2.20 fillet, 4.47 edge, 4.71 fillet.

An elastic local stress with a smooth curve is expected to **underpredict** life at sharp notches: the peak covers a very small volume, and small notches weaken a part less than K_t says. The reports state this themselves. It is left in, not fitted away.

## 4. Limits

**Blind:** 75S-T6 and 4130 with K_t 2 and 4 (TN 2389); all three alloys with K_t 1.5 (TN 2639) and K_t 5 (TN 2390). Their lives had not been looked at.
**Partly blind:** 75S-T6 and 4130 smooth at R > −1. The tables had been read for the R = −1 input rows, but not scored.
**Not blind:** 24S-T3 with K_t 2 and 4, and the closed-form cases, which were run while the code was written.

| # | Quantity | Limit |
|---|---|---|
| A1 | Reported life on notched failures, Goodman and Smith–Watson–Topper each | no ratio above 3; at most 2% above 2 |
| A2 | Infinite life reported for a notched specimen that failed | none |
| A3 | Group median (alloy × specimen) of the reported life | at most 1 |
| A4 | Group median at S_m = 0 for K_t 1.5 and 2 | at least 0.2 |
| B1 | Yield-lowered estimate, Smith–Watson–Topper, K_t 1.5 and 2: group median | 0.2 to 2 |
| B2 | The same for K_t 4 and 5: group median | 0.02 to 2 |
| B3 | The same, all notched failures | none above 10; at most 5% above 3 |
| C1 | Smooth sheet with a mean stress, Smith–Watson–Topper: alloy median | 1/3 to 3 |
| C2 | The same: single specimens | at most 5% above 5; no infinite life for a failure |
| C3 | Smooth sheet, Goodman: alloy median | at most 1.5 |
| D1 | Quadratic meshes with 2, 3, 4, 8 and 24 facets on the notch arc, four other specimens (hole 2, fillet 2, edge 1.5, edge 5): life against the r/14 mesh | within a factor 2, or the coarse-mesh warning appears |
| D2 | The same: solved peak stress | within 10%, or the warning appears |
| E1 | Worker against an independent script over R = −2 to 0.9, both signs, five corrections | 0.5% on life |
| E2 | Twisted shaft; closed cylinder; bent bar (safety factor at the surface) | 2%; 3%; 2% |
| E3 | Closed against open cylinder (Maier, TN 3495 pp. 17–18: no change in hoop strength) | strength ratio 0.9 to 1.0 |

## 5. Read after the limits were set

The table in section 1 is as it stood before the blind runs. These were read afterwards, at the same NTRS records:

- TN 2389, Tables 4–7 (pp. 17–28): 75S-T6 and 4130 with K_t 2 and 4. Checked against the page images, except p. 28, where only the text layer was read.
- TN 2639, Tables 2–4 (pp. 8–10): K_t 1.5, three alloys.
- TN 2390, Tables 2–4 (pp. 7–9): K_t 5, three alloys.
- TN 2324, Tables 3–4 (pp. 22–26): smooth 75S-T6 and 4130 at R above −1.

## 6. Results against the limits

Lives come from two paths. All 495 failed and 70 surviving specimens were scored in a script that uses the worker's solved stress factors and its own S–N code. The released worker itself then solved 128 of the load cases with Smith–Watson–Topper (the first 80, then every ninth) and 62 with Goodman (every ninth), which cover 145 and 74 specimens from all 16 groups. The two paths differ by at most 1.04% on life. No specimen was infinite in one and finite in the other. Where a worker life exists, it is the one scored.

| # | Result | Verdict |
|---|---|---|
| A1 | Goodman: largest ratio 1.15, none above 2. Smith–Watson–Topper: largest 2.21, one of 495 (0.2%) above 2 | pass |
| A2 | None | pass |
| A3 | Largest group median 0.11 (Goodman), 0.26 (Smith–Watson–Topper) | pass |
| A4 | 24S edge 1.5: 0.44; 75S edge 1.5: 0.23. 75S hole 2: 0.18, edge 2: 0.077, fillet 2: 0.066. 4130 hole 2: 0.081, edge 2: 0.037, fillet 2: 0.018, edge 1.5: 0.059 | **miss** in 7 of 9 groups, all short |
| B1 | 24S edge 1.5: 0.47; 75S edge 1.5: 0.26. 75S hole 2: 0.16, edge 2: 0.030, fillet 2: 0.066. 4130 hole 2: 0.011, edge 2: 0.00005, fillet 2: 0.0063, edge 1.5: 0.018 | **miss** in 7 of 9, all short |
| B2 | 75S edge 4: 0.080. 75S fillet 4: 0.0008, 4130 edge 4: 0.00006, 4130 fillet 4: 0.00001, 24S edge 5: 0.0045, 75S edge 5: 0.0011, 4130 edge 5: 0.0002 | **miss** in 6 of 7, all short |
| B3 | Largest 2.21, none above 3 | pass |
| C1 | 75S: 1.24 (59 failures). 4130: 0.15 (34 failures) | 75S pass; **4130 miss**, short |
| C2 | 75S: 8 of 59 (13.6%) above 5, largest 22. 4130: none above 5. No infinite life for a failure | **75S miss, on the unsafe side** |
| C3 | 75S: 0.18. 4130: 0.057 | pass |
| D1 | Life between 0.52 and 1.30 times the fine-mesh life in 20 meshes | pass |
| D2 | 19 of 20 within 10% (−4% to +3.3%) or flagged. Hole 2 with 4 facets: 10.8% high, no warning; its life is 0.52 of the fine-mesh one | **miss**, short life |
| E1 | 160 cases (8 values of R, both signs, 5 corrections, assumed and measured curve): largest error 1.5 × 10⁻⁸ | pass |
| E2 | Unit tests of the worker with these limits | pass |
| E3 | Strength ratio 0.928 | pass |

### The unsafe miss (C2)

Smooth 75S-T6 sheet with a tensile mean stress. The worst specimen failed at 23,600 cycles where 520,000 were predicted (R = 0.02, 45 ksi). The table says it broke 1 in. outside the critical section. Of those that broke inside it, the worst are about 11 times too long (R = 0.6, 80.5 ksi: 14,500 against 158,000) and 10 times (R = 0.4, 50 ksi: 173,200 against 1,810,000). Goodman does no better here: 6 of 59 above 5, and one failed specimen gets infinite life (37.5 ksi, R = 0.02, 202,500 cycles). Its equivalent stress is 23.9 ksi against an endurance limit of 24 ksi, so the worker's warning about a margin below 10% appears.

A line through the middle of nine scattered R = −1 failures cannot do better. The answer was to add a warning, not to move the limit: every finite life read from a measured curve now says that it is typical, not safe, gives this factor of ten, and shows the life at 10% more stress.

### Why notched lives come out short

- The peak stress acts on a very small volume, and small notches weaken a part less than K_t says. No notch-sensitivity factor is applied.
- Above the stress at 10³ cycles the life drops to one cycle. High-strength 4130 with K_t 2 at 45 ksi peaks at 95 ksi, above that end, and gets one cycle; the specimens lasted about 40,000. This makes most of the 4130 medians tiny.
- Of the 495 failures, 66 fall within a factor 3 of the yield-lowered Smith–Watson–Topper estimate and 140 within 10.
- One of the 70 surviving specimens is predicted to have infinite life. The model rarely clears a notched part that would in fact survive.

### Other corrections on smooth sheet (observation, no limit)

| | 75S median | 75S infinite for a failure | 4130 median | 4130 infinite for a failure |
|---|---|---|---|---|
| Smith–Watson–Topper | 1.24 | 0 of 59 | 0.15 | 0 of 34 |
| Goodman | 0.18 | 1 | 0.057 | 0 |
| Gerber | 2.5 | 10 | 0.64 | 1 |
| None | infinite | 30 | 1.8 | 4 |

This is why the worker warns when Gerber or no correction gives more than twice the Goodman life.

## 7. Life error from stress error

On a straight line in log–log axes, a relative stress error e changes life by (1 + e)^B. The three fitted lines have B = −6.4 (24S-T3), −8.9 (75S-T6) and −12.5 (4130):

| Stress error | 24S-T3 | 75S-T6 | 4130 |
|---|---|---|---|
| 2% | 1.14 | 1.19 | 1.28 |
| 5% | 1.37 | 1.55 | 1.84 |
| 10% | 1.84 | 2.34 | 3.29 |

So a peak stress that is right within 2% still leaves life uncertain by up to 30%, before any scatter between specimens. The worker reports the life at 10% more stress for each study.

## 8. The old worker on the same bar

Uniform bar, S_ut 500 MPa, S_y 400 MPa, S_e 200 MPa at 10⁶ cycles, pushed at the solved end:

| R | Correction | Load (MPa) | Old life | New life | Exact |
|---|---|---|---|---|---|
| −2 | Goodman | −180 | 77,580 | 14,310 | 14,310 |
| −2 | Soderberg | −180 | 77,580 | 8,847 | 8,847 |
| −1.5 | Goodman | −216 | 77,580 | 29,310 | 29,310 |
| −0.5 | Goodman | −305 | 77,580 | 317,800 | 317,800 |
| 0 | Goodman | −351 | 77,580 | infinite | infinite |

The first three rows were unsafe: at R below −1 the unsolved end pulls harder than the solved end pushes, and the old worker saw no tensile mean stress. All 32 pulled cases and the R = −1 cases are unchanged.

# Second round: small notches, scatter, coarse arcs

Sections 9 to 12 were written before the blind runs of this round. Results start at section 13. No limit was changed after a run.

## 9. Sources and what had been seen

| Source | Read at the source | Used for |
|---|---|---|
| NACA TN 2805 (Kuhn, Hardrath, 1952), NTRS 19930083528 | Method, Fig. 3 | Notch factor and the material length for steel |
| NASA TM X-54535 (Kuhn, 1964), NTRS 19650025604 | Eq. (2), Fig. 2(a) steel, Fig. 2(b) aluminium (which repeats Kuhn and Figge, NASA TN D-1259), stated accuracy (p. 12) | The same, and aluminium |
| NACA TN 3291 (Hyler, Lewis, Grover, 1954), NTRS 19930084110 | Table 1, smooth rows of Tables 6–10 (checked on the page images) | Notched round bars, rotating beam, 75S-T6 |
| NASA TN D-111 (Grover, Hyler, Jackson, 1959), NTRS 19980223991 | Text to p. 4, Table 1, Fig. 1 | Notched sheet, K_t 4 with radii 0.0035 and 0.071 in. |
| NIST/SEMATECH e-Handbook, §7.2.6.3 | Whole page | Tolerance factor for a design curve |

**Seen before the limits, so not blind:** every notched sheet of round 1; the 1/2 in. notched bars of TN 3291 (Table 8, seen by accident while the smooth rows were copied); a few averages of polishing trials on 1/8 and 1/4 in. notched bars (Tables 3 and 4, at 20 and 30 ksi).
**Blind:** the notched rows of TN 3291 Tables 6, 7, 9 and 10 (1/8, 1/4, 1 and 1¾ in.) and all fatigue lives of TN D-111. The 1/8 and 1/4 in. bars are only partly blind because of the trial averages.
**Not independent:** the aluminium length of 1962 may have been drawn through these same tests, so for aluminium the comparison is new to this program but perhaps not to the method. The steel length is from 1952, before the 4130 tests of TN D-111.

## 10. Method of the allowance for small notches

`K_N = 1 + (K_T − 1)/(1 + √(ρ′/ρ))`. As a stress: `s_N = s_nom + (s₀ − s_nom)/(1 + √(ρ′/ρ))`. √ρ′ depends on the tensile strength only and is read from the published curves. Nothing is fitted here.

- `ρ` comes from the slope of the solved stress below the surface: `ρ = (7/3) s₀ / (slope − bending slope)`, exact for a round hole in a wide plate. A deep notch falls more gently (2 instead of 7/3), so it reads as a larger radius and gets a smaller allowance.
- `s_nom` is the surface value of the straight line with the same force and moment as the solved profile, or the stress at depth `ρ` if that is higher.
- The allowance fades to nothing between a radius of 4 and 2 elements, for a surface that turns by 5° to 15° at the node (5° to 9.7° since the review below), and for a surface load of 10% to 20% of the peak. The worker then says why no allowance was made.
- The authors give ±20% on the notch factor for 84% of about 300 steel tests and 77% of 160 aluminium sets, near the fatigue limit.

**Lives from tests of this round** use the same rules as section 2. For TN 3291 the smooth rows of all five sizes are pooled into one line (88 failures, B = −6.82, standard deviation of log life 0.476). No run-out lies below every failure, so the line goes on to 10⁸ cycles (14.7 ksi). For TN D-111 the lines of section 2 are used: it is the same sheet stock.

## 11. Rule for the headline life

The allowance raises life, so it is on the unsafe side. It becomes the reported life only if all of these hold on **all blind failures** together:

- no infinite life for a specimen that failed;
- no predicted life above 10 times the measured one, and at most 2.5% above 3 times;
- no group median (size of bar, or alloy × radius) above 1.5.

If any fails, the reported life, damage, safety factor and verdict stay without the allowance, and the life with it is shown beside them.

## 12. Limits

| # | Quantity | Limit |
|---|---|---|
| N1 | Rule of section 11 | decides the headline; a "no" is a result, not a miss |
| N2 | Stress at which the model with the allowance gives the measured life, over the test stress: group median over failures at 10⁵ cycles or more | 0.80 to 1.20 (the authors' ±20%) |
| N3 | Group median of life: distance from 1 (as a factor), with the allowance against without | smaller with it in every group |
| N4 | Life without the allowance on the blind failures | none above 3 times the measured life, no infinite life |
| N5 | Change of stress on parts without a notch (box and round bar, pulled and bent, 3 meshes each) | at most 0.5% |
| N6 | Sharp corners (V of 30°, steps of 15 to 90°), 5 meshes each | never an allowance; a message unless no allowance would apply anyway |
| N7 | Refinement from r/4 to r/20: spread of the allowed peak stress | at most 5% |
| N8 | Allowed peak stress against the published formula with the true radius and the solved K_t, round and edge notches | at most 5% low, at most 15% high |
| N9 | Worker against an independent script (life from the reported factor) | 1% on stress |
| S1 | Seen smooth 75S-T6 and 4130 sheet with a mean stress (C2), design curve from the same R = −1 rows (their own standard deviation and count, 97.7% survival): share that failed before the design life | at most 5% per alloy; none above 3 times; no infinite life for a failure |
| S2 | Blind notched failures: design life without the allowance | none failed earlier |
| S3 | Blind notched failures: design life with the allowance | at most 5% failed earlier, none by more than 3 times |
| S4 | Tolerance factor against the NIST worked example | 0.5% |
| F1 | New sweep of arcs with 3, 5, 6, 7, 10 and 12 facets on six specimens (36 meshes): a solved peak more than 10% from the fine mesh | always with the coarse-mesh warning |
| F2 | The same sweep: meshes within 5% of the fine peak that get the new corner warning | at most 10% |

S1 is not blind. Its answer can be worked out beforehand: the largest ratio in round 1 was 22, and nine tests with a standard deviation of 0.359 shorten the life by about 22. The coarse-arc check of F1 was derived from the stress field at a corner (Williams, 1952) and the 10% limit of D2, not from the missed mesh; the missed mesh and the other 19 of D2 had been run again before this table was written, and the missed one now warns.

### Changes to the program after the limits and before any blind life was compared

The blind rows had been copied from the page images, but no predicted life had been set against them. All three changes came from looking at solved stresses.

1. One rough node on a free surface could carry a false surface load of 40% of the peak. It lost its whole allowance and set the shortest life. The surface load is now the smaller of the value at the node and the mean over the element faces there.
2. The gradient at one node could point along the surface. The line is now also tried straight in from each outer face, and the one with the fastest fall is used.
3. A corner in the mesh of up to 5° no longer gives the corner warning. On smooth pulled bars, meshes with 3° to 4° corners were within 1.3% of the exact stress and were flagged falsely.

### Order of the work, and changes made after the blind runs

The blind rows were scored once, with the program as it stood after the three changes above. A second, separate review of the code came after that and found the faults below. They were found on made-up parts (corners, bars) and by reading, not on the blind specimens. All 157 blind lives were then computed again with the corrected program: every number in sections 13 and 14 came out the same as in the first scoring. The repeat is a check, not a second blind run. The code was changed once more in the third round (sections 17 and 18), which replaces the design-curve results of section 14.

4. **An allowance at real corners.** The turn of the surface was looked for only at the most damaged node. The stress peak often sits one node beside a corner, or on a symmetry plane that hides half of it. In 19 of 98 meshes of sharp corners the old code gave an allowance, of up to 19% of the stress. The turn is now the largest within one element, and a symmetry plane counts as the mirrored surface.
5. **Shallow corners.** The allowance now ends at a turn of 9.7° instead of 15°.
6. **Smooth parts.** A stress that rises less than 1% above nominal gets no allowance, and the full one starts at 3%.
7. **Reasons.** With no allowance along any line, the steepest line now decides the reason and the coarse-mesh warning.
8. **False corner warning.** The corner warning now looks at the shape of the mesh only. It appeared on plain bars at the loaded end.
9. **Very long lives.** A finite life of 10⁹ cycles or more with the allowance was called infinite. It is now shown as finite.

No constant of the method (√ρ′, 7/3) was touched, and no limit.

# Results of the second round

## 13. Small notches on the blind specimens

157 failures: 71 notched round bars in rotating bending, and 86 notched sheets of three alloys under pull and push. "Ratio" is predicted over measured life.

| | Without the allowance | With it |
|---|---|---|
| Largest ratio | 3.16 | infinite (1 specimen) |
| Ratio above 1 | 7 (4%) | 51 (32%) |
| Ratio above 3 | 1 (0.6%) | 22 (14.0%) |
| Ratio above 10 | 0 | 4 |
| Infinite life for a failure | 0 | 1 |
| Within a factor 3 of the test | 28 | 61 |
| Within a factor 10 | 69 | 106 |

The infinite life: 75S-T6, radius 0.0035 in., 9 ksi, failed at 5,045,000 cycles.

| Group (√ marks a seen one) | Median ratio without | with | Stress ratio (N2) |
|---|---|---|---|
| Bar 1/8 in. | 0.19 | 1.7 | **1.206** |
| Bar 1/4 in. | 0.45 | 2.8 | 1.185 |
| Bar 1/2 in. √ | 2.7 | 11 | 1.456 |
| Bar 1 in. | 0.20 | 0.59 | 0.930 |
| Bar 1¾ in. | 0.22 | 0.51 | 0.905 |
| 24S-T3, 0.0035 in. | 1.3 × 10⁻⁴ | 0.12 | **0.758** |
| 24S-T3, 0.071 in. | 0.05 | 0.17 | **0.762** |
| 75S-T6, 0.0035 in. | 7.5 × 10⁻⁵ | 0.12 | 0.930 |
| 75S-T6, 0.071 in. | 0.063 | 0.30 | 0.902 |
| 4130, 0.0035 in. | 2.9 × 10⁻⁶ | 5.1 × 10⁻⁶ | **0.512** |
| 4130, 0.071 in. | 9.6 × 10⁻⁵ | 1.3 × 10⁻⁴ | **0.734** |

Bold: outside 0.80 to 1.20. Only the 1/8 in. bar misses on the unsafe side.

| # | Result | Verdict |
|---|---|---|
| N1 | One infinite life for a failure, 4 above 10 times, 14.0% above 3 times, two group medians above 1.5 | **No: the reported life stays without the allowance** |
| N2 | 5 of 10 blind groups outside (1 unsafe, 4 safe) | **Miss** |
| N3 | Closer in 9 of 10 blind groups. The 1/4 in. bar went from 2.2 times too short to 2.8 times too long | **Miss** |
| N4 | Largest 3.16 (1/8 in. bar, 12.5 ksi, failed at 1,133,000 cycles; a second bar at the same stress ran 56 million). None infinite | **Miss**, by 5% |

The authors' ±20% on stress is a factor of 3.5 on life for these bars, and the smooth bars alone scatter by a factor of 3 (one standard deviation). So the method can be as good as its authors say and still not be good enough for a life.

**The seen 1/2 in. bar is worse.** Its lives are too long even without the allowance: median 2.7, largest 4.0, over 11 failures. It is not part of the blind rule. It shows that the plain elastic life at a notch is not always on the safe side when the smooth curve comes from a widely scattered set.

## 14. Design curve for scatter

| # | Result | Verdict |
|---|---|---|
| S1 | 75S-T6 (9 tests, life divided by 21.75): 1 of 59 failed before the design life (1.7%), at 0.99 of it. 4130 (5 tests, divided by 25.3): 0 of 34. None infinite | Pass |
| S2 | 0 of 157 failed before the design life; the largest ratio is 0.24 | Pass |
| S3 | With the allowance 3 of 157 (1.9%), the worst 2.17 times | Pass |
| S4 | Factor 1.8752 against 1.8752 | Pass |

- **Give the number of tests.** Without it (two standard deviations only), 7 of 59 of the 75S-T6 specimens (11.9%) failed before the design life, the worst by 4.2 times.
- The factor uses the usual approximation (Natrella). An exact calculation shows a true confidence of 94.3% to 95.5% instead of 95% for 5 tests or more.
- It holds for the middle of the line. Far outside the tested stresses a line is less certain than the factor says.
- The scatter within one batch is not the scatter of production parts, whose surface, size and batch differ.

## 15. Behaviour on solved parts

| # | Result | Verdict |
|---|---|---|
| N5 | Box: no change. Round bar: 0.03% at most. (An hourglass with a 2 in. radius, a real if mild notch: 0.24%, formula 0.15%) | Pass |
| N6 | V of 30° and steps of 15, 20, 30, 45, 60 and 90°, 14 meshes each instead of 5: no allowance in any of 98. All 98 warn that the mesh is too coarse; 97 say why no allowance was made, and in the last none would apply | Pass (the first code failed: 19 of 98) |
| N7 | Spread 0.5% at K_t 2 and 2.2% at K_t 4 | Pass |
| N8 | The 1/8 in. round bar: about 2% low. Edge notches: 4.5% high (K_t 2), 6% to 9% high (K_t 4) | Pass |
| N9 | 35 cases: life, median life and design life within 0.008% on stress. Life with the allowance: 32 within 1%, the others 1.2%, 1.2% and 3.1% | **Miss** in 3 cases |
| F1 | 36 meshes: one peak was more than 10% off (K_t 5, 12 facets, +12.1%), and it warned | Pass |
| F2 | 0 of 34 good meshes got the corner warning | Pass |

- **N9.** The script applies one factor to the whole specimen. The worker applies the factor of each point, and with the allowance another point can become the worst. The three cases are 24S-T3 with the small radius and a mean stress of 20 ksi. The worker's life was the shorter one in the largest.
- **The unwarned mesh of round 1** (D2: hole with 4 facets, peak 10.8% too high) now warns: the mesh has an inside corner of 17°.
- **False alarms.** 11 of the 34 good meshes still get one of the older coarse-mesh warnings. That is a cost, not a danger.

## 16. Known limits after this round

- **Shallow corners below 9.7° still get part of the allowance.** A step of 7° got up to 5% off the stress in 13 of 14 meshes. All 14 had the coarse-mesh warning. A fine arc has the same shape as a chain of such corners, so the two cannot be told apart by angle alone.
- **A crack or a slit whose faces lie along a symmetry plane** is not seen as a corner. The steep stress there should still refuse the allowance, but this was not measured.
- **Not measured:** the allowance under twisting on a solved shaft (only on an assumed stress profile), beside contacts and joints, and with heat.
- **Aluminium.** The length √ρ′ may have been fitted to some of these same tests, so the true error on other aluminium can be larger.
- **Steel.** The only blind steel is 4130 sheet, where many peaks lie above the measured curve, so the life drops to one cycle. The allowance could not be judged at long lives there.
- **Not covered at all:** loads that change size during use, several loads out of step, surface finish, part size, welds, corrosion and residual stress.
- All specimens were simple coupons of three alloys tested in the 1950s. No machined production part and no second batch of a material was compared.

# Third round: corrections to the design curve after an independent review

Section 17 was written before the code was changed and before S1 to S4 were run again. The review found that the design curve of section 14 was not safe near a flat end of the curve, claimed too much at the ends of the tested stresses, and dropped lives to one cycle too early.

## 17. The corrected design curve: rule and limits

**Source read.** S. H. Loewenthal, *Design of Power-Transmitting Shafts*, NASA RP-1123 (1984), NTRS 19840018973, p. 11 and Table III. Rotating-bending tests of SAE 4340 and 4350 steel gave a nearly normal fatigue limit with a standard deviation of 5% to 8% of the mean. It recommends the 8% values where no test data exist: 0.897 at 90%, 0.868 at 95%, 0.814 at 99%, 0.753 at 99.9%, 0.702 at 99.99%. These are 1 − 0.08 z.

**Rule.** Let q be the factor on life and b the slope from the first to the last point of the curve (log stress over log life; the assumed line has one slope).

1. *Life.* No design life is above the median life divided by q.
2. *Strength.* No design strength is above r = q^b times the median strength at the same life. On a straight line this says the same as 1. On a curve that flattens out it is the stricter one there: a scatter in life means little where a small change of stress changes the life a hundredfold.
3. *Endurance limit.* It becomes the smaller of r S_e and (1 − 0.08 z) S_e, with z the normal quantile of the survival share.
4. *Number of tests.* The factor q covers the mean of the line at the ends of the tested stresses, not at its middle. For n tests at evenly spaced stresses the mean is as uncertain there as that of n(n + 1)/(4n − 2) tests. This number replaces n in the tolerance formula. The standard deviation keeps n − 2 degrees of freedom.
5. *Low-cycle end.* The stress at which life drops to one cycle stays that of the median curve. Below it a design life is the median life over q, at least one cycle.

Rules 2 and 3 go further than lowering the endurance limit alone. With only the limit lowered, the reviewer's example at 201 MPa would get a finite life of some 10⁸ cycles, which passes any usual design life at 98% of the median strength.

**Not covered by the rule.** The 8% comes from steels; for aluminium it is an assumption. The scatter of the limit carries no 95% confidence. Beyond the tested stresses, and for tests bunched at one end, the confidence is lower. On an assumed curve no share and no confidence holds.

| # | Quantity | Limit |
|---|---|---|
| T1 | Reviewer's curve (10⁴, 300), (10⁶, 210), (10⁸, 205 MPa), limit 205 MPa, standard deviation 0.359, 97.7%, 9 tests: endurance limit | at most 0.84 × 205 = 172 MPa |
| T2 | Same curve: allowed stress at 10⁶, 10⁷ and 10⁸ cycles over the median one | at most q^b at each |
| T3 | Straight lines: design life against median life over q | within 10⁻⁹ |
| T4 | Exact confidence at the ends for 5 to 200 evenly spaced tests, 50% to 99.99% survival | at least 94% (seen while choosing the rule: lowest 94.3%) |
| S1–S4 | As in section 12, with the new curve | the same limits, unchanged |

## 18. Results of the third round

All 157 notched and 93 smooth lives were computed again with the changed worker. The measured lives had been seen, so none of this is blind.

| # | Result | Verdict |
|---|---|---|
| T1 | Endurance limit 172.3 MPa (was 201.7) | **Miss** by 0.04%: 97.7% survival is z = 1.995, and the limit was written with z = 2 |
| T2 | 0.871 of the median strength at 10⁶, 10⁷ and 10⁸ cycles, equal to q^b | Pass |
| T3 | Within 10⁻⁹ (unit test) | Pass |
| T4 | 94.3% to 95.5% for 5 to 200 tests | Pass |
| S1 | 75S-T6 (life divided by 28.3): 0 of 59 failed before the design life, the nearest at 0.78 of it. 4130 (divided by 30.3): 0 of 34, the nearest at 0.11. None infinite | Pass |
| S2 | 0 of 157; the largest ratio is 0.21 | Pass |
| S3 | With the allowance 2 of 157 (1.3%), the worst 1.90 times | Pass |
| S4 | The formula itself is unchanged: 1.8752 against 1.8752 | Pass |

- **The reviewer's example.** 201 MPa was infinite. It now gets 296,000 cycles, 190 MPa gets 613,000 and 180 MPa 22 million.
- **Without a number of tests** the result is as before: 7 of 59 of the 75S-T6 specimens (11.9%) failed early, the worst by 4.2 times. The worker now warns.
- **Early one-cycle lives.** Between 47.6 ksi and the end of the median curve near 63 ksi, a design life is now the median life over q. No reason of safety was found for the old drop to one cycle.
- **Steepest line.** A node whose steepest line is not resolved by the mesh now gets no allowance, even when a gentler line is resolved. On the solved parts (N2 to N8: all blind groups, 98 meshes of sharp corners, 16 of notches, 15 of smooth parts) no verdict changed and no stress factor moved by more than 0.0001. The fault showed only on a made-up stress field.
- **Worker against script.** 36 load cases, 150 comparisons. As in N9, only the 24S-T3 cases with the small radius, a mean stress and the allowance differ by more than 1% on stress, by 3.1% at most. No life was finite in one and infinite in the other.

### Known limits of the design curve

- **Uneven tests.** The confidence at the ends assumes evenly spaced tests. The real sets are close: at their less certain end the line of 75S-T6 is as uncertain as the mean of 1.9 tests (the rule takes 2.6), that of 4130 as 1.5 (the rule 1.7). There the confidence is somewhat below 95%.
- **The 8% scatter of the endurance limit** comes from tests of two steels. For aluminium, which often has no limit at all, it is an assumption. It carries no confidence level.
- **A bent curve.** The rule on strength uses the slope from the first to the last point. It is a choice on the safe side, not a statistical result.

## 19. Curves that are flat throughout (added after the second review, written before the change was run)

The rule of section 17 took the strength reduction from the slope of the whole curve, so a curve that is flat
throughout escaped it: (10⁶, 210 MPa), (10⁸, 205 MPa) with the scatter of section 17 gave a finite design life of
1.5 × 10⁸ cycles at 201 MPa. New rule: the reduction 1 − 0.08 z also counts at every life, not only at the endurance limit.

| # | Case | Limit |
|---|---|---|
| T5 | (10⁶, 210), (10⁸, 205) and (10⁵, 215), (10⁶, 210), (10⁸, 205); 97.725%, sd 0.359, 9 tests | allowed stress at every life at most 0.8401 of the median one; 201 MPa below 10⁶ cycles |
| T6 | S1 to S3 | no worse than in section 18 (their curves are steeper than the new rule, so nothing should change) |

**Results.** T5 passes (unit test `a_design_curve_on_flat_points_loses_strength_at_every_life`). T6: the strength factors along the
three alloys' own lines are about 0.60 (24S-T3), 0.69 (75S-T6) and 0.76 (4130), all below 0.84, so the new rule changes none of the
specimens' design lives and S1 to S3 stand as in section 18. The specimens were not scored again.

# Fourth round: where the strengths come from

Written on 26 December 2026, before the changed program was run.

## 20. The guess, and what replaces it

Until this round, switching fatigue on filled in S_ut = 1.4 × yield and S_e = half of that, for every material and without a word. For
6061-T6 that is 386 and 193 MPa at 10⁶ cycles. Against the line of MIL-HDBK-5J below, such a study gave lives 12 to 26 times too long
from 195 to 300 MPa, and an infinite life under 193 MPa, where real specimens fail after 40,000 cycles.

The program now carries strengths for three materials only. Anything else has to be typed.

| Material (preset, library) | S_ut | S_e | Source |
|---|---|---|---|
| Structural Steel, Steel (A36) | 400 MPa | 170 MPa at 10⁶ | ASTM A36, lowest tensile strength 400 MPa. S_e is a rule and not a test: half of S_ut, times 0.85 for axial load (Shigley, *Mechanical Engineering Design*, §6–7 and §6–9) |
| Aluminum 6061-T6, Aluminum | 310 MPa | 82 MPa at 5 × 10⁸ | S_ut from MIL-HDBK-5J, Fig. 3.6.2.2.8 (45 ksi). ASM Metals Handbook, vol. 2: 97 MPa at 5 × 10⁸ cycles in rotating bending, times 0.85 for axial load |
| Titanium Ti-6Al-4V, Titanium | 945 MPa | 283 MPa at 10⁷ | MIL-HDBK-5J, Fig. 5.4.1.1.8(a), annealed bar: 137 ksi, and its line for zero mean stress read at 10⁷ cycles |

**Seen while choosing.** This is not a blind check. The 97 MPa of the handbook was tried first, and with it the assumed line gave lives up to
14 times those of MIL-HDBK-5J. The figure shows why: axial specimens failed at 88 MPa (12.8 ksi) after 5 to 6 × 10⁷ cycles, and at 83 MPa (12 ksi)
one ran to 10⁸ unbroken. So the 0.85 is needed here. The limits below were written knowing the hand calculation of the first three rows.

**Left without strengths**, because no value could be tied to a source and an alloy that I could check: stainless steel, brass, copper, cast
iron, glass and every plastic. For stainless steel 304 a figure of 35 ksi is often quoted, but its handbook could not be opened.

**No endurance limit.** Only steels are shown to have one. A body whose Young's modulus is not between 180 and 220 GPa is therefore never
given an infinite life: below S_e its life is "longer than" the cycles S_e is known at. Those are the cycles entered with S_e. For a measured
curve they are the cycles at which the curve, continued past its last point, comes down to S_e, up to 10⁹: lives just above S_e are read from
the same continued curve, and less stress must not give a shorter life. (The first version took the last point itself, and the life fell from
5 × 10⁷ to 10⁷ cycles when the stress did. A review found it.) Nickel and cobalt alloys have a steel's modulus and are not caught. Cast iron
(110 GPa) and a steel entered outside the range lose their infinite life. That errs on the safe side, and the result names the test that was used.

| # | Quantity | Limit |
|---|---|---|
| P1 | 6061-T6 over MIL-HDBK-5J (log N = 20.68 − 9.84 log(S_max (1 − R)^0.63), ksi), R = −1, handbook lives of 10⁴ to 10⁸ | life ratio at most 3; at least 1/3 |
| P2 | Ti-6Al-4V over MIL-HDBK-5J (log N = 19.18 − 7.55 log S_max), lives of 10⁴ to 4 × 10⁶, where the figure's line ends | at most 3; at least 1/3 |
| P3 | A36 over SAE 1015 normalised, S_ut 414 MPa (Shigley, Table A–23: σ_f′ = 827 MPa, b = −0.11), lives of 10⁴ to 10⁶ | at most 3; at least 1/3 |
| P4 | Solved bar of each preset at 170 MPa (aluminium), 450 MPa (titanium) and 250 MPa (steel), fully reversed, against the same lines | at most 3; at least 1/3 |
| P5 | The three presets just under S_e: words of the panel, the report and the command result | "infinite" for steel only |
| P6 | Smooth 75S-T6 sheet with a tensile mean stress (NACA TN 2324, Table 3, 59 failures at R above −1), Smith–Watson–Topper, as a test in the worker | median ratio 1/3 to 3, as C1; the "typical, not safe" warning on solved cases |

## 21. Results of the fourth round

No limit was changed. Ratios are the program's life over the published line's.

| # | Result | Verdict |
|---|---|---|
| P1 | 1.18 at 10⁴ cycles, rising to 2.79 at 10⁸ | Met |
| P2 | 0.47 to 0.95 | Met |
| P3 | 1.06 to 1.13 | Met |
| P4 | Solved bars: aluminium at 170 MPa 2.02 × 10⁵ against 1.31 × 10⁵ cycles (1.54); titanium at 450 MPa 2.06 × 10⁵ against 3.01 × 10⁵ (0.68); steel at 250 MPa 2.87 × 10⁴ against 2.64 × 10⁴ (1.09) | Met |
| P5 | At 0.97 S_e steel gets an infinite life. Aluminium gets 5 × 10⁸ and titanium 10⁷ cycles, each marked as "longer than" in the panel, the report and `life_beyond_cycles`. No text calls them infinite | Met |
| P6 | Median ratio 1.24. 8 of 59 lives were more than 5 times too long, as in section 6. Two cycles solved on a bar (R = 0.4 at 50 ksi, R = 0.02 at 45 ksi) agree with the script within 1% and carry the warning "typical, not safe" | Met |

**Limits of what this shows.**

- P1 to P5 compare one line with another: the assumed straight line with the handbook's fit. The scatter of real tests about those fits is not in them. Half of all parts fail before a median life.
- S_e of steel is a rule, not a test, and the comparison is with a similar steel, not with A36.
- Everything is for smooth, polished, axially loaded specimens. The results say so, with the usual size of the reduction for other surfaces (Shigley, Table 6–2). Since section 23 the program applies it.
- Above zero mean stress the strengths on record were not compared with anything in this round. P6 covers another alloy. Section 22 adds 6061-T6.

## 22. Fifth round: loads that stay, tests for the quoted lives, surfaces and shells

The published lives of sections 6 and 13 had been read before, so nothing here is blind. The limits F1 and F3 to F5 are the usual factor of 3
on the unsafe side. No earlier limit was changed.

**Loads that stay constant.** The program cycled every load of a study together (until section 23). The new warning names what is cycled together when a result
has more than one source of stress: loads, a thermal stress, moved supports. The advice (solve both ends, run fatigue at the larger one with
R from the two) is exact when the stress at the critical spot keeps its direction, because the cycle there is then the same one. Where the
direction turns, one R cannot describe the cycle.

**Lives in a test.** The lives of TN 2324, 2389 (Tables 4 to 7, 75S-T6 and 4130), 2390, 2639, 3291 and TN D-111 were put in a data file of
the worker, with the solved stress factors as fixed numbers. A script had compared them until now, and it was in no repository. Each row was
compared with the text layer of the scanned reports, and two tables with the page images by eye.

**The allowance for small notches, again.** The table of section 13 came from an earlier build of the program. All eleven specimens were
solved again. The stress factors and the allowance at the root of the notch are the same. But the present program also counts the points on
a symmetry cut just behind the notch. A cut carries stress, which the program takes for a load on the surface, so they get no allowance and
can set the life: the stress with the allowance is then 0.84 to 0.91 of the peak in place of 0.54 to 0.91. That is on the safe side. The
test uses the allowance at the root, which is the most it takes off.

**Surfaces.** Marin's factors for steel (Shigley, Table 6–2; S_ut in MPa): machined 4.51 S_ut^−0.265, hot-rolled 57.7 S_ut^−0.718, as-forged
272 S_ut^−0.995. The result warns unless the part would last with a forged surface (or one that keeps 70%, if that is less). It takes S_e as
lowered already when it is no higher than the machined value: of the strengths on record, or of 0.5 S_ut and at most 700 MPa for another
steel (Shigley, Eq. 6–8). The value it asks for is the machined or rolled share of that strength, or of S_e if S_e is less, so that value
always ends the warning. A typed S_e of another metal has nothing to be compared with. The warning then says that the program cannot tell.

**Shells.** The fatigue warning about a doubtful peak stress takes its size from the shell study. For an inside radius below a quarter of the
thickness it works the missing stress out from curved-bar theory, down to a radius of 0.01 thickness.

| # | Quantity | Limit | Result | Verdict |
|---|---|---|---|---|
| F1 | 495 notched sheets, life over measured life | at most 3, none infinite | Goodman at most 1.15, Smith–Watson–Topper at most 2.21 | Met |
| F2 | 157 small notches | the numbers of section 13 | Plain: the same. With the allowance 66 within 3 times and 112 within 10 (were 61 and 106), 23 more than 3 times too long (were 22), 1 infinite | Changed, see above |
| F3 | 6061-T6 on record against MIL-HDBK-5J at R = 0, handbook lives of 10⁵ to 10⁸, Goodman | at most 3 | 0.05 to 2.61 up to 6 × 10⁷, 3.20 at 10⁸ | **Miss at 10⁸**, the result warns |
| F4 | The same at R = 0, Smith–Watson–Topper | at most 3 | 0.57 to 1.06 | Met |
| F5 | The same at R = 0.5, 7 × 10⁶ to 10⁸ (below, the stress is above yield) | at most 3 | Goodman 0.01 to 0.39, Smith–Watson–Topper 0.32 to 0.40 | Met |
| F6 | One load at the end with the larger stress, R = smaller / larger, against the true cycle of a constant and a changing load | 0.2% | within 0.2% in four cases | Met |
| F7 | Shell with a small hole: life on the automatic mesh | factor 1.3 | 1.10 | Met |
| F8 | The same on at most 1,500 elements: stress 0.68 of Heywood's, life infinite | a warning with the direction and the life at the higher stress | given | Met |
| F9 | The same on at most 2,000 elements: the life at the stress that the warning names, over the hand value | factor 1.3 | 0.87 | Met |
| F10 | Inside radius 0.05 to 0.2 thickness: peak raised by the share in the warning, against curved-bar theory | 10% | 4 to 7% above | Met |

The known limits are at the end of section 23.

## 23. Sixth round: a surface setting and loads that stay constant

An independent grading found lives 3 to 8 times too long, or infinite, at default settings: a polished specimen's S_e for a rolled or machined part, a
constant load cycled with the others, and Goodman with 6061-T6 at a mean stress. G1 to G3 were limits before the lives of the plates were read. G11 and
G12 were added after the review of this round, with its cases in view.

**Surface.** The study stores the surface, and the application sends the lowered S_e. The solver knows nothing of it. Decisions:

- *Once.* The study keeps S_e as entered, so storing it again lowers nothing. Where S_e was typed, and it could allow for the surface already, a note says that it would be lowered twice.
- *Curves are not lowered.* A measured curve belongs to the surface of its specimens, and the program does not know which that was. It says so, as a warning where the surface would take 10% or more.
- *Start values.* A36 as hot-rolled, its usual form. Everything else, typed strengths included, as machined. A stored study without the setting solves as before and warns.
- *Other metals.* The factors are for steel. For 6061-T6 a machined surface takes 1.4% off, and a rolled one 6%. Where they take nothing off a rough surface, the result warns.
- *End of the curve (after the review).* A polished steel's curve ends at 10⁶ cycles, and life below it is infinite. For a hot-rolled or forged steel the same line now goes on to 3 × 10⁶, which is 113.4 MPa for A36 in place of 132.8. Bulletin 327 found that plates which bore 2 to 3 million cycles were not likely to fail, and one broke after 1.7 million. No finite life changes, and neither does a curve that was entered to end later.
- *Commands (after the review).* A study made over MCP without a surface gets the start value, as in the panel, and the reply says so. Before, only a warning told of the polished strength.
- *Cycles of S_e.* The share is taken off S_e at whatever cycles it was entered for. Shigley takes it at 10⁶ and less below, so an S_e at fewer cycles is lowered too much. That is safe.

**Rolled plates.** Bulletin 327 of the University of Illinois Engineering Experiment Station (Wilson, Bruckner, Coombe and Wilde, 1941) was read
from the copy in the Internet Archive, because the university's own site did not let the reader in. Tables 11, 16 (no eccentricity) and 31 (type I)
were used: unwelded plates with their rolling skin, tested along their length. Rows of welded plates were not.

**Constant loads.** With T the stress of all loads and V that of the changing ones, from a second solve, the amplitude is (1 − R)/2 × V and the mean T
less that. T is what the study shows anyway. Everything after this step uses the one cycle.

| # | Quantity | Limit | Result | Verdict |
|---|---|---|---|---|
| G1 | A36, hot-rolled, 17 rolled plates broken at R = −1, life over measured life | at most 3 | 0.41 to 2.32, median 0.99 | Met |
| G2 | The same, 5 plates at R = 0 | at most 3 | 0.05 to 0.43: 2 to 20 times too short | Met |
| G3 | Infinite life for a plate that broke | none | none. As polished 11 of 17, as machined 5 | Met |
| G4 | 6061-T6 at 10⁸ handbook cycles, R = −1, −0.5, −0.2, 0, 0.5: polished, Goodman (before) | at most 3 | 2.79, 3.42, 3.51, 3.20, 0.39 | **Missed** |
| G5 | The same, machined, Goodman | at most 3 | 3.04 at R = −0.2 | **Missed** |
| G6 | The same, machined, Smith–Watson–Topper (new studies) | at most 3 | 2.42, 1.63, 1.20, 0.93, 0.36 | Met |
| G7 | Four bars with a constant and a changing load, life against the hand value | 1% | equal to 4 digits | Met |
| G8 | Steady torque with reversed bending, safety factor against the closed form | 2% | 0.998 | Met |
| G9 | Constant heat and a changing wall, and the other way round: amplitude and mean | 0.1% | within | Met |
| G10 | A constant and a changing load against one load with the same cycle: notch with allowance, tied blocks, shell | 10⁻⁵ | within | Met |
| G11 | A36, hot-rolled, at the 116 MPa that eight sets of rolled plates bore for 2 × 10⁶ cycles on average | at most 3 | 1.27. Infinite before the curve went on to 3 × 10⁶ | Met |
| G12 | Bending allowed for ever beside a steady torque, A36 polished, over that of shaft tests (NASA RP-1123, Eq. 16) | at most 1 | at most 1 up to a steady shear of 0.63 of its yield; 1.44 at 0.88 | **Missed near yield**, the result warns |

**Known limits after this round.**

- Life of rolled A36 is infinite below 113 MPa reversed. The bulletin's strengths at 2 × 10⁶ cycles were 101 to 134 MPa: three of the eight sets are below 113, two of them by less than 2 MPa. No plate was tested below 138.
- A steady torque counts by its principal tension. That is safe for smooth shafts (G12), but not proven with a shoulder or a keyway. Shigley's DE-Goodman formula counts √3 times as much. A 20 mm shaft of polished A36 under a steady 200 N·m and a reversed 100 N·m has 127.3 MPa of each: 4.2 × 10⁵ cycles here and 8.9 × 10³ by Shigley, 47 times less. Where that formula would at least halve the life, the result warns and gives its life. The rule itself was kept, because it gives the same cycle the same life whether one load or two make it (G10).
- No lives of ground, machined or forged specimens were compared, and rolled ones of one steel only.
- A36 with a mean stress comes out 2 to 20 times too short. Ti-6Al-4V was compared at R = −1 only.
- One surface serves every body of the study.
- In a nonlinear study a constant load cannot be named. Where thin walls bend far, the result only says that the stresses do not add up.
- For a steel with S_ut below about 540 MPa and no surface chosen, a typed polished S_e at the axial share of 0.425 S_ut gets only the note that S_e is taken to allow for the surface.
- Welds and the size of the part are named in a note, not calculated.
- A shell has no check of the notch radius of its own. It relies on the checks of the shell study.
