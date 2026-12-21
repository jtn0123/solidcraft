# SolidCraft FEA verification protocol

The [end-to-end tests](../crates/fx-engine-fea/tests/end_to_end.rs) create solids and run `sim.solve` with the real worker. Seven tests compare summaries and fields with independent formulas. Two compare modal frequencies with measurements on three steel specimens. One compares stress concentration with photoelastic measurements on two polycarbonate plates. A pass covers only the listed geometries, loads and outputs. These checks give no general accuracy bound for local stress peaks, complex supports, material behaviour or contact.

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

Keep the app revision, local changes, worker version JSON and test output together. Require `worker_git_rev` to match the pin for its full reported length (at least eight characters). Accept only **ten tests passed, zero failed, zero ignored**. The three filters select six analytical tests, the quarter cylinder and three experimental comparisons.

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

### Mode shapes and reporting

Require three elastic modes in order and no rigid modes. For each mode, stack the surface displacement vectors into u and the reference vectors (sin(nπx/2L), 0, 0) into v. The modal assurance criterion MAC = (u·v)²/[(u·u)(v·v)] ignores overall sign and scale but penalizes transverse motion. It weights surface nodes equally and gives no direct check of interior motion.

Each zero-based frame index must match its one-based mode number minus one. Check the frame frequency against f in the summary, the eigenvalue against (2πf)² and each axis’s effective mass against both squared participation and mass fraction times that axis’s total mass. These reporting identities for mass-normalized modes must agree to a relative difference below 16 times `f64::EPSILON`.

### Slab time refinement

Requested steps of 1.005, 0.501 and 0.2505 s must produce actual steps of 1, 0.5 and 0.25 s respectively. Require a complete history, ordered surface frames matching history times through the last step and unchanged positive node and element counts. From 32 through 64 s the minimum must stay within 10⁻⁶ K of 21 °C.

The test uses the first eight terms (j = 0 through 7) of the following series for the temperature excess in kelvin, with λ = (2j + 1)π/(2L).

```text
T(x,t) − 21 = 80 Σ [2 sin(λx) exp(−αλ²t) / (λL)].
```

Let Tₙ be the reported maximum at 64 s after n steps. Each Tₙ must exceed the exact insulated-end temperature. Require (T₆₄ − T₁₂₈)/(T₁₂₈ − T₂₅₆) between 1.8 and 2.2 inclusive. The ratio approaches 2 for first-order time convergence. This check leaves spatial convergence and the initial cooling transient unverified.

## Pressure, fatigue and impact

### Pressurised quarter cylinder

Use plane strain in a quarter annulus with radii a = 20 mm and b = 40 mm, height H = 20 mm, internal pressure p = 10 MPa, E = 200 GPa and ν = 0.3. For the 6 mm quadratic mesh, the pressure resultant is (4000, 4000, 0) N and the reaction is its negative. Check each component within 0.1% of p·a·H.

Lamé’s solution gives A = pa²/(b² − a²), B = Ab² and radial travel u(r) = (1 + ν)[(1 − 2ν)Ar + B/r]/E. At every surface node require the displacement vector to agree with u(r)(x/r, y/r, 0) within 1% of u(r). Check maximum travel against u(a) and strain energy against p(πaH/2)u(a)/2, both within 1%. The energy uses the curved bore area.

Check unique nodes on the bore and outer face separately. Compare maximum and minimum principal stresses with A + B/r² and A − B/r². Limit each root mean square error to 5% of p because the outside radial stress vanishes. For averaged von Mises stress, require root mean square error below 5% of √[3(B/r²)² + ((1 − 2ν)A)²].

### Fatigue at a fixed load ratio

Clamp a 100 × 10 × 10 mm bar with E = 200 GPa and ν = 0. Use a 6 mm quadratic mesh. The 37.5 kN axial pull gives 375 MPa. At R = 0.8 the amplitude is 37.5 MPa and the mean is 337.5 MPa. The synthetic S–N curve S(N) = 450(N/1000)^(−1/3) MPa gives 150 MPa at 27,000 cycles and 45 MPa at the 10⁶-cycle endurance knee.

With stresses in MPa, set g(m) to m/500 for Goodman, (m/500)² for Gerber or m/400 for Soderberg. The equivalent amplitude q = 37.5/[1 − g(337.5)] gives life N = 1000(450/q)³ and damage 27,000/N. All lives are finite. Goodman and Gerber predict survival to the design life. Soderberg predicts earlier failure.

Require summary life and damage within 0.1%. For each positive factor n, scale the entire cycle and require |n·37.5/S + g(n·337.5) − 1| < 0.001. Use S = 150 for the design factor and 45 for the endurance factor. At every surface and volume node, repeat the design factor check and require stress and damage within 0.1% and log₁₀ life within 0.001. Fatigue factors leave static yielding to a separate assessment.

#### Sensitivity to the assumed fatigue curve

This illustration is outside the ten tests. [NACA TN 2324](https://ntrs.nasa.gov/citations/19930083007) reports an average ultimate tensile strength of 117 ksi along the grain for SAE 4130 sheet (Table 1, p. 18). Under fully reversed axial loading (R = −1), specimen C47M1 survived more than 13,657,000 cycles at 45 ksi (Table 4, p. 26). This right-censored observation gives a lower bound on life. It cannot establish an endurance limit.

Assume a Basquin curve through 0.9 × 117 = 105.3 ksi at 10³ cycles and a proxy knee of 45 ksi at 10⁷ cycles. For amplitude S in ksi between these anchors, log₁₀ N = 3 + 4 ln(S/105.3) / ln(45/105.3). At 75 ksi this predicts 39,495 cycles. C13M2 failed at 8,400. Moving only the assumed knee to 10⁶ cycles replaces 4 with 3 and gives 15,755 cycles.

With the 10⁷-cycle knee, predicted life was 1.44 to 4.70 times observed life across the five failures at R = −1. This calculation uses reported nominal stresses without simulating the coupons or fitting the curve to the failures. The ratios apply only to these observations and assumptions.

### Elastic rod striking a rigid floor

Launch a 10 × 10 × 80 mm rod vertically downward at v₀ = 2 m/s across a gap h = 16 µm above a frictionless floor. Use 2.5 mm linear tetrahedra, E = 200 GPa, ν = 0 and ρ = 8000 kg/m³. Omit the gravity load to use the default downward g = 9.80665 m/s² throughout. The worker rejects an explicit zero gravity vector.

Require contact and observed incoming speed within 1% of v = √(v₀² + 2gh) ≈ 2.000078 m/s. Contact starts at t₀ = 2h/(v₀ + v) ≈ 8 µs. Wave speed c = √(E/ρ) = 5000 m/s gives transit time τ = L/c = 16 µs. The wave reaches the free end at T = t₀ + τ ≈ 24 µs and the reflected wave releases the rod around 40 µs.

Check initial kinetic energy against 0.128 J within 10⁻⁶ relative. Peak internal energy must occur within 3.2 µs of T. Both this peak and the kinetic energy at 72 µs must lie between 75% and 105% of the initial reference energy. Require relative energy imbalance below 5%.

Request 49 frames at `dt_scale = 0.5`. Match each frame to its history time by sample index and require increasing times from 0 to 72 µs. Use the nearest frames to T and 56 µs, each within 1.6 µs. At T check mean free-end displacement against −v₀T − gT²/2 ≈ −48.003 µm within 0.2vτ. Check mean surface von Mises stress over the central half against ρcv ≈ 80.003 MPa within 5%. From the later frame to the last, require mean free-end velocity within 15% of +v. The wave and rebound estimates neglect further gravitational acceleration, which changes speed by less than 0.04% of v₀ over 72 µs. Sparse frames and spatial averages can miss local peaks. The impact safety factor must stay diagnostic.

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

## Preregister a future blinded bending experiment

This separate plan concerns a future experiment with new deflection measurements. The published frequency and stress comparisons above were unblinded.

1. **Define the comparison.** Record specimen IDs, measured sections and spans, independent elastic properties, clamp setup, load positions and levels, temperature and the exact point and direction of signed deflection. Choose the linear range and exclusion rules in advance.
2. **Plan the uncertainty budget.** List instrument IDs, calibration dates, resolution and uncertainty for dimensions, force and displacement. Specify how to propagate these and clamp compliance into deflection uncertainty. Set the number of independent remounts and load cycles, zero checks and allowable drift.
3. **Blind and freeze.** Assign one person to hold the readings. Before revealing them, archive the dated model, revisions, mesh checks, predictions per load, error limits and the rule for accounting for uncertainty and repeatability in the verdict.
4. **Unblind once.** Keep every raw reading and exclusion reason. Report per-load means, repeatability standard deviations, signed prediction errors, combined uncertainty with coverage factor and the preregistered verdict. Test any later model adjustments against fresh holdout measurements.
