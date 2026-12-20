# SolidCraft FEA verification protocol

The [analytical tests](../crates/fx-engine-fea/tests/end_to_end.rs) create solids, run `sim.solve` with the real worker and compare summaries and fields with independent formulas. A pass covers the listed outputs for idealized rectangular solids. The slender beam reference neglects shear deformation, the bar guides suppress bending and torsion, and heat flow is one-dimensional. These checks give no accuracy bound for peak stress, complex supports, contact, plasticity, fatigue, buckling, impact or flow. Physical validation and design approval remain separate.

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
  cargo test --locked --offline -p fx-engine-fea --test end_to_end -- analytical_ --nocapture --test-threads=1
)
```

Keep the app revision, local changes, worker version JSON and test output together. Require `worker_git_rev` to match the pin for its full reported length (at least eight characters). Accept only **four tests passed, zero failed, zero ignored**.

## Acceptance matrix

Use SI units. Compare signed values before taking absolute errors. Percentages use the reference magnitude unless specified. Every case must pass independently. Quadratic meshes target 4 mm except for the 2 mm transient mesh.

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

## Preregister a future blinded bending experiment

This template is for collecting new physical evidence. No specimen measurements are reported here.

1. **Define the comparison.** Record specimen IDs, measured sections and spans, independent elastic properties, clamp setup, load positions and levels, temperature and the exact point and direction of signed deflection. Choose the linear range and exclusion rules in advance.
2. **Plan the uncertainty budget.** List instrument IDs, calibration dates, resolution and uncertainty for dimensions, force and displacement. Specify how to propagate these and clamp compliance into deflection uncertainty. Set the number of independent remounts and load cycles, zero checks and allowable drift.
3. **Blind and freeze.** Assign one person to hold the readings. Before revealing them, archive the dated model, revisions, mesh checks, predictions per load, error limits and the rule for accounting for uncertainty and repeatability in the verdict.
4. **Unblind once.** Keep every raw reading and exclusion reason. Report per-load means, repeatability standard deviations, signed prediction errors, combined uncertainty with coverage factor and the preregistered verdict. Test any later model adjustments against fresh holdout measurements.
