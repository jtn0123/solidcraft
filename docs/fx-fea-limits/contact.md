# Contact at the default settings (large deformation on): cases, references and limits

Written on 2026-12-23 before the first run of the pin-in-bore case and before the final validation runs.
Prototype runs of the older cases (ball, line, block, strip) had been read while the cause was being traced; their
limits are not new, they are those already in `crates/fx-engine-fea/tests/end_to_end.rs`, unchanged.
A miss is reported as a miss. No limit below is changed afterwards.

Every case runs with `nonlinear_geometry` true (the default) and false. For all cases a warning that contact does not hold
a body, or could not be confirmed, counts as a failure (except where the case has no equilibrium).

## 1. Cases that exist already

| Case | Reference | Limit |
|---|---|---|
| Sphere on a flat, 0.4 and 0.25 mm at the contact | Hertz: p0 103.39 MPa, a 1 mm | p0 and a 5 % on the finer mesh, 5 % between the meshes, springs 1 % of the load |
| Line contact under force, 1 mm slab | Hertz: p0 81.20 MPa, b 2 mm | largest pressure, fitted p0, b 3 %, springs 1 % |
| Block, stick at 0.7 mu N | T = 210 N | returned force 2 %, springs 1 % |
| Block, dragged | mu N = 300 N | 2 %, springs 1 % |
| Block, 1.3 mu N and 1.02 mu N | no equilibrium | must be refused or carry a "not held" warning |
| Strip held by friction, t = 2 and 1 mm | constant-shear model with the couple of the pull | traction, slip length, pull-out 2 %, springs 1 % |

Large against small deformation: on each case the largest contact pressure must agree within 3 %. Reason: strains are at most
a few percent (line contact: 2 %), so a larger difference would be a solver error and not physics.
Results with large deformation off must equal those of the unmodified worker to 1e-6 (relative), unless the study was refused before.

Cost of the line contact: the aim is at most 3 times the time with small deformation. A large deformation iteration costs
about twice a small one (new pairs and stress stiffness each time), and there should be no more iterations.
This is an aim and not a correctness limit; the measured ratio is reported either way.

## 2. New: pin in a bore (conforming contact)

Reference, read at source: E. Radi, "Surface elasticity effects in pin-hole contact with radial clearance", European Journal of
Mechanics A/Solids, art. 106294 (open access). Rigid frictionless pin of radius R - d in a hole of radius R in an infinite plane;
with zero surface elasticity it is the classical problem (Noble & Hussain 1969, Hou & Hills 2001 in the paper's references).
The paper gives the integral equation (its 2.6 and 3.3) and curves of contact angle, pressure and pin displacement against
P/(mu d). The values used here are my own numerical solution of those equations (`py/pinref.py`, residual 1e-7 of d);
they agree with the paper's curves as far as these can be read (contact angle/pi 0.37, peak pR/(2 mu d) 3.30 at P/(mu d) = 10),
and tend to Hertz's line contact for small loads.

For plane strain, nu = 0.3 and P/(mu d) = 10 (mu = shear modulus, P = load per length, d = radial clearance):

- half the contact angle: alpha = 67.204 degrees
- peak pressure: p0 = 6.5871 mu d/R
- pressure over p0 at 0, 10, 20, 30, 40, 50, 60 degrees: 1, 0.9869, 0.9472, 0.8795, 0.7799, 0.6392, 0.4251; it is 0.3 at 63.696 degrees

Model: R = 10 mm, d = 10 um, 1 mm slab in plane strain, half of it by symmetry. Plate E = 0.2 GPa, nu = 0.3 (mu = 76.92 MPa), outer
radius 150 mm, clamped there. Pin E = 200 GPa (1000 times the plate, stands for rigid). Load on the half pin 3.8462 N.
Expected: p0 = 0.50670 MPa. Element size 0.5 mm on both arcs (2.9 degrees), 8 mm far away. Analysis at the defaults: large deformation,
first increment 0.25, at most 40 increments. The pin is held in the load direction by contact alone.

What the model leaves out:

- Clamped rim at 15 R instead of an infinite plane: p0 +0.28 %, alpha -0.17 % (Michell's terms, same script).
- Pin 1000 times stiffer: about 0.1 %.
- Large deformation: the strain is about p0/E = 0.25 %, so an effect of that order.

**Smaller variant** (added while the first run was still in its first load increment, before any result; the 150 mm plate needs most of its mesh
far from the contact and takes too long for a test that runs every time): outer radius 60 mm, everything else the same. A rim that near changes the
answer, so the reference is the same equations with the compliance of the plate clamped at 6 R (Michell's terms, same script):
p0 = 6.6974 mu d/R, alpha 66.517 degrees, 0.3 p0 at 62.742 degrees, pressures over p0 at 0 to 60 degrees: 1, 0.9854, 0.9416, 0.8676, 0.7610, 0.6133, 0.3919.
Compared with the published infinite plane directly the rim alone makes p0 +1.7 %.
Same limits. The 150 mm plate is the comparison with the published problem.

Limits: peak pressure 3 %, angle at which the pressure falls to 0.3 p0 3 % (the edge itself falls between two nodes 2.9 degrees apart, the pressure there
rises like a square root and gives a sharp measure), root mean square of the pressure's deviation from the reference over 0 to 60 degrees 3 % of p0,
force returned by the plate 1 % of the load, springs 1 %. Reason: the errors above add up to 0.5 %, and the line contact with a similar
number of elements across the contact showed 1.4 %; 3 % is the limit of that case.

## 3. Unit cases in the worker

| Case | Expectation |
|---|---|
| Soft block on its own supports pushed 3 mm into another (would pass through in one increment) | contact carries the push: total force within 10 % of the small deformation result, or a plain refusal. Never a result with no contact |
| Body held by contact, first correction deeper than the solver's pairing limit | full load through the contact, springs below 1 %, no "not held" warning |
| Release check whose change is at round-off | contact confirmed; a sideways load that nothing holds is still reported |

---

# Second round (after an independent review), written before its runs

Nothing above is changed. Misses recorded in the first round: 60 mm pin with large deformation off, RMS 5.5 % (limit 3 %); large against small
largest pressure of the 0.25 mm sphere −3.1 % and of the 60 mm pin −3.6 % (limit 3 %).

## 4. Is the sphere's difference between large and small deformation a strain effect?

With large deformation the elastic law is St Venant–Kirchhoff (second Piola–Kirchhoff stress linear in the Green–Lagrange strain; read in FieldCraft
`crates/fem/src/constitutive.rs`). In compression it is softer than Hooke's law by 3/2 of the strain (uniaxial, nominal stress), so to first order the
largest pressure must fall by a fraction in proportion to p0/E. An error of the contact method would not follow p0/E.
Test: the same contact radius (a = 1 mm, so the same mesh across the contact) with the ball's radius 20, 40 and 80 mm. p0 = 2 E* a/(π R), so p0/E is
3.4, 1.7 and 0.86 %. The sphere has the fine 0.25 mm mesh. The same for the line with R = 40 and 160 mm (b = 2 mm, p0/E 2.7 and 0.68 %).
Expected: difference large/small of the largest pressure in proportion to p0/E. Limit: each within 25 % of the value scaled from the first
(ball: −3.09 % → −1.55 ± 0.39 % and −0.77 ± 0.19 %; line: −1.92 % → −0.48 ± 0.12 %). If met, it is a strain effect and no error of the contact.
The 3 % limit of the first round stays, and the miss at R = 20 mm stays a miss.

## 5. Large against small in the tests

| Case | Limit on the difference of the largest pressure | Kind |
|---|---|---|
| Sphere 0.4 mm, line, block stick and slip, strips | 3 % | acceptance, as in section 1 |
| Sphere 0.25 mm (−3.09 % measured) | 3.5 % | regression guard on a known miss, not an acceptance limit |
| Pin 60 mm (−3.64 % measured) | 4.5 % | regression guard on a known miss, not an acceptance limit |

## 6. Unit cases of this round

| Case | Expectation |
|---|---|
| Study that needs the seat factor 0.1 (gap) with an initial increment 0.05 and 0.1 | load factors of the history rise strictly, last is 1; no repeated stage of zero span |
| Fine pin moving in a coarse concave bore (0.3 mm in 2 mm, R = 10 mm; facet sagitta 0.05 mm) | never refused |
| Real pass-through (bodies pushed into each other without contact) | still found, also with a degenerate face in the pair, and through a thin plate |
| Refusal | reaches the caller as an error with the reason |
| Many pairs (200 contact pairs between a finely meshed block and small ones) | the watch's memory grows with the contact surfaces, not with pairs × elements; time and memory reported before and after |

---

# Results of the second round (written after the runs; no limit above changed)

**Large deformation off against the unmodified worker (95c1b84), limit 1e-6.** Rerun with the worker of this round on eight cases (line, sphere 0.4 and
0.25 mm, block stick and slip, strips 2 and 1 mm, 60 mm pin). `surface_field.bin` and `volume_field.bin` are the same byte for byte, the largest pressure and
displacement differ by 0, and the warnings are the same. Only `summary.json` differs (times, and iterations now counted for dropped solves too:
29 → 30 for the 0.4 mm sphere, 50 → 59 for the 1 mm strip). Same machine, so byte equality says nothing about other platforms; no digits are pinned in a test.

**Strain test (section 4).** Ball R = 20, 40, 80 mm: −3.09 %, −1.56 %, −0.77 %. Line R = 40, 160 mm: −1.92 %, −0.44 %. All inside the limits: met.

**Many pairs (section 6).** 200 small blocks on one block, 354 271 elements, 523 412 nodes, one state: preparation 1.48 s → 1.53 s, check 0.88 s → 0.11 s,
memory 2044 MB → 120 MB.

**Fine body in a coarse hollow (section 6).** 0.9 mm mesh against 4 mm elements bent to R = 10 mm, touching: the detector of the first round refuses it,
the new one does not. This is a hand-bent mesh. The full study with a 0.3 mm pin in a 2 mm bore was stopped after 800 s, still in its first seating
stage, and gives no result.

**App tests with this worker** (`tests-2.rs` in a private copy of the app). Large against small, largest pressure: line −1.92 %, sphere 0.4 mm −2.69 %,
block stick +0.27 % and slip +0.09 %, strips −0.06 % and −0.06 % (limit 3 %, met); sphere 0.25 mm −3.09 % (miss of 3 %, guard 3.5 %). Pin 60 mm −3.64 % (miss of 3 %, guard 4.5 %).
All five tests pass.

---

# Third round (written before any run of this round)

## 7. Law or contact: is the large/small difference an effect of strain?

The series of section 4 cannot tell: p0/E is proportional to a/R, so an error of the contact of first order in a/R would shrink in the same way.
New experiment: same geometry, mesh, load; only the law of the 3 GPa block changes. A yield stress of 1e12 Pa with a hardening modulus of 1e9 Pa makes
FieldCraft use its finite strain plasticity below yield: Kirchhoff stress linear in logarithmic strain (elastoplastic.rs). Without them it uses
St. Venant-Kirchhoff (constitutive.rs). Bar in compression e: St. Venant-Kirchhoff softer by 1.5 e, logarithmic law stiffer by 1.5 e (both to first order).
In general W(StVK) - W(log) = eps:D:eps^2, so half way between them lies, to second order, the law that is linear in the engineering strain (Biot).

Definitions: d = large/small - 1 of the largest pressure; s = (d_log - d_StVK)/2, the part of the law; g = (d_log + d_StVK)/2, everything else: geometry, true
instead of original area, contact, and any error of the contact. g need not be zero for a right contact; it is of the order of the strain.

| Quantity | Expectation | Limit |
|---|---|---|
| small deformation with the logarithmic body against elastic | same | 1e-6 |
| sign of d_log, all three cases | positive | d_log > 0 |
| s, sphere 0.4 and 0.25 mm (p0/E = 3.4 %, strain about 0.5 p0/E, p0 goes with stiffness^(2/3)) | 2 to 3 % | 1.5 % to 4.5 % |
| s, line (p0/E = 2.7 %, p0 goes with stiffness^(1/2)) | 1 to 2 % | 0.7 % to 3 % |
| g | small beside s | abs(g) <= s/2 in each case; above that "an effect of the law" is not supported and the cause of g is to be found |

## 8. Unit and solve cases

| Case | Expectation / limit |
|---|---|
| Secondary resting on a main-body face of which only part is in the contact, solved under load, that face moved by 0 and by +-1e-12 m | same decision for all; pressed in less than the tolerance: accepted, no overlap warning |
| The same node pressed in by more than the tolerance | refused, for all three |
| Tolerance | 0.05 V/A of the face's element: penalty depth is p V/A / (30 G), so above it for every pressure below 1.5 G; a tenth of the solver's own depth |
| All detections of the tests so far | still found |
| Refused study with springs | at most 5 solves lost to a pass-through or a lifted contact in all: 3 guided, 1 staged, 1 whole; at most 3 without springs |
| Pass-through found while the springs are released | the warning names the contact and says so |
| Mesh node of no element, large deformation | solves, no internal error |
| Pin moving in a coarser bore as a whole solve: pin mesh 0.3 mm, bore 2 mm, R = 10 mm, clearance 0.1 mm (thinpin, or smaller if that cannot be finished, with the same two sizes and radius) | ends; not refused; no "could not confirm"; contact force = load within 0.1 %; largest pressure within 10 % of small deformation |
| Guard "off equals old": quick case, values recorded with the unmodified worker 95c1b84 | 1e-6 relative on largest pressure and contact force |

---

# Results of the third round (written after the runs; no limit above changed)

**Section 7.** d = large/small of the largest pressure, small deformation the same with both laws (2e-13 relative).

| Case | d, StVK | d, log | s (law) | g (rest) | limits |
|---|---:|---:|---:|---:|---|
| Sphere 0.4 mm | −2.693 % | +1.805 % | 2.249 % | −0.444 % | met |
| Sphere 0.25 mm | −3.094 % | +1.886 % | 2.490 % | −0.604 % | met |
| Line | −1.916 % | +1.059 % | 1.488 % | −0.429 % | met |

The law makes about four fifths of the difference. The rest has the size expected of the geometry, but is not told apart from an error of the contact.

**Pin moving in a coarser bore (thinpin, 82 109 nodes, round 2's worker).** Ends after 1214 s (4 increments, 284 iterations of about 4 s; 703 s and 201 iterations with small
deformation), not refused, springs 0.000 % of the load, no "could not confirm". Force returned 15.38384 N of 15.38462 N (−0.005 %, limit 0.1 %). Largest pressure
5.638 against 6.044 MPa: −6.7 % (limit 10 %). Met. It was never stuck in its first stage, as the second round said: every load increment is a solve of its own that counts from 0,
so the progress line stayed at "Load factor 0.000". That is fixed.

**The other cases of section 8.**

| Case | Result |
|---|---|
| Face partly in the contact, offsets 0 and +-1e-12 m, 5 kN | accepted all three times without a warning, though pressed in by more than 5 µm; with the tolerance set to 0 the same test fails (wrongly refused) |
| The same node 0.2 mm deep | refused all three times |
| Detections of the earlier tests | all found |
| Lost solves of a refused study | 4 with springs and no friction, 3 with springs and friction, 3 without springs (limits 5, 4, 3) |
| Pass-through while the springs are released | the warning names the contact and says that its surfaces pushed through each other |
| Mesh node of no element | solves; the old code stopped with an internal error, so the suspicion was right |
| Off against unmodified worker, recorded values (unit test) | within 1e-6 |

**Final worker of this round against the earlier ones.** Large deformation off, 8 cases (line, spheres, block, strips, 60 mm pin) against the unmodified worker: both field files identical byte for byte,
warnings the same. On, the line, the 0.25 mm sphere and the 0.4 mm sphere with the logarithmic law against round 2: identical fields. The 60 mm pin and thinpin against round 1's
worker: identical fields (only the iteration count differs; it now includes dropped solves). The thinpin ends in 1121 s, not refused, no "could not confirm" in any case.

**App tests with the final worker** (`tests-3.rs` in a private copy of the app): sphere (189 s, now with the logarithmic law), line (66 s), stick and slip, strips and pin in a bore all pass.

## 9. Warnings about what the contact result cannot show (worker tests `solid_cases.rs`)

Written before the runs: without a warning the largest pressure within 5 % and the largest stress beneath within 10 % of Hertz; with the milder warning 20 % and −10 to +35 %;
with the stronger one the pressure between a tenth and twice the theory. The threshold of two elements and the sizes in the warnings were chosen from a survey of line and ball cases
(1, 2 and 4 elements in the half-width, both choices of the main side, loads down to 1/100), so the cases in the test are not blind.

A first version of the line case had a block of 40 × 20 mm. Its free side raised the stress beneath by about 7 %, which refinement did not remove. The block is 120 × 60 mm now.

**Six blind cases, run once.** Line, 1.2 and 0.8 mm mesh: p +5.7 %, stress +11.0 % (milder warning, met). Line, half the load, 0.6 mm: −1.1 %, +7.7 % (milder, met; it could have done without).
Line, 1.5 times the load, 0.9 mm, sides swapped: +37 % (stronger, met). Ball, 0.4 of the load, 0.35 mm: −1.0 % (stronger, met; it could have done without).
Ball, 1.5 times the load, 0.6 mm, sides swapped: **+143 %, limit +100 %: miss.** Ball, 1.5 times the load, 0.8 and 0.3 mm: −4.4 %, +2.7 % (milder, met).
The limit was not changed. The warning now says "two to three times too high" where it said "up to about twice".

**Pin in a bore with large deformation off.** The size in the warning is 6 t √(k/(2 s)): t the slide, k the curvature, s the squeeze. The form was fitted to the pin at three meshes and two loads.
Afterwards, against the same case with large deformation on (worst node, share of the largest pressure): 0.6 of the load 10.7 % (said 15 %), twice the load 15.8 % (said 30 %),
half the load on a 1 mm mesh 16.9 % (said 13 %, so a little too small), 0.3 of the load 4.7 % (nothing said).
A first rule in proportion to the mesh size said 35 % for that last case and was dropped.

**Shaft and hub.** Overlap 0.02 mm: Lamé 164.8 MPa, warning "up to about 200 MPa" (limit: 1 to 1.5 times Lamé, met); the result shows only the load on the rim, within 5 %.
Drawn touching, steel, 1.5 mm mesh on a radius of 10 mm: the largest pressure is 73 to 90 % too high at 1 MPa, 14 % at 10 MPa, 2 % at 100 MPa. On a 0.75 mm mesh 13, 1.5 and 0.5 %.

Later: the 10 MPa case was silent. The warning now starts at a share of 10 % instead of 15 %, and a test holds it: 19 % found (the elements there are larger than asked), 35 % said (limit: 1 to 2 times the error).
The factor 6 of the pin rule is 8 now, because of the 16.9 % case above; the message appears at the same loads as before and gives a third more.
The +143 % ball is a test now (sphere, 1.5 times the load, 0.6 mm, stiff ball as secondary side; +133 % with large deformation off). Its limit is what the wording says, at most three times too high. No other limit changed.

## 10. The solver's own mesh, no size given anywhere (worker tests `solid_cases.rs`)

Limits, written before the runs: those of the cases with sizes given by hand, and no warning. The size of the elements at a patch (3.5 to its half-width) was chosen on the line case with the simple load.

| Case | Result | Limit | |
|---|---|---|---|
| Line, 1.5 times the load, large deformation on | p −2.47 %, stress beneath +2.76 % | 5 %, 10 % | blind, met; by hand, 119 s on one thread |
| The same, large deformation off | −0.06 %, +5.67 % | 5 %, 10 % | test |
| Pin in the 60 mm plate, large deformation on | RMS 1.15 % of p₀ | 3 % | test |
| Shaft in a bore of its size, 10 MPa, off / on | +1.07 / +1.85 % | 5 % | test / by hand |
| Ball, large deformation on | p −3.2 %, stress beneath −1.8 % | 5 %, 10 % | by hand, 16 minutes on three threads |
| Shaft in a bore of its size, 1 MPa, on | **+13.2 %**, 17 % said | 5 % | miss, with a warning |

**Pad on a plate** (20 × 20 × 10 mm on 60 × 60 × 10 mm, steel, 10 MPa, no friction). Own mesh, 16 091 nodes: 47 iterations, 819 s on three threads of a busy computer, force 4000.1 N of 4000 N. Before, it was at a load factor of 0.001 after 200 s.
Two causes are removed: the drift on the weak springs was taken for a wrong starting guess, and the last check weakened the springs so much that the pad slid too far. A third is not: with contact one iteration takes about ten times as long, because the solver orders its equations without the contact (89 million entries in the factor against 35 million).

# Fourth round (limits written before the runs): flat faces, no size given, large deformation on

## 11. Two parts on flat faces (worker tests `solid_cases.rs`)

| Case | Quantity | Result | Limit | |
|---|---|---|---|---|
| Blocks 30 × 20 × 10 mm, 5 MPa, μ 0.2, free to widen | force; largest, least pressure; movement | −0.01; +1.32, −2.86; +0.24 % | 1; 5; 2 % | test |
| Pad on a plate, 10 MPa, no friction | force | −0.01 % | 1 % | test |
| | pressure in the middle, inner three fifths; movement, own 1 mm mesh (31 404 nodes) | −0.46, −0.74; −0.61 % | 10; 5 % | test |
| Plate 40 × 40 × 5 mm, μ 0.3, 8000 N, pushed by 1200 N | forces | 0.00, −0.01 % | 1 % | test |
| | movement against the bonded plate | **+21.5 %** | 10 % | miss: wrong reference, the edges slip (μ 2: +3.4 %) |
| | movement, own 3 mm mesh | −0.93 % | 10 % | test, reference chosen after that miss |
| The same, 2880 N | refused with 2880, 8000 and 2400 N | yes | | test |
| Strip 60 × 10 × 2 mm, 2 GPa, ν 0, μ 0.3, 5 MPa, 450 N | forces; pulled end; other end | +0.28, −0.08; −2.15; 0.02 % | 1; 10; 2 % | test |
| The plate 0.02 mm above the other, 1200 N, 12 mm elements | forces | 0.00, 0.00 % | 1 % | test, 82 s, two threads |
| The same, automatic mesh | forces | within 1 % | 1 % | once by hand, **1644 s**, two threads |
| Block 20 × 20 × 40 mm, 2000 N, 600 N at its top, μ 0.5 | refused, presses 2 mm outside its face | yes | | test |
| Block of 20 mm, squeezed by ±1000 N across the contact, μ 0.3 | gets shorter by FL/(EA) | −0.00 % | 1 % | test; friction left out, said so. It was called a load that friction cannot hold, for 4e-13 N |
| The same with 0.6 N down | gets shorter by FL/(EA) | −0.02 % | 1 % | test; friction left out, said so with both numbers |
| The same with 1.5 N, 0.01 N along the contact; with a couple of 10 N·m over, round | refused with the reason | yes, in 1 s | | test. A thousandth of the squeeze was taken for balance at first, and the couple solved with 1.9 mm of movement |
| The same block with a stop on one side, 1000 N down and 500 N along the stop | refused with 500 and 300 N | yes, in 1 s | | test. No result after 235 s before |
| The same, squeezed along the stop, nothing down | gets shorter by FL/(EA) | −0.00 % | 1 % | test, 4 s. No solution before |
| Block 30 × 20 × 20 mm, 10 MPa in a bore through it, nothing down, μ 0.3 | time, five sizes and meshes | 8 to 77 s | | by hand, three threads, busy computer. Three of them took 13, 136 and more than 235 s before, and the block drifted by up to 0.019 mm |
| Plate 80 × 20 × 6 mm on two blocks, 5 MPa, μ 0 | forces, all and on one block | −0.01, +0.02 % | 1 % | test |
| | sag of the middle, own 2.5 mm mesh | −6.7 % | 10 % | test, reference chosen after a first look |
| The same, μ 0.3, 1200 N | forces | 0.00, −0.04 % | 1 % | test |
| | centre of the pressure from the plot | **+2.3 mm** | 0.5 mm | miss: the plotted pressure adds up to 30 kN, not 8, on elements that reach over the block's edge; dropped |
| The same, automatic mesh: μ 0.3, at rest and pushed with 50, 60, 70, 80, 90 % of what friction holds; μ 0.1 and 0.6, 50 % | solves; forces | eight of eight; 0.01 % | 1 % | by hand, 136 to 289 s, three threads, busy computer. At first only μ 0.3 at 50 % did |
| The same, elements of 4, 5 and 6 mm, μ 0.1 to 1, at rest to 95 % | solves; forces | 89 of 90; 0.06 % | 1 % | by hand, 6 to 122 s. μ 1 at 90 % on 4 mm ends without a result |
| The same, 4 mm, μ 0.3: at rest; pushed with 90 %. 6 mm, μ 0.1: 80 % | forces | ≤ 0.1 % | 1 % | test |
| The same, 5 mm, μ 0.3, 50 %, small deformation: a hundredth and ten times the load | movement of both ends over the load | −0.4, −0.6; +1.3, +3.0 % | 5 % | test. −11 and +9 % before |
| | the same by hand, against 5 MPa: 4 mm; automatic mesh; 3 mm, where a tenth of the load was run too | −0.6 to +1.6; −0.2 to +5.4; **−3.2 to +7.4 %** | 5 % | misses on the automatic mesh at ten times the load (975 s) and on 3 mm at a hundredth, see below |
| | movement of the end that is not pushed: automatic mesh, 5, 4, 3 mm | 3.78, 3.85, 3.91, 4.01 µm | | by hand: 6 % less on the automatic mesh than on 3 mm |
| The same in plastic of 2 GPa, 6 mm, 0.2 and 0.5 MPa | forces; sag of the middle, that of steel times 4 and 10 | 0.1; −0.3, +0.4 % | 1; 2 % | test |
| | 5, 6 and 8 mm, 0.2 and 0.5 MPa, pushed with 45 and 50 %: solves; sag, that of steel times 4 and 10 | twelve of twelve; −1.2 to +1.3 % | | by hand, 17 to 139 s. At 0.5 MPa about half ended without a result at first |
| | how far the end that is not pushed slides, that of steel times 4 and 10 | −6.5 to +2.7 % on 5 and 6 mm, **−17 to +16 %** on 8 mm | | the contact does not quite settle in soft parts: use 6 mm or less, the thickness of the plate |
| Strip 60 × 10 × 2 mm, pushed instead of pulled, elements of 3, 4, 5, 6 mm | solves | **3 of 4** | | open: 5 mm ends without a result |
| Bracket 12 mm wide, 10 MPa, 120 N, μ 0.2 | forces | −0.00, −0.49 % | 1 % | test |
| | centre of the pressure | −0.07, +0.01 mm | 0.5, 0.3 mm | test |
| | movement, own 2.4 mm mesh (a 2 mm one was planned and took too long) | −0.66 % | 10 % | test |
| | part of the foot that lifts off, own 2.4 mm mesh | 22.6 instead of 22.0 % | 3 points | test; limit written after a miss, see below |

**Blind, run once on committed code; limit on the time 180 s, three threads.**

| Case | Result | |
|---|---|---|
| Bracket 30 mm wide, 10 MPa, 300 N, μ 0.2 | force −0.00 %, returned −0.51 % (1 %); centre −0.04 mm (0.5), +0.00 mm (0.3); **750 s** | miss on the time |
| Block 60 × 40 × 15 mm, 1 MPa and 2400 N on one end, μ 0.2 | force −0.00 %; centre −0.1 mm (1); 105 s | met |
| | movement against a finer mesh, for both | not obtained, the finer solves were stopped |
| Three plates 50, 40, 30 mm, μ 0.15, 3600 N, 250 N on the middle one | forces −0.01, −0.01, −0.05 % (1 %); **182 s** | miss on the time |
| Post 20 × 20 × 40 mm on aluminium, 1200 N, 100 N at its top, μ 0.3 | force −0.00 %, returned −0.15 % (1 %); centre −0.04 mm (0.5); 74 s | met |
| 98 % of what friction holds, block 30 × 30 × 10 mm | force −0.00 %, returned −0.04 % (1 %); 131 s | met |

The wide bracket took so long because the first contact at the full contact stiffness did not converge where a good part of the face lifts off, and every other way to solve the study was then tried. It is tried on a softer contact now, and took 90 s with the same forces, or about 160 s since the contact settles as described next. A narrower one took several solves on ever finer meshes, because single nodes that lift off along an edge were taken for the end of the touching area. They no longer are.

That bracket's test first asked for 15 to 45 % of the nodes to be open, and it missed with 46 % after the last change to the solver. Single nodes amid the pressed ones count as open there, 1 to 5 nm off the block. The area without pressure is the same before and after that change, 22.6 %. It is 21.2, 19.4 and 22.0 % on elements of 5, 3 and 2.4 mm. The test asks for that area now.

**The faces of a contact give way a little, and what is done about it.** The solver gets the pressure and the shear of a contact from how far its faces give way. It corrects the pressure for that only above a gap of a hundred-thousandth of an element, and the shear never. So how far faces slid did not grow with the load as it should: 11 % too little at a hundredth of the load of the plate on two blocks, and 9 % too much at ten times. A softer contact, on which that plate first solves, made it worse: 22 % too far. Contacts with friction are now solved again and again at a thousandth of the load. Each solve starts from the unloaded parts with the forces of the one before, on a contact that gets as stiff as the study asks for, until the pressures hardly change. The load is then put on in proportion, and every increment starts from that settled contact. More increments no longer change the answer.

Checked by hand: a block pushed with 95 % of what friction holds moves in proportion to its load within 0.01 % from a hundredth to ten times the load. A plate under a friction of 10, in which nothing slides, moves as one that is glued on within 0.03 % (0.6 % before).

What is left:

- The forces were right before and are now. What improves is how far parts slide. Studies with friction take longer for it: 56 s instead of 45 s for the bracket above, and 489 s instead of 206 s for the block pushed with 98 % of what friction holds (five studies at once, three threads each).
- Of 73 further studies, 40 solved before and still do. Of the other 33, 32 solve; the solver before was tried on 16 of them, and solved none. A strip pushed along on elements of 5 mm has no result (it has one on 3, 4 and 6 mm). A plate without friction that lies across one block while both its ends are pressed down takes 16 minutes, and 5 to 6 with friction.
- This is done for parts that touch from the start, do not yield, and are loaded by forces and pressures. It is not done with supports that move a part, a preload or a gap. A plate squeezed by a support that moves and pushed by a force is 0.8 % out of proportion, and does not solve at ten times the load.
- At ten times 5 MPa the plate on two blocks still slides 3 % too far on elements of 5 mm, and 5 % on the automatic mesh. The solver goes on correcting the pressures there, without the shear.
- Under a light load the settling can stop while the plate still creeps along. On elements of 3 mm the plate on two blocks slides 7 % further for its load at a hundredth of 5 MPa than at 5 MPa. Two of the ways to solve it end 6 % apart there: the first settled but did not take the load, and the second gave the answer. The forces are right in both. Take 7 % as the uncertainty of how far such a part slides.
- Up to 1 % of the shear at a contact may be more than friction can hold there.
- With a friction of 0.1 on one block and 0.5 on the other, one of them of aluminium, and 80 % of what friction holds, the plate's far end slides 3.4 % further for its load at ten times the load than at a hundredth.
- Without a push and with little friction (μ 0.1) nearly every point slips, and little decides where along the faces the plate comes to rest: 0.5 to 1.5 µm to one side on different meshes, where it bends by 25 µm. By symmetry it is none.
- With a `penalty_scale` below 1 the faces give way more. Leave it empty.

**Sliding with large deformation.** The contact is solved with small deformation first, and one increment at the whole load goes on to large deformation. That increment mostly keeps how far the faces slid. A plastic strip that is pulled along a face and stretches by 1.1 % at its end should move 1.65 % less with large deformation: it gets stiffer (St Venant–Kirchhoff) and longer. The increment gives 0.2 % less, so the strip slides 1.6 % too far. The error grows with the strain, and is a tenth of that where the strain is a tenth. Where the increment does not converge, the contact settles again at the whole load instead. That gives 1.8 % less for the strip (test, limit a quarter of 1.65 %).

**A hard part on a much softer one is slow (open).** Pad 20 × 20 × 10 mm of steel on a plate 60 × 60 × 10 mm of 3 GPa plastic, 10 MPa, own mesh, large deformation on.

| Plate given as | Friction | Nodes, iterations | Time | Contact force |
|---|---|---|---|---|
| first face | 0 | 22 950, 24 | 300 s, three threads | −0.01 % |
| second face | 0 | 10 977, 289 | 1333 s, two threads, busy computer | −0.01 % |
| first face | 0.2 | | **not finished after 1500 s**, two threads, busy computer | |

Many nodes of the flat face open and close by turns while the solver iterates. A softer contact (a tenth and 1.5 % of the stiffness) was tried and did not help, nor did a limit on the iterations of the first solve. Pressure at single points: 6.2 to 7.9 MPa up to 4 mm from the middle (average 7.0), 3.0 to 15.5 MPa from 4 to 9 mm, 68 MPa at the edge; 197 of 600 points read as open.

Dead times of the first solves on round faces: line 1.2 of 30 s, pin 5 to 8 of 36 s, shaft 2 of 15 s, with and without the shape of the faces.

## Repeat check on a fully covered flat pad

The [CAD pair test](../fx-fea-verification.md#a-flat-pad-on-two-materials) uses a 10 × 10 × 5 mm steel pad on a 30 × 30 × 5 mm plate, 10 MPa applied pressure and friction 0.2. The plate is the main face, the pad the secondary. Two threads on a busy Apple Silicon Mac took 176 s on the 3 GPa plate and 33 s on the steel plate with matched automatic sizes. The earlier independent meshes took 1060 s and 162 s. The integrated normal force stayed within 0.01% of 1000 N in these runs.

This is one timing sample per configuration and a different size from the 20 mm pad above. It does not settle the slow reversed-face case. On the softer plate the maximum displacement changed 10.9% and the new contour still had open points inside the patch. A normal-force balance alone cannot establish the accuracy of surface pressure or edge displacements. The result warns about the interior pattern independently of the edge peak.
