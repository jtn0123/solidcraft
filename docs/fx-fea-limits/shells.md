# Acceptance limits: thin-shell studies

Seven rounds of work. The first two (2026-12-24) come first, as they were written; what changed on 2026-12-25 is
under [Third round](#third-round), and walls that meet in a T (2026-12-26) are under
[Fourth round](#fourth-round-walls-that-meet-in-a-t-2026-12-26). What a review of these found, and small holes with small elements, are under
[Fifth round](#fifth-round-what-the-review-found-2026-12-26), and what a second review found is under
[Sixth round](#sixth-round-what-the-second-review-found-2026-12-26). Walls that bend far, the metal in fillets, thick metal and the size of a
doubtful peak are under [Seventh round](#seventh-round-wrong-answers-that-nothing-said-2026-12-27). The third round's results are those of the current solver, but for S2 and S10 (new ones in the fifth
round). The fourth round's are too, but for those that the sixth lists again. The seventh round
changed those with a fillet; the others print the same numbers.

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
"Now" is the solver at the end of the second round. Peak stress unless noted.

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
  read 20 % or more too high. (That still happened with an element size set by hand; see the fifth round.)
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

Not covered then: walls thicker than a fifth of their radius (warned), sharp inside corners in a flat sheet (no finite peak, and no
warning), free-form surfaces, shells that meet in a T, and any comparison with a measurement.

## Third round

2026-12-25. Limits unchanged: peak stress 10 %, deflection 5 %; a frequency 5 %. A reviewer had found that a tube of R 10, t 0.5 mm and 1 m
length bends 36 % too little at the automatic mesh, without a warning, and that a sheet-metal bend with an inside radius
about equal to the thickness reads 10 to 20 % low.

### What was wrong

- **Slender tubes.** The CAD mesh gives such a tube triangles as long as the tube and a few millimetres wide. Cutting always
  the longest edge left 78,000 needles, and flat triangles of that shape are far too stiff in their own plane. They are now
  cut the long way first and their diagonals turned, and the mesh is made finer where the stress shows that strain energy is
  missing. If the element limit stops that, a warning says that the deflection (or the frequency) is off, which way and by how much.
- **The shell lay on the picked skin**, half a thickness outside the wall's middle, at offset 0. That alone cost 7 % on the
  tube and 14 % on a square tube of 20 × 20 × 1 mm. The nodes now lie in the middle of the wall that the solver measures.
- **Pressure on the skin across the wall** (shell on the outside of a tube, pressure on the bore) was not in the report. On
  the application's own meshes most of the load was lost, without a word: the peak read 26 to 97 % low. The facets of the two skins do not
  line up, and the search for the shell behind each one missed. When more than 5 % of a loaded face has no shell behind it,
  a warning now gives the share.
- **Tight bends.** A flat shell knows nothing of the shorter way round the inside. The stress recovered in a bend is now
  multiplied by the factors of Winkler's curved bar, down to an inside radius of a quarter of the thickness. A tighter bend
  gets a warning when it is among the most stressed places.

### References changed

With the nodes in the middle of the wall, four references that had been worked out for the picked skin no longer described
the part. They were replaced by those of the part itself; the limits were not touched. The new results against both:

| Case | New reference | Against it | Against the old one |
|---|---|---:|---:|
| B6 | radius to the middle of the wall, 49.5 mm: 29.70 MPa, 0.5716 mm | +7.4 %, −1.5 % | +6.3 %, −4.4 % |
| B7 | the same formula, not rounded: 5.046 MPa | +1.4 % | +1.4 % |
| B8 | arm and leg to the middle of the wall, 49 and 79 mm: 24.50 MPa, 0.5722 mm | +5.9 %, −2.8 % | +3.8 %, **−8.0 %** |
| B9 | exact section of the tube, stress on its outside: 14.75 MPa, 32.23 µm | +4.2 %, +0.8 % | +9.9 %, **+6.5 %** |

B8 and B9 would miss the 5 % for the deflection against the old references.

### New cases

"Blind" means not run before on any solver with these changes, and run once on frozen code. S1 was used while the code was written.

| Case | Reference |
|---|---|
| S1 Tube R 10, t 0.5, H 1000 mm on 5 facets, one end clamped, 1 N across the other; automatic and 20 mm | FL³/(3EI) + 2FL/(GA) = 1.145 mm; FL/I (R + 1.816 ν R_middle) f = 9.341 MPa |
| S2 Box section 40 × 20 × 1.5, H 800 mm, clamped, 5 N about the weak axis (blind) | beam with the shear of its two webs, 0.3714 mm; stress half way up |
| S3 Flat quarter ring, radius 100, 10 wide, 2 mm thick, pulled in its own plane with 10 N (blind) | πFR³/(4EI) = 0.2356 mm; Winkler's curved bar and F/A: 31.53 MPa |
| S4 First natural frequency of the tube of S1 (blind) | Euler-Bernoulli cantilever, 19.48 Hz |
| S5 Bracket as B8, t 2, inside radius 2 mm, squeezed with 10 N from tip to foot (blind) | Winkler's curved bar (Timoshenko, *Strength of Materials*, part II) and the pull: 26.25 MPa |
| S6 The same, t 3, inside radius 1.5 mm (blind) | 13.70 MPa |
| S7 Tube R 50, t 0.5, H 100 mm, foot clamped, 0.1 MPa on the bore; 31 facets outside, 23 inside (blind) | as D2 with the radius of the bore: 15.98 MPa; half way up pr/t = 9.90 MPa |
| S8 The same with R 40, t 0.8, H 120 mm, 29 and 37 facets (blind) | 7.908 and 4.90 MPa |
| S9 The same with R 35, t 0.5, H 60 mm, 23 and 29 facets (blind, after S7 was mended) | 11.14 and 6.90 MPa |
| S10 Duct 60 × 40 × 2, H 200 mm, foot clamped, 0.1 MPa inside; automatic, 5 and 2.5 mm (run after its double on the application's mesh) | closed frame along the middle of the walls, half way up: corner 30.22 MPa, long wall 27.98 MPa |

| Case | First run | Now | |
|---|---:|---:|---|
| S1 automatic, 20 mm | −36 % (deflection, before) | stress −1.7, −2.0 %; deflection +2.0, +1.5 % | pass |
| S2 | deflection −1.4 %, stress −1.3 % | the same | pass |
| S3 | deflection −1.9 %, peak −1.6 % | the same | pass |
| S4 | −0.2 % | the same | pass |
| S5; with offset 0.5 | +3.5 %; +2.0 % | the same | pass |
| S6; with offset 0.5 | +3.6 %; +1.7 % | the same | pass |
| S7 | **+474 %, half way up +58 %, no warning** | +0.7, −0.1 % | **missed**, mended |
| S8 | +0.9, +0.4 % | the same | pass |
| S9 | +0.6, −0.2 % | the same | pass |
| S10 automatic | corner −0.7 %, wall +0.3 % | the same | pass |
| S10 at 5 and 2.5 mm | **a single node 33 % too high at 2.5 mm, no warning** | corner +6.1, +3.1 %; wall +1.9, +2.0 % | **missed**, mended |

**S7** came from the mend for the pressure on the bore itself: the search looked only as far as the facets were high on one of the two skins.
**S10** came from the stress fit: a node with few elements on one side can give a value far from all of them. Such a fit
is now widened by a ring of elements. The same weakness gave a false "may read too high, by up to 38 %" on a duct that was right.

The earlier cases now (peak stress, then deflection): D1 −0.5, −0.1 %; D2 +0.5 % (wall +0.1, travel −1.0 %); D3 +0.1, −0.1 %; D4 +0.2, −0.0 %;
D5 −1.6 %; B1 +0.5, −0.6 %; B2 +1.3, +0.4 %; B3 −0.1, −0.3 %; B4 −3.9 %; B5 −3.1 %; B10 −0.8 %; B11 +0.5 %; B12 −2.1 %; B13 −0.7, −0.6 % (both sides of the hole);
B14 −3.6 %.

### Through the application

Cases marked blind were run once on frozen code; the others were seen while the code was written. R, t and H in mm.

| Case | Result |
|---|---|
| A1 to A6 | +2.9, −0.1, −1.2, −1.4, −2.1, +2.4 % |
| A8 to A15 | +1.6, −3.6, +5.3, +2.7, +5.8, +4.2, +2.4, −2.8 % (A10, A12 and A13 against the new references) |
| Tube R 10, t 0.5, 1 m: deflection | +0.2 % with 32,000 elements (−36 % with 78,000 before); +0.2 and +0.5 % at 20 and 5 mm |
| Square tube 20 × 20 × 1, 1 m: deflection | −0.2 % |
| Pressure on the bore: R 30 t 1 H 60, R 50 t 0.5 H 100, R 50 t 1 H 300, R 100 t 2 H 150, R 20 t 1 H 200 | −0.9, +6.9, +2.8, +2.8, −2.1 % |
| The same, R 25 t 2 H 80 | −5.3 %, with a warning that says about 8 % low |
| Tank R 500, t 2, H 1000 (blind) | +3.6 % |
| Pipe R 100, t 1, 2 m, pushed sideways (blind) | deflection +1.2 %, peak +4.5 % |
| Duct of S10 (blind) | corner −0.5 %, wall −1.2 %, **with the false warning**, mended |
| Bracket of S5 and of S6, outside picked (blind) | +2.0, +2.8 % |
| The same, inside picked (blind) | +3.0, +2.3 % |

`shell_peaks_on_the_applications_own_mesh` keeps A1, A4, A7, the tube R 30 with pressure on the bore, the bend of S5 and the slender tube.

### Element sizes set by hand

Elements on a curved wall now stay so small that the wall rises over none of them by more than a quarter of its thickness,
whatever the size of the study. D2 on regular facets reads +0.9 % at 10, 15, 20 and 50 mm (it was up to 16 % high); on the
application's mesh 0 to +6 % from 5 to 50 mm (it was up to 11 % high without a warning). D5 at 36 mm reads −1.6 %. D1 at 1 mm and at 30 mm
reads −0.0 and −2.1 %. No warning comes up on any of them.

With the element limit set too low there are too few elements whatever the size. D5 with 600 and 450 elements reads 18.0 % low and is warned "about 21 %"; with
300 it reads 28.9 % low and is warned "about 19 %", which is **too little** (the seventh round added a range). S1 with 3000 elements bends 25.9 % too little and is warned "about 28 %".

### Known misses and gaps

- A tube of R 50, t 0.5 with pressure on the bore reads **12 % high, without a warning**, on the application's mesh when the
  element size is set to 1.5 times the automatic one. It is one node at the clamp. At the automatic size it is +6.9 %.
- The local movement of the wall near the open end of a long thin tube under pressure scatters by up to about ±18 %. The
  largest displacement and the stress do not.
- The corner of a clamped box section reads 10 to 18 % above beam theory (18 % at 50 × 50 × 0.5 mm, 300 mm long). The clamp does raise the stress there, but no
  reference was found for how much.
- Bends with an inside radius under a quarter of the thickness are only warned about.
- A tube's inside under pressure reads low when the wall is thick. The warning gives the size by Lamé's solution, from 8 % up.
- A sharp inside corner cut in a flat sheet has no finite peak. A warning says so since the fourth round, when the study's peak is there.
- Not checked: free-form surfaces, walls of uneven thickness (warned) and any measurement. Walls that meet in a T: see the fourth round.

## Fourth round: walls that meet in a T, 2026-12-26

**Why:** a web that ends at a flange shares no nodes with it, because its edge ends half a thickness or a whole one from the
surface that stands for the flange. Each wall bent alone and nothing said so. A T-section (flange 40 × 2, web 30 × 2, 200 mm long, one
end fixed, 10 N along the web at the other) bent 2.80 mm (flange underside and one web side picked) or 2.91 mm (flange top and one web side).
Beam theory gives 0.01046 mm, and the solid study 0.0117 mm. That is wrong **by a factor of over 200**.

**Limits, written before the first run of the new code:** as in the other rounds, 10 % for a peak or named stress and 5 % for a deflection or a
frequency, at the automatic element size and at two sizes set by hand. No reference below is weaker than that. Where no theory exists (a gusset,
ribs that cross) the different ways to pick the same joint must agree within the same 10 and 5 %.

| Case | Reference |
|---|---|
| T1 T-section as above, five ways to pick it, offsets 0, 0.5 and −0.5, automatic, 8 and 4 mm | I = 13,304 mm⁴; FL³/(3EI) + FL/(G A_web) = 10.46 µm; at the web's tip half way 1.815 MPa |
| T2 I-section, flanges 40 × 2, web 40 × 2, 300 mm, one end fixed, 20 N along the web | I = 81,280 mm⁴; 12.00 µm with the shear of the web; at the flange half way 0.812 MPa |
| T3 Plate 200 × 120 × 2 with a rib 20 × 2 along its middle, resting on both short ends, 10 kPa | exact folded-plate theory, own series (each strip bends by Lévy's solution and stretches by Airy's; J. E. Goldberg, H. L. Leve, *Theory of prismatic folded plate structures*, IABSE Publications, 1957, for the method), the rib's edge half a plate below its middle: 26.41 µm at the rib, 116.9 µm at the free edges, 21.98 MPa at the rib's tip |
| T4 Natural frequencies of the T-section, 300 mm, one end fixed | up and down along the web 305.9 Hz (Euler-Bernoulli); sideways with twist 194.0 Hz (own Ritz solution of the coupled equations, S. Timoshenko, *Vibration Problems in Engineering*, with J = Σbt³/3) |
| T5 Strip 100 × 20 × 1 clamped at both ends, an upright 50 mm high in its middle, 1 N sideways at its top, ν = 0 | beams: joint moment F(h + t/2), turn ML/(16EI): 172.8 µm at the top, 15.0 MPa at the upright's foot, 7.60 MPa in the strip beside it, where the moment jumps from +M/2 to −M/2 |
| T6 Tube R 20, t 1, 60 mm high, standing on a round plate R 60, t 1 clamped at its rim, 10 N down on the tube | circular plate with a ring load and the tube's resistance to turning at its foot (Timoshenko and Woinowsky-Krieger, §16 and §115): 12.73 µm at the tube, 6.00 MPa in the plate outside the tube, 3.20 MPa at the rim |
| T7 T-section, 300 mm, with the web slanted by 30°, and with the web at the flange's edge | beam with unsymmetrical bending, read where web and flange meet. Added after the first run: twist per length F·e/(G·Σbt³/3) about that line, e the way from it to the centroid |
| T8 The bracket B8 and the box S2, each wall picked on another skin | as B8 and S2 |

**Guards:** the folded bracket B8 and the box sections S2 and S10 keep their numbers to the last digit printed; a slot of 0.1 mm
between two walls is never bridged; walls that cannot be joined are refused with their names; the warning about a sharp inside corner comes up at a corner of 90° in a flat sheet
(M. L. Williams, *Stress singularities resulting from various boundary conditions in angular corners of plates in extension*, J. Appl. Mech. 19, 1952: the stress grows as r^−0.456)
and not at a filleted corner, a hole or an outside corner.

### What was built

Each free edge of the picked shell looks ahead for another picked wall. If one lies within 1.5 thicknesses, from middle to middle, and the
part is solid in between, each node of the edge is tied by a rigid link, in displacement and rotation, to a node made exactly opposite it on the wall.
Whether there is material in between is asked of the part's own surface, not of the distance. The pairs stay through every refinement. No stress
is averaged across a joint, and elements there are as small as at a fold.

### Results

All runs of a case: every way to pick it, at the automatic size and at the two sizes set by hand.

| Case | Runs | Deflection or frequency | Stress |
|---|---:|---|---|
| T1 | 25 | −1.6 to +3.0 % (10.29 to 10.77 µm; it was 2,800 and 2,910 µm) | −2.0 to +0.6 % |
| T2, automatic, 10 and 5 mm | 9 | −1.5 to +0.4 % | −1.3 to +3.3 % |
| T3, automatic, 10 and 5 mm | 9 | at the rib −3.0 to −0.9 %, at the free edges −0.5 to +0.3 % | −0.6 to +3.0 % |
| T4, automatic, 10 and 5 mm | 4 | sideways with twist −0.8 to −0.3 %, up and down −2.1 to −1.5 % | |
| T5, automatic, 4 and 2 mm | 6 | −0.1 to +2.2 % | upright's foot +0.1 to +1.6 %; strip 0.0 % (one of the two picks) |
| T6, automatic, 6 and 3 mm | 9 | +1.4 to +3.1 % | plate at the tube **+9.4 %** at the automatic size, +8.8 % at 6 mm, −2.8 % at 3 mm (two of the three picks); rim +1.4 to +1.8 % |
| T7, automatic, 6 and 3 mm | 24 | sideways −2.9 to +0.6 %, down **−4.8** to +4.0 %, twist −2.0 to +1.9 % | |
| T8 bracket, automatic, 6 and 3 mm | 6 | −4.0 to −3.8 % | +5.8 to +8.5 % |
| T8 box, automatic, three picks | 3 | −0.3 to −0.0 % | −0.3 to +0.0 % |

Where no theory exists, against the first way to pick the same joint:

| Case | Runs | Deflection | Stress |
|---|---:|---|---|
| Two ribs that cross on a plate | 12 | −0.3 to +0.3 % | beside the crossing −0.6 to +0.0 %, at it 0.0 to +4.5 % |
| Gusset in the corner of a bracket, ν = 0 | 6 | −0.4 to +2.4 % | above it 0.0 to +0.3 %; against the beam above it −3.8 to −3.6 % |

The gusset more than halves the bracket's deflection.

**Guards.** The 61 shell tests of before print the same numbers to the last digit, B8, S2 and S10 among them. A slot of 0.1 mm and one of
0.02 mm between two walls are not bridged: the part then follows the beam without that web within 1.5 % (stress 0.1 %). Two blocks that touch,
picked as in T1, are joined (−1.0 %). T1 turned and shifted in space, with rounded coordinates, reads −1.0 to +2.1 % against the part as drawn.
Two walls with nothing between them are refused in a static and in a modal study: "the shell's faces make 2 separate pieces: 'S'; 'N'". A web on a pad 7 mm deep is refused with both faces, the way between them and the place. Both messages say what to do.

**Sharp corner.** An L-shaped sheet with a corner of 90° is warned at the automatic size, 4, 1 and 0.5 mm. Its peak is 103, 160, 161 and
213 MPa. From 1 to 0.5 mm it grows by 1.32; r^−0.456 gives 1.37. (At 4 mm the solver's own refinement goes as deep as at 1 mm.) The warning does not come
up at fillets of 2, 4 and 10 mm, at the holes and outside corners of the other cases, or at a sharp corner that carries no load.

### First runs and what was changed after them

No limit was moved. These readings were outside at first:

- **The reading was wrong, not the solver.** T1 was first averaged over the flange's whole end, whose free edges sag: +4.6 to +6.0 %. It is read at the web, as the theory
  means it. T2 was first compared with the middle of the flange (0.775 MPa) and is now compared with the 0.812 MPa of the table. T5 first
  averaged nodes of the upright into the strip (+49 %). T7 was first read 1 mm beside the line about which the section twists (sideways −12.2 %), and the place of that line was wrong for the slanted web.
  The gusset's beam check first compared von Mises in a wide strip with a beam's stress along it (−10.1 %); it now uses ν = 0.
- **T7, twist.** The first reading was the slope of the flange at the loaded end, against F·e·L/(G·Σbt³/3). The clamp takes 4 to 6 % off it and the flange's own sag adds up to 10 %,
  and the web's slope there read 9 to 11 % low. The twist per length over the middle third has neither.
- **T7, load.** Picked on the flange's underside, the section twisted up to 6 % too much: the part of the end face over the joint has no element, and
  its load was missing. That load now goes to the joint. Mended in the solver.
- **T7, corner.** With the web at the flange's edge, flange underside and web side picked, 5.8 to 6.4 % too much deflection at 6 and 3 mm;
  slanted, 5.2 to 5.3 %: a corner of 2 × 2 mm belonged to neither wall. The middles of both walls now go on to one another, as at a fold. Mended in the solver.
- **Ribs that cross** differed by up to 15 % at the crossing for the same reason, and the test was given 20 % for a while. After that mend it is 4.5 % and the test holds 10 %.
- **Gusset.** A false warning said that loads and reactions differ. Elements at a fold had turned over when the nodes were moved to the middle
  of the wall. Mended for shells with joints; see below.
- **The turned part** was given 2 % at first, tighter than this round's limits, and read +2.1 %. It holds the 5 % of the table.

### Known gaps of the fourth round

- An edge that ends 1.5 to 4 thicknesses from a wall in one piece of material with it is refused. Further away it is not looked at, but pieces that then do not
  hang together are refused, because the part goes on between them.
- The corner between two walls is filled at offset 0 only.
- The slanted web reads up to 7.5 % apart from its two sides, about half of it each way from theory: its slanted end moves the middle of the web by half a thickness times tan 30°.
- The peak stress at the toe of a gusset or at the end of a rib was not checked. A sharp end of that kind has no finite peak in theory either, and gets no warning.
- Not checked: buckling (shells are refused there), walls of different thickness (a study has one), a curved wall on a curved one, and measurements.

## Fifth round: what the review found, 2026-12-26

A reviewer went through the fourth round and found wrong answers without a warning. An earlier comparison had found one more, at small holes. The
limits are those of the other rounds, and were written before the runs they judge. One was moved after a miss; it is named below, and the sixth round moved it back.

### Wrong answers without a warning, mended

- **A wall that was not picked.** The T-section of T1 with half of the flange's underside and one web side picked bent 19 µm at the web and 40 µm at most
  (10.5 µm is right). The solver now looks through the part from every face that is not picked. A wall of which neither side is picked, and whose
  middle lies further from the shell than a wall's edge does, is named in a warning with its thickness and place.
- **Pressure on a curved face across from a joint.** The strip that lies over the joint carried nothing (flat faces were right). A tube with a ring rib moved in 19 % too
  little. The strip's pressure now acts on the joint. Where that cannot be done, the warning about pressure that is left out comes up however small the
  strip is; elsewhere from 5 % of the face.
- **A thickness typed far too large.** The T-section with 20 mm typed on its 2 mm walls was solved without a word, 13 times too stiff. The measurement leaves out
  a strip beside each joint, and that strip grew with the typed thickness. It goes by the wall itself now.
- **Small holes with small elements.** The rim of a hole that comes as a square was moved out to the circle, and the elements inside did not follow. The solver then gave the
  rounding up. The peak read 8 to 12 times the right value, and the warning advised smaller elements, which makes it worse.
  Where the old way fails, the rim's move is now spread into the twelve rows of nodes next to it.

### Refusals and false alarms, mended

- **Fillets.** The T-section with fillets was refused when a fillet was picked together with the flange's far side, which is what the refusal told the user to do.
- **Pieces with their own supports** are solved. Pieces are refused when one of them has no support, when the part goes on from them at a face that is
  neither picked nor on a fixed support, or when they look like the two sides of one wall. (A large fillet that was not picked slipped through until the sixth round.)
- **A thickness typed too small.** The T-section with 0.5 mm was refused with a hint to pick the faces in between, where there are none. The refusal now names the wall's 2 mm.
- **Both sides of one wall.** The warning came up for a web above a plate and one below it, picked on opposite sides. The two faces must now lie across each other.

### Folds without a joint

At a fold the middles of the two walls now go on until they cross, also in a shell without joints. The fourth round had left that off so that S2 and S10 kept their numbers.

| Case | Before | Now |
|---|---|---|
| S2 deflection, stress | −1.4, −1.3 % | −0.3, −0.2 % |
| S10 corner: automatic, 5 and 2.5 mm | −0.7, +6.1, +3.1 % | −0.1, +0.6, −0.1 % |
| S10 long wall | +0.3, +1.9, +2.0 % | −0.5, −0.2, −0.2 % |

All other cases print the same numbers. The gusset study with the gusset left out lost its false warning "loads and reactions differ". The test now holds S10 within 2 %.

### New cases

| Case | Reference | Result |
|---|---|---|
| T9 Tube, outside R 30, t 2, 60 mm high, foot fixed, a ring rib 2 × 8 at half its height; rib inside and 1 MPa outside, and the other way round; automatic, 4 and 2 mm | long tube with a line load round it (Timoshenko) on a ring (Lamé): 1.157 and 1.326 µm at the rib | loaded side picked −0.0 to +0.4 %. Sides next to the rib picked: rib outside −3.8 to −2.7 %, rib inside **−6.6 to −5.6 %, missed**, mended in the sixth round |
| T9 Curved panel R 100, 40°, t 2, with a rib along it, 0.1 MPa on its back; three ways to pick it, automatic and 4 mm | force: pressure times the chord's area, within 0.5 %; deflection: the first way | force 0.0 % (it was −1.5 %); deflection −0.7 to +0.8 % |
| T9 T-section with a bulging end face under pressure, two ways | force along the section, within 0.5 % | −0.2, +0.2 % (it was −3.3 %) |
| T1 with fillets of 1, 2 and 3 mm, automatic and 4 mm, 24 runs | beam theory for the section with its fillets | deflection −2.1 to +1.9 % |
| T1 with fillets of 3 mm, flange top and web picked, no fillet | | refused; the hint names the fillet, and with it the study solves |
| T1 with 8, 20 and 100 mm typed; with 0.5 mm | | warned, refused; each names 2 mm |
| T1 with half of the flange, only the flange or only the web, five picks | | warned; each names the wall that is missing |
| Two fins of 2 mm on a thick block that is held between them, 5 N on each, ν = 0 | cantilever | deflection +0.2 %, stress +0.0 %, no warning. Refused when the block is held at its side only, and when the fins are two bodies and one of them is not held |
| Plate with a web above and one below, picked on opposite sides, two ways | beam theory | deflection −1.3 %, no warning |

**The miss.** Written down beforehand was 5 % for every pick. With the rib inside and the near sides picked the tube moved 5.6 to 6.6 % too little. At the fold the
rib's shell went on to the middle of the tube's wall, so the ring was 9 mm wide instead of 8; theory with 9 mm gives −4.8 %. The test's limit for near sides was
then set to 8 %. The sixth round mended it and set the limit back to 5 %.

**Holes that come as squares**, pulled, an element size set by hand; limit 2 % of the formula of D5. The holes in the smaller plate are in the tests, those in the plates of B12 and B14 were run once.

| Hole | 2 mm | 1 mm | 0.5 mm |
|---|---:|---:|---:|
| 3 mm in 100 × 50 × 1 | −1.3 % | −0.2 % | +0.4 % |
| 4 mm in 100 × 50 × 1 | −0.4 % | +0.6 % | +0.8 % |
| 3 mm in the plate of B14 | −0.8 % | −0.5 % (it was +707 %) | −0.2 % |
| 4 mm in the plate of B12 | +0.5 % (it was +753 %) | +0.6 % (it was +1070 %) | not run, about 1.7 million elements |

Holes that come as triangles read −0.2 and −0.0 % at 2 mm. At the automatic size B12 and B14 keep their −2.1 and −3.6 %. A cut-out that is square in the CAD data keeps its corners, whether its
sides are four faces or one without an exact surface, and gets the warning about a sharp corner. A round hole so close to the sheet's edge that its rim cannot move still keeps its flat sides. If
the peak is there, the study gives no safety factor, and the warning says so. It advises to leave the element size empty, and then to solve the part as a solid.

**Warnings on the older cases.** The new one about a wall that is left out comes up in three older studies, rightly each time: the bracket without its gusset, the tube whose upper 40 % is not picked,
and the box with one side missing. All others are as silent as before.

### Known gaps of the fifth round

- A wall that was left out is only noticed when it is at most four shell thicknesses thick, neither of its sides is picked or on a fixed support, and its middle is further from the shell than 1.25 shell
  thicknesses and than its own thickness. A thicker part (until the seventh round), or a narrow strip beside a picked wall, is not noticed. Small bosses are left out on purpose, see the sixth round.
- Fillets that are not picked: joined up to a radius of the thickness with the flange's far side picked, and up to half the thickness with its near sides. Above that they must be picked,
  both of them with the near sides. The shell has no metal in the fillet (it has since the seventh round), so the stress there was not checked.
- The sharp corner of a cut-out is only warned about when the peak is there. In a plate of 100 × 50 × 1 with elements of 2 mm or the automatic size the clamp read higher than the corners of a square cut-out of 2.8 mm, and
  nothing said that the corners are not resolved.
- The runs through the application were not repeated with the solver of this round or the next. The seventh round repeated them.

## Sixth round: what the second review found, 2026-12-26

A second reviewer went through the fifth round and found one wrong answer without a refusal, two false alarms, a needless refusal and a reading that was low without a warning. The limits
are those of the other rounds: 5 % for a deflection or a frequency, 10 % for a stress, written before the runs. None was moved, and the one that the fifth round had moved to 8 % is back at 5 %.

### Pieces of a shell with a fillet between them

The T-section 50 × 3, web 40 × 3, 250 mm long, with fillets of 9 mm on both sides of the web, one of them not picked, was solved in two pieces. It bent 87 % too much. A ray through one wall
came out at the fillet that was not picked, so that fillet counted as the wall's other side and did not part the pieces. Now a face counts as the other side only for the piece that it lies across from, and a
wall that was left out and touches two pieces parts them, whatever its shape.

| Fillets | One fillet, or both, not picked | Flange's far side and web without the fillet | All picked: near sides; far side with one fillet |
|---|---|---|---:|
| 3 mm (t) | refused | solved, +0.9 % | −0.2; −1.6 % |
| 6 mm (2 t) | refused | refused | +2.0; −1.3 % |
| 9 mm (3 t) | refused | refused | +5.5; +0.2 % |
| 12 mm (4 t) | refused | refused | **+9.7**; +2.3 % |

Each refusal names the fillet or says to pick the faces in between, such as a fillet. A forgotten fillet is no longer taken for a wall of another thickness with the advice to change a thickness that is right:
the walls beside it are asked too. From 3 t on the right picks get the warning about an uneven wall. The two readings over 5 % are not new; the shell has no metal in the fillet. (It has since the seventh round, which lists this table again.) Two fins that each have their own
support are solved as before.

### A support that also lists faces on the other side of a wall

Fins on a block, one side of each picked, and every top face of the block fixed: this was refused, because some of those faces touch only the side of a fin that was not picked. Such a face is now left out with a note
that names it, if the support's other faces hold the wall everywhere straight across from it. The same holds when something that is not in the shell stands on that face too, such as a fin that was not picked. The fins then read as with the right faces alone: stress +0.0 %, deflection +0.2 %. If the wall is not held there, the study is
refused, and the message says to give the face that meets the picked side, or to pick the wall's other side. If only such faces are given for several pieces, the refusal is the one about pieces. A symmetry support keeps the refusal.

### Small bosses

The warning about a wall that is left out came up for a solid boss of 6 × 6 × 10 mm on a plate of 100 × 60 × 2, where the shell is right without it. A boss is now left out in silence when it stands on the shell in one place, touches nothing
else and no support, is compact (not a rib: its foot fills at least 35 % of the circle round it), and that circle takes up at most 1 % of the wall, all of them together at most 3 %. With gravity or in a frequency study a
warning names them when together they weigh more than 2 % of the wall. It gives their share and says that the natural frequencies, or the stress and deflection from weight, can be up to about five times that share off. (A weight in the
middle of a clamped plate bends it 4.4 times as much as the same weight spread out.) For the 6 × 6 × 10 boss it says 15 %; a check against the solid found +0.4 % in frequency and −1.8 % in deflection.

Those shares follow from the 5 % for the deflection. Against the solid plate with its bosses the bending of the plate without them is up to 2.6 % (one 6 × 6 near the clamp), 4.4 % (one in the middle, under pressure) and
4.5 % (four of 5 × 5) off. A review then found a worse one: a clamped disc of 40.5 mm radius under pressure with a boss of 8 mm in its middle, just under the 1 %, is 6.2 % off, over the 5 %, and nothing says so. The share was not lowered, because the boss of
6 × 6 on the plate, which is right, would be named again. With four of 6 × 6 it is 7.3 %, and those are named. Ribs, posts between two plates, gussets, a tube of 20 mm radius, a boss of 8 × 8, one at the plate's edge or on the clamp are named as before.

### Ring ribs with the sides next to them picked

A rib between two picked halves of a wall shared its edge with one of them, and went on to the middle of the wall as at a fold. A rib that stands within 10° of square to the wall now ends at the wall's skin and is
tied there, as when the wall's far side is picked.

| Pressure on the far side, 5 % | Fifth round | Now |
|---|---|---|
| T9 tube, rib inside; automatic, 4, 3 and 2 mm | −6.6 to −5.6 % | −1.9 to −0.8 % |
| T9 tube, rib outside | −3.8 to −2.7 % | +0.6 to +1.7 % |
| Tube R 45, t 3, 90 mm high, rib 12 mm at a third of its height, near sides against the far side | the reviewer: −5.9 to −7.6 % against a solid | rib inside −1.1 to +0.1 %, outside +0.7 to +2.7 % |

First every rib that leans by less than 60° was treated so. The slanted web of T7 (30°) then twisted 6.0 % too much at 3 mm and missed its 5 %, where the old way gives −1.1 to +0.3 %. So the new way is kept to upright ribs, and T7 reads as in the
fourth round.

Other cases with near sides picked changed too (all sizes; the ones not listed print the same numbers):

| Case | Before | Now |
|---|---|---|
| T1 deflection, stress | −1.6 to +3.0, −2.0 to +0.6 % | −1.0 to +3.0, −1.7 to +0.6 % |
| T2 deflection, stress | −1.5 to +0.4, −1.3 to +3.3 % | +0.1 to +0.4, +0.2 to +3.3 % |
| T3 at the rib, stress | −3.0 to −0.9, −0.6 to +3.0 % | −3.1 to −1.0, −0.6 to +3.6 % |
| T4 sideways, up and down | −0.8 to −0.3, −2.1 to −1.5 % | −0.8 to −0.5, −1.7 to −1.5 % |
| T5 deflection, upright's foot | −0.1 to +2.2, +0.1 to +1.6 % | −0.1 to +0.0, +0.1 to +0.5 % |
| T6 deflection, stress at the rim | +1.4 to +3.1, +1.4 to +1.8 % | +0.4 to +1.8, +1.0 to +1.4 % |
| Crossing ribs: deflection, stress at the crossing | −0.3 to +0.3, 0.0 to +4.5 % | −1.6 to +0.2, −0.4 to +0.2 % |
| Gusset: deflection, stress above it | −0.4 to +2.4, 0.0 to +0.3 % | −0.4 to +1.2, −0.0 to +0.5 % |

**Fillets beside such a rib.** Found while this was checked: with the near sides and both fillets picked, the pressure over the rib went missing without a warning. A curved panel with a rib and fillets of 1 mm (half the
thickness) lost 3.3 % of the force; it is now −0.0 % off. The end of the fillet carries that strip up to a radius of about the thickness. For larger fillets a warning gives the share that is left out, however small, and says to pick the loaded side instead.

### Smaller things

- In a frequency study the warning about a wall that is left out names the natural frequencies, not stress and deflection.
- Tests: `a_fillet_that_is_left_out_is_named` and `a_small_boss_is_not_a_wall_that_is_left_out` are new. `a_wall_that_is_left_out_is_reported`, `pieces_with_their_own_supports_are_solved`,
  `picks_that_cannot_be_joined_are_refused` and `pressure_acts_on_a_round_wall_over_a_joint` have more cases. Each fails with the fifth round's solver.

### Known gaps of the sixth round

- **A ring rib with fillets of the thickness or more.** The shell has no metal in the fillet, so the tube beside the rib moves too much: with T9, the rib inside and the loaded side picked by 15 % at a radius of 2 mm and by 24 % at 3 mm, against a solid
  of our own at 1.2 mm, read 4.2 mm from the rib's middle. There is no warning. Without fillets the same reading is 2 to 4 % off. Solve such a part as a solid when the movement at the rib decides. (Mended in the seventh round for fillets that are not picked, and
  warned about for picked ones.)
- A rib that leans by more than 10° still goes on to the middle of the wall when the sides next to it are picked. A leaning ring is then half a wall too high, as in the fifth round.
- A boss flush with the plate's edge is still named, and one on a narrow neck is not. Separate pieces with a boss on one of them are refused. The stress at a boss's foot is not in the shell. Where a boss is square and the plate is
  picked on the boss's side, the study is refused; pick the other side.

## Seventh round: wrong answers that nothing said, 2026-12-27

A grading of all studies found six gaps here. The limits are those of the other rounds, 10 % for a stress and 5 % for a deflection, but for two: 10 % for the tube beside a ring rib with fillets, and 10 % for
L4, which **missed 5 %** with +5.5 %. Its reference is one approximate solution, and the warning rounds its number to "2.0 times", which is up to 2.5 % of it. (The eighth round takes the number before it is rounded: +4.2 %, so the 5 % hold.)

### Walls that bend by about their own thickness

A clamped steel plate of 300 × 300 × 1 mm under 5 kPa showed twice its real deflection without a word, because a wall held all round also stretches when it bends. When a wall moves by more than a tenth of its thickness, the
same mesh is now solved once more with the way it moved taken into account. This costs a third to a half of the study's time (too little said: a reviewer found
common studies 2.6 to 3.6 times slower; mended in the eighth round). The results stay the linear ones, and a warning gives the direction and the size from 10 % on. The
numbers below are the real values that follow from the warning, against the published ones.

| Case | Reference | Deflection | Peak stress |
|---|---|---:|---:|
| L1 Clamped square plate, three loads, ν = 0.316 | S. Levy, NACA Report 740 (1942), Table 5 | −1.2, −2.0, −1.4 % | +0.8, +0.9, −1.4 % |
| L2 The plate above at 5 kPa, ν = 0.3; says 2.0 times and 36 % | the same table, between two rows | +0.2 % | |
| L3 Simply supported square plate, edges that cannot move in, three loads | S. Levy, NACA Report 737 (1942), Table 9 | −1.7, +0.4, −0.1 % | |
| L4 The same, edges that may move in | R. Kaiser, in Report 737, p. 10 | +5.5 % | |
| L5 Clamped round plate, four loads | the solutions that NACA Report 744 (1942) compares, eqs. 9 to 12 | +0.7, −0.7, −0.3, −1.8 % off the lowest of them; only the first lies between them | |
| L6 Strip with a load across its end, pulled with 20, 100 and 400 N, pushed with 20, 40 and 60 N | Timoshenko and Gere, ch. 1 | +0.1, +0.7, −0.3, +0.1, +0.6, −1.2 % | |
| L6 Pushed with 75, 90 and 200 N; it buckles at 82 N | the same | says that the wall gives way | |
| L7 Flat arch on hinges, two thicknesses high, two loads | Timoshenko and Gere, § 7.7 | +0.4, +0.3 % | |
| L7 Four thicknesses high; no arch holds these loads | the same | says that the wall gives way | |

L6 and L7 compare the shown deflection over the real one with what the warning says. No warning comes up on strips held at one end that bend by up to 29 thicknesses, on a strip and a plate with an edge that may slide, and on plates that
move by a fifth of their thickness. A wide plate bent one way does get one, rightly: its free edges no longer curl, and it moves 14 % less.

### Metal in fillets and corners

Elements beside a joint and in a tight bend now get the thickness and the middle that the part has there.

| Case | Reference | Result |
|---|---|---|
| C1 Angle 20 × 20 × 2, 200 mm long, bent about its weak axis, inside fillet of 1, 2, 4 and 6 mm; inner sides and fillet picked, or the outer sides; automatic and 4 mm | beam theory for the section with its fillet | deflection −0.5 to +2.0 % (it was +13 % with a fillet of 2 mm); stress half way along −7.2 to +6.3 %; peak at the clamp with ν = 0 −3.3 to +9.3 % |
| C2 Solid model of the T9 tube with its ring rib, without fillets | plates-and-shells theory, § 117, and Lamé's ring | −0.4 % at the rib and away from it |
| C3 T9 tube with fillets of 1 and 2 mm that are not picked, rib 8 and 12 mm, inside and outside | the solid model of C2 with those fillets | beside the rib −8.9 to +8.1 % (limit 10 %), no warning |
| T1 with fillets of 1, 2 and 3 mm, 24 runs | as in the fifth round | deflection −2.1 to +0.2 % |
| T-section 50 × 3 of the sixth round, fillets of 3, 6, 9 and 12 mm, all picked: near sides; far side with one fillet | beam theory for the section with its fillets | deflection −1.5, −1.5, −1.6, **+6.5 %**; −1.6, −1.6, −0.3, +2.4 % |

The last row was −0.2, +2.0, +5.5, +9.7 % and −1.6, −1.3, +0.2, +2.3 %. At four thicknesses the 5 % are **still missed** with the near sides, and both ways of picking get the warning about an uneven wall, which now starts there and not at three.

With ν = 0.3 the peak of C1 at the clamp reads 2 to 24 % above beam theory, which leaves out that the clamp keeps the metal from getting narrower.

**A picked fillet at a ring rib still misses.** The shell joins the rib at the fillet's far edge, so the tube beside the rib moves too much. A warning says so from 10 % on, and gives a size that was fitted to 161 solid models (tube radius 15 to
50, rib 3 to 10 and fillet half to 4 thicknesses) and is rounded up. A test holds 40 of them.

| T9 tube, rib of 12 mm; off, and what the warning says | 2 mm | 3 mm | 4 mm |
|---|---:|---:|---:|
| Rib inside | 39 %, "50 %" | 53 %, "80 %" | 66 %, "100 %" |
| Rib outside | 13 %, "20 %" | 24 %, "30 %" | 26 %, "50 %" |

On the application's mesh such a study was always refused, because the round walls are cut into other flat pieces each and lie up to a few hundredths of a thickness apart where they touch. The joint now allows for that. 24 comparisons of
meshes with equal and with other pieces agree within 0.7 %, and 56 ring ribs made in the application (inside and outside, 8 and 12 mm, fillets of 1 to 5 mm) are all solved.

### Thick metal that is left out

A web, a pad or an end more than four shell thicknesses thick is now named with its place and thickness. The warning says that the deflection reads too large, and to solve the part as a solid or to hold the shell where that metal holds it.
A picked rib twice as thick as the shell is named too, however small its share. A block under a wall, and a frame round a panel, that hold the shell are left out in silence.

### How far off a peak is on too few elements

- **Reads too low.** Pulled plates with holes of 14 to 60 mm on 140 to 940 elements read 7 to 51 % low. The warning now gives the likeliest size and a range: "about 19 % (it can be 10 to 50 %)" for the 28.9 % above. The real share
  was always inside the range. The likeliest size alone was 0.5 to 2.3 times the real one.
- **Reads too high.** Bent plates with a hole that read 11 to 223 % too high were warned by up to 74 %. The warning now says how much lower the real peak can be, and that held in every case, for example 17 % too high and "up to 20 % lower".
- **False alarm.** The T-section on the application's mesh got "may read too high, by up to 47 %" on a peak that was right. An edge is now only asked about when it can move the largest stress.

### Through the application, repeated

All with the solver of this round, at the automatic size, without a warning unless one is named. Stress first, then the deflection where it was read.

| Case | Result |
|---|---|
| A1 to A6 | +2.9, −0.1, −1.9, −1.4, −2.5, +2.1 % (deflection −0.3 %) |
| A7 tube, shell 2 mm on the 1 mm wall | names both thicknesses |
| A8 to A15 | +2.8, −3.8, +6.8, +3.4, +7.0, +4.2, +2.3, −2.8 % (deflections of A8, A10, A12 and A13 −0.3, −1.4, −2.9, +1.1 %) |
| Bore of a tube, bend of S5, slender tube | −1.3, +2.0 %, deflection +0.2 % |
| T1, flange and web joined by a CAD union, flange picked beside the web, and away from it | stress at the web's tip −1.9, −1.7 %; deflection −1.1, −1.3 % |
| C1 with a fillet of 2 mm, inner and outer sides | stress half way +2.3, −4.4 %; deflection +0.7, +1.8 % |
| T9 rib inside, far and near sides; rib outside | −1.0, −2.6; −0.4, −0.8 % |
| T9 with a picked fillet of 2 mm; T1 with a thick web that is not picked; the panel of L2 | warned: "up to roughly 50 %"; the web's place and thickness; 2.0 times and 34 % (the worker's own mesh gives 36 %) |

`shell_peaks_on_the_applications_own_mesh` and `shell_cases_on_the_applications_own_mesh` hold all of these.

### Known gaps of the seventh round

- **A picked fillet at a ring rib**: the error itself stays. At a fillet of four thicknesses the number in the warning was up to 14 points too small (80 for 94 %), and for a low rib that is nearly all fillet up to three times too large. Without a
  warning the tube was up to 13 % off (a fillet of 0.5 mm, a rib of 12 mm inside a tube of 30 mm). With the near sides and both fillets picked it moves 23 to 31 % too little, with the older warning about pressure that is left out.
- A ring rib whose fillets are not picked is refused from a radius of one and a half thicknesses, with a hint to pick them. The stress beside such a rib read up to about 12 % low, and at the joint high: 14 to 17 MPa where the
  solid has 10 to 13. No test holds the stress there.
- **Walls that bend far.** Only the largest deflection and the peak stress are compared, not every place. On curved walls too large a deflection is told from 25 % on. That limit was set so that the roof B5, whose test allows no warning, stays silent, although
  the second solve finds it 18 % too large in deflection and 14 % too high in stress. It is no buckling study: a wall that buckles at a higher load than the one given is not told how near it is. (The eighth round changed both, and roofs are now told of it too.)
- A clamped plate that is pushed in its own plane has no finite peak at the corner of the clamp: 42 MPa at the automatic size, 48, 56 and 66 MPa at 4, 2 and 1 mm, where beam theory gives 36 MPa. Nothing says so.
- The range for a peak that reads low is wide, and it was only set on pulled plates with one round hole.
- Still not checked: the peak stress in a fillet, free-form surfaces, a branch pipe on a pipe, and measurements.

## Eighth round: what a review of the seventh found, 2026-12-27

The limits are 5 % for a deflection and for the ratio of a shown deflection to the real one, 10 % for a stress, and from 10 % on a warning. They were not changed for a case that missed them. One exception from the 10 % is left, named below.

### Curved walls that read 10 to 25 % too large

A curved wall was told of too large a deflection only from 25 % on, so a panel that is crowned by a few millimetres read up to a quarter too large in silence. All walls now have the 10 %, but for the exception.

| L8 Shallow round domes with a clamped edge, `(1 − ν²) q a⁴ / E t⁴ = p₁ w + p₂ w² + p₃ w³ + p₄ w⁴` | Shown deflection | Shown over real, against theory | What the study says |
|---|---:|---:|---|
| 0.61 thicknesses high, pulled out by 0.1 and 0.2 thicknesses | +0.1 % | +0.3, +1.3 % | nothing at 7 %; 15 % too large |
| the same, pushed in by 0.2 | +0.1 % | +2.6 % | 12 % too small |
| 2.42 thicknesses high, pulled out by 0.1, 0.2, 0.3 and 0.6 | +2.2 % | +0.1, +0.2, +0.4, +0.7 % | nothing at 7 %; 15, 23 and 48 % too large |
| the same, pushed in by 0.1, 0.2 and 0.5 | +2.2 % | −0.1, −0.3, −0.7 % | nothing at 7 %; 15 and 34 % too small |
| the same, pushed in with more than the 14.3 that the formula lets it hold | | | gives way |

The reference is A. Kaplan and Y. C. Fung, NACA TN 3212 (1954), Tables 1 and 4. For the lower dome the note has two terms only; the third, taken from the flat plate, is 2 % of the load.

The panels of the review, 300 × 300 × 1 mm steel, clamped all round, crowned by 0.5, 2 and 4 mm and pulled out with 0.8 to 8 kPa, read 18 to 24 % too large by the second solve. All six are told of now. There is no published answer for them, so no test holds them.

**Roofs.** The second solve finds B5 18 % too large in deflection and 13 % too high in stress, and a solid of our own (47,729 nodes, large deformation on) gives the same, so a warning there is true. The published 0.3024 is a linear
answer under a load that bends the roof by more than its thickness. B5's test, which is older than this check, asked for no warning at all, and for a while roofs had a limit of 20 % of their own so that it could stay as it was. **That was
wrong, and the test was changed on 2026-12-27:** it still holds the full weight to 0.3024 within the same 5 % and now asks for the warning "about 18 % too large", and it holds a tenth of the weight to 0.03024 within 5 % (−3.1 %) without a
warning. The limit of 20 % is gone; 10 % holds for every wall.

### Walls that are pushed together

A strip pushed with 2.4 times what buckles it, and a tube under far more outside pressure than it holds, said nothing, because they hardly bend. The stiffness that a push takes away is now looked at on the linear answer. When a perfect wall
would buckle under 1.25 times the loads, a warning says that it "buckles or nearly does", with no number, and names a Buckling study on the solid. The 1.25 were added after the first
runs. Without them the warning started at 1.00, 1.00, 1.21 and 1.08 of theory in the cases below: on the automatic mesh the round post holds 21 % too much (on 37,000 to 143,000 elements 0.5 to 1.1 % too little). A real wall is not perfect either.

| L9 | Reference | Theory | The warning starts at |
|---|---|---:|---:|
| Strip 100 × 20 × 1 mm, clamped at one end | Euler | 82.2 N | 0.80 |
| Plate 300 × 300 × 1 mm on simple supports, pushed on one edge | `4 π² D / b²`, Timoshenko and Gere, § 9.2 | 2410 N | 0.80 |
| Post 10 mm across, wall 0.5 mm, 400 mm long, clamped at one end | Euler | 520.7 N | 0.97 |
| Tube of radius 50 mm, wall 0.5 mm, 300 mm long, ends held round, pressure outside | von Mises, Timoshenko and Gere, § 11.5 | 0.3257 MPa | 0.86 |
| Box beam 50 × 50 × 0.5 mm, 300 mm long, clamped at one end, force across at the other | our own Buckling study on the solid, 111,637 elements | 734 N | 0.83 |

The box beam (L10) was added by the sixth round. It bends by more than a tenth of its wall, and for such a part only the second solve was looked at, which finds nothing until the side has buckled: the study was silent at 734 N and warned at 800 N.
Now the push is looked at as well wherever the second solve has nothing to say. By theory the side buckles between 400 N (`k = 4`, a plate held at its edges) and 1180 N (`k = 7.9` for one clamped all round, twice as long as wide, under the least stress there).

Tests hold each silent at 0.75 of the load and warned at 1.0, and the two studies of the review (200 N on the strip, 1 MPa on the tube with both ends clamped) warned.

**Against measurements it is late.** TN 3212 also gives tests (Table 5). At the pressures at which its magnesium domes 1 to 5 gave way, the study says that the deflection is 33, 29, 31, 18 and 20 % too small and that the wall gets softer. It says that the wall
gives way only from 1.2 to 1.7 times those pressures. The note's own theory is for perfect domes too.

### Time

The check takes the stiffness anew where that is quicker, stops where nothing more is to be learned, and runs on the automatic mesh when the study has a smaller element size of its own and the automatic mesh has less than a third of the elements.
The solve time that is shown now counts it.

| Solve time without and with the check | Elements | Without | With |
|---|---:|---:|---:|
| Automatic: cantilever, bracket, clamped plate, dome | 1,536 to 2,160 | 43, 48, 54, 67 ms | 65 to 77, 78 to 83, 77 to 89, 95 ms |
| Automatic: tube lying on its side, tube under outside pressure | 8,476 and 23,840 | 0.28 and 1.67 s | 0.51 to 0.53 and 1.55 to 2.70 s |
| Own size: bracket, plate, tube on its side, cantilever | 131,072 to 393,216 | 8.5, 4.2, 5.9, 18.2 s | 7.4 to 7.9, 4.3 to 4.4, 6.2 to 6.8, 16.0 to 16.8 s |

Before, the bracket with 163,840 elements took 33 s and the cantilever with 98,304 elements 15.7 instead of 5.5 s. The Mac did other work meanwhile, so single times are off by up to a tenth or two.

### The seventh round's cases without rounding

The numbers are now taken before the warning rounds them, and L4 has the 5 % of the others.

| Case | Deflection | Peak stress |
|---|---:|---:|
| L1 | −1.2, −1.9, −2.5 % | +1.3, +0.9, −1.5 % |
| L2 | −1.0 % | |
| L3 | −0.3, −0.2, −0.4 % | |
| L4 | +4.2 % | |
| L5 off the lowest solution; the first two lie between them | +0.7, +0.6, −0.5, −1.4 % | |
| L6 | −0.0, −0.1, −0.7, +0.0, +0.0, +0.2 % | |
| L7 | +0.1, −0.0 % | |

The rows of Table 9 of Report 737 and of Table 5 of Report 740, its stresses too, were read again from the pages themselves and are right.

### Smaller things

- "The safety factor is on the safe side" was also said when the stress read up to 5 % too low. It is now said only where neither the deflection nor the stress reads too low.
- A thick rib along a plate that is picked on its flat side was told of for its stress only. The study bends 63 times too much without that rib, and the warning now says so.
- Loads that give a deflection or a stress beyond 3 × 10³⁸ (such as 10³⁰⁰ Pa) are refused, and the message asks for a look at the size and unit of the loads. They gave a deflection of nought.
- The cases A1 to A15, the T-section, the angle and the ring ribs were run again through the application: as in the seventh round. `shell_cases_on_the_applications_own_mesh` also has the strip under 200 N and the higher dome pulled out by 0.2 thicknesses ("about 15 % too large").

### Known gaps of the eighth round

- **How much a pushed wall holds** is not said, and no warning is no promise: real thin domes and tubes buckle well below theory. Only a Buckling study on the solid gives a number, also for a perfect wall.
- After a wall has buckled nothing is said of where it goes.
- Only the largest deflection and the peak stress are compared, not every place.
