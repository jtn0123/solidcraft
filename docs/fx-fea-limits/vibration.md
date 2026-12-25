# Harmonic response and random vibration: checks and pass limits

Written on 2026-12-24, before any run of the changed solver. A limit here does not change after a miss; the miss is reported.

All cases go through the product path (`harmonic` or `random_vibration` studies of quadratic elements) with the automatic mesh and the default settings: 25 sweep points, 15 modes, damping ratio 0.02. Steel has E 200 GPa, density 7850 kg/m³ and Poisson's ratio 0.3 unless stated; aluminium 70 GPa, 2700 kg/m³ and 0.3.

"Known" means a run of the earlier solver, or of a similar case, had shown about where the result lies. "Blind" means never run.

## References

- **Beams**: Euler and Bernoulli's beam, all modes from the exact shapes (Chopra, *Dynamics of Structures*, section 16.3; Rao, *Vibration of Continuous Systems*, section 11.5). Root stress is E (h/2) times the curvature at the clamp.
- **Rods**: the wave equation, cos(kL) = 0 (Graff, *Wave Motion in Elastic Solids*, chapter 2). A harmonic end force gives u(L) = F tan(kL) / (E A k) with E (1 + 2iζ) for E.
- **Clamped square plate**: my own Ritz solution of Kirchhoff's plate with 25 products of clamped-beam shapes. It gives the published first frequency parameter 35.99 (Leissa 1973: 35.99) and static centre deflection 0.001266 q a⁴/D (Timoshenko: 0.00126), and an edge moment of 0.0501 q a² (Timoshenko: 0.0513).
- **Damping**: the harmonic solver uses the loss factor 2ζ, so a single mode peaks at 1/(2ζ) times its static deflection (Craig and Kurdila, *Fundamentals of Structural Dynamics*, section 3.4).
- **Random response**: the modal sum with every cross term, integrated numerically over the table (own script, 40,000 steps); for one mode in white noise it is Miles' equation.

## Harmonic: largest amplitude and its frequency

The frequency must be within 3 % of the reference in every case.

| # | Case | Reference | Limit | Status when written |
|---|---|---|---|---|
| H1 | steel 200 × 10 × 10 mm cantilever, 1 N across the tip, 10 to 500 Hz | 0.3883 mm at 203.8 Hz | 5 % | known (62 % low before the change) |
| H2 | aluminium 240 × 20 × 8 mm cantilever, shaken at 1 g through a gravity load, 10 to 1000 Hz | 0.7454 mm at 114.2 Hz | 5 % | not run before; a similar bar was |
| H3 | steel 100 × 10 × 10 mm rod held at one end, 1000 N along it at the other, 5 to 20 kHz | 0.1014 mm at 12,619 Hz | 5 % | not run before |
| H4 | steel 250 × 12 × 12 mm bar with no support, 1 N across one end, 500 to 2000 Hz, log spacing | 9.040 µm at 996.2 Hz | 5 % | **blind** |
| H5 | aluminium 300 × 20 × 6 mm beam held at both ends, 1 kPa on its top, 10 to 1000 Hz | 0.4236 mm at 348.9 Hz | 5 % | **blind** |
| H6 | steel 120 × 120 × 3 mm plate held on all four edges, 100 Pa, 10 to 3000 Hz | 1.393 µm at 1822.6 Hz | 10 % | **blind** |
| H7 | H1 at damping 0.05, 100 to 328 Hz, 13 points (read 26 % low without a warning before) | 0.1553 mm at 203.8 Hz | 5 % | known |

## Random vibration: largest 1σ displacement and von Mises stress

The largest stress is at a clamped face, whose edge is a sharp corner in theory. The reference is the stress of beam, rod or plate theory there.

| # | Case | Reference displacement | Reference stress | Limits | Status when written |
|---|---|---|---|---|---|
| R1 | H1's bar shaken across, 0.01 g²/Hz, 20 to 1000 Hz, 10 modes, 4 mm mesh (the existing test, stress now at the root) | 83.65 µm | 7.364 MPa | 2 %, 10 % | known |
| R2 | H1's bar shaken across, 0.01 rising to 0.04 g²/Hz, 20 to 2000 Hz (two modes in the band) | 118.5 µm | 10.82 MPa | 5 %, 10 % | known |
| R3 | H1's bar shaken along its axis, 0.04 g²/Hz, 20 to 2000 Hz (the first mode is at 6309 Hz), Poisson's ratio 0 so that the corner adds nothing | 0.07108 µm | 141.1 kPa | 5 %, 5 % | known (18 % low before the change) |
| R4 | H5's beam shaken across, 0.01 g²/Hz, 20 to 2000 Hz | 31.51 µm | 2.104 MPa | 5 %, 10 % | **blind** |
| R5 | H6's plate shaken across, 0.01 g²/Hz, 20 to 3000 Hz | 3.435 µm | 2.299 MPa (2.586 MPa across the edge, times 0.889 for the restrained strain along it) | 5 %, 10 % | **blind** |
| R6 | steel 200 × 20 × 10 mm cantilever shaken along (1, 1, 1), 0.01 g²/Hz, 20 to 2000 Hz: two bending directions and the axis at once | 51.26 µm | 5.288 MPa | 5 %, 10 % | **blind** |

## Honesty

| # | Check | Limit |
|---|---|---|
| W1 | a sweep whose resonances could not all be found (forced) and whose steps can hide more than 10 % of a peak | warned, with the size |
| W2 | H1 to H7 and R1 to R6 | no warning |
| W3 | shaking that goes on above the highest mode | warned, with the share of the mass and a rough size |
| W4 | supports that leave the part free to slide along the shaking | refused, with what to do |
| W5 | supports that leave it free to swing | warned |
| W6 | a sweep that ends on the flank of a resonance outside it | said in a note, with the frequency |
| W7 | a harmonic study with no damping | warned that the peak means nothing |
| C1 | 160 × 100 × 1.6 mm board (22 GPa, 1900 kg/m³) held along both short edges, 0.01 g²/Hz, 20 to 2000 Hz: 15 modes against 60 | displacement and stress within 10 %, or a warning |

## Results

R1 to R3, H1 to H3, H7 and the honesty checks were run while the work was done. The code was then frozen, and H4 to H6 and R4 to R6 were run once. No limit was changed.

| # | Result | Reference | Difference | Limit | |
|---|---|---|---:|---:|---|
| H1 | 0.3864 mm at 204.4 Hz | 0.3883 mm at 203.8 Hz | −0.5 %, +0.3 % | 5 %, 3 % | pass |
| H2 | 0.7376 mm at 114.8 Hz | 0.7454 mm at 114.2 Hz | −1.0 %, +0.6 % | 5 %, 3 % | pass |
| H3 | 0.1011 mm at 12,664 Hz | 0.1014 mm at 12,619 Hz | −0.3 %, +0.4 % | 5 %, 3 % | pass |
| H4 | 9.127 µm at 989.5 Hz | 9.040 µm at 996.2 Hz | +1.0 %, −0.7 % | 5 %, 3 % | pass, blind; but see W2 |
| H5 | 0.4155 mm at 352.7 Hz | 0.4236 mm at 348.9 Hz | −1.9 %, +1.1 % | 5 %, 3 % | pass, blind |
| H6 | 1.376 µm at 1833.1 Hz | 1.393 µm at 1822.6 Hz | −1.2 %, +0.6 % | 10 %, 3 % | pass, blind |
| H7 | 0.1546 mm at 204.4 Hz | 0.1553 mm at 203.8 Hz | −0.4 %, +0.3 % | 5 %, 3 % | pass |
| R1 | 83.48 µm; 7.397 MPa | 83.65 µm; 7.364 MPa | −0.2 %; +0.4 % | 2 %; 10 % | pass |
| R2 | 118.0 µm; 10.76 MPa | 118.5 µm; 10.82 MPa | −0.5 %; −0.5 % | 5 %; 10 % | pass |
| R3 | 0.07109 µm; 141.2 kPa | 0.07108 µm; 141.1 kPa | 0.0 %; 0.0 % | 5 %; 5 % | pass |
| R4 | 31.07 µm; 2.032 MPa | 31.51 µm; 2.104 MPa | −1.4 %; −3.4 % | 5 %; 10 % | pass, blind |
| R5 | 3.403 µm; 2.103 MPa | 3.435 µm; 2.299 MPa | −1.0 %; −8.5 % | 5 %; 10 % | pass, blind |
| R6 | 50.96 µm; 5.304 MPa | 51.26 µm; 5.288 MPa | −0.6 %; +0.3 % | 5 %; 10 % | pass, blind |

| # | Result | |
|---|---|---|
| W1 | tested on the response of one mode, not on a whole study: with steps of 12, 15 and 100 Hz the true peak is 16 %, 25 % and 4.9 times, and the warning says "up to 17% higher", "26% higher" and "5.1 times as high" | pass |
| W2 | no warning in 12 of 13 cases. H4 carried "no boundary condition is active, so the model is free to move as a rigid body" | **miss** |
| W3 | 2 modes to 204 Hz under shaking to 1000 Hz: "39% of its mass", "up to roughly 32%" | pass |
| W4 | refused, with the advice to hold the mounting faces along the shaking | pass |
| W5 | tested with a part free to slide, not to swing, with half as much shaking that way: "20% of its mass takes part in that motion" | pass |
| W6 | noted at both ends of a sweep, with 204.3 Hz and how much larger the amplitude would be there | pass |
| W7 | warned | pass |
| C1 | 15 and 60 modes agree to every digit kept: 64.67 µm, 1.144 MPa | pass |

After the miss in W2 that warning became a plain note, since inertia holds a free part and its results were right. H4 to H6 were run again and gave the same numbers, H4 without a warning. That run was not blind.

The plate's stress is the furthest off, 8.5 % low. The mesh is the cause: a run afterwards with 3 mm elements gave 2.303 MPa (+0.2 %) and one with 2 mm elements 2.296 MPa (−0.1 %).

The two sizes in W3 and C1's few-mode runs are upper estimates. With 2 modes the cantilever's displacement and stress were within 0.1 % of those with 30. The board with 5 modes, warned of as up to 31 % low, was within 2 %.

## Small peaks, many modes and next to no damping

Limits written on 2026-12-25, before any run of the changed solver. All but the fourth compare the solver with itself. The board is 160 × 100 × 1.6 mm (22 GPa, Poisson's ratio 0.15, 1900 kg/m³), held on one short edge.

| # | Check | Limit | Result | |
|---|---|---|---|---|
| N1 | board, 100 Pa, 10 to 2000 Hz in 25 points: its small peaks near 603 and 1218 Hz against a narrow sweep of each | 3 % | 0.0 %, −0.3 % | pass, blind |
| N2 | the same to 12 kHz, which is more than 60 natural frequencies | no warning, a note, the largest amplitude within 0.1 % of N1's | as asked | pass, blind |
| N3 | board shaken with 0.01 g²/Hz, 20 to 2000 Hz: the default 15 modes against 60 | 0.1 %, no warning | 0.0002 %, none | pass, seen |
| N4 | quarter of a ring, 10 to 30 mm radius, free to turn about its axis: share of its mass that swings | 38.1 % (its centre of mass and moment of inertia) | "38% of its mass" | pass |
| N5 | cantilever asked for 1, 2 and 4 modes, shaken to 2000, 1000 and 3000 Hz, against 40 modes | 1 %, no warning | below 0.01 % | pass, blind |
| N6 | board with only its first 1, 4 and 8 modes: the size in the warning against what is missing | never less | "42%" for 0.0 %; no warning for 0.0 % twice | pass, blind |
| N7 | damping ratio of 1e-9 | one warning, no points added | as asked | pass |
| N8 | one mode, two sweep points at 600 positions around it: the size of the resonance named in the warning | 25 % | 26 % off at the first position beyond the limit; after a fix 4 % at worst | **miss**, then pass |

N8's formula took the response for a straight flank on both sides, which it is not in very wide steps. It now uses the mode that passes through both points. The limit stayed.

In W3 the study was asked for 2 modes and warned of up to 32 % on values that were right to 0.1 %. Such a study now adds the modes that the shaking reaches, up to 60, and carries a note instead. The test that asked for the warning became N5, which asks for the right values and no warning. The warning remains for shaking above the 60th mode, and N6 tests it there on the check itself.

N1's second narrow sweep was first run from 1120 to 1220 Hz in 21 points, which gave −1.0 %, and is now from 1180 to 1240 Hz in 9 points, with the peak at 1218 Hz inside.
