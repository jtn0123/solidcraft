# SolidCraft FEA verification protocol

The [analytical tests](../crates/fx-engine-fea/tests/end_to_end.rs) create solids, run `sim.solve` with the real worker and compare summaries and fields with independent formulas. A pass covers only the listed geometries, loads and outputs. The slender beam reference neglects shear deformation, the bar guides suppress bending and torsion, and heat flow is one-dimensional. These checks give no general accuracy bound for local stress peaks, complex supports, material behaviour or contact. Physical validation and design approval remain separate.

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
    analytical_ cad_to_worker_curved_quarter_cylinder_lame_gate --nocapture --test-threads=1
)
```

Keep the app revision, local changes, worker version JSON and test output together. Require `worker_git_rev` to match the pin for its full reported length (at least eight characters). Accept only **seven tests passed, zero failed, zero ignored**. The second filter includes the quarter cylinder.

## Acceptance matrix

Use SI units. Compare signed values before taking absolute errors. Percentages use the reference magnitude unless specified. Every case must pass independently. The four cases in this table use quadratic meshes with a 4 mm target except for the 2 mm transient mesh. The three further cases specify their own meshes below.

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

### Elastic rod striking a rigid floor

Launch a 10 × 10 × 80 mm rod vertically downward at v₀ = 2 m/s across a gap h = 16 µm above a frictionless floor. Use 2.5 mm linear tetrahedra, E = 200 GPa, ν = 0 and ρ = 8000 kg/m³. Omit the gravity load to use the default downward g = 9.80665 m/s² throughout. The worker rejects an explicit zero gravity vector.

Require contact and observed incoming speed within 1% of v = √(v₀² + 2gh) ≈ 2.000078 m/s. Contact starts at t₀ = 2h/(v₀ + v) ≈ 8 µs. Wave speed c = √(E/ρ) = 5000 m/s gives transit time τ = L/c = 16 µs. The wave reaches the free end at T = t₀ + τ ≈ 24 µs and the reflected wave releases the rod around 40 µs.

Check initial kinetic energy against 0.128 J within 10⁻⁶ relative. Peak internal energy must occur within 3.2 µs of T. Both this peak and the kinetic energy at 72 µs must lie between 75% and 105% of the initial reference energy. Require relative energy imbalance below 5%.

Request 49 frames at `dt_scale = 0.5`. Match each frame to its history time by sample index and require increasing times from 0 to 72 µs. Use the nearest frames to T and 56 µs, each within 1.6 µs. At T check mean free-end displacement against −v₀T − gT²/2 ≈ −48.003 µm within 0.2vτ. Check mean surface von Mises stress over the central half against ρcv ≈ 80.003 MPa within 5%. From the later frame to the last, require mean free-end velocity within 15% of +v. The wave and rebound estimates neglect further gravitational acceleration, which changes speed by less than 0.04% of v₀ over 72 µs. Sparse frames and spatial averages can miss local peaks. The impact safety factor must stay diagnostic.

## Preregister a future blinded bending experiment

This template is for collecting new physical evidence. No specimen measurements are reported here.

1. **Define the comparison.** Record specimen IDs, measured sections and spans, independent elastic properties, clamp setup, load positions and levels, temperature and the exact point and direction of signed deflection. Choose the linear range and exclusion rules in advance.
2. **Plan the uncertainty budget.** List instrument IDs, calibration dates, resolution and uncertainty for dimensions, force and displacement. Specify how to propagate these and clamp compliance into deflection uncertainty. Set the number of independent remounts and load cycles, zero checks and allowable drift.
3. **Blind and freeze.** Assign one person to hold the readings. Before revealing them, archive the dated model, revisions, mesh checks, predictions per load, error limits and the rule for accounting for uncertainty and repeatability in the verdict.
4. **Unblind once.** Keep every raw reading and exclusion reason. Report per-load means, repeatability standard deviations, signed prediction errors, combined uncertainty with coverage factor and the preregistered verdict. Test any later model adjustments against fresh holdout measurements.
