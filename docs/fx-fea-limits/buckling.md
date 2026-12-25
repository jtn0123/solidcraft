# Linear buckling: limits, set before the runs

Written 2026-12-24. All cases use the automatic mesh, two layers through the thickness and quadratic elements, on steel
with E = 200 GPa and ν = 0.3 unless said otherwise. Blind cases were run once, on code that did not change between
writing the limits and the run. No limit was changed after a run, and no case missed its limit.

The formulas are in S. P. Timoshenko and J. M. Gere, *Theory of Elastic Stability*, 2nd ed., 1961. A 10 % limit is what a
common setup should reach at default settings; columns are simpler, so they get 5 %.

Known before, from an earlier check of the previous version, which kept pressures in a fixed direction: fixed-pinned
column −2.1 % and plate −5.3 % on hand-chosen meshes, ring +30.5 %.

## A. First run

| # | Case | Reference | Limit | Result | Difference | |
|---|---|---|---|---|---|---|
| 1 | Clamped-free column 200 × 10 × 10 mm, 1000 N | π²EI/(4L²) = 10.281 | 5 % | 10.310 | +0.29 % | seen on another mesh |
| 2 | Fixed-pinned column 300 × 10 × 10 mm, 1000 N | 20.19 EI/L² = 37.390 | 5 % | 37.047 | −0.92 % | seen |
| 3 | Square plate 200 × 200 × 4 mm, simply supported, 1 MPa on two edges, quarter | k = 4: 289.22 | 10 % | 282.12 | −2.46 % | seen |
| 4 | Clamped strip 200 × 20 × 2 mm on edge, 1 N at its end | 4.013 √(E I C)/L² = 321.21 | 10 % | 341.93 | +6.45 % | blind |
| 5 | Ring, R = 50, t = 2, width 4 mm, 1 MPa outside, quarter | 3EI/R³ = 3.1373 on the outer face | 10 % | 3.1799 | +1.36 % | blind with following pressure |
| 6 | Long tube: the ring's section, 10 mm wide, ends held along the axis | case 5 over 1 − ν² = 3.4475 | 10 % | 3.5114 | +1.85 % | blind |
| 7 | Tube 100 mm long, ends held round, 1 MPa on its wall | von Mises, 4 waves: 31.285 | 10 % | 33.139 | +5.92 % | blind |
| 8 | Tube 100 mm long squeezed along its axis, ν = 0 | Et/(R√3) = 4618.8 MPa | 10 % | 4367.2 | −5.45 % | blind |
| 9 | Column 200 × 10 × 10 mm under its own weight | 7.837 EI/L² = 21,209 | 5 % | 21,286 | +0.37 % | blind |
| 10 | Column 1 with 10 MPa on its free end | fixed direction, lower: 10.281 | 5 % and a note | 10.310 | +0.29 %, note given | blind |

A pressure's direction counts as uncertain when the part of its load stiffness that is not symmetric could shift the
load factor by a tenth, and the note is given when the two directions then differ by more than 5 %. Both numbers were set before the run.

The first run warned, on good results (cases 3, 5 to 8), that only mirror images had been looked for. The loose motions
of the part without its mirror supports are now held, and the warning is gone. Cases 3, 5, 6, 7, 8 and 10 were run again
and gave the same values.

## B. Quarter models whose lowest shape is not a mirror image

| # | Case | Reference | Limit | Result | Difference | |
|---|---|---|---|---|---|---|
| 11 | Plate 400 × 200 × 4 mm as case 3 | k = 4, two half waves: 289.22 (mirror images only: 339) | 10 % | 283.93 | −1.83 % | blind |
| 12 | Tube as case 7, 300 mm long | von Mises, 3 waves: 10.617 (even waves only: 14.70) | 10 % | 10.885 | +2.52 % | blind |
| 13 | Bar 200 × 10 × 10 mm, clamped, 10 MPa on every other face | a fluid does not buckle a bar: no factor below ten times that of case 1 | 102.8 | 7231 | holds | blind |

## C. Yielding

Johnson's formula is σ = σy (1 − σy/(4σE)) for an elastic buckling stress σE above σy/2 (J. E. Shigley, *Mechanical
Engineering Design*). Columns of case 1 with 250 MPa yield strength.

| # | Length | Johnson | Limit | Result | |
|---|---|---|---|---|---|
| 14 | 120 mm | 19.529 | 5 % and a warning | 19.533, warning given | blind |
| 15 | 50 mm | 24.050 | 5 % and a warning | 24.027, warning given | seen |
| 16 | 200 mm (41 % of yield) | stays elastic | no warning but the standing caution | none | seen |

This shows that the estimate is Johnson's. It says nothing about how close Johnson's formula comes to a real part.

The stress compared with yield is the one that 95 % of the material driving the buckling lies below, weighted by its work in the
buckling shape. The estimate is also held to the load at which 1 % of the volume yields. In case 4 that second load is
194 N, where beam theory puts the first yield at the root at 177 N. So the check can miss a small spot at a clamp that yields up to a tenth earlier.

## D. Outside the limits, found while exploring

- Linear elements: +158 % for column 1 and +310 % for plate 3. The study now warns about them.
- Plates as case 3, thinner: 2 mm −1.2 %, 1 mm −0.6 %. With one layer through the 4 mm: −2.5 %.
- Blocks of 20 × 20 × 20 mm and 10 × 100 × 60 mm have load factors far beyond yield (24 and 46 GPa). The warning says that they yield first.

## E. Loads that stiffen the part, edges that cannot turn, and the steel tube

Limits written on 2026-12-25, before any run of the changed solver. No limit was changed after a run.

| # | Case | Reference | Limit | Result | Difference | |
|---|---|---|---|---|---|---|
| 17 | Tube of case 8 with ν = 0.3 | Et/(R√(3(1 − ν²))) = 4842 MPa | 10 % | 4457 | −7.95 % | seen |
| 18 | Ring of case 5 with 1 MPa inside instead | no factor; turned round 3EI/R³ on the inner face = −3.265 | none; 10 % | none; −3.218 | −1.46 % | seen |
| | the load at which it yields (250 MPa) | Lamé and von Mises, plane stress: 9.794 | 5 % | 9.83 | +0.36 % | not run before |
| 19 | Tube of case 6 with 1 MPa inside instead | no factor | none | none | | seen |
| | the load at which it yields | Lamé and von Mises, plane strain: 10.855 | 5 % | 10.9 | +0.42 % | blind |
| 20 | Plate of case 11, its loaded edges pushed and held by rollers on the whole edge faces | a warning; hinged edges: 289.22 | 10 % for the value it gives | 408 shown, 284 in the warning | −1.80 % | value blind |
| 21 | Plate of case 3, the same with frictionless supports | a warning; hinged edges: 289.22 | 10 % for the value it gives | 444 shown, 289 in the warning | −0.08 % | blind |

Cases 18 and 19 took 26.2 and 123.6 s before, most of it in a search for factors that do not exist, and take 1.7 and 17 s
now. The search ends where 1 % of the volume would carry a stress above a quarter of Young's modulus. No metal reaches
that, so a factor above it has no use.

The tube of case 17 is the common case furthest from theory. Its lowest shapes lie close together, and theory's formula
leaves out how the ends are held, which can lower or raise it by some percent. A finer mesh was not tried.

Cases 20 and 21 warn if an edge that can turn lowers the first factor by more than a tenth. Only flat edge faces along x,
y or z are looked at, thinner than a fifth of the part's length square to them.
