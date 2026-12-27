# Mesh points on round faces: record of the check

Peak stresses at holes, bores, fillets and notches could read far too high, because the mesh did not follow the
round face. Fine elements had it most, but default meshes of round bores had it too (next section). All of it is
repaired since 2026-12-27.

## Round bores at the default size

A ring of 10 mm bore radius, 30 mm outer radius and 10 mm height, held at its outside, with 10 MPa in the bore. The
corners of its facets were moved by the last digit of the number, as rounding errors do, which gives the mesher another
mesh each time. 16 such rings, highest von Mises stress:

| Elements | Before | Now |
|---|---|---|
| Default | 9 of 16 read 6 to 28 % too high (15.45 to 18.65 MPa), 3 of the 9 without a warning | all 16 between 14.53 and 14.63 MPa, no warning |
| 5 mm | 4 of 16 read too high | all 16 between 14.53 and 14.59 MPa, no warning |

So a study of a round hole could read its peak up to about a quarter too high by chance. This was found on 2026-12-27,
after the checks below had been written, by a test of a bearing load that failed on another computer: the force on such
a bore was also placed wrongly, because some of its points were not on the bore. A test now holds six of these rings within 1 % of one another.

## Limits, written before the runs (2026-12-26)

Poisson 0, largest principal stress against our own converged 2-D figures (net or gross factor in
brackets). Shapes drawn with facets as coarse as the app sends them: chord tolerance 0.002 of the
diagonal of the part's box, and at most a quarter turn per facet.

| Case | Element size on the round face | Limit |
|---|---|---|
| Flat bar 60 to 40 mm, 8 mm thick, fillet r 4 (net 2.2950) | r·pi/8, /16, /24, /32 | each within 3 %, the finest within 2 % |
| Plate 200 × 50 × 5 mm with a 10 mm hole (gross 3.15257) | r·pi/32 | within 2 % |
| Two half-round notches r 5, plate 150 × 50 × 5 mm (gross 3.03606) | r·pi/32 | within 2 % |
| Two U notches r 0.5, 5 deep, same plate (gross 7.9795) | r·pi/8, /16, /24, /32 | none more than 5 % high, or the result carries the new warning |
| Round shaft 30 to 20 mm, fillet r 2 (torus) | fine | meshes without a refusal; volume error against the exact volume not worse than before |
| A part with a round (sphere) end, and one with a cone | fine | the same |
| All of these at the default size | none given | exactly the same numbers as before (given up on purpose for some parts, see "Default meshes that change") |
| Meshing time | all | at most 10 % or 1 s more, whichever is larger |
| Worst element after a repair (added after the review) | all | smallest scaled Jacobian at least the smaller of the mesher's and 0.1 |

## What was wrong

The mesher works on the flat facets of the part and moves its points onto the true round faces at
the end. A facet on a 4 mm fillet turns about 45 degrees, so its middle lies 0.3 mm beside the round
face. Where the elements are smaller than that, many of those moves would crush an element, and the
mesher leaves them out. The points stay between facet and face, and the face gets small notches the
part does not have. The finer the elements, the more notches, and the higher the false peak. The
only sign of it was the general warning about a stress jump, which asks for a finer mesh.

A second fault adds to it on a round drawn with very few facets, such as the bottom of a narrow U
notch (two facets for half a turn): long straight edges stay across the round and cut into it.

A third is smaller. Points on a smooth joint between two round faces (two faces of one torus, a ball
end and its pin) stay on the facets. The mesher counts neither these points nor the straight edges.

## What the solver does now

Right after a body is meshed, the solver counts itself which points lie beside the round face they
belong to: corners, points on joints, and the middles of edges. Where the mesher reports points off
their faces, or a point lies beside its face by more than a twentieth of the elements there, it moves
them the rest of the way (`crates/worker/src/true_surface.rs`). It halves the edges that span more
than about 36 degrees of a round face, moves the points in steps of at most half an element,
together with the points round them, and mends the elements there: it smooths them, joins their
corners anew, or draws two points into one. These are the mesher's own checked operations, so each
step leaves a mesh without a turned-over element. A point on two faces stays on both, flat faces
stay flat, sharp edges stay sharp. The nodes in the middle of edges are then placed as the mesher
places them, and everything the report says about the mesh is worked out anew.

**When the new mesh is taken.** Only if all of these hold; otherwise the mesher's mesh stays:

- no element is turned over;
- the worst element is not much worse than the mesher's worst (smallest scaled Jacobian at least the
  smaller of the mesher's and 0.1, and a smallest height of at least a quarter of the mesher's);
- the points lie nearer their faces, counted in the same way in both meshes.

**When it gives up.** As soon as a step brings the points less than a third of the way it should
while most of the way is left, or at once where the way is more than five steps long. That is so in
walls much thinner than the gap between facet and face. It cost 0.15 s on a mesh of 2 s and 1.7 s on
one of 30 s (21 s before this rule). A body with fewer than 100 such points is always tried to the
end.

A smooth movement of the points alone, with the elements left as they are, was the first idea. It
is not enough: the elements that fill the gap between facet and face become flat, and the long edges
have to be cut in two. Finer facets for the mesher were the other choice. They would change the
meshes at the default size, and need new triangles on the flat faces next to each round.

A body whose points are all on their faces, or beside them by less than a twentieth of an element
and not counted by the mesher, comes out bit for bit as before.

**The new warning.** Where points stay beside a round face by more than a twentieth of the elements
there, the result says so, in place of "refine the mesh" for that face: "The mesh does not follow the
round face 'X': points lie up to 0.13 mm beside it, where the elements are 0.064 mm wide. That
leaves notches the part does not have, so the peak stress there can read far too high, and smaller
elements can make it worse. Use elements of about 0.2 mm on it." The twentieth is measured: one
point at the peak of the fillet pushed out by 0.05 of an element raised the peak by up to 2 %, 0.1 by
about 5 %, 0.2 by about 9 %. Studies of frequencies and buckling do not get it; a thermal study
speaks of the heat flux.

A size only helps where the study asks for smaller elements than that size. The mesher never makes
elements larger than its own choice, so a larger size than that changes nothing. In the other cases
the last sentence says what does help:

- In a thin wall: "The wall there is only about 0.061 mm thick, so another element size does not
  help: solve the part as a thin shell, or solve again with finer facets, a chord tolerance of about
  0.02 mm (`tolerance_absolute_mm` of `sim.solve`)."
- In a thin wall where the study asks for smaller elements than the wall itself brings: "The wall there is only about
  0.15 mm thick: do not ask for elements smaller than about 0.075 mm there. If that does not help, solve the part as a
  thin shell, or ..." The mesh is then sound in the tube below.
- Elsewhere: "Another element size does not help there: solve again with finer facets, a chord
  tolerance of about ..."
- Where the mesher has taken points right across a wall: only "solve the part as a thin shell". On a
  tube of 60 mm, 1 mm thick and 250 mm long, neither elements of 2 mm nor two or three times the
  facets gave a sound mesh.

The app has that setting only in the command `sim.solve` (also over MCP), not in the panel. It was
tried on rings with walls of 0.06 and 0.1 mm: with a tolerance of a third to a half of the wall no
point lay beside a face, and the mesher's own mesh stayed as it was. The refusal of a mesh with more
than 20 % too much volume gives the same advice in place of "set a smaller element size" where the
wall is the cause.

## Thin walls

A tube of 5 mm radius under pressure, 45 degrees of it, drawn with one or two facets, and rings of
2 mm radius on a plate, at the default size unless given. "First version" is an earlier state of the repair, before its reviews.

| Wall | Gap of the facets | First version | Now |
|---|---|---|---|
| Tube 0.25 mm | 0.40 mm | smallest scaled Jacobian 0.012, 7 slivers | 0.249, no point beside |
| Tube 0.2 mm, one facet | 0.40 mm | solved with 0.012 and a useless size (review: 202 % too high) | refused, "44% more volume", with the advice above |
| Tube 0.2 mm, three to six facets, as advised | 0.04 to 0.01 mm | | solved: 26.03 MPa, 26.02 MPa by Lamé |
| Tube 0.2 mm, two facets, elements 0.07 mm | 0.10 mm | 0.012, 24 slivers | 0.193, no point beside |
| Tube 0.15 mm, two facets, elements 0.05 mm on both faces | 0.10 mm | 17 slivers, no warning (review) | 0.103, 24 points left, 69.7 MPa where Lamé gives 34.35 (118 MPa without the repair), with the warning |
| The same at the wall's own size | 0.10 mm | | 34.36 MPa, no point beside |
| Ring 0.1 mm | 0.15 mm | 0.013 | 0.241, no point beside |
| Ring 0.06 mm | 0.15 mm | 0.012, 21 s added | the mesher's mesh (0.180), 1.7 s added, with the warning |

## Results (Poisson 0, largest principal stress against the reference)

"Beside" counts the points beside the round face and the edges the mesher left straight there.

| Case | Size | Before: beside | Before: peak | Now: beside | Now: peak | Limit | |
|---|---|---|---|---|---|---|---|
| Fillet r 4 | default | 0 / 0 | −1.25 % | the same | −1.25 % | the same | met |
| | r·pi/8 | 0 / 0 | −0.06 % | the same | −0.06 % | 3 % | met |
| | r·pi/16 | 1 / 0 | +2.20 % | 0 / 0 | +2.20 % | 3 % | met |
| | r·pi/24 | 17 / 24 | **+4.76 %** | 0 / 0 | +1.00 % | 3 % | met |
| | r·pi/32 | 114 / 375 | **+11.60 %** | 0 / 0 | +0.47 % | 2 % | met |
| Hole 10 mm | default | 0 / 0 | −1.06 % | the same | −1.06 % | the same | met |
| | r·pi/8 | 0 / 0 | −1.51 % | the same | −1.51 % | | |
| | r·pi/16 | 2 / 0 | −0.38 % | 0 / 0 | −0.29 % | | |
| | r·pi/24 | 17 / 11 | +3.28 % | 0 / 0 | +0.42 % | | |
| | r·pi/32 | 41 / 109 | **+24.93 %** | 0 / 0 | +0.15 % | 2 % | met |
| Half-round notch r 5 | default | 0 / 0 | −1.91 % | the same | −1.91 % | the same | met |
| | r·pi/8 | 0 / 0 | −0.78 % | the same | −0.78 % | | |
| | r·pi/16 | 0 / 0 | +0.31 % | the same | +0.31 % | | |
| | r·pi/24 | 1 / 0 | +0.27 % | 0 / 0 | +0.27 % | | |
| | r·pi/32 | 8 / 11 | **+19.32 %** | 0 / 0 | +0.14 % | 2 % | met |
| U notch r 0.5 | default | 0 / 10 | −8.66 % | 0 / 0 | **+5.85 %** | the same | **missed** |
| | r·pi/8 | 42 / 190 | **+15.61 %** | 0 / 0 | +2.26 % | at most +5 % | met |
| | r·pi/16 | 176 / 648 | **+39.84 %** | 0 / 0 | +1.34 % | at most +5 % | met |
| | r·pi/24 | 403 / 1397 | **+71.94 %** | 0 / 0 | +1.08 % | at most +5 % | met |
| | r·pi/32 | 579 / 1942 | **+90.29 %** | 0 / 0 | +0.37 % | at most +5 % | met |

None of the results "now" in this table carries the new warning.

## Default meshes that change

A default mesh is mended where the mesher counts a point as off, and also where a point, or the middle of a straight
edge, lies more than a twentieth of an element beside its round face. The first version left the second kind alone, but
ten straight edges cut across the bottom of the U notch by up to half its width. That gives up the limit "exactly the
same numbers as before" for such parts. Examples:

| Part, default size | Before | Now |
|---|---|---|
| U notch r 0.5 | −8.66 %, with the stress-jump warning | +5.85 %, no warning; 6,984 to 7,313 elements |
| Pin with a ball end | joint points up to 6 % of an element beside, volume error −0.043 % | on both faces, −0.003 %; same number of elements |
| Block with a ball-ended hole r 2 | 7.866 MPa | 7.871 MPa |
| Plate 80 × 80 × 3 mm with 4 × 4 holes d 3 | 13.014 MPa | 13.013 MPa |
| Plate 200 × 50 × 5 mm with a 10 mm hole, drawn in the app (12.610 MPa) | 12.755 MPa, +1.15 % | 12.722 MPa, +0.89 % |
| Shaft with a fillet r 0.8, drawn in the app | 135.665 MPa | 135.665 MPa, 3,919 to 3,940 elements |

In the tests the fillet, the hole, the half-round notch, the shaft r 2 and the cone, whose points are all on their faces,
keep their default meshes bit for bit.

**The U notch r 0.5 now reads 5.85 % high at the default size.** That is nearer than −8.66 % and on
the safe side, but over the 5 % the table above allows for the given sizes. The elements there span
up to 36 degrees of the round, and how they fall decides a few per cent. Nine U notches, against the
mean of our own meshes at r·pi/16 and r·pi/20 (these read about 1 % high themselves):

| r in mm | 0.4 | 0.45 | 0.5 | 0.55 | 0.6 | 0.7 | 0.8 | 0.9 | 1.0 |
|---|---|---|---|---|---|---|---|---|---|
| Before | −9.8 % | +1.9 % | −9.7 % | +1.9 % | +6.3 % | −3.8 % | −7.3 % | +0.3 % | +0.1 % |
| Now | +4.9 % | +3.1 % | +4.7 % | +1.4 % | +4.0 % | +0.7 % | +4.3 % | +1.9 % | +3.3 % |

For r 0.5 a size of r·pi/8 or finer on the notch brings it within 2.3 % at all ten sizes solved. 39
default meshes from r 0.3 to 1.06 mm were made: none leaves a point beside the notch.

**Joints between round faces matter little for the peak.** Where only such points were beside, moving
them changed the peak by at most 0.1 %: torus fillet r 0.8 on a shaft (default, r·pi/8, r·pi/14) and
the ball-ended hole (default, r·pi/12). What such meshes read too high comes from their
size. Straight edges matter more: the plate with 4 × 4 holes at 0.45 mm reads 12.93 MPa instead of
13.57 MPa; finer meshes give 13.05 to 13.09 MPa.

Other shapes (faces: torus, sphere, cone), each with quadratic and with linear elements: all mesh
without a refusal, every element is valid and no point is left beside its face.

| Part | Size | Beside, before | Volume error, before | Volume error, now |
|---|---|---|---|---|
| Shaft 30 to 20 mm, fillet r 2 | default | 0 / 0 | the same mesh | the same mesh |
| | r·pi/24 | 16 / 43 | −0.000384 % | −0.000511 % |
| | r·pi/32 | 74 / 166 | −0.000241 % | −0.000507 % |
| Pin with a ball end r 5 | r·pi/40 | 12 / 0 | −0.008733 % | −0.000033 % |
| Pin with a cone | r·pi/32 | 1 / 0 | −0.000001 % | −0.000001 % |
| Fillet r 4 | r·pi/32 | 114 / 375 | +0.001487 % | 0.000000 % |
| Hole 10 mm | r·pi/32 | 41 / 109 | +0.002092 % | +0.000001 % |
| U notch r 0.5 | r·pi/32 | 579 / 1942 | +0.002034 % | 0.000000 % |

**The shaft misses its volume limit, by the letter.** Its volume error is larger than before by
0.0003 of a percent. Before, extra material in the hollow of the fillet made up for part of what the
mesh leaves out at the two outer cylinders, whose elements are large and unchanged. The volume
between the mesh and the fillet itself fell from 0.000296 % to 0.000004 % of the part (r·pi/32). The
test therefore allows an error of 0.001 %; the limit in the table above stands as it was written.

**Meshing time** (one run each, 3 threads, a computer in use):

| Case | Mesher | Added |
|---|---|---|
| Any body whose points are on their faces | | 0 to 0.01 s |
| Fillet r·pi/16, /24, /32 | 1.08, 1.09, 1.87 s | 0.04, 0.09, 0.22 s |
| Hole r·pi/32 | 1.33 s | 0.10 s |
| Half-round notch r·pi/32 | 0.86 s | 0.07 s |
| U notch default, r·pi/8, /16, /24, /32 | 0.78, 1.30, 1.87, 4.63, 4.28 s | 0.23, 0.15, 0.24, 0.64, 0.78 s |
| Shaft r·pi/32 | 3.10 s | 0.28 s |
| Pin with a ball end r·pi/40 | 1.04 s | 0.10 s |
| Pin with a cone r·pi/32 | 1.25 s | 0.05 s |
| Plate 80 × 80 × 3 mm, 4 × 4 holes d 3, default | 3.63 s | 0.28 s |
| **Plate 160 × 160 × 3 mm, 8 × 8 holes d 3, default** | 12.3 to 13.9 s | **2.8 to 3.2 s** |
| Ring, wall 0.1 mm, on a plate, default | 20.9 s | 2.4 s |
| Tube, wall 0.15 mm, elements of 0.05 mm | 14.1 s | 6.7 s |
| U notch r 0.5, linear elements, r·pi/34.2 | 6.8 s | 3.4 s |

The last four are over the limit (10 % or 1 s, whichever is larger).

**The plate with 64 holes** has points beside every hole at the default size, so all of it is mended:

| | Without the repair | First version | Now |
|---|---|---|---|
| Elements | 88,972 | 101,786 (+14 %) | 93,592 (+5 %) |
| Entries of the solver's factor | 299 million | 347 million (+16 %) | 317 million (+6 %) |
| Largest memory | 5.7 GB | 6.7 GB | 6.1 GB |
| Meshing in the solver | 14.4 s | 20.1 s | 16.8 s |
| Whole solve | 24.9 s | 31.7 s | 28.3 s |
| Peak von Mises stress (6.61 to 6.65 MPa refined) | 7.10 MPa | 7.07 MPa, new warning | 7.01 MPa, no point beside |

So the repair can add about 6 % to the size of the solve and a fifth to the meshing time on a part
with many small holes. A part just under the memory limit before can be refused now.

## Through the app

The same bar, built and solved through the app's command line (peak von Mises stress; repeated with
the present version, the same figures):

| Size on the fillets | Before | Now |
|---|---|---|
| default | −0.26 % | −0.26 %, the same mesh |
| r·pi/8 | +1.57 % | +1.57 %, the same mesh |
| r·pi/16 | +0.55 % (3 points beside) | +0.55 % |
| r·pi/32 | **+26.5 %** (92 points, 268 edges) | +0.55 % (none beside), no warning |

Other studies of that bar, before and after, solved through the app. These and the pin below were run
with the first version and not repeated:

| Study | Size | Before | Now |
|---|---|---|---|
| Thermal, highest heat flux | r·pi/32 | 63,950 W/m² (99 points beside) | 51,050 W/m² (none beside) |
| Thermal, for comparison | r·pi/16 | 51,340 W/m² | 51,340 W/m² |
| Two bodies tied, pull through the joint | r·pi/32 | +14.2 % (96 points beside) | +0.5 % (none beside) |
| Topology, compliance after 15 steps | r·pi/24 | 4.288 mJ (29 points beside) | 4.281 mJ (none beside) |
| Drop on the wide end, linear elements, peak at the floor | r·pi/24 | 400 MPa (19 points beside) | 409 MPa (none beside) |
| First frequency | r·pi/32 | 344.27 Hz (92 points beside) | 344.26 Hz (none beside) |

Every solid study takes the same path: bodies are meshed one by one, then put together. Ties and
contacts share no points between bodies, so moving the points of one body cannot tear a joint.
Shells and flow studies are not meshed this way.

A pin of 10 mm tied into its hole in a 100 × 50 × 5 mm plate, one material, pulled (the stress is
1 MPa everywhere):

| Size on both round faces | Before | Now |
|---|---|---|
| default, r·pi/8 | 1.025, 1.030 MPa | the same meshes |
| r·pi/32 | 1.069 MPa | 1.069 MPa |
| 8 sizes from r·pi/40 to r·pi/50 | refused: "a partial or mismatched overlap" | the faces match; too large for this computer's memory |
| r·pi/42 | small enough to solve (not solved) | too large for this computer's memory |
| r·pi/44 | 1.121 MPa (13 points beside) | too large for this computer's memory |
| r·pi/44, the two sides of the tie exchanged | | 1.057 MPa (none beside) |

So two of these studies fitted into the memory before and do not now. The cause is which face the
tie takes as its main one. With the hole's face as the main one the solve needs up to 1.75 times the
memory, with or without the repair: at r·pi/38 it is too large in both. On round faces the solver
keeps the main face the user chose, unless the tie is only sound the other way round. The points
beside the face at r·pi/42 and /44 made it exchange the two, which happened to be the cheaper way.
Now the faces match, and it keeps the choice. Taking the pin's face as the main one gives the
smaller solve again.

## Sizes between those of the table

A small change of the size changes the mesh a good deal, so many sizes were tried.

- Six parts (all but the U notch) at 22 sizes each from r·pi/9 to r·pi/45: no point stays beside its
  face at any size, and the repair adds at most 0.6 s.
- The U notch at 31 sizes from r·pi/5 to r·pi/14: no point stays beside its face, at most 0.3 s.
- The U notch at 69 sizes from r·pi/9 to r·pi/46: 67 are clean, also the three that the first version
  left with points (r·pi/37.1, /37.9 and /43 now read +0.95, +0.73 and +1.69 %). At two very fine ones
  (r·pi/38.6 and /44.29, elements of 0.04 mm) the repair gives up after 0.1 and 1.2 s. They keep the
  mesher's mesh and read 208 % and 89 % high, with the warning and the size that works, 0.196 mm.
  There the mesher itself makes clusters of elements much smaller than asked. The first version read
  71 % and 92 % high there, with slivers and 10 s more.
- Linear elements, all seven parts at 11 sizes: one of 77 meshes leaves points, the U notch at
  r·pi/34.2 (8 points, with the warning).
- The U notch with linear elements at 75 sizes from r·pi/24 to r·pi/48: 13 leave between 1 and 28 points, all with the
  warning. The repaired mesh reads the peak nearer in 12 of them, on average 6 % off where the mesher's reads 49 % too
  high, and farther in one: r·pi/34.2 reads 127 % too high, and 93 % without the repair. A review asked for a rule that
  keeps the mesher's mesh there. Every rule that did would also have thrown away some of the 12, so there is none.
- The smallest scaled Jacobian after a repair is 0.18 or more with quadratic elements, and 0.10 or more in the linear
  meshes that keep points beside.

## Still open

- Very fine elements on a very sharp round (above) can leave points beside the face, and the peak can then read up to
  three times too high. The warning says so and gives a size that works.
- On the U notch at sizes finer than r·pi/23 the repair often takes longer than the limit: 1.0 to
  2.3 s where the mesher takes 5 to 12 s (11 of 69 sizes), 3.5 s of 11.3 s at worst (r·pi/37.1). One
  coarser size is just over it (r·pi/11.3: 1.02 s of 5.1 s).
- The U notch was not checked at every size: a tiny change of the size gives another mesh, so a size
  that leaves points beside the face can turn up below r·pi/14 too. The warning is there for it.
- A tie on a round face with very fine elements can need more memory than before (above). Exchanging
  its two sides helps. The solver could choose the cheaper side itself, but that would change
  results at the default sizes, so it is left for a separate decision.
- Points beside a round face by less than a twentieth of an element, which the mesher does not count,
  are neither moved nor told. By the figures for the warning such a point changes the peak by up to
  2 %.
- The advice on finer facets is a command setting; the panel has no field for it.
- Free-form faces reach the solver as flat facets only, so nothing can be moved onto them.
- At the default size narrow U notches read up to about 6 % high (above): too few elements, not this
  fault. No warning says so for r 0.5. The test of that case allows 8 %, only so that it does not get worse; it is not
  the limit, which was 5 % and is missed.

## How it was checked

- Tests on round faces: `crates/worker/src/curved_cases.rs` in the worker. The whole suite of the worker passes with them.
- One older test changed: it asked that all seven parts keep their default meshes. It now asks that of
  the five whose points are on their faces, and that the other two are the U notch and the ball end.
- The references are our own converged 2-D figures, listed with the limits above.
- Two reviews ran the solvers before and after side by side. A drop on the repaired notch needs fewer time steps than
  before (52,483 in place of 81,681), and a contact on a ball end reads the same.
