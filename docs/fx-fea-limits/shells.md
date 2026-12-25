# Acceptance limits: thin-shell studies

Written 2026-12-24, before the solver was changed. Two graders had run D1 and D2 on the old solver
(peak stress 12.9 % and 28 % low); D3 and D4 they had run for the deflection. None of the B cases had
been run by anybody. The B cases are run once, on frozen code.

All at the automatic mesh: no element size given. Steel, E = 200 GPa, ν = 0.3, unless noted.
f = √(1 − ν + ν²) = 0.8888 turns the bending stress across a clamped edge into von Mises stress (the
edge cannot curve along itself, so the stress along it is ν times the stress across it).
Curved walls are cut into flat facets the way the application does it: chord error 0.2 % of the
part's diagonal, two triangles a facet.

**Limits: peak von Mises stress 10 %, deflection 5 %.**

TWK is Timoshenko and Woinowsky-Krieger, *Theory of Plates and Shells*, 2nd ed., 1959.

| Case | Reference |
|---|---|
| D1 Square plate 100 × 100 × 1 mm, four sides clamped, 1 kPa | TWK Table 35: edge moment 0.0513 qa², peak 2.736 MPa; centre 0.00126 qa⁴/D = 6.880 µm |
| D2 Tube R 50, t 1, H 100 mm, one end clamped, 0.1 MPa inside | TWK §115: edge bending 1.816 pR/t, peak 8.068 MPa; mid-wall pR/t = 5.0 MPa, pR²/(Et) = 1.25 µm |
| D3 Square plate as D1, sides simply supported | TWK Table 8: centre 0.0479 qa² both ways, 2.874 MPa; 0.00406 qa⁴/D = 22.17 µm |
| D4 Cantilever 100 × 20 × 1 mm, 1 N at the tip, ν = 0 | 6FL/(bt²) = 30 MPa; FL³/(3EI) = 1 mm |
| D5 Plate 200 × 100 × 1 mm with a hole of 20 mm, pulled with 1 kN (added while the code was written, before its first run) | Heywood's fit to Howland's solution: 2.512 times the mean stress beside the hole, 31.4 MPa |
| B1 Round plate R 50, t 1 mm, rim clamped, 1 kPa | TWK §17: 0.75 qR²/t² radial, peak 1.6665 MPa; qR⁴/(64D) = 5.332 µm |
| B2 Long panel 400 × 40 × 1 mm, four sides clamped, 1 kPa | built-in strip, qb²/12: peak 0.7111 MPa; qb⁴/(384D) = 0.3640 µm |
| B3 Plate 200 × 100 × 1 mm, sides simply supported, 1 kPa | TWK Table 8: centre 0.1017 and 0.0464 qa², von Mises 5.291 MPa; 0.01013 qa⁴/D = 55.31 µm |
| B4 Can R 50, t 2, H 100 mm: flat lid on a wall, foot fixed, 0.1 MPa inside | wall and lid matched in slope, moment, radial displacement and pull at the joint (TWK §16 and §115): peak 40.03 MPa, at the joint, in the lid |
| B5 Scordelis-Lo roof (R 25, L 50, t 0.25, 80°, E 4.32e8, ν 0, 90 per area) | MacNeal and Harder 1985: 0.3024 at the middle of the free edge |
| B6 Quarter ring strip R 50, t 1, width 10 mm, 1 N across the free end | FR at the root: 30 MPa; πFR³/(4EI) = 0.5890 mm |
| B7 Hemisphere R 50, t 1 mm, rim clamped, 0.1 MPa inside | edge effect of the cylinder in the meridian (Geckeler; TWK §130): bending 1.5(1 − ν)/√(3(1 − ν²)) pR/t on top of pR/(2t), peak 5.046 MPa |
| B8 Folded bracket, arm 50, leg 80, width 30, t 2 mm, sharp fold, 10 N down at the tip | FL all along the leg: 25 MPa; FL³/(3EI) + FL²H/(EI) = 0.6042 mm |
| B9 Pipe R 25, t 1, H 200 mm, one end clamped, 100 N sideways at the other | F·H/(πR²t) = 10.19 MPa, times 1 + 1.816ν because the clamp stops the wall from drawing in, times f: peak 13.98 MPa; bending and shear 30.5 µm |
| B10 Plate 200 × 100 × 2 mm with a hole of 5 mm, pulled with 1 kN (added with D5) | as D5: 2.857 times 5.263 MPa, 15.04 MPa |
| B11 The tube of D2 with no exact surfaces in the CAD data, only facets (added with D5) | as D2 |
| B12 Plate 400 × 200 × 3 mm with a hole of 4 mm, pulled with 1 kN (added after B10 had missed, before its own first run; the hole comes as a square) | as D5: 2.941 times 1.701 MPa, 5.002 MPa |
| B13 Plate 400 × 400 × 1 mm with a hole of 40 mm, one side clamped, 0.5 N across the other: a hole in bending (added after B12 had missed, before its own first run) | TWK, chapter on plates with holes (Goodier): (5 + 3ν)/(3 + ν) = 1.788 times 6M/t² = 1.5 MPa: 2.682 MPa at the sides of the hole |
| B14 Plate 300 × 100 × 1 mm with a hole of 3 mm, pulled with 500 N (added with B13; again a square in the CAD data) | as D5: 2.913 times 5.155 MPa, 15.01 MPa |

Known weak points of the references, noted beforehand: B7 leaves out terms of the order √(t/R),
about 5 % at the edge. B13 leaves out the shear of the plate, which adds a few per cent when the hole is
40 thicknesses wide. In B8 and D4-like clamps with ν = 0.3 the corners of the clamp carry more than
the beam formula. In D3 and B3 the corners of the plate also twist; only the centre is judged, and the
largest stress is recorded.

**Through the application.** The cases above build their own facets. The application meshes curved
faces with well-shaped triangles instead, so seven cases were then run from `solid.*` commands to
`sim.solve`: the tube of D2 (A1), D5, B10, B12, B14 and D1 (A2 to A6) and the tube with a wrong
thickness (A7). A1 missed (see below) and the solver was changed. Written down after that change and
before their own first run, same limits and references: B1 (A8), B4 (A9), B6 (A10), B7 (A11), B8 (A12)
and B9 (A13) through the application, and two tubes of other proportions with one end clamped and
0.1 MPa inside, judged like D2 by 1.816 pR/t times f: R 30, t 0.5, H 60 mm, 9.683 MPa (A14), and
R 100, t 5, H 200 mm, 3.228 MPa (A15).

Warnings (also fixed beforehand): no "reads low" warning on any case above that is within 10 %; a
warning on D2 with the element size set by hand to a value that leaves the peak more than 10 % off;
a thickness warning when the shell is 2 mm on a 1 mm wall, naming both and the effect on stress and
deflection, and none when it is right.

## Results

"First run" is the first run on frozen code: D1 to D5 (seen while the code was written) and B1 to B11 on
the first freeze, B12 on the code after B10 was mended, B13 and B14 on the freeze after B12 was mended.
"Now" is the delivered solver. Peak stress unless noted.

| Case | Old solver | First run | Now | |
|---|---:|---:|---:|---|
| D1 | −12.9 % | +0.5 %, deflection −0.1 % | +0.2 %, −0.1 % | pass |
| D2 | −28 % | +0.4 %, wall −0.1 %, travel −0.4 % | −0.6 %, −0.1 %, −0.4 % | pass |
| D3 (centre) | | +0.1 %, −0.1 % | +0.1 %, −0.1 % | pass |
| D4 | | +0.3 %, −0.0 % | +0.2 %, −0.0 % | pass |
| D5 | | −2.3 % | −1.9 % | pass |
| B1 | | +6.8 %, −1.0 % | +4.6 %, −0.8 % | pass |
| B2 | | +2.0 %, +0.6 % | +1.2 %, +0.6 % | pass |
| B3 (centre) | | −0.1 %, −0.3 % | −0.1 %, −0.3 % | pass |
| B4 | | −1.4 %, peak at the joint | −1.0 % | pass |
| B5 (deflection) | | −2.3 % | −2.1 % | pass |
| B6 | | +3.1 %, −1.5 % | +6.9 %, −1.5 % | stress pass; **warning rule missed** in the first run |
| B7 | | −2.6 % | −1.0 % | pass |
| B8 | | +7.4 %, −2.8 % | +6.3 %, −2.8 % | pass |
| B9 | | +5.3 %, +0.5 % | +5.1 %, +0.6 % | pass |
| B10 | | **+22.8 %, no warning** | −0.3 % | **missed**, mended |
| B11 | | +0.4 % | −0.6 % | pass |
| B12 | | **+23.5 %**, with a warning | +2.9 % | **missed**, mended |
| B13 (both sides of the hole) | | +2.5 %, +2.0 % | +2.5 %, +2.0 % | pass |
| B14 | | +1.9 % | +1.9 % | pass |

Through the application:

| Case | First run | Now | |
|---|---:|---:|---|
| A1 tube of D2 | **+10.95 %, no warning** | +2.9 % | **missed**, mended |
| A2 to A5: D5, B10, B12, B14 | −0.1, −1.2, −1.4, −2.1 % | the same | pass |
| A6 D1 | +3.9 % | +2.4 % | pass |
| A7 tube, shell 2 mm on the 1 mm wall | names both thicknesses | the same | pass |
| A8 round plate, A9 can | +1.6 %, +0.1 % | the same | pass |
| A10 ring, A11 hemisphere | +6.2 %, +2.2 % | the same | pass |
| A12 bracket, A13 pipe | +6.1 %, +5.7 % | the same | pass |
| A14 tube R 30, A15 tube R 100 | +2.6 %, −2.9 % | the same | pass |

What the misses were:

- **B10 and B12.** A small hole in a large sheet comes from the CAD data with four to eight straight sides.
  The nodes were to be moved onto the round hole at the end, and that was given up without a word when it
  squeezed elements too much. The rim is now rounded each time it is divided, and the elements beside it are
  evened out. If an element still turned over, the flat sides stay and a warning says that the stress there can
  read 20 % or more too high.
- **B6.** The warning "reads too low by about 11 %" came up on a result within 3.1 %. The stress falls to one side
  only beside the corner of a clamp, and the rule took that for a peak between nodes. It now looks at five nodes.
- **A1.** The mean stress round the clamped edge was right within 1 %, but it scattered by ±10 % from node to
  node on the application's irregular triangles, and the largest node is what is reported. Elements at the
  edges of curved walls went from 0.4 to 0.3 √(Rt), and the load of an edge is averaged over five nodes
  instead of three. Both were set on A1 alone; A8 to A15 had not been run then.

Element sizes set by hand (D2 from 7 to 42 mm on both kinds of mesh; D5, B10, B12, B14, D1 and B8 at 1.5 to 6 times the
automatic size through the application; not blind):

- D2 on the application's mesh reads +2 % at 7 mm, +9 to +11 % from 10 to 17 mm without a warning, and +14 to +16 % from
  20 mm with "may read too high, by up to 36 %". So up to 11.3 % goes unreported. On regular facets: 10.6 % at worst,
  warned. The warning also appears on coarse meshes whose peak happens to be right.
- The planned check of D2 at 14 mm now passes the 10 % (+2.7 % on regular facets; it was +12.1 % and warned in the first run),
  so the test uses 20 mm. D5 at 36 mm was −16.3 % with a warning; it is now −7.0 %, because elements at a hole stay
  small whatever the size. With a limit of 1000 elements it reads −16.4 % and is warned "about 21 %"; with 600 it reads
  −43 % and is warned "less than half of the true value" as the possible case.
- The four holes stay within 6.2 %, B8 within 6.1 % and D1 within 9.4 %, without a warning.

Not covered: walls thicker than a fifth of their radius (warned), sharp inside corners in a flat sheet (no finite peak, and no
warning), free-form surfaces, shells that meet in a T, and any comparison with a measurement.
