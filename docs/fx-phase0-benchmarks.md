# Phase 0 FEA Feasibility Benchmarks & Verification Gate

Hardware: **Apple M5 Pro** (`6` Super cores + `12` Performance cores = `18` physical cores, `48 GiB` unified RAM), Rust `1.99.1`, `fieldcraft-*` pinned to `cd61ee7077ff6554d1c80d130f92c19815473381`.

## 1. Sparse Cholesky Benchmark (`fieldcraft-solver`, Tet10 3D Cube)

Measured with `/usr/bin/time -l ./target/release/fea-worker bench` (includes full model assembly, ordering, supernodal Cholesky factorization, triangular solve, and stress recovery):

| Mesh | Nodes | Tet10 Elements | Total DOFs | Free Equations | Factor `L` Entries | `L` Size | Threads | Wall Time | Peak RSS | Equilibrium Error |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 14³ cube | 24,389 | 16,464 | 73,167 | 70,644 | 65,603,670 | 500.5 MiB | 6 | 1.47 s | 1.22 GiB | `1.09e-13` |
| 23³ cube | 103,823 | 73,002 | 311,469 | 304,842 | 514,878,198 | 3,928.2 MiB | 6 | 23.02 s | 7.28 GiB | `1.56e-13` |
| 23³ cube | 103,823 | 73,002 | 311,469 | 304,842 | 514,878,198 | 3,928.2 MiB | 12 | 15.14 s | 7.27 GiB | `1.56e-13` |
| 23³ cube | 103,823 | 73,002 | 311,469 | 304,842 | 514,878,198 | 3,928.2 MiB | 18 | 13.75 s | 7.18 GiB | `1.56e-13` |

**Verdict: PASS.** A worst-case dense 3D cube at **311k DOFs** solves in **13.75–23.02 s** with **~7.2 GiB** peak RSS (~1.85× raw `L` factor size) and bit-deterministic results across thread counts. No `faer` swap is required for Phase 0/1.

## 2. Worker Safety & Isolation (`fea-worker`)

- **Parent stdin-EOF watchdog (`--watch-stdin`):** Verified live solve termination in **2.6 ms** (exit code `130`) when parent closes the stdin pipe.
- **Default thread capping (`default_worker_threads`):** Queries macOS `hw.perflevel*.{name,physicalcpu}` to exclude Efficiency cores and leave 1 core headroom when >4 non-E cores are present; overridable via `--max-threads` or `job.limits.max_threads`.
- **Separate app support cache:** Defaults to `~/Library/Application Support/SolidCraft-FEA/cache` on macOS (never stock `SolidCraft`), overridable via `FX_FEA_CACHE_DIR` or `cache_dir`.

## 3. Real SolidCraft CAD → `fea-worker` End-to-End Gate (`crates/fx-engine-fea/tests/end_to_end.rs`)

Both parts generated natively in SolidCraft (`solidcore`) under `ParamCheck::Strict`, exported via `solidcraft-exchange` (`Options::with_mass(true)`, `with_record(false)`), adapted once to SI metres in `fx-fea-exchange`, and solved out-of-process by `fea-worker`:

| Case | SolidCraft Feature Recipe | Exchange Mesh | Tet10 Mesh | Quality / Validity | Volume Parity vs `Body.mass` | Analytical Comparison | Equilibrium Error |
|---|---|---|---|---|---|---|---|
| 100×10×10 mm Axial Bar | `solid.box` (`E=200 GPa, ν=0, F=1000 N`) | 12 tris, 6 `Plane` faces | Tet10 (`h=5 mm`) | `min_sj = 0.367` | `0.000%` | `u = 0.005000 mm` (exact `0.005000`), `σ_vm = 10.0000 MPa`, `R_x = -1000.000 N`, `U = 0.002500 J` | `4.04e-14` |
| Curved Quarter Cylinder (`ri=20, ro=40, h=20 mm`) | `sketch.line` + `sketch.arc.center_point` + `solid.extrude` (`E=200 GPa, ν=0.3, p=10 MPa`) | 4,364 tris, 2 exact `Cylinder` + 4 `Plane` faces | 10,770 nodes, 6,225 Tet10 (`h=6 mm`) | `min_sj = 0.319`, `0` straightened, `0` unsnapped | `0.032%` | `u_r = 0.001908 mm` vs exact Lamé `0.001907 mm` (`0.058%` err) | `8.29e-15` |

## 4. FieldCraft Upstream Oracle Baseline (`fieldcraft-ref` at `cd61ee70`)

- `cargo xtask oracle --quick --no-write`: **580/580** checks passed and matched reference values (exit code `0`).
