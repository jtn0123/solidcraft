# Heat stress and time steps: cases, references and limits

Tests of the worker (`solid_cases.rs`), at the solver's own mesh. Written before the first run of the heat stress cases, which was blind.

## Heat stress

| Case | Reference | Limit |
|---|---|---|
| Steel strip 100 × 10 × 5 mm, 80 K through the thickness, one end clamped | curvature αΔT/h, no stress | 2 %; stress 2 % of that of the held plate |
| Steel plate 40 × 40 × 5 mm, same heat, sides guided | ∓EαΔT/(2(1 − ν)) | 2 % |
| Steel and aluminium strip, 100 × 10 × 2 mm each, bonded, warmed by 100 K | Timoshenko 1925 | curvature 3 % |
| Steel pipe, 10 and 20 mm, bore 100 K hotter | Timoshenko and Goodier §151; conduction, logarithm of the radius | stress 5 %, temperature 1 % of 100 K, heat 1 % |

First run: the plate (0.00 %), the free stress (0.00 %), the pipe (+2.51 %, +2.98 %, 0.03 %, 0.00 %) and the bimetal strip (+2.02 %) met their limits.
**The curvature of the free strip missed, +3.69 % against 2 %.** The cause was the way of measuring: it took the deflection of nodes at different places across the width, and a heated strip
also bends across. The curvature now comes from the strain along the two faces. With that the strip is right within 0.01 % and the bimetal strip is 0.01 % low. The limits were not changed.

## Time steps too long for the part

Slab, Biot number 1, exact series. (An independent check at Biot number 2, a steel slab of 40 mm half thickness with 60 steps of 10 s, was 5.6 % of the change off after its first step without a warning. So the 5 % below is shown for Biot number 1 only.) Limits before the runs: a warning at 5 steps and none at 20 and 50 (θ = 1); without one at most 5 % of the first difference; with one, between half the size it gives and that size.

- The first version of the rule had an error in its formula and stayed silent at 5 steps, with 7.8 K. Corrected.
- With θ = 0.5 no warning had been expected at 5 or 20 steps. The error is 17.5 and 10.0 K, because the face temperature swings from step to step. A second rule for this was added.
- A slab that settles in 6 s, at the 10 s steps of a new study: 16.65 K, while the first text said 16. The size is now rounded up.
- By calculation with the series alone, for 2 to 50 steps, the size given is 1.0 times the error at a Biot number of 0.01, 0.9 to 2.3 times at 1, and 0.9 to 1.6 times for a face held at a temperature.
  For that last case the first step is off by about 12 % of the change at any step length. The warning leaves it out once a study takes more than 12 steps to settle.
