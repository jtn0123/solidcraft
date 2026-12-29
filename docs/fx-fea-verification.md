# SolidCraft FEA verification protocol

The [end-to-end tests](../crates/fx-engine-fea/tests/end_to_end.rs) create solids and run `sim.solve` with the real worker. The analytical checks compare summaries and fields with independent formulas, including a cantilever with separate experimental checks and nine nonlinear benchmarks (yielding, contact and friction). Three compare modal frequencies with measurements on a clamped aluminium cantilever and three free-free steel specimens. One compares the drag of a sphere with the published standard curve. One compares stress concentration with photoelastic measurements on two polycarbonate plates. One compares stiffness and hole-edge stress with measurements on three types of perforated steel column. A pass covers only the listed geometries, loads and outputs. These checks give no general accuracy bound for local stress peaks, complex supports, material behaviour or contact.

The limits as they were written before the runs, with every result, are in [fx-fea-limits](fx-fea-limits/README.md).

## Reproduce the checks

Run from the SolidCraft root with a clean sibling `../fea-worker` checkout at the [pinned revision](../crates/fx-engine-fea/fea-worker.rev) and both projects’ locked dependencies available offline.

```bash
(
  set -eu
  git rev-parse HEAD
  git status --short
  worker="$(cd ../fea-worker && pwd)"
  pin="$(grep -E '^[0-9a-f]{40}$' crates/fx-engine-fea/fea-worker.rev)"
  test "$(git -C "$worker" rev-parse HEAD)" = "$pin"
  test -z "$(git -C "$worker" status --porcelain)"
  (cd "$worker" && cargo build --locked --offline --release --bin fea-worker --target-dir target)
  export FX_FEA_WORKER_BIN="$worker/target/release/fea-worker" RUST_MIN_STACK=8388608
  "$FX_FEA_WORKER_BIN" version --json
  cargo test --locked --offline -p fx-engine-fea --test end_to_end -- \
    analytical_ cad_to_worker_curved_quarter_cylinder_lame_gate experimental_ --nocapture --test-threads=1
)
```

Keep the app revision, local changes, worker version JSON and test output together. Require `worker_git_rev` to match the pin for its full reported length (at least eight characters). Accept only **41 tests passed, zero failed, zero ignored**. The three filters select 31 `analytical_` tests, the quarter cylinder and nine `experimental_` tests. Read the Princeton cantilever diagnostics even on a passing run. The edgewise tip and parts of the measured deflection profiles remain unresolved.

### Short development checks

With the release worker built at the pinned revision, use the focused command during development.

```bash
scripts/fx-local-ci.sh --focused
```

The focused run checks the FEA libraries and six CAD cases. It covers the axial bar, automatic meshing of a round cantilever, mesh convergence and export, an unresolved corner, fatigue after an alloy change, and shell fatigue with and without a risk of buckling. All six CAD cases must run and pass. Use `scripts/fx-local-ci.sh` for the full integration suite, UI checks, replays and CLI smoke test. Its FEA test stage defaults to three cases at once with two solver threads per case. A single-job run defaults to one of each. To limit parallelism explicitly, set `RUST_TEST_THREADS` and `FIELDCRAFT_THREADS`.

On one Apple Silicon Mac, the same 609 focused checks took a median of 19.12 s with `--jobs 1` and 10.36 s with `--jobs 3`, 45.8% less time. After a warm-up, the job counts were 1, 3, 3, 1, 1 and 3. The full workspace checks ran in the background during all six trials. These times include the worker revision and protocol checks. A clean build and the full suite take longer.

The worker's four shell-joint tests took 91.19, 79.41 and 87.10 s with one shared solver thread, and 47.97, 44.23 and 43.86 s with three. The median fell by 49%. The largest resident set increased from 2.06 GB to 2.80 GB. These alternating trials use the same release binary and fixtures on one Apple Silicon Mac. They measure that group only. Test assertions count the actual solves and elements, so other processes on the machine cannot change a numerical pass into a timing failure.

## Analytical acceptance matrix

Use SI units. Compare signed values before taking absolute errors. Percentages use the reference magnitude unless specified. Every case must pass independently. The slender beam reference neglects shear deformation, the bar guides suppress bending and torsion, and heat flow is one-dimensional. The four cases in this table use quadratic meshes with a 4 mm target except for the 2 mm transient mesh. The remaining cases specify their own meshes below.

| Case | Setup and independent reference | Acceptance limits |
|---|---|---|
| Slender cantilever | Clamp x = 0. Load the tip face along z at ±10 N for each span of 160 and 240 mm. Width b = 12 mm, depth h = 8 mm, E = 200 GPa, ν = 0. Euler–Bernoulli gives I = bh³/12, travel w = FL³/(3EI) and slope θ = FL²/(2EI). | Below 1% error for every tip node’s z travel, top and bottom axial displacements ∓hθ/2 and strain energy Fw/2. Applied force (0, 0, F) and reaction (0, 0, −F) within 10⁻⁶ of load magnitude per component. |
| Guided axial modes | 8 × 8 mm bar, ν = 0, zero normal displacement at root and sides, free tip. Use (L in mm, E in GPa, ρ in kg/m³) = (100, 200, 8000) and (160, 72, 4500). For n = 1, 3, 5, f = n√(E/ρ)/(4L) and axial effective mass fraction = 8/(nπ)². | Below 1% error for each frequency, long-to-short frequency ratio (0.5), axial effective mass, participation magnitude and individual and cumulative axial mass fractions. Relative total mass error and transverse mass fractions below 10⁻⁵. Surface MAC above 0.999 per mode. |
| Steady conduction | 73 × 11 × 7 mm rod, insulated sides, fixed T₀ at x = 0 and convection to T∞ at x = L. Use (T₀, T∞) = (113, 17) and (11, 86) °C, k = 37 W/(m·K), h = 437 W/(m²·K). Flux q = (T₀ − T∞)/(L/k + 1/h), T(x) = T₀ − qx/k. | Heat rates +qA and −qA within 0.1% at fixed and convecting ends (area A, positive inward). Check total input and output magnitudes to 0.1% and relative imbalance ≤ 10⁻⁷. Check peak flux, surface vectors (q, 0, 0) and magnitudes within 0.1% of the flux magnitude, surface temperatures within 0.1% of the drop across the solid. |
| Transient conduction | 40 × 6 × 4 mm slab initially at 101 °C. Hold x = 0 at 21 °C and insulate remaining faces. Use α = 10⁻⁵ m²/s and backward Euler with 64, 128 and 256 equal steps to 64 s. | From 32 through 64 s, every history maximum and saved surface temperature within 0.4 K of the Fourier solution. Error in the final maximum must decrease on both refinements and stay below 1% of the exact insulated-end excess above 21 °C on every run. |

### Equilibrium and load reversal

Force and moment residuals divided by the magnitudes of F and FL respectively must each be below 10⁻⁶. At every surface node the three named displacement fields must equal the displacement vector component by component.

At each span, reversing the load must reverse mean tip travel and slope while preserving strain energy. Compute slope as the difference between the bottom and top mean axial tip displacements divided by h. Each comparison must have relative difference below 10⁻⁶, using the larger magnitude as denominator.

### Materials of the design and of a template

A panel test assigns the library's Aluminum to a 200 × 10 × 10 mm bar, clamps one end, pushes the other with 20 N, applies the bracket template and solves. The tip must move FL³/(3EI) with E = 68.9 GPa within 2%: 0.926 mm came out for 0.929 mm (−0.4%). The template's steel would give a third of it. Other tests check that each of the five templates keeps a usable material, body by body in an assembly, and that a result names both materials when a body is solved as another than the design's.

### Bonded rods with different meshes

Test two joints in a 100 mm bar with 10 × 10 mm cross section. Clamp x = 0 and apply F = ±1000 N along x at the opposite end. Use Tet10 targets of 3 mm on the left and 5 mm on the right. Set ν = 0 to eliminate lateral contraction. For each joint and load sign swap the main and secondary faces of the tie, giving eight fresh solves. Require different node counts on the two interface faces.

| Joint | Left material | Right material | Tip displacement | Strain energy | Minimum safety factor |
|---|---|---|---:|---:|---:|
| Transverse, x = 40 mm | Steel | Aluminium | ±10.57143 µm | 5.28571 mJ | 12 |
| 45° scarf, x − y = 45 mm | Steel | Steel | ±5 µm | 2.5 mJ | 25 |

Use E = 200 GPa and yield strength 250 MPa for steel, 70 GPa and 120 MPa for aluminium. The axial stress σ = F/A is ±10 MPa. Integrate the axial strain σ/E from the clamp. At the transverse joint displacement is continuous (±2 µm) while strain changes. The scarf joint uses identical materials so u(x) = σx/E on both sides. Transverse displacement vanishes and strain energy is F·u(L)/2.

Check every surface node on both bodies, including both sides of the tie. Require displacement vector error below 10⁻⁴ of tip travel. Check the largest and smallest principal stresses max(σ, 0) and min(σ, 0) and the von Mises stress |σ| within 10⁻⁴ of the stress magnitude. Require each body's peak von Mises stress, its safety factor (25 for steel, 12 for aluminium) and the assembly minimum within 10⁻⁴ relative. Require energy within 0.1%, applied load and opposite reaction within 10⁻⁴ N per component, and relative equilibrium error below 10⁻⁸.

**Scarf joint.** Require x − y = 45 mm within 10⁻⁷ m at every interface node. Sum triangle areas separately on each face in coordinates ((x + y)/√2, z). Each must agree with 100√2 mm² within 10⁻⁵ relative.

Only the tie transfers force between the two halves. Express the force on the left half two ways, from the negative clamp reaction and from the applied tip load. Project each onto the normal (1, −1, 0)/√2 and tangent (1, 1, 0)/√2 and divide by the corresponding face area. Both mean tractions must equal σ/2 (±5 MPa) within 10⁻⁴ relative. This infers averages by force balance. It does not measure the local traction distribution.

### Bending on a flexible support

Clamp a flexure of length a = 40 mm at x = 0 and tie its other end to a beam of length b = 160 mm. Both solids have a 10 × 6 mm section and ν = 0. Distribute F = −10 N along z over the free end. Keep the beam modulus E = 200 GPa and change the flexure modulus Eₛ from 200 to 50 GPa.

Use Tet10 targets of 4 and 5 mm on the flexure and beam, then 2.5 and 3.5 mm. For each mesh and modulus, use each side of the tie as the main face in turn, giving eight fresh solves. Require unequal node counts across the tie and more elements in each solid on refinement.

Set L = a + b and I = width × height³/12 with height h = 6 mm along z. Integrating the Euler–Bernoulli curvature F(L − x)/(Eₛ I) from the clamp gives the translation and rotation carried into the beam.

- Joint travel w = Fa²(3L − a)/(6Eₛ I) and slope θ = Fa(2L − a)/(2Eₛ I).
- Tip travel δ = w + bθ + Fb³/(3EI) and strain energy U = Fδ/2.

Average z displacement at the four corners of each joint face and the tip. On each joint face subtract the mean axial displacement of the top corners from that of the bottom corners and divide by h to estimate θ. Require both sides within 2% of w and θ, and δ, U and the change in δ between materials within 1% of theory. Limit differences across the tie and changes in w, θ, δ and U between meshes to 0.5% of the corresponding theoretical magnitude.

For each mesh and modulus, swapping the main and secondary faces must change tip travel by less than 10⁻⁵ of |δ|. Require applied and reaction forces within 10⁻⁵ N per component. Force and moment residuals must be below 10⁻⁶ of |F| and |F|L respectively.

**Bending stress away from the joint.** Sample every surface node at z = 0 or 6 mm in the bands 15 ≤ x ≤ 25 mm on the flexure and 65 ≤ x ≤ 160 mm on the beam. Allow 10⁻⁸ m at the coordinate limits. Require samples on both the top and bottom of each band. At each node the averaged von Mises stress must differ from |F|(L − x)h/(2I) by less than 5% of that value.

**Stress at the joint.** With ν = 0 neither solid strains sideways, so unequal moduli leave the beam stresses unchanged at the bond. With η = 2z/h − 1, the normal stress is |F|bhη/(2I) and the shear stress is 1.5|F|(1 − η²)/(width × h). At every node of both joint faces the averaged von Mises stress must lie within 2% of the outer-fibre stress |F|bh/(2I) of the resulting value.

**Stress jump.** At each surface vertex the worker measures the spread of unaveraged von Mises stresses from adjacent elements and divides the largest by the peak averaged surface value. Require less than 5%. This measures disagreement between elements and cannot by itself quantify the stress error.

Workers up to `b63ecc97` used a dual mortar tie here, which carries uniform but not linear tractions exactly on nonnested meshes. With the 50 GPa flexure on the finer mesh, the table compares it with the standard mortar tie that flat Tet10 joints in linear static studies now use.

| Finer mesh, 50 GPa flexure | Dual tie, flexure / beam as main | Standard tie, flexure / beam as main |
|---|---:|---:|
| Largest stress jump | 52.2% / 12.4% | 1.5% / 1.5% |
| Largest joint von Mises error | 10.7% / 8.6% | 0.6% / 0.6% |
| Tip travel | −1.826433 / −1.825822 mm | −1.825808 / −1.825808 mm |

This check covers ν = 0 only. The next section covers unequal lateral contraction. The real stress peaks along the edges of a joint between unlike materials have no reference here.

### Stress transfer across nonmatching joints

These checks run in the worker's own tests, on the assembled model without the CAD steps.

**Which joints use the standard tie.** A linear static study without contact uses it for every joint whose faces are flat, whose elements are Tet10 and whose secondary face lies wholly on the main one. The outline may be round, and the main face may be larger. The joint may touch supports along the model's axes, remote loads and other joints. The dual tie remains for curved faces, linear elements, joints whose secondary nodes belong to two joints, supports at an angle to the axes on the joint, and every other study.

The standard tie's equations are solved by iteration, which is slow where the main side is much softer than a coarser secondary side. If the main side is more than 10 times softer, the worker swaps the two roles and says so, provided that two single faces cover each other fully, the joint touches no support or other joint and the study has no remote load. Otherwise a joint whose equations do not converge falls back to the dual tie, with a warning. This was seen where the main side was 1000 times softer. A joint that needs more memory than the study allows also falls back, and the warning gives that reason.

**Exact cases.** Tie two blocks of nonnested Tet10 cells into a beam and apply the exact displacement at its root and the exact traction elsewhere. The cases are uniform tension, bending about both axes, a beam turned in space, a second body cut into two or more strips that each cover part of the main face, and supports on one, two or all sides of the joint. Each runs with either side as the main one. Displacement, energy, stress at the integration points and at the joint's nodes, and force and moment balance must agree with the exact solution within 10⁻⁸.

**Round outlines.** Along a round edge the two meshes follow the circle with different curved element edges, so a mesh cannot carry the traction exactly. The nodal values of a known displacement field are made the solution of the assembled model: the forces are the stiffness times those values, less the traction over the joint. The test integrates that traction itself and takes only the list of faces and the Gauss points from the worker's libraries. Whatever the solved stress then differs by is the tie's error. The fields are a uniform stress with all six components and bending. A round boss on a plate must stay within 0.1% of the joint's highest von Mises stress, and two round bars or quarter tubes end to end within 0.5%, with either side as the main one. The largest errors are 0.017% and 0.30%.

**Unequal moduli and Poisson ratios.** Let both bodies carry σxx = cz, and let body i also carry σyy = bᵢz, with no other stress. Equilibrium holds without body forces, and the strains are linear, so they are compatible within each body. In the joint's plane εyy = (bᵢ − νᵢc)z/Eᵢ and εzz = −νᵢ(c + bᵢ)z/Eᵢ. Requiring both to agree on the two sides gives one pair b₁, b₂, and the displacement follows by integration. Three material pairs are used: 70 and 200 GPa with ν = 0.22 and 0.30, the same pair reversed, and 110 and 45 GPa with ν = 0.26 and 0.35. This solution is derived here. No published reference for it was found or read. The limit is again 10⁻⁸; the largest error is 8 × 10⁻¹⁰, against 0.5 to 7.6% of the bending stress with the dual tie.

**The warning.** Where the dual tie remains and the two meshes are not nested, the worker solves for the correction the standard tie would make in the two layers of elements around the joint. It warns when the von Mises stress at a node of the joint would change by more than 4.5% of the highest there. The threshold is below 5% because the estimate can read a little low.

The first table compares the estimate with the dual tie's error against exact solutions. The first row uses the exact solution for unequal materials above, with material pairs chosen so that the error shows. The others use the method for round outlines, with one material and, on the curved joint, a stress that varies along it as well. Only errors of at least 1% are counted. The estimate must be within 3% of the error for unequal materials and within 0.85 to 1.25 times the error for the rest.

| Joint | Cases | Error against the exact solution | Estimate / error |
|---|---:|---:|---:|
| Beam of unequal materials | 8 | 1.3 to 24.8% | 0.99 to 1.00 |
| Flat with a round outline | 12 | 1.2 to 5.7% | 0.93 to 1.22 |
| Quarter tubes on a curved joint | 4 | 1.8 to 5.6% | 0.95 to 1.01 |
| Post and block of linear elements | 2 | 3.4 and 13.3% | 1.09 and 1.23 |

The second table is a consistency check, not an independent one. It solves whole models with each tie in turn and compares their difference with the estimate, which rests on the same standard tie. It tests that two layers of elements are enough. Joints with a support on the secondary side have no other reference.

| Joint | Difference between the ties | Estimate |
|---|---:|---:|
| Bent beam, one material, 4.4/3.1 mm, clamped part main | 4.4% | 4.4% |
| Bent beam, one material, 4.4/3.1 mm, loaded part main | 8.5% | 8.0%, warns |
| Bent beam, 50 and 200 GPa, 2.2/3.1 mm, clamped part main | 29.4% | 26.0%, warns |
| Bent beam, 50 and 200 GPa, 2.2/3.1 mm, loaded part main | 2.0% | 2.0% |
| Bent beam, 50 and 200 GPa, 2.1/4.5 mm, clamped part main | 12.5% | 11.9%, warns |
| Bent beam, 50 and 200 GPa, 2.1/4.5 mm, loaded part main | 1.1% | 1.1% |
| Post on part of a plate, 4.5/3.2 mm, pulled | 4.8% | 4.9%, warns |
| Post on part of a plate, 4.5/3.2 mm, pushed, soft plate | 6.7% | 6.9%, warns |
| Post on part of a plate, 2.8/3.6 mm, pulled | 4.8% | 4.9%, warns |
| Post on part of a plate, 2.8/3.6 mm, pushed, soft plate | 7.5% | 8.0%, warns |
| Lapped strips, 3.5/2.6 mm, support beside the main side | 2.8% | 2.8% |
| Lapped strips, 3.5/2.6 mm, support on the secondary side | 28.8% | 34.4%, warns |
| Lapped strips, 3.5/2.6 mm, support on both | 11.0% | 11.4%, warns |
| Lapped strips, 2.4/3.4 mm, support on both | 15.7% | 14.8%, warns |
| Quarter tubes on a curved joint, 3.5/2.5 mm, inner tube main | 1.1% | 1.1% |
| Quarter tubes on a curved joint, 3.5/2.5 mm, outer tube main | 15.2% | 16.6%, warns |
| Quarter tubes on a curved joint, 2.5/3.6 mm, inner tube main | 2.2% | 2.2% |
| Bent beam, linear elements, 3/2.2 mm, clamped part main | 4.2% | 4.1% |
| Bent beam, linear elements, 3/2.2 mm, loaded part main | 7.6% | 6.6%, warns |
| Post on part of a plate, linear elements, 2.8/2.3 mm, pushed, soft plate | 9.5% | 9.0%, warns |

For flat joints without a support on the secondary side the estimate must be within 0.85 to 1.25 times the difference, and for the others within 0.7 to 1.5 times. In both tables every value above 6% must warn and none below 3% may.

An end-to-end case bonds the 50 GPa flexure at 2 mm to the beam at 5 mm, with the beam as the secondary side. The joint's von Mises stress is within 0.6% of the outer-fibre stress in a linear static study, which gives no warning. In a nonlinear study it is off by 24%, and the warning says 23%.

The estimate covers the tie only. It does not include the error of the mesh itself, which the stress jump and `sim.converge` show, nor stress peaks at the joint's edges. It assumes elastic material, so it overstates the error of a joint that yields. Where two joints or a closed contact share a joint's nodes, the estimate is not available and the warning says so.

**Other studies.** Nonlinear static, thermal stress and random vibration studies use the dual tie with this check. In a random vibration study it adds the squares of the modes' stresses at each node, with and without the correction, taking for each joint the modes that stress that joint. If artificial springs still hold a body at the end of a nonlinear study, no estimate is made and a warning names the joints. Modal, buckling and harmonic studies use the dual tie too but report no stress. Drop tests, topology optimisation and shell models refuse bonded faces.

### Peak stress on round faces

The mesher works on the flat facets of a part and moves its points onto the true round faces at the end. Until 2026-12-27 it left some of them behind, and the peak stress there read too high: by up to 90% with very small elements at a narrow notch, and by 6 to 28% on 9 of 16 default meshes of a plain bore, 3 of them without a warning. Which ones depended on rounding errors in the corners of the facets. The worker now moves those points the rest of the way and mends the elements round them.

The following table records the December 27 surface-repair tests, before the automatic sizing changes below. The references are our own converged plane-stress figures with Poisson's ratio 0. The table gives the largest principal stress; "fine" is an element for every 180°/32 of the round. The limits were 3%, 2% for "fine", and 5% too high for the U notch:

| Case | Automatic size, before | Automatic size, now | Fine, before | Fine, now |
|---|---:|---:|---:|---:|
| Flat bar with fillets of 4 mm | −1.3% | −1.3% | +11.6% | +0.5% |
| Plate with a 10 mm hole | −1.1% | −1.1% | +24.9% | +0.2% |
| Plate with half-round notches of 5 mm | −1.9% | −1.9% | +19.3% | +0.1% |
| Plate with U notches of 0.5 mm | −8.7% | **+5.9%** | +90.3% | +0.4% |

**Earlier miss.** The U notch at the previous automatic size read 5.9% high without a warning. Nine such notches with radii of 0.4 to 1 mm read 0.7 to 4.9% above our finer meshes; before, −9.8 to +6.3%. The elements there are few, one for about 36° of the round. The sixteen bores now agree within 1%, and a test holds six of them to that.

Where points still stay beside a round face, a warning says so and what to do. That happened at two of 69 very small element sizes on the U notch (r·π/38.6 and /44.29), which read 208 and 89% too high, and with linear elements there at 13 of 75. The repair can add a fifth to the meshing time and 6% to the size of the solve on a part with many small holes. All cases, times and limits are in [round-faces.md](fx-fea-limits/round-faces.md).

#### Automatic sizing and real CAD exports

The worker tests in `curved_cases/default_size.rs` check the 4 mm fillet, the plate with a 10 mm hole and the half-round notch at the automatic size. Principal stress differed from the converged numerical solutions by +0.42%, −1.34% and +0.60% respectively. The limit is 3%. The 0.5 mm U notch read 2.39% high in a separate test with the same 3% limit. At a 1 mm shoulder fillet in a stepped bar, the numerical reference is 3.734 times nominal and the handbook fit is 3.46. The 5% test uses the numerical reference. With two initial facets the computed peak was 3.827 times nominal, 2.49% above the numerical reference and **10.6% above the handbook fit**. With four facets the differences were +0.43% and +8.4%. The test does not establish 5% handbook accuracy.

The following checks create the CAD model in SolidCraft and solve it through the worker. The curved-volume calculation includes the quadratic edge nodes. Volume errors over 5% warn per solid. More than 10% against a known CAD volume stops the solve. If that reference is unavailable the separate check allows 20% between the flat boundary and the input facets.

| Case | Check | Result |
|---|---|---|
| 12 mm diameter × 100 mm steel cantilever, 100 N transverse force | Automatic volume within 0.1%, tip and outer-fibre midspan stress within 3% of beam theory | Volume −0.0069%, tip 0.16369 vs 0.16502 mm, largest stress error 2.23% across 61 points |
| 60 × 60 mm bracket, 8 mm legs, 20 mm depth, 2 mm fillet, ±400 N | Automatic vs 0.30 mm local size on the named blend, peak stresses within 5%, life within a factor of three | 826 vs 2410 blend nodes, von Mises 186.304 vs 186.311 MPa, shortest life 430,361 vs 430,206 cycles |
| Quarter cylinder, 20 and 40 mm radii, 20 mm long, 10 MPa internal pressure | Named bore, outer face, force, displacement and energy against Lamé in plane strain | 4000 N on each loaded axis, maximum displacement vector error 0.054%, inner hoop RMS error 0.0345 MPa against 16.667 MPa |

The bracket comparison checks sensitivity to the mesh. It does not measure fatigue life on a real bracket. In the two-facet worker bracket, a 40% stress jump at the boundary between the floor and the fillet still triggers a separate warning. The global jump statistic includes all peaks. Warning selection considers the largest unexplained jump on each body after checking each candidate against its own face, mesh and loads. A harmless gradient inside one bore cannot clear a different jump.

A curved face with **no analytic surface** needs separate care. At the automatic size the bracket blend represented by a single flat facet read 23.15% low. An elliptical hole read 9.34% low on eight facets, then 47.39% high after element refinement on those same facets. The sharp edges in the polygon act as notches. Finer CAD facets reduced this error below 5%. The single-solve CAD test of a sharp L-bracket also requires the two planes of its inner edge to be named before the three-level convergence check starts.

### Mode shapes and reporting

Require three elastic modes in order and no rigid modes. For each mode, stack the surface displacement vectors into u and the reference vectors (sin(nπx/2L), 0, 0) into v. The modal assurance criterion MAC = (u·v)²/[(u·u)(v·v)] ignores overall sign and scale but penalizes transverse motion. It weights surface nodes equally and gives no direct check of interior motion.

Each zero-based frame index must match its one-based mode number minus one. Check the frame frequency against f in the summary, the eigenvalue against (2πf)² and each axis’s effective mass against both squared participation and mass fraction times that axis’s total mass. These reporting identities for mass-normalized modes must agree to a relative difference below 16 times `f64::EPSILON`.

### Harmonic response and random vibration

These run in the worker's own tests, at the default settings unless stated: automatic mesh, 25 sweep points, 15 modes, damping ratio 0.02. The limits were written down before the runs ([record](fx-fea-limits/vibration.md)). "Blind" cases had never been run with any version of the solver.

**Harmonic: the largest amplitude in the sweep.** Its frequency must be within 3% of the reference, and was within 1.1%.

| Case | Sweep | Reference | Result | Difference | Limit |
|---|---|---:|---:|---:|---:|
| Steel cantilever 200 × 10 × 10 mm, 1 N across the tip | 10 to 500 Hz | 0.3883 mm | 0.3864 mm | −0.5% | 5% |
| The same, damping 0.05, 13 points | 100 to 328 Hz | 0.1553 mm | 0.1546 mm | −0.4% | 5% |
| Aluminium cantilever 240 × 20 × 8 mm, shaken at 1 g through a gravity load | 10 to 1000 Hz | 0.7454 mm | 0.7376 mm | −1.0% | 5% |
| Steel rod 100 × 10 × 10 mm, 1000 N along it | 5 to 20 kHz | 0.1014 mm | 0.1011 mm | −0.3% | 5% |
| Steel bar 250 × 12 × 12 mm without supports, 1 N across one end, blind | 500 to 2000 Hz, log | 9.040 µm | 9.127 µm | +1.0% | 5% |
| Aluminium beam 300 × 20 × 6 mm held at both ends, 1 kPa, blind | 10 to 1000 Hz | 0.4236 mm | 0.4155 mm | −1.9% | 5% |
| Steel plate 120 × 120 × 3 mm held on four edges, 100 Pa, blind | 10 to 3000 Hz | 1.393 µm | 1.376 µm | −1.2% | 10% |

The first case read 62% low before the sweep solved the natural frequencies, and the second 26% low without a warning.

**Random vibration: the largest 1σ displacement and von Mises stress,** the stress being at the clamped face.

| Case | Shaking | Displacement | Difference (limit) | Stress | Difference (limit) |
|---|---|---:|---:|---:|---:|
| Steel cantilever, across, 10 modes, 4 mm mesh | 0.01 g²/Hz, 20 to 1000 Hz | 83.48 µm | −0.2% (2%) | 7.397 MPa | +0.4% (10%) |
| The same, automatic mesh, two modes in the band | 0.01 to 0.04 g²/Hz, 20 to 2000 Hz | 118.0 µm | −0.5% (5%) | 10.76 MPa | −0.5% (10%) |
| The same along its axis, ν = 0, first mode above the band | 0.04 g²/Hz, 20 to 2000 Hz | 0.07109 µm | 0.0% (5%) | 141.2 kPa | 0.0% (5%) |
| Aluminium beam held at both ends, blind | 0.01 g²/Hz, 20 to 2000 Hz | 31.07 µm | −1.4% (5%) | 2.032 MPa | −3.4% (10%) |
| Steel plate held on four edges, blind | 0.01 g²/Hz, 20 to 3000 Hz | 3.403 µm | −1.0% (5%) | 2.103 MPa | −8.5% (10%) |
| Steel cantilever 200 × 20 × 10 mm along (1, 1, 1), blind | 0.01 g²/Hz, 20 to 2000 Hz | 50.96 µm | −0.6% (5%) | 5.304 MPa | +0.3% (10%) |

The third case read 18% low in stress without a warning before the modes left out were counted by their static part. A 160 × 100 × 1.6 mm board (22 GPa) on one short edge must give the same displacement and stress at the default 15 modes as at 60 within 0.1%, without a warning. It does within 0.0002%, since the study adds the 16th mode that the shaking reaches. A cantilever asked for 1, 2 or 4 modes must come within 1% of a run with 40, and comes within 0.01%. The plate's stress was low because of the automatic mesh: 3 mm and 2 mm elements gave +0.2% and −0.1%. The automatic mesh has become finer since, and later runs, no longer blind, read 1.7 to 3.2% low.

**One miss.** Good results must carry no warning. The bar without supports did on its blind run, about being free to move. That is a note now, in plain words, and the case passes on a second run that is no longer blind.

**References.** Beam and rod theory with every mode (Chopra, *Dynamics of Structures*, section 16.3; Graff, *Wave Motion in Elastic Solids*, chapter 2) and a Ritz solution of Kirchhoff's plate, whose first frequency parameter, 35.99, is the published one. The harmonic solver takes a loss factor of 2ζ, so one mode peaks at 1/(2ζ) times its static deflection. The random response is the modal sum with all cross terms integrated over the table; for one mode in even noise it is Miles' equation. All of this is theory; no measurement was compared.

**Small peaks and many natural frequencies.** The same board under 100 Pa, swept from 10 to 2000 Hz in 25 points, must read its small peaks at 603 and 1218 Hz within 3% of a narrow sweep of each. It read them within 0.01% and 0.3%. They are 0.1% and 0.02% of the largest. Swept to 12 kHz, past its 60th natural frequency at 11 kHz, it must give the same largest amplitude within 0.1%, no warning, and the note about more than 60. It does. This compares the solver with itself, not with theory.

**What is said when a result is not good.** Shaking above the highest mode, a natural frequency that could not be found, a sweep ending beside a resonance, damping of zero or one in a billion, and a part that can slide or turn freely each have a test of their own. The first two are tested on the check itself, since a whole study now finds those modes. The sizes for shaking above the highest mode are upper estimates: with only its first mode the board's warning says up to 42%, and nothing was missing to 0.1%. With 4 and 8 modes nothing is said and nothing was missing. The size of a resonance between two sweep points was within 4% in 502 positions of the points.

**Not verified:** peaks above the 60th natural frequency, where a note asks for finer steps, damping that differs between parts, and the peak stress at a sharp clamped edge beyond theory's value there, which rises as the mesh gets finer. A harmonic study gives no stress.

### Slab time refinement

Requested steps of 1.005, 0.501 and 0.2505 s must produce actual steps of 1, 0.5 and 0.25 s respectively. Require a complete history, ordered surface frames matching history times through the last step and unchanged positive node and element counts. From 32 through 64 s the minimum must stay within 10⁻⁶ K of 21 °C.

The test uses the first eight terms (j = 0 through 7) of the following series for the temperature excess in kelvin, with λ = (2j + 1)π/(2L).

```text
T(x,t) − 21 = 80 Σ [2 sin(λx) exp(−αλ²t) / (λL)].
```

Let Tₙ be the reported maximum at 64 s after n steps. Each Tₙ must exceed the exact insulated-end temperature. Require (T₆₄ − T₁₂₈)/(T₁₂₈ − T₂₅₆) between 1.8 and 2.2 inclusive. The ratio approaches 2 for first-order time convergence. This check leaves spatial convergence and the initial cooling transient unverified.

### Time steps too long for the part

A 20 mm slab at 100 °C cools from both faces in a fluid of 20 °C, Biot number 1, up to Fourier number 4. The exact series is the reference (Incropera, *Fundamentals of Heat and Mass Transfer*, §5.5.1). The error is the largest at the middle or the face after any step.

| Steps | θ | Largest error (K) | Warning |
|---:|---:|---:|---|
| 3 | 1 | 11.0 | up to about 15 °C |
| 5 | 1 | 7.8 | up to about 13 °C |
| 20 | 1 | 3.4 | none |
| 50 | 1 | 2.6 | none |
| 5 | 0.5 | 17.5 | swings by up to about 26 °C |
| 20 | 0.5 | 10.0 | swings by up to about 13 °C |
| 400 | 0.5 | 2.3 | none |
| 60 steps of 10 s (new study), slab that settles in 6 s | 1 | 16.6 | up to about 17 °C |

Limits: without a warning at most 4 K, 5 % of the first difference; with one, between half of the size it gives and that size. The size comes from how much less the temperatures change from step to step. In the first two or three steps after a sudden change at a surface, places close to it are off by about 12 % of the change at any step length. The warning leaves this out once a study has more than about 12 steps before it settles. The limit of 5 % is shown for the slabs above only: in an independent check a steel slab (half thickness 40 mm, Biot number 2, 60 steps of 10 s) was 5.6 % of the change off after its first step, without a warning.

### Heat stress

Tests of the worker at its own mesh. All parts are steel (200 GPa, ν = 0.3) unless noted.

| Case | Reference | Result | Error | Limit |
|---|---:|---:|---:|---:|
| Strip, 80 K through 5 mm, free: curvature αΔT/h | 0.1920 1/m | 0.1920 | −0.00 % | 2 % |
| The same: stress away from the clamp | 0 | 0.00 % of the held plate's | | 2 % |
| Plate held from bending: EαΔT/(2(1 − ν)) on each side | ∓137.1 MPa | ∓137.1 | 0.00 % | 2 % |
| Steel and aluminium strip, warmed by 100 K: curvature (Timoshenko 1925) | 0.38356 1/m | 0.38352 | −0.01 % | 3 % |
| Pipe, bore 100 K hotter: stress in the bore | −209.8 MPa | −215.1 | +2.51 % | 5 % |
| The same: stress outside | +133.0 MPa | +137.0 | +2.98 % | 5 % |
| The same: temperature, heat flow | | | 0.03 %, 0.00 % | 1 % |

Theory: Timoshenko and Goodier, *Theory of Elasticity*, §148–151. **Not verified:** stress at the ends of the bonded layers, where theory has no finite value; materials that change with temperature; heat stress with yielding.

## Pressure, fatigue and impact

### Pressurised quarter cylinder

Use plane strain in a quarter annulus with radii a = 20 mm and b = 40 mm, height H = 20 mm, internal pressure p = 10 MPa, E = 200 GPa and ν = 0.3. For the 6 mm quadratic mesh, the pressure resultant is (4000, 4000, 0) N and the reaction is its negative. Check each component within 0.1% of p·a·H.

Lamé’s solution gives A = pa²/(b² − a²), B = Ab² and radial travel u(r) = (1 + ν)[(1 − 2ν)Ar + B/r]/E. At every surface node require the displacement vector to agree with u(r)(x/r, y/r, 0) within 1% of u(r). Check maximum travel against u(a) and strain energy against p(πaH/2)u(a)/2, both within 1%. The energy uses the curved bore area.

Check unique nodes on the bore and outer face separately. Compare maximum and minimum principal stresses with A + B/r² and A − B/r². Limit each root mean square error to 5% of p because the outside radial stress vanishes. For averaged von Mises stress, require root mean square error below 5% of √[3(B/r²)² + ((1 − 2ν)A)²].

### Fatigue at a fixed load ratio

Clamp a 100 × 10 × 10 mm bar with E = 200 GPa and ν = 0. Use a 6 mm quadratic mesh. The 37.5 kN axial pull gives 375 MPa. At R = 0.8 the amplitude is 37.5 MPa and the mean is 337.5 MPa. The synthetic S–N curve S(N) = 450(N/1000)^(−1/3) MPa gives 150 MPa at 27,000 cycles and 45 MPa at the 10⁶-cycle endurance knee.

With stresses in MPa, set g(m) to m/500 for Goodman, (m/500)² for Gerber or m/400 for Soderberg. The equivalent amplitude q = 37.5/[1 − g(337.5)] gives life N = 1000(450/q)³ and damage 27,000/N. All lives are finite. Goodman and Gerber predict survival to the design life. Soderberg predicts earlier failure.

Require summary life and damage within 0.1%. For each positive factor n, scale the entire cycle and require |n·37.5/S + g(n·337.5) − 1| < 0.001. Use S = 150 for the design factor and 45 for the endurance factor. At every surface and volume node, repeat the design factor check and require stress and damage within 0.1% and log₁₀ life within 0.001. Fatigue factors leave static yielding to a separate assessment.

#### Push, pull and the solved end of the cycle

Load the same bar with ±200 MPa at R = 0 and ±100 MPa at R = −2, and with 200 MPa at R = −0.5. The curve N = 1000(450/S)³ is entered as two measured points. A pushed bar at R = 0 must have the life of its amplitude alone. The cycle −100 MPa at R = −2 and the cycle 200 MPa at R = −0.5 are the same, and must give the same life. Require life within 0.1% for Goodman and Smith–Watson–Topper.

#### A constant load beside a changing one

Worker tests put a constant stress beside a changing one on a bar of A36 steel (400 and 170 MPa, Goodman). The hand calculation is the life of the true cycle: 926,000, 28,700, 41,800 and 50,200 cycles.

| Constant stress | Changing stress, R | Life over the true life, constant load named | Not said which stays constant |
|---|---|---|---|
| −100 MPa | 0 to 300 MPa, 0 | 1.00 | infinite |
| −50 MPa | ±250 MPa, −1 | 1.00 | 7.8 |
| +80 MPa | 0 to 240 MPa, 0 | 1.00 | 0.38 |
| +60 MPa | ±200 MPa, −1 | 1.00 | 0.40 |

With the constant load named, the limits are 1% for the life and the life from single elements, and 0.005 in log₁₀ cycles (about 1.16%) at every point of the exported map. A note identifies which load stays and which changes. The check excludes the warning that all loads might be cycling together. If the study does not say, the result must warn, name both loads and give the direction of the error; these ratios are asserted within 2%. The way round it for nonlinear studies, one cycle with R = smaller / larger stress, must give the true life within 0.2%. A single load on several faces, gravity alone and a temperature change alone must give no such warning. In a nonlinear study a bolt preload beside another load must be named as one that stays on.

- **One cycle, two ways.** A notched plate, two tied blocks and a shell are each solved with a constant and a changing load and with a single load that gives the same stress cycle. The comparison includes life, stress extrema, the governing point, safety factors and the notch allowance where applicable. It checks every exported surface value for log life, damage and fatigue safety factor, plus the corresponding volume values for the solids. Allowed difference is 10⁻⁵ times the reference magnitude, with an absolute floor of 10⁻⁸.
- **Opposite endpoint.** On A36 steel, a constant +230 MPa and a reversing −30 MPa give 200 MPa in the static result and 260 MPa at the other endpoint. The worker reports both, flags yield at 250 MPa and withholds a design-life pass. A shell plate with 20,001 Pa constant and −19,999 Pa reversing must warn about bending under the opposite 40 kPa load even though the displayed load is 2 Pa.
- **A turning shaft.** Steady torque of 200 N·m and reversed bending of 100 N·m on a 20 mm shaft: 1/SF = σ_a/S_e + τ_m/S_ut, solved at 0.998 of it (limit 2%). With both cycled together it would be 0.674. The steady torque counts as its principal tension. Tests of smooth bars found no effect of it at all (Sines, NACA TN 3495, p. 13). Shigley's DE-Goodman formula counts √3 times as much, and the result must warn with the life by it, within 5%. By hand, for polished A36, it is 8,900 cycles in place of 420,000. Bending tests of smooth shafts under a steady torque followed (σ_a/S_e)² + (τ_m/τ_y)² = 1 (NASA RP-1123, Eq. 16). The bending allowed for ever must be below that up to a steady shear of 0.63 of yield. At 0.88 it is 1.44 times too high, and the life in the warning is still safe.
- **Steady compression and torque.** The A36 tensor check combines −60 MPa axial and 100 MPa shear at the mean with ±76 MPa axial. The peak equivalent stress is 220.2 MPa. A comparison using the full mean von Mises stress in the distortion-energy Goodman equation gives a corrected amplitude of 140.29 MPa and about 685,414 cycles. The solver warns when this crosses the design requirement. A second mean stress of −110 MPa axial and 50 MPa shear with ±95 MPa axial gives 516,045 cycles using the full mean equivalent stress of 140 MPa. The principal-tension correction alone gives unlimited life. The warning gives the shorter estimate even after rotation into the principal axes. These are independent calculations using the same S–N data, without a measured shaft life. Another hot-rolled A36 case combines −120 MPa axial and 45 MPa shear with ±95 MPa axial. The selected method gives a design factor of 1.329. The full DE-Goodman check gives 0.932 and 475,006 cycles. The worker keeps the selected values visible and requires review. The check includes rotations in three dimensions.
- **Reversed bending of a solid plate.** A clamped 300 × 300 × 1 mm plate carries 2501 Pa steady and −2499 Pa reversing. The displayed 2 Pa load has a small linear deflection. At the opposite end the combined pressure reaches 5000 Pa and the small-deflection assumption breaks down. The test checks both endpoints and requires review of fatigue while preserving the valid 2 Pa static assessment. The same endpoint check runs in Thermal Stress. A separate cantilever checks that an imposed temperature gradient bends the plate while free uniform expansion leaves it straight. This check does not predict thermal buckling.
- **Reassigning a CAD material.** At ±17 kN on a 100 mm² guided bar, the titanium curve still reaches its last data point at ten million cycles after the CAD part changes to aluminium. That stale curve cannot qualify the new alloy. The test checks the diagnostic flag on a fresh solve and a cache hit, then requires convergence and HTML reporting to withhold the fatigue verdict while retaining the independent static margin. It repeats after editing the titanium endurance strength from 283 to 280 MPa by hand. The original titanium curve still passes a million-cycle target. Replacing it with the aluminium data gives damage over one. A design-life edit cannot confirm the earlier curve for the new alloy. Switching from aluminium to titanium, typing a 280 MPa endurance strength without confirming it and switching back must leave the replacement curve unconfirmed on both a fresh solve and a cache hit.
- **Heat and a moved wall.** A bar between walls is heated (−120 MPa) and pulled by one of them (300 MPa). With the heat constant the cycle must be 150 MPa about 30 MPa, with the wall constant 60 about 240 MPa, both within 0.1%.
- **What is refused:** a name that the study does not have or has twice, a support that does not move, every load constant, and a constant load in a nonlinear study. A shell that bends so far that the two stresses do not add up must say so.

An end-to-end test runs the first case in the application. Unsaid, the warning must be in the command result and in the report. With the push named as constant the life must be 926,000 cycles within 1%, without the warning and with the note, and the report must list the load. With "none" the warning must be gone.

#### Notched aluminium sheet

NACA tested smooth and notched sheets of the same stock. [TN 2324](https://ntrs.nasa.gov/citations/19930083007) gives the smooth lives, [TN 2389](https://ntrs.nasa.gov/citations/19930083340), [TN 2390](https://ntrs.nasa.gov/citations/19930083075) and [TN 2639](https://ntrs.nasa.gov/citations/19930083512) the notched ones. The only fatigue input is a line through the smooth failures at R = −1. The worker solves the notch.

The test uses 75S-T6 sheet with a 3 in. hole in a 4.5 in. width. Five specimens must have a solved stress factor within 2% of 2.109, and lives between 0.05 and 3 times the measured ones.

| Mean, largest net stress (ksi) | Measured life | Smith–Watson–Topper life | Ratio |
|---|---|---|---|
| 0, 28 | 14,000 | 1,930 | 0.14 |
| 0, 18 | 412,400 | 99,700 | 0.24 |
| 10, 25 | 60,700 | 51,800 | 0.85 |
| 10, 22 | 227,700 | 247,900 | 1.09 |
| 20, 32 | 46,000 | 46,500 | 1.01 |

A worker test (`notched_sheet_lives_are_not_dangerously_long`) covers 495 failed specimens: aluminium 75S-T6 and SAE 4130 steel with stress factors 1.5, 2, 4 and 5, and aluminium 24S-T3 with 1.5 and 5. It holds every published life, and the solved stress factor of each shape, so it solves nothing itself. It asserts the numbers below. Limits were set before these lives were read.

- **No notched life was dangerously long.** The largest ratio of predicted to measured life was 1.15 with Goodman and 2.21 with Smith–Watson–Topper. No failed specimen was given infinite life.
- **Most lives were far too short**, and missed the limits set for them. The median ratio for fully reversed load was 0.23 to 0.44 for aluminium with factor 1.5, 0.07 to 0.18 for 75S-T6 with factor 2, and below 0.1 for 4130 steel. At factors 4 and 5 most lives were too short by more than a factor of 10, many by 1000 or more. The elastic peak stress covers a very small volume, and no notch-sensitivity factor is applied.
- **Smooth sheet with a tensile mean stress was less safe.** With Smith–Watson–Topper, 8 of 59 lives of 75S-T6 were more than 5 times too long, and the worst 22 times. This missed the limit of 5%. With Goodman it was 6 of 59, and one failed specimen was given infinite life. The worker therefore says that a life from a measured curve is typical, not safe.

#### Small notches and scatter

**Design curve.** Pull the bar of the sections above with ±150, ±60 and ±44 MPa on the curve N = 1000(450/S)³. A standard deviation of 0.2 on log₁₀ life, 97.7% survival and 12 tests divide every life by 5.222 (tolerance factor of the [NIST/SEMATECH e-Handbook](https://www.itl.nist.gov/div898/handbook/prc/section2/prc263.htm), 95% confidence, worked out for the ends of the tested stresses, where a line is least certain). Require design life and damage within 0.2%, the safety factor within 0.1%, and an unchanged median life. 44 MPa lies below the endurance limit of the median curve, but gets a finite design life.

On a curve that flattens out, a scatter in life takes almost nothing off the strength. The design curve therefore also lowers the strength at each life by the factor on life along the slope of the whole curve, and by at least a standard deviation of 8%, so that a curve that is flat throughout is lowered too. That is the value S. H. Loewenthal recommends without test data, from tests of 4340 and 4350 steel ([NASA RP-1123](https://ntrs.nasa.gov/citations/19840018973), p. 11 and Table III). For other metals it is an assumption. Unit tests of the worker check this rule.

**Small notches.** NASA [TN D-111](https://ntrs.nasa.gov/citations/19980223991) tested sheets with two edge notches and a stress factor of 4. The test uses 75S-T6 with a notch radius of 0.071 in. The curve comes from nine smooth tests of the same stock. The allowance must match the published formula within 5% low and 15% high. The design life must stay below the measured one.

| Largest net stress (ksi) | Measured life | Median life | Design life | Design life with the allowance |
|---|---|---|---|---|
| 12.5 | 75,500 | 3,250 | 115 | 633 |
| 10 | 257,000 | 23,800 | 845 | 4,640 |
| 8.5 | 275,000 | 102,000 | 3,610 | 19,800 |
| 8 | 1,920,000 | 175,000 | 6,200 | 34,000 |

A worker test (`small_notch_lives_are_safe_without_the_allowance_and_not_with_it`) covers 157 failed specimens: notched round bars of 75S-T6 in rotating bending ([TN 3291](https://ntrs.nasa.gov/citations/19930084110)) and the sheets of TN D-111 in 24S-T3, 75S-T6 and SAE 4130 steel. Limits and the rule for the reported life were set before these lives were compared.

The lives were compared blind only once. Reviews then found faults, and the code was changed twice: first the allowance at corners and on smooth parts, later the design curve and the choice of the line on which the allowance is read. No constant of the method and no limit was changed. The numbers below come from repeats with the changed code, which are checks and not second blind runs. The design curve is stricter than in the first comparison. The test asserts the table, with the solved stress factors and the allowance at the root of each notch as fixed numbers.

| Predicted over measured life | Plain | With the allowance |
|---|---|---|
| Within a factor 3 | 28 | 66 |
| Within a factor 10 | 69 | 112 |
| More than 3 times too long | 1 | 23 |
| Infinite, but failed | 0 | 1 |

- **The allowance is closer on average and less safe.** It broke the rule, so the reported life stays without it.
- **The plain life was up to 3.16 times too long**, just above the limit of 3. On 11 more bars, seen before the limits were set and left out of the table, it was up to 4.0 times too long.
- **No notched specimen failed before its design life** without the allowance.
- **With the allowance, 2 of 157 failed before their design life**, the worst at about half of it.
- **Models cut at the notch.** The specimens were solved as a quarter or an eighth of the whole. There the points on the cut just behind the notch get no allowance, and the worker's life with the allowance is shorter than in the table. That errs on the safe side.
- **Smooth sheet with a tensile mean stress:** none of 59 specimens of 75S-T6 and none of 34 of 4130 steel failed before the design life. This comparison was not blind. The shortest life was 1.3 times the design life. Without a number of tests, 7 of the 59 failed early. The worker test `smooth_sheet_lives_with_a_mean_stress_are_typical_and_design_lives_are_safe` asserts this, and the lives of the two sections above on smooth sheet.

#### Smooth sheet with a tensile mean stress

A worker test (`a_tensile_mean_stress_on_smooth_sheet_gives_the_measured_median_life`) repeats the comparison of smooth 75S-T6 sheet. The input is the line through the failures at R = −1 of TN 2324, with Smith–Watson–Topper. Over the 59 failures at a higher R the median ratio of predicted to measured life was **1.24** (limit 1/3 to 3), and 8 lives were more than 5 times too long. Two of the cycles are also solved on a bar. They must give the same lives within 1% and the warning that such a life is typical, not safe.

#### Strengths of the library metals

The panel fills in strengths for A36 steel, 6061-T6 aluminium and annealed Ti-6Al-4V only. An end-to-end test (`published_fatigue_lives_of_the_library_metals_with_their_own_strengths`) assigns each metal in the design, pulls a 10 mm square bar fully reversed with these strengths, and compares the life with a published line. The limit is a factor of 3 either way. The last column has the surface and the mean stress correction that a new study gets, for which the limit is a factor of 3 on the long side.

| Metal, stress | Program, polished | Published line | Ratio | Ratio with the usual surface |
|---|---|---|---|---|
| Aluminium, 170 MPa | 202,000 | 131,000 (6061-T6, MIL-HDBK-5J, Fig. 3.6.2.2.8) | 1.54 | 1.45 (machined) |
| Titanium, 450 MPa | 206,000 | 301,000 (annealed Ti-6Al-4V bar, MIL-HDBK-5J, Fig. 5.4.1.1.8(a)) | 0.68 | 0.21 (machined) |
| Steel, 250 MPa | 28,700 | 26,400 (SAE 1015 normalised, S_ut 414 MPa, Shigley, Table A–23) | 1.09 | 0.47 (hot-rolled) |

A unit test covers the whole lines by hand calculation: 1.18 to 2.79 for aluminium from 10⁴ to 10⁸ cycles, 0.47 to 0.95 for titanium up to 4 × 10⁶, and 1.06 to 1.13 for steel up to 10⁶. This was not a blind check, because S_e of aluminium was chosen with its line in view ([record](fx-fea-limits/fatigue.md)).

At 97% of S_e only steel gets an infinite life. Aluminium and titanium get "longer than" 5 × 10⁸ and 10⁷ cycles. Each result must name the source of the strengths. Without a surface setting it must warn, in the command result and the report, that they hold for a polished surface. With one it must not. These checks are for smooth bars under axial load. They say nothing about welds, castings or other alloys.

**With a mean stress.** The line for 6061-T6 (log N = 20.68 − 9.84 log(S_max (1 − R)^0.63), ksi) also covers R = 0 and 0.5, up to 10⁸ cycles. A worker test compares lives of up to the yield strength with it. The limit is a factor of 3 on the long side.

| R, handbook lives | Goodman, polished | Smith–Watson–Topper, polished | Smith–Watson–Topper, machined (new studies) |
|---|---|---|---|
| −1, 10⁵ to 10⁸ | 1.51 to 2.79 | the same | 1.42 to 2.42 |
| −0.5, 10⁵ to 10⁸ | **3.42 at 10⁸** | | 0.96 to 1.63 |
| −0.2, 10⁵ to 10⁸ | **3.51 at 10⁸** | | 0.70 to 1.20 |
| 0, 10⁵ to 10⁸ | 0.05 to 2.61 up to 6 × 10⁷, **3.20 at 10⁸** | 0.57 to 1.06 | 0.55 to 0.93 |
| 0.5, 7 × 10⁶ to 10⁸ | 0.01 to 0.39 | 0.32 to 0.40 | 0.29 to 0.36 |

The handbook line was drawn for R = −1, 0 and 0.5. At −0.5 and −0.2 it is read from its formula. The numbers in bold are outside the limit, and the machined surface alone does not end that: Goodman is still at 3.04 at R = −0.2. That is why new studies of this alloy use Smith–Watson–Topper.

An end-to-end test solves a bar at R = 0 and 134 MPa (Goodman 3.20, Smith–Watson–Topper 1.06), at R = 0 and 170 MPa (1.14 and 0.86) and at R = 0.5 and 230 MPa (0.10 and 0.37). Only the first Goodman life is more than 3 times too long, and only that result must warn, with the size and the advice to use Smith–Watson–Topper. Then it solves the five load ratios of the table at 10⁸ handbook cycles with the settings of a new study.

**With a real surface.** The same test pulls and pushes a bar of library steel with 171 MPa. Without a surface setting the result must say that S_e is a polished surface's, and name the setting with 157 MPa if machined or 133 MPa if hot-rolled (Marin's factors, 4.51 S_ut^−0.265 and 57.7 S_ut^−0.718 in MPa, Shigley, Table 6–2). Chosen in the study, or typed in as S_e, these must end the warning and shorten the life by the 2 and 5.5 times that it names, within 5%. A unit test takes the strengths on record and 25 typed steels (S_ut 450 to 2000 MPa, S_e 0.45 to 0.65 of it) and enters every value that a warning names: the warning must end. For a typed S_e of another metal the warning must say that the program cannot tell, and name no value. Other tests hold that the strength is lowered once however often the study is stored, that a measured curve is not lowered, that a study without the setting is sent to the solver as before, and that a study made by a command without one gets the usual surface of its metal and says so.

#### Plates as they were rolled

The library's A36 with the hot-rolled surface (S_e 133 MPa) is compared with axial tests of carbon-steel plates with their rolling skin: Wilson, Bruckner, Coombe and Wilde, *Fatigue Tests of Welded Joints in Structural Steel Plates*, University of Illinois Engineering Experiment Station Bulletin 327 (1941), Tables 11, 16 and 31. The plates were 3/4 and 7/8 in. thick, with a tensile strength of 405 to 438 MPa. The limit is 3 times the measured life, or shorter.

| Load | Plates that broke | Program over measured life | Median |
|---|---|---|---|
| Pushed and pulled equally, 138 to 207 MPa | 17, after 46,000 to 1.7 million cycles | 0.41 to 2.32 | 0.99 |
| From zero to 221 to 310 MPa | 5, after 155,000 to 1.4 million cycles | 0.05 to 0.43 | 0.06 |

From zero to tension the lives are 2 to 20 times too short. Six plates at R = 0 and 0.5 had not broken after 2 to 4 million cycles, and the program lets them all break earlier. As a polished part the same steel would last for ever in 11 of the 17 reversed tests, and as a machined one in 5.

No plate was tested below 138 MPa reversed. For eight sets of plates the bulletin gives the stress borne for 2 million cycles: 101 to 134 MPa, 116 on average. There the program must give 2.55 million cycles (2%), and an infinite life only below 113 MPa, where its curve ends at 3 million. Three sets were weaker than that: 101, 112 and 112 MPa. No ground, machined or forged specimens were compared, and no other steel. An end-to-end test solves one of these stresses in the application, 24 ksi (165 MPa) reversed: polished it must be infinite, and hot-rolled between the 93,900 and 296,200 cycles of the six plates (218,000).

#### Life at a hole in a shell

A 0.2 × 0.1 m sheet, 1 mm thick, has a hole of 5 mm. Its stress goes from 0 to 300 MPa at the hole (Heywood's stress factor), which by hand gives 556,000 cycles (500 and 200 MPa, Goodman). On the automatic mesh the life must be within a factor of 1.3 (609,000 cycles), with no mesh warning. With at most 1,500 elements the stress reads a third low and the life infinite. The result must then warn, and give the life at the higher stress.

The size in this warning is the one that the shell study gives. With at most 2,000 elements the peak reads 0.90 of Heywood's and the shell study says 13% low. The fatigue warning must say 13% too, and its 484,000 cycles must be within a factor of 1.3 of the hand value. Only where the shell study says "at a hole by half" does the warning take twice the stress. For a bend with an inside radius of 0.2, 0.15, 0.1 and 0.05 times the thickness the size comes from curved-bar theory. The peak raised by it must be within 10% of the theory (4 to 7% above). At a sharp inside corner, or at a hole that kept the flat sides of the CAD data, there is no size. The result must say that the life is not the part's. An end-to-end test does the same for a sheet that the application meshes: 15% in both warnings, and the raised peak at 0.97 of Heywood's.

The CAD check uses a 200 × 100 × 2 mm sheet with a 10 mm hole and a limit of 2,000 elements. It tests two cycles on the same mesh. At ±16 kN the compression half can buckle the sheet. The result and HTML report must flag that end of the cycle and withhold the verdict. A mesh correction cannot recover the life in this case. With tension from 0 to 18 kN the nominal stress on the net section reaches 100 MPa. The warning must show that raising the computed peak by the shell estimate changes the predicted life from infinite to finite. Both runs reported a 15% stress adjustment. The adjusted elastic peak in each case was 97% of the net stress times Heywood’s factor of 2.729, within the 10% limit. This checks the mesh estimate in tension, without qualifying the buckled shape or the actual fatigue life.

#### Sensitivity to the assumed fatigue curve

This illustration and the three sections above are outside the 41 tests. [NACA TN 2324](https://ntrs.nasa.gov/citations/19930083007) reports an average ultimate tensile strength of 117 ksi along the grain for SAE 4130 sheet (Table 1, p. 18). Under fully reversed axial loading (R = −1), specimen C47M1 survived more than 13,657,000 cycles at 45 ksi (Table 4, p. 26). This right-censored observation gives a lower bound on life. It cannot establish an endurance limit.

Assume a Basquin curve through 0.9 × 117 = 105.3 ksi at 10³ cycles and a proxy knee of 45 ksi at 10⁷ cycles. For amplitude S in ksi between these anchors, log₁₀ N = 3 + 4 ln(S/105.3) / ln(45/105.3). At 75 ksi this predicts 39,495 cycles. C13M2 failed at 8,400. Moving only the assumed knee to 10⁶ cycles replaces 4 with 3 and gives 15,755 cycles.

With the 10⁷-cycle knee, predicted life was 1.44 to 4.70 times observed life across the five failures at R = −1. This calculation uses reported nominal stresses without simulating the coupons or fitting the curve to the failures. The ratios apply only to these observations and assumptions.

### Elastic rod striking a rigid floor

Launch a 10 × 10 × 80 mm rod vertically downward at v₀ = 2 m/s across a gap h = 16 µm above a frictionless floor. Use 2.5 mm linear tetrahedra, E = 200 GPa, ν = 0 and ρ = 8000 kg/m³. Omit the gravity load to use the default downward g = 9.80665 m/s² throughout. The worker rejects an explicit zero gravity vector.

Require contact and observed incoming speed within 1% of v = √(v₀² + 2gh) ≈ 2.000078 m/s. Contact starts at t₀ = 2h/(v₀ + v) ≈ 8 µs. Wave speed c = √(E/ρ) = 5000 m/s gives transit time τ = L/c = 16 µs. The wave reaches the free end at T = t₀ + τ ≈ 24 µs and the reflected wave releases the rod around 40 µs.

Check initial kinetic energy against 0.128 J within 10⁻⁶ relative. Peak internal energy must occur within 3.2 µs of T. Both this peak and the kinetic energy at 72 µs must lie between 75% and 105% of the initial reference energy. Require relative energy imbalance below 5%.

Request 49 frames at `dt_scale = 0.5`. Match each frame to its history time by sample index and require increasing times from 0 to 72 µs. Use the nearest frames to T and 56 µs, each within 1.6 µs. At T check mean free-end displacement against −v₀T − gT²/2 ≈ −48.003 µm within 0.2vτ. Check mean surface von Mises stress over the central half against ρcv ≈ 80.003 MPa within 5%. From the later frame to the last, require mean free-end velocity within 15% of +v. The wave and rebound estimates neglect further gravitational acceleration, which changes speed by less than 0.04% of v₀ over 72 µs. Sparse frames and spatial averages can miss local peaks. The impact safety factor must stay diagnostic.

### Impact on a rigid floor

Peak stress and floor force are the largest averages over `W = 3V/(A·c)` (volume, surface area, speed of a pressure wave). The limits were written down before the runs. A blind case had never been run when its limit was fixed. A seen case had been, so it shows consistency only. Quadratic elements throughout; the mesh at the contact is the worker's own.

Against theory, a separate finite-difference program (FD) and measurements:

| Case | Quantity | Difference | Limit | |
|---|---|---|---|---|
| Steel bar whose area doubles, struck at 2 m/s | Floor force before and after the echo | 0.0%, −0.2% | 5% | blind |
| Yielding aluminium bar, 35 m/s, plastic wave theory | Force; plastic strain | −1.7%; −0.2% | 5%; 7% | blind |
| Aluminium ball, 20 mm, 1 m/s, Hertz | Force; time; approach; peak stress | +1.0%; **−7.5%**; −0.4%; **+15.3%** | 5%; 5%; 5%; 15% | blind |
| The same with finer elements at the contact | The same | +1.5%; −0.7%; −0.5%; +7.1% | The same | seen |
| Steel ball, 14 mm, 3 m/s, Hertz | The same | +2.4%; −0.4%; −0.1%; +10.3% | The same | blind |
| Titanium ball, 24 mm, 2 m/s, on a facet of its mesh, Hertz | The same | +1.9%; −0.3%; −0.1%; +10.0% | The same | blind |
| Aluminium block 30 × 30 × 15 mm, 3 m/s, FD; 3 and 4 mm mesh | Force; peak stress | −1%; +5 to +7% | 10%; 15% | blind |
| The same, 6 mm mesh | Force; peak stress | −6%; **+20%**, with a warning | 10%; 15% | blind |
| Steel block 40 × 20 × 10 mm, 4 m/s, FD; 5, 3.5 and 2.5 mm mesh | Force; peak stress | −4.0 to −0.3%; −1.2 to +3.4% | 10%; 15% | blind |
| Aluminium plate 80 × 50 × 3 mm, 3 m/s, FD; 20 µs run | Force | −3.4% | 5% | blind |
| The same, 2 ms run | Force | −2% (−17% before the landing was solved on a finer mesh) | 5% | seen |
| Steel plate 100 × 60 × 2 mm, 4.4 m/s, FD; 20 µs run | Force | −3.2% | 5% | seen |
| The same, 2 ms run | Force | −2% (−16% before) | 5% | seen |
| The two plates above, 20 µs run | Peak stress | **+22%** and **+17%** with two elements through the plate, with a warning; +3% on the first with three | 15% | seen |
| The two plates above, 2 ms run | Peak stress | +2%; +1% (2.5 and 2.2 times too high before). The first read +10.6% when its faces were cut into other triangles, so take +2 to +11% as the spread | 15% | seen |
| Aluminium plate 40 × 30 × 1.5 mm, FD | Force; peak stress | −2%; −1% | 5%; 15% | seen |
| Aluminium plates 150 × 75 × 3 mm and 200 × 150 × 2 mm, plane wave for the force, FD for the stress | Force; peak stress | −3%, −2%; +3%, +6% | 5%; 15% | seen |
| Circuit board 100 × 80 × 1.6 mm, the same | Force; peak stress | −1%; +7% | 5%; 15% | seen |
| Glass plate 40 × 30 × 2 mm, FD | Force; peak stress | −0.9%; −1.6% | 5%; 15% | blind |
| Polycarbonate lid 140 × 100 × 3 mm, FD | Force; peak stress | −2.3%; +0.8% | 5%; 15% | blind |
| Steel plate 120 × 80 × 1.5 mm, FD | Force; peak stress | −1.1%; +13.2% | 5%; 15% | blind |
| Aluminium plate 300 × 200 × 3 mm, FD | Force; peak stress | −2.0%; **+15.2%**. No warning then, one now | 5%; 15% | blind |
| Glass block 30 × 30 × 15 mm, FD | Force; peak stress | +0.9%; +1.3% | 10%; 15% | seen |
| Glass block 50 × 25 × 12 mm, FD | Force; peak stress | −0.2%; 0.0% | 10%; 15% | blind |
| The steel plate tilted by 0.0006° and 0.06°, FD | Force | **−6.6%** and **−9.0%**, with a warning about the angle | 5%, or a warning | seen |
| The aluminium plate tilted by 0.0011° and 0.017°, FD | Force | **−7.7%** and −2.1%, with a warning about the angle | 5%, or a warning | blind |
| Steel ball, 18 mm, 2.5 m/s, run for 1.4 to 100 contact times, Hertz | Force; peak stress | +0.2 to +5.0%; −2.9 to +13.5%, with a warning on the three longest | 5%; 15%, or a warning | blind |
| Two steel balls of 16 mm on a thin bar, 2 m/s, Hertz | Force; peak stress | +3.3%; +6.5% | 5%; 15% | blind |
| Beam under a sudden load, Timoshenko | Bending stress; time of its peak | +2.3%; **+5.5%** | 5%; 5% | blind |
| Steel bar 10 × 10 × 80 mm on its end with Poisson's ratio 0, wave theory | Force; peak stress | +5%; **+36%**, with a warning that gives the theory's value | 10%; 15%, or that warning | seen |
| The same with Poisson's ratio 0.3, FD | Force; peak stress | 0.0%; −2.4% | 10%; 15% | seen |
| Aluminium bar 15 × 15 × 120 mm, FD | Force; peak stress | +0.2%; −4.7% | 10%; 15% | blind |
| Glass bar 8 × 8 × 60 mm, FD | Force; peak stress | +1.4%; −1.1% | 10%; 15% | blind |
| Steel strip 10 × 30 × 200 mm on its end, FD | Force; peak stress | +4.9%; +7.1% | 10%; 15% | blind |
| Bar like cork 20 × 20 × 150 mm, Poisson's ratio 0, wave theory | Force; peak stress | +4.8%; **+32%**, with a warning that said so, but **rounded the value to 0 MPa**; it gives it in kPa now | 10%; 15%, or that warning | blind |
| ABS plate 120 × 80 × 2.5 mm, FD | Force; peak stress | −2.3%; +2% (first run, blind: −1.3% and 2.6 times too high, with a warning) | 5%; 15% | seen |
| Steel tile 60 × 60 × 4 mm, 1.5 m drop, lying or standing in the design, FD | Force; peak stress | −1.8%; +0.8 to +4.3% (first run, blind: −0.7% and 2.1 to 2.3 times too high, with a warning) | 5%; 15% | seen |
| Aluminium tray 60 × 40 × 20 mm with 2 mm walls, FD | Force; peak stress | −1.9%; −4% (first run, blind: **−23%** against its own fine mesh, with a warning; against FD −31%) | 5%; 15% | seen |
| Aluminium tray 36 × 30 × 14 mm with 2 mm walls, FD | Force; peak stress | −1.7%; −13% | 5%; 15% | seen |
| ABS tray 30 × 24 × 10 mm with 2.5 mm walls, FD | Force; peak stress | −0.5%; −11% (−17% with four elements through the bottom, before small trays got six) | 5%; 15% | seen |
| Aluminium tray 120 × 80 × 40 mm with 2 mm walls, FD | Force; peak stress | −1.2%; −5.6% | 5%; 15% | blind |
| ABS tray 100 × 60 × 25 mm with 2.5 mm walls, FD | Force; peak stress | −1.3%; −9.6% | 5%; 15% | blind |
| Steel bead dropped 5.1 mm, [measured by Falcon and others](https://labo.msc.u-paris.fr/~falcon/EPJB98b/EPJB98b.html) | Force; time | +1.6%; **−8.3%** | 5%; 5% | seen |
| Steel bead dropped 3.1 mm, measured | Force | +0.8% | 5% | blind |

Bold values missed the limit for the number itself; the text beside them says what the warning did. The bars, the glass blocks, the 2 ms runs of the plates, the tile and the trays ran at every default: automatic mesh, 2 ms (0.5 ms for the smallest tray), friction 0.2 and, except once for the tile, the gap of 0.5 mm. The worker's tests hold small plates of circuit board, ABS and steel, the smallest tray and the first glass block to these limits.

**Wave stress and real stress.** The wave stress `ρ·c·v` with `c = √(E/ρ)` is the peak stress of a bar only when Poisson's ratio is close to 0. In an ordinary metal the sides swing inward behind the front of the wave and raise the stress on the axis. The FD program gives 276 MPa for the steel bar, 1.57 times the 176 MPa of the wave, and the worker 269 MPa. So a peak stress about half as high again as `ρ·c·v` is right for steel or aluminium. With a ratio up to 0.2 the worker knows the most that a straight bar can have, and warns when the mesh gives over 10% more.

**The rim of the face on the floor.** With friction the elastic stress at that sharp rim has no finite value: in the FD program it rose by 20 to 25% each time the grid was halved. The FD stresses of the bars therefore leave out the 1 to 1.5 mm next to the sides. The worker leaves out a strip a quarter of the wall wide along that rim in elastic parts, and the FD stresses of the plates, glass blocks and trays leave out the same strip. A note gives its width and what the mesh shows there. In FD solutions of plates the peak stress changes by less than 4% when a sixth or a third of the wall is left out instead.

The time of contact depends on how its ends are read. Read from straight lines through the flanks of `F^(2/3)`, it is within 1% for all the balls and 3.6% short for the bead. The bead's contact stiffness was taken from the paper, so force and time are predictions but stiffness is not.

**Small trays read low.** The bottom of a tray bends on after the wave of the landing has passed, and has its highest stress in the middle, where the waves from its four walls meet. The two smallest trays read 11 to 13% low there, and finer elements did not bring them closer: the ABS tray read 17, 11 and 11% low with 4, 6 and 8 elements through its bottom. The model's floor takes part of the energy of each mesh node it stops, so the part comes back more slowly than it should; that is the most likely reason, but it was not proved. The result of a part that is no plain plate therefore says that its stress may read up to about 15% low (tested on the ABS tray).

When the landing of a thin wall cannot be solved on a finer mesh, as with linear elements, in an assembly or in a very wide plate, the older warning still gives a range for the force. That range ends at the force of a plane wave, `ρ·c·v·A`. No elastic plate can give more, because its edges only relieve the pressure. The FD value falls towards and below that force as its grid gets finer: 1241, 1226, 1221 and 1219 kN at 0.2, 0.1, 0.067 and 0.05 mm. So the range was left as it is. For the steel plate it ended 0.3% below the value at 0.1 mm, which was recorded as a miss.

A tube of 6061 aluminium, 45 in long, fell 30 ft onto an unyielding target in [four tests at Sandia](https://www.osti.gov/servlets/purl/1973920). The limit was two standard deviations of the tests. Results for a flat landing and one tilted 0.2°:

| Quantity | Measured | Flat | Tilted 0.2° |
|---|---|---|---|
| Rebound speed, ft/s | 9.5 ± 0.6 | **11.1** | **10.9** |
| Peak deceleration, g | 3000 ± 800 | 2655 | 2724 |
| Shortening, in | 0.170 ± 0.044 | 0.136 | 0.136 |
| Hoop strain at 1 in and 3 in, µε | 4900 ± 1860, 4800 ± 2640 | 4039, 5244 | 4302, 5282 |
| Axial strain at 1 in and 3 in, µε | −11500 ± 3020, −12600 ± 5280 | −10465, −10191 | −13807, −9537 |

The model bounces 15 to 17% too fast, so too little energy goes into yielding. The friction, 0.05, is the value the paper's authors chose to match the radial movement, so the hoop strain is not a fully independent check. The strains are permanent ones. No published measurement of elastic stress during an impact was found, so the peak stress rests on theory and FD alone.

The same part on three meshes, largest difference over the mean (limit 15%):

| Part | Floor force | Peak stress |
|---|---|---|
| Aluminium block, flat, 6, 4 and 3 mm | 5% | 13% |
| U-bracket with 4 mm walls, flat, 4, 3 and 2 mm | 1.8% | 5.0% |
| L-bracket with 5 mm walls and a sharp inner corner, flat, 5, 3.5 and 2.5 mm, blind | 0.8% | 4.4% |
| Block on a small pad, flat, automatic, 1 and 0.75 mm, blind | 0.5% | **17%**; no warning then, one now |
| Aluminium shaft with a groove, on its side, 4, 3 and 2.5 mm, blind | 0.4% | Not claimed, with a warning |
| Block on four sharp pyramid feet, 5, 4 and 3 mm, blind | 3.0% | Not claimed, with a warning |
| Cylinder on its side, 4, 3 and 2 mm | 0.9% | **22.5%**, with a warning |
| Cube on a 3 mm rounded edge, 5, 4 and 3 mm | 0.4% | **17.8%**, with a warning |
| Yielding cube on a sharp edge, 6, 4 and 3 mm | 1.7% | Not claimed, with a warning |
| Yielding cube on a corner, 6, 4 and 3 mm, first version | **41.6%** | Not claimed, with a warning |
| The same with finer elements, run as first planned, which ends before the part stops | 12.3% | Not claimed, with a warning |
| The same, run until it stops | 2.9% | Not claimed, with a warning |
| Yielding steel block on a corner, 6, 4.5 and 3 mm, blind | 3.2% | Not claimed, with a warning |

Four blind runs were wrong without a warning when they were first made:

- The first ball, 20 mm, read a peak stress 15.3% above Hertz's, just past its limit, and nothing questioned it. The elements at the contact are finer now (+7.1%).
- A steel cylinder on its side, 4 mm mesh, read a stress 22% above Hertz's line contact. The force was within 1%. The worker now warns about the stress where a rounded surface touches along a line, until the mesh there is fine enough for it.
- The block on a small pad read a stress 17% below that of a much finer mesh, with the force within 1%. The peak was at the sharp inner corner between pad and block, where theory gives no finite stress. The worker now warns when a peak is at such a corner.
- A steel ball sent without its CAD shape read a force 12% low and a stress 2.2 times too high. The mesh at the contact was fine, but it followed flat facets wider than the contact. The worker now measures the facets. Its warning says how much smaller the chord tolerance must be. Followed twice, that advice brought force and stress within 2% and 5% of Hertz and the warning went.

A second blow was checked with an aluminium cylinder that lands tilted by 3°: the slap of its far end, 0.46 ms after the first touch, is more than twice as hard as the first blow. The worker does not refine for it, and says so. A run that ends between two blows says that another follows. When the same cylinder was tilted by 30°, the warning about a second place also came, though the contact had only spread along the rim. That was not expected, and the wording now covers both.

A late peak was checked with a steel foot that carries an upright and an overhanging arm. The arm bends on after the blow. In a 2 ms run the peak stress is 988 MPa. Runs of 0.5, 0.3 and 0.1 ms read 318, 373 and 285 MPa, and each has a warning that the highest stress or another blow may follow. The worker tells a user to shorten a run only when both peaks lie inside the shorter one.

The stress along a line contact has a limit that no such check shows. A steel roller of 10 mm diameter and 3 mm length, with elements fine enough for the stress, read 1.03 times Hertz's stress for a long roller in the middle and 1.58 times at its square ends. An ordinary mesh can miss the ends, so the warning names them.

A roller that lands off level was compared with a stiff rod on an even row of springs. A steel roller of 12 mm diameter and 24 mm length, tilted by 0.0573°, has 54% of the force of a level one; the rod has 49%. At a hundredth of that angle nothing changes. The worker warns once one end is higher than the depth to which the blow would press a level roller, where the rod loses 4%.

At the default mesh and 2 ms, a 25 mm cube, a U-bracket, a 100 mm block and a 100 mm ball gave no warning, and two to four notes each.

Not checked: friction against a measurement, drops of several bodies against theory, faces with free-form curvature, strain-rate effects, and floors that give.

## Linear buckling

The worker’s own tests solve these cases with the automatic mesh and compare the first load factor with theory for a perfect elastic part. Steel, E = 200 GPa, ν = 0.3 unless noted. The limits were set before the runs and are the assertions of the tests in `buckle.rs`. “Blind” means that nothing like the case had been solved before with this version’s method.

| Case | Reference | Load factor | Theory | Difference | Limit | |
|---|---|---:|---:|---:|---:|---|
| Column 200 × 10 × 10 mm, one end free, 1 kN | π²EI/(4L²) | 10.31 | 10.28 | +0.3% | 5% | |
| Column 300 × 10 × 10 mm, one end clamped, the other held sideways, 1 kN | 20.19 EI/L² | 37.05 | 37.39 | −0.9% | 5% | |
| Column 200 × 10 × 10 mm under its own weight | 7.837 EI/L² | 21,286 | 21,209 | +0.4% | 5% | blind |
| Column as the first, pressed by 10 MPa on its free end | π²EI/(4L²) | 10.31 | 10.28 | +0.3% | 5% | blind |
| Plate 200 × 200 × 4 mm, edges held flat, squeezed along one direction, quarter model | k = 4 | 282.1 | 289.2 | −2.5% | 10% | |
| Plate 400 × 200 × 4 mm, the same | k = 4, two half waves | 283.9 | 289.2 | −1.8% | 10% | blind |
| Strip 200 × 20 × 2 mm on edge, clamped, 1 N down at its end (lateral-torsional) | 4.013 √(EI·C)/L² | 341.9 | 321.2 | +6.5% | 10% | blind |
| Ring, mean radius R = 50 mm, 2 mm thick, 1 MPa outside | 3EI/R³ | 3.180 | 3.137 | +1.4% | 10% | blind |
| Long tube of that section, ends held along the axis | 3EI/((1 − ν²)R³) | 3.511 | 3.448 | +1.9% | 10% | blind |
| Tube 100 mm long, ends held round (4 waves) | von Mises | 33.14 | 31.29 | +5.9% | 10% | blind |
| Tube 300 mm long, ends held round (3 waves) | von Mises | 10.89 | 10.62 | +2.5% | 10% | blind |
| Tube 100 mm long squeezed along its axis, ν = 0 | Et/(R√3) | 4367 | 4619 | −5.4% | 10% | blind |
| The same tube in steel, ν = 0.3 | Et/(R√(3(1 − ν²))) | 4457 | 4842 | −7.9% | 10% | |

The formulas are in S. P. Timoshenko and J. M. Gere, *Theory of Elastic Stability*, 2nd ed., 1961.

**Pressure follows the surface.** Pressures turn with the surface as the part buckles, and this load stiffness is part of the eigenvalue problem. Before, they kept their direction and the ring read 30% too high. A bar with the same pressure on every face but its clamp must not buckle like a column, since a fluid does not push it sideways: its first factor is above 700 times that of the column. Where a free edge makes the direction matter, both directions are solved and the lower factor is shown. The pressed column end is such a case: 10.3 with a fixed direction and 40.5 with a following one. The second would be wrong for a following load in any case, since such a column flutters before it buckles, which this study cannot find.

**Pressure from inside.** The ring and the long tube with 1 MPa inside must give no load factor and a load at which they yield within 5% of Lamé's thick-walled formula with von Mises' condition. The ring yields at 9.83 times its load (theory 9.79) and the tube at 10.9 (10.86, blind). Turned round, the ring's pressure must buckle it within 10% of 3EI/R³ on the inner face: 3.218 against 3.265. These two took 26 and 124 s before and take about 2 and 17 s now.

**Edges that cannot turn.** Two plates squeezed by supports that hold their whole edge faces read 408 and 444, which is right for clamped edges and 41% and 54% above theory for hinged ones (289.2). Both must carry a warning whose value for hinged edges is within 10% of that. It says 284 for the 400 mm plate held by rollers and 289 for the 200 mm plate held by frictionless supports (blind). The plates in the table above are held only across the plate at their edges and must not carry it.

**Mirror planes.** The 400 mm plate and the 300 mm tube are quarter models whose lowest shape is not a mirror image. Looking only for mirror images would read 17% and 38% too high in theory.

**Yielding.** Columns 50 and 120 mm long (10 × 10 mm, 250 MPa yield strength) buckle elastically at 1645 and 286 MPa. The estimate with yielding is 24.03 and 19.53 kN, against 24.05 and 19.53 kN from Johnson’s formula (limit 5%). This checks that the formula is applied as intended. It does not check the formula against measured columns.

**Not verified:** comparison with measured buckling loads, welded or bonded assemblies beyond a bonded column that must match the same column in one piece, slanted symmetry planes, slanted or curved edges held flat, the estimate with yielding for shapes other than bars, stiffened panels, and spheres or domes under pressure. Shell models are refused.

The limits as written, with the settings of each run, are in [fx-fea-limits/buckling.md](fx-fea-limits/buckling.md).

## Thin shells

The automatic shell mesh of a 150 × 150 × 2 mm clamped square steel plate gives a first frequency of 780.32 Hz. Leissa's clamped-square coefficient 35.99 gives 777.71 Hz (+0.34% measured difference, 3% limit). The test requests six modes, checks that they are finite, elastic and ordered, and checks the repeated pair. The 3% frequency limit is on the fundamental.

A 100 × 20 × 1 mm cantilever with a 0.05 N transverse load shows why a small displacement alone cannot rule out geometric effects. Adding 40 N axial compression changes the beam-column prediction from 0.0500 to 0.09669 mm. The displayed linear solution stays at 0.04999 mm. The nonlinear check behind the warning estimated 0.09614 mm. The test includes a pure-bending control. Tests on an axial strip and an oblique strip require no stability warning at 75% of the Euler load, a warning at 90% and a warning at 200 N. A reversed cycle also brackets the warning with 75% and 90% compression on its far end while the displayed tension stays clear.

Two fins share a base in a separate check. The 40 mm fin bends 60 µm under 0.9375 N. The 100 mm fin bends only 50 µm in a linear solve, but with 40 N compression its beam-column prediction is 96.69 µm. In two orientations the nonlinear check estimated 96.73 and 96.59 µm. A limit between the linear and amplified maxima cannot qualify the design for Apply Optimal based on displacement.

Shell studies were compared with plate and shell theory at the automatic mesh, with the limits 10% for the peak stress and 5% for the deflection set beforehand. The references, first runs and misses are in [shells.md](fx-fea-limits/shells.md). The worker's own tests assert 29 cases of single, curved and folded walls, and twelve of walls that meet in a T or are picked in pieces:

| Case | Peak stress against theory | Deflection |
|---|---:|---:|
| Square, round and long clamped plates under pressure | −0.5, +0.5, +1.3% | −0.1, −0.6, +0.4% |
| Square and oblong plates on simple supports (centre) | +0.1, −0.1% | −0.1, −0.3% |
| Tube with one end clamped, pressure on the outside skin (also without exact CAD surfaces) | +0.5% | −1.0% |
| Three tubes with the pressure on the bore and the shell on the outside | +0.7, +0.9, +0.6% | |
| Rectangular duct under pressure (corner, long wall) | −0.1, −0.5% | |
| Can with a flat lid, hemisphere with a clamped rim, both under pressure | −3.9, +1.4% | |
| Pipe, cantilever strip, quarter ring and folded bracket under a tip force | +4.2, +0.2, +7.4, +5.9% | +0.8, −0.0, −1.5, −2.8% |
| Slender round tube, 1 m by 20 mm, and box section, 0.8 m (stress half way) | −1.7, −0.2% | +2.0, −0.3% |
| Flat curved strip pulled in its own plane | −1.6% | −1.9% |
| Sheet-metal bends with an inside radius of once and half the thickness | +3.5, +3.6% | |
| Pulled plates with holes of 20, 5, 4 and 3 mm | −1.6, −0.8, −2.1, −3.6% | |
| Bent plate with a hole of 40 mm | −0.7% | |
| Scordelis-Lo roof (published linear value; see "Roofs" below) | | −3.1% |

The remaining case is the first natural frequency of the slender tube, −0.2%.

The ring and the bracket read high partly because beam theory leaves out what a clamp does to a wall with ν = 0.3.

The application meshes curved faces differently from those tests, so the cases A1 to A15 of [shells.md](fx-fea-limits/shells.md) also run on its own meshes. They were repeated on 2026-12-27 with the solver that this page describes: at the automatic size the peak stresses are −3.8 to +7.0% off, the deflections −2.9 to +1.1%, without a warning. Two end-to-end tests hold them. `shell_peaks_on_the_applications_own_mesh` has the clamped tube (+2.9%), a tube with the pressure on its bore (−1.3%), a plate whose small hole is only a square in the CAD mesh (−1.4%), a bend as tight as the sheet is thick (+2.0%), the deflection of the slender tube (+0.2%) and the warning for a wrong shell thickness (A7). It also joins a flange and a web with a CAD union: this T-section bends 1.1 and 1.3% less than the 10.46 µm of beam theory, with its sides picked next to the web and away from it, and the stress at the web's tip reads 1.9 and 1.7% low. `shell_cases_on_the_applications_own_mesh` has the other cases, the angle and the ring rib of the tables below (−4.4 to +2.3% and −2.6 to −0.4%), and three of the warnings below.

**Walls that meet in a T.** A web that ends at a flange shares no mesh points with it. Until 2026-12-26 each wall bent alone, and nothing said so: a small T-section bent 2.8 mm where beam theory gives 0.0105 mm. Such walls are now tied together. The limits are the same, 10% for stress and 5% for deflections and frequencies, and were written before the first run. The table gives the lowest and highest reading over every way to pick the faces, at the automatic mesh:

| Case | Reference | Stress | Deflection or frequency |
|---|---|---:|---:|
| T-section as a cantilever, five ways to pick it | beam theory | −1.7% | −1.0% |
| I-section as a cantilever, three ways | beam theory | +0.2 to +1.2% | +0.1 to +0.2% |
| Plate with a rib, on two supports, under pressure, three ways | folded-plate theory | +3.0 to +3.5% | −1.1 to +0.3% |
| T-section, first two natural frequencies, two ways | coupled bending and twist | | −1.6 to −0.7% |
| Strip with an upright pushed sideways, two ways | beam theory | +0.0 to +0.5% | −0.1% |
| Tube standing on a round plate, three ways | plate and shell theory | +1.1 to +9.4% | +0.4 to +1.4% |
| T-section with a slanted web, and with the web at the flange's edge, four ways each | unsymmetrical bending and twist | | −4.7 to +3.1% |
| Folded bracket and box section with their walls picked on different skins | as above | −0.3 to +5.9% | −3.9 to −0.0% |
| T-section with fillets of 1, 2 and 3 mm, three to five ways | beam theory | | −2.1 to +0.1% |
| Tube with a ring rib, pressure on the side away from the rib, rib inside and outside, three ways each | shell and ring theory | | −0.8 to +1.7% |
| Plate with a web above and one below, picked on opposite sides, two ways | beam theory | | −1.3% |
| Two fins on a block, each held on its own | beam theory | +0.0% | +0.2% |
| Angle with an inside fillet of half, one, two and three times the thickness, two ways (stress half way along) | beam theory | −7.2 to +3.3% | −0.5 to +1.6% |
| Tube with a ring rib whose fillets, up to the wall's thickness, are not picked; the tube beside the rib, limit 10% | solid model | | −8.9 to +8.1% |

The ring rib **missed** its 5% at first: with the sides next to it picked, the tube moved 5.6 to 6.6% too little (a reviewer saw up to 7.6% on another tube), because the shell of the rib reached to the middle of the tube's wall. The test was given 8% for such picks for a while. That is mended and the 5% are back: −1.9 to +1.7% at the automatic size and with elements of 4, 3 and 2 mm. The tube on a plate reads highest in the plate beside its foot; with elements of 3 mm that is −2.8%. The same cases at two element sizes set by hand (the box only at the automatic size) and the first one also with the skins at the offsets 0.5 and −0.5 stay within the limits. Ribs that cross and a gusset have no published solution. There, different ways to pick the faces agree within 0.5% in stress and 2% in deflection.

**Metal in fillets and corners.** Until 2026-12-27 the shell left it out: the angle bent 13% too much with a fillet as large as its thickness, and the tube moved 15% too much beside a ring rib with such fillets, both without a word. The metal now counts. A T-section with a flange of 50 × 3 mm and all its fillets picked deflects −1.6 to −0.3% off beam theory up to a fillet of three times the thickness. At four times it bends 6.5% too much with the near sides picked. That misses the 5%, and a warning says that the wall is uneven. At the clamp the angle's peak is held within 10% of beam theory only with ν = 0; with ν = 0.3 it reads 2 to 24% above it. The solid model of the tube is our own. Without fillets it is within 0.5% of ring and shell theory.

One miss stays, with a warning. When the fillet of a ring rib is picked, the shell joins the rib at the fillet's far edge, and the tube beside the rib moves too much under pressure. With a rib of 12 mm on a tube of 30 mm radius and 2 mm wall it is 39, 53 and 66% for fillets of 2, 3 and 4 mm inside the tube, and the warning says "up to roughly" 50, 80 and 100%. Outside it is 13, 24 and 26%, and the warning says 20, 30 and 50%. 161 solid models (radius 15 to 50 and rib 3 to 10 times the thickness) were compared once, and a test holds 40 of them. The number was at most 1 point too small for fillets up to three thicknesses and 14 points at four. For a low rib that is nearly all fillet it can be three times too large. Without a warning the tube was up to 13% off.

Tests also hold these: a slot of 0.02 mm between two walls is not bridged; walls that cannot be joined, and picked faces that do not hang together, are refused with the names of the faces, in static and modal studies, unless each piece is held on its own and the part does not go on between them (also not through a fillet that was not picked, from one to four times the thickness in radius); a support may list faces that meet only the other side of a wall, if the wall is held right across from them; pressure on a curved face acts on the strip over a joint too, also between the fillets of a rib, or a warning says that it does not; and the warning about a sharp inside corner in a sheet comes up at a corner of 90° and not at a fillet, a hole or an outside corner.

A wall of which neither side was picked is named in a warning. With half of the flange missing the T-section bends up to four times too much, and until 2026-12-26 nothing said so. Metal more than four shell thicknesses thick (a thick web, a pad, a thick end) gets a warning of its own since 2026-12-27: it gives the place and the thickness, and says that the deflection reads too large. It stays silent about a block or a frame that holds the shell. A small boss or standoff is not named, because the result is within about 5% without it (6.2% in the worst case found); larger ones, ribs, posts and tubes are.

An element size set by hand changes little, because elements at holes, folds, supports and on curved walls stay small. Tests hold the clamped tube at 10 to 50 mm, the slender tube at 20 mm, a clamped plate at 1 and 30 mm, a plate with a hole at 36 mm and the duct at 2.5 and 5 mm within the limits, without a warning. Small holes that come as squares from the CAD mesh are held within 2%, 3 and 4 mm wide, with elements of 2, 1 and 0.5 mm; until 2026-12-26 they read 8 to 12 times too high. If such a rim still cannot be rounded and the peak is there, the study gives no safety factor and says so. One miss is known: a tube of radius 50 mm and wall 0.5 mm with pressure on the bore read 12% high without a warning at 1.5 times the automatic size.

When the element limit is set too low, a warning says which way the result is off and by how much. For a peak that reads low it gives the likeliest size and a range, such as "by about 19 % (it can be 10 to 50 %)" for a peak at a hole that read 29% low. In the test, pulled plates with holes of 14 to 60 mm and 140 to 940 elements, the peaks were 7 to 51% low and always inside the range. The likeliest size alone was 0.5 to 2.3 times the real one. For a peak that reads high the warning says how much lower the real one can be. Bent plates with a hole that read 11 to 223% too high were all inside what it said.

**Walls that bend far.** A shell study is linear. A thin wall held all round also stretches once it bends by about half its thickness, and that makes it stiffer. Since 2026-12-27 a study whose walls move by more than a tenth of their thickness is solved once more with the way they moved taken into account. The results stay the linear ones. When the deflection or the peak stress is more than 10% off, a warning says which way, by how much, and what to do. The table takes the real values that follow from the second solve, before the warning rounds them, and compares them with published ones. The limits are 5% for the deflection and 10% for the stress:

| Case | Reference | Deflection | Peak stress |
|---|---|---:|---:|
| Clamped square plate, real deflection 0.7 to 1.9 times the thickness | Levy, NACA Report 740, Table 5 | −2.5 to −1.0% | −1.5 to +1.3% |
| Simply supported square plate whose edges cannot move in, 1.0 to 1.8 times | Levy, NACA Report 737, Table 9 | −0.4 to −0.2% | |
| The same, edges free to move in | Kaiser, quoted in Report 737 | +4.2% | |
| Clamped round plate, real deflection 0.7 to 3 times the thickness | the solutions that NACA Report 744 compares, up to 6% apart | inside their range, or up to 1.4% below it | |
| Shallow clamped domes, 0.6 and 2.4 thicknesses high, pushed in and pulled out; shown deflection over the real one | Kaplan and Fung, NACA TN 3212, Tables 1 and 4 | −0.7 to +2.6% | |
| Strip pulled or pushed along its length; the same ratio | Timoshenko and Gere | −0.7 to +0.2% | |
| Flat arch that gets softer; the same ratio | Timoshenko and Gere | −0.0 to +0.1% | |

For example, a 1 mm steel panel of 300 × 300 mm, clamped all round, under 5 kPa: the study shows 2.0 times too much deflection and a peak stress 36% too high, and says so. Where a bent wall is about to buckle or snap through, the warning says that it gives way and gives no number. The domes are silent at 7 and 8% off and warned from 13% on. Strips that bend by 29 times their thickness with a free end, plates with an edge that may slide, and plates that move by a fifth of their thickness get no warning.

**Roofs.** The Scordelis-Lo roof of the first table is a linear test case: its published deflection leaves out that the roof bends by more than its thickness under the published load. The study reads 3.1% below that published value, and says that the deflection reads about 18% too large and the peak stress about 13% too high for the real roof. A solid model of our own, with 47,729 nodes and large deformation on, gives the same 18 and 13%. Under a tenth of the load, where the roof hardly bends, the study is within the same 5% of the published value and gives no warning. One test holds all of this. Until 2026-12-27 that test asked for no warning under the full load; it was changed because the warning is true.

**Walls that are pushed together.** A wall that hardly bends can still buckle, and so can the pushed side of a thin beam that bends. Since 2026-12-27 a warning says that it "buckles or nearly does" when a perfect wall would buckle under 1.25 times the loads. It gives no number and names a Buckling study on the solid. Tests hold these cases silent at 75% of the load at which they buckle and warned at 100%:

| Case | Buckles at | The warning starts at |
|---|---:|---:|
| Strip 100 × 20 × 1 mm, clamped at one end and pushed | 82 N (Euler) | 80% |
| Plate 300 × 300 × 1 mm on simple supports, pushed on one edge | 2410 N | 80% |
| Round post, 10 mm across, 0.5 mm wall, 400 mm long, clamped at one end | 521 N (Euler) | 97% |
| Tube of 50 mm radius, 0.5 mm wall, 300 mm long, ends held round, pressure from outside | 0.326 MPa (von Mises) | 86% |
| Box beam 50 × 50 × 0.5 mm, 300 mm long, clamped at one end, pushed sideways at the other | 734 N (our own Buckling study on the solid; theory puts it between 400 and 1180 N) | 83% |

The strip under 200 N and the same tube with both ends clamped under 1 MPa are warned too; until then they were silent with safety factors of 21.7 and 1.43. This is a check, not a buckling study: it does not say what the wall holds, and real thin walls buckle earlier than theory says. TN 3212 also has tests. Five magnesium domes gave way at pressures at which the study says that its deflection is 18 to 33% too small because the wall gets softer. That the wall gives way it says only from 1.2 to 1.7 times those pressures.

**Time.** On the automatic mesh the check made studies of 1,500 to 24,000 elements up to 1.9 times as long, by about a second at most. With a finer element size set by hand it runs on the automatic mesh where that has less than a third of the elements, and added up to 14% on 130,000 to 390,000 elements. The solve time that is shown includes it.

**Thickness and frequency checks.** With a fixed 1 mm shell, wall thicknesses of 0.96 and 1.04 mm imply bending errors of −11.5% and +12.5% respectively. Both require static review. The 0.97 and 1.03 mm controls remain clear. The modal check uses the separate thickness tolerance, and flags missing geometry even when the total mass nearly matches. A boss adding 3% of the mass triggers that check. A sweep retains the frequency, but a frequency objective or limit keeps **Apply Optimal** disabled until the worker clears the frequency. The same rule applies independently to displacement. Regression tests include older reports with no review flag.

Other warnings that the tests assert: a shell thickness that is not the wall's (also beside a joint, up to 50 times too large), an uneven wall, a thick tube under pressure (its inside reads low), a bend with an inside radius under a quarter of the thickness (reads low), and pressure on a face with no shell behind it.

Not checked: the corners of a clamped box section (10 to 18% above beam theory), the peak stress at the end of a rib or gusset, in a fillet or at the foot of a boss (beside a ring rib the stress read up to about 12% low against the solid model). Other gaps include free-form surfaces, a round wall on a round one and measurements.

**A clamped plate loaded in its plane.** A 600 N load on a 300 × 100 × 3 mm plate gives 36 MPa nominal bending stress. The fixed end restrains lateral contraction. The computed corner peak grew from 36.78 MPa on the automatic mesh to 46.74 and 53.43 MPa at 4 and 2 mm. All three runs require a stress warning without a displacement warning. A rotated copy and a fatigue run also identify the corner. Two controls, transverse bending and uniform tension with zero Poisson ratio, do not trigger that warning. This check covers a straight clamp meeting a free rim on a flat plate.

## Nonlinear analytical benchmarks

The `analytical_` tests below run the worker's nonlinear static solver. Their limits are fixed in the test code.

### Elastoplastic bending of a bilinear cantilever

Set-up: an 80 × 4 × 10 mm bar clamped at x = 0 and loaded by a pure tip couple M about y. The steel is bilinear with E = 200 GPa, ν = 0, yield stress σy = 200 MPa and plastic modulus H = 20 GPa, so σ = σy + H εp with ε = σ/E + εp. Quadratic tets at 1.0 mm (the elastic control and two plastic cases) and 1.5 mm (one plastic case).

Reference: plane sections and the law above. With κy = 2σy/(E h) = 0.2 m⁻¹, a core |z| ≤ c = σy/(Eκ) stays elastic, and

M(κ) = 2b [E κ c³/3 + A (h²/8 − c²/2) + Et κ (h³/24 − c³/3)], with Et = EH/(E + H) and A = σy E/(E + H).

The outer-fibre plastic strain is εp = (Et κ h/2 + A − σy)/H. In the elastic control the tip deflects w = M L²/(2EI) with I = bh³/12. The outer fibres also move w h/L along the bar, so the largest displacement is w√(1 + (h/L)²).

Measurement: κ = |s_top − s_bot|/h, where s is the slope of axial displacement against x over mid-span on the top and bottom faces. Outer PEEQ is the mean of the nodal values on the top and bottom faces within 0.6 mesh sizes of mid-span. Core half-depth comes from a linear fit of side-face PEEQ against distance from the neutral axis, over nodes in the same band, outside the core and with positive plastic strain. The core is its zero crossing, and its value at the outer fibre is held to the same PEEQ limits.

| Check | Limit |
|---|---|
| Elastic κ at 0.5 κy, maximum PEEQ | 0.01 %, and 10⁻⁶ |
| Elastic tip displacement | 0.1 % |
| κ at 1.5 κy and 3 κy, 1.0 mm mesh | 1 % |
| κ at 1.5 κy, 1.5 mm mesh | 2 % |
| Outer-fibre PEEQ, on the faces and by fit, 1.0 mm mesh | 5 % |
| Outer-fibre PEEQ, on the faces and by fit, 1.5 mm mesh | 8 % |
| Summary maximum PEEQ against the largest surface value | not lower |
| Core half-depth error, 1.0 mm and 1.5 mm | 0.5 mm and 0.75 mm |
| Moment equilibrium, every solve | 10⁻⁶ |

The outer-fibre strain is (E/(E + H))(κh/2 − σy/E), so a curvature error δ becomes 3δ in PEEQ at 1.5 κy. The curvature limits of 1 % and 2 % give 3 % and 6 %, with 2 % left for strain jumps between elements.

The worker extrapolates plastic strain linearly from each element's four integration points to its nodes, as the solver does for stress. It sets negative values to zero, then averages over the elements around each node of a body. A linear strain field is reproduced exactly. Earlier workers spread each element's mean over its nodes, which pulled surface values inwards:

| Case | Integration points, outermost 0.5 mm (RMS error / outer value) | Earlier field, outer face | Field now, outer face |
|---|---|---|---|
| 1.5 κy, 1.0 mm | 2.0 % | −17.2 % | −2.2 % |
| 1.5 κy, 1.5 mm | 2.2 % | −25.9 % | −2.2 % |
| 3 κy, 1.0 mm | 0.6 % | −8.3 % | −0.6 % |

The summary's maximum PEEQ is the larger of the integration-point maximum and the nodal maximum. Integration points lie inside the elements, so on their own they miss a surface peak: by 1 % at the bore of the sphere below, and with steep gradients by more.

Not verified: stresses beyond plane sections, the stress state at the clamp and tip, and convergence on more than two meshes.

### Unloading and reversed bending of the bilinear cantilever

Set-up: the same beam under a couple M = M(3 κy) = 21.145 N·m as a preload. A second couple on the same face then ramps to −M (full unload) or −2M (net −M). The preload reaches full value at half the step and the solver always ends an increment there.

Reference: the section divided into 2,000 layers over the half-depth, each a uniaxial fibre with isotropic hardening (yield stress σy + H·PEEQ in both directions). Bisection finds the curvature that carries each moment. After unloading this agrees with κr = κ − M/(EI) = 1.4141 κy. Unloading is elastic, because its outer-fibre change of 1.59 σy is below σy plus the peak stress, 2.18 σy.

| Quantity | Theory | 1.0 mm | 1.5 mm | Limit (1.0 / 1.5 mm) |
|---|---|---|---|---|
| Curvature at full preload | 3 κy | −0.33 % | −0.39 % | 1 % / 2 % |
| Residual curvature | 1.4141 κy | −0.69 % | −0.82 % | 2 % / 4 % |
| Residual outer-fibre stress | −80.74 MPa | −79.78 MPa | −79.83 MPa | 2 % of σy |
| Residual stress over the depth, RMS error | piecewise linear | 2.1 % of σy | 2.7 % of σy | 3 % / 5 % of σy |
| Outer PEEQ after unloading | 1.8175 × 10⁻³ | −0.54 % | −0.64 % | 5 % / 8 % |
| Curvature after −2M | −1.2970 κy | – | +0.90 % | 4 % |
| Outer stress after −2M | −271.48 MPa | – | −271.70 MPa | 2 % of σy |
| Outer PEEQ after −2M | 3.5742 × 10⁻³ | – | −0.37 % | 8 % |

The residual curvature is a difference, so its limit is the curvature limit times κ/κr = 2.12. The depth limit allows for the kink in the profile at the edge of the elastic core, which linear recovery rounds off. Single nodes at the kink were up to 12 % of σy out at 1.0 mm and 19 % at 1.5 mm in scratch runs.

### Permanent strain and the enlarged yield surface of a bar

Set-up: a 40 × 10 × 10 mm bar on rollers, ν = 0.3, pulled to 1.25 σy as a preload and then taken to a second stress. Stress is uniform, so theory is exact and every limit is 10⁻⁴. Lateral strain is −νσ/E − εp/2, because plastic flow keeps the volume.

| Final stress | Theory | Largest error |
|---|---|---|
| 0 | permanent strain 2.5 × 10⁻³, PEEQ 2.5 × 10⁻³ | 3 × 10⁻⁸ |
| −1.2 σy | no new yielding, PEEQ 2.5 × 10⁻³ | 3 × 10⁻⁸ |
| −1.5 σy | permanent strain 0, PEEQ 5 × 10⁻³ | 3 × 10⁻⁸ |

**With large deformation on (the default).** The same three cases run again. The worker then hardens linearly in Kirchhoff stress τ = (F/A₀) λ over logarithmic strain, so ln λ = τ/E + εp gives the exact answer by iteration. The bar after unloading has PEEQ 2.5476 × 10⁻³, 1.9 % more than with small movement, because the bar thins. Elongation, lateral motion and PEEQ agree within 5 × 10⁻⁸, against the same limit of 10⁻⁴.

A fourth case bonds the bar to one that stays elastic. The elastic bar must show exactly zero PEEQ at every surface node, so recovery never mixes bodies across a joint. The far face of the yielding bar must be within 1 % of 2.5 × 10⁻³ (measured 0.002 %).

### Perfectly plastic spherical shell under internal pressure

Set-up: one octant of a shell, a = 10 mm, b = 20 mm, E = 200 GPa, ν = 0.3, σy = 200 MPa and no hardening, with symmetry supports on the three cut planes. The pressure makes it plastic out to c = 14 mm.

Reference (Hill, *The Mathematical Theory of Plasticity*, 1950, ch. V). By symmetry the equivalent stress is |σθ − σr| for Mises and Tresca alike, so the solution is exact for the worker's Mises law:

p = 2σy ln(c/a) + (2σy/3)(1 − c³/b³) = 222.19 MPa.

For r ≤ c, σr = −2σy[ln(c/r) + (1 − c³/b³)/3] and σθ = σr + σy. Outside c, Lamé's solution applies with yield just reached at c. The volume change is elastic, which gives PEEQ = 2(1 − ν)(σy/E)(c³/r³ − 1) and u(b) = (1 − ν)σy c³/(E b²).

The third run applies p as a preload and then −p. Since p is below twice the first-yield pressure, 233.3 MPa, unloading is elastic and the residual state is the loaded one less Lamé's stresses at p.

| Quantity | Theory | 2 mm | 1.25 mm | Limit (2 / 1.25 mm) |
|---|---|---|---|---|
| Bore radial stress | −222.19 MPa | −221.86 | −221.80 | 2 % of σy |
| Bore hoop stress | −22.19 MPa | −21.14 | −21.39 | 2 % of σy |
| Outer hoop stress | 68.60 MPa | 68.65 | 68.62 | 2 % of σy |
| Both stresses, all surface nodes, RMS error | – | 0.53 % of σy | 0.32 % of σy | 3 % / 2 % of σy |
| Plastic radius from the PEEQ field | 14 mm | 14.022 | 14.013 | 2 % |
| Outer displacement | 4.802 µm | −0.04 % | −0.01 % | 2 % |
| Bore PEEQ | 2.442 × 10⁻³ | −0.59 % | −0.41 % | 10 % / 5 % |
| Unloaded: bore hoop stress | −180.90 MPa | −180.77 | – | 2 % of σy |
| Unloaded: RMS stress error | – | 0.47 % of σy | – | 3 % of σy |
| Unloaded: outer displacement | 1.469 µm | −0.10 % | – | 3 % |

The bore PEEQ limits come from the error of linear interpolation of c³/r³ at the bore, 2.4 % × (mesh size/mm)².

### Plasticity: not verified, and known limits

- **Hardening 0 with a moment.** The strip of 100 × 10 × 6 mm at 2.5 κy moves 3.57 mm at the default settings where section theory gives 5.21 mm, −31 %, after some 2 minutes: a known miss. The face the moment is spread on cannot carry more than σy, so the finer mesh does not solve and the first one is kept. The result says so (tested).
- **The largest plastic strain of a part bent by a moment** is that of the face the moment is spread on. A bar 4 mm wide and 10 mm deep at 2 κy reports 4.25 % where the bending gives 0.124 %. The message about yielding also gives the largest farther from that face than it is wide, 0.136 % (tested).
- Kinematic or mixed hardening (the Bauschinger effect), curved hardening, large strain, and more than one load reversal.
- Unloading under pressure with large deformation on: a pressure cannot follow a preload there, and such a study is refused.
- Plastic strain in intermediate frames: the solver keeps it for the final state only.
- Plastic strain peaks at clamps, corners and loaded edges depend on the mesh, as stresses do there.
- With perfect plasticity the nodal von Mises stress can exceed σy near the elastic-plastic boundary (7 % at 2 mm and 4 % at 1.25 mm in the sphere), because it is extrapolated from the integration points.

### Yielding and bending at the settings of a new study

These are tests of the worker (`solid_cases.rs`), except where a row says otherwise. They run with large deformation on and the default load steps. The mesh is the solver's own unless a size is given. Theory and limits are those of the sections above.

| Case | Quantity | Error | Limit |
|---|---|---:|---:|
| Sphere under pressure, own mesh | radial and hoop stress in the bore, hoop stress outside | +0.14, +0.40, +0.22 % of σy | 2 % of σy |
| | RMS stress; outer displacement; bore PEEQ | 0.56 % of σy; +0.57 %; +0.24 % | 3 % of σy; 2 %; 10 % |
| Beam, 2 mm mesh: 1.5 κy, 3 κy, unloaded, bent back | curvature | −0.48, −0.86, −1.63, +2.21 % | 2 %, turned 4 % |
| | outer stress, of σy | +1.14, −0.25, +0.50, −0.33 % | 2 % |
| | outer PEEQ | −3.72, −1.21, −1.23, −0.58 % | 8 % |
| | RMS stress after unloading, of σy | 4.46 % | 5 % |
| Beam, own mesh: the same four | curvature | −0.09, −0.49, −1.62, +2.30 % | 2 %, turned 4 % |
| | outer stress, of σy | +0.54, −0.07, +0.50, −0.24 % | 2 % |
| | outer PEEQ | −1.87, −0.67, −1.20, −0.51 % | 8 % |
| | RMS stress after unloading, of σy | 3.06 % | 5 % |
| Steel strip, own mesh, couple, 2 κy | movement; curvature; outer stress; outer PEEQ | −2.65 %; −1.61 %; +2.23 % of σy; −3.31 % | 10 % each |
| The same, 4 κy | the same | −6.29 %; −3.31 %; +1.39 % of σy; −2.86 % | 10 % each |
| Aluminium strip 80 × 8 × 4 mm, own mesh, couple, 3 κy (one blind run by hand, not a test) | the same | −5.92 %; −3.81 %; +1.60 % of σy; −4.62 % | 10 % each |
| Steel sheet 100 × 40 × 3 mm, own mesh, end force, 2.5 κy at the clamp | movement | −0.44 % | 10 % |
| | outer stress and outer PEEQ, 1 to 2 thicknesses from the clamp | +0.81 % of σy; −1.32 % | 10 % each |
| Steel bracket, 6 mm thick, own mesh, about 1.5 κy in its upright | movement; outer stress; outer PEEQ | −0.22 %; +1.34 % of σy; −1.16 % | 10 % each |
| Pulled steel disc with a hole, 6 and 30 mm radius, own mesh | PEEQ and hoop stress at the hole; movement of the rim | −1.20 %; +1.17 % of σy; +0.14 % | 10 % each |
| Cantilever under an end force, PL²/(EI) = 5 and 10 | deflection | −0.05, −0.04 % | 3 % |
| | shortening | −0.02, −0.01 % | 3 % |

**The solver's own mesh is made finer where the part yields.** The first mesh of the 10 mm deep beam has 4 mm elements, and the yielded zone is less than two of them deep. The study is then meshed again with smaller elements in that zone, sized by its depth and by the thickness of the part, and solved again from the start. This happens at most three times, and the mesh gets at most 15 000 nodes more. It happens only if the study gives no element size; a size you give is kept. Before this change the own-mesh rows missed six of these limits.

The finer elements are not always even. In a plate that bends they are up to four times flatter than they are wide, and in a part with one section all along, such as a bracket, up to four times longer along it, as far as the strain of the first solve changes little in that direction. Without this the sheet and the bracket would need several times as many nodes: the sheet's PEEQ read 52 % too low before, and the bracket's 25 %. Parts in contact, parts with other shapes, and imported bodies whose faces are not known as planes get even elements. The sheet without known planes had its stress 10 % of σy higher and its movement within 0.3 %, and the result warned (by hand).

The strips, the sheet, the bracket and the disc harden by 1 % of E, the app's default. A small error in the stress is then a large one in the movement, which is why they are tested apart from the beam with its 10 %. The steel strip measures 100 × 10 × 6 mm; steel here is E = 200 GPa, ν = 0.3, σy = 250 MPa, aluminium 70 GPa, 0.33, 270 MPa. References: section theory for the strips; for the sheet, whose long edges are kept from moving in, the same theory with plane strain across it; for the bracket a rod of that section with large turns; for the disc plane stress with Hencky's law, integrated from the hole outwards.

What is left:

- **The error grows with the bend, up to −6.3 % in the movement at 4 κy.** Most of it is not the mesh: with 1.2 mm elements it is −5.6 %. Beside the clamp and the loaded face the strip cannot narrow, so it bends less there than the reference assumes. Before, at 4 κy, the strip moved much too little for another reason: its moment shrank as its end turned ([below](#moments-on-faces-that-turn)). Beyond 4 κy nothing is tested.
- **Where a part gives way, movement and plastic strain are rough.** At 4 κy half a percent more moment bends the strip 7.9 % further. The result says 7 % and calls both rough (tested). The message appears where 1 % more load would move the part by some 12 % or more. An aluminium bracket 12 mm wide, loaded to twice its yield curvature by the undeformed shape, shows why: the rod reference moves 25 mm at 98 % of the load and 57 mm at 99 %. The solver gave 28 mm at the full load (30 mm on a finer mesh) where the reference gave 64 mm, a miss of −56 %, and PEEQ −37 %. It was a blind run without a word at the time; the result now carries this message.
- **A zone that has only just formed stays too thin.** An aluminium sheet 60 × 30 × 2 mm at 1.8 κy (blind, by hand) was within 1.0 % in its movement and 2.0 % of σy in its stress, but its PEEQ near the clamp, 0.07 %, read 16 % too low. The result warns and gives sizes: up to 0.033 % of strain too low, up to 6 % of σy too high.
- **On elements of the user's** the result warns wherever a tested strip was more than 10 % off. Tested: 6 mm strip on 3 mm elements at 3 κy (movement +11 %, PEEQ +23 %) and at 1.5 κy, on 2 mm at 1.2 κy, all with the message, and on 2 mm at 2 κy (within 10 %), without. A bar 4 mm wide and 10 mm deep on 2 mm elements, bent to 1.2 κy and unloaded, misses 0.004 % of strain, a fifth of its PEEQ; the message says up to 0.009 % (tested; there was none before). With 2 mm elements the strip at 1.5 κy has the message although all four quantities are within 7 %. With 5 mm elements at 2 κy the movement reads 27 % too little; the message says "up to about half" (tested).
- **At a hole** the plastic strain was compared with Neuber's rule too: a steel plate 120 × 40 × 4 mm with a 12 mm hole, pulled to 0.8 σy over its net section (blind, by hand). PEEQ came out 22 % lower than the rule gives, a miss against the limit of 20 % set before; the stress was within 0.2 % of σy. Meshes of 1.6 and 1.0 mm give 17 to 19 % lower, so 5 % is the mesh and the rest the rule, which is known to overestimate.

The cantilever is compared with the elastica, the exact shape of a bar that does not stretch (Bisshopp and Drucker 1945; table in Mattiasson 1981).

### Moments on faces that turn

With large deformation on, a remote load keeps the force and the moment you gave, in size and direction, on the face where it is now. The arm from the face to the remote point turns with the face. A bearing load goes on pressing toward the axis of the bore, without a moment about it. The solver itself applies fixed forces to the nodes, whose moment shrinks with the cosine of the turn; the worker therefore solves such a study in stages with the forces of the turned position, and corrects them at the full load until the moment is right within 0.03 %. If the face turns too little to change the moment by 0.1 %, nothing is solved again. A plain force on a face and gravity keep their direction, as they should; a pressure follows its face.

Tests of the worker, on a strip 100 × 10 × 2 mm (70 GPa, ν = 0) with the settings of a new study unless noted:

| Case | Quantity | Error | Limit |
|---|---|---:|---:|
| End moment, rolled by 90° and by 180° | end against the arc, of the length, at every point of the history | up to 0.03 %; up to 0.18 % | 1 % |
| Force at 40 or 50 mm from the face | end against the elastica with an arm, of the length | up to 0.02 % | 1 % |
| End moment, 45°, with a contact in the study | end against the arc, of the length | 0.01 % | 1 % |
| Square bar 5 × 5 × 100 mm, twisted by 90°, 2 mm elements | turn against Saint-Venant | −1.8 % | 3 % |
| The same on its own mesh | the same | −0.9 % | 3 % |
| Bars 5 × 5, 10 × 10 and 10 × 3 × 100, 10 × 5 × 200 and 5 × 5 × 400 mm on their own mesh, small twist | the same | −1.0 to −3.9 % | 4 % |
| Strip 150 × 12 × 3 mm, 120° (one blind run by hand, not a test) | end against the arc, of the length | 0.05 % | 1 % |

Where the moment does not stay right, the result says so, with its size:

- **Arc length.** Such a study cannot be continued with new forces. At 40° the moment was 23 % too small, which the message states (tested to 1 % of the moment); at 5° there is no message. Movement and stress are off in the same direction.
- **With contact** the moment is put right at the full load only. The points before it stay too weak, and the message names the worst.
- If the solve with the full moment does not finish, the message says not to use the result.

The solver's own elements for so slender a bar used to be as large as it is thick, and it twisted 4 to 12 % too little; it now makes up to about 5,000 smaller ones. Studies with contact or yielding do not get them. A bearing load on a bore that turns is checked in a unit test of its forces only, not in a solved study. More than half a turn is not tested.

**Elastic parts past 5 % strain.** A bar of a 3 GPa polymer squeezed by 25.65 kN shortens by 4.000 mm with the law of elastic materials and by 3.039 mm with that of yielding ones. Both are the closed forms of their law, to 0.01 %. Real materials lie nearer the second. The result warns past 5 % strain, says on which side the error lies, and gives its size as 1.5 to 3 times the strain. A bar squeezed by 3 % gets no warning.

### Plane-strain Hertz line contact

Set-up: a steel cylinder segment (R = 40 mm, E = 200 GPa, ν = 0.3), cut to y ≥ 2.5 mm, is pressed by a prescribed approach of 150 µm or 75 µm onto a polymer block (E = 3 GPa, ν = 0.3, 40 × 20 mm). Both bodies are 0.7 mm thick in plane strain. The block base is fixed, and contact is frictionless penalty contact. Two approaches run on a 0.7 mm mesh and one on a 1.0 mm mesh.

Reference (Johnson, *Contact Mechanics*, §4.2): with F' = F/t per unit thickness and 1/E* = (1 − ν₁²)/E₁ + (1 − ν₂²)/E₂,

b = √(4F'R/(πE*)), p0 = 2F'/(πb).

F' is the integral of the block-top pressure. The contact half-width comes from a fit of p² = p0²(1 − x²/b²) to nodes with p ≥ 0.3 p_max.

The approach is an input, so F(δ) is not checked against a closed form, because the line-contact approach relation depends on the finite cylinder and block. The checks cover force balance, peak pressure, contact width and the scaling of b² with F'.

| Check | Limit |
|---|---|
| H1: pressure integral times t against the solver's contact force | 2 % |
| H2: p_max against p0 at the FE force, 0.7 mm | 3 % |
| H3: fitted b against b at the FE force, 0.7 mm | 3 % |
| H4: (b₂²/b₁²)/(F₂'/F₁') − 1 for the two 0.7 mm approaches | 3 % |
| H5: 1.0 mm against 0.7 mm, p_max and b | 3 % |

The 1.0 mm run is limited only through H1 and H5. Its fitted width scattered by about 2 % against theory in prototype runs.

Not verified: finite-depth and finite-width half-space effects beyond what H2–H4 capture, the force–approach law, subsurface stress, and convergence on more than two meshes.

### Bodies held by contact under a force

#### A flat pad on two materials

A 10 × 10 × 5 mm steel pad sits centrally on a 30 × 30 × 5 mm plate fixed underneath. A uniform 10 MPa pressure on the pad applies 1000 N. Friction is 0.2 and large deformation is enabled. The new automatic mesh balances the sizes on the two sides of an eligible, fully covered flat interface. The rule is limited to elastic parts with opposite planar ends, a single contained footprint and a large disparity in their target sizes. For this footprint the common target is at most half either thickness and one sixth of the pad width. These are size targets for an unstructured mesh. Explicit sizes, plastic material laws and partially covered pads follow other rules.

| Plate | Previous / new time | Previous / new normal force | Previous / new maximum displacement |
|---|---:|---:|---:|
| Steel, E = 200 GPa, ν = 0.30 | 162 / 33 s | 999.954 / 999.953 N | 0.402 / 0.405 µm |
| Compliant, E = 3 GPa, ν = 0.35 | 1060 / 176 s | 999.920 / 999.917 N | 8.566 / 9.498 µm |

These are individual CAD-to-worker runs on a busy Apple Silicon Mac with two solver threads. They measure elapsed time on these cases only. The softer plate's maximum displacement changed 10.9% at the edge, while the mean pad travel changed 8.7%. Switching from 2 mm elements on both sides to the new automatic 1.667 mm changed mean pad travel by about 1%. The new result explicitly identifies eight open and six highly uneven points among 60 interior candidates. The pressure map needs further refinement before estimating local stress. Equilibrium alone does not validate individual pressures.

A separate replay reads every triangle in all four load steps on both plates. Before the surface-field change, sharing a vertex with the loaded face painted pressure onto 103 triangles on the four free sides of the pad. All 103 now stay at zero. The 344 loaded triangles retained their original values. At full load, integrating the piecewise linear display field on the undeformed footprint gave 991.58 N and 1006.20 N respectively. Use the solver's contact force above for equilibrium. A nodal maximum exported on the volume mesh cannot distinguish adjoining faces.

A path between two nodes on the pad used to sample the opposing plate as well. Running the previous Rust node search on the saved fields, 16 of 32 samples came from the opposing plate. At full load the corrected mean along the path changed from 4.22 to 8.43 MPa on steel and from 3.52 to 7.01 MPa on the compliant plate. All 32 readings now stay on the pad at each step, with and without the computed deformation. The pressure path tests place another mesh at the contact plane and check that all samples stay on the named pad face, even if the plate has closer nodes. A shared edge, contradictory face tags or a legacy field without triangle corners gives no curve.

On the saved steel and compliant plates, selecting the maximum stress marker used to show one of several corner pressures. At full load on the compliant plate, node 4107 showed 0 MPa on the stress plot while the pressure maximum at the same node was 75.312 MPa. The check now visits the stress and pressure markers at all four load steps on both plates, then reorders the triangles and repeats. All 16 ambiguous stress selections withheld pressure. All pressure selections kept the value of the marked corner. The UI regression also checks refreshes after the plot or load step changes.

The averaged stress marker on node 4107 used to report 92.107 or 64.121 MPa as the unaveraged value depending on triangle order. Both orderings now report the 92.107 MPa maximum over the incident elements. On each plate, the first three increments omit the element and two principal stress fields. The viewport painted a dash for all 18 missing readings in each ordering. At zero deformation a section keeping y ≤ 9 mm removed the pad, its maximum, the probe and both path labels. Removing the cut restored the labels.

The viewport replay also sends pointer events. A press two pixels below a clipped 75.312 MPa maximum used to select it at node 4107. With either the viewport or a tighter parent clip, a click at (520, 101) now selects visible plate node 3605 at 0 MPa. Two clicks place A and B on visible nodes 3605 and 3658. A click outside is ignored. Opening the clip restores the maximum. Both triangle orders gave the same readings.

The two-block bridge tests separately require a warning for each contact when the pressure contour extends beyond the physical support. On the CAD box press, the surface test also checks every saved pressure frame at shared edges. A free side must read zero at a vertex where the pressed face carries a positive pressure. Normal forces, friction and deflection keep their original tolerances.

These benchmarks press or pull bodies that only contact holds in at least one direction. The worker steadies such a body with weak grounded springs while the contact closes, then releases them. Each held case therefore also checks that the springs carry less than 1 % of the load and that no "contact alone" warning appears. All use quadratic tetrahedra. Every case runs with large deformation off and on; on is the default for new studies.

**Hertz line contact, force control.** A steel cylinder (R = 40 mm, E = 200 GPa) is pressed onto a 40 × 20 mm polymer block (E = 3 GPa), ν = 0.3, plane strain, frictionless. Theory: b² = 4F′R/(πE\*), p₀ = 2F′/(πb) (Johnson, *Contact Mechanics*, 1985, §4.2). The load, 255.10 N on 1 mm thickness, is chosen for b = 2 mm.

**Hertz sphere on a flat, force control.** A quarter of a steel cap (R = 20 mm) is pressed onto a quarter polymer block, 10 contact radii wide and deep. Theory: a³ = 3FR/(4E\*), p₀ = 3F/(2πa²) (same source). The full load, 216.53 N, is chosen for a = 1 mm.

**Block with friction.** An 8 × 8 mm slider (E = 70 GPa, μ = 0.3) is pressed onto a fixed base by N = 1000 N. A push T = 0.7 μN must be returned by the base (stick). A 20 µm drag must take μN (slip). A push of 1.3 μN has no equilibrium and must be refused with that reason, or must carry a warning that contact does not hold the body. The force is read from the stretch of a bar on the slider, because the result has no tangential contact force.

**Strip held by friction.** A strip of thickness t (E = 2 GPa, ν = 0) lies on a stiff base under a uniform pressure q = 0.1 MPa and is pulled at one end by P = μN/2. It slips over a length ℓ and sticks beyond it. With constant friction in the slip zone, the axial force falls linearly and the displacement is u = μq(x − xₛ)²/(2Et), as in the constant-shear model of fibre pull-out. The pull acts t/2 above the friction, and its couple presses the pulled end down, so ℓ = P/(μqw) − μt/2 and the pull-out is μqℓ²/(2Et). This correction is 0.75 % of ℓ and 1.5 % of the pull-out here. It was derived after the first trial runs showed the difference. It contains no fitted constant.

"Off" and "on" are large deformation. For the two Hertz cases with large deformation, positions are those of the deformed surface.

| Case | Quantity | Theory | Off | Error | On | Error | Limit |
|---|---|---:|---:|---:|---:|---:|---:|
| Line, 0.6 mm mesh | largest pressure (MPa) | 81.20 | 80.47 | −0.90 % | 78.93 | −2.80 % | 3 % |
| | fitted p₀ (MPa) | 81.20 | 80.08 | −1.39 % | 78.80 | −2.96 % | 3 % |
| | b (mm) | 2.000 | 2.017 | +0.83 % | 2.053 | +2.66 % | 3 % |
| Sphere, 0.40 mm mesh | p₀ (MPa) | 103.39 | 102.69 | −0.68 % | 100.26 | −3.03 % | 5 % change to the finer mesh |
| | a (mm) | 1.000 | 0.977 | −2.30 % | 0.984 | −1.64 % | 5 % change to the finer mesh |
| Sphere, 0.25 mm mesh | p₀ (MPa) | 103.39 | 103.27 | −0.12 % | 100.35 | −2.94 % | 5 % |
| | a (mm) | 1.000 | 0.9996 | −0.04 % | 1.0166 | +1.66 % | 5 % |
| Block, stick | force in the bar (N) | 210 | 209.97 | −0.02 % | 209.79 | −0.10 % | 2 % |
| Block, slip | friction force (N) | 300 | 299.91 | −0.03 % | 299.88 | −0.04 % | 2 % |
| Block, 1.3 μN | outcome | no equilibrium | refused, friction holds at most 300 N | | the same | | must not look valid |
| Strip, t = 2 mm, 2 mm mesh | friction traction (kPa) | 30.00 | 29.87 | −0.44 % | 29.87 | −0.44 % | 2 % |
| | slip length (mm) | 39.70 | 39.80 | +0.24 % | 39.80 | +0.24 % | 2 % |
| | pull-out (µm) | 5.910 | 5.915 | +0.07 % | 5.914 | +0.07 % | 2 % |
| Strip, t = 1 mm, 1.5 mm mesh | friction traction (kPa) | 30.00 | 29.87 | −0.42 % | 29.87 | −0.42 % | 2 % |
| | slip length (mm) | 19.85 | 19.90 | +0.23 % | 19.90 | +0.23 % | 2 % |
| | pull-out (µm) | 2.955 | 2.958 | +0.09 % | 2.957 | +0.08 % | 2 % |

**The line contact passes only just.** With large deformation on, its fitted p₀ is 2.96 % low, against a limit of 3 %. That leaves 0.04 %. Most of the miss is the material law, as explained below: Hertz's theory assumes small strain.

The springs carry about 0.01 % of the load, and the tests allow 1 %. Contacts between flat faces are solved to a force tolerance of 1e-5 of the load. An earlier worker that kept its springs left 26.9 % of the line-contact load in them, and both p₀ and b came out 12 to 16 % low. The line test fails on that worker.

**Large against small deformation.** The largest pressure must agree within 3 %. The tests check it for the line (−1.9 %), the 0.4 mm sphere (−2.7 %), the block (−0.1 %) and the strips (−0.3 %). **Two cases miss it: the 0.25 mm sphere with −3.1 % and the 60 mm pin in a bore below with −3.6 %.** The limit stays at 3 %. For these two the tests only guard the known value (3.5 % and 4.5 %), so they notice a change; that is not an acceptance.

**Law or contact?** An earlier version of this page called the difference an effect of strain and not an error of the contact, because it shrinks in proportion to p₀/E. That was no proof. In a Hertz contact p₀/E is proportional to a/R, so many errors of the contact would shrink in the same way. This test separates the two: geometry, mesh and load stay the same, and only the law of the polymer changes.

- *St. Venant–Kirchhoff*, which the solver uses for elastic materials: stress linear in the Green–Lagrange strain. A bar in compression is softer than Hooke's law by about 1.5 times the strain.
- *Logarithmic*, which the solver uses for materials with a yield stress and a hardening modulus: stress linear in the logarithmic strain. A bar is stiffer by about 1.5 times the strain. The yield stress is set to 1 TPa, so nothing yields.

Half the difference between the two results is the part of the law. Their mean is all the rest: the changed geometry, true instead of original area, and any error of the contact. The limits were set before the runs: the sign must change, and the rest may be at most half the part of the law.

| Case | St. Venant–Kirchhoff | Logarithmic | Part of the law | Rest | Limit on the rest |
|---|---:|---:|---:|---:|---:|
| Sphere, 0.40 mm mesh | −2.69 % | +1.80 % | 2.25 % | −0.44 % | ±1.12 % |
| Sphere, 0.25 mm mesh | −3.09 % | +1.89 % | 2.49 % | −0.60 % | ±1.25 % |
| Line | −1.92 % | +1.06 % | 1.49 % | −0.43 % | ±0.74 % |

So about four fifths of the difference come from the law. The rest, 0.4 to 0.6 %, has the size that the geometry alone may have at 3 % strain, but this test cannot tell it from an error of the contact. With large deformation off, both laws give the same pressure (relative difference below 10⁻¹²). The test suite repeats the 0.40 mm sphere.

The pin's difference has another cause: with large deformation off its pressure scatters, as described there. Real polymers follow neither law exactly. At several percent strain the choice of law matters more than the difference above.

**The block no longer slides while its contact closes.** With large deformation on, its contact could only be closed without friction, and the slider slid by 1.2 µm meanwhile. It now sticks from the start: its largest displacement is 8.3 µm with large deformation on and 8.5 µm with it off. Contacts that are not flat or not closed from the start may still be closed without friction; the result then says how far the part slid.

**What was wrong before.** Until this version the 0.25 mm sphere failed with large deformation on, with 99.9 % of the load in the springs. The solver then pairs the contact faces anew at every iteration and drops a pair that is deeper than half a mesh element. The first Newton correction pressed the ball in 0.37 mm, against a reach of about 0.035 mm, and all contact was lost. Each load increment can now start from its small deformation solution. It is then solved with the large deformation equations to the same tolerance. This is done only if all of these hold: a body is held by contact alone, no contact has friction, there is no preload, moving support, temperature load or arc-length control, and the load is divided into at most 20 increments, and no more than the study's own cap (its first increment is at least 1/20 of the load and at least 1 divided by the largest number of increments). All other studies start each increment from the last state, as before. For them only the check described under "Bodies inside each other" was added. The two Hertz cases start with the whole load in one increment; at the default first increment of a quarter the largest pressure of the 0.25 mm sphere is the same within 0.02 %. The 1 mm strip gave the right numbers but the check that contact holds it failed: that check changes so little that the solver's residual was already at round-off, far below its tolerance, and a residual that does not fall there counts as a failed solve. Only if the solver stops for this reason is the check now repeated with 100 times stiffer springs, whose effect is well above round-off. After any other failure it is not, because stiffer springs could hide that a body is loose.

**Bodies inside each other.** With large deformation on, one body could also be pushed through another in one increment, with no contact force and no warning. Every converged increment is now checked for two things:

- The surfaces of a contact are inside each other, or went through each other.
- A body that contact held has left its contact, and more than 1 % of its load is in the stabilizing springs.

In both cases the load is solved again in smaller increments, down to 1/16 of the study's own. After that every other way to solve the study is tried once at most. If none works, the study stops with an error that says which contact was passed or which body came loose. At most five solves of the load are lost this way, besides short checks while the springs are released. (Bodies that a contact never held are reported as before, with the warning that contact alone does not hold them.)

A mesh node that touches another body is not inside it. The limit is 5 % of V/A, the volume of the mesh element over the area of its face, or about 1/60 of the element's height. This matters where a body also rests on faces that are not in the contact.

The check does not see everything:

- Parts that overlap before the load by more than half of V/A, which is a sixth of the height of a mesh element, or on faces that are not in the contact. The solver finds no contact there, so contact force is missing. The result carries a warning. A smaller overlap is taken out without any strain or pressure, so an overlap in the model never acts as a press fit.
- A thin part that is passed by only some of the surface while the rest of the contact still holds.
- Bodies whose edges cross with no mesh node of either inside the other.
- Places where bodies meet on faces that are not in any contact. The solver lets them pass into each other there. Only where a surface of a contact also rests on such a face does the check see it. The result then carries a warning from 0.1 % of V/A on, and the study stops if the surface goes in deeper than the limit above.

On a block of 354 000 elements with 200 contacts the check takes 0.1 s per increment and 120 MB (first version: 0.9 s and 2 GB), after 1.5 s of preparation.

**Time.** The line contact takes 39 s with large deformation and 17 s without (2.4 times; it was about 11 times). The first corrections no longer fail, so there are no increments to repeat. The iteration number in the results counts every solve that ended, also those that only gave a starting guess or whose state was dropped: 60 for this case, of which 33 belong to the states that were kept. The solver reports no number for a solve that failed, so those are missing in the count.

**A fine pin in a coarse bore takes long but solves.** A 0.3 mm mesh on the pin against 2 mm in the bore (radius 10 mm, clearance 0.1 mm, half of a 0.4 mm slab, 82 000 nodes) takes 20 minutes with large deformation and 12 minutes without, on two threads of a busy computer. Each of its 284 iterations takes about 4 s. The contact returns the load within 0.01 %, and the largest pressure is 6.7 % lower than with large deformation off (limit 10 %). The progress display used to stay at "Load factor 0.000" for the whole time; it now shows how much of the load is reached.

**Pin in a bore (conforming contact).**

Set-up: a stiff pin (E = 200 GPa) in a 10 mm radius hole of a soft plate (E = 0.2 GPa, ν = 0.3), radial clearance d = 10 µm, plane strain, frictionless, half of a 1 mm slab. The load on the half pin is 3.846 N, so P/(μd) = 10 with μ the shear modulus of the plate. The pin is held in the load direction by contact alone. The mesh is 0.5 mm on both arcs. Analysis settings are the defaults.

Reference: the rigid frictionless pin with clearance in an infinite plate, as given by E. Radi, "Surface elasticity effects in pin-hole contact with radial clearance", *European Journal of Mechanics A/Solids*, 106294, equations 2.6 and 3.3 with no surface elasticity. The equations were solved numerically for this comparison and agree with the paper's curves as far as those can be read. For the 60 mm plate the same equations use the compliance of a plate clamped at 6 radii.

| Plate, large deformation | Expected p₀ (MPa) | p₀ from 0–10° | Angle where p = 0.3 p₀ | RMS deviation over 0–60° |
|---|---:|---:|---:|---:|
| Limit | | 3 % | 3 % | 3 % of p₀ |
| 150 mm, on | 0.5067 | +0.26 % | 63.70° (+0.01 %) | 0.73 % |
| 60 mm, on | 0.5152 | −0.01 % | 62.73° (−0.03 %) | 0.54 % |
| 60 mm, off | 0.5152 | +0.01 % | 63.91° (+1.86 %) | **5.5 % (miss)** |

The 150 mm plate stands for the infinite one of the paper; its rim alone explains +0.28 % of p₀. It has 303 000 nodes and took 41 minutes on a busy machine, so the automatic test uses the 60 mm plate.

**With large deformation off the pressure scatters.** The mean is right but single nodes are up to 21 % of p₀ off, more to the sides than at the bottom. The solver then keeps the direction of every contact facet as it was before the load. The pin moves by 3.6 times the clearance, and along the sides it slides over facets that are up to a degree out of the true direction. Elements of 0.25 mm on the pin alone bring the deviation down to 4.2 %. Use large deformation, the default, for a pin with clearance.

The result now gives a warning with the size when this happens, and none with large deformation on.

**What a coarse contact patch does.** Count the elements from the middle of the touching area to its edge. The tests of the worker press the cylinder and the ball above on meshes with about 1, 2 and 4 of them:

| Mesh | Largest pressure | Largest stress beneath | Warning |
|---|---:|---:|---|
| Line (b = 2 mm), 2 mm | −1.0 % | +31.0 % | yes |
| Line, 1 mm | +5.0 % | +14.4 % | yes |
| Line, 0.5 mm | +0.4 % | +9.2 % | no |
| Sphere (a = 1 mm), 1 mm | −13.0 % | −7.7 % | yes |
| Sphere, 0.5 mm | +0.7 % | +9.9 % | no |
| Sphere, 0.25 mm | −1.6 % | +4.3 % | no |
| Line, a hundredth of the load, 2 mm | −67.7 % | – | yes, "cannot be used" |

The stress is the largest von Mises stress in the block, 0.558 p₀ below a line and 0.620 p₀ below a sphere. Without a warning the pressure must be within 5 % and the stress within 10 %; with the milder one, 20 % and −10 to +35 %. In six further cases run once on finished code, one was off by more than its warning then said: a sphere with 1.5 times the load, 0.6 mm elements and the stiff ball as secondary side read +143 %, against "up to about twice". The text now says two to three times too high, and this case is a test of that.

**The solver's own mesh is made finer where round faces touch.** The meshes above have sizes given by hand. Without any, the study is first solved with large deformation off on a mesh twice as coarse as the solver's own, only to find the touching area. That is repeated with smaller elements there until about three fit between its middle and its edge. Then follows the real solve with the solver's own mesh elsewhere. The first solves are not shown, but their time counts. Three cases are tests, all with large deformation on, as in a new study. The first solves took 4 to 22 % of their time. That holds too where a face comes without its shape, as from a mesh file:

| Case, no element size given | Quantity | Error | Limit |
|---|---|---:|---:|
| Cylinder on a block, 1.5 times the load above | largest pressure; largest stress beneath | +0.2 %; +6.8 % | 5 %; 10 % |
| Pin in a bore, 60 mm plate | RMS pressure over 0–60° | 1.15 % of p₀ | 3 % of p₀ |
| Steel shaft in a bore of the same radius, 10 mm, under 10 MPa | largest pressure | +1.4 % | 5 % |

None of them gives a warning. The ball on the block was run once by hand, because it takes 16 minutes: −3.2 % in the pressure and −1.8 % in the stress beneath, with 29 000 nodes. Under 1 MPa the shaft still reads 13 % too high on the finest mesh the solver allows itself (15 000 nodes more than its own); the warning says 17 %.

**Flat faces at the settings of a new study.** Two blocks that lie on each other are the plainest contact there is, and until this version they did not finish: 30 × 20 × 10 mm blocks under 5 MPa stood at a thousandth of the load after 280 s, and a 20 mm pad on a plate took 14 minutes. Three things are different. The solver knows which nodes the contact joins, so one iteration takes a third of the time. Elastic parts that touch from the start are solved from the answer at a small part of the load, which is in proportion as long as little deforms, and the large deformation equations are then solved once, at the full load. Whether friction can hold a side load is worked out from the forces before the load is raised.

These are tests, all with no element size, large deformation on and three threads:

| Case | Quantity | Reference | Error | Limit |
|---|---|---|---:|---:|
| Two steel blocks 30 × 20 × 10 mm, 5 MPa, friction 0.2; 21 s | contact force | 3000 N, statics | −0.01 % | 1 % |
| | largest and least pressure on the whole face | 5 MPa, exact | +1.3 %, −2.9 % | 5 % |
| | movement of the top | pH/E, exact | +0.2 % | 2 % |
| Steel pad 20 × 20 × 10 mm on a plate 60 × 60 × 10 mm, 10 MPa, no friction; 24 s | contact force | 4000 N, statics | −0.01 % | 1 % |
| | pressure in the middle; over the inner three fifths | this solver, 1 mm mesh | −0.5 %; −0.7 % | 10 % |
| | movement of the top | this solver, 1 mm mesh | −0.6 % | 5 % |
| Plate 40 × 40 × 5 mm on a larger one, 8000 N, friction 0.3, pushed with 1200 N, half of what it holds; 47 s | contact force; force held by friction | statics | 0.0 %; 0.0 % | 1 % |
| | movement along the contact (guards the value; no accuracy check) | this solver, 3 mm mesh, about its own size on this plate | −0.9 % | 10 % |
| The same, pushed with 2880 N, a fifth more than it holds; 1 s | refused, with all three forces | 2400 N, Coulomb | | |
| The plate drawn 0.02 mm above the other one, pushed with 1200 N; elements of 12 mm, 80 s | contact force; force held by friction | statics | 0.0 %; 0.0 % | 1 % |
| Block 20 × 20 × 40 mm under 2000 N, 600 N at its top, friction 0.5; 1 s | refused: tips over, by how much | 2 mm outside its face, statics | 2 mm | |
| Plate 80 × 20 × 6 mm on two blocks 40 mm apart, 5 MPa, no friction; 30 s on five threads | contact force; force on one block | 8000 N; 4000 N, statics | 0.0 %; 0.0 % | 1 % |
| | sag of the middle | this solver, 2.5 mm mesh | −6.7 % | 10 % |
| The same, friction 0.3, pushed with 1200 N, half of what it holds; 136 s on three threads | contact force; force held by friction | statics | 0.0 %; 0.0 % | 1 % |
| Polymer strip 60 × 10 × 2 mm on steel, 5 MPa, friction 0.3, pulled with half of what it holds; 13 s | contact force; force held by friction | statics | +0.3 %; −0.1 % | 1 % |
| | movement of the pulled end | T²/(2EAτb) + τh/(6G) | −2.2 % | 10 % |
| | movement of the other end | 0 | 0.02 % of the pulled one's | 2 % |
| Bracket 40 × 40 × 6 mm, 12 mm wide, foot under 10 MPa, 120 N at its top, friction 0.2, two fifths of the points on its foot lift off; 36 s | contact force; force held by friction | statics | 0.0 %; −0.5 % | 1 % |
| | centre of the pressure | statics | −0.07 mm; +0.01 mm | 0.5 mm; 0.3 mm |
| | movement of the top | this solver, 2.4 mm mesh | −0.7 % | 10 % |

The plate on two blocks was the last of these to finish: it had no result after 15 minutes. The edges of the blocks bear nearly all of it, where every finer mesh finds a higher pressure, so the solver went on asking for finer elements. It no longer does where the largest pressure is at an edge like that. Beside them a wide band of the faces bears next to nothing, and with friction the solver did not find which parts of it stick. The centre of the pressure was to be checked too. It cannot be read from the plot: the plate's elements reach over the edges of the blocks, and the plotted pressure over all of them adds up to four times the force. It is now solved again and again at a small part of the load, on a contact that is soft at first and then as stiff as the study's, until its forces hardly change. At the automatic mesh all of eight studies solve that way, from no push at all to 90 % of what friction holds, with friction of 0.1, 0.3 and 0.6, in 2 to 5 minutes each. With elements of 4 to 6 mm 89 of 90 do, up to 95 % and a friction of 1. All contact forces are within 0.1 % of statics. How far the plate slides along has no formula, but must grow with the load: from a hundredth to ten times the load it does within 3 % on elements of 5 mm (test, limit 5 %), 2 % on 4 mm, 5 % on the automatic mesh and 7 % on 3 mm. The automatic mesh gives 6 % less than elements of 3 mm. The same plate in a plastic of 2 GPa must move as steel does times the ratio of load to stiffness. Its sag does within 1.3 % on elements of 5, 6 and 8 mm at a 25th and a tenth of the steel's load (one mesh is a test, limit 2 %). How far it slides does within 7 % on 5 and 6 mm, and within 17 % on 8 mm. With large deformation on, a part slides mostly as far as small deformation says. A plastic strip that stretches by 1 % as it is pulled along a face slides 1.6 % too far for that, and less in proportion where the strain is smaller ([details](fx-fea-limits/contact.md)).

"This solver" on a finer mesh is not an independent reference. It shows that the mesh is fine enough, and nothing about the method. No formula exists for two elastic parts of the same size. At the very edge of a pad the exact pressure has no bound, so the value there depends on the mesh and is not compared.

The pushed plate missed the first reference written down for it. That was the same plate bonded on, and it moves 21 % less, against a limit of 10 %: at half the limit the edges of the plate already slip. With a friction of 2, which stops that, 3 % are left. The test now compares with the solver's own finer mesh, and the strip, where the slip has a formula, checks the slip itself.

Five cases were run blind, with limits written before. A post on an aluminium plate (forces, centre of the pressure 0.04 mm off, 74 s) and a block pushed with 98 % of what friction holds (forces, 131 s) met them. A block pressed down at one end met those on forces, centre of the pressure (0.1 mm off) and time (105 s); how much of it lifts off and how far it moves were not compared with a finer mesh, as planned, because the finer solves took too long. A bracket 30 mm wide had the right forces but took 750 s against a limit of 180 s; that is mended (90 s), and a narrower one is in the table. Three plates on each other with friction had the right forces and took 182 s against 180 s, a miss.

**Earlier tests and remaining limitations.** A stiff pad on a softer plate can still take a long time and give uneven pressure. The following times precede the [balanced flat-pad checks](#a-flat-pad-on-two-materials) and cover a different pad size and both orientations of the contact pair. The steel pad above on a plate of a 3 GPa plastic took 5 minutes on three threads. With the plate given as the second face of the contact it took 22 minutes on two threads of a busy computer, and with a friction of 0.2 it had not finished after 25. Its contact force was right within 0.01 %. Up to 4 mm from the middle the pressure at single points was 6.2 to 7.9 MPa, 7.0 MPa on average (no independent reference). Farther out single points lay between 3 and 15 MPa, a third of the points read as open although the pad presses all over, and the largest pressure, 68 MPa, is that at the edge of a stiff part, which has no bound. Read the pressure there as an average over an area. A plate with friction that is drawn 0.02 mm above the face it rests on had the right forces on the automatic mesh too, but took 27 minutes on two threads; draw such parts touching. A part held by friction close to its limit takes longer: 123 s at 90 % and 131 s at 98 % of it, against 86 s at half.

**An overlap is not a press fit.** A 10.02 mm shaft in a 10 mm bore, both steel, hub radius 20 mm, plane strain, needs 164.8 MPa by Lamé's theory. The solver takes the overlap out and shows none of it. The result now says so and gives the largest pressure that may be missing, 200 MPa. Parts drawn just touching get no such warning. Under a light load, however, their pressure reads too high on a 1.5 mm mesh, because the two meshes follow the common circle slightly differently: up to 1.9 times at 1 MPa and 19 % at 10 MPa. That has its own warning. It says more than twice and 35 %, so the size is on the high side. At 100 MPa the pressure is right within 5 %, without a warning.

**Not verified:**

- Belt friction has no automatic test. One manual run (1 × 2 mm band, 90° around a drum of R = 20 mm, μ = 0.3, 1 mm mesh) gave T₂/T₁ = 1.5934. Theory for the friction acting at the drum surface, exp(μθR/(R + t/2)), gives 1.5837 (+0.6 %); the thin-belt formula exp(μθ) gives 1.6020 (−0.5 %). The run took 6 minutes and warns that the contact slid about 9 µm while it was closed without friction. The contact pressure along the belt is not verified: the slope of its logarithm was 0.37 instead of 0.29. A band half as wide did not finish in 15 minutes, so there is no second mesh.
- Pushes close to the friction limit with parts that yield, a preload, a moving support or faces that do not touch from the start. There the solver may stop short of the limit without a word that equilibrium exists. A block and a plate that rest on one flat face solve up to 98 % of the limit (one run by hand); a plate on two blocks up to 95 %, see above.
- Two soft blocks with exactly the same outline, pressed together with large deformation until their edges bulge: may not converge.
- Friction on finer meshes. The block has one mesh size. A pushed plate on a 2 mm mesh did not finish in 15 minutes; its own mesh and a 3 mm one agree within 1 %.
- Partial slip under a curved contact, unloading or reversed sliding, different static and kinetic coefficients, and friction with large sliding.
- The approach of the bodies in the two Hertz cases.

## Cantilever bending in two directions

Model Princeton beam 2 as a rigidly clamped 20 × 0.5 × 0.125 in bar of 7075-T651 aluminium. Use the nominal E = 10.4 million psi from [NASA-CR-137968, p. 3](https://ntrs.nasa.gov/citations/19770003066) and assume ν = 0.33. [NASA-CR-137969, Table I, pp. 61 and 72–73](https://ntrs.nasa.gov/citations/19770003067) gives vertical motion Z of the elastic axis from paired reference rod readings. Compare the lowest nonzero loads in the principal directions to limit large-deflection effects. The comparisons are unblinded. Keep stiffness and support conditions fixed across orientations.

| Pitch | Tip load (lbf) | Z at L/4 (in) | L/2 | 3L/4 | L |
|---|---:|---:|---:|---:|---:|
| 0° edgewise | 1 | 0.023 | 0.069 | 0.131 | 0.211 |
| +90° flatwise | 0.5 | 0.136 | 0.497 | 0.984 | 1.560 |
| −90° flatwise | 0.5 | 0.137 | 0.494 | 0.996 | 1.569 |

Use 5 and 3.5 mm Tet10 targets and require more elements on refinement. Apply only the incremental tip force, distributed over the end face along −y edgewise and −z flatwise. Both flatwise orientations use the same prediction by reflection. Read each longitudinal edge within 10⁻⁷ m of its nominal y and z. Interpolate signed displacement linearly at each interior station using adjacent nodes at most 5 mm apart, including midside nodes. Use the end node at the tip. Average over the four edges and report u₁ through u₄ in station order, positive downward.

**Regression checks.** With t = x/L, use Euler–Bernoulli travel u(t) = FL³t²(3 − t)/(6EI), where F is the load magnitude and I = bh³/12 with h along the load. Require each station within 2%, 1%, 2% and 1% of theory respectively, and mesh changes below 0.5% of theory. Require applied and reaction forces within 10⁻⁶ of load magnitude per component. Both meshes must reproduce both flatwise tip readings within 3%.

**Experimental limits.** Report prediction minus measurement at every station. Score all three traces on each mesh. Any `MISS` leaves the overall comparison `UNQUALIFIED` even if the regression passes. Use a 3% tip limit. Midspan bow B = u₄/2 − u₂ removes a small root rotation. D = u₁ − u₂ − u₃ + u₄ removes both translation and linear rotation. Applying the reported vertical accuracy of ±0.001 in (p. 4) to each station gives worst-case contributions of 0.0015 in for B and 0.004 in for D. Use 3% of measured B plus 0.0015 in for B and 0.004 in for D. These checks omit other sources of experimental uncertainty.

**The experiment remains unresolved.** At the finer target the edgewise tip was 6.74% low. Both flatwise tip errors were below 0.71%. At +90° the calculated B of 0.29541 in exceeded the measured 0.283 in by 0.01241 in, above the 0.00999 in limit. The absolute errors in D ranged from 0.0055 to 0.0066 in, all above 0.004 in. A rigid shift and rotation alone cannot account for the residuals under the assumed reading errors. A passing regression does not qualify the fixture model or clamp stresses.

**The edgewise offset is systematic.** Table I (p. 61) gives edgewise tip readings of 0.211, 0.418, 0.631 and 0.841 in at 1, 2, 3 and 4 lbf. They exceed FL³/(3EI) by 7.1%, 6.1%, 6.8% and 6.8%, so the offset is proportional to load and one bad reading does not explain it. [Bauchau et al. (2016)](https://doi.org/10.1007/s11044-016-9514-y) report the same gap for this beam: hand calculation gives 5.004 mm against 5.359 mm measured, −6.6%. They then adjusted the section dimensions to fit. This comparison keeps the nominal section. The solver agrees with beam theory here, and the cause of the gap is unknown.

### Unloaded bending modes of Princeton beam 2

Use the same nominal section, span, E, ν, fixed root and two mesh targets as in the static test. Remove the tip load and use ρ = 2800 kg/m³, the nominal density at 20 °C from [Kaiser Aluminum, 7075 data sheet, p. 2](https://online.kaiseraluminum.com/depot/PublicProductInformation/Document/1017/Kaiser_Aluminum_7075_Sheet_Coil_and_Plate.pdf#page=2). The specimen density is unknown. Keep all properties fixed for this unblinded comparison.

At 0° pitch, [NASA-CR-137968, Table I, p. 45](https://ntrs.nasa.gov/api/citations/19770003066/downloads/19770003066.pdf#page=54) reports flatwise (flapwise, z) frequencies of 10.154, 10.152 and 10.143 Hz in runs 105–107. Only run 105 also gives the edgewise (chordwise, y) frequency of 41.143 Hz. Compare the ratio using that pair alone.

For the first clamped-free bending mode let β = 1.8751040687, k = β/L and C = (cosh β + cos β)/(sinh β + sin β). Use the Euler–Bernoulli shape w(x) = cosh(kx) − cos(kx) − C[sinh(kx) − sin(kx)] with axial displacement −s dw/dx at signed distance s from the centroid along the bending direction. For section depth d in that direction, f = k²√(Ed²/(12ρ))/(2π). The edgewise to flatwise ratio is 4 in this model. The common factor √(E/ρ) cancels.

Require four elastic modes with four matching surface frames, no rigid modes, mass within 0.1% of ρAL for section area A, and more elements on refinement. Identify the two directions by full surface vectors before comparing frequencies. Require exactly one match per shape at MAC ≥ 0.98 and distinct modes. On both meshes require both frequencies and their ratio within 1% of theory and shifts between meshes below 0.5% of theory. Check each of the four readings and the paired ratio within 3%. Frequency agreement cannot establish fixture stiffness or resolve the static discrepancies.

## Airflow

Air is at 20 °C (ρ = 1.204 kg/m³, μ = 1.825 × 10⁻⁵ Pa·s). "Default" means the automatic cell size and the 10,000-step limit. The tests are `analytical_round_bore_airflow_pressure_drop`, `turbulent_bore_is_refused_with_the_handbook_value` and `experimental_sphere_drag_curve_default_wind_tunnel`. The worker's own tests hold the duct cases marked "tested". The other rows were run once with the same worker.

### Pressure drop in ducts and bores

Everything here is at the study's defaults: automatic cells, 10,000 steps. The pressure drop includes the entrance, where air drawn from still surroundings through a rounded mouth settles into its flow. It is given in dynamic pressures of the inlet speed, ½ρU². The limit is 10%, written down before the first run of this solver. "Blind" cases had never been run before; they were run once, on the finished flow solver. "Tested" cases are held to their limit by the worker's tests.

| Passage | Re | Length / diameter | Reference | This study | Difference | |
|---|---:|---:|---:|---:|---:|---|
| Round bore 10 mm, 1 m/s | 660 | 10 | 1.967 | 2.042 | +3.8% | tested |
| Round bore 10 mm | 1000 | 10 | 1.542 | 1.609 | +4.4% | tested |
| Round bore 10 mm | 2000 | 10 | 1.037 | 1.089 | +5.0% | tested |
| Square duct 20 mm, 1 m/s | 1319 | 5 | 0.885 | 0.893 | +0.9% | tested |
| Duct 10 × 20 mm, 1 m/s | 880 | 7.5 | 1.408 | 1.430 | +1.6% | tested, blind |
| Flat slot 10 × 50 mm | 300 | 10 | 3.464 | 3.550 | +2.5% | tested |
| Gap between a 10 mm rod and a 20 mm bore | 100 | 10 | 10.21 | 10.39 | +1.8% | tested, blind |
| The same gap, 1 m/s | 660 | 10 | 2.121 | 2.185 | +3.0% | tested, blind |
| Bore that opens from 10 to 20 mm | 200 | 5, then 5 | 2.34 | 2.224 | −5.0% | tested, blind |
| Round bore 6 mm through a 60 mm block, 1 m/s | 396 | 10 | 2.698 | 2.844 | +5.4% | tested |
| The same bore through a 100 mm block | 396 | 10 | 2.698 | 2.857 | +5.9% | tested |
| Square bore 5 mm, off the middle of an 80 mm block, 1 m/s | 330 | 12 | 3.342 | 3.416 | +2.2% | tested, blind |
| Round bore 10 mm | 2000 | 30 | 1.956 | 2.078 | +6.2% | |
| Round bore 10 mm | 2000 | 60 | 3.021 | 3.221 | +6.6% | |
| Round bore 10 mm | 1500 | 100 | 5.428 | 5.740 | +5.8% | |
| Round bore 10 mm | 50 | 10 | 14.009 | 14.165 | +1.1% | |
| Round bore 10 mm | 100 | 3 | 3.021 | 3.119 | +3.2% | |
| Round bore 10 mm | 200 | 10 | 4.344 | 4.489 | +3.3% | |
| Round bore 10 mm | 400 | 10 | 2.680 | 2.785 | +3.9% | |
| Round bore 10 mm | 1000 | 40 | 3.687 | 3.883 | +5.3% | |
| Round bore 10 mm | 2250 | 5 | 0.666 | 0.672 | +1.0% | |
| Square bore 10 mm in a part | 100 | 5 | 4.150 | 4.238 | +2.1% | |
| Square bore 10 mm in a part | 100 | 10 | 7.043 | 7.154 | +1.6% | |
| Square duct 10 mm | 50 | 10 | 12.764 | 12.842 | +0.6% | |
| Square duct 10 mm | 2250 | 5 | 0.664 | 0.675 | +1.6% | |
| Flat slot 10 × 50 mm | 1500 | 10 | 1.254 | 1.269 | +1.2% | |

Every one of these runs settled, after 300 to 9987 steps, and none carried a warning about its cells. The rows without "tested" were run by hand. Most of them were run before the cells followed the passage (see below). The tested rows are from this version. Of those, the blind ones were blind on their first run, which gave +1.6, +1.9, +3.8 and −3.9% for the four older cases.

**A bore in a bulky part.** The cells used to be sized and limited by the whole part, so the bulkier the part, the fewer cells its bore got. A 6 mm bore 60 mm deep at 1 m/s read 6% high in a 40 mm block, 13% in a 60 mm block and 41% in a 100 mm block. The grid now covers only the passage and the walls right beside it. The three blocks read +3.5, +5.4 and +5.9%. The run needs 0.1 GB, or 0.3 GB with heat, instead of 1 to 2 GB. Heat still spreads through the whole part: away from the passage it is solved on cells that grow wider and wider.

**References.**

- *Round, square, 10 × 20 mm and flat passages:* the developing laminar flow of R. K. Shah, "A correlation for laminar hydrodynamic entry length solutions for circular and noncircular ducts", *J. Fluids Eng.* 100:177, 1978, with the constants for each shape from Shah and London, *Laminar Flow Forced Convection in Ducts*, 1978. Those of the 10 × 20 mm shape were taken from memory of that book and could not be looked up again; its friction far down the duct (f Re = 62.2) is an exact solution. For the round bore, marching the boundary-layer equations gives values 0.5 to 2% higher, so the study is closer to those.
- *Gap round a rod:* Poiseuille's exact flow between two tubes, with an entrance loss from the same marching. That gives 1.249 for a round tube (published 1.2 to 1.3) and 0.671 between plates (published 0.674).
- *Bore that opens:* the balance of momentum of Borda and Carnot, with the marched velocity profile of the narrow part and the friction of the wide one, known to about ±0.1.

**Earlier worker.** Its default run blew up at 1 m/s in both a 10 mm bore and a 20 mm duct, with advice meant for static studies. At Re 1000 it read 31% high, and turbulent ducts 3.5 to 4.7 times too high. The ducts now have their own solver. It puts the walls where the CAD surface is, between cells, has no turbulence model, and draws the air in at an even total pressure. The number of cells across grows with the speed, from 20 to 56. A passage longer than about 40 diameters gets fewer, down to 15 at 100 diameters, so that it still fits.

**Finer cells.** These runs were made before the grid followed the passage. At Re 100 the bore reads +2.5, +1.7 and +1.8% on 18, 20 and 26 cells across, and at Re 2000 +9.9, +6.3 and +1.2% on 16, 22 and 29. A 10 mm square duct with a sharp 90° bend loses 1.923 Pa at 1 m/s on the default 20 cells and 1.903 Pa on 30.

**Coarser cells than the automatic ones read high.** How much too high changes in jumps from one number of cells to the next, because the wall falls differently between them. At Re 1000 and 10 diameters, the round bore read +5% on 20 cells across, +13% on 16, +10% on 14, +34% on 10 and +155% on 6. On 14 and 10 cells placed differently it read +17% and +51%. From about 8% on, a warning says how far off the result can be, "up to about 54%" on these 10 cells, and which cell size to use. If the study can't take cells that small, the warning says that instead of advising them. The estimate comes from about 250 runs with round and square ducts. One run in eleven was worse than its estimate, by up to a fifth of it where the estimate was below 100%. Heated walls also read too warm, by about a third of the drop's error.

**Bends.** Three were compared, all square with 10 mm sides and all blind.

| Bend | Re | Compared with | Reference | This study | Difference | Limit | |
|---|---:|---|---:|---:|---:|---:|---|
| Long bend, radius 150 mm: drop per 10 mm, between 45 and 80° | 300 | exact equations | 0.2483 | 0.2572 | +3.6% | 10% | tested |
| 90°, radius 68.6 mm, straight for 100 mm on both sides: whole drop | 500 | measurements | 5.583 | 5.979 | +7.1% | 10% | met |
| The same: what the bend itself loses | 500 | measurements | 1.983 | 2.379 | +20% | 15% | **missed** |
| 90°, radius 17.1 mm, straight for 100 mm on both sides: whole drop | 500 | measurements | 4.204 | 4.999 | +19% | 10% | **missed** |

The exact equations are those of a flow that no longer changes round the bend. They were solved for this test on a flat section and give 1.309 times the drop of a straight duct. The measurements are the friction law that Shiragami and Inoue fitted to their bends ([*J. Chem. Eng. Japan* 14:173, 1981](https://www.jstage.jst.go.jp/article/jcej1968/14/3/14_3_173/_article)), added to Shah's drop for the straight length. Afterwards we looked for the cause of the misses. Finer cells take 3% off the 68.6 mm bend, no more. In the 17.1 mm bend, the energy the air loses is the same within 0.1% on 20 and 25 cells across, and the friction inside the air accounts for it more and more closely as the cells shrink. The exact equations themselves give 10 to 12% more friction than the measured law at the curvature and speed of both bends. So the law is probably low, but no second measurement was found that would settle it. A note with every bent passage calls its loss an estimate, more likely too high than too low.

**Not settled.** The same bend at 2 m/s (Re 1319) sheds eddies and had not settled after 10,000 steps. The study says "Not converged".

**Unequal openings.** Where the inlet and the outlet differ in area, the static pressure drop holds the change of speed too. A note then gives the loss itself.

**Turbulent flow is refused.** Above Re 2300 anywhere in the passage, the study stops before it solves and says so. For a straight, even passage it gives the handbook's drop: Petukhov's friction factor, and up to Re 4000 the laminar 64/Re beside it, since the flow can be either. If the part is heated it adds Gnielinski's film coefficient, raised for the entrance of a short duct. The worker's tests hold that friction within 10% of Nikuradse's and Blasius's laws, and the heat, without the raise, within 15% of Dittus and Boelter's. All of these are for long ducts. In a duct shorter than 40 diameters the entrance adds to the drop, and the message says so but not how much. The message ends with the fastest inlet the study can compute.

### Cooling of duct walls

The part is aluminium, so its walls are nearly at one temperature. Nu is taken from the power, the wall's rise and the mean logarithmic difference to the air. The limit is 15% against the published correlation of Baehr and Stephan (*Heat and Mass Transfer*) for flow and heat that develop together. The second reference is the boundary-layer equations marched for this work, which are stricter.

| Round bore | Re | Published Nu | Marched | This study | Against published | Against marched | |
|---|---:|---:|---:|---:|---:|---:|---|
| L/D 3 | 50 | 4.70 | 4.47 | 4.43 | −5.7% | −0.9% | |
| L/D 3 | 100 | 5.57 | 5.26 | 5.22 | −6.2% | −0.7% | |
| L/D 5 | 200 | 5.87 | 5.55 | 5.49 | −6.5% | −1.0% | |
| L/D 10 | 200 | 4.89 | 4.64 | 4.62 | −5.5% | −0.3% | |
| L/D 8 | 300 | 5.76 | 5.44 | 5.39 | −6.5% | −1.0% | blind |
| L/D 10, 1 m/s | 660 | 6.90 | 6.54 | 6.42 | −6.9% | −1.9% | |
| L/D 10 | 1000 | 8.01 | 7.63 | 7.41 | −7.4% | −2.8% | tested |
| L/D 6 | 1500 | 11.53 | 11.07 | 10.87 | −5.7% | −1.8% | blind |
| L/D 10 | 2000 | 10.51 | 10.08 | 9.88 | −6.0% | −1.9% | |

A lower Nu means that the walls read a little too warm. The table was run by hand, before the cells followed the passage, and uses the walls' mean temperature. The test uses the hottest point, which gives 7.33 at Re 1000 (−8.5%).

Two rectangular bores at Re 100 are tested against Nu far down the duct (Shah and London), with a limit of 10%:

| Bore | Between | Published Nu | This study | Difference |
|---|---|---:|---:|---:|
| 10 mm square | 50 and 100 mm | 2.976 | 2.854 | −4.1% |
| 10 × 20 mm, blind | 70 and 140 mm | 3.391 | 3.413 | +0.7% |

**A miss, and what it showed.** On its first run the square bore read 3.33, 11.8% too high. Finer cells made it worse. The cause was a real error, also in the earlier worker: the inlet face was held at the inlet temperature, so heat leaked out through it against the stream. It now leaves only with the air. That moved the slow, short passages (the bore at Re 100 went from 5.65 to 5.22) and hardly the others. The 10 × 20 mm bore had never been run before that correction. The bores at Re 300 and 1500 were blind for the version before it, where they read 5.42 and 10.87.

**A bulky part.** A 6 mm bore 60 mm deep in a 100 mm aluminium block, heated with 1 W, gives Nu 5.41 at 1 m/s (Re 396), against a published 5.85 (−7.5%, tested; the limit is 15%).

**A wall that conducts poorly.** A plastic pipe (0.2 W/(m·K), 30 mm outside, 10 mm inside, 200 mm long) with 1 W spread evenly through it, at Re 500: its hottest place is 29.5 K above the inlet. Theory gives 29.3 K, from the warming of the air, Shah and London's local Nu for an even heat flux, and exact conduction through the wall (+0.5%, tested, blind; the limit is 15%).

**Not checked:** the cooling of passages with bends, and parts whose walls are hot in places for another reason, such as a heater on one side.

**Not modelled:** radiation and the heat the outside of the part loses, so a real part stands cooler. Neither are warm air rising by itself and air whose properties change as it warms. A note says so when the rising air would matter, and gives how much more pressure the warmed air loses when that is over 10%.

### External flow in water

`submerged_sphere_drag_uses_water_properties_and_keeps_the_direction` creates a 20 mm sphere, uses 998.2 kg/m³ and 0.001002 Pa·s, and directs water along −X at 0.005019 m/s. At Re 100 it requires a settled run and a drag coefficient within 5% of 1.087 on the same standard curve as the air case below. The result was 1.10017 with −4.34548 µN along X. The test checks positive scalar drag, the sign of X and the magnitude of the transverse force. This is a single-fluid, fully submerged check. It provides no validation of waterline effects, full-size hull resistance or water cooling.

### Axial flow past a submerged cylinder

The optional `submerged-cylinder-100` and `submerged-cylinder-200` replays
use a 20 mm diameter, 60 mm long cylinder with flat ends. Both operate on
the automatic grid in water at 20 °C. Use the circular end area, the
diameter for Re and the [D6 limit](fx-fea-limits/drag.md) of 8%. The
reference comes from [Kharrouba, Pierson and Magnaudet, equations 6–9](https://arxiv.org/pdf/2103.07385#page=8),
a fit to independent simulations of aligned cylinders.

| Re | Flow | Force along Z (µN) | Drag coefficient | Reference | Difference |
|---:|---|---:|---:|---:|---:|
| 100 | +Z | +7.111 | 1.80038 | 1.76769 | +1.85% |
| 200 | −Z | −19.573 | 1.23888 | 1.21437 | +2.02% |

Both cases compared force over 681 steps per interval and velocity
over 227. The cached report must show both. These cases check an axial
load on a body immersed in one fluid. They do not test a ship's wake
at a free surface or control forces on a moving vehicle.

### Submerged capsule on two grids

The [external-flow replay](../scripts/fx-fea-replay/README.md) runs a 70 mm long, 20 mm diameter capsule in water along +X. The slow run at Re 100 checks symmetry. The additional runs at 1 m/s (Re 19,924 on diameter) test sensitivity to the grid. Both enable the Smagorinsky model and meet the averaging criterion.

| Reporting grid | Steps | Drag (mN) | Y (mN) | Z (mN) | Transverse magnitude / drag |
|---|---:|---:|---:|---:|---:|
| Auto, 1.883 mm | 6223 | 54.269 | +4.565 | −0.451 | 8.45% |
| Manual, 1.500 mm | 5247 | 53.154 | +6.631 | +3.394 | 14.01% |

Drag moved by −2.05%. The Z component reversed sign. The time-averaging check on each grid cannot establish lateral loads on this symmetric body. The tests do not establish the physical accuracy of either drag value. In particular they provide no check of surface waves or a floating ship.

### Thin plates on the flow grid

Air flows in +X at 0.01 m/s along a 20 × 0.35 × 10 mm plate. The reporting grid sees the plate at 1 mm spacing. The flow cells are 0.375 mm wide. When their two nearest rows lie on opposite sides of the solid, no momentum reaches the plate. An earlier solve reported exactly zero drag and convergence after 1,012 steps. The solver now refuses the study. At 0.4 mm reporting spacing the flow grid reaches the plate. This checks for a missing wall, without establishing the accuracy of drag on a thin sheet.

The [CAD replay](../scripts/fx-fea-replay/README.md#air-and-water-examples) adds a 3 mm thick root over the first 1 mm of span, then a second over the last 1 mm. Both models retain wall links at the supports. Even when these reach both ends of the span, the solver must detect the missing middle. At 0.4 mm reporting spacing both reach time stepping and produce nonzero drag. Those 50-step runs check contact with the flow only.

| Support | Reporting spacing | Samples with no matching wall link | Outcome |
|---|---:|---:|---|
| One root | 1.0 mm | 2,872 of 4,096 | Refused |
| Both roots | 1.0 mm | 2,070 of 4,096 | Refused |
| Both roots | 4.5 mm | 2,051 of 4,096 | Refused |
| Both roots | 5.0 mm | 2,054 of 4,096 | Refused |

The solver reuses the samples taken to measure each connected solid's thickness. It excludes contact points inside the assembly. A fluid cell near a support can extend well past the end of the solid. Both ends of a wall link must fall in the sample cell or its 26 neighbors. The solver compares the bodies that share the wall at the sample and at the link crossing. When the set changes, the two sets must have a body in common. The solver checks the crossed triangle against the sampled plane and its outward normal. This keeps a perpendicular face at an inside corner from taking the place of a missing step. For a section thinner than one cell, the solid center must also fit within the measured depth along the inward normal.

The solver warns above 1% missed samples and refuses the solve at 10%. The solver checks each connected skin. Where several bodies share a surface it checks each set of owners separately. For example, a fin shared by two bodies is checked separately from its base shared by three. These thresholds catch gross omissions. They do not bound the error in force. The total budget of 262,144 samples allows up to 1,024 connected regions at the minimum of 256 samples each. The solver refuses larger counts before building the sampling tree.

### Shared exterior walls

Two 8 mm cubes offset by 2 mm present the same exterior as a 10 × 8 × 8 mm block. Adding a third cube midway between them leaves the exterior unchanged. The worker test `overlapping_bodies_put_the_wall_on_the_outer_surface` checks the wall crossings in both orders of two cubes and all six orders of three. A separate test offsets parallel walls by 10 nm or leaves a 10 nm gap. Neither qualifies as a shared face.

The same eight arrangements in CAD, in air at 0.05 m/s with 1 mm reporting cells, all reproduced the single block's total force to roundoff. The largest absolute difference in any component was 3.31 × 10⁻²⁴ N after 50 steps. These short runs check that the solver counts each shared wall once. They do not establish the steady drag. Both the result and the HTML report warn that individual body forces can change with body order.

The worker also tests two coincident 8 mm cubes. One carries a 4 mm pin with an 8/11 mm square cross-section. On a 1 mm grid the entire pin can fall between rows of cell centers. In one order the solver previously warned about just 126 of 4,096 missing samples and continued. The pin is the only exterior that the two cubes do not share. Checking it separately stops the solve in both orders. Moving the grid by 0.4 mm in both transverse directions brings the pin into the flow in both orders.

A shallow step on a 4 mm cube tests the same rule when the pin is replaced by a 0.01 mm high ridge. With two copies of the stepped cube and one plain cube the step is shared by two bodies and the base by three. The coarse grid misses 66 of 66 samples on the step. Translating the grid by 0.2 mm puts links across it. The worker checks every order of these bodies. Two 8 mm cubes that overlap by 0.8 or 0.1 mm have a continuous flat exterior even when no cell center belongs to both. Both orders keep the wall on 1 mm cells.

### Wing at three angles

Air flowed in +X over a symmetric wing with a 20 mm chord and 40 mm span. A positive angle tips the leading edge up. The signed Y component distinguishes upward and downward force. The reported transverse magnitude has no sign. The solver uses the span for its Reynolds number, twice the value based on the chord.

At chord Re 100 (0.075789 m/s), the automatic grid gave signed Y forces of +0.47162, −0.000012 and −0.47165 µN at +6°, 0° and −6°. For +6°, reducing the reporting spacing from 1.109 to 0.750 mm gave +0.44854 µN along Y, a 4.89% decrease. Drag decreased 0.50%, from 1.27884 to 1.27242 µN. Both time averages settled.

At chord Re 10,000 (7.579 m/s), the automatic grid gave signed Y forces of +2.0524 and −2.0556 mN at +6° and −6°. Their magnitudes differed by 0.16% of their mean. Drag differed by 0.03%. Reducing the reporting spacing to 0.750 mm at +6° changed drag by −17.62% and Y force by +9.90%. The change in drag missed the 10% grid target.

**The level wing missed the symmetry target on Auto.** At 0° this check requires the magnitude of Y force to stay below 1% of drag. The previous automatic grid gave +74.62% of drag. Centering the transverse grid on thin single parts brought the signed ratio to −1.05% on Auto and −0.61% at 0.750 mm. The solver reports the computed force without forcing it to zero. The thin trailing edge remains under-resolved even when the averages settle.

A 70 mm long, 20 mm diameter capsule in water at Re 100 gave 6.61 µN in +X after 3,108 steps, with an explicit warning about shape. Neither the wing nor the capsule establishes quantitative lift, stall or hull resistance.

The [example replay](../scripts/fx-fea-replay/README.md#air-and-water-examples) checks the signs and symmetry above. It compares the model used and the convergence method with a report pinned to each saved result, including the finer wing. It also scales the +6° wing to a one-metre chord at 30 m/s in air and the capsule to seven metres at 2 m/s in water. At these speeds the automatic near-wall spacings of 20.8 and 70.6 mm exceed the stability limits of about 0.606 and 0.602 mm. Both runs must stop without producing forces. Manual grids fine enough for those limits exceed the four-million-cell reporting budget.

### Drag in the wind tunnel

A 20 mm sphere generated by SolidCraft at Re 20,000 had a drag coefficient of 0.41176. The solver enabled Smagorinsky automatically. Its time averages converged after 8437 steps on the automatic grid while its wake still fluctuated. The Clift, Grace and Weber correlation for 12,000 to 44,000 gives 0.44170 (−6.78%). Its [published coefficient table](https://doi.org/10.1061/(ASCE)AS.1943-5525.0001059) uses log₁₀ Cd = −1.9181 + 0.6370 x − 0.0636 x² with x = log₁₀ Re in that interval. Extrapolating the lower range would give a misleading reference. This single check does not establish a bound for fast flows in general.

The sphere's reference is the curve Cd = (24/Re)(1 + 0.1935 Re^0.6305) of Clift, Grace and Weber.

| Body, default grid | Re | Published Cd | Earlier worker | Now | Difference | Limit |
|---|---:|---:|---:|---:|---:|---:|
| Sphere | 20 | 2.735 | 2.907 (+6.3%) | 2.735 | 0.0% | 5% |
| Sphere | 50 | 1.574 | 1.683 (+6.9%) | 1.587 | +0.8% | 5% |
| Sphere | 100 | 1.087 | 1.197 (+10.1%) | 1.098 | +1.0% | 5% |
| Sphere | 150 | 0.889 | 1.015 (+14.1%) | 0.898 | +1.0% | 5% |
| Sphere | 200 | 0.776 | 0.888 (+14.5%) | 0.782 | +0.8% | 5% |
| Cube, face-on | 100 | 1.354 | 1.394 (+3.0%) | 1.325 | −2.1% | 8% |
| Cube, face-on | 200 | 0.983 | 1.125 (+14.4%) | 0.964 | −1.9% | 8% |
| Cube, face-on | 300 | 0.831 (0.804 to 0.855) | 0.992 (+19.3%) | 0.872 | +5.0% | 8% |
| Cube, face-on | 1000 | 0.945 (0.883 to 0.984) | 0.944, unsettled | 0.989 | +4.6% | 8% |
| Cylinder along the flow, length 3 diameters | 100 | 1.768 | 1.925 (+8.9%) | 1.773 | +0.3% | 8% |
| Cylinder along the flow, length 3 diameters | 200 | 1.214 | 1.386 (+14.2%) | 1.197 | −1.4% | 8% |

The limits were written down before these runs. The spheres at Re 50 and 150, the cubes at Re 100 and 200 and both cylinders had not been run with any version of the solver when their limits were set. Neither had a sphere at Re 100 with the air blowing along −Z on cells that do not fit it, which reads +1.0%. Every run settled before the 10,000-step limit. The cube at Re 1000 was run again with the finer cells at the walls (below). Before them it read 0.973, and on more of them 1.006.

The cube values at Re 300 and 1000 are tabulated in [arXiv:2512.17534](https://arxiv.org/abs/2512.17534), Table SI 5; most are simulations, and the figure used is the mean of three. The cube at Re 100 and 200 uses Saha's correlation as printed in [arXiv:2308.05272](https://arxiv.org/abs/2308.05272), Eq. 38. The cylinder uses the fit to resolved simulations in [arXiv:2103.07385](https://arxiv.org/abs/2103.07385), Eqs. 6 to 9.

The earlier worker read high for two reasons:

- **Cells at the body** were the larger part. Twelve cells across are too few for the thin layer of slowed air that carries the drag.
- **The tunnel** was five sizes wide and squeezed the flow. That added about 4 points for the sphere at Re 100.

The wind tunnel now has its own solver on nested grids. On the default grid it puts 32 cells across a compact body and doubles the cell size away from it, in a tunnel 17 sizes wide with the inlet 8 sizes ahead and the outlet 12 behind. No correction factor is applied. What is left:

- **Cells:** in prototype runs, the sphere at Re 200 read 0.797, 0.788 and 0.782 with 16, 24 and 32 cells across. The cube at Re 300 read 0.885 and 0.875 with 24 and 32.
- **Tunnel:** one 1.75 times larger changed the drag by 0.3% or less.
- **Averaging:** when the wake sheds eddies, the forces, the flow and any temperatures are time means, all over the same stretch, and a warning gives the time. Successive blocks must agree within 1% for drag and within 5% of the preceding total force for the change in the transverse vector. With heat, the monitored temperature rise must also settle. This check compares block means of the power-weighted solid temperature rise sampled at window ends. The denominator is the later block's rise. A residual measures change between intervals. It cannot bound the physical error of a lift or drag prediction. The shortest check covers 50 to 75 body lengths of flow. If they do not agree, means over 100 to 125 or 150 to 175 lengths are accepted as well, on grids of up to 3 million cells. For the cube at Re 1000, averaging over 55 lengths instead of 30 moved the drag by 0.7% (before the finer cells at the walls).

A step is one step of the coarsest grid, so 10,000 steps carry the air 100 lengths past a cube instead of 33, and 175 lengths where there are finer cells at the walls (below). Raise the limit if a run reports "Not converged".

**Faster flows: finer cells at the walls.** The faster the air, the thinner the layer in which it slows down at a wall. Above a Reynolds number of about 500 on the default grid, 32 cells across the body no longer resolve it. The wind tunnel then lays a shell of cells half as large on the walls, three of the larger cells deep into the air, if they fit within its limits on cells and time. With the shell it needs fewer cells in all: 24 across a compact body and 48 at its walls up to Re 4000, rising to 32 and 64 at Re 7100. That is as many for the thickness of the slowed layer as the fastest sphere checked has. Finer cells everywhere, 43 instead of 32 across, had moved the results by only 1 to 3%.

The rule for when to lay the shell comes from the thickness of a laminar boundary layer, and nothing in it was set to match a drag or a heat loss. The limits were written down before the runs below, all on the default grid with 10,000 steps. "Blind" cases had never been run with any version of the solver. Rows marked ¹ were run with 32 cells across and 64 at the walls and not repeated on the smaller grid.

| Body, default grid | Re | Published Cd | Now | Difference | Limit |
|---|---:|---:|---:|---:|---:|
| Sphere | 885 | 0.483 | 0.497 | +3.1% | 10% |
| Sphere, as in the automated test | 1200 | 0.456 | 0.460 | +0.9% | 10% |
| Sphere, 20 mm at 1 m/s, blind, not settled ¹ | 1319 | 0.449 | 0.444 | −1.3% | 10% |
| Sphere | 1760 | 0.430 | 0.428 | −0.4% | 10% |
| Sphere | 3540 | 0.394 | 0.395 | +0.3% | 10% |
| Sphere, blind ¹ | 5000 | 0.387 | 0.382 | −1.4% | 10% |
| Sphere | 7050 | 0.390 | 0.400 | +2.6% | 10% |
| Cube, face-on | 1000 | 0.945 (0.883 to 0.984) | 0.989 | +4.6% | 8% |
| Cube, face-on | 5000 | 1.05 | 1.131 | +7.7% | 10% |
| Cube, face-on, blind | 20,000 | 1.05 | 1.109 | +5.6% | 10% |
| Cube, an edge in front, blind | 200 on the equal-volume sphere | 1.175 (1.108 and 1.242) | 1.108 | −5.7% | 10% |
| Cube, an edge in front, blind ¹ | 300 on the equal-volume sphere | 1.062 | 1.002 | −5.6% | 10% |
| Cube, an edge in front, blind ¹ | 1000 on the equal-volume sphere | 0.956 | 0.904 | −5.5% | 10% |
| Disc 20 × 2 mm across the stream | 2000 | 1.17 | 1.147 | −2.0% | 10% |
| Cylinder, flat end to the stream, length 1 diameter, blind | 7000 | 0.90 | 1.131 | **+26%** | 10% |
| Cylinder, flat end to the stream, length 2 diameters, blind | 7000 | 0.79 | 0.788 | −0.3% | 10% |

Rows not marked, but for the cube with an edge in front at Re 200, were run again after a fault was put right that ended long runs (see "Long runs" below). The runs just before it read the same within 2.7%; the three blind ones read 1.116, 1.124 and 0.774 the first time.

- *Spheres:* the standard drag curve of Clift, Grace and Weber, in the parts it gives for each range of Re.
- *Cube with an edge in front:* the mean of a fit to resolved simulations ([arXiv:2608.18890](https://arxiv.org/abs/2608.18890), Eq. 16) and one to falling cubes (*Applied Sciences* 15, 7025, 2025, Eq. 8), on the area of the sphere of the cube's volume. At Re 1000 only the falling cubes apply.
- *Disc, and cube face-on at Re 5000 and 20,000:* 1.17 and 1.05 (Hoerner, *Fluid-Dynamic Drag*; for the disc also Clift, Grace and Weber). Hoerner gives the cube's for Re above about 10⁴.
- *Cylinders:* 0.90 is Hoerner's value, the one handbooks repeat. 0.79 is a measurement at Re 34,600 on a cylinder held by magnets, with nothing in its wake, quoted by Okuizumi et al., [*Fluids* 10, 42, 2025](https://doi.org/10.3390/fluids10020042).
- *The short cylinder is a miss* of the limit written down for it, which rested on Hoerner. The newer measurements, found after the run, give 1.07 at Re 100,000 and 1.13 at Re 34,600 for that length. The study is 6% above the first and level with the second. So the handbook's value is probably the one that is off. The longer cylinder was then run blind against the same source.
- *Without the shell*, the sphere at Re 7050 read 0.411 (+5.3%). The disc read 1.134 without it, in the last version of the worker.
- *Cubes faster than Re 1000:* published values do not agree. Khan et al. ([2018](https://doi.org/10.1016/j.expthermflusci.2017.12.013)) got 0.63 to 0.89 from surveys of the wake. Hoerner's 1.05 fits the simulations at Re 1000 and the measured disc and cylinders better, so the limit uses it. The study reads 1.11 at Re 2639 and 1.13 at Re 5000, above all of them.
- *Above Re 7100* the drag is unproven. A sphere at Re 20,000 read 0.408, about 8% under the curve (0.442), so rounded parts probably read too low. The cube at that speed did not. At Re 60,000 the study refuses to run on the default grid and says why.

**Long runs.** Until this version, the speeds in the coarse cells between the outlet and the finer ones could begin to go up and down from cell to cell, and the pattern grew until the run failed. A 12.7 mm sphere at Re 885 was lost in this way after 5500 steps, with the advice to use a smaller cell size. The outlet and the coarsest cells now damp such a pattern, and a test holds that.

**One case did not settle.** The 20 mm sphere at the default 1 m/s (Re 1319), on the larger grid, reached 10,000 steps with its mean drag still changing by 1.4%, where 1% counts as settled. Its drag and its heat loss were both within 1.5% of the published values. Since then the rule has been made easier in one way: where the shorter means keep swaying, longer ones are accepted too (see "Averaging" above). The limit of 1% did not change. A run that still hits the step limit is called "Not converged, but close" only if such long means were nearly steady. The warning gives the measured change. Where transverse force controls the stop, the message identifies the total-force scale and warns that the direction can still change. All the other cases settled.

**Two cell sizes.** The study's cell size (`cell_size_m`) sets the uniform grid that slices, streamlines and exports use, and the grid of duct studies, which covers only the passage and the walls beside it. The wind tunnel's own cells at the body are 8/3 times finer: 32 across a compact body where the study's grid has 12. The heat in external flow is solved on those cells. On the automatic size, thin sections can get finer cells still. The "Drag accuracy" warning counts the wind tunnel's cells. If a cell size you ask for needs more than 12 million cells (about 4.5 GB), or 3.5 million with heat (up to about 5 GB), a coarser one is used, and a warning gives both sizes. The automatic size with heat stays under 2 million.

**Several bodies.** Cells are counted across the thinnest section of each body that meets the air, measured on its surface, and bodies that stand apart get their own fine grids. Bodies that touch count as one. A part much smaller than its neighbour no longer takes cells away from it. The larger part keeps its cells, and a warning names the small one and says how many cells it has. A 20 mm sphere at Re 100 with one 30 times smaller beside it reads Cd 1.106, against 1.101 alone and 1.087 published; the small sphere has 12 cells. That run took 940 s on a busy machine, against 120 s for one sphere.

| Case | Before | Now | Limit |
|---|---:|---:|---:|
| Two 20 mm spheres 283 mm apart, Re 50, mean Cd against the curve | +36.6% on 3 cells, reported as 32 | +0.5% | 5% |
| 20 mm and 10 mm spheres 250 mm apart, 20 mm one at Re 100 | not run | +0.8% | 5% |
| The same, 10 mm one at Re 50 | not run | +0.5% | 5% |
| Cube cut into two touching halves, Re 300, against the whole cube | not run | 0.0% | 1% |
| Rod 400 × 5 × 5 mm along the flow, drag at the stop against three times the steps | not run | 0.0% | 2% |

These checks cover bodies far apart, where each has a known drag. No published value was compared for bodies close together, in line with each other, or for the rod.

**When the accuracy is unproven.** The "Drag accuracy" warning quotes the checks above only for one compact body at Re 20 to 7100, on as many cells as they had (28 or more, or 24 with the finer cells at the walls). In every other case (several bodies, a thin, long or open shape, fewer cells, a faster flow, no room for the finer cells at the walls) it says "Unproven", with the direction and size of the error where a check gives one, and the cells the thinnest section really gets. A sink with 1.2 mm fins, for example, gets 1.2 cells across a fin on the automatic size.

**Narrow gaps.** In a flow-only study, a gap between bodies less than 3 cells wide gives a warning with its width and the cell size to ask for. A gap under about one cell can close altogether. If no allowed size resolves it, the warning says that too. Gaps within one body, such as between fins, are measured too: a plate with 1 mm fins 1 mm apart is reported.

**Time.** On two threads the default grid takes 75 to 90 seconds for the spheres at Re 20 to 100, 225 for the cube at Re 300. With the finer cells at the walls, the disc takes 3 minutes, the short cylinder 8 and the cube at Re 20,000 12; with heat a compact body takes 5 to 32 minutes, most under 12 (see "Cooling in the wind tunnel"). Two spheres far apart take 2.3 to 2.5 times as long as one. The rod takes about 390 seconds. A 200 × 20 × 20 mm bar across the stream took 570 seconds on a busy machine: it has 13 cells across its thin side, in a tunnel 796 times its frontal area.

**What is not checked.** Below Re 20 the drag has no limit here; a sphere at Re 1 read 4% high and did not settle in 10,000 steps. Below about Re 0.2 the run can end before the air has reached its speed. A warning then says how far it got and how many steps it needs. Above about Re 7100 the drag is unproven. Above about Re 1300 on the default grid the solver switches on a turbulence model; the checks above include it. For a long bar across the stream (13 cells across its thin side for 200 × 20 mm) there is no published value here either.

The worker's self-test checks the sphere at Re 100 to 5% and the cube at Re 300 to 8%. It also runs a heated cube at Re 2639, which reads 1.11, with a rise of 88 K (its restless wake makes two runs differ by 2 to 3%). The ranges it accepts, 0.780 to 1.230 for the drag and 78 to 96 K for the rise, only guard against regressions. They are not accuracy checks. The app's end-to-end tests check the spheres at Re 20, 100 and 200 to 5%, and the cube with an edge in front at Re 200 and the sphere at Re 1200 to 10%.

Three tests of the worker repeat the faster flows, where the finer cells at the walls and the turbulence model are on. To keep them short they use two thirds of the cells the default grid has, 16 across and 32 at the walls, and stop after the air has passed about 50 body widths:

| Automated test | Re | Published Cd | Reads | Difference | Limit |
|---|---:|---:|---:|---:|---:|
| Sphere | 3000 | 0.400 | 0.411 | +2.8% | 10% |
| Disc 20 × 2 mm across the stream | 3000 | 1.17 | 1.118 | −4.5% | 10% |
| Cube, face-on | 5000 | 1.05 | 1.084 | +3.3% | 10% |

The other faster runs above are not repeated automatically.

### Stopping during an averaging interval

The [flow replay](../scripts/fx-fea-replay/README.md#air-and-water-examples) option `--step-limits` deliberately stops seven CAD solves. Each saved HTML report must mark the averages as unconverged and retain the solver warnings. These are regression checks on sampling and reporting. The physical comparisons use settled runs.

- The submerged sphere uses 250-step intervals. At 250, 251 and 499 steps only one interval is complete. There is no residual. At 500 and 501 steps the same two full intervals determine both residuals. The reported forces include all available steps. A single trailing step previously produced a velocity change of 39.4% at step 251.
- A 50 × 50 × 2 mm plate in 2 m/s air with 6 W of heat uses 117-step intervals. At 468 and 469 steps it gave 66.5227 and 66.5229 °C. Previously step 469 produced 594.85 °C by averaging a period without any solid temperature samples. The solver now uses the mean flow for a steady heat calculation when there is too little time to start thermal sampling. The [longer run](fx-fea-limits/cooling.md) gave about 69.75 °C.

Acoustic oscillations can make the force comparison use three windows per interval while velocity still uses one. The result records the common length in `convergence.window_steps` and a longer interval in `residuals[].window_steps` only for the quantities that need it. The warning uses the actual interval of the largest residual. A regression with six 250-step windows gives a 0.2% change over the two 750-step force intervals, compared with 11.78% over the last two short intervals.

At the 50,000-step ceiling the panel, report and solver direct attention to the setup. A power imbalance is reported relative to the power supplied. That ratio cannot estimate the error in a temperature.

### Cooling in the wind tunnel

The heat is solved on the wind tunnel's own cells, 32 across a compact body in slow air, or 24 to 32 with a shell of cells half as large at the walls in faster air (see the drag section), and thinner cells still where the layer of warmed air needs them. Before, it was solved on the study's grid, 12 across. Where the wake stands still, the settled flow carries the heat. Where it sheds eddies, the heat is stepped along with the flow and the temperatures are time means over the same stretch as the forces. No constant was set to match a result.

Nu = P D/(k A ΔT), with ΔT the hottest solid temperature over the inlet's, k = 0.0257 W/(m·K) and c = 1007 J/(kg·K) (Pr 0.715). The bodies are aluminium, so nearly at one temperature. Every run went through a normal study (`cfd_flow`, `thermal_coupling`) on the automatic cell size with 10,000 steps, unless stated. The limits were written down before the final runs. "Blind" cases had never been run with any version of the solver. Rows marked ¹ were run with 32 cells across and 64 at the walls and not repeated on the smaller grid.

| Body | Re | Reference Nu | Before the finer wall cells | Now | Difference | Limit |
|---|---:|---:|---:|---:|---:|---:|
| 20 mm sphere | 20 | 4.17 | 4.04 | same | −3.1% | 10% |
| 20 mm sphere | 100 | 6.99 | 6.90 | same | −1.2% | 10% |
| 20 mm sphere | 200 | 9.14 | 9.06 | same | −0.9% | 10% |
| 12.7 mm sphere | 300 | 10.85 | 10.58 | same | −2.5% | 10% |
| 12.7 mm sphere | 500 | 13.6 | 13.37 | same | −1.7% | 10% |
| 12.7 mm sphere, measured | 885 | 18.7 | 16.73 (−10.5%) | 17.50 | −6.4% | 15% |
| 12.7 mm sphere | 1200 | 20.3 | 19.01 (−6.4%), app's triangles | 20.28 | −0.1% | 10% |
| 20 mm sphere at 1 m/s, blind, not settled ¹ | 1319 | 21.25 | not run | 20.95 | −1.4% | 15% |
| 12.7 mm sphere, measured | 1760 | 26.6 | 22.53 (−15.3%) | 25.26 | −5.0% | 15% |
| 12.7 mm sphere, measured | 3540 | 33.6 | 30.07 (−10.5%) | 32.46 | −3.4% | 15% |
| 12.7 mm sphere, blind ¹ | 5000 | 41.0 | not run | 39.43 | −3.9% | 15% |
| 12.7 mm sphere, measured | 7050 | 49.2 | 38.43 (−21.9%) | 49.04 | −0.3% | 15% |
| 20 mm cube face-on, simulated | 100 on the equal-volume sphere | 5.98 | 5.99 | same | +0.1% | 10% |
| 20 mm cube face-on, simulated | 200 on the equal-volume sphere | 7.58 | 7.68 | same | +1.3% | 10% |
| 20 mm cube face-on, simulated, blind | 408 | 9.29 | not run | 8.00 | −13.9% | 15% |
| Square bar 17 × 17 × 155 mm across the stream, measured | 2650 on its width | 19.4 | 16.43 on the previous Auto grid (**−15.3%**) | 17.32 | −10.7% | 15% |
| Same bar on Auto | 3869 on its width | 24.2 | 19.72 on a 28-cell trial grid (**−18.5%**) | 21.57 | −10.9% | 15% |
| The same bar on a cell size of 2.2 mm | 2650 | 19.4 | not run | 17.42 | −10.2% | 15% |
| The same bar on a cell size of 2.2 mm, blind | 3869 | 24.2 | not run | 21.30, cut short, not run again | −12.0% | 15% |
| Square ring 68 mm outside, 34 mm inside, 17 mm thick, measured, blind | 23,000 on the root of its area | 165.2 | not run | 114.5 | **−31%** | 15% |
| 50 × 50 × 2 mm plate along the stream, 2 m/s, blind | 6597 on its length | 49.9 | not run | 43.45 | −12.9% | 15% |
| Round bore, L/D 3 | 100 | 5.25 | 5.71 | 5.22 | −0.6% | 10% |
| Round bore, L/D 5 | 200 | 5.54 | 5.88 | 5.49 | −0.9% | 10% |
| Round bore, L/D 10 | 200 | 4.62 | 4.77 | 4.62 | 0.0% | none set |
| Square bore, between L/D 5 and 10 | 100 | 2.976 | 3.20 | 2.92 | −1.7% | 10% |

Cubes in faster air have no measured value to be judged by (see below):

| 20 mm cube face-on | Nu | Rise in the run | A formula for box shapes | Difference |
|---|---:|---:|---:|---:|
| Re 1000 | 11.60 | 28.0 K for 1 W | 14.8 | −22% |
| Re 1319, the default 1 m/s | 13.14 | 24.7 K for 1 W | 17.0 | −23% |
| Re 2639 | 18.50 | 87.6 K for 5 W | 23.7 | −22% |
| Re 5000 | 25.95 | 62.5 K for 5 W | 32.3 | −20% |

"Same" marks slow cases, which get no finer cells at the walls and were not run again. The limit for the faster cases is 15%, set as the standard for heat loss in air before these runs; the spheres also keep to the earlier 10%. Before the finer wall cells came in, a sphere on the app's own triangles at Re 2500 read 9.0% low; it was not run again.

**Heated spheres.** The shell of finer cells at the walls closed the gap to Short's measurements at Re 885 to 7050.

**Cubes: a formula that is no measurement.** Cubes from Re 1000 to 5000 missed a formula by 16 to 24%, and earlier versions of this page called that three misses. Culham et al., who made the formula, assumed that a cube loses the same heat as a sphere of its area, and checked that against simulations of their own. A search found no measurement of a cube standing free in smooth air at these speeds. Two measured sources for bodies with edges were found:

- A square bar and a square ring in a wind tunnel with 1 to 5% turbulence (Refai Ahmed and Yovanovich, below). Auto now puts 40 cells across the bar at the walls, up from about 28. The settled averages at Re 2650 and 3869 came within 10.7% and 10.9% of the measurements. They took about 59 and 81 minutes on two threads. The [cooling log](fx-fea-limits/cooling.md) retains the earlier misses and the grid warnings. The ring previously missed by 31%. The worker now declines to return a temperature on the unresolved grid.
- Cubes in rough air, with 9 to 10% turbulence (Pasternak and Gauvin, in *Perry's Chemical Engineers' Handbook*): Nu about 20, within 15%, at Re 1319. The study blows smooth air and gives 13.1. So in a fan's rough stream, expect a rise about a third lower than shown.

These comparisons suggest temperatures for sharp-edged bodies can be high. The percentages in the tables describe heat transfer coefficients. With fixed power and area, a coefficient 20 to 23% too low implies a temperature rise roughly 25 to 30% too high. The aim for heat loss in air, 15%, is therefore not shown to be met for cubes. A shell twice as thick, runs without the turbulence model, and 48 or 64 cells at the walls all gave the cube's heat loss within 5%, so none of them explains the rest. The bar's tunnel was not free of turbulence, which the study has none of. That may be part of it; it was not tested.

**Square-section ring.** An earlier solve underpredicted heat transfer by 31%. The current replay revolves a square about the flow axis. On Auto only 23.9 cells span the 17 mm wall where the speed calls for 46.4. The worker refuses the estimate. The 2.05 mm manual setting needed even with wall refinement would require 5,898,816 reporting cells, above the four million limit. The [ring replay](fx-fea-limits/cooling.md#rechecking-the-ring-geometry) checks both refusals. Cooling accuracy on this geometry remains unverified.

**Round bar.** Across a 20 × 180 mm cylinder the average heat transfer coefficient came out 12.36% below the uniform-stream fit, within the original 15% tolerance. The separate tunnel fit at 2.2% turbulence is 0.13% above the result. The [calculation](fx-fea-limits/cooling.md#additional-check-on-a-circular-cylinder) records both comparisons and the unresolved thermal layer.

**An earlier version came closer, for a wrong reason.** It read −7.3% at Re 885, −10.3% at 1760 (blind), +2.0% at 3540 and −2.3% at 7050 (blind). Its rule for curved and slanted walls grew noise in thin air, which carries heat off the wall as real turbulence would. The same noise made the sphere at Re 885 blow up on the app's own triangles, as it also did in the worker before this work. The rule now has a cap on the weight that made the noise, set on 21 slanted bars and not on any heat loss. The spheres at Re 1760 and 7050 and the cubes were blind for that earlier version, the one at Re 1200 for a version between the two; the spheres at Re 300 and 2500 are blind for the final one.

**References.**

- *Spheres at Re 20 to 500, 1200 and 2500:* the mean of Ranz and Marshall's and Whitaker's correlations, both as given by [Duan, He and Duan (2015)](https://doi.org/10.1038/srep12304). They differ by up to 11%.
- *Spheres at Re 885, 1760, 3540 and 7050:* measurements by W. W. Short, [*Effect of turbulence on local transport from spheres*](https://thesis.caltech.edu/253/), Ph.D. thesis, Caltech, 1958, part II, tables I and II (pp. 76–77). A heated 12.7 mm silver sphere stood on two thin tubes in air with 1.3% turbulence. At Re 888, for example, Nu was 18.60 with the air's properties in the stream and 15.96 with those at the surface. The solver keeps the properties constant, so both sets were carried in a straight line to no temperature difference, where they meet within 3%. Heat input is within 0.2% (p. 61) and surface temperature within 0.1 °F (p. 62). The extrapolation adds about 2%. The author puts the results about 10% below McAdams' correlation (p. 62). The solver has neither the tubes nor the turbulence.
- *Square bar and square ring:* G. Refai Ahmed and M. M. Yovanovich, *J. Heat Transfer* 119, 70–79, 1997. Aluminium bodies in a wind tunnel, with the losses by radiation, through the wires and by free convection taken off. They give 5.4% uncertainty in Nu and 7.2% in Re. The bar's values are two single points at Re 2650 (18.5 and 20.3) and the three nearest points to Re 3869, all read from their figure; the ring's is their fit.
- *Cube at Re 408 to 5000, and the plate:* Culham, Yovanovich, Teertstra and Lee, [*J. Electronic Packaging* 123, 182–187, 2001](http://www.mhtlab.uwaterloo.ca/pdf_papers/mhtl01-3.pdf). The value at Re 408 is from their simulation (Table 4), on the edge. The others come from their formula for box-shaped bodies, which agrees with their simulations within 6% up to Re 2041. For the plate, the mean of that formula (51.5) and Pohlhausen's theory for a thin plate (48.2) is used; the study is 9.9% under the theory alone.
- *Cube at Re 100 and 200:* resolved simulations by Richter and Nikrityuk (*Int. J. Heat Mass Transfer* 55, 1343, 2012), read off their figure to about 0.05 as reproduced on slide 3 of a [talk by He and Tafti](https://mfix.netl.doe.gov/workshop-files/2017/mfs/1020-1040%20He%20NETL_2017_workshop_Long_He.pdf). The slide does not state the length in Re and Nu; the diameter of the sphere of equal volume (1.241 edges) is assumed. On the edge, the study's own Re is 80.6 and 161.2 and its Nu 4.83 and 6.19. The paper itself was not read.
- *Round bore:* the boundary-layer equations marched from an even inlet, which give 3.657 far down the tube. More cases, and another published reference, are under [Cooling of duct walls](#cooling-of-duct-walls).
- *Square bore:* 2.976 far down the duct (Shah and London, 1978).

**Finer cells.** These runs were made before the finer cells at the walls came in. The limit on the change of the rise over the inlet is 5%. All four keep to it.

| Case | Default rise (K) | Finer rise (K) | Change |
|---|---:|---:|---:|
| 20 mm sphere, Re 200, 32 to 43 cells | 10.25 | 10.20 | −0.5% |
| 12.7 mm sphere, Re 885, 32 to 43 cells | 10.49 | 10.14 | −3.4% |
| 20 mm cube, 5 W, 2 m/s (Re 2639), 32 to 43 cells | 95.9 | 94.2 | −1.8% |
| Round bore, Re 100, 22 to 30 cells | 118.7 | 118.3 | −0.4% |

A small change like this did not make the fast cases right: 43 cells at Re 1760 gave Nu 22.80 against 22.53, where the measurement is 26.6. Cells half the size at the walls alone gave 24.93. So a finer run that hardly moves is no proof of accuracy in fast air.

**The heated cube.** A 20 mm cube with 5 W in air at 2 m/s (Re 2639) now settles within the default 10,000 steps, with a rise of 88 K. It was 96 K and did not settle. No measurement was found to hold it against. The formula above gives 68 K. The solver blows perfectly smooth air, and a fan's rougher stream cools better, so expect a real part to run cooler.

**What is refused.** Heat that spreads too fast for the time steps, as with a conductivity entered in mW/(m·K), stops the study with a message. It used to be able to pass for a result.

**What the warnings say.** "Cooling accuracy" quotes the checks above only for a compact body (touching bodies count as one) at Re 20 to 7100, on as many cells as they had, and otherwise says "unproven". Above Re 200 it says that a part with sharp edges probably reads too hot, by how much the bar and the cubes did, and what a rough stream changes. For a long, thin or open shape it says what was measured on such cells, as described for the ring; without the finer cells at the walls the bar lost 28% less heat than measured, and it says that. For a thin part it gives the cells across the thinnest section and the cell size to try next. Further warnings appear when:

- the warmed layer has fewer than 1.5 cells across it even on the added cells. In exact creeping flow the heat loss was within 1.4% of theory with two cells across the layer and 7.6% off with one;
- the heat leaving with the air differs from the power by more than 2%. None of the runs above did;
- warm air would climb by itself at more than about half the stream's speed. This was so for the spheres at Re 20 and 100 and for the two slow cubes;
- a part is too thin for the cells or too small beside its neighbour.

**Heated passages.** A gap narrower than three flow cells before wall refinement can be partly or fully blocked. A finer temperature grid cannot restore that flow. With positive heat generation the wind tunnel rejects this case before marching. For a passage within one connected solid it also measures the thickness behind the surfaces that face each other. A thin external tab does not set the wall requirement for a separate slot. These are conservative checks on the available grid. A heat sink that passes still needs an independent temperature check.

The [flow replay](../scripts/fx-fea-replay/README.md) builds three aluminium heat sinks with 1 mm fins, a 2 mm base, a 40 mm length along the stream and 1 m/s air. The 0.6 and 3 mm passages spanned 0.6 and 2.8 parent flow cells on Auto. The 0.04 mm clearance was smaller than the tolerance used to group bodies and previously disappeared. All three returned temperatures in deliberately short 50-step runs. The regression now requires an input error describing the gap and a remedy in each case. For the 3 mm gap the test also tries a 1 mm manual grid that opens the gap but cannot retain the finer wall cells, then a 0.89 mm grid that exceeds the reporting budget. The cap keeps an accidental solve short and plays no role in the resolution check.

The app test uses a 30 × 15 × 14 mm sink with 1 mm fins and 1 mm gaps in 2 m/s air. The grid fits 1.57 of the three required cells across the gap and 3.14 of the required 8.7 across a fin. The app must refuse the 5 W study and give the user a grid size to try. Switching off heat allows a short flow run with gap, drag and convergence warnings and no solid temperature. Turning the heat back on must still give the original refusal, even with the flow result cached.

Radiation, natural convection and temperature-dependent air properties are outside the model. The checks have yet to establish accuracy for several heated bodies, fins or contact resistance between parts. The earlier 37 K rise on a finned plate came from a grid with only two cells across a fin. Treat it as a historical observation. The solver refuses turbulent ducts.

**Time and memory,** heated bodies on the default grid, on a shared machine. The times for two threads were measured where marked, and are otherwise half of the processor time used on three.

| Case | With 64 cells at the walls | Now |
|---|---|---|
| Sphere, Re 20 | | 82 s, 1164 MB |
| Sphere, Re 200 | | 129 s, 1165 MB |
| 20 mm cube at the default 1 m/s, Re 1319 | about 23 min, 1.9 GB | 5 to 6 min (measured), 1110 MB |
| Sphere, Re 885 | about 15 min, 1537 MB | about 6 min, 1010 MB |
| Sphere, Re 1200 | about 12 min, 1546 MB | about 5 min, 1040 MB |
| Sphere, Re 1760 | about 19 min, 1633 MB | about 10 min, 1130 MB |
| Sphere, Re 3540 | not measured | about 18 min, 1630 MB |
| Sphere, Re 7050 | about 14 min, 2458 MB | about 32 min, 2600 MB |
| Cube, Re 2639 | about 16 min, 1756 MB | about 12 min, 1780 MB |
| Cube, Re 5000 | about 27 min, 2815 MB | about 15 min, 2270 MB |
| Plate 50 × 50 × 2 mm, 2 m/s | about 16 min, 2324 MB | not changed |
| Square ring | | about 28 min, 2960 MB |
| Square bar, default grid | | about 38 min, 3820 MB |
| Square bar, cell size 2.2 mm | | about 57 min, 3610 MB |

The aim was under 15 minutes on two threads and under 3 GB. Most compact bodies keep to both up to about Re 5000; how long a wake takes to settle differs from run to run. The spheres at Re 3540 and 7050 and the long or open shapes take longer.

## Shape optimisation

A `topology_opt` study removes material until the volume asked for is left, and looks for the stiffest layout. Stiffness is judged by compliance, the work the loads do: lower is stiffer. Two figures are compared with published ones. One is the optimiser's own. The other is that of the final shape, the one the app exports as an STL file, solved once more as an ordinary part (`summary.topology.final_shape`).

Every run used the default settings, that is, the automatic mesh and a limit of 100 iterations, with only the kept volume taken from the paper, unless stated. Flat cases are plates a sixtieth of their length thick, in plane stress. Loads given at a point act on a patch one cell of the paper's grid wide. The limit is 10% either way on both figures, and 0.01 on both volumes. It was written down before the first run and not changed.

The table gives compliance in the papers' own scaled units. A positive difference means less stiff than published, a negative one stiffer. "Blind" cases had never been run with any version when the method was frozen, and were run once.

| Case, share of the volume kept | Published | Optimiser | Final shape | Difference | Limit met |
|---|---:|---:|---:|---:|---|
| Cantilever 2:1, 40% | 75.08 | 73.36 | 73.51 | −2.3%, −2.1% | Yes |
| The same, 5 mm thick for 100 mm of length, no symmetry | 75.08 | 69.09 | 69.22 | −8.0%, −7.8% | Yes |
| Cantilever 1:2, 75% | 64.28 | 62.17 | 62.18 | −3.3%, −3.3% | Yes, blind |
| Cantilever 1:2, 50% | 58.14 | 57.20 | 57.28 | −1.6%, −1.5% | Yes |
| Cantilever 1:2, 25% | 54.55 | 55.27 | 55.60 | +1.3%, +1.9% | Yes |
| Cantilever 1:2, 12.5% | 54.71 | 56.60 | 57.87 | +3.5%, +5.8% | Yes, blind |
| Thick cantilever 1:2:¼, 50% | 55.14 | 55.20 | 55.24 | +0.1%, +0.2% | Yes |
| Thick cantilever 1:2:¼, 40% | 52.51 | 53.23 | 53.30 | +1.4%, +1.5% | Yes |
| Thick cantilever 1:2:¼, 30% | 50.30 | 52.29 | 52.43 | +4.0%, +4.2% | Yes |
| Thick cantilever 1:2:¼, 20% | 50.31 | 54.54 | 54.92 | +8.4%, +9.2% | Yes |
| Thick cantilever 1:2:¼, 15% | 51.38 | 55.69 | 56.34 | +8.4%, +9.7% | Yes, blind |
| Thick cantilever 1:2:¼, 10% | 53.31 | 57.00 | 58.23 | +6.9%, +9.2% | Yes, blind |
| Rod in torsion, 40% (theory: a closed tube) | 1.5625 | 1.634 | 1.635 | +4.6%, +4.6% | Yes |
| Rod in torsion, 25% (theory: a closed tube) | 2.286 | 2.504 | 2.507 | +9.5%, +9.7% | Yes, blind |
| Half MBB beam 3:1, 50% | 191.49 | 155.3 | 155.5 | **−18.9%, −18.8%** | No, stiffer |
| The same, 6 mm member thickness as in the paper | 191.49 | 171.9 | 172.3 | **−10.2%**, −10.0% | No, stiffer |
| L-shaped beam, 30% | 129.59 | 113.3 | 113.6 | **−12.6%, −12.4%** | No, stiffer |
| Quarter ring, 30% | 98.16 | 81.5 | 85.7 | **−16.9%, −12.7%** | No, stiffer |
| Bridge 10:4, 40% | 21.75 | 17.30 | 17.34 | **−20.5%, −20.3%** | No, stiffer |
| Short beam 2:1, 20% | 178.94 | 149.2 | 150.2 | **−16.6%, −16.1%** | No, stiffer |
| Block cantilever 4:2:2, 20% | 111.38 | 75.0 | 75.2 | **−32.7%, −32.5%** | No, stiffer |
| Block MBB beam 6:2:2, 40% | 57.14 | 35.0 | 35.0 | **−38.7%, −38.7%** | No, stiffer |

Every volume came out within 0.0001 of the one asked for. No layout is less stiff than published by more than the limit.

**Eight misses, all stiffer than published.** These papers used coarse grids or wide filters, which keep thin members from forming, or stopped sharpening the edges early, so that half-dense edges still count as soft. The plate cases differ in one more way: the papers solve a flat sheet, while here a plate may thin through its thickness, which makes it stiffer for the same material. In a whole half-MBB plate 45% of the two flat faces was solid and 55% of the middle. A layout that is much stiffer than published could also be an error in this program, so it was held to theory. When any density may carry load in proportion, the problem has a single best answer (the variable thickness sheet of Bendsøe and Sigmund), and no layout on the same mesh can be stiffer than that.

The table gives how much more flexible the final shape is than that best answer. It is a bound, not a goal: real layouts cannot always reach it, above all in thin plates and with little material.

| Case | Final shape over the best possible |
|---|---:|
| Half MBB beam, 50% | +2.0% |
| Whole MBB beam 200 × 33.3 × 5 mm, 50% | +3.2% |
| Block MBB beam, 40% | +4.0% |
| Block cantilever 4:2:2, 20% | +6.7% |
| Bridge, 40% | +8.8% |
| L-shaped beam, 30% | +10.1% |
| Short beam, 20% | +16.2% |
| Quarter ring, 30% | +24.9% |
| *No published figure:* box 100 × 30 × 10 mm, 40% | +3.6% |
| *No published figure:* L bracket 100 × 100 × 20 mm with a fillet, 40% | +3.6% |
| *No published figure:* block 60 × 60 × 40 mm, 30% | +22.8% |

No case is stiffer than possible. Those within 10% are therefore close to the best there is. For the last three rows a limit of 10% was written down before the runs: the box and the bracket meet it, and the block misses it. The same bound for the thick cantilever is 6.8% at 30% and 16.1% at 20%, although both are within 10% of the published layouts. So part of the block's gap is the bound's own, but how much is not known.

**Blind cases.** Six cases were kept for the end: the five marked in the table, and the thick cantilever keeping 30% with its supported and loaded faces not kept solid. All met the limit on the optimiser's figure (the sixth by +1.6%). In the sixth, part of the load ended up where the final shape has no material. The result then gives no figures for the shape and says why. Two of the six had been expected to miss. The [record](fx-fea-limits/topology.md) gives the earlier versions, in which many of these cases missed.

**References.**

- *Half MBB beam:* E. Andreassen, A. Clausen, M. Schevenels, B. S. Lazarov and O. Sigmund, *Struct. Multidiscip. Optim.* 43, 1–16, 2011, figure 8, 150 × 50 cells. Their two other grids gave 189.14 and 193.24. Their filter keeps every member at least 0.06 of the beam's length thick. The automatic one lets much thinner ones form.
- *Cantilevers 1:2 and 1:2:¼:* O. Sigmund, N. Aage and E. Andreassen, *Struct. Multidiscip. Optim.* 54, 361–373, 2016, tables 1 and 3.
- *Rod in torsion:* the stiffest use of the material is a closed tube at the outer radius. Its compliance is 1/(1 − (1 − f)²) times that of the solid rod, with f the share kept.
- *Best possible:* M. P. Bendsøe and O. Sigmund, *Topology Optimization*, Springer 2003, on the variable thickness sheet.
- *All others:* W. Yin, G. Li and H. Lin, [arXiv:2611.20664](https://arxiv.org/abs/2611.20664), 2026, tables 4 to 9, results without control of the topology. The blocks were described there by coarse sets of control points, the 4:2:2 one by only 21 × 11 × 11.

**Stopping early.** This is the stiffness the final shape lost against 100 iterations, on the automatic mesh. The warning about the limit quotes ranges that hold these.

| Limit on the iterations | 10 | 15 | 25 | 40 | 50 | 60 | 80 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Box keeping 40%, half MBB beam 50%, block 30% | 9 to 23% | 9 to 19% | 7 to 15% | 5 to 12% | up to 7% | up to 7% | up to 2% |
| Box keeping 20%, cantilever 1:2 keeping 25% | falls apart | 87 to 96% | 19 to 58% | 13 to 14% | 2 to 3% | about 1% | under 1% |

**Coarse meshes.** Automatic meshes aim at 80,000 elements in thick parts. The thin plates above got 20,000 to 55,000. The stiffness lost on a coarser mesh was measured on six parts keeping 25 to 50% of the volume.

| Element size over the automatic one | 1.5 | 2 | 2.5 | 3 | 4 | 5 |
|---|---:|---:|---:|---:|---:|---:|
| Stiffness lost | 1 to 5% | 2 to 10% | 3 to 15% | 6 to 20% | 9 to 35% | 12 to 54% |

Beyond 2.3 times the automatic size a warning gives the loss to expect and the automatic size. Between 1.25 and 2.3 a note does. Where the whole part is hardly stiffer than the layout, as when 95% is kept, there is little to lose and no warning.

**The exported shape.** The volume cut from the result's field agrees with the volume stated to 0.001. Solved again with every element split into eight, the final shape of the box on 2.6 mm elements is 0.1% more flexible than stated. Before the last changes of the method, five other cases gave 0.6 to 2.4%.

**Automated checks.** The worker's tests hold both figures to 10% and both volumes to 0.01 for the cantilever 2:1, the cantilever 1:2 keeping 25%, the thick cantilever keeping 30% (half of it, on its mid-plane) and the rod in torsion keeping 40% (on elements 1.5 times the automatic size). The half MBB beam and the L-shaped beam, the latter on a 2.5 mm mesh, are held to at most 10% less stiff than published and to no stiffer than possible, and the MBB beam also to within 10% of the best possible. The tests check the exported shape's volume and stiffness, the derivatives the method uses, and the warnings for coarse meshes on plates and blocks. They compare the compliance of the whole part with a static study, and check that a final shape with a gap is not reported as a part. The app's test checks that the final shape and its volume reach the result, that no safety factor does, and that the exported STL has the volume that was solved, to 1%.

**Warnings of an export.** An end-to-end test exports a layout with a gap (the box keeping 20% on a 5 mm mesh, 12 iterations) that was never solved before. The reply of `sim.export.stl` must say not to build it, and say the same when read from the cache. Another test exports a crisp cantilever: at thresholds of 0.3 and 0.7 the reply must add that this shape was not checked, and at 0.5 not.

**Not verified.** Published shapes were compared by eye only. `min_member_thickness_m` sets a filter radius; the thickness that comes out was not measured, so it is an aim and not a guarantee. Nothing was compared below 10% of the volume. Four-node elements were not compared with published figures. Stress, buckling and several load cases are not considered. Nothing was compared with a tested part.

**Time and memory.** Measured on a Mac that was busy with other work. On two threads the cantilever 2:1 (24,293 elements) took 32 seconds, the box keeping 40% (82,422) 73 and the block keeping 30%, which used all 100 iterations, 141. On three threads thin plates took 12 to 34 seconds and thick parts 45 to 116. Memory was 0.5 to 1.5 GB for the plates and up to 2.4 GB for the thick parts. The plates of these tests are half as thick as a user would draw them, cut at their middle. A second person's runs on two threads: a whole half-MBB plate (80,632 elements) 89 seconds, a plate of 80 × 40 × 8 mm with a hole (97,312) 120, a thick cantilever 94, with 2.2 to 2.6 GB, and 2.9 GB with a member thickness set.

## Experimental comparisons of free-free bending

These retrospective comparisons use published measurements. The measured frequencies were available when designing the checks. Use the specified material inputs on both meshes without fitting them to the bending data.

### National Bureau of Standards steel bars

Spinner, Reichard and Tefft ([1960](https://doi.org/10.6028/jres.064A.014)) measured fundamental bending frequencies of bars cut from the same stock of annealed tool steel. [Table 2, p. 149](https://nvlpubs.nist.gov/nistpubs/jres/64A/jresv64An2p147_A1b.pdf#page=3) gives both directions.

| Specimen | Length × width × depth (mm) | Flatwise (Hz) | Edgewise (Hz) |
|---|---|---:|---:|
| II–2 | 152.02 × 31.433 × 25.405 | 5379 | 6399 |
| II–3 | 152.02 × 31.433 × 19.055 | 4183 | 6398 |

Use the immersion density of 7816 kg/m³ for both bars. The authors preferred this value because it agreed with measurements on precision specimens. Individual mass and dimension estimates gave 7819 and 7814 kg/m³ (§2.2, p. 148). Use E = 211.3 GPa from longitudinal resonance of cylinders II–4r₁ and II–4r₂, and ν = 0.285 from E and torsional G = 82.21 GPa (§3.1, pp. 150–151, Table 4). The authors favoured an alternative ν = 0.292 from longitudinal dispersion. Request 10 modes with 8 and 5 mm mesh targets.

The experiment used foam supports near vibration nodes or thread suspension. Dimensional accuracy was ±0.01 mm and frequency accuracy typically better than 0.025% (§§2.2–2.3). Individual mounting details and material anisotropy remain uncertain.

### Suspended S235 steel beam

[Gehr et al., Tables 1 and 3, pp. 4 and 7](https://arxiv.org/pdf/2207.00795#page=4) report a 210 × 15 × 10 mm beam with the 10 mm dimension vertical. Use nominal E = 210 GPa, ν = 0.30 and ρ = 7800 kg/m³. This gives a solid mass of 245.7 g versus 247 g reported. Omit the suspension wires, glue, two 1 mm holes and reflective tape. Request 14 modes with 6 and 4 mm mesh targets.

Compare only the free-free linear vertical bending frequencies extracted from repeated hammer measurements. [Table 4, p. 11](https://arxiv.org/pdf/2207.00795#page=11) reports 1.19, 3.23 and 6.21 kHz for modes 1F, 2F and 3F respectively. The published values are rounded. Clamped and sphere impact tests are outside scope.

### Shared acceptance criteria

Solve unsupported isotropic Tet10 solids. Require six rigid modes, relative mass error below 10⁻⁵ against nominal volume times density and more elements on the finer mesh.

Exclude the rigid modes. Identify each bending mode independently of frequency by comparing full surface displacement vectors with free-free Euler–Bernoulli shapes. For transverse travel w(x), include axial motion −s dw/dx at signed offset s from the centroid along depth (flatwise or vertical) or width (edgewise). For the suspended beam, vertical shapes 1 and 3 are symmetric about midspan and shape 2 is antisymmetric. Require exactly one match per shape at MAC ≥ 0.95 and a distinct mode for each match.

Require each frequency within 3% of its measurement on both meshes and absolute change between meshes below 1% of that measurement. These engineering limits check frequency agreement and mesh sensitivity. Two meshes cannot establish convergence. The seven measured frequencies provide no estimate of local stress accuracy.

## Experimental comparison of stress at a circular hole

Pappalettere and Galietti ([1995, Table 4 and Fig. 4, p. 73](https://doi.org/10.1111/j.1475-1305.1995.tb00960.x)) measured stress concentration in polycarbonate plates under uniaxial tension by transmission photoelasticity. Only A and C have unfrozen measurements. Exclude the frozen results because the model omits the thermal processing cycle. The measurements were known when designing the check and the authors give no quantified uncertainty for these Kt values.

| Plate | Full length × width × thickness (mm) | Hole diameter (mm) | Measured Kt | Model end force (N) |
|---|---|---:|---:|---:|
| A | 120 × 26 × 3 | 8.5 | 3.35 | 19.5 |
| C | 120 × 30 × 2 | 8.2 | 3.15 | 15 |

Center the plate at the origin. Model one eighth of it, from x = 0 to L/2, y = 0 to W/2 and z = 0 to t/2 for full dimensions L × W × t. Constrain only normal motion on each symmetry plane. Assume isotropic sheet properties E = 2.4 GPa and ν = 0.33 (p. 69). Omit the four end holes and idealize the grips as uniform pressure −1 MPa on the +x end. This normalizes gross stress σ = F/(Wt) to 1 MPa for full plate load F. The model carries F/4. In linear elasticity Kt is independent of this load scale.

Use Tet10 solids with default chord tolerance, a 3 mm bulk target and bore targets of 0.8 and 0.45 mm. Leave thickness layers to the mesher. Require fresh solves with distinct mesh hashes, more elements after refinement, a positive minimum scaled Jacobian and no inferred face warnings. Each symmetry face must have nodes and every one must move less than 10⁻¹² m in the normal direction. On each mesh require the x components of applied force and reaction to match F/4 and −F/4 respectively within 10⁻⁵ relative. Require relative equilibrium error below 10⁻⁶.

Read the surface field for each solve hash. On the bore, select unique nodes including midside nodes within ε = 10⁻⁷ m of both x = 0 and y = d/2 for hole diameter d. Sort by z. Require an odd count of at least three samples, increasing on refinement. They must span z = 0 to t/2 with endpoint errors below ε and positive spacing no larger than t/4 + ε.

Compute two estimates of the integral of the nodally averaged `principal_max` over z. Use trapezoids on consecutive samples and Simpson’s rule on each corner–midside–corner triple, sharing the last corner with the next triple. Each midside z must be within 10⁻⁹ m of the two corners’ midpoint. Divide each estimate by (t/2)σ to obtain Kt.

This approximates the in-plane principal stress difference sensed by the light, assuming zero radial stress at the free bore and dominant tensile hoop stress. The exported scalars cannot recover principal directions or reproduce the optical fringes.

For each plate and each integration method independently, require Kt within 8% of its measurement on both meshes and absolute change between meshes below 3% of that measurement. Across both methods and meshes, initial estimates were 3.5% to 5.3% above the measurements. For context only, Table 4 gives theoretical values of 3.45 for A and 3.30 for C. These two plates give no general stress accuracy bound.

## Experimental comparison of perforated cover-plate columns

Stang and Greenspan ([RP1527, 1943](https://nvlpubs.nist.gov/nistpubs/jres/30/jresv30n3p177_A1b.pdf)) compressed full-size bolted steel columns at the National Bureau of Standards. Their methods are in [RP1473](https://nvlpubs.nist.gov/nistpubs/jres/28/jresv28n6p669_A1b.pdf) and a later summary in [RP1880](https://nvlpubs.nist.gov/nistpubs/jres/40/jresv40n5p347_A1b.pdf). Use the three four-angle column types of series C1. Each has a 20 × 3/8 in plate, 14 ft 9 in long, with four 9 in holes, and four 8 × 4 × 1/2 in angles (RP1527 Fig. 1, p. 179). The two-angle columns are omitted because their section is eccentric.

**Measured quantities.** A is the gross area of plate and angles without deductions, and P/A is the mean stress.

- *Column K* is the modulus E′ of the perforated column over E′ of the same column with a solid plate. E′ is P/A over the mean strain in a gauge length spanning whole bays at midheight (RP1473 pp. 678–679). The ratio removes the common part of the coupon and gauge errors. The end fixtures lie outside the gauge.
- *Plate K* is the share of gross plate area that resists shortening, from the same two moduli (RP1473 eq. 3, p. 680).
- *Edge stress* is coupon E times the strain along the hole edge at midthickness, divided by P/A. The authors converted readings over 2 in to strain at a point (RP1473 pp. 680–683). The table gives the largest value, at the side of the hole. It averages four quadrants and three columns.

| Column | Hole spacing (in) | Column K of three columns (RP1880 Table 3, p. 352) | Mean | Plate K (RP1527 Table 5, p. 182) | Edge stress/(P/A) (RP1527 Table 5) |
|---|---:|---|---:|---:|---:|
| C1A | 21 | 0.908, 0.915, 0.911 | 0.9113 | 0.64 | −2.50 |
| C1B | 33 | 0.928, 0.928, 0.925 | 0.9270 | 0.71 | −2.91 |
| C1C | 45 | 0.942, 0.939, 0.942 | 0.9410 | 0.77 | −3.06 |

**Model.** Solve one eighth of a repeating bay, from hole centre to mid-bay, with symmetry at the hole centre, the column axis and the plate midplane. Move the mid-bay plane axially by 10⁻⁴ of the length. Use nominal dimensions without fillets or bolt holes, and one steel with E = 29,550 kips/in² and ν = 0.280, the mean of the six C1A to C1C plate coupons (RP1527 Table 3, p. 181). Both ratios are independent of E.

The bolts had clearance and the slip is unknown, so solve three joints.

- *Bonded* makes the whole 3 in overlap one piece of steel. No joint can be stiffer.
- *Strip* ties only a 0.917 in strip, one bolt body wide, along the bolt line.
- *Sliding* transfers no shear within the bay. No linear joint in a repeating bay can be more flexible. This is a bound and makes no claim about the test columns.

The end force is twice the strain energy over the shortening. A column without a hole must return K = 1 within 10⁻⁴. The end reactions must cancel to 10⁻⁶ of the end force. Fit the axial displacement of midthickness edge nodes within 0.3 radius of the side of the hole to obtain strain over a chord, then extrapolate to zero chord length. A 2 in chord gives stress within 0.6% of the point value.

**Limits.** These were fixed before the first solve, although the measurements were known. The column K limit of 1.5% combines rounding, scatter between columns, gauge error, coupon scatter, hole size and the repeating-bay idealization. It corresponds to 0.055 on plate K. The stress limit of 6% combines gauge reading, conversion to a point, load, and holes up to 0.3 in out of round. The authors state no overall uncertainty, so several of these terms are estimates. On both meshes, bonded and strip must each meet every limit, stiffness must rise from sliding to strip to bonded, and measured column K must lie within 1.5% of the range from sliding to bonded.

| Column and joint | Column K | Error | Plate K | Edge stress/(P/A) | Error | Verdict |
|---|---:|---:|---:|---:|---:|---|
| C1A bonded | 0.9192 | +0.86% | 0.671 | −2.443 | −2.3% | pass |
| C1A strip | 0.9188 | +0.82% | 0.670 | −2.475 | −1.0% | pass |
| C1A sliding | 0.9151 | +0.41% | 0.655 | −2.708 | +8.3% | bound |
| C1B bonded | 0.9376 | +1.14% | 0.746 | −2.775 | −4.6% | pass |
| C1B strip | 0.9371 | +1.09% | 0.744 | −2.831 | −2.7% | pass |
| C1B sliding | 0.9335 | +0.70% | 0.730 | −3.139 | +7.9% | bound |
| C1C bonded | 0.9519 | +1.16% | 0.804 | −2.841 | −7.2% | **stress miss** |
| C1C strip | 0.9513 | +1.09% | 0.802 | −2.915 | −4.7% | pass |
| C1C sliding | 0.9474 | +0.68% | 0.786 | −3.332 | +8.9% | bound |

The table uses the finer mesh. Between meshes, with about 1.5 to 2 times as many Tet10 elements, column K changed by less than 0.01% and edge stress by less than 0.1%. The test limits these changes to 0.2% and 1.5%.

**The bonded C1C edge stress misses its limit.** The test records this as its one expected miss and fails if the miss disappears or another appears. All three measured edge stresses lie between the strip and sliding results, which is consistent with partial slip but does not prove it.

**What agreement does not show.** The angles are three quarters of the area, so column K alone is a weak check. Plate K is the sharper form of the same measurement. Every calculated stiffness exceeds its measurement, even with a sliding joint, so slip alone cannot explain that bias. The authors' own theory overshoots as well, with plate K of 0.66, 0.76 and 0.81 (RP1880 Table 3). A separate bonded model of the real half column with flat, uniformly moved ends changed column K by at most 0.2%. It changed the edge stress at the inner hole by 1.0% on C1A and less than 0.1% on C1B and C1C. Uneven end bearing, bolt holes, clamping, real hole shapes, stress in the joint and the two-angle columns remain unverified.

## Preregister a future blinded bending experiment

This separate plan concerns a future experiment with new deflection measurements. The published deflection, frequency and stress comparisons above were unblinded.

1. **Define the comparison.** Record specimen IDs, measured sections and spans, independent elastic properties, clamp setup, load positions and levels, temperature and the exact point and direction of signed deflection. Choose the linear range and exclusion rules in advance.
2. **Plan the uncertainty budget.** List instrument IDs, calibration dates, resolution and uncertainty for dimensions, force and displacement. Specify how to propagate these and clamp compliance into deflection uncertainty. Set the number of independent remounts and load cycles, zero checks and allowable drift.
3. **Blind and freeze.** Assign one person to hold the readings. Before revealing them, archive the dated model, revisions, mesh checks, predictions per load, error limits and the rule for accounting for uncertainty and repeatability in the verdict.
4. **Unblind once.** Keep every raw reading and exclusion reason. Report per-load means, repeatability standard deviations, signed prediction errors, combined uncertainty with coverage factor and the preregistered verdict. Test any later model adjustments against fresh holdout measurements.
