# Drop test: limits, references and results

Written on 2026-12-22 after the exploratory runs and **before** the validation runs. The limits
are not changed afterwards; a miss is reported as a miss.

- **Blind**: this case was never run with any version of the solver before the limits were written.
- **Seen**: the case (or its twin) was run while the code was being changed, so it shows
  consistency, not prediction.

Peak force and peak stress are the values the product reports: the largest mean over the averaging
window `W = 3V/(A c_L)` (V volume, A surface, c_L pressure-wave speed). `W` is a property of the
part and its material. It does not depend on the mesh.

## References

| Ref | Source | What was read |
|---|---|---|
| Bar | One-dimensional elastic wave theory (Graff, *Wave Motion in Elastic Solids*, 1975; the formulas are derived again here) | `σ = ρ c v`, contact time `2L/c`; area step: `F2 = ρ c v A1 (3 A2 − A1)/(A1 + A2)` after the echo from the step returns |
| Plastic bar | Rate-independent one-dimensional elastic-plastic wave theory with linear hardening (von Kármán/Taylor/Rakhmatulin), derived again here | `σ = σy + ρ c_p (v − σy/(ρ c))`, `c_p = √(E_t/ρ)`, `E_t = E H/(E + H)` |
| Hertz | Quasi-static Hertz impact, derived again here | `δ = (5 m v²/(4 k))^(2/5)`, `k = 4/3 E* √R`, `F = k δ^1.5`, contact time `2.9432 δ/v`, highest von Mises from the Hertz stress on the axis |
| FD | A separate finite-difference elastodynamics program (staggered grid, brick on a rigid floor) written for this work, read through the same window | peak force and stress |
| Beam | Timoshenko beam, simply supported, sudden uniform body force, mode sum | bending stress at mid-span |
| Bead (measured) | E. Falcon, C. Laroche, S. Fauve, C. Coste, *Eur. Phys. J. B* 5, 111–131 (1998), author's PDF at labo.msc.u-paris.fr/~falcon/EPJB98b/nbilles.pdf | 8 mm stainless bead, 2.05 g, on a force sensor; K = 9.858e9 N/m^1.5; drop 5.1 mm: 69 N, contact 35.5 µs; drop 3.1 mm: 51.8 N; scatter under 5 % |
| Tube (measured) | R. E. Glass, *Impact Testing and Analysis for Structural Code Benchmarking*, Sandia National Laboratories, OSTI 1973920, pp. 1153–1160 | 6061-T0 aluminium tube, OD 5.42 in, ID 3.58 in, length 45.00 in, 527 in/s onto an unyielding target, four tests; measured E 12.20e6 psi, yield 9196 psi, hardening modulus 2.87e5 psi |

### Assumed inputs

- **Bead**: the paper's contact stiffness `K` includes the give of the sensor. The run lumps all of
  it into the bead on a rigid floor (E 106.4 GPa, ν 0.3 assumed, density from the bead's mass). So
  the stiffness is an input from the paper, and the force and time are the prediction.
- **Tube**: ν 0.33 and density 2700 kg/m³ are assumed. The paper says the flat drops were within
  ±1° and about 0.4° as measured, so both a flat and a 0.2° drop (the paper's own 3-D analysis) are
  run. Friction 0.05 is the value the paper's authors used; they chose it to match the radial
  movement, so the hoop strain is not a fully independent check. The worker uses linear hardening
  with no strain-rate effect.

## Limits

| # | Case | Status | Quantity | Limit |
|---|---|---|---|---|
| 1 | Elastic bar 10×10×80 mm, ν 0, 2 m/s | seen | existing end-to-end test, unchanged | existing (5 %) |
| 2 | Stepped steel bar, 10×10×60 mm then twice the area for 60 mm, ν 0, 2 m/s | **blind** | mean floor force over the middle 60 % of the first plateau; of the second plateau | 5 % each |
| 3 | Elastic-plastic bar, aluminium 10×10×100 mm, σy 150 MPa, H 5 GPa, 35 m/s | **blind** | floor force; plastic strain behind the plastic front | 5 %; 7 % |
| 4 | Sphere R 10 mm, aluminium, 1 m/s | **blind** | force; contact time; largest approach; peak von Mises | 5 %; 5 %; 5 %; 15 % |
| 5 | Block 30×30×15 mm, aluminium, 3 m/s, against FD | **blind** | force; stress | 10 %; 15 % |
| 6 | Beam 160 mm span, 12×6 mm, aluminium, sudden body force | **blind** | mid-span bending stress at its peak; time of peak | 5 %; 5 % |
| 7 | Bead dropped 5.1 mm (measured) | seen | force; contact time | 5 %; 5 % |
| 8 | Bead dropped 3.1 mm (measured) | **blind** | force | 5 % |
| 9 | Aluminium tube, 30 ft (measured), flat and 0.2° | **blind** | rebound speed, peak deceleration (1 kHz filter), axial shortening, hoop and axial strain at 1 in and 3 in | each within two standard deviations of the four tests: 9.5 ± 0.6 ft/s, 3000 ± 800 g, 0.170 ± 0.044 in, 4900 ± 1860 µε, 4800 ± 2640 µε, −11500 ± 3020 µε, −12600 ± 5280 µε |
| 10 | Mesh study, flat block 30×30×15 mm: 6, 4, 3 mm | **blind** | spread (max − min)/mean of force; of stress | 15 %; 15 % |
| 11 | Mesh study, cylinder R 6 × 25 mm on its side, aluminium: 4, 3, 2 mm | **blind** | force; stress | 15 %; 15 % |
| 12 | Mesh study, 25 mm cube, edge rounded 3 mm, tilted 15°, aluminium: 5, 4, 3 mm | **blind** | force; stress | 15 %; 15 % |
| 13 | Mesh study, 25 mm cube with sharp edges, tilted 15° (edge) and on a corner, aluminium with yield 250 MPa and H 1.5 GPa: 6, 4, 3 mm | **blind** | force; stress is not claimed, a warning must appear on every mesh | 15 %; warning |
| 14 | Mesh study, U-bracket 60×20×30 mm, 4 mm walls, 4 mm inside fillets, dropped flat on its base at 3 m/s, aluminium: 4, 3, 2 mm | **blind** | force; stress | 15 %; 15 % |
| 15 | No hidden miss: every run in 10–14 whose force or stress is more than 15 % from the finest mesh | **blind** | carries a warning about its mesh, contact or stress peak | every run |

How the tube numbers are read (fixed before the run): rebound speed is the slope of the mean
surface displacement over 2–3 ms; deceleration is floor force over weight through a one-pass
4-pole 1 kHz Butterworth filter (the paper gives the frequency and type, not the order); strains
are straight-line fits of the outer-surface displacement within ±6 mm of 1 in and 3 in from the
struck end, averaged over the frames from 2 to 3 ms; shortening is the change of the mean distance
between the end faces over the same frames. Element size 12 mm (two quadratic elements through
the wall).

Changed before any tube result was seen: the first tube run was stopped after 13 minutes without
output, because the mesh of its 1.1 m long, 9 mm wide surface facets held a few 0.3 mm elements
and the time step was 2 ns. The tube is now described with facets of ordinary shape (24 around,
48 along). The limits and the readings are as above.

## Round 2 (written after round 1, before its runs)

Round 1 showed two real faults: the force of a corner that yields still followed the mesh (case
13, 42 %; 32 % when simulated until it stopped), and the peak stress of a ball read 15 % high on
a coarse mesh (case 4). The elements at a corner are now half as large and those at a ball three
quarters as large. Both cases have now been seen, so they are repeated and two new blind ones are
added. The limits are the same as before.

| # | Case | Status | Quantity | Limit |
|---|---|---|---|---|
| 16 | Steel ball R 7 mm (E 200 GPa, ν 0.3, 7850 kg/m³), 3 m/s, mesh 2.2 mm | **blind** | force; contact time from straight lines through the flanks of `F^(2/3)`; approach; peak von Mises | 5 %; 5 %; 5 %; 15 % |
| 17 | Mesh study, 30×20×15 mm steel block on a corner, floor normal (0.6, 0.3, 0.74), yield 350 MPa, H 2 GPa, 3 m/s, 500 µs: 6, 4.5, 3 mm | **blind** | spread of the force; a warning on the stress | 15 %; warning |
| 4, 7, 8, 13 (corner, 400 µs) | repeated | seen | as before | as before |


## Round 3 (written on 2026-12-23 after a review of the code, before its runs)

Correction first. Round 2 had already been run when this round was started: on 2026-12-22, once,
under the limits above and with the solver of that time. Its results are recorded below as the
blind ones. Any later run of cases 16 and 17 is **seen**.

The review found faults that no case had shown. They were fixed before round 3 (see "What the
review changed"). Three blind cases are added for them. The limits are the usual ones.

| # | Case | Status | Quantity | Limit |
|---|---|---|---|---|
| 18 | Steel cylinder R 8 × 20 mm on its side, 1.5 m/s, mesh 4 and 2.5 mm, landing on a corner line of its tessellation and on a flat facet of it | **blind** | facet against corner line: force; stress. Both against the highest von Mises of a Hertz line contact under the run's own peak force | 3 %; 10 %; 15 % |
| 19 | Titanium ball R 12 mm (E 110 GPa, ν 0.34, 4500 kg/m³), 2 m/s, mesh 5 mm, landing on a facet, floor tilted | **blind** | force; contact time (flanks); approach; peak von Mises, against Hertz | 5 %; 5 %; 5 %; 15 % |
| 20 | Steel block 40×20×10 mm flat, 4 m/s, zero clearance, mesh 5, 3.5, 2.5 mm, against FD | **blind** | force; stress; an answer outside its limit must carry a warning | 10 %; 15 % |

## Round 4 (written on 2026-12-23 after a second, independent review, before its runs)

The second review read the code and found three ways to a wrong number without a warning: a thin
plate that lands flat, a second place that touches the floor, and a second blow. It gave the plate
as 1033 kN against `ρ c v A` = 1222 kN, so that plate is **seen**. The cases below marked blind were
never run with any version. The limits are the usual ones; the new kind of limit is what a warning
has to say.

New references: **Plane wave**, `F = ρ c_L v A` until the echo returns from the top after `2t/c_L`,
exact for a plate away from its edges. **FD** as before, read through the same window; it includes
what the edges take off. A **dumb-bell** of two equal balls on a thin bar lands as two separate balls:
twice the force of one Hertz impact, and the stress of one.

| # | Case | Status | Quantity | Limit |
|---|---|---|---|---|
| 21 | Aluminium plate 80×50×3 mm, flat, 3 m/s, automatic mesh, 20 µs and 2 ms, against FD | **blind** | force; or, when it is farther off, a warning that says the force reads low and gives a range that holds the FD value | 5 %; warning |
| 22 | Steel plate 100×60×2 mm, flat, 4.4287 m/s, automatic mesh, 20 µs and 2 ms, against FD | seen | as 21 | as 21 |
| 23 | Steel dumb-bell, balls R 8 mm with centres 24 mm apart, bar R 2 mm, axis level, 2 m/s, mesh 3 mm | **blind** | force; peak von Mises; both against Hertz | 5 %; 15 % |
| 24 | Mesh study, aluminium shaft R 8 × 40 mm on its side with a groove of R 5 over the middle 8 mm, 2 m/s: 4, 3, 2.5 mm | **blind** | spread of the force; line-contact warning on every run | 15 %; warning |
| 25 | Mesh study, steel block 30×20×10 mm on four sharp pyramid feet 5 mm high, 2 m/s: 5, 4, 3 mm | **blind** | spread of the force; corner warning on every run | 15 %; warning |
| 26 | Aluminium cylinder R 8 × 30 mm, axis tilted 3° from level, 2 m/s, 400 µs: 4 and 2.5 mm, against the same with 0.4 mm elements all along its side | **blind** | a warning that the peak comes from a place that was not refined, on every run whose force or stress is more than 15 % off | warning |
| 27 | The same cylinder tilted 30°, 40 µs: it lands on its rim only | **blind** | no such warning | none |
| 28 | Case 4's ball over 80 µs: rebound speed told by the result, against `∫F dt/m − v` from the frames | seen | rebound speed | 2 % |
| 29 | Every run that is told to be shortened to X (a 520 µs ball; a long roller; caps): run again with X | seen | the same advice does not come back | none |
| 30 | Steel block 40×40×20 mm on one middle pad 6×6 mm, 3 mm high, 2 m/s, 100 µs: automatic, 1 and 0.75 mm mesh | **blind** | force and stress against the finest; a run farther off than this has a warning | 15 %; warning |

### Round 4, second part (written after the first part had run, before its own runs)

Case 26 did not test what it was meant to: at 3° and 2 m/s the far end needs longer than 400 µs to
come down, so there was no second blow. And case 30 missed, with a peak stress at the sharp inner
corner between pad and block. Two warnings were added: the part still moves toward the floor when
the time ends, and the peak stress is at a sharp inner corner.

| # | Case | Status | Quantity | Limit |
|---|---|---|---|---|
| 26b | Case 26 over 1000 µs | **blind** | as 26 | as 26 |
| 26c | Case 26 again over its 400 µs, 4 mm | seen | a warning that the part still moves toward the floor | warning |
| 30b | Case 30 again, automatic mesh | seen | as 30 | as 30 |
| 31 | Mesh study, aluminium L-bracket 40×15×40 mm, walls 5 mm, sharp inner corner, landing flat on its foot at 2.5 m/s, 40 µs: 5, 3.5 and 2.5 mm | **blind** | force spread; a run whose stress is more than 15 % from the finest has a warning on the stress | 15 %; warning |

## Round 5 (written on 2026-12-23 after a third review, before its runs and before the code changed)

The review asked for warnings that read the mesh the run really had, for landings that are almost level,
and for advice that cannot cut off a peak. Reproduced first, with the binary of round 4 (sha256
fd6fd472…): the plate of case 22 tilted by 1e-5 rad read 898 kN instead of 1186 kN, with a warning that
the force "reads high"; tilted by 1e-3 rad it got the same words. Those two are **seen**.

New references. **Swept plane wave**: every part of a flat that comes down at the time `t_i = h_i/v` (`h_i`
its height over the lowest one) pushes with `ρ c_L v` from `t_i` until `t_i + 2t/c_L`; the force is the
largest mean of the sum over the window. It holds while the line of contact runs faster than the waves,
`v/θ > c_L`. **FD with a gap**: the finite-difference program with a floor that starts `θx` below each column.

| # | Case | Status | Quantity | Limit |
|---|---|---|---|---|
| 32 | Plate of case 22, 20 µs, tilted about its short side by 1e-5 and 1e-3 rad, against FD with a gap | seen | force; or a warning that names the right direction or no direction | 5 %; warning |
| 33 | Aluminium plate 80×50×3 mm, 3 m/s, automatic mesh, 20 µs, tilted by 2e-5 and 3e-4 rad, against FD with a gap | **blind** | as 32 | as 32 |
| 34 | Steel cylinder R 6 × 24 mm on its side, 2 m/s, mesh 3 mm, 60 µs, tilted along its axis by 0, 1e-5 and 1e-3 rad | **blind** | force at 1e-5 against 0; at 1e-3 against the same with a mesh of 1.5 mm, or a warning about the force | 3 %; 5 %, warning |
| 35 | Steel ball R 9 mm, 2.5 m/s, mesh 3 mm, simulated for 1.4 contact times and for four longer times up to the caps, against Hertz | **blind** | a run whose force is more than 5 % or whose stress is more than 15 % off has a warning about its contact, not only about its spread | every run |
| 36 | The advice of every contact warning, followed: a ball whose run is too long (shorten; refine the face around the contact), a ball without its CAD shape (refine), a short roller R 5 × 3 mm (refine for the stress) | **blind** | the warning goes, or comes back with other numbers that are true of the new mesh. Once it is gone: force; stress | 5 %; 15 % |
| 37 | A foot 40×20×1.5 mm with an upright and an overhanging arm, steel, 2 m/s, 2 ms, whose highest stress is a late bending peak | **blind** | the advice to shorten is not given, or the shortened run keeps the peak stress; a run that ends on the way to that peak has a warning that says so | 5 %; warning |
| 38 | Parts at the default mesh and 2 ms, 1 m drop, yield strength above the stress: cube 25 mm, bracket of case 14, block 100×60×40, ball 100 mm | seen | number of warnings, unless the number is more than its usual limit off | 0 |
| 39 | A run of 130 000 or more elements told to stop | seen | time until it does | 1 s |
| 2–31 | All earlier cases, with the final binary | seen | as before | as before |

## Round 6 (written on 2026-12-24, before its blind runs, with the code frozen)

A grading of the product found two readings at its default settings that were off: a slender bar with
ν = 0 had a peak stress 35 % above `ρ c v` with no word of it, and the force of thin plates over a long run
read 16 to 18 % low with a warning.

What was found. The bar's error is noise that the front of the wave leaves behind it on a coarse mesh.
It is only there when ν is close to 0. With ν 0.3 the stress in a square bar really does reach about 1.5
times `ρ c v`, on its axis and a little behind the front, where the sides swing inward; the finite-difference
program shows the same, so `ρ c v` is not the reference for the peak stress of an ordinary metal bar.

What changed. The first blow of a thin wall that lands level is solved again on a finer mesh and gives
the peak force; a warning gives its stress where that is more than 10 % from the stress of the whole run. A
straight bar with ν up to 0.2 whose stress is more than 10 % above what its wave can give gets a
warning with the value.

All cases run as a person gets them: 1 m drop (4.429 m/s) unless said, floor 0.5 mm below, friction 0.2,
automatic mesh, 2 ms, 20 frames, elastic. FD is the finite-difference program with friction 0.2, on
the finer of two grids. With friction the elastic stress at the sharp rim of the face on the floor has no
finite value (each halving of the grid adds 20 to 25 %), so the FD stress leaves out 1 to 1.5 mm
next to the sides for bars.

| # | Case | Status | Reference | Quantity | Limit |
|---|---|---|---|---|---|
| 40 | Steel bar 10×10×80 mm, ν 0 | seen | wave: 17.55 kN, 175.5 MPa | force; stress, or a warning that names a value | 10 %; 15 % |
| 41 | The same, ν 0.3 | seen | FD: 18.57 kN, 275.6 MPa | force; stress, no warning about it | 10 %; 15 % |
| 42 | Aluminium bar 15×15×120 mm, ν 0.33 | **blind** | FD: 14.68 kN, 96.7 MPa | as 41 | as 41 |
| 43 | Glass bar 8×8×60 mm, E 70 GPa, ν 0.2, 2500 kg/m³ | **blind** | FD: 3.85 kN, 84.0 MPa | as 41 | as 41 |
| 44 | Cork-like bar 20×20×150 mm, E 20 MPa, ν 0, 200 kg/m³ | **blind** | wave: 112.0 N, 0.280 MPa | as 40 | as 40 |
| 45 | Aluminium plate 80×50×3 mm, 3 m/s | seen | FD: 198.7 kN | force; the warning about the stress names the right direction | 5 %; direction |
| 46 | Steel plate 100×60×2 mm | seen | FD: 1220 kN | as 45 | as 45 |
| 47 | ABS plate 120×80×2.5 mm, E 2.3 GPa, ν 0.35, 1050 kg/m³ | **blind** | FD: 83.20 kN, 6.52 MPa | as 45 | as 45 |
| 48 | Steel tile 60×60×4 mm, 1.5 m drop along X, so it stands in the design | **blind** | FD: 888.3 kN, 207 MPa | as 45 | as 45 |
| 49 | Aluminium tray 60×40×20 mm, open on top, walls and bottom 2 mm | **blind** | its own run of 30 µs from the floor with 0.8 mm elements | force; stress, or a warning that names a value | 5 %; 15 % |
| 50 | Tile of case 48 along Z, starting on the floor | **blind** | FD as 48 | as 45 | as 45 |
| 51 | Steel strip 10×30×200 mm on its end | **blind** | FD: 55.29 kN, 257.7 MPa | as 41 | as 41 |

Cases that the change cannot reach (thick blocks, rounded and tilted contacts, plates followed for 20 µs) are run
with the solver before and after it and must give the same numbers.

## Round 7 (written on 2026-12-25, before its blind runs, with the code frozen)

A second grading found that the force of a thin plate was right but its peak stress and safety factor, at every
default, about twice too high, and that the tray had no good value at all. It also found a warning that called a real
stress in a squat glass block "noise" and asked for the mesh size already in use.

What changed. The landing of a thin wall is solved first, on a finer mesh of its own, and the study's mesh goes on from
its end. Force, stress, safety factor, history and frames are all of that one run, so there is no second value to give.
Beside the sharp rim of a face that friction holds on the floor, where the elastic stress has no finite value, a strip
of a quarter of the wall is left out of the peak stress, and a note gives its width and what the mesh has there. The
warning about noise in a bar is given only where the mesh is coarser than the size it asks for.

All cases as a person gets them: 1 m drop (4.429 m/s) unless said, floor 0.5 mm below, friction 0.2, automatic mesh, 2 ms,
20 frames, elastic. The references are finite-difference solutions with friction 0.2, the same averaging window and the
same strip left out. Those of trays are from a program written for this round (brick cells, solid or empty), 12 to 24
cells through the walls, with the stress carried on to the surface of the bottom.

| # | Case | Status | Reference | Limit |
|---|---|---|---|---|
| 45 to 48, 50 | The plates and the tile of round 6 | seen | 199.2 kN, 38.7 MPa; 1220 kN, 165 MPa; 83.2 kN, 6.46 MPa; 888 kN, 205 MPa (twice) | force 5 %; stress 15 % |
| 49 | The aluminium tray of round 6 | seen | 176.2 kN, 204 MPa | as above |
| 52 | Aluminium plate 40×30×1.5 mm | seen | 88.2 kN, 57.1 MPa | as above |
| 53 | Aluminium plate 150×75×3 mm | seen | plane wave 834 kN; 57.5 MPa | as above |
| 54 | Circuit board 100×80×1.6 mm, E 18 GPa, ν 0.15, 1850 kg/m³ | seen | plane wave 210 kN; 24.7 MPa | as above |
| 55 | Aluminium plate 200×150×2 mm | seen | plane wave 2223 kN; 58.0 MPa | as above |
| 56 | Glass block 30×30×15 mm | seen | 54.9 kN, 61.9 MPa | force 10 %; stress 15 %; no warning |
| 57 | Block 40×20×10 mm, E 110 GPa, ν 0.2, 7200 kg/m³ | seen | 104.0 kN, 128.5 MPa | as 56 |
| 58 | Aluminium tray 36×30×14 mm, walls 2 mm | seen | 78.9 kN, 222 MPa | force 5 %; stress 15 % |
| 59 | ABS tray 30×24×10 mm, walls 2.5 mm, 0.5 ms | seen | 6.11 kN, 21.6 MPa | as above |
| 60 | Glass plate 40×30×2 mm | **blind** | 74.0 kN, 57.0 MPa | as above |
| 61 | Polycarbonate lid 140×100×3 mm, E 2.4 GPa, ν 0.37, 1200 kg/m³ | **blind** | 138.8 kN, 7.08 MPa | as above |
| 62 | Steel plate 120×80×1.5 mm | **blind** | 1955 kN, 162 MPa | as above |
| 63 | Aluminium plate 300×200×3 mm | **blind** | 4454 kN, 56.5 MPa | as above |
| 64 | Glass block 50×25×12 mm | **blind** | 77.4 kN, 60.3 MPa | force 10 %; stress 15 % |
| 65 | Aluminium tray 120×80×40 mm, walls 2 mm | **blind** | 709 kN, 183.5 MPa | force 5 %; stress 15 % |
| 66 | ABS tray 100×60×25 mm, walls 2.5 mm | **blind** | 51.8 kN, 20.9 MPa | as above |

## What the review changed (before round 3)

| Fault found by reading or probing | Effect | Change |
|---|---|---|
| A rounded surface that lands on a flat facet of its tessellation was taken for a flat face | No fine mesh at the contact, stress about a third low, no warning | The CAD shape of the face decides; an unknown curved face is named in a warning |
| The averaging window moved by whole time steps, and the blow of a part that starts on the floor was left out | A 2 mm plate that starts on the floor read 14 % low | The window is exact and may start or end anywhere in a step; the first blow counts |
| The doubts about a stress peak were judged for the assembly's highest peak only | Another body's peak could be in doubt without a word | Spread, spike, corner and line warnings for each body, by name |
| One window for bodies of very different size | The large body's peak follows the small body's window | A warning when they differ by more than 1.5 times |
| Only the number of time steps was capped | A run could take hours or fill the memory | Caps on element updates (2e10) and memory (4 GB), checked before the run, with the duration that would fit |

## What the second review changed (round 4)

The three faults that hid a wrong number were first reproduced by runs of the old code. "Yes" without a
number means confirmed by reading the code, with a test since.

| Fault | Reproduced | Change |
|---|---|---|
| A thin plate that lands flat reads low without a warning | Yes: 1027 kN against 1222 kN of a plane wave and 1226 kN of FD (−16 %) | Two quadratic elements through the wall where a run can afford them; else, and always with linear elements, a warning with the range the force lies in |
| Only one contact place per body gets a fine mesh | Yes: case 23 +7.2 %, no warning; case 25 read 7.9 to 8.5 kN where the refined feet give 2.9 to 3.0 kN | Every place that lands first or within reach of the blow gets its mesh and its warnings |
| Second blows are never refined | Yes: case 26, no word of it | Contact outside the first places is followed; a warning when the peak force (more than 10 % of it) or stress comes from there |
| Quadratic elements for old studies, untold | Yes | A note with every result on quadratic elements |
| "Shorten the duration to X" does not help | Yes: the limit was printed without its margin, so the warning came back; for a long roller no duration helps | The advice holds with 1 % to spare and allows for both caps; a line too long for any duration gets other advice |
| The cost cap leaves out the closing of averaging blocks | Partly: up to 9 % of the time on a thin plate | The stress is worked out only where it could exceed the peak so far (results identical bit for bit): 0.89 → 0.81 µs per element and increment for the plate, so the cap needs no extra term. The cap applied during a run is 1.1 times the one before it, not 2 |
| The energy balance closes by construction | Yes: the floor took 13 % (short run, fine) and 28 % (long run, coarse) of a plate's impact energy | A note gives the rebound speed and the energy the floor took. The balance is no longer presented as evidence |
| "Momentary" stress is a mean over `W/8` | Yes | The text says so |
| Full stable step leaves 0.7 % | Yes, by the count below | A `dt_scale` above 0.95 is taken as 0.95 |
| Gravity of the study ignored when the landing speed is estimated | Yes | The study's own gravity is used |
| Spread warning for nearly every assembly | Yes | One warning that names the bodies |
| A small flat pad has neither mesh nor warning | Yes | Four elements across it, or a warning |
| (Found while testing) A run that ends before the part has turned round says nothing | Yes: case 26 at 400 µs | A warning that another blow follows |
| (Found while testing) The peak at a sharp inner corner grows with a finer mesh, and nothing says so | Yes: case 30, 17 % low | A warning when the peak lies at a sharp inner corner |
| (Found while testing) A flat face whose facets do not share vertices was called a curved surface | Yes: a false warning, and a slightly different mesh (30 × 30 × 4 mm box: 90.9 MPa then, 87.4 MPa now, 80.0 kN both times) | Coincident vertices are joined first, as the mesher does |
| (Found while testing) The advice to shorten a run could cut off the peak | Yes | It is not given when the peak would fall outside the shorter run |

The bound on the stable time step was checked and not changed: on 3000 random, sliver and bent
quadratic elements with ν 0, 0.3 and 0.45 the estimated highest frequency was never below the true
one (smallest ratio 1.0072).

The cap on element updates was first 1e10. That would have refused the last run of a convergence
study of a 25 mm cube with default settings (1.3e10), so it is 2e10. No result depends on it.

After round 3, one more change: the peak stress of a rounded surface that touches along a line is
now always given with a warning (see case 18).

## Results

**Bold** is a miss. Differences are result against reference.

### Round 1 (blind, 2026-12-22)

| # | Result | |
|---|---|---|
| 2 | first plateau +0.0 %, second −0.2 % | ok |
| 3 | force −1.7 %, plastic strain −0.2 % | ok |
| 4 | force +1.0 %, approach −0.4 %; contact time **−7.5 %** (read where the force passes a threshold); peak stress **+15.3 %**, no warning on the stress | **miss** |
| 5 | 3 mm: force −1 %, stress +7 %; 4 mm: −1 %, +5 %; 6 mm: −6 %, **+20 %** (warned: elements disagree by 58 %). FD: 41.8 kN, 61.1 MPa | **miss at 6 mm** |
| 6 | stress +3.8 %; time of the peak **+5.5 %** | **miss** |
| 7 | force +1.7 %; contact time **−10.6 %** | **miss** |
| 8 | force +0.8 % | ok |
| 9 flat | rebound **11.09 ft/s**; 2652 g; shortening 0.136 in; hoop 4024 and 5230 µε; axial −10504 and −10209 µε | **rebound misses**, rest ok |
| 9, 0.2° | rebound **10.92 ft/s**; 2723 g; 0.135 in; hoop 4289 and 5265 µε; axial −13058 and −10564 µε | **rebound misses**, rest ok |
| 10 | force 5 %, stress 13 % | ok |
| 11 | force 0.9 %; stress **22.5 %**, all three warned | **miss** |
| 12 | force 0.4 %; stress **17.8 %**, all three warned | **miss** |
| 13 | edge: force 1.7 %; corner: force **41.6 %**; warnings on all six | **corner misses** |
| 14 | force 6.7 %, stress 14.0 % | ok |
| 15 | every run more than 15 % from its finest mesh had a warning | ok |

### Round 2 (blind, 2026-12-22; repeats seen)

| # | Result | |
|---|---|---|
| 16 | force +2.4 %, contact time −0.4 %, approach −0.1 %, peak stress +10.3 % | ok |
| 17 | force 3.2 %; warned on all three (the stress spreads 21.7 %, which is not claimed) | ok |
| 4 | +1.5 %, −0.7 %, −0.5 %, +7.1 % | ok |
| 7 | force +1.6 %; contact time **−8.3 %** | **miss** |
| 8 | force +0.8 % | ok |
| 13, corner, 400 µs | force 2.9 %; warned on all three | ok |

A reading changed between the rounds. In round 1 the contact time ran from the first to the last
moment above a force threshold, which cuts the slow start and end. Cases 16, 19 and the repeat of 4
use straight lines through the flanks of `F^(2/3)`, and round 2 said so before its runs. Case 7
keeps its first reading; by the flanks it would be 34.2 µs, −3.6 %.

### Round 3 (blind, 2026-12-23)

| # | Result | |
|---|---|---|
| 18, 4 mm | force, facet against line −0.4 %; stress on the line +2.5 % against Hertz; stress on the facet **+22.1 %** against Hertz and **+18.9 %** against the line, **without a warning** | **miss, and a hidden one** |
| 18, 2.5 mm | force −0.3 %; stress +1.9 % and −0.5 % against Hertz, −2.5 % against each other | ok |
| 19 | force +1.9 %, contact time −0.3 %, approach −0.1 %, peak stress +10.0 % | ok |
| 20 | 5 mm: force −4.0 %, stress +3.4 %; 3.5 mm: −1.4 %, −1.2 %; 2.5 mm: −0.3 %, −0.5 %. FD: 140.4 kN, 184.3 MPa | ok |

Case 18 is the failure this work most wanted to avoid. The elements along a line contact are sized
for the force, about one across the strip. The stress would need several, which a run cannot afford
along a whole line. Here they happened to agree on a wrong stress. The worker now warns about every such
stress, whatever the elements say. The rule was made after seeing the case, so the repeat below is
no blind proof of it.

### Round 4 (2026-12-23)

| # | Old code | New code | |
|---|---|---|---|
| 21, 20 µs | not run | 192.4 kN; FD 200.4 (0.2 mm grid) and 199.1 kN (0.1 mm): −4.0 % and −3.4 % | ok |
| 21, 2 ms | not run | 165.4 kN, −17 %, warned: "between 165 kN and 201 kN", which holds the FD value | ok |
| 22, 20 µs | not run | 1186 kN; FD 1237.8 and 1225.6 kN: −4.2 % and −3.2 % | ok |
| 22, 2 ms | 1027 kN, −16 %, no warning about the force | the same force, warned: "between 1027 kN and 1222 kN" (a plane wave; the finer FD grid gives 1226 and falls with the grid) | **miss**: the range ends 0.3 % below the FD value. (First recorded as ok; corrected in round 5) |
| 23 | force **+7.2 %**, no warning; stress +9.5 % | force +3.3 %, stress +6.5 % | ok |
| 24 | force spread not judged | force 0.4 %; line warning on all three | ok |
| 25 | 8.5, 8.3, 7.9 kN: 7 % apart and **2.7 times too high**; no corner warning, but one that a sharp edge reads high | 2.89, 2.97, 2.98 kN: 3.0 %; corner warning on all three | ok |
| 26, 400 µs | 0.697 and 0.692 kN, nothing said | **no second blow in this time**; the part still fell at 0.78 m/s when the run ended, and the first version of round 4 did not say so | **case badly chosen**; the gap it showed is now warned about |
| 27 | no such warning | the warning **came**: "from another place", 34 µs after the first touch | **miss** |
| 28 | not told | 1.000 m/s told, 1.016 from the frames: −1.5 % | ok |
| 29 | the advice came back | ball 520 → 416 µs: it does not come back. The long roller (120 mm, R 2) gets no such advice, as no duration helps | ok |
| 30 | not run | automatic: force +0.5 %, stress **−17.0 %** against 0.75 mm, **without a warning**; 1 mm: +0.1 %, −8.5 % | **miss, and a hidden one** |

Case 27: the cylinder lands on a point of its rim, and the contact then runs along the rim, beyond the
finer elements. The peaks there do depend on the mesh: with 1.5 mm elements the force is 5 % lower and
the stress 55 % higher. So the warning belongs there, but "another place" was wrong. It now says
"outside the place that struck first … the part struck again there, or its contact spread".

Case 30: the peak stress is at the sharp inner corner between pad and block, where theory has no finite
stress. The elements around it agreed to within 20 %, so nothing was said. The same holds for any
part with such a corner. The worker now looks at the CAD shape for one beside the peak.

### Round 4, second part

| # | Result | |
|---|---|---|
| 26b | The far end lands 0.46 ms after the first touch, 2.4 times as hard. 4 mm: force −10.7 %, stress −11.4 % against 0.4 mm along the side; 2.5 mm: +1.5 %, +11.8 %. Both warned that the peak comes from outside the first place | ok |
| 26c | "still moving toward the floor at 0.783 m/s … another blow follows" | ok |
| 30b | as before, now with the inner-corner warning | ok |
| 31 | force 0.8 %; stress +4.4 % and +3.1 % against the finest | ok |

### All repeated with the final solver (seen, 2026-12-23)

Cases 2 to 8, 10 to 14 and 16 to 20 were run again after the last change that can affect a result.

| # | Result | |
|---|---|---|
| 2 | +0.0 %, −0.2 % | ok |
| 3 | force −1.7 %, plastic strain −0.2 % | ok |
| 4 | force +1.5 %, contact time −0.7 %, approach −0.5 %, peak stress +7.1 % | ok |
| 5 | 3 mm: −1 %, +7 %; 4 mm: −1 %, +5 %; 6 mm: −6 %, **+20 %** (warned) | **miss at 6 mm** |
| 6 | stress +2.3 % (its feet have finer elements now); time of the peak **+5.5 %** | **miss** |
| 7 | force +1.6 %; contact time **−8.3 %** | **miss** |
| 8 | force +0.8 % | ok |
| 10 | force 5 %, stress 13 % | ok |
| 11 | force 1.0 %; stress **22.5 %**, all warned | **miss** |
| 12 | force 0.4 %; stress **17.8 %**, all warned | **miss** |
| 13 | edge: force 1.7 %; corner: force 12.3 % as first defined, 2.9 % over 400 µs; all warned | ok |
| 14 | force 1.8 %, stress 5.0 % (two elements through the walls now; 6.5 % and 14.0 % before round 4) | ok |
| 15 | every run more than 15 % from its finest mesh has a warning | ok |
| 16 | +2.4 %, −0.4 %, −0.1 %, +10.3 % | ok |
| 17 | force 3.2 %, all warned | ok |
| 18 | as in round 3; stress still **+22.1 %** on the 4 mm facet, now with the line warning, as on all four runs | **miss, warned** |
| 19 | +1.9 %, −0.3 %, −0.1 %, +10.0 % | ok |
| 20 | as in round 3 | ok |

Case 9, the tube, was **not** run again (two runs of 8 minutes). It lands on a flat face or a
corner of a flat face; the corner's elements and the averaging window have changed since, the
elements in its walls and its yielding have not. Its results above are from the solver of
2026-12-22.

Case 1, the existing end-to-end test of the elastic bar, passes unchanged.

### Round 5 (2026-12-23)

Which binary made which numbers: see "Binaries" below.

| # | Result | |
|---|---|---|
| 32 | 1e-5 rad: 1124 kN, FD 1204 (−6.6 %), told; 1e-3 rad: 33.4 kN, FD 36.7 (−9.0 %), told. The warning gives the angle and "exactly level" as the worst case | ok |
| 33 | 2e-5 rad: 174.1 kN, FD 188.6 (−7.7 %), told; 3e-4 rad: 20.0 kN, FD 20.4 (−2.1 %), told | ok |
| 34 | 1e-5 against 0: 0.0 % (12.86 kN); 1e-3 against the finer mesh: +0.3 % | ok |
| 35 | 1.4 contact times: force +2.6 %, stress +6.4 %, no contact warning; 6: the same; 15: +2.3 %, +13.5 %, warned; 40: +5.0 %, −0.7 %, warned; 100: +0.2 %, −2.9 %, warned | ok |
| 36, ball, shorten | 0.600 → 0.432 ms as told: the warning goes; force +2.6 %, stress +6.4 % against Hertz | ok |
| 36, ball, refine | the advised mesh on the ball's only face needed 1.2e11 element updates and was **refused** by the cap | **miss** |
| 36, ball without CAD shape | with the advised mesh around the contact the warning went, but force **−12.4 %** and stress **+120 %** against Hertz, **without a contact warning** | **miss, and a hidden one** |
| 36, roller | the advised 0.056 mm on a strip divided from the face: the warning goes; against the run before it force −0.3 %, stress +8.7 % | ok |
| 37 | 2 ms: 45.2 kN, 988 MPa. The advice is to refine, not to shorten. 0.5, 0.3 and 0.1 ms: 318, 373 and 285 MPa, each with a warning that the part still presses, that another blow follows or that the stress may still rise | ok |
| 38 | no warning on all four, two to four notes | ok |
| 39 | 416 509 elements, stopped while solving: 0.03 s, with the first delivery's worker as well. The app cancels by closing the worker's input, and a watcher then ends the process at once. The check inside the solver, which the review read, now goes by time (every 0.2 s) instead of every 64 increments; only the progress shown depends on it | ok |

Case 36, refine: the text now offers to refine only where a shorter run does not help, and says to divide
the face first. Case 36 without the shape: the mesh follows the flat facets sent for the surface, so a
finer mesh settles on the values of a body with facets. The worker now measures the facets beside the
contact and warns while they are wider than half the half width of the patch. That limit was chosen after
these runs (steel ball R 9 mm, 2.5 m/s, half width 0.55 mm, 0.165 mm elements), so they are **seen**:

| Facets at the contact | Force | Stress | Facet warning |
|---|---|---|---|
| 1.2 mm | −13.4 % | +134.7 % | yes |
| 0.6 mm | +2.1 % | +31.1 % | yes |
| 0.4 mm | −0.6 % | +20.1 % | yes |
| 0.25 mm | +1.0 % | +7.7 % | no |

The new advice, followed from 1.2 mm facets and with the automatic mesh: "24 times smaller" (+1.7 %,
+20.9 %, warned again), "2 times smaller" (+2.0 %, +4.9 %, no contact warning). The first wording gave
the tolerance in millimetres and never ended, because it asked for less than the smallest one allowed.

**Line contacts.** The finer roller of case 36 has 1779 MPa at its square ends, 1.58 times Hertz's line stress
(1128 MPa), and 1165 MPa half way between them. So "against Hertz" in case 18 holds along the line only,
and the older text "within a quarter" was wrong for the ends. The warning now names them.

**Range of case 22.** FD gives 1240.8, 1225.6, 1221.3 and 1219.4 kN with a grid of 0.2, 0.1, 0.067 and 0.05 mm.
It falls below `ρ c v A` = 1222 kN, which no elastic plate can exceed because its edges only relieve the
pressure. The range is therefore right by theory and stays. The case stays a miss, as it was written
against the 0.1 mm value.

**Stress of a thin plate.** FD gives 42.5 MPa for the plate of case 21 (0.1 and 0.05 mm grid) and 179.4, 179.6 and
175.5 MPa for that of case 22 (0.1, 0.067 and 0.05 mm). The worker reads 52.1 MPa (**+22.5 %**) and 209.6 MPa (**+16.8 %**)
with two elements through the plate, 43.6 MPa (+2.7 %) on case 21 with three and 42.3 MPa with four. No limit
had been set for it. A warning now comes with fewer than three elements.

**Spikes.** The mean over an eighth of the window was above the peak by 23 % on the cube, 14 % on the block,
35 % on the plate and 52 to 92 % on a thin box, all landing flat and level. It is always there, so it is a
note, unless it alone passes yield.

**All earlier cases repeated on the final solver.** Numbers are those of round 4 to the digits given there, except
for the tube and the strain of case 3, whose record above (−0.2 %) was still that of round 3. Bold is a miss.

| # | Result | |
|---|---|---|
| 2 | +0.0 %, −0.2 % | ok |
| 3 | force −1.7 %, plastic strain 0.0 % | ok |
| 4 | +1.5 %, −0.7 %, −0.5 %, +7.1 % | ok |
| 5, 10 | 3 mm: −1 %, +7 %; 4 mm: −1 %, +5 %; 6 mm: −6 %, **+20 %** (warned) | **miss at 6 mm** |
| 6 | stress +2.3 %; time of the peak **+5.5 %** | **miss** |
| 7 | force +1.6 %; contact time **−8.3 %** | **miss** |
| 8 | force +0.8 % | ok |
| 9, flat | rebound **11.09 ft/s**; 2655 g; 0.136 in; hoop 4039 and 5244 µε; axial −10465 and −10191 µε | **rebound misses**, rest ok |
| 9, 0.2° | rebound **10.92 ft/s**; 2724 g; 0.136 in; hoop 4302 and 5282 µε; axial −13807 and −9537 µε | **rebound misses**, rest ok |
| 11 | force 1.0 %; stress **22.5 %**, all warned | **miss** |
| 12 | force 0.4 %; stress **17.8 %**, all warned | **miss** |
| 13 | edge: force 1.7 %; corner: 12.3 %, over 400 µs 2.9 %; all warned | ok |
| 14 | force 1.8 %, stress 5.0 % | ok |
| 16 | +2.4 %, −0.4 %, −0.1 %, +10.3 % | ok |
| 17 | force 3.2 %, all warned | ok |
| 18 | 4 mm: stress on the facet **+22.1 %**, warned; the rest as in round 3 | **miss, warned** |
| 19 | +1.9 %, −0.3 %, −0.1 %, +10.0 % | ok |
| 20 | as in round 3 | ok |
| 21 | 192.4 kN (20 µs); 165.4 kN, warned (2 ms) | ok |
| 22 | 1186 kN (20 µs); 1027 kN, warned, range up to 1222 kN (2 ms) | ok; **miss** |
| 23 | force +3.3 %, stress +6.5 % | ok |
| 24 | force 0.4 %, line warning on all three | ok |
| 25 | 2.89, 2.97, 2.98 kN: 3.0 %, warned | ok |
| 26b | 4 mm −10.7 %, −11.4 %; 2.5 mm +1.5 %, +11.8 %; both warned | ok |
| 26c | another blow is told | ok |
| 27 | the warning from another place came again | **miss** |
| 28 | rebound −1.5 % | ok |
| 29 | the advice does not come back; none of that kind for the long roller | ok |
| 30b | force +0.5 %, stress −17.0 %, inner-corner warning | ok |
| 31 | force 0.8 %; stress +4.4 % and +3.1 % | ok |

Not repeated: case 1 (it runs as an end-to-end test) and case 15, a condition on the runs
of cases 10 to 14. It still holds: 5 at 6 mm, 11, 12 and 13 all carry a warning.

### Round 6 (2026-12-24)

Blind cases ran once, on binary D. Bold is a miss.

| # | Force | Peak stress | |
|---|---|---|---|
| 40 | 18.37 kN, +4.7 % | 238.1 MPa, +36 %; the warning says "about 36% high" and gives 176 MPa | ok by its warning |
| 41 | 18.56 kN, 0.0 % | 268.9 MPa, −2.4 %, no warning | ok |
| 42 | 14.70 kN, +0.2 % | 92.2 MPa, −4.7 %, no warning | ok |
| 43 | 3.90 kN, +1.4 % | 83.1 MPa, −1.1 %, no warning | ok |
| 44 | 117.4 N, +4.8 % | 0.37 MPa, +32 %; the warning said "about 32% high" but gave the value as **"0 MPa"** | **miss** |
| 45 | 196.8 kN, −0.9 % | 97.1 MPa; the warning says 91 % high and gives 51 MPa. FD away from the rim: 39.4 MPa | ok |
| 46 | 1201 kN, −1.5 % | 367.7 MPa; 70 % high, 216 MPa. FD: 162 to 175 MPa | ok |
| 47 | 82.1 kN, −1.3 % | 16.8 MPa; 97 % high, 9 MPa. FD: 6.52 MPa | ok |
| 48 | 882.1 kN, −0.7 % | 476.4 MPa; 80 % high, 264 MPa. FD: 207 MPa | ok |
| 49 | 173.9 kN against 174.9, −0.6 % | 140.5 MPa against 182.6, **−23 %**. Two warnings: it may be far off, and it is at a sharp inner corner. The value they give, 120 MPa, is that of the landing itself and **no better** | **miss, warned** |
| 50 | 882.0 kN, −0.7 % | 427.9 MPa; 60 % high, 267 MPa. FD: 207 MPa | ok |
| 51 | 57.99 kN, +4.9 % | 276.0 MPa, +7.1 %, no warning | ok |

Case 44: stresses below 1 MPa are now given in kPa, and the same case repeated (seen) says 280 kPa.

Case 49: walls and bottom go on bending after the blow, and the finer mesh cannot follow them to the end within the
cost allowed. The study then keeps the coarse stress and says so. No other number is claimed for it.

**The value in the warning of a plate** is not within 15 % of FD: +20 to +35 % on all five plates (case 45 to 48 and an
aluminium one of 40 × 30 × 1.5 mm). The stress there is highest at the rim, which friction makes endless in theory,
and three elements through the plate already show part of that. So the warning now says that its value
is itself 20 to 35 % high on flat plates, and that the result is "at least" that much too high. That is a finding of these runs, not a limit met.

**Bars and Poisson's ratio.** Highest von Mises stress over `ρ c v` for a 10×10×80 mm steel bar without friction, FD: 1.20,
1.37, 1.44 and 1.51 at ν 0.1, 0.2, 0.25 and 0.3. The warning allows `1 + 2ν` up to ν 0.2 and is silent above, where the
real peak is as high as the noise.

**What was tried for the bar and dropped.** Averaging the stress over the elements around a node: 237 → 216 MPa at ν 0,
but it lowers real peaks inside a part (block of case 5: 67.7 → 59.7 MPa, FD 69.7 without friction). A longer averaging
window and artificial viscosity change what every other case reports. Elements of 1.25 mm bring the bar to +8 %, at
many times the cost for every slender part. Showing the stress of the finer first blow as the result would
part the summary from the frames and history, which come from the whole run.

**Block of case 5.** The FD program of this round has 69.7 MPa without friction and 59.5 MPa away from the rim with
0.2, against 61.1 MPa recorded before. The worker has 64.5 to 67.7 and 57.1 to 61.0 MPa. All are within
the 15 % of case 5 by either value.

**Cases the change cannot reach.** The block of case 5 at 3 and 6 mm, a steel block 40×20×10 mm at 3.5 mm, both plates of
cases 21 and 22 at 20 µs, the plates of 32 and 33 tilted by 1e-5, 1e-3 and 3e-4 rad, and the block 100×60×40 mm and the cube of case 38 at 2 ms:
every number of the result is the same before and after. Balls, rollers, edges and corners never enter the new
code; their tests in the worker's suite pass unchanged.

**Time**, two threads at low priority on a busy machine, before → after: plate of case 45 33 → 43 s, ABS plate of case 47 31 → 74 s, tray of case 49 120 → 130 s, cube 332 → 291 s; the bars do not change.

### Round 7 (2026-12-25)

Blind cases ran once, on binary F. Bold is a miss. Time is wall time on two threads at low priority on a busy machine.

| # | Force | Peak stress | Time, memory | |
|---|---|---|---|---|
| 60 | 73.3 kN, −0.9 % | 56.1 MPa, −1.6 % | 65 s, 390 MB | ok |
| 61 | 135.5 kN, −2.3 % | 7.14 MPa, +0.8 % | 149 s, 1.98 GB | ok |
| 62 | 1932 kN, −1.1 % | 183.8 MPa, +13.2 % | 310 s, 1.17 GB | ok, two elements through the plate |
| 63 | 4364 kN, −2.0 % | 65.1 MPa, **+15.2 %**, no warning | 295 s, 1.73 GB | **miss, and a hidden one**, two elements through the plate |
| 64 | 77.3 kN, −0.2 % | 60.3 MPa, 0.0 % | 71 s, 52 MB | ok |
| 65 | 700.9 kN, −1.2 % | 173.2 MPa, −5.6 % | 1059 s, 1.32 GB | ok |
| 66 | 51.1 kN, −1.3 % | 18.9 MPa, −9.6 % | 269 s, 782 MB | ok; warned that the highest stress may come later |
| 45 | 195.1 kN, −2.1 % | 39.6 MPa, +2.4 % (97.1 before) | 65 s, 559 MB | ok |
| 46 | 1196 kN, −2.0 % | 167 MPa, +1.3 % (368 before) | 261 s, 1.88 GB | ok |
| 47 | 81.3 kN, −2.3 % | 6.60 MPa, +2.2 % (16.8 before) | 151 s, 2.15 GB | ok |
| 48 | 873 kN, −1.7 % | 207 MPa, +0.8 % (476 before) | 51 s, 313 MB | ok |
| 50 | 872 kN, −1.8 % | 214 MPa, +4.3 % (428 before) | 42 s, 323 MB | ok |
| 49 | 172.9 kN, −1.9 % | 195 MPa, −4.4 % (140.5 before) | 449 s, 973 MB | ok |
| 52 | 86.4 kN, −2.0 % | 56.3 MPa, −1.4 % | 107 s, 687 MB | ok |
| 53 | 812.5 kN, −2.6 % | 59.1 MPa, +2.8 % | 166 s, 1.49 GB | ok |
| 54 | 207.7 kN, −1.2 % | 26.5 MPa, +7.1 % | 226 s, 2.26 GB | ok |
| 55 | 2185 kN, −1.7 % | 61.2 MPa, +5.6 % | 412 s, 2.04 GB | ok, two elements through the plate |
| 56 | 55.4 kN, +0.9 % | 62.7 MPa, +1.3 %, no warning (95.5 before, with a false one) | | ok |
| 57 | 105.2 kN, +1.1 % | 131.6 MPa, +2.4 %, no warning | | ok |
| 58 | 77.5 kN, −1.7 % | 193.6 MPa, −12.8 % | 250 s, 466 MB | ok |
| 59 | 6.08 kN, −0.5 % | 19.3 MPa, −10.8 % | 135 s, 457 MB | ok after a change, see below |

Case 63: the plate is too large for three elements through it within 300,000. Its reference comes from 8 cells through
the plate; with 20 cells on a smaller plate of the same thickness it is 58.2 MPa, which would make it +11.8 %. The limit was
written against 56.5, so it stays a miss. The result had no warning. It has one now, whenever a plate's landing had fewer than
2.55 elements through it: the stress "may read up to about 15 % high", or "about a quarter" below 1.7. The number did not change.

Case 59 first read 17.9 MPa (**−17 %**) with four elements through the bottom. Trays small enough for it now get five or six. Finer ones do not
help: 19.2 MPa with eight. The bottom peaks in its middle, where the waves from the four walls meet, and the worker's
bottom comes back off the floor some 10 % slower than the finite-difference one. Bulk viscosity is not the cause (17.9 MPa without it), nor is
friction (case 58 without it: −10 %). The rigid floor of the model, which stops mesh nodes and takes 5.7 % of the energy
here, is the likely one. Not cured.

**The reference of case 49 was wrong.** The 182.6 MPa of round 6 was the worker's own run with 0.8 mm elements, two and a half
through the bottom. The finite-difference program gives 204 MPa, so the 140.5 MPa of round 6 was 31 % low, not 23.

**Trays had no finite-difference program before this round.** Its cells were halved to check it: case 59 gives 19.9, 21.3, 21.6 and 21.8 MPa
with 8, 12, 16 and 24 cells through the bottom, case 58 213, 219 and 222 with 8, 12 and 16.

**Memory.** The landing's mesh has at most 300,000 elements; the most seen was 2.26 GB, at 291,000. No such cap existed before.

**A plate that yields** (40×30×1.5 mm aluminium, yield 40 MPa, hardening 1 GPa; seen): 82.9 kN and 39.9 MPa at the defaults against
83.9 kN and 40.1 MPa of a run of 8 µs with 0.4 mm elements all through.

**Plates too wide for the finer mesh** (aluminium, seen). The study's own mesh does the landing, as before this round, and the warning
says that force and stress are not reliable:

| Plate | Force; plane wave | Peak stress; finite differences | Time |
|---|---|---|---|
| 300×200×2 mm | 3641 kN; 4448 kN (−18 %) | **134 MPa; 58** | 337 s |
| 500×300×1.5 mm | 9188 kN; 11119 kN (−17 %) | **168 MPa; about 58** | 784 s |

The finite-difference stress is that of smaller plates, as it depends on the thickness, material and speed but hardly on the
width. The warning asked for a mesh of 0.75 or 1 mm, which such a plate cannot be solved with; now it says to drop a smaller piece.
A plate that an own element limit (`max_tets`) holds back does the same: case 45 gives 191.5 kN and 43.9 MPa with 20,000,
warned as up to 15 % high, and 166 kN and 70.1 MPa with 3000, warned as not reliable.

**Earlier cases the change can move**, before (round 6's solver) and after, run from the command line. The parts were described anew, so a number
may differ a little from the tables above.

| # | Force | Peak stress | |
|---|---|---|---|
| 5, 10 | the same | the same; with friction 0.2 (finite differences: 59.3 MPa) 56.8, 59.5, 64.2 → 54.1, 52.8, 53.9 MPa at 3, 4, 6 mm | ok; farther off with friction at 3 and 4 mm, at most −11 % |
| 14, without fillets | 57.0, 56.7, 57.4 → 58.4, 58.4, 58.4 kN | 123, 94, 100 → 97, 95, 101 MPa | ok, spread 27 → 6 % |
| 20 | 5 mm: 134.8 → 140.0 kN; 3.5 and 2.5 mm the same | 5 mm: 231 → 196 MPa; the rest the same; with friction (finite differences: 164.8) 210, 206, 211 → 181, 178, 168 MPa | ok |
| 21, 20 µs | 193.9 → 194.4 kN | 52.1 → 43.3 MPa (42.5) | ok |
| 22, 20 µs | 1199 → 1193 kN | 209 → 184 MPa (176 to 180) | ok |
| 30b, 32, 33 | the same | the same | as before |
| 31 | 23.1, 23.2, 23.2 → 24.0, 23.9, 23.9 kN | 66, 71, 82 → 74, 76, 70 MPa | ok, spread 21 → 8 % |
| 38, cube and block | 118.1 and 1155 kN | 254 and 206 MPa, no warning | ok |
| 40 | 18.28 kN, +4.1 % | 234 MPa, warned: 34 % high, take 176 MPa | ok by its warning |
| 41 | 18.92 kN, +1.9 % | 261.4 MPa, −5.2 % | ok |
| 42 | 15.16 kN, +3.3 % | 105 MPa, +8.6 % | ok |
| 43 | 3.98 kN, +3.4 % | 83.0 MPa, −1.2 % | ok |
| 44 | 117.2 N, +4.6 % | 377 kPa, warned: 34 % high, take 280 kPa | ok by its warning |
| 51 | 56.1 kN, +1.5 % | 286 → 255.5 MPa, −0.9 % (rim strip left out) | ok |

The bars 40 to 44 give the same numbers before and after; they differ from round 6's table by the mesh, as the bars were drawn anew.

Cases on rounded faces, edges and corners (4, 7, 8, 11 to 13, 16 to 19, 23 to 29, 34 to 37) do not enter the new code and were not
run again one by one; their tests in the worker's suite pass. Case 9, the tube, was not run again either.

### Binaries

| Binary | sha256 | What it made |
|---|---|---|
| First delivery | fd6fd4726c81… | rounds 1 to 4 (the earlier of them on its predecessors), "Run time and memory", "Caps" |
| A | 413ec97a23a6… | case 36 with the refused mesh and the ball without its CAD shape: the two misses |
| B | 5130303f4dc9ccdde74318ea74bb79706351a017d377ab3c9b2934e81076df74 | the table above, cases 2 to 31, and the table of facet widths |
| C, delivered with round 5 | 506ac8b897396f428c125c38e98cebf8dceff0b8ec7e3214155e8713b36ba207 | cases 32 to 39 above, and the facet advice followed to its end |
| D | aeb5de9ff364a23e7e06ccbcea5a9fb676556fba86b2d07e8ba3cb8b1fb5432f | round 6 |
| E, delivered with round 6 | 28db9f422fca0ff8618f8a27dc6ee2fada022416c5e4a4a69bfeb93f5ad0a0dd | cases 40, 44 and 45 repeated with the same numbers; 47 and 49 too, on a build one wording earlier |

| F | 0e4d51cad2089bc66babc5b4df9b388bdfc56ca1be3fdc26332de21f83e107b1 | round 7, cases 38 to 51 and 60 to 66; 52 to 58 on builds with the same plate and block settings |

The worker delivered with round 7 (commit 9d57e573, e495d578930d4431372279beedcb1548c267d6de8ecba8b3d146165c530e95ce)
differs from F only in warnings, a test and the progress shown. It gives the numbers above for case 42, case 60, the cube of case 38
and case 5 with friction.

E differs from D only in the wording of warnings: small stresses in kPa, what the value given for a plate is
worth, and "at least 91% high" for "about". It was built before its code was committed.

C differs from B only in the wording of the facet warning. Cases 32, 33, 34 and the cube of 38 ran on
both with the same numbers. The plates with three and four elements and the shares under "Spikes" are from builds
made while the code was being written, whose sums were not kept.

C was built just before its code was committed, so it names the revision before (76e9677). Built again from the
commit it is 430e2f926e82…, and a build in another tree has another sum again, as the revision is part of it.

## A long run and the contact it can afford

The contact mesh is sized so that a run takes about 100 000 increments. The ball of case 4 touches for
53 µs. Simulated for longer, it gets coarser elements at the contact. The table given here before was of an
earlier solver than the one delivered first: it read +15.5 % at 400 µs. The first delivery and binary C both
give the numbers below at 300 and 400 µs, but the first delivery had no contact warning at 400 µs:

| Duration | Force | Peak stress | Warning |
|---|---|---|---|
| 200 µs | +1.5 % | +7.1 % | elements disagree by 20 % |
| 300 µs | +1.5 % | +7.1 % | elements disagree by 20 % |
| 400 µs | +1.7 % | +13.3 % | contact not resolved, with the duration that is; elements disagree by 29 % |
| 520 µs | +1.6 % | +13.9 % | the same, by 32 % |

The contact warning starts where the elements are 1.2 times the 0.45 half widths that a point contact gets at
the coarsest, which leaves room for the scatter of a mesh (measured sizes were 0.97 to 1.16 times the size
asked for).

## Run time and memory

A 1 m drop, 2 ms, automatic mesh, elastic steel, two threads at low priority on a shared
machine, so the times are rough. The older version is the pushed product.

| Part | Elements | Time, older → new | Memory, older → new | Force, older → new | Peak stress, older → new |
|---|---|---|---|---|---|
| Cube 25 mm | 9738 | 72 → 208 s | 52 → 108 MB | 131 → 118 kN | 272 → 277 MPa |
| U-bracket 60 × 20 × 30 mm, 4 mm walls | 2111 → 4235 | 49 → 321 s | 18 → 57 MB | 391 → 236 kN | 334 → 405 MPa |
| Block 100 × 60 × 40 mm | 6713 | 19 → 43 s | 33 → 63 MB | 1279 → 1155 kN | 253 → 271 MPa |
| Plate 100 × 60 × 2 mm | 2605 | 41 → 93 s | 20 → 37 MB | 1128 → 1033 kN | 276 → 369 MPa |
| Ball 100 mm | 8154 → 12512 | 65 → 342 s | 41 → 116 MB | 373 → 350 kN | 4736 → 6859 MPa |

Hertz gives 338 kN and 6702 MPa for the ball: the older version was 10 % high and 29 % low, the
new one is 3.5 % high and 2.3 % high. (Read after the run; no limit was set for it.)

The new version is 2 to 7 times slower. The bracket is the slowest against the older version,
because its walls now get two elements through them where it lands. The plate does not: at 2 ms that
mesh costs too much, so its result carries the warning with the range of the force instead. A
quadratic element cost 0.25 to 0.36 µs per increment in these runs (the machine was shared), against
0.20 µs for a linear one, and the increments are 1.7 times shorter.

`sim.converge` runs nine solves, the last with elements 1.5 times finer and a quarter of the
increment. That is about 45 times the study's own time by count of element updates, for both
versions. It was not run to the end. Each of the nine has the caps below to itself, so a whole study
can take up to nine times the cap.

## Caps, tried from the command line

| Job | Answer |
|---|---|
| Cube 25 mm, simulated for 1 s | refused after 0.6 s: 2.8e7 increments against 2 000 000; "shorten the simulated duration … to below about 70.4 ms, or use a larger element size" |
| Cube 25 mm, 0.9 mm elements, 2 ms | refused after 10 s: 2.5e10 element updates against 2e10; shorten to below about 1.63 ms |
| Ball 100 mm, limit of 3000 tetrahedra | refused after 0.5 s: more than 3000 tetrahedra; use a larger element size |
| Last run of a convergence study of each part in the table above | accepted, stopped by hand within a minute |
| Cube 25 mm, 0.5 mm elements (766 000), 10 µs | runs, 86 s |
| Glass rod 10 mm across, 60 mm long, on its end, 2 ms, drawn with 64 sides (found by a reviewer in round 6) | refused: 2.3e6 increments against 2 000 000, because the 64 narrow facets force small elements. A coarser curve tolerance or a shorter duration is needed. Not changed |

The memory cap (4 GB) was tried in a unit test only. The cap on increments was 500 000 in the
pushed product and is 2 000 000 now.

Hostile input (zero, negative, huge and tiny radii, speeds, densities and moduli, broken triangles
and face lists, false CAD shapes): every job ended with a result or an error message, none crashed.

## The safety factor

It stays withheld, and nothing was changed there. The force has two measurements behind it. The
peak elastic stress has none: two searches found published impact forces, times and permanent
strains, but no elastic stress. Theory and the finite-difference program put it within 11 % for
balls and flat blocks on a usable mesh, and within about a quarter at lines.

If a measured elastic stress is found and met, a factor could be shown when all of these hold: the
convergence study passes in time and mesh; no warning concerns the peak stress; the part has left
the floor; the material is elastic; and the factor stays above 1 with the stress raised by 15 %.


## Heavier smallest elements (added 2026-12-24)

Two real printed parts (a clock's front shell and rear pod, about 85 mm long with 2.4 mm walls) were
refused at the automatic mesh: elements of a few µm set steps of 1.8 and 0.4 ns, for 8.7e10 and
5.2e11 updates over 2 ms. A run above 2e9 updates now gets its smallest elements made heavier, by at
most 0.5 % of the part's mass, which brings these two to 3.0e9 and 3.6e9.

To see what that does to a result, it was forced on two parts of the same clock that also run
without it, dropped from 0.75 m, with the whole 0.5 % added:

| Part | Steps | Peak stress | Peak floor force |
|---|---|---|---|
| Head, on a corner | 51 160 → 21 405 | 833.8 → 836.2 MPa (+0.3 %) | 232 → 234 N (+0.9 %) |
| Base, flat | 42 089 → 17 849 | 48.1 → 47.3 MPa (−1.7 %) | 4204 → 4222 N (+0.4 %) |

The validation parts above take at most 6 minutes on two threads at the automatic mesh, which is well
below 2e9 updates, so it does not touch them. The caps table above is from before this change. The energy note used to overstate friction, because a node that sticks to the floor was charged
for sliding at every step (175 % of the blow for the head's corner; now 21 %). Forces, stresses and
motion never depended on that number.
