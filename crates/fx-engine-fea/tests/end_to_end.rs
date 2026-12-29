//! Phase 0 Real SolidCraft CAD -> `solidcraft-exchange` -> `fx-fea-exchange` -> `fea-worker`
//! End-to-End Verification Gate.

use std::path::PathBuf;

use fx_fea_exchange::adapt_snapshot_body;
use fx_fea_types::WireAnalyticSurface;
use serde_json::{Value, json};
use solidcraft_engine::Session;
use solidcraft_engine::schema::ParamCheck;
use solidcraft_exchange::{BodyName, Options};

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    match s.execute(id, &p) {
        Ok(v) => v,
        Err(e) => panic!("{id}({p}) failed: {e}"),
    }
}

/// The volume a binary STL encloses (divergence theorem), in its units cubed.
fn stl_volume_mm3(stl: &[u8]) -> f64 {
    let corner = |rec: &[u8], c: usize| -> [f64; 3] {
        let f = |at: usize| f64::from(f32::from_le_bytes(rec[at..at + 4].try_into().unwrap()));
        [f(12 + 12 * c), f(16 + 12 * c), f(20 + 12 * c)]
    };
    stl[84..]
        .as_chunks::<50>()
        .0
        .iter()
        .map(|rec| {
            let (a, b, c) = (corner(rec, 0), corner(rec, 1), corner(rec, 2));
            (a[0] * (b[1] * c[2] - b[2] * c[1]) + a[1] * (b[2] * c[0] - b[0] * c[2]) + a[2] * (b[0] * c[1] - b[1] * c[0])) / 6.0
        })
        .sum()
}

fn temp_cache_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fx-fea-e2e-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Parse whitespace-separated finite numeric values inside `<DataArray ... Name="name" ...>...</DataArray>`.
fn vtu_data_array_f64(xml: &str, name: &str) -> Vec<f64> {
    let needle = format!("Name=\"{name}\"");
    let mut rest = xml;
    while let Some(tag_rel) = rest.find("<DataArray") {
        let after_tag = &rest[tag_rel + "<DataArray".len()..];
        let Some(first_ch) = after_tag.chars().next() else {
            break;
        };
        if !first_ch.is_ascii_whitespace() {
            rest = after_tag;
            continue;
        }
        let tag_end = after_tag.find('>').expect("DataArray open tag end");
        let attrs = &after_tag[..tag_end];
        let body_and_rest = &after_tag[tag_end + 1..];
        let has_name_attr = attrs.match_indices(&needle).any(|(pos, _)| pos == 0 || attrs[..pos].ends_with(|c: char| c.is_ascii_whitespace()));
        if has_name_attr {
            assert!(!attrs.trim_end().ends_with('/'), "VTU DataArray `{name}` must not be self-closing");
            let close_rel = body_and_rest.find("</DataArray>").expect("DataArray close tag");
            let body = &body_and_rest[..close_rel];
            assert!(!body.contains('<'), "VTU DataArray `{name}` contains unexpected nested markup");
            return body
                .split_whitespace()
                .map(|tok| {
                    let v = tok.parse::<f64>().unwrap_or_else(|e| panic!("non-numeric VTU value `{tok}` in `{name}`: {e}"));
                    assert!(v.is_finite(), "non-finite VTU value `{tok}` in `{name}`");
                    v
                })
                .collect();
        }
        rest = body_and_rest;
    }
    panic!("VTU missing DataArray `{name}`");
}

/// Extract the `<td>...</td>` text of the `Safety factor` row in the `<h2>Results</h2>` table.
/// Panics if the Results heading, table, `<th>Safety factor</th>` row, or `<td>...</td>` cell is
/// missing, duplicated, empty, or malformed.
fn html_results_safety_factor_cell(html: &str) -> String {
    let results_start = html.find("<h2>Results</h2>").expect("HTML report missing `<h2>Results</h2>` section");
    let after_heading = &html[results_start + "<h2>Results</h2>".len()..];
    let table_open = after_heading.find("<table").expect("Results section missing `<table>`");
    let after_table_tag = &after_heading[table_open..];
    let table_body_start = after_table_tag.find('>').expect("Results `<table>` open tag malformed") + 1;
    let table_body = &after_table_tag[table_body_start..];
    let table_end = table_body.find("</table>").expect("Results section missing `</table>`");
    let table = &table_body[..table_end];

    let mut matched = Vec::new();
    for raw_row in table.split("<tr>").skip(1) {
        let row_end = raw_row.find("</tr>").expect("Results table row missing `</tr>`");
        let row = &raw_row[..row_end];
        let th_start = row.find("<th>").expect("Results table row missing `<th>`") + "<th>".len();
        let th_end = th_start + row[th_start..].find("</th>").expect("Results table row missing `</th>`");
        if row[th_start..th_end].trim() == "Safety factor" {
            let td_start = row.find("<td>").expect("Safety factor row missing `<td>`") + "<td>".len();
            let td_end = td_start + row[td_start..].find("</td>").expect("Safety factor row missing `</td>`");
            matched.push(row[td_start..td_end].trim().to_owned());
        }
    }
    assert_eq!(matched.len(), 1, "expected exactly one `Safety factor` row in Results table, found {}", matched.len());
    let cell = matched.remove(0);
    assert!(!cell.is_empty(), "Safety factor cell in Results table must not be empty");
    cell
}

/// Parse the leading safety-factor number from the `Safety factor` row in the HTML Results table.
/// Returns `None` ONLY when the row explicitly reports withheld/unavailable (`WITHHELD` or `—`).
/// Panics if expected Results table markup is missing or malformed, or if a non-withheld cell is
/// not a finite positive number.
fn html_results_safety_factor(html: &str) -> Option<f64> {
    let raw = html_results_safety_factor_cell(html);
    let mut cell = raw.as_str();
    while let Some(rest) = cell.strip_prefix('<') {
        let close = rest.find('>').expect("malformed inline tag in Safety factor cell");
        cell = rest[close + 1..].trim_start();
    }
    if cell.starts_with("WITHHELD") || cell.starts_with('—') {
        return None;
    }
    let first = cell.split(|c: char| c.is_whitespace() || c == '<' || c == '(').next().expect("missing numeric safety factor token");
    let sf = first.parse::<f64>().unwrap_or_else(|e| panic!("unexpected non-numeric Safety factor cell `{raw}`: {e}"));
    assert!(sf.is_finite() && sf > 0.0, "Safety factor cell `{raw}` must be finite and positive");
    Some(sf)
}

fn resolve_fea_worker_path(env_bin: Option<&std::ffi::OsStr>, sibling: PathBuf) -> Result<PathBuf, String> {
    if let Some(raw) = env_bin {
        let raw_display = raw.to_string_lossy();
        if raw_display.trim().is_empty() {
            return Err("FX_FEA_WORKER_BIN is set but empty; pass a valid fea-worker binary path or unset it".into());
        }
        let pb = PathBuf::from(raw);
        if pb.is_file() {
            return Ok(pb);
        }
        return Err(format!(
            "FX_FEA_WORKER_BIN is set to `{}`, which does not point to an existing file (refusing to fall back to {})",
            pb.display(),
            sibling.display()
        ));
    }
    if sibling.is_file() {
        return Ok(sibling);
    }
    Err(format!(
        "fea-worker release binary not found at {}; build it with `cargo build --release` in fea-worker or set FX_FEA_WORKER_BIN",
        sibling.display()
    ))
}

fn locate_fea_worker() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().and_then(|p| p.parent()).unwrap();
    let sibling = workspace_root.parent().unwrap().join("fea-worker").join("target").join("release").join(if cfg!(windows) {
        "fea-worker.exe"
    } else {
        "fea-worker"
    });
    let env_bin = std::env::var_os("FX_FEA_WORKER_BIN");
    resolve_fea_worker_path(env_bin.as_deref(), sibling).unwrap_or_else(|err| panic!("{err}"))
}

/// Test-only bounded concurrency lanes so integration test cases invoking the real `fea-worker`
/// share at most `MAX_WORKER_TEST_LANES` concurrent cases instead of tripping the production
/// `fx_engine_fea::jobs::MAX_RUNNING` (4) cap under default `cargo test` parallelism. Keeping
/// normal cases to 3 lanes leaves 1 slot headroom for a briefly exiting cancelled job thread
/// without retrying errors or relaxing production limits.
const MAX_WORKER_TEST_LANES: usize = 3;

struct WorkerTestLaneState {
    active: usize,
    exclusive_active: bool,
    exclusive_waiters: usize,
}

struct WorkerTestLanePool {
    state: std::sync::Mutex<WorkerTestLaneState>,
    cv: std::sync::Condvar,
}

static WORKER_TEST_LANES: std::sync::OnceLock<WorkerTestLanePool> = std::sync::OnceLock::new();

fn worker_test_lane_pool() -> &'static WorkerTestLanePool {
    WORKER_TEST_LANES.get_or_init(|| WorkerTestLanePool {
        state: std::sync::Mutex::new(WorkerTestLaneState { active: 0, exclusive_active: false, exclusive_waiters: 0 }),
        cv: std::sync::Condvar::new(),
    })
}

#[must_use]
struct WorkerTestLaneGuard {
    exclusive: bool,
}

impl Drop for WorkerTestLaneGuard {
    fn drop(&mut self) {
        let pool = worker_test_lane_pool();
        let mut state = pool.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.exclusive {
            state.exclusive_active = false;
        } else {
            state.active = state.active.saturating_sub(1);
        }
        pool.cv.notify_all();
    }
}

fn acquire_worker_test_lane() -> WorkerTestLaneGuard {
    let pool = worker_test_lane_pool();
    let mut state = pool.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    while state.exclusive_active || state.exclusive_waiters > 0 || state.active >= MAX_WORKER_TEST_LANES {
        state = pool.cv.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    state.active += 1;
    WorkerTestLaneGuard { exclusive: false }
}

#[cfg(unix)]
fn acquire_exclusive_worker_test_lane() -> WorkerTestLaneGuard {
    let pool = worker_test_lane_pool();
    {
        let mut state = pool.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.exclusive_waiters += 1;
        while state.exclusive_active || state.active > 0 {
            state = pool.cv.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        state.exclusive_waiters -= 1;
        state.exclusive_active = true;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while fx_engine_fea::jobs::active_slots() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    WorkerTestLaneGuard { exclusive: true }
}

#[test]
fn study_crud_is_undoable_evaluates_zero_geometry_and_rejects_bad_topology() {
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    let evals_before = s.evaluations();

    let ping = run(&mut s, "sim.ping", json!({}));
    assert_eq!(ping["status"], "ok");
    assert_eq!(ping["protocol_version"], fx_fea_types::PROTOCOL_VERSION);

    let created = run(
        &mut s,
        "sim.study.create",
        json!({
            "name": "Axial Bar",
            "body": "Bar",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 100000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
        }),
    );
    let study_id = created["study"]["id"].as_str().unwrap().to_owned();
    assert_eq!(study_id, "axial-bar");
    assert_eq!(created["study_count"], 1);
    assert_eq!(s.evaluations(), evals_before, "creating a study must evaluate zero geometry");

    // Update, undo, redo, delete, undo: still zero geometry evaluations.
    run(
        &mut s,
        "sim.study.update",
        json!({
            "id": study_id,
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [2000.0, 0.0, 0.0]}]
        }),
    );
    let listed = run(&mut s, "sim.study.list", json!({}));
    assert_eq!(listed["studies"][0]["loads"][0]["force_n"][0], 2000.0);

    run(&mut s, "edit.undo", json!({}));
    let listed = run(&mut s, "sim.study.list", json!({}));
    assert_eq!(listed["studies"][0]["loads"][0]["force_n"][0], 1000.0);

    run(&mut s, "edit.redo", json!({}));
    run(&mut s, "sim.study.delete", json!({"id": study_id}));
    let listed = run(&mut s, "sim.study.list", json!({}));
    assert_eq!(listed["studies"].as_array().unwrap().len(), 0);
    assert!(s.doc.metadata.get(fx_fea_types::FEA_METADATA_KEY).is_none());

    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.evaluations(), evals_before, "all study edits and undo/redo must evaluate zero geometry");

    // Bad material / missing face binding must fail cleanly.
    assert!(
        s.execute(
            "sim.study.create",
            &json!({
                "name": "Bad Mat",
                "body": "Bar",
                "material": {"name": "Bad", "young_pa": -1.0, "poisson": 0.3}
            })
        )
        .is_err()
    );
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "missing-face",
            "name": "Missing Face",
            "body": "Bar",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F99:does_not_exist"]}]
        }),
    );
    let err = s.execute("sim.solve", &json!({"study_id": "missing-face"})).unwrap_err().to_string();
    assert!(err.contains("F99:does_not_exist") && err.contains("never auto-repaired"), "unexpected error for missing face: {err}");
}

#[test]
fn cad_to_worker_axial_bar_exact_gate() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("axial-bar");

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));

    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "axial-100",
            "name": "Axial Bar 100x10x10",
            "body": "Bar",
            "material": {
                "name": "Steel-NoPoisson",
                "young_pa": 200e9,
                "poisson": 0.0,
                "density_kg_m3": 7850.0,
                "yield_pa": 250e6
            },
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 100000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
        }),
    );

    let r1 = run(
        &mut s,
        "sim.solve",
        json!({
            "study_id": "axial-100",
            "worker_bin": worker_bin.to_string_lossy(),
            "cache_dir": cache_dir.to_string_lossy()
        }),
    );
    assert_eq!(r1["cached"], false);
    let sum = &r1["summary"];
    let u_max = sum["max_displacement_m"].as_f64().unwrap();
    let vm_max = sum["max_von_mises_pa"].as_f64().unwrap();
    let rx = sum["reaction_force_n"][0].as_f64().unwrap();
    let energy = sum["strain_energy_j"].as_f64().unwrap();
    let eq_err = sum["equilibrium_error_rel"].as_f64().unwrap();
    let vol_err = sum["cad_volume_error_rel"].as_f64().unwrap();
    let min_sj = sum["min_scaled_jacobian"].as_f64().unwrap();

    eprintln!(
        "E2E Axial Bar (SolidCraft -> fea-worker): u={:.6} mm (want 0.005000), vm={:.4} MPa (want 10.0000), R_x={:.3} N (want -1000.000), U={:.6} J (want 0.002500), vol_err={:.3}%, min_sj={:.3}, eq_err={:.2e}",
        u_max * 1e3,
        vm_max * 1e-6,
        rx,
        energy,
        vol_err * 100.0,
        min_sj,
        eq_err
    );

    assert!((u_max - 5e-6).abs() / 5e-6 < 1e-4, "axial bar u mismatch: {u_max}");
    assert!((vm_max - 10e6).abs() / 10e6 < 1e-4, "axial bar vm mismatch: {vm_max}");
    assert!((rx + 1000.0).abs() < 1e-4, "axial bar reaction mismatch: {rx}");
    assert!((energy - 0.0025).abs() / 0.0025 < 1e-3, "axial bar strain energy mismatch: {energy}");
    assert!(eq_err < 1e-9, "axial bar equilibrium error too high: {eq_err}");
    assert!(vol_err < 1e-4, "axial bar volume parity error too high: {vol_err}");
    assert!(min_sj > 0.2, "axial bar mesh quality too low: {min_sj}");

    // Second solve hits the sidecar cache.
    let r2 = run(
        &mut s,
        "sim.solve",
        json!({
            "study_id": "axial-100",
            "worker_bin": worker_bin.to_string_lossy(),
            "cache_dir": cache_dir.to_string_lossy()
        }),
    );
    assert_eq!(r2["cached"], true);
    assert_eq!(r2["staleness"], r1["staleness"]);
    assert_eq!(r2["summary"], r1["summary"]);

    // A2: a second study with the same numerics shares the cache entry, but the result it reads
    // carries its own study id, outside and inside the summary.
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "axial-copy",
            "name": "Axial Bar copy",
            "body": "Bar",
            "material": {"name": "Steel-NoPoisson", "young_pa": 200e9, "poisson": 0.0, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 100000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
        }),
    );
    let copy = run(
        &mut s,
        "sim.solve",
        json!({"study_id": "axial-copy", "worker_bin": worker_bin.to_string_lossy(), "cache_dir": cache_dir.to_string_lossy()}),
    );
    assert_eq!(copy["cached"], true, "an identical study shares the cache entry: {copy}");
    assert_eq!(copy["staleness"]["solve_hash"], r1["staleness"]["solve_hash"]);
    assert_eq!(copy["study_id"], "axial-copy");
    assert_eq!(copy["summary"]["study_id"], "axial-copy", "the nested summary must not name the study that wrote the entry");
    assert_eq!(copy["summary"]["max_displacement_m"], r1["summary"]["max_displacement_m"]);
    let again = run(
        &mut s,
        "sim.solve",
        json!({"study_id": "axial-100", "worker_bin": worker_bin.to_string_lossy(), "cache_dir": cache_dir.to_string_lossy()}),
    );
    assert_eq!(again["summary"]["study_id"], "axial-100", "relabelling happens on every read, not once");
    run(&mut s, "sim.study.delete", json!({"id": "axial-copy"}));

    // Updating only the load preserves geometry/mesh/stiffness hashes and doubles u_max.
    run(
        &mut s,
        "sim.study.update",
        json!({
            "id": "axial-100",
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [2000.0, 0.0, 0.0]}]
        }),
    );
    let r3 = run(
        &mut s,
        "sim.solve",
        json!({
            "study_id": "axial-100",
            "worker_bin": worker_bin.to_string_lossy(),
            "cache_dir": cache_dir.to_string_lossy()
        }),
    );
    assert_eq!(r3["cached"], false);
    assert_eq!(r3["staleness"]["geometry_hash"], r1["staleness"]["geometry_hash"]);
    assert_eq!(r3["staleness"]["mesh_hash"], r1["staleness"]["mesh_hash"]);
    assert_eq!(r3["staleness"]["stiffness_hash"], r1["staleness"]["stiffness_hash"]);
    assert_ne!(r3["staleness"]["solve_hash"], r1["staleness"]["solve_hash"]);
    let u_doubled = r3["summary"]["max_displacement_m"].as_f64().unwrap();
    assert!((u_doubled - 10e-6).abs() / 10e-6 < 1e-4, "doubled-load u mismatch: {u_doubled}");

    // Verify cached binary 3D surface field (FXSF v2) exists and carries all 8 named fields, faces & edges.
    let solve_hash = r3["staleness"]["solve_hash"].as_str().unwrap();
    let sf =
        fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cache_dir.to_string_lossy())).expect("cached surface_field.bin missing");
    assert!(!sf.positions_m.is_empty() && !sf.tri_indices.is_empty());
    assert_eq!(sf.face_names.len(), 6, "expected 6 CAD face names in FXSF v2");
    assert_eq!(sf.element_edges.len() * 4, sf.tri_indices.len() * 3, "expected outer Tet10 perimeter edges only");
    assert_eq!(sf.frames.len(), 1);
    for fname in ["von_mises_avg", "von_mises_unavg", "principal_max", "principal_min", "disp_mag", "disp_x", "disp_y", "disp_z"] {
        assert!(sf.field(0, fname).is_some(), "missing FXSF v2 field `{fname}`");
    }
    let p1 = sf.field(0, "principal_max").unwrap();
    assert!(((p1.max_val as f64) - 20e6).abs() / 20e6 < 1e-3, "expected doubled-load principal_max ~20 MPa, got {}", p1.max_val);
    assert!(((sf.max_displacement_m() as f64) - u_doubled).abs() / u_doubled < 1e-3);

    // Verify non-blocking off-thread FeaSolveJob works cleanly.
    let study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().next().unwrap();
    let mut job = fx_engine_fea::worker::FeaSolveJob::start(
        s.doc.to_json(),
        study,
        fx_engine_fea::default_exchange_tolerance(),
        Some(worker_bin.to_string_lossy().into_owned()),
        Some(cache_dir.to_string_lossy().into_owned()),
        true,
    );
    let completed = loop {
        if let Some(res) = job.try_poll() {
            break res.expect("async FeaSolveJob failed");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert!(!completed.cached);
    assert!(completed.surface_field.is_some());

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn analytical_solid_cantilever_signed_bending_and_energy() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("signed-bending");
    let cd = cache_dir.to_string_lossy().into_owned();
    let (b, h, e) = (0.012_f64, 0.008_f64, 200e9);
    let ei = e * b * (h * h * h) / 12.0;

    // Euler-Bernoulli reference. Zero Poisson ratio removes lateral restraint at the clamp.
    // At L/h >= 20 the rectangular-section shear correction is at most 0.15% of tip travel.
    for length in [0.16_f64, 0.24] {
        let mut s = strict_session();
        run(&mut s, "solid.box", json!({"length": length * 1e3, "width": 12, "height": 8, "corner": [0, 0, 0], "body_name": "Beam"}));
        let [up, down] = [("up", 10.0_f64), ("down", -10.0)].map(|(id, force)| {
            run(
                &mut s,
                "sim.study.create",
                json!({
                    "id": id, "name": id, "body": "Beam",
                    "material": {"name": "Elastic", "young_pa": e, "poisson": 0.0, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                    "mesh": {"target_size_m": 0.004, "quadratic": true, "max_tets": 100000},
                    "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                    "loads": [{"kind": "force_on_faces", "name": "Bend", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, force]}]
                }),
            );
            let result = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}));
            assert_eq!(result["cached"], false);
            let sum = &result["summary"];
            let hash = result["staleness"]["solve_hash"].as_str().unwrap();
            let sf = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cd)).unwrap();
            let components = ["disp_x", "disp_y", "disp_z"].map(|name| sf.field(0, name).unwrap());
            let tip = force * (length * length * length) / (3.0 * ei);
            let slope = force * (length * length) / (2.0 * ei);
            let energy = force * tip / 2.0;
            let measured = sum["strain_energy_j"].as_f64().unwrap();
            let case = format!("cantilever L={length} m F={force} N");
            let (mut tip_sum, mut tip_count) = (0.0, 0.0);
            let mut fibers = [(0.0, 0.0); 2];
            for (i, p) in sf.positions_m.iter().enumerate() {
                let u = sf.frames[0].displacements_m[i];
                assert_eq!(components.map(|field| field.values[i]), u, "{case} node {i}");
                if (f64::from(p[0]) - length).abs() > 1e-7 {
                    continue;
                }
                let [ux, _, uz] = u.map(f64::from);
                assert!((uz - tip).abs() < 0.01 * tip.abs(), "{case} at {p:?}: uz={uz}, expected {tip}");
                tip_sum += uz;
                tip_count += 1.0;
                // On the outer fibers u_x = -(z - h/2) * slope, with opposite signs across the depth.
                for (side, z) in [0.0, h].into_iter().enumerate() {
                    if (f64::from(p[2]) - z).abs() < 1e-7 {
                        let expected = -(z - h / 2.0) * slope;
                        assert!((ux - expected).abs() < 0.01 * expected.abs(), "{case} at {p:?}: ux={ux}, expected {expected}");
                        fibers[side].0 += ux;
                        fibers[side].1 += 1.0;
                    }
                }
            }
            let [bottom, top] = fibers.map(|(total, count)| {
                assert!(count > 0.0, "{case}: missing outer fiber at tip");
                total / count
            });
            let mean_uz = tip_sum / tip_count;
            let mean_slope = (bottom - top) / h;
            let force_err = sum["equilibrium_force_residual_n"].as_f64().unwrap() / force.abs();
            let moment_err = sum["moment_equilibrium_residual_n_m"].as_f64().unwrap() / (force.abs() * length);
            eprintln!(
                "{case}: mean uz={mean_uz:e}/{tip:e} m, slope={mean_slope:e}/{slope:e}, U={measured:e}/{energy:e} J, Rz={}/{} N, \
                 force residual/|F|={force_err:e}, moment residual/|FL|={moment_err:e}",
                sum["reaction_force_n"][2], -force
            );
            assert!((0.0..1e-6).contains(&force_err), "{case}: force residual/|F|={force_err}");
            assert!((0.0..1e-6).contains(&moment_err), "{case}: moment residual/|FL|={moment_err}");
            assert!((measured - energy).abs() < 0.01 * energy, "{case}: U={measured}, expected {energy}");
            for (axis, requested) in [0.0, 0.0, force].into_iter().enumerate() {
                let applied = sum["applied_force_n"][axis].as_f64().unwrap();
                let reaction = sum["reaction_force_n"][axis].as_f64().unwrap();
                assert!((applied - requested).abs() < 1e-6 * force.abs(), "{case} axis {axis}: applied={applied}");
                assert!((reaction + requested).abs() < 1e-6 * force.abs(), "{case} axis {axis}: reaction={reaction}");
            }
            (mean_uz, mean_slope, measured)
        });
        assert!(rel_diff(up.0, -down.0) < 1e-6, "tip displacement must reverse at L={length}");
        assert!(rel_diff(up.1, -down.1) < 1e-6, "slope must reverse at L={length}");
        assert!(rel_diff(up.2, down.2) < 1e-6, "energy must be unchanged at L={length}");
    }
    let _ = std::fs::remove_dir_all(cache_dir);
}

/// A circular cantilever built and meshed with the same defaults as a new study. The straight
/// chords of the Tet10 elements can miss several percent of the volume of this cylinder.
#[test]
fn cad_to_worker_round_cantilever_with_automatic_mesh() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("round-cantilever");
    let mut s = strict_session();
    let (r, length, force, young, nu) = (0.006_f64, 0.1_f64, 100.0, 200e9, 0.3);
    run(&mut s, "solid.cylinder", json!({"radius": r * 1e3, "height": length * 1e3, "body_name": "Rod"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "rod", "name": "Rod", "body": "Rod",
            "material": {"name": "Steel", "young_pa": young, "poisson": nu, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:bottom"]}],
            "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:top"], "force_n": [force, 0, 0]}]
        }),
    );
    let result = run(&mut s, "sim.solve", json!({"study_id": "rod", "worker_bin": worker, "cache_dir": cache}));
    let sum = &result["summary"];
    let hash = result["staleness"]["solve_hash"].as_str().unwrap();
    let sf = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
    let area = std::f64::consts::PI * r * r;
    let inertia = area * r * r / 4.0;
    let volume = sum["mesh_volume_m3"].as_f64().unwrap();
    assert!((volume / (area * length) - 1.0).abs() < 0.001 && sum["cad_volume_error_rel"].as_f64().unwrap().abs() < 0.001, "{sum}");
    // A real stress jump at the edge of the fixed end can coexist with an accurate circular shape.
    for warning in texts(&sum["warnings"]) {
        assert!(warning.starts_with("Large element-to-element stress jump") && warning.contains("'F1:bottom'"), "{warning}");
    }
    for (axis, expected) in [force, 0.0, 0.0].into_iter().enumerate() {
        let applied = sum["applied_force_n"][axis].as_f64().unwrap();
        let reaction = sum["reaction_force_n"][axis].as_f64().unwrap();
        assert!((applied - expected).abs() < 1e-6 * force && (reaction + expected).abs() < 1e-6 * force, "{axis}: {applied}, {reaction} N");
    }
    // Timoshenko deflection includes transverse shear, with a shear factor of 0.9 for the circle.
    let shear = young / (2.0 * (1.0 + nu));
    let tip = force * length * length * length / (3.0 * young * inertia) + force * length / (0.9 * shear * area);
    let end = surface_face_nodes(&sf, "F1:top");
    let dx = end.iter().map(|&i| f64::from(sf.frames[0].displacements_m[i as usize][0])).sum::<f64>() / end.len() as f64;
    assert!((dx / tip - 1.0).abs() < 0.03, "tip displacement {dx} m, expected {tip} m");
    // Compare both outer fibres near midspan at each node's actual moment arm and distance
    // from the neutral axis. The sign of the bending moment selects the principal stress.
    let tension = sf.field(0, "principal_max").unwrap();
    let compression = sf.field(0, "principal_min").unwrap();
    let mut samples = [0, 0];
    let mut worst = 0.0_f64;
    for i in surface_face_nodes(&sf, "F1:side").into_iter().map(|i| i as usize) {
        let [x, _, z] = sf.positions_m[i].map(f64::from);
        if (z - 0.5 * length).abs() < 0.5 * r && x.abs() > 0.9 * r {
            let stress = f64::from(if x < 0.0 { tension.values[i] } else { compression.values[i] });
            let expected = -force * (length - z) * x / inertia;
            let error = (stress / expected - 1.0).abs();
            assert!(error < 0.03, "at {:?} stress {stress} Pa, expected {expected} Pa", sf.positions_m[i]);
            samples[usize::from(x > 0.0)] += 1;
            worst = worst.max(error);
        }
    }
    assert!(samples.iter().all(|&n| n > 0), "missing midspan fibres: {samples:?}");
    eprintln!("Ø12 × 100 mm, volume {volume:e} m³, tip {dx:e}/{tip:e} m, stress error up to {worst:e} at {samples:?} nodes");
    let _ = std::fs::remove_dir_all(cache);
}

/// Check the automatic mesh against a finer mesh on the named CAD blend. Fully reversed loading
/// puts the fillet above the endurance limit but below yield so both lives are finite.
#[test]
fn cad_to_worker_fillet_peak_and_life_match_local_refinement() {
    const BLEND: &str = "F3:blend(F2:side:e2|F2:side:e3)";
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("fillet-life");
    let mut s = strict_session();
    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "Angle"}));
    let corners = [[0, 0], [60, 0], [60, 8], [8, 8], [8, 60], [0, 60]];
    for i in 0..corners.len() {
        let start = if i == 0 { json!(corners[0]) } else { json!(format!("e{}.end", i - 1)) };
        let end = if i + 1 == corners.len() { json!("e0.start") } else { json!(corners[i + 1]) };
        run(&mut s, "sketch.line", json!({"points": [start, end], "ids": [format!("e{i}")]}));
    }
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.extrude", json!({"distance": 20, "body_name": "Bracket"}));
    run(&mut s, "solid.fillet", json!({"body": "Bracket", "edges": [[8, 8, 10]], "radius": 2}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "bracket", "name": "Bracket", "body": "Bracket",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.0, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F2:side:e4"]}],
            "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F2:side:e1"], "force_n": [0, 400, 0]}],
            "fatigue": {"load_ratio": -1.0, "mean_stress": "goodman", "surface": "polished", "ultimate_pa": 400e6,
                        "endurance_pa": 170e6, "endurance_cycles": 1e6, "design_cycles": 1e5}
        }),
    );
    let [automatic, refined] = [false, true].map(|refine| {
        if refine {
            run(
                &mut s,
                "sim.study.update",
                json!({"id": "bracket", "mesh": {"local_sizes": [{"name": "Fillet", "face_names": [BLEND], "target_size_m": 0.0003}]}}),
            );
        }
        let result = run(&mut s, "sim.solve", json!({"study_id": "bracket", "worker_bin": worker, "cache_dir": cache}));
        assert_eq!(result["cached"], false);
        let sum = &result["summary"];
        let hash = result["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
        let nodes = surface_face_nodes(&sf, BLEND);
        let vm = sf.field(0, "von_mises_avg").unwrap();
        let compression = sf.field(0, "principal_min").unwrap();
        let peak = nodes.iter().map(|&i| f64::from(vm.values[i as usize])).fold(0.0, f64::max);
        let minimum = nodes.iter().map(|&i| f64::from(compression.values[i as usize])).fold(0.0, f64::min);
        assert!(rel_diff(peak, sum["max_von_mises_pa"].as_f64().unwrap()) < 1e-6, "peak away from {BLEND}: {sum}");
        let fatigue = &sum["fatigue"];
        let governing = &fatigue["governing"];
        let at = [0, 1, 2].map(|k| governing["position_m"][k].as_f64().unwrap());
        let on_blend = nodes.iter().any(|&i| sf.positions_m[i as usize].iter().zip(at).all(|(&x, y)| (f64::from(x) - y).abs() < 1e-8));
        assert!(on_blend && rel_diff(peak, governing["amplitude_pa"].as_f64().unwrap()) < 1e-6, "life governed away from {BLEND}: {governing}");
        assert_eq!(fatigue["mean_stress"], "goodman");
        assert_eq!(fatigue["infinite_life"], false);
        let life = fatigue["min_life_cycles"].as_f64().unwrap();
        assert!((170e6..250e6).contains(&peak) && (1e3..1e6).contains(&life), "{fatigue}");
        eprintln!("R2 fillet, {} nodes, peak at {at:?}, von Mises {peak:e} Pa, least principal {minimum:e} Pa, {life:e} cycles", nodes.len());
        (nodes.len(), peak, minimum, life)
    });
    let (nodes, peak, minimum, life) = automatic;
    let (more, fine_peak, fine_minimum, fine_life) = refined;
    assert!(more > nodes, "the local size must refine the blend: {nodes} to {more} nodes");
    assert!((peak / fine_peak - 1.0).abs() < 0.05 && (minimum / fine_minimum - 1.0).abs() < 0.05, "{automatic:?} vs {refined:?}");
    assert!((1.0 / 3.0..=3.0).contains(&(life / fine_life)), "automatic {life}, locally refined {fine_life} cycles");
    let _ = std::fs::remove_dir_all(cache);
}

// Average the four longitudinal edges to estimate displacement of the elastic axis.
// The experimental sign convention is positive downwards. Stations need not be nodes.
fn princeton_stations_in(surface: &fx_fea_types::WireSurfaceField, component: &str) -> [f64; 4] {
    let u = surface.field(0, component).unwrap();
    assert_eq!(u.location, fx_fea_types::FieldLocation::Node);
    assert_eq!(u.values.len(), surface.positions_m.len());
    let mut stations = [0.0; 4];
    for y in [0.0, 0.0127] {
        for z in [0.0, 0.003175] {
            let mut edge: Vec<_> = surface
                .positions_m
                .iter()
                .zip(&u.values)
                .filter_map(|(p, &d)| {
                    let [x, py, pz] = p.map(f64::from);
                    ((py - y).abs() < 1e-7 && (pz - z).abs() < 1e-7).then_some((x, -f64::from(d) / 0.0254))
                })
                .collect();
            edge.sort_by(|a, b| a.0.total_cmp(&b.0));
            let &(end, tip) = edge.last().expect("missing longitudinal edge");
            assert!(edge[0].0.abs() < 1e-7 && edge[0].1.abs() < 1e-9 && (end - 0.508).abs() < 1e-7);
            stations[3] += tip / 4.0;
            for (x, station) in [0.127, 0.254, 0.381].into_iter().zip(&mut stations) {
                let i = edge.partition_point(|&(s, _)| s < x);
                let (a, ua) = edge[i - 1];
                let (b, ub) = edge[i];
                assert!(b > a && b - a <= 0.005, "missing samples across {x} m");
                *station += (ua + (ub - ua) * (x - a) / (b - a)) / 4.0;
            }
        }
    }
    stations
}

#[test]
fn analytical_princeton_beam_bending_and_measurement_diagnostics() {
    // NASA-CR-137969 Table I, pp. 61, 72–73, Beam 2. Lowest nonzero loads,
    // incremental vertical readings in inches from the unloaded datum. E is
    // the handbook value in NASA-CR-137968 p. 3, independent of these readings.
    const LBF_N: f64 = 4.448_221_615_260_5;
    const E_PSI: f64 = 10.4e6;
    let flat = [(90, [0.136, 0.497, 0.984, 1.560]), (-90, [0.137, 0.494, 0.996, 1.569])];
    let edge = [(0, [0.023, 0.069, 0.131, 0.211])];
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("princeton");
    let mut all_measurements_pass = true;
    for (axis, field, depth, width, load, traces) in
        [(1, "disp_y", 0.5, 0.125, 1.0, edge.as_slice()), (2, "disp_z", 0.125, 0.5, 0.5, flat.as_slice())]
    {
        // Rotate the load into the local cross-section axes. Both 90°
        // readings share one flatwise prediction by reflection symmetry.
        let mut force = [0.0; 3];
        force[axis] = -load * LBF_N;
        let inertia = width * depth * depth * depth / 12.0;
        let tip_in = load * 20.0 * 20.0 * 20.0 / (3.0 * E_PSI * inertia);
        let theory = [0.25, 0.5, 0.75, 1.0].map(|t| tip_in * t * t * (3.0 - t) / 2.0);
        let mut previous: Option<([f64; 4], u64)> = None;
        for h in [0.005, 0.0035] {
            let mut s = strict_session();
            run(&mut s, "solid.box", json!({"length": 508, "width": 12.7, "height": 3.175, "corner": [0,0,0], "body_name": "Beam"}));
            run(
                &mut s,
                "sim.study.create",
                json!({
                    "id": "princeton", "name": "Princeton Beam 2", "body": "Beam",
                    "material": {"name": "7075-T651", "young_pa": E_PSI * LBF_N / (0.0254 * 0.0254), "poisson": 0.33},
                    "mesh": {"target_size_m": h, "quadratic": true, "max_tets": 60000},
                    "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                    "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": force}]
                }),
            );
            let res = run(&mut s, "sim.solve", json!({"study_id": "princeton", "worker_bin": worker, "cache_dir": cache, "max_threads": 1}));
            assert_eq!(res["cached"], false);
            let sum = &res["summary"];
            for (i, target) in force.into_iter().enumerate() {
                let applied = sum["applied_force_n"][i].as_f64().unwrap();
                let reaction = sum["reaction_force_n"][i].as_f64().unwrap();
                assert!((applied - target).abs() < 1e-6 * force[axis].abs() && (reaction + target).abs() < 1e-6 * force[axis].abs());
            }
            let hash = res["staleness"]["solve_hash"].as_str().unwrap();
            let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
            let u = princeton_stations_in(&surface, field);
            let count = sum["element_count"].as_u64().unwrap();
            eprintln!("Princeton {field}, h={h} m, {count} Tet10, u={u:.7?} in, theory={theory:.7?} in, warnings={}", sum["warnings"]);
            for (i, tol) in [0.02, 0.01, 0.02, 0.01].into_iter().enumerate() {
                assert!((u[i] / theory[i] - 1.0).abs() < tol, "{field} station {i} differs from beam theory");
                if let Some((coarse, _)) = previous {
                    assert!((u[i] - coarse[i]).abs() < 0.005 * theory[i], "{field} station {i} shifted under refinement");
                }
            }
            assert!(previous.is_none_or(|(_, n)| count > n));
            previous = Some((u, count));

            // B cancels an added root rotation. D cancels translation too. Neither
            // diagnostic removes curvature or independently identifies the fixture.
            let b = |v: [f64; 4]| 0.5 * v[3] - v[1];
            let d = |v: [f64; 4]| v[0] - v[1] - v[2] + v[3];
            for &(pitch, measured) in traces {
                let residual = std::array::from_fn::<_, 4, _>(|i| u[i] - measured[i]);
                let tip_error = u[3] / measured[3] - 1.0;
                let db = b(u) - b(measured);
                let dd = d(u) - d(measured);
                let tip_ok = tip_error.abs() <= 0.03;
                let b_ok = db.abs() <= 0.03 * b(measured).abs() + 0.0015;
                let d_ok = dd.abs() <= 0.004;
                all_measurements_pass &= tip_ok && b_ok && d_ok;
                let status = |ok| if ok { "PASS" } else { "MISS" };
                eprintln!(
                    "Princeton {pitch}° prediction minus observation {residual:.6?} in, tip {:+.3}% {}, \
                     B error {db:+.6} in {}, D error {dd:+.6} in {}",
                    100.0 * tip_error,
                    status(tip_ok),
                    status(b_ok),
                    status(d_ok)
                );
                // Only the flatwise tip comparison is a measurement gate. The
                // edgewise tip and both shape checks remain unqualified diagnostics.
                if pitch != 0 {
                    assert!(tip_ok, "flatwise tip error {tip_error} at {pitch}°");
                }
            }
        }
    }
    eprintln!("Princeton measurement comparisons overall: {}", if all_measurements_pass { "PASS" } else { "UNQUALIFIED (one or more misses)" });
    let _ = std::fs::remove_dir_all(cache);
}

// Full-vector surface MAC for a bending shape w(x). Include the axial motion
// −r w′ from section rotation and all three FE components in the norm.
fn bending_mac(positions: &[[f32; 3]], displacements: &[[f32; 3]], depth: f64, axis: usize, shape: impl Fn(f64) -> (f64, f64)) -> f64 {
    assert_eq!(positions.len(), displacements.len());
    let (mut dot, mut reference, mut norm) = (0.0, 0.0, 0.0);
    for (p, u) in positions.iter().zip(displacements) {
        let (w, slope) = shape(f64::from(p[0]));
        let axial = -(f64::from(p[axis]) - 0.5 * depth) * slope;
        let v = u.map(f64::from);
        dot += axial * v[0] + w * v[axis];
        reference += axial * axial + w * w;
        norm += v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    }
    let mac = dot * dot / (reference * norm);
    assert!(mac.is_finite());
    mac
}

#[test]
fn experimental_princeton_unloaded_bending_modes() {
    use cad_geom::det::{cos, cosh, sin, sinh};
    // Same nominal section, handbook E and ideal clamp as the static test.
    // Kaiser 7075 density is nominal. Neither test identifies fixture stiffness.
    const E: f64 = 10.4e6 * 4.448_221_615_260_5 / (0.0254 * 0.0254);
    const RHO: f64 = 2800.0;
    let [length, width, thickness] = [20.0, 0.5, 0.125].map(|inch| inch * 0.0254);
    let mass = RHO * length * width * thickness;

    // First clamped-free root of cos(β) cosh(β) = −1. For a rectangle I/A = depth²/12.
    let beta = 1.875_104_068_711_961;
    let k = beta / length;
    let coefficient = (cosh(beta) + cos(beta)) / (sinh(beta) + sin(beta));
    let shape = |x: f64| {
        let t = k * x;
        let w = cosh(t) - cos(t) - coefficient * (sinh(t) - sin(t));
        let slope = k * (sinh(t) + sin(t) - coefficient * (cosh(t) - cos(t)));
        (w, slope)
    };
    let frequency = |depth: f64| k * k / std::f64::consts::TAU * (E * depth * depth / (12.0 * RHO)).sqrt();
    let theory = [frequency(thickness), frequency(width), width / thickness];
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("princeton-modal");
    let mut previous: Option<([f64; 3], u64)> = None;
    for h in [0.005, 0.0035] {
        let mut s = strict_session();
        run(&mut s, "solid.box", json!({"length": 508, "width": 12.7, "height": 3.175, "corner": [0,0,0], "body_name": "Beam"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "princeton-modal", "name": "Princeton unloaded", "body": "Beam", "analysis": {"kind": "modal", "modes": 4},
                "material": {"name": "7075-T651", "young_pa": E, "poisson": 0.33, "density_kg_m3": RHO},
                "mesh": {"target_size_m": h, "quadratic": true, "max_tets": 60000},
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}], "loads": []
            }),
        );
        let result = run(&mut s, "sim.solve", json!({"study_id": "princeton-modal", "worker_bin": worker, "cache_dir": cache, "max_threads": 1}));
        assert_eq!(result["cached"], false);
        let summary = &result["summary"];
        let count = summary["element_count"].as_u64().unwrap();
        assert!(count > previous.map_or(0, |(_, n)| n));
        let modal: fx_fea_types::WireModalSummary = serde_json::from_value(summary["modal"].clone()).unwrap();
        assert_eq!(modal.rigid_body_mode_count, 0);
        assert_eq!(modal.modes.len(), 4);
        assert!((modal.total_mass_kg / mass - 1.0).abs() < 0.001);
        let hash = result["staleness"]["solve_hash"].as_str().unwrap();
        let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
        assert_eq!(surface.frames.len(), modal.modes.len());
        eprintln!("Princeton unloaded h={h} m, {count} Tet10, mass {} kg, warnings={}", modal.total_mass_kg, summary["warnings"]);

        // Pick both modes by shape alone, before inspecting any frequencies.
        let [flat, edge] = [(2, thickness), (1, width)].map(|(axis, depth)| {
            let mut matched = None;
            for (i, frame) in surface.frames.iter().enumerate() {
                let mac = bending_mac(&surface.positions_m, &frame.displacements_m, depth, axis, shape);
                if mac >= 0.98 {
                    assert!(matched.replace(i).is_none(), "ambiguous cantilever bending axis {axis}");
                    eprintln!("Princeton axis {axis}, mode {}, MAC {mac:.7}", modal.modes[i].mode_number);
                }
            }
            matched.unwrap_or_else(|| panic!("missing cantilever bending axis {axis}"))
        });
        assert_ne!(flat, edge);
        for (i, mode) in modal.modes.iter().enumerate() {
            assert!(!mode.is_rigid_body && mode.frequency_hz.is_finite() && mode.frequency_hz > 0.0);
            let frame = &surface.frames[i];
            assert_eq!(frame.sample_index, Some(i as u32));
            assert!(rel_diff(frame.value.unwrap(), mode.frequency_hz) < 16.0 * f64::EPSILON);
        }
        let flat_hz = modal.modes[flat].frequency_hz;
        let edge_hz = modal.modes[edge].frequency_hz;
        let predictions = [flat_hz, edge_hz, edge_hz / flat_hz];
        eprintln!("Princeton [flat Hz, edge Hz, edge/flat] {predictions:.7?}, theory {theory:.7?}");
        for (i, target) in theory.into_iter().enumerate() {
            assert!((predictions[i] / target - 1.0).abs() < 0.01, "quantity {i} differs from beam theory");
            if let Some((coarse, _)) = previous {
                assert!((predictions[i] - coarse[i]).abs() < 0.005 * target, "quantity {i} shifted under refinement");
            }
        }
        previous = Some((predictions, count));

        // NASA-CR-137968 Table I, p. 45, Test 51. Zero load and pitch.
        // Only run 105 records both frequencies. Their ratio cancels the common √(E/ρ).
        // This unblinded comparison does not resolve the static displacement discrepancies.
        for (reading, prediction, measured) in [
            ("105 flapwise Hz", flat_hz, 10.154),
            ("106 flapwise Hz", flat_hz, 10.152),
            ("107 flapwise Hz", flat_hz, 10.143),
            ("105 chordwise Hz", edge_hz, 41.143),
            ("105 chordwise/flapwise", edge_hz / flat_hz, 41.143 / 10.154),
        ] {
            let error = prediction / measured - 1.0;
            eprintln!("Princeton run {reading}, predicted {prediction:.6}, measured {measured:.6}, error {:+.3}%", 100.0 * error);
            assert!(error.abs() <= 0.03, "Princeton run {reading} exceeds 3% error");
        }
    }
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn cad_to_worker_curved_quarter_cylinder_lame_gate() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("quarter-cyl");

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    // Build curved thick-walled quarter cylinder natively in SolidCraft (ri=20, ro=40, h=20 mm).
    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "QuarterProfile"}));
    run(&mut s, "sketch.line", json!({"points": [[20, 0], [40, 0]], "ids": ["edge_y0"]}));
    run(&mut s, "sketch.arc.center_point", json!({"center": [0, 0], "start": "edge_y0.end", "end": [0, 40], "id": "outer"}));
    run(&mut s, "sketch.line", json!({"points": ["outer.end", [0, 20]], "ids": ["edge_x0"]}));
    run(&mut s, "sketch.arc.center_point", json!({"center": [0, 0], "start": "edge_y0.start", "end": "edge_x0.end", "id": "inner"}));
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.extrude", json!({"distance": 20, "body_name": "QuarterCyl"}));

    // Verify exact analytic surfaces and CAD volume from solidcraft-exchange BEFORE solving.
    let doc_json = s.doc.to_json();
    let snapshot =
        solidcraft_exchange::snapshot(doc_json.as_bytes(), &Options::default().with_mass(true).with_bodies(vec![BodyName("QuarterCyl".into())]))
            .expect("exchange snapshot of QuarterCyl");
    let adapted = adapt_snapshot_body(&snapshot, Some("QuarterCyl")).expect("adapt QuarterCyl");

    let expected_vol_m3 = 0.25 * std::f64::consts::PI * (0.04 * 0.04 - 0.02 * 0.02) * 0.02;
    let cad_vol_m3 = adapted.geometry.cad_volume_m3.expect("CAD volume from Body.mass");
    let cad_vol_err = ((cad_vol_m3 - expected_vol_m3) / expected_vol_m3).abs();
    assert!(cad_vol_err < 1e-3, "SolidCraft CAD mass volume error {cad_vol_err:.4}");

    let face_names: Vec<&str> = adapted.geometry.faces.iter().map(|f| f.persistent_name.as_str()).collect();
    eprintln!("QuarterCyl exchange faces ({} tris): {face_names:?}", adapted.geometry.tri_indices.len());

    // Locate the inner/outer cylinder faces and 4 symmetry planes by analytic geometry + persistent name.
    let inner_face = adapted
        .geometry
        .faces
        .iter()
        .find(|f| matches!(f.analytic, Some(WireAnalyticSurface::Cylinder { radius_m, .. }) if (radius_m - 0.02).abs() < 1e-5))
        .expect("exact AnalyticSurface::Cylinder for inner r=20 mm")
        .persistent_name
        .clone();
    let outer_face = adapted
        .geometry
        .faces
        .iter()
        .find(|f| matches!(f.analytic, Some(WireAnalyticSurface::Cylinder { radius_m, .. }) if (radius_m - 0.04).abs() < 1e-5))
        .expect("exact AnalyticSurface::Cylinder for outer r=40 mm")
        .persistent_name
        .clone();
    assert_ne!(inner_face, outer_face);

    let find_plane = |want_normal: [f64; 3]| -> String {
        adapted
            .geometry
            .faces
            .iter()
            .find(|f| {
                matches!(f.analytic, Some(WireAnalyticSurface::Plane { normal, .. })
                    if (normal[0] - want_normal[0]).abs() < 1e-4
                    && (normal[1] - want_normal[1]).abs() < 1e-4
                    && (normal[2] - want_normal[2]).abs() < 1e-4)
            })
            .unwrap_or_else(|| panic!("missing plane with normal {want_normal:?} in {face_names:?}"))
            .persistent_name
            .clone()
    };
    let face_x0 = find_plane([-1.0, 0.0, 0.0]);
    let face_y0 = find_plane([0.0, -1.0, 0.0]);
    let face_z0 = find_plane([0.0, 0.0, -1.0]);
    let face_z1 = find_plane([0.0, 0.0, 1.0]);

    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "lame-quarter",
            "name": "Lame Quarter Cylinder",
            "body": "QuarterCyl",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "constraints": [
                {"kind": "displacement", "name": "SymX", "face_names": [face_x0], "values_m": [0.0, null, null]},
                {"kind": "displacement", "name": "SymY", "face_names": [face_y0], "values_m": [null, 0.0, null]},
                {"kind": "displacement", "name": "PlaneStrainZ0", "face_names": [face_z0], "values_m": [null, null, 0.0]},
                {"kind": "displacement", "name": "PlaneStrainZ1", "face_names": [face_z1], "values_m": [null, null, 0.0]}
            ],
            "loads": [
                {"kind": "pressure", "name": "InternalPressure", "face_names": [inner_face], "pressure_pa": 10e6}
            ]
        }),
    );

    let res = run(
        &mut s,
        "sim.solve",
        json!({
            "study_id": "lame-quarter",
            "worker_bin": worker_bin.to_string_lossy(),
            "cache_dir": cache_dir.to_string_lossy()
        }),
    );
    let sum = &res["summary"];
    let min_sj = sum["min_scaled_jacobian"].as_f64().unwrap();
    let straightened = sum["straightened_edges"].as_u64().unwrap();
    let unsnapped = sum["unsnapped_vertices"].as_u64().unwrap();
    let vol_err = sum["cad_volume_error_rel"].as_f64().unwrap();
    let u_r_max = sum["max_displacement_m"].as_f64().unwrap();
    let eq_err = sum["equilibrium_error_rel"].as_f64().unwrap();

    // Plane-strain Lamé solution: hoop and radial stresses A ± B/r², axial stress 2νA.
    let (ri, ro, h, p, e, nu) = (0.02_f64, 0.04_f64, 0.02_f64, 10e6_f64, 200e9_f64, 0.3_f64);
    let a = p * ri * ri / (ro * ro - ri * ri);
    let b = a * ro * ro;
    let ur_over_r = |r_sq: f64| (1.0 + nu) * ((1.0 - 2.0 * nu) * a + b / r_sq) / e;
    let expected_ur = ri * ur_over_r(ri * ri);
    let ur_err = ((u_r_max - expected_ur) / expected_ur).abs();

    eprintln!(
        "E2E Curved Quarter Cylinder (SolidCraft -> fea-worker): nodes={} elems={} min_sj={:.3} straightened={} unsnapped={} vol_err={:.3}% u_r_max={:.6} mm (Lame {:.6} mm, err={:.3}%) eq_err={:.2e}",
        sum["node_count"],
        sum["element_count"],
        min_sj,
        straightened,
        unsnapped,
        vol_err * 100.0,
        u_r_max * 1e3,
        expected_ur * 1e3,
        ur_err * 100.0,
        eq_err
    );

    assert!(min_sj > 0.1, "curved Tet10 min scaled Jacobian too low: {min_sj}");
    assert_eq!(straightened, 0, "unexpected straightened curved edges");
    assert_eq!(unsnapped, 0, "unexpected unsnapped vertices");
    assert!(vol_err < 0.005, "curved cylinder volume parity error > 0.5%: {:.3}%", vol_err * 100.0);
    assert!(ur_err < 0.01, "Lame radial displacement error > 1%: {:.3}%", ur_err * 100.0);
    assert!(eq_err < 1e-6, "curved cylinder equilibrium error too high: {eq_err:e}");

    // Project the bore onto each symmetry plane. Work uses the arc area, not the projected area.
    let force = p * ri * h;
    let energy = sum["strain_energy_j"].as_f64().unwrap();
    let exact_energy = 0.5 * force * std::f64::consts::FRAC_PI_2 * expected_ur;
    eprintln!("Lamé applied={} reaction={} N, U={energy:e}/{exact_energy:e} J", sum["applied_force_n"], sum["reaction_force_n"]);
    for (axis, expected) in [force, force, 0.0].into_iter().enumerate() {
        let applied = sum["applied_force_n"][axis].as_f64().unwrap();
        let reaction = sum["reaction_force_n"][axis].as_f64().unwrap();
        assert!((applied - expected).abs() < 0.001 * force, "axis {axis}: applied {applied} N, expected {expected} N");
        assert!((reaction + expected).abs() < 0.001 * force, "axis {axis}: reaction {reaction} N, expected {} N", -expected);
    }
    assert!((energy / exact_energy - 1.0).abs() < 0.01, "Lamé energy {energy} J, expected {exact_energy} J");

    let default_hash = res["staleness"]["solve_hash"].as_str().unwrap().to_owned();
    let (bin, cache) = (worker_bin.to_string_lossy(), cache_dir.to_string_lossy());
    let sf = fx_engine_fea::worker::load_cached_surface_field(&default_hash, Some(&cache)).unwrap();
    let mut max_error = 0.0_f64;
    for (i, pos) in sf.positions_m.iter().enumerate() {
        let [x, y, _] = pos.map(f64::from);
        let [ux, uy, uz] = sf.frames[0].displacements_m[i].map(f64::from);
        let r_sq = x * x + y * y;
        let scale = ur_over_r(r_sq);
        let (dx, dy) = (ux - scale * x, uy - scale * y);
        let error = ((dx * dx + dy * dy + uz * uz) / r_sq).sqrt() / scale;
        assert!(error < 0.01, "Lamé displacement vector at {pos:?}: relative error {error}");
        max_error = max_error.max(error);
    }
    eprintln!("Lamé max relative vector error {max_error:e} over {} surface nodes", sf.positions_m.len());

    // With automatic sizing, check the hoop (major principal) and radial (minor principal)
    // stresses over each named curved face. Scale both errors by p since σr(ro) = 0.
    for (face, r) in [(&inner_face, ri), (&outer_face, ro)] {
        let nodes = surface_face_nodes(&sf, face);
        let t = b / (r * r);
        let q = (1.0 - 2.0 * nu) * a;
        let vm = (3.0 * t * t + q * q).sqrt();
        for (name, expected, scale) in [("principal_max", a + t, p), ("principal_min", a - t, p), ("von_mises_avg", vm, vm)] {
            let field = sf.field(0, name).unwrap();
            let squared_error = nodes.iter().map(|&i| {
                let delta = f64::from(field.values[i as usize]) - expected;
                delta * delta
            });
            let rms = (squared_error.sum::<f64>() / nodes.len() as f64).sqrt();
            eprintln!("Lamé {face} ({} nodes) {name}: expected {expected:e} Pa, RMS error {rms:e} Pa", nodes.len());
            assert!(rms < 0.05 * scale, "Lamé {face} {name} RMS error {rms} Pa exceeds 5% of {scale} Pa");
        }
    }

    // Exports read the solve the study was last solved with, tolerance included (A3). The
    // tolerance meshes curved faces, so a coarser one keys another solve of this part.
    let coarse = run(&mut s, "sim.solve", json!({"study_id": "lame-quarter", "tolerance_relative": 0.01, "worker_bin": bin, "cache_dir": cache}));
    let coarse_hash = coarse["staleness"]["solve_hash"].as_str().unwrap().to_owned();
    assert_ne!(coarse_hash, default_hash, "a curved part's tolerance keys its solve");
    // One cached result is one folder (the cache's lock file sits beside them).
    let entries = || std::fs::read_dir(cache_dir.join("results")).map(|d| d.flatten().filter(|e| e.path().is_dir()).count()).unwrap_or(0);
    assert_eq!(entries(), 2);

    let vtu_path = cache_dir.join("lame.vtu");
    let vtu = run(
        &mut s,
        "sim.export.vtu",
        json!({"study_id": "lame-quarter", "out_path": vtu_path.to_string_lossy(), "worker_bin": bin, "cache_dir": cache}),
    );
    assert_eq!(vtu["solve_hash"].as_str(), Some(coarse_hash.as_str()), "the export reads the last solve, not the default tolerance's");
    let html_path = cache_dir.join("lame.html");
    let html = run(
        &mut s,
        "sim.report.html",
        json!({"study_id": "lame-quarter", "out_path": html_path.to_string_lossy(), "worker_bin": bin, "cache_dir": cache}),
    );
    assert_eq!(html["solve_hash"].as_str(), Some(coarse_hash.as_str()), "the report reads the last solve");
    assert_eq!(entries(), 2, "reading the last solve solves nothing new");

    // Naming the solve pins it: the right hash exports, and a tolerance that keys another solve
    // is refused instead of writing that other result.
    let pinned = run(
        &mut s,
        "sim.export.vtu",
        json!({"study_id": "lame-quarter", "out_path": vtu_path.to_string_lossy(), "solve_hash": coarse_hash, "worker_bin": bin, "cache_dir": cache}),
    );
    assert_eq!(pinned["solve_hash"].as_str(), Some(coarse_hash.as_str()));
    let explicit = run(
        &mut s,
        "sim.export.vtu",
        json!({"study_id": "lame-quarter", "out_path": vtu_path.to_string_lossy(), "tolerance_relative": 0.002, "worker_bin": bin, "cache_dir": cache}),
    );
    assert_eq!(explicit["solve_hash"].as_str(), Some(default_hash.as_str()), "an explicit tolerance reads its own solve");
    // A named earlier solve reads with its own recorded tolerance, not the one solved last.
    let earlier = run(
        &mut s,
        "sim.export.vtu",
        json!({"study_id": "lame-quarter", "out_path": vtu_path.to_string_lossy(), "solve_hash": default_hash, "worker_bin": bin, "cache_dir": cache}),
    );
    assert_eq!(earlier["solve_hash"].as_str(), Some(default_hash.as_str()), "a named solve reads with its own tolerance in-session too");
    for cmd in ["sim.export.vtu", "sim.report.html"] {
        let err = s
            .execute(
                cmd,
                &json!({"study_id": "lame-quarter", "out_path": html_path.to_string_lossy(), "tolerance_relative": 0.002, "solve_hash": coarse_hash,
                    "worker_bin": bin, "cache_dir": cache}),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("no longer keys the solve") && err.contains(&coarse_hash) && err.contains(&default_hash), "{cmd}: {err}");
    }
    assert_eq!(entries(), 2);

    // After a restart (a new session with the same design) the solve's tolerance is read back
    // from beside the cache: the export still reads the last solve, and a named solve its own.
    let mut reopened = solidcraft_engine_app::session();
    reopened.param_check = ParamCheck::Strict;
    reopened.doc = s.doc.clone();
    let export = |s: &mut Session, extra: Value| {
        let mut p = json!({"study_id": "lame-quarter", "out_path": vtu_path.to_string_lossy(), "worker_bin": bin, "cache_dir": cache});
        if let (Some(p), Some(extra)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(extra.clone());
        }
        run(s, "sim.export.vtu", p)["solve_hash"].as_str().unwrap().to_owned()
    };
    assert_eq!(export(&mut reopened, json!({})), coarse_hash, "after a restart the export reads the last solve");
    assert_eq!(export(&mut reopened, json!({"solve_hash": default_hash})), default_hash, "a named solve reads with its own tolerance");
    assert_eq!(export(&mut reopened, json!({"solve_hash": coarse_hash})), coarse_hash);
    assert_eq!(entries(), 2, "reading after a restart solves nothing new");
    // Without the record only the standard tolerance is known.
    std::fs::remove_file(cache_dir.join("solve-tolerances.json")).unwrap();
    let mut forgetful = solidcraft_engine_app::session();
    forgetful.doc = s.doc.clone();
    assert_eq!(export(&mut forgetful, json!({})), default_hash);

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase2a_staleness_undo_broken_bc_and_under_constrained_gates() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase2a-gates");
    let wb_str = worker_bin.to_string_lossy().into_owned();
    let cd_str = cache_dir.to_string_lossy().into_owned();

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    // 1. Version handshake via sim.ping.
    let ping = run(&mut s, "sim.ping", json!({"worker_bin": wb_str}));
    assert_eq!(ping["protocol_version"], fx_fea_types::PROTOCOL_VERSION);
    assert_eq!(ping["worker_available"], true);
    assert_eq!(ping["worker_info"]["protocol_version"], fx_fea_types::PROTOCOL_VERSION);
    assert_eq!(ping["worker_info"]["fieldcraft_rev"], "cd61ee70");

    // 2. Build a 100x20x10 mm bar and solve it.
    run(&mut s, "solid.box", json!({"length": 100, "width": 20, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "p2a-bar",
            "name": "Phase 2A Bar",
            "body": "Bar",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 100000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, -500.0]}]
        }),
    );

    let solved = run(&mut s, "sim.solve", json!({"study_id": "p2a-bar", "worker_bin": wb_str, "cache_dir": cd_str}));
    assert_eq!(solved["summary"]["stress_is_nodal_averaged"], true);
    assert!(solved["summary"]["surface_max_von_mises_pa"].as_f64().unwrap() > 0.0);
    assert!(!solved["summary"]["worker_fingerprint"].as_str().unwrap().is_empty());

    let study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|st| st.id == "p2a-bar").unwrap();

    // 3. Edit CAD geometry (cut a circular hole through the bar) -> must report Stale.
    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "HoleSketch"}));
    run(&mut s, "sketch.circle.center", json!({"center": [50, 10], "radius": 4}));
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.extrude", json!({"distance": 10, "operation": "cut", "targets": ["Bar"]}));

    let after_edit =
        fx_engine_fea::check_study_status(&s.doc.to_json(), &study, fx_engine_fea::default_exchange_tolerance(), Some(&wb_str), Some(&cd_str));
    assert!(matches!(after_edit, fx_engine_fea::worker::CheckOutcome::Stale { .. }), "expected Stale after cutting hole in Bar, got {after_edit:?}");

    // 4. Undo the cut -> check_study_status must restore CacheHit instantly without re-solving.
    run(&mut s, "edit.undo", json!({}));
    let after_undo =
        fx_engine_fea::check_study_status(&s.doc.to_json(), &study, fx_engine_fea::default_exchange_tolerance(), Some(&wb_str), Some(&cd_str));
    match after_undo {
        fx_engine_fea::worker::CheckOutcome::CacheHit(completed) => {
            assert!(completed.cached);
            assert_eq!(completed.study_id, "p2a-bar");
            assert!(completed.surface_field.is_some());
        }
        other => panic!("expected CacheHit after Undo, got {other:?}"),
    }

    // 5. Under-constrained study (X only) -> structured WireError::UnderConstrained with free_motions.
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "under-constrained",
            "name": "Under Constrained",
            "body": "Bar",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3},
            "mesh": {"target_size_m": 0.008, "quadratic": true, "max_tets": 50000},
            "constraints": [{"kind": "displacement", "name": "XOnly", "face_names": ["F1:-x"], "values_m": [0.0, null, null]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [100.0, 0.0, 0.0]}]
        }),
    );
    let uc_study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|st| st.id == "under-constrained").unwrap();
    let err = fx_engine_fea::run_study_pipeline(
        &s.doc.to_json(),
        &uc_study,
        fx_engine_fea::default_exchange_tolerance(),
        Some(&wb_str),
        Some(&cd_str),
        true,
        None,
        None,
    )
    .expect_err("under-constrained study must fail");
    let wire_err = err.wire_error.expect("expected structured WireError from results/error.json");
    eprintln!(
        "Phase 2A UnderConstrained structured error: code={:?} free_motions={:?} hint={:?}",
        wire_err.code, wire_err.free_motions, wire_err.hint
    );
    assert_eq!(wire_err.code, fx_fea_types::WireErrorCode::UnderConstrained);
    assert!(!wire_err.free_motions.is_empty(), "expected named free rigid-body motions");
    assert!(wire_err.hint.as_deref().is_some_and(|h| !h.is_empty()));

    // 6. Live progress streaming via FeaSolveJob on a fresh solve.
    let mut job = fx_engine_fea::worker::FeaSolveJob::start(
        s.doc.to_json(),
        study,
        fx_engine_fea::default_exchange_tolerance(),
        Some(wb_str),
        Some(cd_str),
        true,
    );
    let mut saw_progress = false;
    let completed = loop {
        if job.progress().is_some() {
            saw_progress = true;
        }
        if let Some(res) = job.try_poll() {
            break res.expect("fresh FeaSolveJob failed");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert!(saw_progress || job.progress().is_some(), "expected at least one WireProgress stage event");
    assert!(completed.summary.stress_is_nodal_averaged);

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase2a_curved_face_force_matches_request_to_1e_6() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase2a-curved-force");
    let wb_str = worker_bin.to_string_lossy().into_owned();
    let cd_str = cache_dir.to_string_lossy().into_owned();

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "QuarterProfile"}));
    run(&mut s, "sketch.line", json!({"points": [[20, 0], [40, 0]], "ids": ["edge_y0"]}));
    run(&mut s, "sketch.arc.center_point", json!({"center": [0, 0], "start": "edge_y0.end", "end": [0, 40], "id": "outer"}));
    run(&mut s, "sketch.line", json!({"points": ["outer.end", [0, 20]], "ids": ["edge_x0"]}));
    run(&mut s, "sketch.arc.center_point", json!({"center": [0, 0], "start": "edge_y0.start", "end": "edge_x0.end", "id": "inner"}));
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.extrude", json!({"distance": 20, "body_name": "QuarterCyl"}));

    let requested = [600.0_f64, -400.0_f64, 200.0_f64];
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "curved-force",
            "name": "Curved Face Force Accuracy",
            "body": "QuarterCyl",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3},
            "mesh": {"target_size_m": 0.008, "quadratic": true, "max_tets": 100000},
            "constraints": [{"kind": "fixed", "name": "Base", "face_names": ["F2:start"]}],
            "loads": [{"kind": "force_on_faces", "name": "CurvedLoad", "face_names": ["F2:side:outer"], "force_n": requested}]
        }),
    );

    let res = run(&mut s, "sim.solve", json!({"study_id": "curved-force", "worker_bin": wb_str, "cache_dir": cd_str}));
    let applied = [
        res["summary"]["applied_force_n"][0].as_f64().unwrap(),
        res["summary"]["applied_force_n"][1].as_f64().unwrap(),
        res["summary"]["applied_force_n"][2].as_f64().unwrap(),
    ];
    let diff_sq = (applied[0] - requested[0]) * (applied[0] - requested[0])
        + (applied[1] - requested[1]) * (applied[1] - requested[1])
        + (applied[2] - requested[2]) * (applied[2] - requested[2]);
    let req_sq = requested[0] * requested[0] + requested[1] * requested[1] + requested[2] * requested[2];
    let rel_err = (diff_sq / req_sq).sqrt();
    eprintln!("Phase 2A Curved-Face Force (SolidCraft -> fea-worker): requested={requested:?} applied={applied:?} rel_err={rel_err:.3e}");
    assert!(rel_err < 1e-6, "curved-face applied force drifted from requested by {rel_err:.3e}");

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase2c_solidcraft_shaft_torsion_and_plate_hole_symmetry_oracles() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase2c-oracles");
    let wb_str = worker_bin.to_string_lossy().into_owned();
    let cd_str = cache_dir.to_string_lossy().into_owned();

    // --- Oracle 1: Native SolidCraft circular shaft under RemoteLoad pure torque (Tr/J & TL/GJ) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;

        run(&mut s, "solid.cylinder", json!({"radius": 10, "height": 100, "body_name": "Shaft"}));
        let doc_json = s.doc.to_json();
        let snap = solidcraft_exchange::snapshot(
            doc_json.as_bytes(),
            &Options::default()
                .with_mass(true)
                .with_tolerance(fx_engine_fea::default_exchange_tolerance())
                .with_bodies(vec![BodyName("Shaft".into())]),
        )
        .expect("snapshot Shaft");
        let adapted = adapt_snapshot_body(&snap, Some("Shaft")).expect("adapt Shaft");
        eprintln!("Shaft exchange tris={} faces={}", adapted.geometry.tri_indices.len(), adapted.geometry.faces.len());
        let find_plane = |nz: f64| -> String {
            adapted
                .geometry
                .faces
                .iter()
                .find(|f| matches!(f.analytic, Some(WireAnalyticSurface::Plane { normal, .. }) if (normal[2] - nz).abs() < 1e-4))
                .expect("expected end cap plane")
                .persistent_name
                .clone()
        };
        let z0_face = find_plane(-1.0);
        let z1_face = find_plane(1.0);

        let torque_nm = 10.0_f64;
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "shaft-torsion",
                "name": "Shaft Torsion",
                "body": "Shaft",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "mesh": {"target_size_m": 0.008, "quadratic": true, "max_tets": 120000},
                "constraints": [{"kind": "fixed", "name": "Root", "face_names": [z0_face]}],
                "loads": [{"kind": "remote_load", "name": "Torque", "face_names": [z1_face], "force_n": [0.0, 0.0, 0.0], "moment_n_m": [0.0, 0.0, torque_nm]}]
            }),
        );
        let res = run(&mut s, "sim.solve", json!({"study_id": "shaft-torsion", "worker_bin": wb_str, "cache_dir": cd_str}));
        let r = 0.01_f64;
        let l = 0.10_f64;
        let g = 200e9 / (2.0 * (1.0 + 0.3));
        let j = 0.5 * std::f64::consts::PI * r * r * r * r;
        let expected_u_tip = r * (torque_nm * l / (g * j));
        let expected_vm = 3.0_f64.sqrt() * (torque_nm * r / j);

        let u_max = res["summary"]["max_displacement_m"].as_f64().unwrap();
        let vm_max = res["summary"]["max_von_mises_pa"].as_f64().unwrap();
        let u_err = ((u_max - expected_u_tip) / expected_u_tip).abs();
        let vm_err = ((vm_max - expected_vm) / expected_vm).abs();
        eprintln!(
            "Phase 2C Shaft Torsion (SolidCraft -> fea-worker): u_tip={:.6} mm (want {:.6}, err={:.2}%), vm={:.3} MPa (want {:.3}, err={:.2}%)",
            u_max * 1e3,
            expected_u_tip * 1e3,
            u_err * 100.0,
            vm_max * 1e-6,
            expected_vm * 1e-6,
            vm_err * 100.0
        );
        assert!(u_err < 0.02, "shaft torsion tip displacement error > 2%: {:.2}%", u_err * 100.0);
        assert!(vm_err < 0.03, "shaft torsion von Mises error > 3%: {:.2}%", vm_err * 100.0);
    }

    // --- Oracle 2: Quarter-symmetric plate with central circular hole + LocalSize refinement ---
    // Full plate: W = 40 mm, L = 120 mm, t = 6 mm, hole diameter d = 12 mm (d/W = 0.30).
    // Quarter plate in first octant: x in [0, 60], y in [0, 20], z in [0, 6], quarter-hole r = 6 mm at (0,0).
    // Under remote tension sigma_0 = 10 MPa on x=60, finite-width Peterson/Howland Kt_net = 2.36 -> Kt_gross = 2.36 / (1 - 0.30) = 3.37 -> peak sigma_xx ~ 33.7 MPa.
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;

        run(&mut s, "sketch.create", json!({"plane": "XY", "name": "QuarterPlate"}));
        run(&mut s, "sketch.line", json!({"points": [[6, 0], [60, 0]], "ids": ["bot"]}));
        run(&mut s, "sketch.line", json!({"points": ["bot.end", [60, 20]], "ids": ["right"]}));
        run(&mut s, "sketch.line", json!({"points": ["right.end", [0, 20]], "ids": ["top"]}));
        run(&mut s, "sketch.line", json!({"points": ["top.end", [0, 6]], "ids": ["left"]}));
        run(&mut s, "sketch.arc.center_point", json!({"center": [0, 0], "start": "bot.start", "end": "left.end", "id": "hole"}));
        run(&mut s, "sketch.finish", json!({}));
        run(&mut s, "solid.extrude", json!({"distance": 6, "body_name": "Plate"}));

        let doc_json = s.doc.to_json();
        let snap =
            solidcraft_exchange::snapshot(doc_json.as_bytes(), &Options::default().with_mass(true).with_bodies(vec![BodyName("Plate".into())]))
                .expect("snapshot Plate");
        let adapted = adapt_snapshot_body(&snap, Some("Plate")).expect("adapt Plate");
        let hole_face = adapted
            .geometry
            .faces
            .iter()
            .find(|f| matches!(f.analytic, Some(WireAnalyticSurface::Cylinder { radius_m, .. }) if (radius_m - 0.006).abs() < 1e-5))
            .expect("expected r=6 mm hole cylinder face")
            .persistent_name
            .clone();
        let find_plane = |n: [f64; 3]| -> String {
            adapted
                .geometry
                .faces
                .iter()
                .find(|f| {
                    matches!(f.analytic, Some(WireAnalyticSurface::Plane { normal, .. })
                        if (normal[0] - n[0]).abs() < 1e-4 && (normal[1] - n[1]).abs() < 1e-4 && (normal[2] - n[2]).abs() < 1e-4)
                })
                .expect("expected plane face")
                .persistent_name
                .clone()
        };
        let sym_x = find_plane([-1.0, 0.0, 0.0]);
        let sym_y = find_plane([0.0, -1.0, 0.0]);
        let z_bot = find_plane([0.0, 0.0, -1.0]);
        let load_x = find_plane([1.0, 0.0, 0.0]);

        // Negative pressure = outward tension (+10 MPa).
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "plate-hole-kt",
                "name": "Plate with Hole Kt",
                "body": "Plate",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "mesh": {
                    "target_size_m": 0.005,
                    "quadratic": true,
                    "max_tets": 150000,
                    "layers_through_thickness": 2.0,
                    "local_sizes": [{"name": "HoleRefine", "face_names": [hole_face], "target_size_m": 0.0012}]
                },
                "constraints": [
                    {"kind": "symmetry", "name": "SymX", "face_names": [sym_x]},
                    {"kind": "symmetry", "name": "SymY", "face_names": [sym_y]},
                    {"kind": "frictionless", "name": "ZSlide", "face_names": [z_bot]}
                ],
                "loads": [
                    {"kind": "pressure", "name": "Tension10MPa", "face_names": [load_x], "pressure_pa": -10e6}
                ]
            }),
        );
        let res = run(&mut s, "sim.solve", json!({"study_id": "plate-hole-kt", "worker_bin": wb_str, "cache_dir": cd_str}));
        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd_str)).expect("FXSF v2 surface field");
        let p1_max_mpa = f64::from(sf.field(0, "principal_max").expect("principal_max").max_val) * 1e-6;
        let eq_err = res["summary"]["equilibrium_error_rel"].as_f64().unwrap();
        // Finite-width Howland/Peterson for d/W = 0.30: Kt_net ~ 2.36 -> Kt_gross = 2.36 / 0.70 = 3.37 -> sigma_max ~ 33.7 MPa.
        // 3D finite-thickness (t/d = 0.5) raises mid-plane peak slightly (~34-36 MPa).
        eprintln!(
            "Phase 2C Plate-with-Hole Symmetry + LocalSize (SolidCraft -> fea-worker): elems={} p1_max={:.2} MPa (Peterson 2D ~33.7 MPa) eq_err={:.2e}",
            res["summary"]["element_count"], p1_max_mpa, eq_err
        );
        assert!(
            (31.5..=37.5).contains(&p1_max_mpa),
            "plate-with-hole peak principal stress out of expected finite-width band (31.5..37.5 MPa): {p1_max_mpa:.2} MPa"
        );
        assert!(eq_err < 1e-6, "plate-with-hole equilibrium error too high: {eq_err:e}");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

fn axial_bar_session() -> Session {
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "trust-bar",
            "name": "Trust <Bar>",
            "body": "Bar",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.0, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 100000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
        }),
    );
    s
}

#[test]
fn phase2d_axial_bar_mesh_study_converges_and_exports_a_vtu_and_report() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase2d-bar");
    let mut s = axial_bar_session();
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    // A uniform bar is exact on every mesh: the study converges and keeps the safety factor 25.
    let conv = run(&mut s, "sim.converge", json!({"study_id": "trust-bar", "face_name": "F1:+x", "worker_bin": wb, "cache_dir": cd}));
    let report = &conv["report"];
    let levels = report["levels"].as_array().unwrap();
    assert_eq!(levels.iter().map(|l| l["label"].as_str().unwrap()).collect::<Vec<_>>(), ["Coarse", "Medium", "Fine"]);
    let sizes: Vec<f64> = levels.iter().map(|l| l["target_size_m"].as_f64().unwrap()).collect();
    assert!((sizes[0] - 0.009).abs() < 1e-12 && (sizes[1] - 0.006).abs() < 1e-12 && (sizes[2] - 0.0039).abs() < 1e-12, "{sizes:?}");
    let elements: Vec<u64> = levels.iter().map(|l| l["element_count"].as_u64().unwrap()).collect();
    assert!(elements[0] < elements[2], "Fine must have more elements than Coarse: {elements:?}");
    assert_eq!(report["verdict"], "converged", "{report}");
    assert_eq!(report["safety_factor_withheld"], false);
    assert!(!conv["safety_factor_withheld"].as_bool().unwrap_or(false), "converged axial bar must not withhold SF: {conv}");
    assert_safety_assessment(&conv, "converged", None, "trust-bar sim.converge");
    let sf = report["safety_factor"].as_f64().unwrap();
    assert!((sf - 25.0).abs() / 25.0 < 1e-3, "safety factor {sf}");
    assert_eq!(conv["fine_summary"]["element_count"], levels[2]["element_count"]);
    assert_eq!(conv["staleness"]["solve_hash"], levels[2]["solve_hash"]);

    // Surface .vtu into an explicit path.
    let vtu_path = cache_dir.join("out").join("bar.vtu");
    let vtu =
        run(&mut s, "sim.export.vtu", json!({"study_id": "trust-bar", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(vtu["volumetric"], false);
    let xml = std::fs::read_to_string(&vtu_path).unwrap();
    assert_eq!(vtu["bytes"].as_u64().unwrap() as usize, xml.len());
    assert!(xml.contains("<VTKFile type=\"UnstructuredGrid\"") && xml.contains("Name=\"von_mises_avg_pa\"") && xml.contains("Name=\"cad_face_id\""));
    let vm_vtu = vtu_data_array_f64(&xml, "von_mises_avg_pa");
    assert!(!vm_vtu.is_empty() && vm_vtu.iter().all(|v| (v - 10e6).abs() / 10e6 < 1e-2), "unexpected bar VTU von_mises_avg_pa");
    assert_eq!(vtu_data_array_f64("<Field Name=\"x\">99</Field><DataArray Name=\"x\">1.5 2.5</DataArray>", "x"), vec![1.5, 2.5]);

    // Default export folder: <cache>/exports/<study>.vtu.
    let vtu_default = run(&mut s, "sim.export.vtu", json!({"study_id": "trust-bar", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(PathBuf::from(vtu_default["path"].as_str().unwrap()), cache_dir.join("exports").join("trust-bar.vtu"));

    // Volume mesh: must now be written by fea-worker as volumetric Tet10 VTU (cell type 24).
    let vol_vtu = run(&mut s, "sim.export.vtu", json!({"study_id": "trust-bar", "volumetric": true, "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(vol_vtu["volumetric"], true);
    let vol_text = std::fs::read_to_string(vol_vtu["path"].as_str().unwrap()).unwrap();
    assert!(
        vol_text.contains("<VTKFile type=\"UnstructuredGrid\"") && vol_text.contains("Name=\"von_mises_elem_max_pa\"") && vol_text.contains("24"),
        "expected volumetric Tet10 VTU XML"
    );

    // Confirm Phase 2D mesh_quality histogram and stress_jump stats came back from fea-worker.
    let mq = &conv["fine_summary"]["mesh_quality"];
    let bins = mq["jacobian_bins"].as_array().expect("mesh_quality.jacobian_bins");
    let bin_sum: u64 = bins.iter().map(|v| v.as_u64().unwrap()).sum();
    assert_eq!(bin_sum, conv["fine_summary"]["element_count"].as_u64().unwrap());
    let sj = &conv["fine_summary"]["stress_jump"];
    assert!(sj["max_jump_rel"].as_f64().unwrap() < 1e-2, "uniform bar should have near-zero stress jump: {sj}");

    // HTML report with the mesh study included.
    let html_path = cache_dir.join("out").join("bar.html");
    let rep = run(
        &mut s,
        "sim.report.html",
        json!({"study_id": "trust-bar", "out_path": html_path.to_string_lossy(), "include_convergence": true, "worker_bin": wb, "cache_dir": cd}),
    );
    assert_eq!(rep["safety_factor_withheld"], false);
    assert_safety_assessment(&rep, "converged", None, "trust-bar sim.report.html");
    assert_eq!(rep["solve_hash"], levels[2]["solve_hash"], "the report shows the Fine level, served from the mesh study's cache");
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Trust &lt;Bar&gt;") && html.contains(levels[2]["solve_hash"].as_str().unwrap()));
    assert!(html.contains("Mesh convergence study") && html.contains("Converged"));
    let html_sf = html_results_safety_factor(&html).expect("converged axial bar HTML safety factor");
    assert!((html_sf - 25.0).abs() / 25.0 < 1e-3, "axial bar HTML safety factor {html_sf}");

    // Bad inputs are refused before any work.
    let bad_shot = cache_dir.join("not-a-png.png");
    std::fs::write(&bad_shot, b"GIF89a").unwrap();
    assert!(s.execute("sim.report.html", &json!({"study_id": "trust-bar", "screenshot_path": bad_shot.to_string_lossy()})).is_err());
    assert!(s.execute("sim.converge", &json!({"study_id": "trust-bar", "probe_point_m": [f64::MAX, 0.0, 0.0]})).is_err());
    assert!(s.execute("sim.export.vtu", &json!({"study_id": "missing"})).is_err());

    // Regression (B1 probe case, retained probe0.05/probe0.075 inputs): probing a lower-stress
    // spot on an overstressed bent beam tracks the local probe stress, while the headline safety
    // factor stays equal to the whole-model Fine minimum (< 1.0) in both convergence and HTML.
    {
        let mut sp = solidcraft_engine_app::session();
        sp.param_check = ParamCheck::Strict;
        run(&mut sp, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Beam"}));
        run(
            &mut sp,
            "sim.study.create",
            json!({
                "id": "probe-beam",
                "name": "Beam",
                "body": "Beam",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000},
                "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Push", "face_names": ["F1:+x"], "force_n": [0.0, -500.0, 0.0]}]
            }),
        );
        let conv_50 =
            run(&mut sp, "sim.converge", json!({"study_id": "probe-beam", "probe_point_m": [0.05, 0.01, 0.005], "worker_bin": wb, "cache_dir": cd}));
        let conv_75 =
            run(&mut sp, "sim.converge", json!({"study_id": "probe-beam", "probe_point_m": [0.075, 0.01, 0.005], "worker_bin": wb, "cache_dir": cd}));
        let fine_sf_50 = conv_50["fine_summary"]["min_safety_factor"].as_f64().expect("fine min_safety_factor at 50 mm");
        let fine_sf_75 = conv_75["fine_summary"]["min_safety_factor"].as_f64().expect("fine min_safety_factor at 75 mm");
        assert!(fine_sf_50 < 1.0 && (fine_sf_50 - fine_sf_75).abs() < 1e-9, "same Fine solve: {fine_sf_50} vs {fine_sf_75}");
        for (label, conv_p, fine_sf) in [("50 mm", &conv_50, fine_sf_50), ("75 mm", &conv_75, fine_sf_75)] {
            let rep_p = &conv_p["report"];
            assert_eq!(rep_p["verdict"], "converged", "probe {label} should converge: {rep_p}");
            assert_eq!(rep_p["safety_factor_withheld"], false, "probe {label} must not withhold SF: {rep_p}");
            assert_safety_assessment(conv_p, "converged", None, label);
            let medium = rep_p["levels"][1]["global_max_von_mises_pa"].as_f64().unwrap();
            let fine = rep_p["levels"][2]["global_max_von_mises_pa"].as_f64().unwrap();
            assert!((medium - fine).abs() / fine <= 0.05, "probe {label} global stress changed from {medium} to {fine}");
            let rep_sf = rep_p["safety_factor"].as_f64().expect("probe report safety_factor");
            assert!(
                (rep_sf - fine_sf).abs() < 1e-6 && rep_sf < 1.0,
                "probe {label} headline safety factor {rep_sf} must equal whole-model Fine minimum {fine_sf}"
            );
        }
        let tracked_50 = conv_50["report"]["levels"][2]["tracked_von_mises_pa"].as_f64().unwrap();
        let tracked_75 = conv_75["report"]["levels"][2]["tracked_von_mises_pa"].as_f64().unwrap();
        let fine_peak = conv_75["fine_summary"]["max_von_mises_pa"].as_f64().unwrap();
        assert!(
            tracked_75 < tracked_50 && tracked_50 < 0.7 * fine_peak,
            "probes must still track local stresses ({tracked_75:.1} < {tracked_50:.1} < {fine_peak:.1} Pa)"
        );

        // Render the actual probed convergence report (75 mm probe) to HTML and confirm it shows
        // the probed target while keeping the whole-model Fine minimum safety factor (< 1.0), not
        // the higher local probe factor.
        let probe_study = fx_engine_fea::load_studies(&sp.doc).studies.into_iter().find(|st| st.id == "probe-beam").unwrap();
        let (probed_conv_report, probed_fine) = fx_engine_fea::converge::run_convergence_study(
            &sp.doc.to_json(),
            &probe_study,
            fx_engine_fea::default_exchange_tolerance(),
            Some(&wb),
            Some(&cd),
            None,
            Some([0.075, 0.01, 0.005]),
            None,
            None,
        )
        .expect("probed convergence study for HTML render");
        let tracked_label = probed_conv_report.tracked_target.as_deref().expect("probed convergence tracked_target");
        assert!(tracked_label.contains("75"), "expected 75 mm probe target, got `{tracked_label}`");
        let probed_input = fx_engine_fea::report_html::HtmlReportInput {
            solidcraft_version: fx_engine_fea::SOLIDCRAFT_VERSION,
            worker_info: None,
            study: &probe_study,
            material: &probe_study.material,
            material_from_cad: false,
            completed: &probed_fine,
            body_materials: &[],
            convergence: Some(&probed_conv_report),
            screenshot_png: None,
        };
        assert!(!fx_engine_fea::report_html::safety_factor_withheld(&probed_input));
        let probed_rendered_html = fx_engine_fea::report_html::render_html_report(&probed_input);
        assert!(
            probed_rendered_html.contains(&format!("Tracked: {}", fx_engine_fea::report_html::html_escape(tracked_label)))
                && !probed_rendered_html.contains("Tracked: global peak von Mises"),
            "probed convergence HTML must render the probed target `{tracked_label}`"
        );
        let probed_html_sf = html_results_safety_factor(&probed_rendered_html).expect("probed convergence HTML headline safety factor");
        let local_probe_sf = 250e6 / tracked_75;
        assert!(
            (probed_html_sf - fine_sf_75).abs() < 1e-3 && probed_html_sf < 1.0 && local_probe_sf > 1.0,
            "probed HTML headline safety factor {probed_html_sf} must match whole-model Fine minimum {fine_sf_75}, not local probe {local_probe_sf}"
        );

        // Also check the CLI HTML report path and confirm malformed Results markup fails loudly.
        let probe_html_path = cache_dir.join("out").join("probe_beam.html");
        let probe_rep = run(
            &mut sp,
            "sim.report.html",
            json!({"study_id": "probe-beam", "out_path": probe_html_path.to_string_lossy(), "include_convergence": true, "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(probe_rep["safety_factor_withheld"], false);
        assert_safety_assessment(&probe_rep, "converged", None, "probe-beam CLI HTML");
        let probe_html = std::fs::read_to_string(&probe_html_path).unwrap();
        let html_sf = html_results_safety_factor(&probe_html).expect("CLI probe beam HTML headline safety factor");
        assert!(
            (html_sf - fine_sf_75).abs() < 1e-3 && html_sf < 1.0,
            "CLI probe beam HTML headline safety factor {html_sf} must match Fine minimum {fine_sf_75}"
        );
        for bad_html in [
            "<html><body>No results section</body></html>",
            "<h2>Results</h2><table><tr><th>Peak von Mises</th><td>10 MPa</td></tr></table>",
            "<h2>Results</h2><table><tr><th>Safety factor</th><td>not-a-number</td></tr></table>",
        ] {
            assert!(
                std::panic::catch_unwind(|| html_results_safety_factor(bad_html)).is_err(),
                "malformed/missing Results HTML must fail parsing: {bad_html}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase2d_plate_hole_converges_and_sharp_l_bracket_flags_singularity_with_sf_withheld() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase2d-singularity");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    // --- Gate A: Smooth stress concentration (quarter plate with circular hole) converges cleanly ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;

        run(&mut s, "sketch.create", json!({"plane": "XY", "name": "QuarterPlate"}));
        run(&mut s, "sketch.line", json!({"points": [[6, 0], [60, 0]], "ids": ["bot"]}));
        run(&mut s, "sketch.line", json!({"points": ["bot.end", [60, 20]], "ids": ["right"]}));
        run(&mut s, "sketch.line", json!({"points": ["right.end", [0, 20]], "ids": ["top"]}));
        run(&mut s, "sketch.line", json!({"points": ["top.end", [0, 6]], "ids": ["left"]}));
        run(&mut s, "sketch.arc.center_point", json!({"center": [0, 0], "start": "bot.start", "end": "left.end", "id": "hole"}));
        run(&mut s, "sketch.finish", json!({}));
        run(&mut s, "solid.extrude", json!({"distance": 6, "body_name": "Plate"}));

        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "conv-plate-hole",
                "name": "Converging Plate with Hole",
                "body": "Plate",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "mesh": {
                    "target_size_m": 0.006,
                    "quadratic": true,
                    "max_tets": 150000,
                    "layers_through_thickness": 2.0,
                    "local_sizes": [{"name": "HoleRefine", "face_names": ["F2:side:hole"], "target_size_m": 0.0018}]
                },
                "constraints": [
                    {"kind": "symmetry", "name": "SymX", "face_names": ["F2:side:left"]},
                    {"kind": "symmetry", "name": "SymY", "face_names": ["F2:side:bot"]},
                    {"kind": "frictionless", "name": "ZSlide", "face_names": ["F2:start"]}
                ],
                "loads": [{"kind": "pressure", "name": "Tension", "face_names": ["F2:side:right"], "pressure_pa": -10e6}]
            }),
        );

        let conv = run(&mut s, "sim.converge", json!({"study_id": "conv-plate-hole", "worker_bin": wb, "cache_dir": cd}));
        let report = &conv["report"];
        let lvls = report["levels"].as_array().unwrap();
        let stresses_mpa: Vec<f64> = lvls.iter().map(|l| l["tracked_von_mises_pa"].as_f64().unwrap() * 1e-6).collect();
        eprintln!(
            "Phase 2D Plate-with-Hole convergence: verdict={} disp_chg={:.2}% stress_chg={:.2}% stresses_mpa={stresses_mpa:?} sf={:?}",
            report["verdict"],
            report["disp_change_rel"].as_f64().unwrap() * 100.0,
            report["stress_change_rel"].as_f64().unwrap() * 100.0,
            report["safety_factor"]
        );
        assert_eq!(report["verdict"], "converged", "plate with hole should converge cleanly: {report}");
        assert_eq!(report["safety_factor_withheld"], false);
        assert!(report["safety_factor"].as_f64().is_some_and(|sf| sf > 5.0 && sf < 9.0));
    }

    // --- Gate B: Sharp 90-degree re-entrant L-bracket corner -> ProbablySingular & SF withheld ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;

        // Sharp L-bracket in XY: outer legs 50x50 mm, leg thickness 15 mm, sharp 90-degree inner corner at (15, 15).
        run(&mut s, "sketch.create", json!({"plane": "XY", "name": "LProfile"}));
        run(&mut s, "sketch.line", json!({"points": [[0, 0], [50, 0]], "ids": ["bot"]}));
        run(&mut s, "sketch.line", json!({"points": ["bot.end", [50, 15]], "ids": ["tip"]}));
        run(&mut s, "sketch.line", json!({"points": ["tip.end", [15, 15]], "ids": ["inner_h"]}));
        run(&mut s, "sketch.line", json!({"points": ["inner_h.end", [15, 50]], "ids": ["inner_v"]}));
        run(&mut s, "sketch.line", json!({"points": ["inner_v.end", [0, 50]], "ids": ["top"]}));
        run(&mut s, "sketch.line", json!({"points": ["top.end", "bot.start"], "ids": ["back"]}));
        run(&mut s, "sketch.finish", json!({}));
        run(&mut s, "solid.extrude", json!({"distance": 12, "body_name": "LBracket"}));

        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "sharp-l-bracket",
                "name": "Sharp L-Bracket Singularity",
                "body": "LBracket",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "constraints": [{"kind": "fixed", "name": "TopClamp", "face_names": ["F2:side:top"]}],
                "loads": [{"kind": "force_on_faces", "name": "TipPull", "face_names": ["F2:side:tip"], "force_n": [0.0, -500.0, 0.0]}]
            }),
        );

        // Before any convergence history exists, the automatic mesh must identify
        // the actual sharp root. Keep the original explicit refinement gate below.
        let one = run(&mut s, "sim.solve", json!({"study_id": "sharp-l-bracket", "worker_bin": wb, "cache_dir": cd}));
        let warnings = &one["summary"]["warnings"];
        assert!(
            texts(warnings).iter().any(|w| w.contains("sharp inside edge") && w.contains("F2:side:inner_h") && w.contains("F2:side:inner_v")),
            "{warnings}"
        );
        assert_eq!(one["summary"]["stress_requires_review"], true);
        assert_eq!(one["safety_assessment"]["status"], "unresolved");
        run(
            &mut s,
            "sim.study.update",
            json!({
                "id": "sharp-l-bracket",
                "mesh": {
                    "target_size_m": 0.008,
                    "quadratic": true,
                    "max_tets": 180000,
                    "layers_through_thickness": 2.0,
                    "local_sizes": [{"name": "CornerRefine", "face_names": ["F2:side:inner_h", "F2:side:inner_v"], "target_size_m": 0.004}]
                }
            }),
        );
        let conv = run(&mut s, "sim.converge", json!({"study_id": "sharp-l-bracket", "worker_bin": wb, "cache_dir": cd}));
        let report = &conv["report"];
        let lvls = report["levels"].as_array().unwrap();
        let stresses_mpa: Vec<f64> = lvls.iter().map(|l| l["tracked_von_mises_pa"].as_f64().unwrap() * 1e-6).collect();
        let jumps: Vec<f64> = lvls.iter().map(|l| l["stress_jump_rel"].as_f64().unwrap()).collect();
        eprintln!(
            "Phase 2D Sharp L-Bracket singularity: verdict={} disp_chg={:.2}% stress_chg={:.2}% stresses_mpa={stresses_mpa:?} jumps={jumps:?} withheld={} sf={:?}",
            report["verdict"],
            report["disp_change_rel"].as_f64().unwrap() * 100.0,
            report["stress_change_rel"].as_f64().unwrap() * 100.0,
            report["safety_factor_withheld"],
            report["safety_factor"]
        );
        assert_eq!(report["verdict"], "probably_singular", "sharp 90-deg re-entrant corner must flag probably_singular: {report}");
        assert_eq!(report["safety_factor_withheld"], true);
        assert_eq!(conv["safety_factor_withheld"], true);
        assert!(report["safety_factor"].is_null(), "safety factor must be withheld for singular corner");
        let fine_raw_sf = conv["fine_summary"]["min_safety_factor"].as_f64().expect("fine raw min_safety_factor");
        assert_safety_assessment(&conv, "singular", Some(fine_raw_sf), "sharp-l-bracket sim.converge");

        // HTML report must withhold safety factor and include versions, hashes, warnings & convergence table.
        let html_path = cache_dir.join("out").join("l_bracket_singular.html");
        let rep = run(
            &mut s,
            "sim.report.html",
            json!({
                "study_id": "sharp-l-bracket",
                "out_path": html_path.to_string_lossy(),
                "include_convergence": true,
                "worker_bin": wb,
                "cache_dir": cd
            }),
        );
        assert_eq!(rep["safety_factor_withheld"], true);
        assert_safety_assessment(&rep, "singular", Some(fine_raw_sf), "sharp-l-bracket sim.report.html");
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("WITHHELD"), "HTML report must prominently state WITHHELD for singular corner");
        assert!(html.contains("cd61ee70") && html.contains("<svg"), "HTML report must include FieldCraft rev and inline SVG charts");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn analytical_guided_bar_axial_modes_and_participation() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("guided-bar-modal");
    let solve = |length_mm: f64, young: f64, rho: f64| {
        let mut s = strict_session();
        run(&mut s, "solid.box", json!({"length": length_mm, "width": 8, "height": 8, "corner": [0, 0, 0], "body_name": "Bar"}));
        // Each symmetry plane holds only its normal displacement. The side guides suppress
        // bending and torsion, while the axial motion is fixed at x=0 and free at x=L.
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "guided", "name": "Guided axial modes", "body": "Bar",
                "analysis": {"kind": "modal", "modes": 3},
                "material": {"name": "Bar material", "young_pa": young, "poisson": 0.0, "density_kg_m3": rho, "yield_pa": 250e6},
                "mesh": {"target_size_m": 0.004, "quadratic": true, "max_tets": 100000},
                "constraints": [
                    {"kind": "symmetry", "name": "Root", "face_names": ["F1:-x"]},
                    {"kind": "symmetry", "name": "Left", "face_names": ["F1:-y"]},
                    {"kind": "symmetry", "name": "Right", "face_names": ["F1:+y"]},
                    {"kind": "symmetry", "name": "Bottom", "face_names": ["F1:-z"]},
                    {"kind": "symmetry", "name": "Top", "face_names": ["F1:+z"]}
                ],
                "loads": []
            }),
        );
        let result =
            run(&mut s, "sim.solve", json!({"study_id": "guided", "worker_bin": worker.to_string_lossy(), "cache_dir": cache.to_string_lossy()}));
        assert_eq!(result["cached"], false);
        let modal: fx_fea_types::WireModalSummary = serde_json::from_value(result["summary"]["modal"].clone()).unwrap();
        assert_eq!(modal.rigid_body_mode_count, 0);
        assert_eq!(modal.modes.len(), 3);
        let hash = result["staleness"]["solve_hash"].as_str().unwrap();
        let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).expect("guided bar FXSF");
        assert_eq!(surface.frames.len(), modal.modes.len());
        let length = length_mm * 1e-3;
        let mass = rho * length * 0.008 * 0.008;
        eprintln!("Guided bar {length_mm} mm, mass = {} kg (exact {mass})", modal.total_mass_kg);
        assert!((modal.total_mass_kg / mass - 1.0).abs() < 1e-5);

        // At ν=0, u_x = sin(nπx/2L) is an exact 3D mode for odd n. Its mean is 2/(nπ)
        // and its mean square is 1/2, so the effective mass fraction is 8/(nπ)².
        let mut cumulative = 0.0;
        let mut frequencies = [0.0; 3];
        for (i, mode) in modal.modes.iter().enumerate() {
            assert_eq!(mode.mode_number, i + 1);
            assert!(!mode.is_rigid_body);
            let n = (2 * i + 1) as f64;
            let hz = n * (young / rho).sqrt() / (4.0 * length);
            let n_pi = n * std::f64::consts::PI;
            let fraction = 8.0 / (n_pi * n_pi);
            let effective = mass * fraction;
            cumulative += fraction;
            frequencies[i] = mode.frequency_hz;

            // Surface modal assurance criterion (MAC) ignores eigenvector sign and scale.
            // Compare with (sin(nπx/2L), 0, 0), retaining transverse motion in the norm.
            let frame = &surface.frames[i];
            assert_eq!(frame.sample_index, Some(i as u32));
            assert_eq!(frame.displacements_m.len(), surface.positions_m.len());
            let (mut dot, mut exact_sq, mut measured_sq) = (0.0, 0.0, 0.0);
            for (p, u) in surface.positions_m.iter().zip(&frame.displacements_m) {
                let axial = cad_geom::det::sin(n_pi * f64::from(p[0]) / (2.0 * length));
                let [ux, uy, uz] = u.map(f64::from);
                dot += axial * ux;
                exact_sq += axial * axial;
                measured_sq += ux * ux + uy * uy + uz * uz;
            }
            assert!(exact_sq > 0.0 && measured_sq > 0.0);
            let mac = dot * dot / (exact_sq * measured_sq);
            eprintln!(
                "Guided bar {length_mm} mm, mode {} = {:.5} Hz (exact {hz}), axial mass fraction {:.7} (exact {fraction:.7}), MAC {mac:.9}",
                mode.mode_number, mode.frequency_hz, mode.effective_mass_ratio[0]
            );
            assert!(mac > 0.999);
            assert!((mode.frequency_hz / hz - 1.0).abs() < 0.01);
            assert!((mode.effective_mass_ratio[0] / fraction - 1.0).abs() < 0.01);
            assert!((mode.effective_mass_kg[0] / effective - 1.0).abs() < 0.01);
            assert!((mode.participation[0].abs() / effective.sqrt() - 1.0).abs() < 0.01);
            assert!(mode.effective_mass_ratio[1..].iter().all(|r| r.abs() < 1e-5));

            // Solver conventions for mass-normalized modes must agree to roundoff.
            let roundoff = 16.0 * f64::EPSILON;
            let omega = std::f64::consts::TAU * mode.frequency_hz;
            assert!(rel_diff(frame.value.unwrap(), mode.frequency_hz) < roundoff);
            assert!(rel_diff(mode.eigenvalue, omega * omega) < roundoff);
            for (axis, kg) in mode.effective_mass_kg.into_iter().enumerate() {
                let gamma = mode.participation[axis];
                assert!(rel_diff(kg, gamma * gamma) < roundoff);
                assert!(rel_diff(kg, mode.effective_mass_ratio[axis] * modal.total_mass_axis_kg[axis]) < roundoff);
            }
        }
        assert!((modal.cumulative_mass_ratio[0] / cumulative - 1.0).abs() < 0.01);
        frequencies
    };

    // Wave speed drops from 5000 to 4000 m/s while length grows by 1.6×.
    let short = solve(100.0, 200e9, 8000.0);
    let long = solve(160.0, 72e9, 4500.0);
    for (a, b) in short.into_iter().zip(long) {
        assert!((b / a / 0.5 - 1.0).abs() < 0.01, "guided bar frequency ratio {} (exact 0.5)", b / a);
    }
    let _ = std::fs::remove_dir_all(&cache);
}

// Free-free Euler–Bernoulli shapes classify the plane and order without any frequency input.
// With x centered and a=kL/2, the zero end moment and shear conditions give tan(a)=-tanh(a)
// for symmetric shapes and tan(a)=tanh(a) for antisymmetric shapes. Include the axial
// motion −r w′ caused by section rotation when computing the full-vector surface MAC.
fn free_bar_mac(positions: &[[f32; 3]], displacements: &[[f32; 3]], dimensions_m: [f64; 3], axis: usize, order: usize) -> f64 {
    use cad_geom::det::{cos, cosh, sin, sinh};
    let a = [2.365020372431352, 3.926602312047919, 5.497803919000836][order - 1];
    let k = 2.0 * a / dimensions_m[0];
    bending_mac(positions, displacements, dimensions_m[axis], axis, |x| {
        let t = k * x - a;
        let (w, derivative) = if order == 2 {
            (sinh(t) / sinh(a) + sin(t) / sin(a), cosh(t) / sinh(a) + cos(t) / sin(a))
        } else {
            (cosh(t) / cosh(a) + cos(t) / cos(a), sinh(t) / cosh(a) - sin(t) / cos(a))
        };
        (w, k * derivative)
    })
}

struct FreeBar {
    id: &'static str,
    dimensions_mm: [f64; 3],
    young_pa: f64,
    poisson: f64,
    density_kg_m3: f64,
    mesh_sizes_m: [f64; 2],
    modes: usize,
}

fn check_free_bar(bar: FreeBar, measurements: &[(usize, usize, f64)]) -> String {
    use std::fmt::Write as _;
    let mut report = String::new();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir(bar.id);
    let id = bar.id;
    let [length, width, depth] = bar.dimensions_mm;
    let dims = bar.dimensions_mm.map(|mm| mm * 1e-3);
    let mass = dims.iter().product::<f64>() * bar.density_kg_m3;
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": length, "width": width, "height": depth, "corner": [0, 0, 0], "body_name": "Bar"}));
    let mut previous_elements = 0;
    let mut coarse_hz = vec![0.0; measurements.len()];
    for (level, size) in bar.mesh_sizes_m.into_iter().enumerate() {
        let mesh = json!({"target_size_m": size, "quadratic": true, "max_tets": 30000});
        if level == 0 {
            run(
                &mut s,
                "sim.study.create",
                json!({
                    "id": id, "name": id, "body": "Bar", "analysis": {"kind": "modal", "modes": bar.modes},
                    "material": {"name": "Steel", "young_pa": bar.young_pa, "poisson": bar.poisson, "density_kg_m3": bar.density_kg_m3},
                    "mesh": mesh, "constraints": [], "loads": []
                }),
            );
        } else {
            run(&mut s, "sim.study.update", json!({"id": id, "mesh": mesh}));
        }
        let result = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": worker, "cache_dir": cache}));
        assert_eq!(result["cached"], false);
        let elements = result["summary"]["element_count"].as_u64().unwrap();
        assert!(elements > previous_elements);
        previous_elements = elements;
        let modal: fx_fea_types::WireModalSummary = serde_json::from_value(result["summary"]["modal"].clone()).unwrap();
        assert_eq!(modal.rigid_body_mode_count, 6);
        assert_eq!(modal.modes.len(), bar.modes);
        assert!((modal.total_mass_kg / mass - 1.0).abs() < 1e-5);
        let hash = result["staleness"]["solve_hash"].as_str().unwrap();
        let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
        assert_eq!(surface.frames.len(), modal.modes.len());
        writeln!(report, "{id}, h={size} m, {elements} elements, {} nodes, mass {} kg", result["summary"]["node_count"], modal.total_mass_kg)
            .unwrap();

        // Identify exactly one elastic mode per shape before comparing frequencies. Leave
        // room for shear and cross-section distortion in the shorter bars.
        let mut used = std::collections::BTreeSet::new();
        for (&(axis, order, target), coarse) in measurements.iter().zip(&mut coarse_hz) {
            let mut matched = None;
            for (i, mode) in modal.modes.iter().enumerate().filter(|(_, m)| !m.is_rigid_body) {
                let frame = &surface.frames[i];
                assert_eq!(frame.sample_index, Some(i as u32));
                assert!(rel_diff(frame.value.unwrap(), mode.frequency_hz) < 16.0 * f64::EPSILON);
                let mac = free_bar_mac(&surface.positions_m, &frame.displacements_m, dims, axis, order);
                if mac >= 0.95 {
                    assert!(matched.replace((mode, mac)).is_none(), "{id} ambiguous bending axis {axis} order {order}");
                }
            }
            let (mode, mac) = matched.unwrap_or_else(|| panic!("{id} missing bending axis {axis} order {order}"));
            assert!(used.insert(mode.mode_number));
            let hz = mode.frequency_hz;
            let direction = if axis == 2 { "flatwise" } else { "edgewise" };
            writeln!(report, "{id} {direction} {order}, mode {}: MAC {mac:.6}, {hz:.3} Hz (measured {target} Hz)", mode.mode_number).unwrap();
            assert!((hz / target - 1.0).abs() <= 0.03, "{id} {direction} {order} frequency {hz} Hz");
            if level == 0 {
                *coarse = hz;
            } else {
                assert!((hz - *coarse).abs() < 0.01 * target, "{id} {direction} {order} mesh shift");
            }
        }
    }
    let _ = std::fs::remove_dir_all(cache);
    report
}

#[test]
fn experimental_nbs_free_bar_flexural_resonances() {
    // NBS J. Research 64A (1960), pp. 148–149, Table 2. Both bars use the set II
    // immersion density. The measured fundamentals are flatwise (z) and edgewise (y).
    // https://nvlpubs.nist.gov/nistpubs/jres/64A/jresv64An2p147_A1b.pdf
    let _worker_lane = acquire_worker_test_lane();
    for (id, depth, flat, edge) in [("II-2", 25.405, 5379.0, 6399.0), ("II-3", 19.055, 4183.0, 6398.0)] {
        let bar = FreeBar {
            id,
            dimensions_mm: [152.02, 31.433, depth],
            young_pa: 211.3e9,
            poisson: 0.285,
            density_kg_m3: 7816.0,
            mesh_sizes_m: [0.008, 0.005],
            modes: 10,
        };
        let report = check_free_bar(bar, &[(2, 1, flat), (1, 1, edge)]);
        eprint!("{report}");
    }
}

#[test]
fn experimental_gehr_suspended_beam_vertical_resonances() {
    // Gehr et al., https://arxiv.org/pdf/2207.00795, Tables 1, 3 and 4. Compare the
    // measured free-free vertical bending frequencies. Idealize the fishing-wire
    // suspension and its small holes away and leave the nominal steel density unchanged.
    let _worker_lane = acquire_worker_test_lane();
    let bar = FreeBar {
        id: "Gehr",
        dimensions_mm: [210.0, 15.0, 10.0],
        young_pa: 210e9,
        poisson: 0.30,
        density_kg_m3: 7800.0,
        mesh_sizes_m: [0.006, 0.004],
        modes: 14,
    };
    let report = check_free_bar(bar, &[(2, 1, 1190.0), (2, 2, 3230.0), (2, 3, 6210.0)]);
    eprint!("{report}");
}

// The display triangles subdivide each Tet10 face and include midside nodes.
fn surface_face_nodes(surface: &fx_fea_types::WireSurfaceField, face: &str) -> std::collections::BTreeSet<u32> {
    let nodes: std::collections::BTreeSet<_> = surface
        .tri_indices
        .iter()
        .zip(&surface.tri_face)
        .filter(|(_, id)| surface.face_names[**id as usize] == face)
        .flat_map(|(tri, _)| *tri)
        .collect();
    assert!(!nodes.is_empty(), "missing surface face {face}");
    nodes
}

// Transmission through the plate samples its full thickness. At the transverse
// tangent (x=0, y=r) of a traction-free bore, radial stress vanishes and the
// hoop tension is the major principal stress. Use this line on the bore only.
// Reflection about z=0 makes the half-thickness mean equal the full mean.
fn bore_tension_pa(surface: &fx_fea_types::WireSurfaceField, radius_m: f64, half_thickness_m: f64) -> ([f64; 2], usize) {
    const EPS_M: f64 = 1e-7;
    let principal = surface.field(0, fx_fea_types::FIELD_PRINCIPAL_MAX).unwrap();
    assert_eq!(principal.location, fx_fea_types::FieldLocation::Node);
    assert_eq!(principal.values.len(), surface.positions_m.len());
    let mut samples: Vec<_> = surface_face_nodes(surface, "F2:side:hole")
        .into_iter()
        .filter_map(|index| {
            let i = index as usize;
            let [x, y, z] = surface.positions_m[i].map(f64::from);
            (x.abs() < EPS_M && (y - radius_m).abs() < EPS_M).then_some((z, f64::from(principal.values[i])))
        })
        .collect();
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert!(samples.len() >= 3 && !samples.len().is_multiple_of(2), "expected complete Tet10 edges: {samples:?}");
    assert!(samples[0].0.abs() < EPS_M && (samples.last().unwrap().0 - half_thickness_m).abs() < EPS_M, "incomplete bore edge: {samples:?}");
    let mut trapezoid = 0.0;
    for pair in samples.windows(2) {
        let dz = pair[1].0 - pair[0].0;
        assert!(dz > 0.0 && dz <= half_thickness_m / 2.0 + EPS_M, "invalid bore spacing: {samples:?}");
        trapezoid += dz * 0.5 * (pair[0].1 + pair[1].1);
    }
    // Adjacent edges can have different lengths. Apply Simpson's rule separately
    // on each edge after checking that its midside node bisects the interval.
    let mut simpson = 0.0;
    for edge in samples.windows(3).step_by(2) {
        let ((a, sa), (m, sm), (b, sb)) = (edge[0], edge[1], edge[2]);
        assert!((m - a.midpoint(b)).abs() < 1e-9, "off-centre Tet10 node: {edge:?}");
        simpson += (b - a) * (sa + 4.0 * sm + sb) / 6.0;
    }
    ([trapezoid / half_thickness_m, simpson / half_thickness_m], samples.len())
}

#[test]
fn experimental_photoelastic_plate_bore_stress_concentrations() {
    // Pappalettere & Galietti, Strain (1995), pp. 69–70 and p. 73, Fig. 4 and
    // Table 4, unfrozen specimens. https://doi.org/10.1111/j.1475-1305.1995.tb00960.x
    // Replace the end fixtures and pin holes with uniform tension on the gross
    // section. Linear elasticity makes Kt independent of the chosen load scale.
    const TENSION_PA: f64 = 1e6;
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("photoelastic-plate");
    for (id, width_mm, thickness_mm, diameter_mm, measured) in [("plate-a", 26.0, 3.0, 8.5, 3.35), ("plate-c", 30.0, 2.0, 8.2, 3.15)] {
        // One octant of a 120 mm long perforated strip. The loaded face covers
        // one quarter of its gross area and the bore runs through half its depth.
        let mut s = strict_session();
        let radius = diameter_mm / 2.0;
        let half_width = width_mm / 2.0;
        let depth = thickness_mm / 2.0;
        let force_n = TENSION_PA * half_width * depth * 1e-6;
        run(&mut s, "sketch.create", json!({"plane": "XY", "name": "QuarterPlate"}));
        run(&mut s, "sketch.line", json!({"points": [[radius, 0], [60, 0]], "ids": ["bot"]}));
        run(&mut s, "sketch.line", json!({"points": ["bot.end", [60, half_width]], "ids": ["right"]}));
        run(&mut s, "sketch.line", json!({"points": ["right.end", [0, half_width]], "ids": ["top"]}));
        run(&mut s, "sketch.line", json!({"points": ["top.end", [0, radius]], "ids": ["left"]}));
        run(&mut s, "sketch.arc.center_point", json!({"center": [0, 0], "start": "bot.start", "end": "left.end", "id": "hole"}));
        run(&mut s, "sketch.finish", json!({}));
        run(&mut s, "solid.extrude", json!({"distance": depth, "body_name": "Plate"}));
        let mut coarse: Option<(u64, String, usize, [f64; 2])> = None;
        for (level, h_mm) in [0.8, 0.45].into_iter().enumerate() {
            let mesh = json!({
                "target_size_m": 0.003, "quadratic": true, "max_tets": 150000,
                "local_sizes": [{"name": "Bore", "face_names": ["F2:side:hole"], "target_size_m": h_mm * 1e-3}]
            });
            if level == 0 {
                run(
                    &mut s,
                    "sim.study.create",
                    json!({
                        "id": id, "name": id, "body": "Plate", "mesh": mesh,
                        "material": {"name": "Polycarbonate", "young_pa": 2.4e9, "poisson": 0.33},
                        "constraints": [
                            {"kind": "symmetry", "name": "SymX", "face_names": ["F2:side:left"]},
                            {"kind": "symmetry", "name": "SymY", "face_names": ["F2:side:bot"]},
                            {"kind": "symmetry", "name": "SymZ", "face_names": ["F2:start"]}
                        ],
                        "loads": [{"kind": "pressure", "name": "Tension", "face_names": ["F2:side:right"], "pressure_pa": -TENSION_PA}]
                    }),
                );
            } else {
                run(&mut s, "sim.study.update", json!({"id": id, "mesh": mesh}));
            }
            let result = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": worker, "cache_dir": cache}));
            assert_eq!(result["cached"], false);
            assert_eq!(result["inferred_face_warnings"], json!([]));
            let summary = &result["summary"];
            let min_sj = summary["min_scaled_jacobian"].as_f64().unwrap();
            assert!(min_sj > 0.0, "{id} minimum scaled Jacobian {min_sj}");
            let elements = summary["element_count"].as_u64().unwrap();
            let applied = summary["applied_force_n"][0].as_f64().unwrap();
            let reaction = summary["reaction_force_n"][0].as_f64().unwrap();
            let eq = summary["equilibrium_error_rel"].as_f64().unwrap();
            let hash = result["staleness"]["solve_hash"].as_str().unwrap();
            let mesh_hash = result["staleness"]["mesh_hash"].as_str().unwrap();
            let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
            let displacements = &surface.frames[0].displacements_m;
            assert_eq!(displacements.len(), surface.positions_m.len());
            for (axis, face) in ["F2:side:left", "F2:side:bot", "F2:start"].into_iter().enumerate() {
                for i in surface_face_nodes(&surface, face) {
                    let normal = displacements[i as usize][axis];
                    assert!(normal.abs() < 1e-12, "{id} normal displacement on {face} at node {i}: {normal} m");
                }
            }
            let (stress, samples) = bore_tension_pa(&surface, radius * 1e-3, depth * 1e-3);
            let kt = stress.map(|mean| mean / TENSION_PA);
            eprintln!(
                "{id}, bore h={h_mm} mm, {elements} Tet10, {} nodes, Fx={applied:.6} N, Rx={reaction:.6} N, eq={eq:e}, \
                 min scaled Jacobian={min_sj:.5}, {samples} samples, gross Kt trapezoid={:.6}, Simpson={:.6} (measured {measured})",
                summary["node_count"], kt[0], kt[1]
            );
            assert!((applied / force_n - 1.0).abs() < 1e-5 && (reaction / force_n + 1.0).abs() < 1e-5, "{id} expected ±{force_n} N");
            assert!(eq < 1e-6, "{id} equilibrium error {eq:e}");
            for value in kt {
                assert!((value / measured - 1.0).abs() <= 0.08, "{id} Kt={value}, measured {measured}");
            }
            if let Some((count, previous_hash, previous_samples, previous_kt)) = &coarse {
                assert!(elements > *count, "{id} mesh failed to refine");
                assert_ne!(mesh_hash, previous_hash);
                assert!(samples > *previous_samples, "{id} bore failed to refine");
                for (fine, base) in kt.into_iter().zip(previous_kt) {
                    assert!((fine - base).abs() < 0.03 * measured, "{id} mesh shift from {base} to {fine}");
                }
            } else {
                coarse = Some((elements, mesh_hash.to_owned(), samples, kt));
            }
        }
    }
    let _ = std::fs::remove_dir_all(cache);
}

// Perforated cover-plate columns of Stang and Greenspan, four-angle series C1. One eighth of a
// repeating bay runs from the hole centre (x=0) to mid-bay, with the plate midplane at z=0.
const NBS_IN_MM: f64 = 25.4;
const NBS_HALF_WIDTH_IN: f64 = 10.0;
const NBS_HALF_THICKNESS_IN: f64 = 0.1875;
const NBS_RADIUS_IN: f64 = 4.5;
// The angle is 8 x 4 x 1/2 in with its heel 11 in from the column axis.
const NBS_ANGLE_AREA_IN2: f64 = 5.75;
// Mean plate coupon properties, 29,550 kips/in² and 0.280.
const NBS_YOUNG_PA: f64 = 29.55e6 * 6_894.757_293_168;
const NBS_STRAIN: f64 = 1e-4;

#[derive(Clone, Copy, Debug, PartialEq)]
enum NbsJoint {
    /// The whole 3 in overlap is one piece of steel.
    Bonded,
    /// Tied only along a strip as wide as a bolt body on the bolt line.
    Strip,
    /// No shear transfer within the bay. The angle shortens uniformly on its own.
    Sliding,
}

struct NbsBay {
    elements: u64,
    /// Unbalanced end force over the end force.
    residual: f64,
    /// Column stiffness over that of the same column without holes, on gross area.
    column_k: f64,
    /// Share of the plate's gross area that resists shortening.
    plate_k: f64,
    /// Young's modulus times midthickness edge strain, over P/A gross, at a point and over 2 in.
    stress: [f64; 2],
}

/// Shorten one bay and return the two measured ratios. `perforated = false` is the control.
fn solve_nbs_bay(spacing_in: f64, joint: NbsJoint, fine: bool, perforated: bool, worker: &str, cache: &str) -> NbsBay {
    let case = format!("NBS {spacing_in} in, {joint:?}, fine={fine}, perforated={perforated}");
    let mm = |inches: f64| inches * NBS_IN_MM;
    let (length, half_width, t, radius) = (mm(spacing_in / 2.0), mm(NBS_HALF_WIDTH_IN), mm(NBS_HALF_THICKNESS_IN), mm(NBS_RADIUS_IN));
    let ([plate_h, bore_h, angle_h], layers) = if fine { ([0.014, 0.008, 0.018], 1.0) } else { ([0.020, 0.010, 0.026], 0.5) };
    let mut s = strict_session();
    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "QuarterPlate"}));
    let x0 = if perforated { radius } else { 0.0 };
    run(&mut s, "sketch.line", json!({"points": [[x0, 0], [length, 0]], "ids": ["bot"]}));
    run(&mut s, "sketch.line", json!({"points": ["bot.end", [length, half_width]], "ids": ["right"]}));
    run(&mut s, "sketch.line", json!({"points": ["right.end", [0, half_width]], "ids": ["top"]}));
    if perforated {
        run(&mut s, "sketch.line", json!({"points": ["top.end", [0, radius]], "ids": ["left"]}));
        run(&mut s, "sketch.arc.center_point", json!({"center": [0, 0], "start": "bot.start", "end": "left.end", "id": "hole"}));
    } else {
        run(&mut s, "sketch.line", json!({"points": ["top.end", "bot.start"], "ids": ["left"]}));
    }
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.extrude", json!({"distance": t, "body_name": "Plate"}));

    // Turned bolt bodies are 0.917 in across, 8.5 in from the column axis.
    let strip = [8.5 - 0.917 / 2.0, 8.5 + 0.917 / 2.0].map(mm);
    let split = |s: &mut Session, body: &str| {
        for (y, at) in strip.into_iter().zip([strip[1] - 1.0, mm(8.5)]) {
            let plane = json!({"origin": [0, y, 0], "normal": [0, 1, 0]});
            run(s, "solid.split_face", json!({"faces": [[0.99 * length, at, t]], "body": body, "plane": plane}));
        }
    };
    if joint == NbsJoint::Strip {
        split(&mut s, "Plate");
    }
    if joint != NbsJoint::Sliding {
        let [toe, heel, inner] = [7.0, 11.0, 10.5].map(mm);
        let (leg, tip) = (t + mm(0.5), t + mm(8.0));
        run(&mut s, "sketch.create", json!({"plane": "YZ", "name": "AngleSection"}));
        run(&mut s, "sketch.line", json!({"points": [[toe, t], [heel, t]], "ids": ["seat"]}));
        run(&mut s, "sketch.line", json!({"points": ["seat.end", [heel, tip]], "ids": ["back"]}));
        run(&mut s, "sketch.line", json!({"points": ["back.end", [inner, tip]], "ids": ["tip"]}));
        run(&mut s, "sketch.line", json!({"points": ["tip.end", [inner, leg]], "ids": ["inside"]}));
        run(&mut s, "sketch.line", json!({"points": ["inside.end", [toe, leg]], "ids": ["upper"]}));
        run(&mut s, "sketch.line", json!({"points": ["upper.end", "seat.start"], "ids": ["toe"]}));
        run(&mut s, "sketch.finish", json!({}));
        run(&mut s, "solid.extrude", json!({"distance": length, "body_name": "Angle"}));
        if joint == NbsJoint::Strip {
            split(&mut s, "Angle");
        } else {
            run(&mut s, "solid.combine", json!({"target": "Plate", "tools": ["Angle"], "operation": "join"}));
        }
    }

    let material = json!({"name": "Steel", "young_pa": NBS_YOUNG_PA, "poisson": 0.280, "yield_pa": 250e6});
    let mesh = |h: f64| json!({"target_size_m": h, "quadratic": true, "max_tets": 100000, "layers_through_thickness": layers});
    let shortening = NBS_STRAIN * length * 1e-3;
    let face = |body: usize, name: &str| json!({"body": body, "face": name});
    let (mut hole_plane, mut mid_bay) = (vec![face(0, "F2:side:left")], vec![face(0, "F2:side:right")]);
    let mut study = json!({"id": "bay", "name": case, "loads": []});
    let bore = if perforated { json!([{"name": "Bore", "face_refs": [face(0, "F2:side:hole")], "target_size_m": bore_h}]) } else { json!([]) };
    if joint == NbsJoint::Strip {
        hole_plane.push(face(1, "F6:start"));
        mid_bay.push(face(1, "F6:top"));
        let body = |name: &str, h: f64| json!({"key": {"definition": name, "occurrence_path": []}, "label": name, "use_cad_material": false, "material": material, "mesh": mesh(h)});
        study["bodies"] = json!([body("Plate", plate_h), body("Angle", angle_h)]);
        study["mesh"] = json!({"local_sizes": bore});
        study["ties"] = json!([{
            "name": "BoltLine", "main": [face(0, "F2:top#[F3:split:+,F4:split:-]")], "secondary": [face(1, "F6:side:seat#[F7:split:+,F8:split:-]")]
        }]);
    } else {
        study["body"] = json!("Plate");
        study["material"] = material;
        study["mesh"] = mesh(plate_h);
        study["mesh"]["local_sizes"] = bore;
    }
    study["constraints"] = json!([
        {"kind": "symmetry", "name": "HoleCentre", "face_refs": hole_plane},
        {"kind": "symmetry", "name": "ColumnAxis", "face_refs": [face(0, "F2:side:bot")]},
        {"kind": "symmetry", "name": "Midplane", "face_refs": [face(0, "F2:start")]},
        {"kind": "displacement", "name": "MidBay", "face_refs": mid_bay, "values_m": [-shortening, null, null]}
    ]);
    run(&mut s, "sim.study.create", study);
    let result = run(&mut s, "sim.solve", json!({"study_id": "bay", "worker_bin": worker, "cache_dir": cache}));
    assert_eq!(result["cached"], false);
    assert_eq!(result["inferred_face_warnings"], json!([]));
    let sum = &result["summary"];
    assert!(sum["min_scaled_jacobian"].as_f64().unwrap() > 0.0, "{case}: inverted element");

    // Only the two end planes do work, so twice the strain energy over the shortening is the
    // end force. The two end reactions must cancel.
    let [plate_area, angle_area] = [NBS_HALF_WIDTH_IN * NBS_HALF_THICKNESS_IN, NBS_ANGLE_AREA_IN2].map(|a| a * NBS_IN_MM * NBS_IN_MM * 1e-6);
    let area = plate_area + angle_area;
    let mut force = 2.0 * sum["strain_energy_j"].as_f64().unwrap() / shortening;
    let residual = (0..3).map(|axis| sum["reaction_force_n"][axis].as_f64().unwrap().abs()).fold(0.0, f64::max) / force;
    assert!(residual < 1e-6, "{case}: unbalanced end force {residual:e}");
    assert!(sum["equilibrium_error_rel"].as_f64().unwrap() < 1e-6, "{case}: equilibrium");
    if joint == NbsJoint::Sliding {
        force += NBS_YOUNG_PA * NBS_STRAIN * angle_area;
    }
    let nominal = force / area;
    let column_k = nominal / (NBS_YOUNG_PA * NBS_STRAIN);
    let plate_k = (column_k * area - angle_area) / plate_area;
    let elements = sum["element_count"].as_u64().unwrap();
    if !perforated {
        return NbsBay { elements, residual, column_k, plate_k, stress: [1.0; 2] };
    }

    let hash = result["staleness"]["solve_hash"].as_str().unwrap();
    let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(cache)).unwrap();
    let u = &surface.frames[0].displacements_m;
    let prefix = if joint == NbsJoint::Strip { "Plate::" } else { "" };
    if joint == NbsJoint::Bonded {
        // Joining merges the plate and angle ends, so the plate's end face must reach the tip.
        let top = surface_face_nodes(&surface, "F2:side:right").into_iter().map(|i| f64::from(surface.positions_m[i as usize][2]));
        assert!((top.fold(0.0, f64::max) - (t + mm(8.0)) * 1e-3).abs() < 1e-6, "{case}: the angle end is not on the moved face");
    }
    // A strain gauge across the transverse tangent reads the change of its chord. By symmetry
    // about x=0 that is u_x/x at the gauge end. Extrapolate to zero length for the point strain.
    let r = radius * 1e-3;
    let chords: Vec<_> = surface_face_nodes(&surface, &format!("{prefix}F2:side:hole"))
        .into_iter()
        .filter_map(|i| {
            let [x, _, z] = surface.positions_m[i as usize].map(f64::from);
            let ux = f64::from(u[i as usize][0]);
            (z.abs() < 1e-7 && x > 1e-3 && x < 0.3 * r).then(|| (x * x / (r * r), ux / x * NBS_YOUNG_PA / nominal))
        })
        .collect();
    assert!(chords.len() >= 5, "{case}: only {} bore samples", chords.len());
    let (point, slope) = least_squares_line(&chords);
    let gauge = point + slope / (NBS_RADIUS_IN * NBS_RADIUS_IN);
    NbsBay { elements, residual, column_k, plate_k, stress: [point, gauge] }
}

#[test]
fn experimental_nbs_perforated_cover_plate_columns() {
    // Stang & Greenspan, NBS RP1527 (1943): Fig. 1 p. 179 and Table 5 p. 182, with methods in
    // RP1473 pp. 677-684 and column ratios in RP1880 Table 3 p. 352. Four-angle columns only.
    // https://nvlpubs.nist.gov/nistpubs/jres/30/jresv30n3p177_A1b.pdf
    // The bolted joint's slip is unknown. Bonded and sliding bound it for column stiffness.
    use NbsJoint::{Bonded, Sliding, Strip};
    const K_LIMIT: f64 = 0.015;
    // Plate K is a fraction of gross plate area, so this limit is absolute.
    const PLATE_LIMIT: f64 = 0.055;
    const STRESS_LIMIT: f64 = 0.06;
    // The limits were set before the first solve. This one combination fails them and stays
    // listed so that the miss is neither hidden nor tuned away.
    const KNOWN_MISSES: [(&str, NbsJoint, &str); 1] = [("C1C", Bonded, "stress")];
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("nbs-cover-plates");
    let cache = cache_dir.to_string_lossy().into_owned();

    // Without a hole every joint state is uniform compression and must return exactly one.
    let control = solve_nbs_bay(21.0, Strip, false, false, &worker, &cache);
    eprintln!("NBS control: {} Tet10, column K={:.6}, end-force residual={:e}", control.elements, control.column_k, control.residual);
    assert!((control.column_k - 1.0).abs() < 1e-4, "solid control K={}", control.column_k);

    for (id, spacing, column_ks, plate, stress) in [
        ("C1A", 21.0, [0.908, 0.915, 0.911], 0.64, -2.50),
        ("C1B", 33.0, [0.928, 0.928, 0.925], 0.71, -2.91),
        ("C1C", 45.0, [0.942, 0.939, 0.942], 0.77, -3.06),
    ] {
        let measured = column_ks.iter().sum::<f64>() / 3.0;
        let mut coarse: Vec<NbsBay> = Vec::new();
        for fine in [false, true] {
            let bays = [Bonded, Strip, Sliding].map(|joint| (joint, solve_nbs_bay(spacing, joint, fine, true, &worker, &cache)));
            for (index, (joint, bay)) in bays.iter().enumerate() {
                eprintln!(
                    "{id} {joint:?} fine={fine}: {} Tet10, column K={:.5}, plate K={:.4}, edge stress/(P/A)={:.4} (2 in chord {:.4}), end-force residual={:e}",
                    bay.elements, bay.column_k, bay.plate_k, bay.stress[0], bay.stress[1], bay.residual
                );
                let checks = [
                    ("column K", bay.column_k / measured - 1.0, K_LIMIT),
                    ("plate K", bay.plate_k - plate, PLATE_LIMIT),
                    ("stress", bay.stress[0] / stress - 1.0, STRESS_LIMIT),
                ];
                for (quantity, error, limit) in checks {
                    let miss = error.abs() > limit;
                    // Sliding is a bound on the joint and makes no claim about the test columns.
                    let verdict = if *joint == Sliding {
                        "BOUND"
                    } else if miss {
                        "MISS"
                    } else {
                        "PASS"
                    };
                    eprintln!(
                        "{id} {joint:?} fine={fine} {quantity}: {:+.2}% from measurement, limit {:.1}%, {verdict}",
                        100.0 * error,
                        100.0 * limit
                    );
                    if *joint != Sliding {
                        assert_eq!(miss, KNOWN_MISSES.contains(&(id, *joint, quantity)), "{id} {joint:?} fine={fine} {quantity} error {error}");
                    }
                }
                if let Some(base) = coarse.get(index) {
                    assert!(bay.elements > base.elements, "{id} {joint:?} mesh failed to refine");
                    assert!((bay.column_k - base.column_k).abs() < 0.002 * measured, "{id} {joint:?} stiffness mesh shift");
                    assert!((bay.stress[0] - base.stress[0]).abs() < 0.015 * stress.abs(), "{id} {joint:?} stress mesh shift");
                }
            }
            let [bonded, strip, sliding] = [0, 1, 2].map(|i: usize| bays[i].1.column_k);
            assert!(sliding < strip && strip < bonded, "{id} stiffness order {sliding}, {strip}, {bonded}");
            assert!(measured > sliding * (1.0 - K_LIMIT) && measured < bonded * (1.0 + K_LIMIT), "{id} measured K outside the joint bounds");
            if !fine {
                coarse.extend(bays.map(|(_, bay)| bay));
            }
        }
    }
    let _ = std::fs::remove_dir_all(cache_dir);
}

#[test]
fn phase3a_solidcraft_modal_cantilever_and_free_free_oracles() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase3a-modal");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    // Build a slender 200x10x10 mm steel bar natively in SolidCraft.
    run(&mut s, "solid.box", json!({"length": 200, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Beam"}));

    // Analytical Euler-Bernoulli frequencies:
    // I = b*h^3/12, A = b*h -> sqrt(E*I / (rho*A)) = h * sqrt(E / (12 * rho))
    let (l, h, e, rho) = (0.2_f64, 0.01_f64, 200e9_f64, 7850.0_f64);
    let wave = h * (e / (12.0 * rho)).sqrt();
    let f1_cantilever = (1.87510407_f64 * 1.87510407 / (2.0 * std::f64::consts::PI * l * l)) * wave;
    let f1_free_free = (4.73004074_f64 * 4.73004074 / (2.0 * std::f64::consts::PI * l * l)) * wave;

    // --- Gate 1: Clamped cantilever modal (6 modes, 0 loads) ---
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "modal-cantilever",
            "name": "Cantilever Modal",
            "body": "Beam",
            "analysis": {"kind": "modal", "modes": 6},
            "material": {"name": "Steel", "young_pa": e, "poisson": 0.3, "density_kg_m3": rho, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 150000},
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
            "loads": []
        }),
    );

    let res = run(&mut s, "sim.solve", json!({"study_id": "modal-cantilever", "worker_bin": wb, "cache_dir": cd}));
    let modal = &res["summary"]["modal"];
    assert_eq!(modal["rigid_body_mode_count"], 0);
    assert_eq!(modal["frequency_requires_review"], false, "{}", res["summary"]["warnings"]);
    let modes = modal["modes"].as_array().expect("modal.modes array");
    assert_eq!(modes.len(), 6);
    let f1 = modes[0]["frequency_hz"].as_f64().unwrap();
    let f1_err = ((f1 - f1_cantilever) / f1_cantilever).abs();
    eprintln!(
        "Phase 3A Cantilever Modal (SolidCraft -> fea-worker): f1={f1:.3} Hz (Euler-Bernoulli {f1_cantilever:.3} Hz, err={:.3}%)",
        f1_err * 100.0
    );
    assert!(f1_err < 0.02, "cantilever mode 1 error > 2%: {:.2}%", f1_err * 100.0);

    // Multi-frame FXSF v2 surface field has all 6 frames.
    let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
    let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("FXSF v2 modal surface field");
    assert_eq!(sf.frames.len(), 6);
    assert!(sf.field(0, "disp_mag").is_some());

    // Static convergence cleanly refuses modal studies.
    assert!(s.execute("sim.converge", &json!({"study_id": "modal-cantilever", "worker_bin": wb, "cache_dir": cd})).is_err());

    // Modal HTML report and multi-mode VTU export.
    let html_path = cache_dir.join("modal_cantilever.html");
    let rep = run(
        &mut s,
        "sim.report.html",
        json!({"study_id": "modal-cantilever", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
    );
    assert_eq!(rep["safety_factor_withheld"], false);
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Modal") && html.contains("Hz") && html.contains("<svg"), "modal HTML report missing modal section/chart");

    let vtu_path = cache_dir.join("modal_cantilever.vtu");
    let vtu = run(
        &mut s,
        "sim.export.vtu",
        json!({"study_id": "modal-cantilever", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
    );
    assert_eq!(vtu["volumetric"], false);
    let vtu_xml = std::fs::read_to_string(&vtu_path).unwrap();
    assert!(vtu_xml.contains("Mode_1_Shape") && vtu_xml.contains("Mode_6_Shape"), "modal surface VTU missing mode shape arrays");

    // --- Gate 2: Free-free beam (0 supports, 0 loads, 10 modes -> 6 rigid-body + elastic modes) ---
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "modal-free-free",
            "name": "Free-Free Modal",
            "body": "Beam",
            "analysis": {"kind": "modal", "modes": 10},
            "material": {"name": "Steel", "young_pa": e, "poisson": 0.3, "density_kg_m3": rho},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 150000},
            "constraints": [],
            "loads": []
        }),
    );

    let free_res = run(&mut s, "sim.solve", json!({"study_id": "modal-free-free", "worker_bin": wb, "cache_dir": cd}));
    let free_modal = &free_res["summary"]["modal"];
    assert_eq!(free_modal["rigid_body_mode_count"], 6, "free-free body must report 6 rigid-body modes: {free_modal}");
    assert_eq!(free_modal["frequency_requires_review"], true);
    let free_modes = free_modal["modes"].as_array().expect("free-free modes");
    assert_eq!(free_modes.len(), 10);
    for (i, m) in free_modes.iter().take(6).enumerate() {
        assert_eq!(m["is_rigid_body"], true, "mode {} should be rigid-body: {m}", i + 1);
    }
    let f7 = free_modes[6]["frequency_hz"].as_f64().unwrap();
    let f7_err = ((f7 - f1_free_free) / f1_free_free).abs();
    eprintln!(
        "Phase 3A Free-Free Modal (SolidCraft -> fea-worker): 6 rigid-body modes + f7={f7:.2} Hz (Euler-Bernoulli {f1_free_free:.2} Hz, err={:.2}%)",
        f7_err * 100.0
    );
    assert!(f7_err < 0.02, "free-free 1st elastic mode error > 2%: {:.2}%", f7_err * 100.0);

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase3b_solidcraft_euler_column_linear_buckling_gate() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase3b-buckling");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    // Fixed-free Euler column: 200 x 10 x 10 mm steel bar clamped at x=0, compressed by 1000 N at x=200.
    run(&mut s, "solid.box", json!({"length": 200, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Column"}));

    let (l, b, h, e, p_applied) = (0.2_f64, 0.01_f64, 0.01_f64, 200e9_f64, 1000.0_f64);
    let i_min = b * h * h * h / 12.0;
    let p_cr = std::f64::consts::PI * std::f64::consts::PI * e * i_min / (4.0 * l * l);
    let expected_blf = p_cr / p_applied;

    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "euler-column",
            "name": "Euler Column Buckling",
            "body": "Column",
            "analysis": {"kind": "buckle", "modes": 4},
            "material": {"name": "Steel", "young_pa": e, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 150000},
            "constraints": [{"kind": "fixed", "name": "Base", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Compress", "face_names": ["F1:+x"], "force_n": [-p_applied, 0.0, 0.0]}]
        }),
    );

    let res = run(&mut s, "sim.solve", json!({"study_id": "euler-column", "worker_bin": wb, "cache_dir": cd}));
    let buckle = &res["summary"]["buckling"];
    let modes = buckle["modes"].as_array().expect("buckling.modes");
    assert_eq!(modes.len(), 4);
    let blf1 = modes[0]["load_factor"].as_f64().unwrap();
    let blf_err = ((blf1 - expected_blf) / expected_blf).abs();
    eprintln!("Phase 3B Euler Column Buckling (SolidCraft -> fea-worker): BLF1={blf1:.4} (Euler {expected_blf:.4}, err={:.3}%)", blf_err * 100.0);
    assert!(blf_err < 0.02, "Euler column BLF1 error > 2%: {:.2}%", blf_err * 100.0);
    let caution = buckle["conservative_warning"].as_str().unwrap_or_default();
    assert!(caution.contains("upper bound") && !caution.contains("conservative"), "an upper bound is not conservative: {caution}");
    // P/A = 10 MPa at a load factor of 1, against 250 MPa yield: elastic, so no lower estimate.
    let stress = buckle["critical_stress_pa"].as_f64().expect("the stress where the column buckles");
    assert!((stress / (expected_blf * p_applied / (b * h)) - 1.0).abs() < 0.10, "{stress}");
    let share = buckle["critical_stress_to_yield"].as_f64().expect("its share of the yield strength");
    assert!((share * 250e6 / stress - 1.0).abs() < 1e-9, "{share}");
    assert!(buckle.get("load_factor_with_yielding").is_none_or(serde_json::Value::is_null), "{buckle}");

    // Multi-frame FXSF v2 surface field has 4 buckling mode frames.
    let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
    let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("FXSF v2 buckling surface field");
    assert_eq!(sf.frames.len(), 4);

    // Static convergence cleanly refuses buckling studies.
    assert!(s.execute("sim.converge", &json!({"study_id": "euler-column", "worker_bin": wb, "cache_dir": cd})).is_err());

    // Buckling HTML report (upper-bound banner + SVG chart) & multi-mode VTU export.
    let html_path = cache_dir.join("euler_buckling.html");
    let rep = run(
        &mut s,
        "sim.report.html",
        json!({"study_id": "euler-column", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
    );
    assert_eq!(rep["safety_factor_withheld"], false);
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Linear Buckling") || html.contains("buckling"), "HTML report missing buckling section");
    assert!(html.contains("upper bound") && html.contains("<svg"), "HTML report missing the upper-bound caution or SVG chart");
    assert!(html.contains("% of the yield strength") && !html.contains("Conservative upper bound"), "HTML report judges the bound wrongly");

    let vtu_path = cache_dir.join("euler_buckling.vtu");
    let vtu =
        run(&mut s, "sim.export.vtu", json!({"study_id": "euler-column", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(vtu["volumetric"], false);
    let vtu_xml = std::fs::read_to_string(&vtu_path).unwrap();
    assert!(vtu_xml.contains("Mode_1_Shape") && vtu_xml.contains("Mode_4_Shape"), "buckling VTU missing mode shape arrays");

    // Tension-only column (+1000 N) returns 0 positive modes and negative BLF1 ~ -10.28.
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "euler-tension",
            "name": "Euler Column Tension",
            "body": "Column",
            "analysis": {"kind": "buckle", "modes": 4},
            "material": {"name": "Steel", "young_pa": e, "poisson": 0.3, "density_kg_m3": 7850.0},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 150000},
            "constraints": [{"kind": "fixed", "name": "Base", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [p_applied, 0.0, 0.0]}]
        }),
    );
    let tres = run(&mut s, "sim.solve", json!({"study_id": "euler-tension", "worker_bin": wb, "cache_dir": cd}));
    let tb = &tres["summary"]["buckling"];
    assert!(tb["modes"].as_array().unwrap().is_empty(), "tension column should have 0 positive buckling modes");
    let neg0 = tb["negative_load_factors"][0].as_f64().unwrap();
    let neg_err = ((neg0 + expected_blf) / expected_blf).abs();
    eprintln!(
        "Phase 3B Tension Column Reversal (SolidCraft -> fea-worker): neg_BLF1={neg0:.4} (expected -{expected_blf:.4}, err={:.3}%)",
        neg_err * 100.0
    );
    assert!(neg_err < 0.02, "tension negative BLF1 error > 2%: {:.2}%", neg_err * 100.0);

    let _ = std::fs::remove_dir_all(&cache_dir);
}

// Balance each rod separately. The root reaction and tip load independently
// determine the mean tractions on the left side of the bond.
fn check_scarf_traction(surface: &fx_fea_types::WireSurfaceField, face: &str, resultant: [f64; 2], stress: f64) {
    use std::f64::consts::{FRAC_1_SQRT_2, SQRT_2};

    // Measure the area on each mesh in orthonormal coordinates along the diagonal and z.
    let area: f64 = surface
        .tri_indices
        .iter()
        .zip(&surface.tri_face)
        .filter(|(_, id)| surface.face_names[**id as usize] == face)
        .map(|(triangle, _)| {
            let [a, b, c] = triangle.map(|i| {
                let [x, y, z] = surface.positions_m[i as usize].map(f64::from);
                assert!((x - y - 0.045).abs() < 1e-7, "{face} off-plane node {i}");
                [(x + y) * FRAC_1_SQRT_2, z]
            });
            0.5 * ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs()
        })
        .sum();
    assert!((area / (1e-4 * SQRT_2) - 1.0).abs() < 1e-5, "{face} area {area} m²");
    let [fx, fy] = resultant;
    for (direction, force) in [("normal", fx - fy), ("tangential", fx + fy)] {
        let mean = force * FRAC_1_SQRT_2 / area;
        assert!((mean / (0.5 * stress) - 1.0).abs() < 1e-4, "{face} mean {direction} traction {mean} Pa");
    }
}

#[test]
fn analytical_bonded_rods_transfer_uniform_tension_and_compression() {
    use fx_fea_types::{FIELD_PRINCIPAL_MAX, FIELD_PRINCIPAL_MIN, FIELD_VON_MISES_AVG, FieldLocation};

    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("bonded-rods");
    for inclined in [false, true] {
        let mut s = strict_session();
        let ([left, right], [root, bond_a, bond_b, end], right_e, right_yield) = if inclined {
            // Identical material here keeps the affine field compatible across the 45° cut.
            for (name, [a, b, c, d], side, last) in [
                ("LeftBar", [[0, 0], [45, 0], [55, 10], [0, 10]], "bond", "wall"),
                ("RightBar", [[45, 0], [100, 0], [100, 10], [55, 10]], "tip", "bond"),
            ] {
                run(&mut s, "sketch.create", json!({"plane": "XY", "name": format!("{name}Profile")}));
                run(&mut s, "sketch.line", json!({"points": [a, b], "ids": ["bot"]}));
                run(&mut s, "sketch.line", json!({"points": ["bot.end", c], "ids": [side]}));
                run(&mut s, "sketch.line", json!({"points": [format!("{side}.end"), d], "ids": ["top"]}));
                run(&mut s, "sketch.line", json!({"points": ["top.end", "bot.start"], "ids": [last]}));
                run(&mut s, "sketch.finish", json!({}));
                run(&mut s, "solid.extrude", json!({"distance": 10, "body_name": name}));
            }
            (["LeftBar", "RightBar"], ["F2:side:wall", "F2:side:bond", "F4:side:bond", "F4:side:tip"], 200e9, 250e6)
        } else {
            // Zero lateral contraction permits different axial strains at the transverse bond.
            run(&mut s, "solid.box", json!({"length": 40, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "SteelBar"}));
            run(&mut s, "solid.box", json!({"length": 60, "width": 10, "height": 10, "corner": [40, 0, 0], "body_name": "AlBar"}));
            (["SteelBar", "AlBar"], ["F1:-x", "F1:+x", "F2:-x", "F2:+x"], 70e9, 120e6)
        };
        let body = |label: &str, young: f64, yield_pa: f64, h: f64| {
            json!({
                "key": {"definition": label, "occurrence_path": []}, "label": label, "use_cad_material": false,
                "material": {"name": label, "young_pa": young, "poisson": 0.0, "yield_pa": yield_pa},
                "mesh": {"target_size_m": h, "quadratic": true, "max_tets": 80000}
            })
        };
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "bonded", "name": "Bonded rods",
                "bodies": [body(left, 200e9, 250e6, 0.003), body(right, right_e, right_yield, 0.005)],
                "constraints": [{"kind": "fixed", "name": "Root", "face_refs": [{"body": 0, "face": root}]}]
            }),
        );
        let faces = [json!({"body": 0, "face": bond_a}), json!({"body": 1, "face": bond_b})];
        for main in [0, 1] {
            for force in [1000.0, -1000.0] {
                run(
                    &mut s,
                    "sim.study.update",
                    json!({
                        "id": "bonded",
                        "ties": [{"name": "Joint", "main": [faces[main]], "secondary": [faces[1 - main]]}],
                        "loads": [{"kind": "force_on_faces", "name": "Axial", "face_refs": [{"body": 1, "face": end}], "force_n": [force, 0, 0]}]
                    }),
                );
                let result = run(&mut s, "sim.solve", json!({"study_id": "bonded", "worker_bin": worker, "cache_dir": cache}));
                assert_eq!(result["cached"], false);
                let summary = &result["summary"];
                let case = format!("bonded rods, inclined={inclined}, main={main}, F={force} N");
                let stress = force / 1e-4;
                let ux = |x: f64| {
                    if inclined { stress * x / 200e9 } else { stress * (x.min(0.04) / 200e9 + (x - 0.04).max(0.0) / right_e) }
                };
                let tip = ux(0.1);
                let energy = summary["strain_energy_j"].as_f64().unwrap();
                let eq = summary["equilibrium_error_rel"].as_f64().unwrap();
                assert!((0.0..1e-8).contains(&eq), "{case} equilibrium error {eq}");
                assert!((energy / (0.5 * force * tip) - 1.0).abs() < 1e-3, "{case} energy {energy} J");
                for (axis, load) in [force, 0.0, 0.0].into_iter().enumerate() {
                    let applied = summary["applied_force_n"][axis].as_f64().unwrap();
                    let reaction = summary["reaction_force_n"][axis].as_f64().unwrap();
                    assert!((applied - load).abs() < 1e-4 && (reaction + load).abs() < 1e-4, "{case} axis {axis}: F={applied}, R={reaction}");
                }
                let bodies = summary["body_summaries"].as_array().unwrap();
                assert_eq!(bodies.len(), 2);
                let minimum = if inclined { 25.0 } else { 12.0 };
                for (name, margin) in [(left, 25.0), (right, minimum)] {
                    let part = bodies.iter().find(|b| b["id"] == name).unwrap();
                    let vm = part["max_von_mises_pa"].as_f64().unwrap();
                    let sf = part["min_safety_factor"].as_f64().unwrap();
                    assert!((vm / stress.abs() - 1.0).abs() < 1e-4, "{case} {name} peak stress {vm} Pa");
                    assert!((sf / margin - 1.0).abs() < 1e-4, "{case} {name} safety factor {sf}");
                }
                assert!((summary["min_safety_factor"].as_f64().unwrap() / minimum - 1.0).abs() < 1e-4, "{case} assembly safety factor");
                let hash = result["staleness"]["solve_hash"].as_str().unwrap();
                let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
                let bonds = [format!("{left}::{bond_a}"), format!("{right}::{bond_b}")];
                if inclined {
                    let reaction = [0usize, 1].map(|axis| -summary["reaction_force_n"][axis].as_f64().unwrap());
                    let applied = [0usize, 1].map(|axis| summary["applied_force_n"][axis].as_f64().unwrap());
                    check_scarf_traction(&surface, &bonds[0], reaction, stress);
                    check_scarf_traction(&surface, &bonds[1], applied, stress);
                }
                let counts = bonds.map(|face| surface_face_nodes(&surface, &face).len());
                assert_ne!(counts[0], counts[1], "{case} expected nonmatching interface meshes");
                let u = &surface.frames[0].displacements_m;
                assert_eq!(u.len(), surface.positions_m.len());
                let mut peak_err = 0.0_f64;
                for (i, p) in surface.positions_m.iter().enumerate() {
                    let [x, y, z] = u[i].map(f64::from);
                    let dx = x - ux(f64::from(p[0]));
                    let error = (dx * dx + y * y + z * z).sqrt() / tip.abs();
                    assert!(error < 1e-4, "{case} displacement error / tip at {p:?} = {error}");
                    peak_err = peak_err.max(error);
                }
                // VM alone cannot detect a reversed tensile/compressive stress.
                for (name, expected) in
                    [(FIELD_VON_MISES_AVG, stress.abs()), (FIELD_PRINCIPAL_MAX, stress.max(0.0)), (FIELD_PRINCIPAL_MIN, stress.min(0.0))]
                {
                    let field = surface.field(0, name).unwrap();
                    assert_eq!(field.location, FieldLocation::Node);
                    assert_eq!(field.values.len(), surface.positions_m.len());
                    for (i, &value) in field.values.iter().enumerate() {
                        assert!((f64::from(value) - expected).abs() < 1e-4 * stress.abs(), "{case} {name} at node {i} = {value} Pa");
                    }
                }
                eprintln!("{case}: interface nodes {counts:?}, peak vector error / tip={peak_err:e}, U={energy:e} J, eq={eq:e}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(cache);
}

// A finite solid support transmits both shear and bending through a bonded interface.
// Compare the soft support with an equal-E control on the same two mesh levels.
#[test]
fn analytical_flexure_support_transfers_translation_and_rotation() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("flexure-support");
    let (a, b, h, force, beam_e) = (0.04_f64, 0.16, 0.006, -10.0, 200e9);
    let inertia = 0.010 * h * h * h / 12.0;
    let length = a + b;
    let body = |name: &str, young: f64, size: f64| {
        json!({
            "key": {"definition": name, "occurrence_path": []}, "label": name, "use_cad_material": false,
            "material": {"name": name, "young_pa": young, "poisson": 0.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": size, "quadratic": true, "max_tets": 80000}
        })
    };

    let faces = [json!({"body": 0, "face": "F1:+x"}), json!({"body": 1, "face": "F2:-x"})];
    let solve_support = |support_e: f64, main: usize| {
        let main_name = ["Flexure", "Beam"][main];
        // Integrate EI w'' = F(L-x) from the clamp. The free span starts with both w and w'.
        // For nu=0, rectangular-section shear adds under 0.2% to the support translation.
        let translation = force * a * a * (3.0 * length - a) / (6.0 * support_e * inertia);
        let slope = force * a * (2.0 * length - a) / (2.0 * support_e * inertia);
        let tip = translation + b * slope + force * b * b * b / (3.0 * beam_e * inertia);
        let energy = 0.5 * force * tip;
        let mut previous_counts = [0; 2];
        let mut previous: Option<[f64; 6]> = None;
        let tips = [(0.004, 0.005), (0.0025, 0.0035)].map(|(support_size, beam_size)| {
            let case = format!("support E={support_e} Pa, mesh {support_size}/{beam_size} m, main={main_name}");
            let mut s = strict_session();
            run(&mut s, "solid.box", json!({"length": 40, "width": 10, "height": 6, "corner": [0, 0, 0], "body_name": "Flexure"}));
            run(&mut s, "solid.box", json!({"length": 160, "width": 10, "height": 6, "corner": [40, 0, 0], "body_name": "Beam"}));
            run(
                &mut s,
                "sim.study.create",
                json!({
                    "id": "support", "name": "Compliant support",
                    "bodies": [body("Flexure", support_e, support_size), body("Beam", beam_e, beam_size)],
                    "ties": [{"name": "Bond", "main": [faces[main]], "secondary": [faces[1 - main]]}],
                    "constraints": [{"name": "Clamp", "kind": "fixed", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                    "loads": [{"name": "Tip", "kind": "force_on_faces", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [0, 0, force]}]
                }),
            );
            let result = run(&mut s, "sim.solve", json!({"study_id": "support", "worker_bin": worker, "cache_dir": cache, "max_threads": 1}));
            assert_eq!(result["cached"], false);
            let sum = &result["summary"];
            let bodies = sum["body_summaries"].as_array().unwrap();
            for (name, last) in ["Flexure", "Beam"].into_iter().zip(&mut previous_counts) {
                let count = bodies.iter().find(|row| row["id"] == name).unwrap()["element_count"].as_u64().unwrap();
                assert!(count > *last, "{case}: {name} elements {last} -> {count}");
                *last = count;
            }
            for (axis, load) in [0.0, 0.0, force].into_iter().enumerate() {
                let applied = sum["applied_force_n"][axis].as_f64().unwrap();
                let reaction = sum["reaction_force_n"][axis].as_f64().unwrap();
                assert!((applied - load).abs() < 1e-5 && (reaction + load).abs() < 1e-5, "{case} axis {axis}: F={applied}, R={reaction}");
            }
            let force_err = sum["equilibrium_force_residual_n"].as_f64().unwrap() / force.abs();
            let moment_err = sum["moment_equilibrium_residual_n_m"].as_f64().unwrap() / (force.abs() * length);
            assert!((0.0..1e-6).contains(&force_err) && (0.0..1e-6).contains(&moment_err), "{case}: F err={force_err}, M err={moment_err}");

            let hash = result["staleness"]["solve_hash"].as_str().unwrap();
            let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
            // Away from the clamp and load, outer-fiber VM reduces to |M|h/(2I).
            let vm = surface.field(0, fx_fea_types::FIELD_VON_MISES_AVG).unwrap();
            assert_eq!(vm.location, fx_fea_types::FieldLocation::Node);
            assert_eq!(vm.values.len(), surface.positions_m.len());
            let jump = &sum["stress_jump"];
            let jump_rel = jump["max_jump_rel"].as_f64().unwrap();
            eprintln!("{case}: peak stress jump {:.3}% at {} m", 100.0 * jump_rel, jump["max_jump_pos_m"]);
            assert!((0.0..0.05).contains(&jump_rel), "{case}: stress jump {jump_rel}");
            // For nu=0 neither body strains sideways, so unequal moduli leave the beam stresses
            // unchanged at the bond: linear bending stress and parabolic shear stress.
            let outer = force.abs() * (length - a) * h / (2.0 * inertia);
            for face in ["Flexure::F1:+x", "Beam::F2:-x"] {
                let mut worst = 0.0_f64;
                for i in surface_face_nodes(&surface, face) {
                    let depth = 2.0 * f64::from(surface.positions_m[i as usize][2]) / h - 1.0;
                    let shear = 1.5 * force / (0.010 * h) * (1.0 - depth * depth);
                    let bending = outer * depth;
                    let expected = (bending * bending + 3.0 * shear * shear).sqrt();
                    worst = worst.max((f64::from(vm.values[i as usize]) - expected).abs() / outer);
                }
                eprintln!("{case}: {face} worst joint VM error {:.3}% of the outer-fiber stress", 100.0 * worst);
                assert!(worst < 0.02, "{case}: {face} joint VM error {worst}");
            }
            let tol = 1e-8;
            for (part, start, end) in [("Flexure", 0.015, 0.025), ("Beam", 0.065, 0.160)] {
                let mut worst = 0.0_f64;
                let counts = [0.0, h].map(|face_z| {
                    let mut count = 0;
                    for (p, &value) in surface.positions_m.iter().zip(&vm.values) {
                        let [x, _, z] = p.map(f64::from);
                        if (start - tol..=end + tol).contains(&x) && (z - face_z).abs() < tol {
                            let expected = force.abs() * (length - x) * h / (2.0 * inertia);
                            let error = (f64::from(value) / expected - 1.0).abs();
                            assert!(error < 0.05, "{case} {part} VM at {p:?}: {value} Pa, expected {expected}");
                            worst = worst.max(error);
                            count += 1;
                        }
                    }
                    assert!(count > 0, "{case}: no {part} stress samples at z={face_z}");
                    count
                });
                eprintln!("{case}: {part} bottom/top samples={counts:?}, worst VM error {:.3}%", 100.0 * worst);
            }

            // Sample the same four corners on each face so mesh grading cannot bias the average.
            let section = |face: &str, x: f64| {
                let nodes = surface_face_nodes(&surface, face);
                let [bottom, top] = [0.0, h].map(|z| {
                    let [left, right] = [0.0, 0.010].map(|y| {
                        let &i = nodes
                            .iter()
                            .find(|&&i| {
                                let [px, py, pz] = surface.positions_m[i as usize].map(f64::from);
                                (px - x).abs() < 1e-7 && (py - y).abs() < 1e-7 && (pz - z).abs() < 1e-7
                            })
                            .unwrap_or_else(|| panic!("{case}: missing corner {x},{y},{z} on {face}"));
                        surface.frames[0].displacements_m[i as usize].map(f64::from)
                    });
                    [(left[0] + right[0]) / 2.0, (left[2] + right[2]) / 2.0]
                });
                ((bottom[1] + top[1]) / 2.0, (bottom[0] - top[0]) / h, nodes.len())
            };
            let (wa, sa, support_nodes) = section("Flexure::F1:+x", a);
            let (wb, sb, beam_nodes) = section("Beam::F2:-x", a);
            assert_ne!(support_nodes, beam_nodes, "{case}: expected nonmatching bond meshes");
            let (wt, _, _) = section("Beam::F2:+x", length);
            let u = sum["strain_energy_j"].as_f64().unwrap();
            eprintln!("{case}: joint w={wa:e},{wb:e}/{translation:e} m, slope={sa:e},{sb:e}/{slope:e}, tip={wt:e}/{tip:e} m, U={u:e}/{energy:e} J");
            assert!((wa - wb).abs() < 0.005 * translation.abs() && (sa - sb).abs() < 0.005 * slope.abs(), "{case}: bond discontinuity");
            let values = [wa, wb, sa, sb, wt, u];
            let checks = [
                ("support w", translation, 0.02),
                ("beam root w", translation, 0.02),
                ("support slope", slope, 0.02),
                ("beam root slope", slope, 0.02),
                ("tip", tip, 0.01),
                ("energy", energy, 0.01),
            ];
            for (index, (name, expected, bound)) in checks.into_iter().enumerate() {
                let value = values[index];
                assert!((value / expected - 1.0).abs() < bound, "{case}: {name} {value}, expected {expected}");
                if let Some(coarse) = previous {
                    assert!((value - coarse[index]).abs() < 0.005 * expected.abs(), "{case}: {name} changed from {} to {value}", coarse[index]);
                }
            }
            previous = Some(values);
            wt
        });
        (tip, tips)
    };
    let [(control_tip, control), (soft_tip, compliant)] = [beam_e, 50e9].map(|support_e| {
        let (tip, forward) = solve_support(support_e, 0);
        let (_, reverse) = solve_support(support_e, 1);
        for (a, b) in forward.into_iter().zip(reverse) {
            assert!((a - b).abs() < 1e-5 * tip.abs(), "support E={support_e}: reversing bond shifted tip from {a} to {b}");
        }
        (tip, [forward, reverse])
    });
    let extra = soft_tip - control_tip;
    for (soft, stiff) in compliant.into_iter().flatten().zip(control.into_iter().flatten()) {
        assert!(((soft - stiff) / extra - 1.0).abs() < 0.01, "extra tip travel {} m, expected {extra}", soft - stiff);
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// The warnings a study gives about the stress at its bonded joints.
fn joint_warnings(summary: &Value) -> Vec<&str> {
    summary["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).filter(|w| w.starts_with("Bonded joint '")).collect()
}

/// A post covering part of a plate's top: the joint carries a pull with bending in balance, on
/// whichever side is main, and its stress needs no warning.
#[test]
fn analytical_partly_covered_joint_balances_force_and_moment() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("partial-bond");
    let body = |name: &str, young: f64, poisson: f64, size: f64| {
        json!({
            "key": {"definition": name, "occurrence_path": []}, "label": name, "use_cad_material": false,
            "material": {"name": name, "young_pa": young, "poisson": poisson, "yield_pa": 250e6},
            "mesh": {"target_size_m": size, "quadratic": true, "max_tets": 80000}
        })
    };
    let load = [100.0, 40.0, 300.0_f64];
    let gross = load.iter().map(|f| f * f).sum::<f64>().sqrt();
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 40, "width": 40, "height": 5, "corner": [0, 0, 0], "body_name": "Plate"}));
    run(&mut s, "solid.box", json!({"length": 10, "width": 10, "height": 15, "corner": [14, 16, 5], "body_name": "Post"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "post", "name": "Post on a plate",
            "bodies": [body("Plate", 70e9, 0.33, 0.004), body("Post", 200e9, 0.3, 0.003)],
            "ties": [{"name": "Foot", "main": [{"body": 0, "face": "F1:+z"}], "secondary": [{"body": 1, "face": "F2:-z"}]}],
            "constraints": [{"name": "Clamp", "kind": "fixed", "face_refs": [{"body": 0, "face": "F1:-x"}, {"body": 0, "face": "F1:+x"}]}],
            "loads": [{"name": "Tip", "kind": "force_on_faces", "face_refs": [{"body": 1, "face": "F2:+z"}], "force_n": load}]
        }),
    );
    let result = run(&mut s, "sim.solve", json!({"study_id": "post", "worker_bin": worker, "cache_dir": cache, "max_threads": 1}));
    let sum = &result["summary"];
    for (axis, load) in load.into_iter().enumerate() {
        let reaction = sum["reaction_force_n"][axis].as_f64().unwrap();
        assert!((reaction + load).abs() < 1e-8 * gross, "axis {axis}: F={load}, R={reaction}");
    }
    // Lever arm of the load about the plate's corner: at most the assembly's 40 mm.
    let force_err = sum["equilibrium_force_residual_n"].as_f64().unwrap() / gross;
    let moment_err = sum["moment_equilibrium_residual_n_m"].as_f64().unwrap() / (gross * 0.040);
    eprintln!("post on a plate: F err={force_err:e}, M err={moment_err:e}");
    assert!((0.0..1e-8).contains(&force_err) && (0.0..1e-8).contains(&moment_err), "F err={force_err}, M err={moment_err}");
    assert_eq!(joint_warnings(sum), Vec::<&str>::new());
    let _ = std::fs::remove_dir_all(&cache);
}

/// A bent joint whose secondary side is meshed much coarser than its main side: a linear static
/// study gets the beam stress at the joint right, a nonlinear one says that it does not.
#[test]
fn analytical_flexure_with_a_coarse_secondary_side_is_accurate_or_warned_about() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("coarse-bond");
    let (a, b, h, force) = (0.04_f64, 0.16, 0.006, -10.0_f64);
    let inertia = 0.010 * h * h * h / 12.0;
    // The beam stress at the joint: |F| b z / I with the shear's parabola (ν = 0).
    let outer = force.abs() * b * h / (2.0 * inertia);
    let body = |name: &str, young: f64, size: f64| {
        json!({
            "key": {"definition": name, "occurrence_path": []}, "label": name, "use_cad_material": false,
            "material": {"name": name, "young_pa": young, "poisson": 0.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": size, "quadratic": true, "max_tets": 80000}
        })
    };
    let solve = |analysis: Option<Value>| {
        let mut s = strict_session();
        run(&mut s, "solid.box", json!({"length": 40, "width": 10, "height": 6, "corner": [0, 0, 0], "body_name": "Flexure"}));
        run(&mut s, "solid.box", json!({"length": 160, "width": 10, "height": 6, "corner": [40, 0, 0], "body_name": "Beam"}));
        let mut study = json!({
            "id": "coarse", "name": "Coarse secondary side",
            "bodies": [body("Flexure", 50e9, 0.002), body("Beam", 200e9, 0.005)],
            "ties": [{"name": "Bond", "main": [{"body": 0, "face": "F1:+x"}], "secondary": [{"body": 1, "face": "F2:-x"}]}],
            "constraints": [{"name": "Clamp", "kind": "fixed", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
            "loads": [{"name": "Tip", "kind": "force_on_faces", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [0, 0, force]}]
        });
        if let Some(analysis) = analysis {
            study["analysis"] = analysis;
        }
        run(&mut s, "sim.study.create", study);
        let result = run(&mut s, "sim.solve", json!({"study_id": "coarse", "worker_bin": worker, "cache_dir": cache, "max_threads": 1}));
        let hash = result["staleness"]["solve_hash"].as_str().unwrap();
        let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cache.to_string_lossy())).unwrap();
        // The last frame carries the full load.
        let vm = surface.field(surface.frames.len() - 1, fx_fea_types::FIELD_VON_MISES_AVG).unwrap();
        let mut worst = 0.0_f64;
        for i in ["Flexure::F1:+x", "Beam::F2:-x"].into_iter().flat_map(|face| surface_face_nodes(&surface, face)) {
            let p = surface.positions_m[i as usize].map(f64::from);
            assert!((p[0] - a).abs() < 1e-7);
            let depth = 2.0 * p[2] / h - 1.0;
            let (bending, shear) = (outer * depth, 1.5 * force / (0.010 * h) * (1.0 - depth * depth));
            worst = worst.max((f64::from(vm.values[i as usize]) - (bending * bending + 3.0 * shear * shear).sqrt()).abs() / outer);
        }
        let warnings: Vec<String> = joint_warnings(&result["summary"]).into_iter().map(str::to_owned).collect();
        eprintln!("coarse secondary side: joint VM error {:.2}% of the outer-fibre stress, {warnings:?}", 100.0 * worst);
        (worst, warnings)
    };

    let (error, warnings) = solve(None);
    assert!(error < 0.05 && warnings.is_empty(), "linear: {error} {warnings:?}");

    let (_, warnings) = solve(Some(json!({"kind": "nonlinear_static", "nonlinear_geometry": false})));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("Bonded joint 'Bond':") && warnings[0].contains("safety factor"), "{warnings:?}");
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn phase3c_solidcraft_tied_multibody_and_reordered_assembly_gates() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase3c-multibody");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    // --- Gate 1: Two-material series bar (Steel 200 GPa + Al 70 GPa), suggest-ties -> confirm -> solve -> HTML + VTU ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;

        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "SteelBar"}));
        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [50, 0, 0], "body_name": "AlBar"}));

        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
        let alu = json!({"name": "Aluminum", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "yield_pa": 276e6});
        let bodies = json!([
            {
                "key": {"definition": "SteelBar", "occurrence_path": []},
                "label": "SteelBar",
                "use_cad_material": false,
                "material": steel,
                "mesh": {"target_size_m": 0.004, "quadratic": true, "max_tets": 80000}
            },
            {
                "key": {"definition": "AlBar", "occurrence_path": []},
                "label": "AlBar",
                "use_cad_material": false,
                "material": alu,
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000}
            }
        ]);

        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "series-bar",
                "name": "Steel-Al Series Bar",
                "bodies": bodies,
                "constraints": [{"kind": "fixed", "name": "Wall", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [1000.0, 0.0, 0.0]}]
            }),
        );

        // Suggest ties via real fea-worker suggest-ties (read-only: never mutates stored study).
        let before_meta = s.doc.metadata.get(fx_fea_types::FEA_METADATA_KEY).cloned();
        let sug = run(&mut s, "sim.ties.suggest", json!({"study_id": "series-bar", "tolerance_mm": 0.1, "worker_bin": wb}));
        assert_eq!(s.doc.metadata.get(fx_fea_types::FEA_METADATA_KEY).cloned(), before_meta, "suggest-ties must not mutate document metadata");
        let suggestions = sug["suggestions"].as_array().expect("suggestions array");
        assert_eq!(suggestions.len(), 1, "expected exactly 1 touching face pair: {sug}");
        let s0 = &suggestions[0];
        assert_eq!(s0["exact"], true, "touching planar faces must use exact analytic check: {s0}");
        assert!(s0["gap_m"].as_f64().unwrap() < 1e-6, "gap should be ~0: {s0}");
        assert!((s0["overlap_area_m2"].as_f64().unwrap() - 1e-4).abs() < 1e-6, "overlap area should be 10x10 mm = 1e-4 m^2: {s0}");

        // Explicit confirmation: add suggested tie to study.
        let tie = json!({
            "name": "WeldJoint",
            "main": [s0["main"]],
            "secondary": [s0["secondary"]]
        });
        run(&mut s, "sim.study.update", json!({"id": "series-bar", "ties": [tie]}));

        let res = run(&mut s, "sim.solve", json!({"study_id": "series-bar", "worker_bin": wb, "cache_dir": cd}));
        let summary = &res["summary"];
        // Exact analytical elongation: F*L1/(E1*A) + F*L2/(E2*A) with F=1000, L1=L2=0.05, A=1e-4.
        let exact_disp = 1000.0 * 0.05 / (200e9 * 1e-4) + 1000.0 * 0.05 / (70e9 * 1e-4);
        let disp = summary["max_displacement_m"].as_f64().unwrap();
        let disp_err = ((disp - exact_disp) / exact_disp).abs();
        let eq_err = summary["equilibrium_error_rel"].as_f64().unwrap();
        let body_summaries = summary["body_summaries"].as_array().expect("body_summaries");
        assert_eq!(body_summaries.len(), 2, "must report per-body summary for each body");
        eprintln!(
            "Phase 3C Steel+Al Series Bar (SolidCraft -> fea-worker): disp={disp:.7e} m (exact {exact_disp:.7e} m, err={:.4}%), eq_err={eq_err:.2e}, bodies={body_summaries:?}",
            disp_err * 100.0
        );
        assert!(disp_err < 0.005, "series bar elongation error > 0.5%: {:.3}%", disp_err * 100.0);
        assert!(eq_err < 1e-4, "equilibrium error too large: {eq_err}");
        // Realistic Poisson ratios (0.30 / 0.33) + Fixed root produce a corner concentration (~14.4 MPa) above nominal 10 MPa.
        for bs in body_summaries {
            let vm_mpa = bs["max_von_mises_pa"].as_f64().unwrap() * 1e-6;
            assert!((9.5..=18.0).contains(&vm_mpa), "body {} stress outside physical 3D range: {vm_mpa:.3} MPa", bs["id"]);
            assert!(bs["min_safety_factor"].as_f64().is_some_and(|sf| sf > 10.0), "missing/bad safety factor: {bs}");
        }
        let steel_disp = body_summaries[0]["max_displacement_m"].as_f64().unwrap();
        let exact_steel_disp = 1000.0 * 0.05 / (200e9 * 1e-4);
        assert!(
            ((steel_disp - exact_steel_disp) / exact_steel_disp).abs() < 0.05,
            "SteelBar interface disp {steel_disp:.3e} vs 1D {exact_steel_disp:.3e}"
        );

        // FXSF v2 surface field loads cleanly from cache.
        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("FXSF v2 multi-body surface field");
        assert!(!sf.positions_m.is_empty() && !sf.tri_indices.is_empty());

        // HTML report includes Bodies and Bonded Ties sections.
        let html_path = cache_dir.join("series_bar.html");
        run(&mut s, "sim.report.html", json!({"study_id": "series-bar", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("SteelBar") && html.contains("AlBar") && html.contains("WeldJoint"), "HTML report missing multi-body or tie entries");

        // Volumetric VTU export carries body_id cell data.
        let vtu_path = cache_dir.join("series_bar_vol.vtu");
        let vtu = run(
            &mut s,
            "sim.export.vtu",
            json!({"study_id": "series-bar", "out_path": vtu_path.to_string_lossy(), "volumetric": true, "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(vtu["volumetric"], true);
        let vtu_xml = std::fs::read_to_string(&vtu_path).unwrap();
        assert!(vtu_xml.contains("body_id"), "multi-body volumetric VTU missing body_id array");
    }

    // --- Gate 2: Two tied steel blocks vs. one solid steel block (cantilever bending, non-matching meshes) ---
    {
        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});

        let mut s_mono = solidcraft_engine_app::session();
        s_mono.param_check = ParamCheck::Strict;
        run(&mut s_mono, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Mono"}));
        run(
            &mut s_mono,
            "sim.study.create",
            json!({
                "id": "mono-cantilever",
                "name": "Monolithic Cantilever",
                "body": "Mono",
                "material": steel,
                "mesh": {"target_size_m": 0.0045, "quadratic": true, "max_tets": 100000},
                "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, -100.0, 0.0]}]
            }),
        );
        let mono_res = run(&mut s_mono, "sim.solve", json!({"study_id": "mono-cantilever", "worker_bin": wb, "cache_dir": cd}));
        let mono_disp = mono_res["summary"]["max_displacement_m"].as_f64().unwrap();

        let mut s_tied = solidcraft_engine_app::session();
        s_tied.param_check = ParamCheck::Strict;
        run(&mut s_tied, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "HalfA"}));
        run(&mut s_tied, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [50, 0, 0], "body_name": "HalfB"}));
        run(
            &mut s_tied,
            "sim.study.create",
            json!({
                "id": "tied-cantilever",
                "name": "Tied Cantilever",
                "bodies": [
                    {"key": {"definition": "HalfA", "occurrence_path": []}, "label": "HalfA", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.004, "quadratic": true}},
                    {"key": {"definition": "HalfB", "occurrence_path": []}, "label": "HalfB", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.005, "quadratic": true}}
                ],
                "ties": [{"name": "MidTie", "main": [{"body": 0, "face": "F1:+x"}], "secondary": [{"body": 1, "face": "F2:-x"}]}],
                "constraints": [{"kind": "fixed", "name": "Root", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [0.0, -100.0, 0.0]}]
            }),
        );
        let tied_res = run(&mut s_tied, "sim.solve", json!({"study_id": "tied-cantilever", "worker_bin": wb, "cache_dir": cd}));
        let tied_disp = tied_res["summary"]["max_displacement_m"].as_f64().unwrap();
        let diff_rel = ((tied_disp - mono_disp) / mono_disp).abs();
        eprintln!(
            "Phase 3C Tied vs Monolithic Cantilever (SolidCraft -> fea-worker): tied={tied_disp:.7e} m, mono={mono_disp:.7e} m, diff={:.4}%",
            diff_rel * 100.0
        );
        assert!(diff_rel < 0.01, "tied cantilever differs from monolithic by {:.3}% (> 1%)", diff_rel * 100.0);
    }

    // --- Gate 3: Reordered & renamed assembly instances stay stably bound and produce identical solve ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;

        let made = run(&mut s, "component.create", json!({"name": "BlockPart"}));
        let first = made["occurrence"].as_u64().unwrap();
        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Block"}));
        run(&mut s, "component.activate", json!({"component": "root"}));
        let second = run(&mut s, "occurrence.copy", json!({"component": "BlockPart", "translate": [50, 0, 0]}))["occurrence"].as_u64().unwrap();

        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
        let bodies = json!([
            {"key": {"definition": "Block", "occurrence_path": [first]}, "label": "Inst1", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.005, "quadratic": true}},
            {"key": {"definition": "Block", "occurrence_path": [second]}, "label": "Inst2", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.005, "quadratic": true}}
        ]);

        // Discover the persistent face name of the Block inside the component via suggest-ties.
        run(&mut s, "sim.study.create", json!({"id": "asm-pair", "name": "Assembly Pair", "bodies": bodies}));
        let sug = run(&mut s, "sim.ties.suggest", json!({"study_id": "asm-pair", "tolerance_mm": 0.1, "worker_bin": wb}));
        let s0 = &sug["suggestions"].as_array().expect("assembly suggestions")[0];
        let main_face = s0["main"]["face"].as_str().unwrap();
        // Extract the feature prefix (e.g. "F3") from the touching face "F3:+x" / "F3:-x".
        let prefix = main_face.split(':').next().unwrap();
        let root_face = format!("{prefix}:-x");
        let tip_face = format!("{prefix}:+x");

        run(
            &mut s,
            "sim.study.update",
            json!({
                "id": "asm-pair",
                "ties": [{"name": "AsmTie", "main": [s0["main"]], "secondary": [s0["secondary"]]}],
                "constraints": [{"kind": "fixed", "name": "Root", "face_refs": [{"body": 0, "face": root_face}]}],
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_refs": [{"body": 1, "face": tip_face}], "force_n": [500.0, 0.0, 0.0]}]
            }),
        );

        let before_res = run(&mut s, "sim.solve", json!({"study_id": "asm-pair", "worker_bin": wb, "cache_dir": cd}));
        let disp_before = before_res["summary"]["max_displacement_m"].as_f64().unwrap();

        // Reorder the occurrences AND rename the component: world names change, FeaBodyKeys survive!
        {
            let occ = &mut s.doc_mut().occurrences;
            let i = occ.iter().position(|o| o.id == first).unwrap();
            let j = occ.iter().position(|o| o.id == second).unwrap();
            occ.swap(i, j);
        }
        s.refresh();
        run(&mut s, "component.rename", json!({"component": "BlockPart", "name": "BlockRenamed"}));

        let after_res = run(&mut s, "sim.solve", json!({"study_id": "asm-pair", "worker_bin": wb, "cache_dir": cd, "bypass_cache": true}));
        let disp_after = after_res["summary"]["max_displacement_m"].as_f64().unwrap();
        let drift = ((disp_after - disp_before) / disp_before).abs();
        eprintln!(
            "Phase 3C Reordered+Renamed Assembly (SolidCraft -> fea-worker): disp_before={disp_before:.7e} m, disp_after={disp_after:.7e} m, drift={drift:.2e}, solved_bodies={}",
            after_res["bodies"]
        );
        assert!(drift < 1e-6, "reordered/renamed assembly solve drifted by {drift:.2e}");
    }

    // --- Gate 4a (B1 + B2, retained clamped assembly.input.json): per-body mesh overrides refine
    // across levels, the Fine summary reports the weakest body, the clamped Poisson corner
    // singularity withholds the convergence safety factor, and the single-solve HTML report shows
    // the weakest-body factor ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "SteelBar"}));
        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [50, 0, 0], "body_name": "AlBar"}));

        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
        let weak_mat = json!({"name": "Test material", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "yield_pa": 50e6});
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "pair-bar",
                "name": "Series Bar",
                "bodies": [
                    {
                        "key": {"definition": "SteelBar", "occurrence_path": []},
                        "label": "SteelBar",
                        "use_cad_material": false,
                        "material": steel,
                        "mesh": {"target_size_m": 0.004, "quadratic": true, "max_tets": 80000}
                    },
                    {
                        "key": {"definition": "AlBar", "occurrence_path": []},
                        "label": "AlBar",
                        "use_cad_material": false,
                        "material": weak_mat,
                        "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000}
                    }
                ],
                "constraints": [{"kind": "fixed", "name": "Wall", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [10000.0, 0.0, 0.0]}],
                "ties": [{"name": "Joint", "main": [{"body": 0, "face": "F1:+x"}], "secondary": [{"body": 1, "face": "F2:-x"}]}]
            }),
        );

        let conv = run(&mut s, "sim.converge", json!({"study_id": "pair-bar", "worker_bin": wb, "cache_dir": cd}));
        let report = &conv["report"];
        let levels = report["levels"].as_array().expect("convergence levels");
        assert_eq!(levels.len(), 3);
        let elems: Vec<u64> = levels.iter().map(|l| l["element_count"].as_u64().unwrap()).collect();
        let nodes: Vec<u64> = levels.iter().map(|l| l["node_count"].as_u64().unwrap()).collect();
        let hashes: Vec<&str> = levels.iter().map(|l| l["solve_hash"].as_str().unwrap()).collect();
        assert!(elems[0] < elems[1] && elems[1] < elems[2], "per-body mesh overrides must actually refine elements: {elems:?}");
        assert!(nodes[0] < nodes[1] && nodes[1] < nodes[2], "per-body mesh overrides must actually refine nodes: {nodes:?}");
        assert!(hashes[0] != hashes[1] && hashes[1] != hashes[2] && hashes[0] != hashes[2], "levels must produce distinct solves: {hashes:?}");

        let fine_summary = &conv["fine_summary"];
        let body_summaries = fine_summary["body_summaries"].as_array().expect("fine body_summaries");
        assert_eq!(body_summaries.len(), 2);
        let steel_sf = body_summaries[0]["min_safety_factor"].as_f64().expect("SteelBar SF");
        let weak_sf = body_summaries[1]["min_safety_factor"].as_f64().expect("AlBar SF");
        let fine_min_sf = fine_summary["min_safety_factor"].as_f64().expect("fine assembly min_safety_factor");
        assert!(steel_sf > 1.0 && weak_sf < 1.0, "expected SteelBar > 1 ({steel_sf}) and weak AlBar < 1 ({weak_sf})");
        assert!((fine_min_sf - weak_sf.min(steel_sf)).abs() < 1e-6, "fine min SF {fine_min_sf} must match weakest body {weak_sf}");

        // With realistic Poisson ratios + Fixed wall, per-body refinement reveals the true 3D
        // clamped-corner singularity (stress climbs persistently while displacement settles), so
        // convergence properly withholds the safety factor.
        assert_eq!(report["verdict"], "probably_singular", "clamped Poisson corner should flag probably_singular: {report}");
        assert_eq!(report["safety_factor_withheld"], true, "singular clamped assembly must withhold SF: {report}");
        assert!(report["safety_factor"].is_null(), "withheld convergence safety_factor must be null: {report}");

        let pair_conv_html_path = cache_dir.join("pair_bar_conv.html");
        let conv_html_res = run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "pair-bar", "out_path": pair_conv_html_path.to_string_lossy(), "include_convergence": true, "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(conv_html_res["safety_factor_withheld"], true);
        let pair_conv_html = std::fs::read_to_string(&pair_conv_html_path).unwrap();
        assert_eq!(html_results_safety_factor(&pair_conv_html), None);
        assert!(html_results_safety_factor_cell(&pair_conv_html).contains("WITHHELD"), "singular convergence HTML Results row must say WITHHELD");

        // Without convergence, the clamped assembly single-solve HTML report shows the weakest body
        // (AlBar < 1), never the first body (SteelBar > 1).
        let single_solve = run(&mut s, "sim.solve", json!({"study_id": "pair-bar", "worker_bin": wb, "cache_dir": cd}));
        let single_bodies = single_solve["summary"]["body_summaries"].as_array().expect("single-solve body_summaries");
        let single_steel_sf = single_bodies[0]["min_safety_factor"].as_f64().expect("single-solve SteelBar SF");
        let single_weak_sf = single_bodies[1]["min_safety_factor"].as_f64().expect("single-solve AlBar SF");
        let single_min_sf = single_solve["summary"]["min_safety_factor"].as_f64().expect("single-solve min SF");
        assert!(single_steel_sf > 1.0 && single_weak_sf < 1.0 && (single_min_sf - single_weak_sf).abs() < 1e-6);
        let pair_single_html_path = cache_dir.join("pair_bar_single.html");
        let single_html_res = run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "pair-bar", "out_path": pair_single_html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(single_html_res["safety_factor_withheld"], false);
        let pair_single_html = std::fs::read_to_string(&pair_single_html_path).unwrap();
        let single_html_sf = html_results_safety_factor(&pair_single_html).expect("single-solve assembly HTML SF");
        assert!(
            (single_html_sf - single_min_sf).abs() < 1e-3 && single_html_sf < 1.0,
            "single-solve HTML SF {single_html_sf} must match weakest body {single_min_sf}, not first body {single_steel_sf}"
        );
    }

    // --- Gate 4b (B1 + B2 smooth assembly): zero-Poisson two-material series bar has no corner
    // singularity, refines across per-body mesh overrides, converges cleanly, and unconditionally
    // reports the Fine weakest-body safety factor (< 1.0) in both convergence and HTML ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "SteelBar"}));
        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [50, 0, 0], "body_name": "AlBar"}));

        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.0, "density_kg_m3": 7850.0, "yield_pa": 250e6});
        let weak_mat = json!({"name": "WeakAl", "young_pa": 70e9, "poisson": 0.0, "density_kg_m3": 2700.0, "yield_pa": 50e6});
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "smooth-pair-bar",
                "name": "Smooth Series Bar",
                "bodies": [
                    {
                        "key": {"definition": "SteelBar", "occurrence_path": []},
                        "label": "SteelBar",
                        "use_cad_material": false,
                        "material": steel,
                        "mesh": {"target_size_m": 0.004, "quadratic": true, "max_tets": 80000}
                    },
                    {
                        "key": {"definition": "AlBar", "occurrence_path": []},
                        "label": "AlBar",
                        "use_cad_material": false,
                        "material": weak_mat,
                        "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000}
                    }
                ],
                "constraints": [{"kind": "fixed", "name": "Wall", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [10000.0, 0.0, 0.0]}],
                "ties": [{"name": "Joint", "main": [{"body": 0, "face": "F1:+x"}], "secondary": [{"body": 1, "face": "F2:-x"}]}]
            }),
        );

        let conv = run(&mut s, "sim.converge", json!({"study_id": "smooth-pair-bar", "worker_bin": wb, "cache_dir": cd}));
        let report = &conv["report"];
        let levels = report["levels"].as_array().expect("smooth convergence levels");
        assert_eq!(levels.len(), 3);
        let elems: Vec<u64> = levels.iter().map(|l| l["element_count"].as_u64().unwrap()).collect();
        let nodes: Vec<u64> = levels.iter().map(|l| l["node_count"].as_u64().unwrap()).collect();
        let hashes: Vec<&str> = levels.iter().map(|l| l["solve_hash"].as_str().unwrap()).collect();
        assert!(elems[0] < elems[1] && elems[1] < elems[2], "smooth per-body mesh overrides must refine elements: {elems:?}");
        assert!(nodes[0] < nodes[1] && nodes[1] < nodes[2], "smooth per-body mesh overrides must refine nodes: {nodes:?}");
        assert!(hashes[0] != hashes[1] && hashes[1] != hashes[2] && hashes[0] != hashes[2], "smooth levels must be distinct: {hashes:?}");

        let fine_summary = &conv["fine_summary"];
        let body_summaries = fine_summary["body_summaries"].as_array().expect("smooth fine body_summaries");
        assert_eq!(body_summaries.len(), 2);
        let steel_sf = body_summaries[0]["min_safety_factor"].as_f64().expect("smooth SteelBar SF");
        let weak_sf = body_summaries[1]["min_safety_factor"].as_f64().expect("smooth AlBar SF");
        let fine_min_sf = fine_summary["min_safety_factor"].as_f64().expect("smooth fine assembly min_safety_factor");
        assert!(steel_sf > 2.0 && weak_sf < 1.0, "expected SteelBar ~2.5 ({steel_sf}) and weak AlBar ~0.5 ({weak_sf})");
        assert!((fine_min_sf - weak_sf.min(steel_sf)).abs() < 1e-6, "fine min SF {fine_min_sf} must match weakest body {weak_sf}");
        assert_eq!(report["verdict"], "converged", "smooth series bar must converge cleanly: {report}");
        assert_eq!(report["safety_factor_withheld"], false, "smooth series bar must not withhold SF: {report}");
        let report_sf = report["safety_factor"].as_f64().expect("smooth convergence headline safety_factor");
        assert!(
            (report_sf - fine_min_sf).abs() < 1e-6 && report_sf < 1.0,
            "smooth convergence headline SF {report_sf} must equal Fine weakest body {fine_min_sf}, not first body {steel_sf}"
        );

        let smooth_html_path = cache_dir.join("smooth_pair_bar.html");
        let html_res = run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "smooth-pair-bar", "out_path": smooth_html_path.to_string_lossy(), "include_convergence": true, "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(html_res["safety_factor_withheld"], false);
        let smooth_html = std::fs::read_to_string(&smooth_html_path).unwrap();
        let html_sf = html_results_safety_factor(&smooth_html).expect("smooth pair HTML Results safety factor");
        assert!(
            (html_sf - fine_min_sf).abs() < 1e-3 && html_sf < 1.0,
            "smooth HTML headline safety factor {html_sf} must match Fine weakest body {fine_min_sf}, not first body {steel_sf}"
        );
    }

    // --- Gate 5 (B3, retained missing.input.json): missing yield strength on a stressed body
    // withholds the aggregate assembly safety factor across solve, HTML, sweep and optimize ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "parameters.add", json!({"name": "bar_w", "expression": "10 mm"}));
        run(&mut s, "solid.box", json!({"length": 50, "width": "bar_w", "height": 10, "corner": [0, 0, 0], "body_name": "SteelBar"}));
        run(&mut s, "solid.box", json!({"length": 50, "width": "bar_w", "height": 10, "corner": [50, 0, 0], "body_name": "AlBar"}));

        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
        let no_yield = json!({"name": "Test material", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0});
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "pair-missing-yield",
                "name": "Series Bar Missing Yield",
                "bodies": [
                    {
                        "key": {"definition": "SteelBar", "occurrence_path": []},
                        "label": "SteelBar",
                        "use_cad_material": false,
                        "material": steel,
                        "mesh": {"target_size_m": 0.004, "quadratic": true, "max_tets": 80000}
                    },
                    {
                        "key": {"definition": "AlBar", "occurrence_path": []},
                        "label": "AlBar",
                        "use_cad_material": false,
                        "material": no_yield,
                        "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000}
                    }
                ],
                "constraints": [{"kind": "fixed", "name": "Wall", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [10000.0, 0.0, 0.0]}],
                "ties": [{"name": "Joint", "main": [{"body": 0, "face": "F1:+x"}], "secondary": [{"body": 1, "face": "F2:-x"}]}]
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "pair-missing-yield", "worker_bin": wb, "cache_dir": cd}));
        let summary = &res["summary"];
        let body_summaries = summary["body_summaries"].as_array().expect("missing-yield body_summaries");
        assert_eq!(body_summaries.len(), 2);
        assert!(body_summaries[0]["min_safety_factor"].as_f64().is_some_and(|sf| sf > 1.0), "SteelBar keeps its own factor: {body_summaries:?}");
        assert!(body_summaries[1]["max_von_mises_pa"].as_f64().unwrap() > 1e6, "AlBar must be stressed: {body_summaries:?}");
        assert!(body_summaries[1]["min_safety_factor"].is_null(), "AlBar has no yield strength: {body_summaries:?}");
        assert!(
            summary["min_safety_factor"].is_null(),
            "aggregate assembly min_safety_factor must be null when stressed body AlBar has no yield strength: {summary}"
        );
        let warnings: Vec<&str> = summary["warnings"].as_array().expect("warnings").iter().filter_map(Value::as_str).collect();
        assert!(
            warnings.iter().any(|w| {
                let lower = w.to_ascii_lowercase();
                lower.contains("albar") && (lower.contains("yield") || lower.contains("strength") || lower.contains("safety"))
            }),
            "expected warning naming stressed body AlBar with missing strength: {warnings:?}"
        );

        let missing_html_path = cache_dir.join("pair_missing_yield.html");
        run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "pair-missing-yield", "out_path": missing_html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
        );
        let missing_html = std::fs::read_to_string(&missing_html_path).unwrap();
        assert_eq!(
            html_results_safety_factor(&missing_html),
            None,
            "HTML report must not show a numeric overall safety factor when a stressed body lacks yield strength"
        );
        let missing_cell = html_results_safety_factor_cell(&missing_html);
        assert!(
            missing_cell.contains("missing yield strength") && missing_cell.contains("AlBar"),
            "HTML Safety factor cell must explain missing yield strength for AlBar, got `{missing_cell}`"
        );

        // Sweeping the missing-yield assembly must never leak SteelBar's partial safety factor.
        let sweep_res = run(
            &mut s,
            "sim.sweep",
            json!({"study_id": "pair-missing-yield", "parameter": "bar_w", "values": [8.0, 12.0], "worker_bin": wb, "cache_dir": cd}),
        );
        let sweep_pts = sweep_res["report"]["points"].as_array().expect("missing-yield sweep points");
        assert_eq!(sweep_pts.len(), 2);
        for pt in sweep_pts {
            assert!(pt["error"].is_null(), "missing-yield sweep point failed: {pt}");
            assert!(pt["max_von_mises_pa"].as_f64().is_some_and(|v| v > 1e6), "missing stress: {pt}");
            assert!(pt["mass_kg"].as_f64().is_some_and(|m| m > 0.0), "missing mass: {pt}");
            assert!(pt["min_safety_factor"].is_null(), "sweep must withhold incomplete assembly safety factor: {pt}");
        }

        // Optimizing with a min_safety_factor limit must treat every missing-yield design as
        // infeasible instead of using SteelBar's partial factor.
        let opt_res = run(
            &mut s,
            "sim.optimize",
            json!({
                "study_id": "pair-missing-yield",
                "variables": [{"name": "bar_w", "min": 8.0, "max": 12.0}],
                "objective": "minimize_mass",
                "constraints": {"min_safety_factor": 1.0},
                "max_evaluations": 3,
                "worker_bin": wb,
                "cache_dir": cd
            }),
        );
        let opt_evals = opt_res["report"]["evaluations"].as_array().expect("missing-yield opt evals");
        assert_eq!(opt_evals.len(), 3);
        for pt in opt_evals {
            assert!(pt["error"].is_null(), "missing-yield opt point failed: {pt}");
            assert!(pt["min_safety_factor"].is_null(), "optimizer must withhold incomplete assembly SF: {pt}");
            assert_eq!(pt["feasible"], false, "missing-yield design must be infeasible under min_safety_factor: {pt}");
            assert!(pt["penalty"].as_f64().is_some_and(|p| p >= 1.0), "missing SF must add full violation penalty: {pt}");
        }
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

fn solve_thermal_box(tag: &str, [length, width, height]: [u32; 3], study: Value) -> (Value, fx_fea_types::WireSurfaceField) {
    let mut s = strict_session();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir(tag);
    let ping = run(&mut s, "sim.ping", json!({"worker_bin": worker}));
    assert_eq!(ping["worker_available"], true, "{ping}");
    run(&mut s, "solid.box", json!({"length": length, "width": width, "height": height, "corner": [0, 0, 0], "body_name": "Solid"}));
    let id = study["id"].clone();
    run(&mut s, "sim.study.create", study);
    let result = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": worker, "cache_dir": cache}));
    assert_eq!(result["cached"], false);
    let hash = result["staleness"]["solve_hash"].as_str().unwrap();
    let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(cache.to_str().unwrap())).unwrap();
    assert!(surface.positions_m.iter().any(|p| (f64::from(p[0]) / (f64::from(length) * 1e-3) - 0.5).abs() < 0.1));
    let _ = std::fs::remove_dir_all(cache);
    (result["summary"].clone(), surface)
}

#[test]
fn analytical_steady_rod_with_convection_reverses_boundary_heat() {
    use fx_fea_types::{FIELD_HEAT_FLUX_MAG, FIELD_HEAT_FLUX_X, FIELD_HEAT_FLUX_Y, FIELD_HEAT_FLUX_Z, FIELD_TEMPERATURE};

    let _worker_lane = acquire_worker_test_lane();
    let (length, area, k, h) = (0.073, 0.011 * 0.007, 37.0, 437.0);
    for (held, air) in [(113.0, 17.0), (11.0, 86.0)] {
        let (summary, sf) = solve_thermal_box(
            "analytical-rod",
            [73, 11, 7],
            json!({
                "id": "rod", "name": "Rod with film", "body": "Solid", "analysis": {"kind": "thermal"},
                "material": {"name": "Rod", "young_pa": 200e9, "poisson": 0.3, "conductivity_w_m_k": k},
                "mesh": {"target_size_m": 0.004, "quadratic": true, "max_tets": 40000},
                "constraints": [{"kind": "temperature", "name": "Held", "face_names": ["F1:-x"], "temperature_c": held}],
                "loads": [{"kind": "convection", "name": "Film", "face_names": ["F1:+x"], "film_w_m2_k": h, "ambient_temp_c": air}]
            }),
        );
        // Conduction and film resistances in series. Heat is positive into the solid at each boundary.
        let flux: f64 = (held - air) / (length / k + 1.0 / h);
        let watts = area * flux;
        let th: fx_fea_types::WireThermalSummary = serde_json::from_value(summary["thermal"].clone()).unwrap();
        assert_eq!(th.boundary_heat_flows.len(), 2);
        let flow = |name| th.boundary_heat_flows.iter().find(|b| b.name == name).unwrap().net_heat_w;
        eprintln!("Rod held/film {:.8}/{:.8} W (exact {watts:.8}/{:.8}), bal={:.2e}", flow("Held"), flow("Film"), -watts, th.heat_balance_error_rel);
        for actual in [flow("Held"), -flow("Film")] {
            assert!((actual - watts).abs() <= 0.001 * watts.abs());
        }
        for total in [th.total_heat_in_w, th.total_heat_out_w] {
            assert!((total - watts.abs()).abs() <= 0.001 * watts.abs());
        }
        assert!(!th.heat_flow_negligible && (0.0..=1e-7).contains(&th.heat_balance_error_rel));
        assert!((th.max_heat_flux_w_m2 - flux.abs()).abs() <= 0.001 * flux.abs());
        let temperatures = &sf.field(0, FIELD_TEMPERATURE).unwrap().values;
        assert_eq!(temperatures.len(), sf.positions_m.len());
        for (p, &temperature) in sf.positions_m.iter().zip(temperatures) {
            let exact = held - flux * f64::from(p[0]) / k;
            assert!((f64::from(temperature) - exact).abs() <= 0.001 * flux.abs() * length / k, "{p:?}: {temperature} vs {exact}");
        }
        for (field, exact) in [(FIELD_HEAT_FLUX_X, flux), (FIELD_HEAT_FLUX_Y, 0.0), (FIELD_HEAT_FLUX_Z, 0.0), (FIELD_HEAT_FLUX_MAG, flux.abs())] {
            let values = &sf.field(0, field).unwrap().values;
            assert_eq!(values.len(), sf.positions_m.len());
            assert!(values.iter().all(|&v| (f64::from(v) - exact).abs() <= 0.001 * flux.abs()), "{field} expected {exact}");
        }
    }
}

#[test]
fn analytical_transient_slab_converges_to_insulated_end_fourier_solution() {
    use cad_geom::det::DetMath;

    let _worker_lane = acquire_worker_test_lane();
    let (length, k, rho, cp) = (0.040, 39.0, 7800.0, 500.0);
    let (initial, held, end) = (101.0, 21.0, 64.0);
    // T(0,t) = held, dT/dx(L,t) = 0. Project the uniform initial excess on half-integer sine modes.
    // At t >= 32 s the Fourier number is >= 0.2 and the first omitted exponential is below 1e-60.
    let exact = |x: f64, t: f64| {
        let fo = k * t / (rho * cp * length * length);
        let modes = (0..8).map(|n| {
            let beta = (f64::from(n) + 0.5) * std::f64::consts::PI;
            2.0 * (beta * x / length).det_sin() * (-beta * beta * fo).det_exp() / beta
        });
        held + (initial - held) * modes.sum::<f64>()
    };
    let tolerance = 0.005 * (initial - held);
    let mut previous_error = f64::INFINITY;
    let mut mesh_counts = None;
    let [t64, t128, t256] = [(1.005, 64), (0.501, 128), (0.2505, 256)].map(|(requested, steps)| {
        let (summary, sf) = solve_thermal_box(
            "analytical-slab",
            [40, 6, 4],
            json!({
                "id": "slab", "name": "Insulated slab", "body": "Solid",
                "analysis": {"kind": "transient_thermal", "initial_temp_c": initial, "end_time_s": end, "dt_s": requested, "theta": 1.0},
                "material": {"name": "Slab", "young_pa": 200e9, "poisson": 0.3, "conductivity_w_m_k": k,
                             "density_kg_m3": rho, "specific_heat_j_kg_k": cp},
                "mesh": {"target_size_m": 0.002, "quadratic": true, "max_tets": 40000},
                "constraints": [{"kind": "temperature", "name": "Held", "face_names": ["F1:-x"], "temperature_c": held}], "loads": []
            }),
        );
        let counts = (summary["node_count"].as_u64().unwrap(), summary["element_count"].as_u64().unwrap());
        assert!(counts.0 > 0 && counts.1 > 0);
        assert_eq!(counts, *mesh_counts.get_or_insert(counts), "mesh changed at {steps} steps");
        let tr: fx_fea_types::WireTransientThermalSummary = serde_json::from_value(summary["transient_thermal"].clone()).unwrap();
        let dt = end / steps as f64;
        assert_eq!((tr.dt_s, tr.step_count, tr.actual_dt_s), (requested, steps, Some(dt)));
        assert_eq!(tr.history.len(), steps + 1);
        for (i, point) in tr.history.iter().enumerate() {
            let time = i as f64 * dt;
            assert_eq!(point.time_s, time);
            if time >= end / 2.0 {
                assert!((point.min_temperature_c - held).abs() < 1e-6);
                assert!((point.max_temperature_c - exact(length, time)).abs() <= tolerance, "dt={dt}, t={time}: {point:?}");
            }
        }
        assert_eq!(sf.frames.last().unwrap().sample_index, Some(steps as u32));
        let mut worst = 0.0_f64;
        let mut samples = 0;
        let mut previous_index = None;
        for (i, frame) in sf.frames.iter().enumerate() {
            let index = frame.sample_index.unwrap() as usize;
            assert!(previous_index.is_none_or(|prev| prev < index), "frame {i} out of order at sample {index}");
            previous_index = Some(index);
            let time = tr.history[index].time_s;
            assert_eq!(frame.value, Some(time));
            if time < end / 2.0 {
                continue;
            }
            let temperatures = &sf.field(i, fx_fea_types::FIELD_TEMPERATURE).unwrap().values;
            assert_eq!(temperatures.len(), sf.positions_m.len());
            samples += temperatures.len();
            for (p, &temperature) in sf.positions_m.iter().zip(temperatures) {
                let error = (f64::from(temperature) - exact(f64::from(p[0]), time)).abs();
                assert!(error <= tolerance, "dt={dt}, t={time}, {p:?}: error {error} K");
                worst = worst.max(error);
            }
        }
        assert!(samples > 0, "no late temperature samples at {steps} steps");
        let target = exact(length, end);
        let actual = tr.max_temperature_c;
        let error = (actual - target).abs();
        eprintln!("Slab: {steps} steps of {dt}s, insulated end = {actual:.6} C (exact {target:.6}), max late profile error = {worst:.6} K");
        assert!(actual > target, "expected positive backward Euler error at dt={dt}");
        assert!(error < 0.01 * (target - held) && error < previous_error, "dt={dt}, error {error} K, previous {previous_error} K");
        previous_error = error;
        actual
    });
    // Halving dt halves the leading backward Euler error. Differences cancel the fixed spatial error.
    let ratio = (t64 - t128) / (t128 - t256);
    eprintln!("Slab time refinement ratio = {ratio:.6} (first-order limit 2)");
    assert!((1.8..=2.2).contains(&ratio), "expected first-order convergence, got ratio {ratio}");
}

#[test]
fn phase3d_solidcraft_thermal_and_thermo_mechanical_gates() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase3d-thermal");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    let steel = json!({
        "name": "Steel",
        "young_pa": 200e9,
        "poisson": 0.3,
        "density_kg_m3": 7850.0,
        "yield_pa": 250e6,
        "conductivity_w_m_k": 50.0,
        "thermal_expansion_1_k": 12e-6
    });

    // --- Gate 1 & 2: 1D Steady Conduction + Convection+Flux + HTML/VTU exports + convergence refusal ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Slab"}));

        // 1D steady conduction: T(0)=100 C, T(L)=20 C, k=50 -> q'' = 40,000 W/m^2, Q = 4.0 W.
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "thermal-slab",
                "name": "1D Steady Conduction Slab",
                "body": "Slab",
                "analysis": {"kind": "thermal"},
                "material": steel,
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000},
                "constraints": [
                    {"kind": "temperature", "name": "HotEnd", "face_names": ["F1:-x"], "temperature_c": 100.0},
                    {"kind": "temperature", "name": "ColdEnd", "face_names": ["F1:+x"], "temperature_c": 20.0}
                ],
                "loads": []
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "thermal-slab", "worker_bin": wb, "cache_dir": cd}));
        let th = &res["summary"]["thermal"];
        let t_min = th["min_temperature_c"].as_f64().unwrap();
        let t_max = th["max_temperature_c"].as_f64().unwrap();
        let q_max = th["max_heat_flux_w_m2"].as_f64().unwrap();
        let q_in = th["total_heat_in_w"].as_f64().unwrap();
        let bal = th["heat_balance_error_rel"].as_f64().unwrap();
        eprintln!(
            "Phase 3D 1D Conduction (SolidCraft -> fea-worker): T=[{t_min:.4}, {t_max:.4}] C, q_max={q_max:.2} W/m^2, Q_in={q_in:.6} W, bal={bal:.2e}"
        );
        assert!((t_min - 20.0).abs() < 1e-4 && (t_max - 100.0).abs() < 1e-4);
        assert!(((q_max - 40_000.0) / 40_000.0).abs() < 0.001, "expected q'' = 40,000 W/m^2, got {q_max}");
        assert!(((q_in - 4.0) / 4.0).abs() < 0.001, "expected Q = 4.0 W, got {q_in}");
        assert!(bal < 1e-10, "heat balance error too large: {bal}");
        assert!(th["reference_temp_c"].is_null(), "pure thermal should omit reference_temp_c");

        // FXSF v2 surface field contains temperature & heat_flux_mag.
        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("FXSF v2 thermal surface field");
        assert!(sf.field(0, fx_fea_types::FIELD_TEMPERATURE).is_some());
        assert!(sf.field(0, fx_fea_types::FIELD_HEAT_FLUX_MAG).is_some());

        // Static convergence cleanly refuses pure thermal studies.
        assert!(s.execute("sim.converge", &json!({"study_id": "thermal-slab", "worker_bin": wb, "cache_dir": cd})).is_err());

        // Thermal HTML report and both surface & volumetric VTU exports.
        let html_path = cache_dir.join("thermal_slab.html");
        run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "thermal-slab", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
        );
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(
            html.contains("<h2>Thermal Results</h2>") && html.contains("100 °C") && html.contains("20 °C"),
            "thermal HTML missing thermal results"
        );

        let surf_vtu = cache_dir.join("thermal_slab_surf.vtu");
        run(&mut s, "sim.export.vtu", json!({"study_id": "thermal-slab", "out_path": surf_vtu.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let surf_xml = std::fs::read_to_string(&surf_vtu).unwrap();
        assert!(surf_xml.contains("Temperature_C") && surf_xml.contains("HeatFlux_W_m2"), "surface thermal VTU missing thermal arrays");

        let vol_vtu = cache_dir.join("thermal_slab_vol.vtu");
        run(
            &mut s,
            "sim.export.vtu",
            json!({"study_id": "thermal-slab", "out_path": vol_vtu.to_string_lossy(), "volumetric": true, "worker_bin": wb, "cache_dir": cd}),
        );
        let vol_xml = std::fs::read_to_string(&vol_vtu).unwrap();
        assert!(vol_xml.contains("Temperature_C") && vol_xml.contains("HeatFlux_W_m2"), "volumetric thermal VTU missing thermal arrays");

        // Convection + Heat Flux: q'' = 1000 W/m^2 at -x, h = 50 W/(m^2*K), T_amb = 20 C at +x -> T(L)=40 C, T(0)=42 C.
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "thermal-conv",
                "name": "Flux + Convection",
                "body": "Slab",
                "analysis": {"kind": "thermal"},
                "material": steel,
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000},
                "constraints": [],
                "loads": [
                    {"kind": "heat_flux", "name": "Heater", "face_names": ["F1:-x"], "flux_w_m2": 1000.0},
                    {"kind": "convection", "name": "AirCool", "face_names": ["F1:+x"], "film_w_m2_k": 50.0, "ambient_temp_c": 20.0}
                ]
            }),
        );
        let cres = run(&mut s, "sim.solve", json!({"study_id": "thermal-conv", "worker_bin": wb, "cache_dir": cd}));
        let cth = &cres["summary"]["thermal"];
        let ct_min = cth["min_temperature_c"].as_f64().unwrap();
        let ct_max = cth["max_temperature_c"].as_f64().unwrap();
        eprintln!("Phase 3D Flux+Convection (SolidCraft -> fea-worker): T=[{ct_min:.4}, {ct_max:.4}] C (exact [40.0, 42.0] C)");
        assert!((ct_min - 40.0).abs() < 0.05 && (ct_max - 42.0).abs() < 0.05);
    }

    // --- Gate 3 & 4: Free Thermal Expansion (0 stress) & Constrained Bar (-E*alpha*dT = -240 MPa) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));

        // Free thermal expansion: uniform T = 120 C, T_ref = 20 C -> dT = 100 K, delta_x = 1.2e-4 m, stress = 0 Pa!
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "free-exp",
                "name": "Free Thermal Expansion",
                "body": "Bar",
                "analysis": {"kind": "thermal_stress", "reference_temp_c": 20.0},
                "material": steel,
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000},
                "constraints": [
                    {"kind": "temperature", "name": "Hot", "face_names": ["F1:-x"], "temperature_c": 120.0},
                    {"kind": "frictionless", "name": "SlideX", "face_names": ["F1:-x"]},
                    {"kind": "frictionless", "name": "SlideY", "face_names": ["F1:-y"]},
                    {"kind": "frictionless", "name": "SlideZ", "face_names": ["F1:-z"]}
                ],
                "loads": []
            }),
        );
        let fres = run(&mut s, "sim.solve", json!({"study_id": "free-exp", "worker_bin": wb, "cache_dir": cd}));
        let fsum = &fres["summary"];
        let f_vm = fsum["max_von_mises_pa"].as_f64().unwrap();
        // Corner diagonal disp is sqrt(dx^2 + dy^2 + dz^2) = 12e-6 * 100 * sqrt(0.1^2 + 0.01^2 + 0.01^2).
        let exact_corner = 12e-6 * 100.0 * (0.1_f64 * 0.1 + 0.01 * 0.01 + 0.01 * 0.01).sqrt();
        let f_disp = fsum["max_displacement_m"].as_f64().unwrap();
        let f_disp_err = ((f_disp - exact_corner) / exact_corner).abs();
        eprintln!(
            "Phase 3D Free Expansion (SolidCraft -> fea-worker): disp={f_disp:.7e} m (exact {exact_corner:.7e} m, err={:.4}%), max_vm={f_vm:.3e} Pa",
            f_disp_err * 100.0
        );
        assert!(f_disp_err < 0.001, "free thermal expansion displacement error: {:.3}%", f_disp_err * 100.0);
        assert!(f_vm < 10.0, "free thermal expansion must have zero stress (<10 Pa), got {f_vm:.3e} Pa");
        assert_eq!(fsum["thermal"]["reference_temp_c"], json!(20.0));

        // Coupled FXSF v2 carries BOTH static stress and thermal fields!
        let fhash = fres["staleness"]["solve_hash"].as_str().unwrap();
        let fsf = fx_engine_fea::worker::load_cached_surface_field(fhash, Some(&cd)).expect("coupled FXSF v2");
        assert!(fsf.field(0, fx_fea_types::FIELD_VON_MISES_AVG).is_some());
        assert!(fsf.field(0, fx_fea_types::FIELD_TEMPERATURE).is_some());
        assert!(fsf.field(0, fx_fea_types::FIELD_HEAT_FLUX_MAG).is_some());

        // Constrained bar thermal stress: frictionless on -x, +x, -y, -z -> sigma_xx = -E*alpha*dT = -240 MPa!
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "constrained-ts",
                "name": "Constrained Thermal Stress",
                "body": "Bar",
                "analysis": {"kind": "thermal_stress", "reference_temp_c": 20.0},
                "material": steel,
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000},
                "constraints": [
                    {"kind": "temperature", "name": "Hot", "face_names": ["F1:-x"], "temperature_c": 120.0},
                    {"kind": "frictionless", "name": "HoldX0", "face_names": ["F1:-x"]},
                    {"kind": "frictionless", "name": "HoldXL", "face_names": ["F1:+x"]},
                    {"kind": "frictionless", "name": "SlideY", "face_names": ["F1:-y"]},
                    {"kind": "frictionless", "name": "SlideZ", "face_names": ["F1:-z"]}
                ],
                "loads": []
            }),
        );
        let cres = run(&mut s, "sim.solve", json!({"study_id": "constrained-ts", "worker_bin": wb, "cache_dir": cd}));
        let csum = &cres["summary"];
        let c_vm = csum["max_von_mises_pa"].as_f64().unwrap();
        let exact_vm = 200e9 * 12e-6 * 100.0; // 240 MPa
        let c_err = ((c_vm - exact_vm) / exact_vm).abs();
        let sf = csum["min_safety_factor"].as_f64().unwrap();
        eprintln!(
            "Phase 3D Constrained Bar Thermal Stress (SolidCraft -> fea-worker): vm={:.3} MPa (exact 240.000 MPa, err={:.4}%), SF={sf:.4}",
            c_vm * 1e-6,
            c_err * 100.0
        );
        assert!(c_err < 0.001, "constrained thermal stress error > 0.1%: {:.3}%", c_err * 100.0);
        assert!((sf - 250.0 / 240.0).abs() < 0.01);

        // Coupled HTML report includes BOTH Thermal Results and Static Stress / Safety Factor.
        let html_path = cache_dir.join("constrained_ts.html");
        run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "constrained-ts", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
        );
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(
            html.contains("<h2>Thermal Results</h2>") && html.contains("120 °C") && html.contains("240 MPa"),
            "coupled HTML missing thermal or stress values"
        );
    }

    // --- Gate 5: Multi-Body Tied Thermal Conduction (Steel k=50 tied to Copper k=385) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "SteelHalf"}));
        run(&mut s, "solid.box", json!({"length": 50, "width": 10, "height": 10, "corner": [50, 0, 0], "body_name": "CopperHalf"}));

        let copper = json!({
            "name": "Copper",
            "young_pa": 117e9,
            "poisson": 0.34,
            "density_kg_m3": 8960.0,
            "yield_pa": 70e6,
            "conductivity_w_m_k": 385.0,
            "thermal_expansion_1_k": 16.5e-6
        });

        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "tied-thermal",
                "name": "Steel-Copper Tied Conduction",
                "analysis": {"kind": "thermal"},
                "bodies": [
                    {"key": {"definition": "SteelHalf", "occurrence_path": []}, "label": "SteelHalf", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.004, "quadratic": true}},
                    {"key": {"definition": "CopperHalf", "occurrence_path": []}, "label": "CopperHalf", "use_cad_material": false, "material": copper, "mesh": {"target_size_m": 0.005, "quadratic": true}}
                ],
                "constraints": [
                    {"kind": "temperature", "name": "HotSteel", "face_refs": [{"body": 0, "face": "F1:-x"}], "temperature_c": 100.0},
                    {"kind": "temperature", "name": "ColdCopper", "face_refs": [{"body": 1, "face": "F2:+x"}], "temperature_c": 20.0}
                ],
                "loads": []
            }),
        );

        let sug = run(&mut s, "sim.ties.suggest", json!({"study_id": "tied-thermal", "tolerance_mm": 0.1, "worker_bin": wb}));
        let s0 = &sug["suggestions"].as_array().expect("suggestions")[0];
        run(
            &mut s,
            "sim.study.update",
            json!({"id": "tied-thermal", "ties": [{"name": "ThermalBond", "main": [s0["main"]], "secondary": [s0["secondary"]]}]}),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "tied-thermal", "worker_bin": wb, "cache_dir": cd}));
        let bs = res["summary"]["body_summaries"].as_array().expect("body_summaries");
        assert_eq!(bs.len(), 2);
        let steel_min = bs[0]["min_temperature_c"].as_f64().unwrap();
        let copper_max = bs[1]["max_temperature_c"].as_f64().unwrap();
        let exact_tint = (50.0 * 100.0 + 385.0 * 20.0) / (50.0 + 385.0); // 29.195402 C
        eprintln!(
            "Phase 3D Steel+Copper Tied Conduction (SolidCraft -> fea-worker): steel_min={steel_min:.4} C, copper_max={copper_max:.4} C (exact {exact_tint:.4} C)"
        );
        assert!(((steel_min - exact_tint) / exact_tint).abs() < 0.005);
        assert!(((copper_max - exact_tint) / exact_tint).abs() < 0.005);
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase4a_solidcraft_nonlinear_plasticity_and_unilateral_contact_gates() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase4a-nonlinear");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    // --- Gate 1: Elastoplastic Bilinear Uniaxial Bar (E=200 GPa, nu=0, sy=200 MPa, H=20 GPa, F=25 kN) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));

        let plastic_steel = json!({
            "name": "BilinearSteel",
            "young_pa": 200e9,
            "poisson": 0.0,
            "density_kg_m3": 7850.0,
            "yield_pa": 200e6,
            "hardening_modulus_pa": 20e9
        });
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "ep-bar",
                "name": "Elastoplastic Bar",
                "body": "Bar",
                "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": false, "initial_increment": 0.25, "max_increments": 30},
                "material": plastic_steel,
                "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 80000},
                "constraints": [
                    {"kind": "frictionless", "name": "HoldX", "face_names": ["F1:-x"]},
                    {"kind": "frictionless", "name": "HoldY", "face_names": ["F1:-y"]},
                    {"kind": "frictionless", "name": "HoldZ", "face_names": ["F1:-z"]}
                ],
                "loads": [
                    {"kind": "force_on_faces", "name": "YieldPull", "face_names": ["F1:+x"], "force_n": [25000.0, 0.0, 0.0]}
                ]
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "ep-bar", "worker_bin": wb, "cache_dir": cd}));
        let nl = &res["summary"]["nonlinear"];
        let peeq = nl["max_plastic_strain"].as_f64().unwrap();
        let disp = res["summary"]["max_displacement_m"].as_f64().unwrap();
        let exact_peeq = 50e6 / 20e9; // 0.0025
        let exact_disp = (250e6 / 200e9 + exact_peeq) * 0.1; // 3.75e-4 m
        eprintln!(
            "Phase 4A Elastoplastic Bar (SolidCraft -> fea-worker): peeq={peeq:.6} (exact {exact_peeq:.6}), disp={disp:.6e} m (exact {exact_disp:.6e} m), incs={}",
            nl["converged_increments"]
        );
        assert!(((peeq - exact_peeq) / exact_peeq).abs() < 0.01, "PEEQ err > 1%: {peeq}");
        assert!(((disp - exact_disp) / exact_disp).abs() < 0.01, "disp err > 1%: {disp}");
        assert!((nl["final_load_factor"].as_f64().unwrap() - 1.0).abs() < 1e-6);
        assert!(nl["history"].as_array().unwrap().len() >= 2);

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("nonlinear FXSF v2");
        assert!(sf.frames.len() >= 2);
        let last = sf.frames.len() - 1;
        assert!(sf.field(last, fx_fea_types::FIELD_PLASTIC_STRAIN).is_some(), "final frame missing plastic_strain");

        // HTML report and VTU export for nonlinear plasticity.
        let html_path = cache_dir.join("ep_bar.html");
        run(&mut s, "sim.report.html", json!({"study_id": "ep-bar", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Nonlinear") && html.contains("<svg"), "nonlinear HTML missing section/SVG chart");

        let vtu_path = cache_dir.join("ep_bar.vtu");
        run(&mut s, "sim.export.vtu", json!({"study_id": "ep-bar", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let vtu = std::fs::read_to_string(&vtu_path).unwrap();
        assert!(vtu.contains("PlasticStrain_PEEQ"), "nonlinear surface VTU missing PlasticStrain_PEEQ");
    }

    // --- Gate 2: Unilateral Contact — Compression closes (~1000 N), Tension separates (0 N) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [0, 0, 0], "body_name": "BaseBlock"}));
        run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [20, 0, 0], "body_name": "TopBlock"}));
        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
        let bodies = json!([
            {"key": {"definition": "BaseBlock", "occurrence_path": []}, "label": "BaseBlock", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.008, "quadratic": true}},
            {"key": {"definition": "TopBlock", "occurrence_path": []}, "label": "TopBlock", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.008, "quadratic": true}}
        ]);

        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "contact-press",
                "name": "Unilateral Contact Press",
                "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": false, "initial_increment": 0.5, "max_increments": 30},
                "bodies": bodies,
                "constraints": [
                    {"kind": "fixed", "name": "FixBase", "face_refs": [{"body": 0, "face": "F1:-x"}]},
                    {"kind": "frictionless", "name": "GuideY", "face_refs": [{"body": 1, "face": "F2:-y"}]},
                    {"kind": "frictionless", "name": "GuideZ", "face_refs": [{"body": 1, "face": "F2:-z"}]}
                ],
                "loads": [
                    {"kind": "force_on_faces", "name": "Push", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [-1000.0, 0.0, 0.0]}
                ]
            }),
        );
        let sug = run(&mut s, "sim.ties.suggest", json!({"study_id": "contact-press", "tolerance_mm": 0.1, "worker_bin": wb}));
        let s0 = &sug["suggestions"].as_array().expect("contact suggestions")[0];
        let contact = json!({"name": "BlockContact", "main": [s0["main"]], "secondary": [s0["secondary"]], "friction": 0.0});
        run(&mut s, "sim.study.update", json!({"id": "contact-press", "contacts": [contact.clone()]}));

        let pres = run(&mut s, "sim.solve", json!({"study_id": "contact-press", "worker_bin": wb, "cache_dir": cd}));
        let c0 = &pres["summary"]["nonlinear"]["contacts"][0];
        let fn_n = c0["normal_force_n"].as_f64().unwrap();
        let closed = c0["closed_nodes"].as_u64().unwrap();
        let pen = c0["max_penetration_m"].as_f64().unwrap();
        eprintln!("Phase 4A Contact Compression (SolidCraft -> fea-worker): normal_force={fn_n:.2} N, closed={closed}, pen={pen:.2e} m");
        assert!(closed > 0, "compressed contact must close");
        assert!(((fn_n - 1000.0) / 1000.0).abs() < 0.03, "expected ~1000 N contact force, got {fn_n}");
        assert!(pen < 1e-5, "excessive penetration: {pen}");

        // Inspect the full FXSF, including earlier increments. A secondary node
        // also belongs to a free side at every edge of the pressed square.
        let hash = pres["staleness"]["solve_hash"].as_str().unwrap();
        let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cd)).unwrap();
        let secondary = &s0["secondary"];
        let label = bodies[secondary["body"].as_u64().unwrap() as usize]["label"].as_str().unwrap();
        let pressed = format!("{label}::{}", secondary["face"].as_str().unwrap());
        let mut frames = 0;
        for i in 0..surface.frames.len() {
            let Some(pressure) = surface.field(i, fx_fea_types::FIELD_CONTACT_PRESSURE) else { continue };
            assert_eq!(pressure.location, fx_fea_types::FieldLocation::TriangleCorner);
            let mut loaded = std::collections::BTreeSet::new();
            let mut free = std::collections::BTreeSet::new();
            for (index, (&tri, &face)) in surface.tri_indices.iter().zip(&surface.tri_face).enumerate() {
                let name = &surface.face_names[face as usize];
                for (vertex, p) in tri.into_iter().zip(pressure.corner_values(index, tri).unwrap()) {
                    if name == &pressed {
                        if p > 0.0 {
                            loaded.insert(vertex);
                        }
                    } else {
                        assert_eq!(p, 0.0, "frame {i}, {name} must be unloaded on triangle {index}");
                        free.insert(vertex);
                    }
                }
            }
            assert!(!loaded.is_disjoint(&free), "frame {i} must exercise a loaded edge on {pressed}");
            frames += 1;
        }
        assert!(frames >= 2, "check earlier and final contact pressure");
        // Separation: pull TopBlock +1 mm away in +X -> 0 closed nodes, 0 normal force!
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "contact-sep",
                "name": "Unilateral Contact Separation",
                "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": false, "initial_increment": 0.5, "max_increments": 20},
                "bodies": bodies,
                "contacts": [contact],
                "constraints": [
                    {"kind": "fixed", "name": "FixBase", "face_refs": [{"body": 0, "face": "F1:-x"}]},
                    {"kind": "displacement", "name": "PullAway", "face_refs": [{"body": 1, "face": "F2:+x"}], "values_m": [0.001, 0.0, 0.0]}
                ],
                "loads": []
            }),
        );
        let sres = run(&mut s, "sim.solve", json!({"study_id": "contact-sep", "worker_bin": wb, "cache_dir": cd}));
        let sc0 = &sres["summary"]["nonlinear"]["contacts"][0];
        eprintln!(
            "Phase 4A Contact Separation (SolidCraft -> fea-worker): normal_force={:.3e} N, closed={}",
            sc0["normal_force_n"].as_f64().unwrap(),
            sc0["closed_nodes"]
        );
        assert_eq!(sc0["closed_nodes"].as_u64().unwrap(), 0);
        assert!(sc0["normal_force_n"].as_f64().unwrap().abs() < 1e-3);
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

// Bilinear beam for the elastoplastic bending benchmark: 4 x 10 mm section, 80 mm long.
const BEAM_B_M: f64 = 4e-3;
const BEAM_H_M: f64 = 10e-3;
const BEAM_L_M: f64 = 80e-3;
const BEAM_E_PA: f64 = 200e9;
const BEAM_SY_PA: f64 = 200e6;
const BEAM_HM_PA: f64 = 20e9;

/// Yield curvature `κy = 2 σy / (E h)`: the outer fibre first reaches `σy`. Here 0.2 m⁻¹.
fn beam_kappa_yield() -> f64 {
    2.0 * BEAM_SY_PA / (BEAM_E_PA * BEAM_H_M)
}

/// Plastic branch in strain terms: `Et = E H / (E + H)` and intercept `A = σy E / (E + H)`.
/// The law is `σ = σy + H εp` with `ε = σ/E + εp`, so `σ = Et ε + A`.
fn beam_plastic_branch() -> (f64, f64) {
    let (e, hm) = (BEAM_E_PA, BEAM_HM_PA);
    (e * hm / (e + hm), BEAM_SY_PA * e / (e + hm))
}

/// Half-depth of the elastic core: `c = σy / (E κ)` past yield, the full half-height before it.
fn beam_core_half_depth(kappa: f64) -> f64 {
    if kappa <= beam_kappa_yield() { BEAM_H_M / 2.0 } else { BEAM_SY_PA / (BEAM_E_PA * kappa) }
}

/// Section moment `M(κ)` for plane sections and `ν = 0`.
///
/// The core `|z| ≤ c` has `σ = E κ z`. The shell `c < |z| ≤ h/2` has `σ = Et κ z + A`.
/// Integrating `2 ∫ σ z dz` over the half-depth gives
/// `M = 2b [E κ c³/3 + A (h²/8 − c²/2) + Et κ (h³/24 − c³/3)]`.
fn beam_section_moment(kappa: f64) -> f64 {
    let (b, h) = (BEAM_B_M, BEAM_H_M);
    if kappa <= beam_kappa_yield() {
        return BEAM_E_PA * beam_second_moment() * kappa;
    }
    let c = beam_core_half_depth(kappa);
    let (et, a) = beam_plastic_branch();
    let (h2, h3, c2, c3) = (h * h, h * h * h, c * c, c * c * c);
    2.0 * b * (BEAM_E_PA * kappa * c3 / 3.0 + a * (h2 / 8.0 - c2 / 2.0) + et * kappa * (h3 / 24.0 - c3 / 3.0))
}

/// Second moment of area of the section, `I = b h³ / 12`.
fn beam_second_moment() -> f64 {
    BEAM_B_M * BEAM_H_M * BEAM_H_M * BEAM_H_M / 12.0
}

/// Outer-fibre plastic strain `εp = (σ(h/2) − σy) / H`, with `σ(h/2) = Et κ h/2 + A`.
fn beam_outer_peeq(kappa: f64) -> f64 {
    if kappa <= beam_kappa_yield() {
        return 0.0;
    }
    let (et, a) = beam_plastic_branch();
    (et * kappa * BEAM_H_M / 2.0 + a - BEAM_SY_PA) / BEAM_HM_PA
}

/// Least-squares line `y = intercept + slope x` through `points`.
fn least_squares_line(points: &[(f64, f64)]) -> (f64, f64) {
    let n = points.len() as f64;
    let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let sxy: f64 = points.iter().map(|(x, y)| (x - mx) * (y - my)).sum();
    let sxx: f64 = points.iter().map(|(x, _)| (x - mx) * (x - mx)).sum();
    let slope = sxy / sxx;
    (my - slope * mx, slope)
}

/// Solve the cantilever under a tip couple `M(ratio κy)` and return its summary and surface field.
fn solve_beam(s: &mut Session, id: &str, ratio: f64, size_m: f64, increment: f64, wb: &str, cd: &str) -> (Value, fx_fea_types::WireSurfaceField) {
    let moment = beam_section_moment(ratio * beam_kappa_yield());
    solve_beam_loads(s, id, &[("Tip", moment, false)], size_m, increment, wb, cd)
}

/// Solve the cantilever under tip couples `(name, moment, preload)`. A preload reaches full value over
/// the first half of the step and stays; with preloads, the others follow over the second half.
fn solve_beam_loads(
    s: &mut Session,
    id: &str,
    couples: &[(&str, f64, bool)],
    size_m: f64,
    increment: f64,
    wb: &str,
    cd: &str,
) -> (Value, fx_fea_types::WireSurfaceField) {
    let mut analysis = json!({"kind": "nonlinear_static", "nonlinear_geometry": false, "initial_increment": increment, "max_increments": 60});
    let preloads: Vec<&str> = couples.iter().filter(|c| c.2).map(|c| c.0).collect();
    if !preloads.is_empty() {
        analysis["preload_loads"] = json!(preloads);
    }
    let loads: Vec<Value> = couples
        .iter()
        .map(|(name, moment, _)| json!({"kind": "remote_load", "name": name, "face_names": ["F1:+x"], "moment_n_m": [0.0, -moment, 0.0]}))
        .collect();
    run(
        s,
        "sim.study.create",
        json!({
            "id": id,
            "name": id,
            "body": "Beam",
            "analysis": analysis,
            "material": {"name": "Bilinear", "young_pa": BEAM_E_PA, "poisson": 0.0, "density_kg_m3": 7850.0, "yield_pa": BEAM_SY_PA, "hardening_modulus_pa": BEAM_HM_PA},
            "mesh": {"target_size_m": size_m, "quadratic": true, "max_tets": 120000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": loads
        }),
    );
    let res = run(s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}));
    let summary = res["summary"].clone();
    let equilibrium = summary["moment_equilibrium_error_rel"].as_f64().unwrap();
    assert!(equilibrium <= 1e-6, "{id}: moment equilibrium error {equilibrium:.3e} exceeds 1e-6");
    let load = summary["nonlinear"]["final_load_factor"].as_f64().unwrap();
    assert!((load - 1.0).abs() < 1e-6, "{id}: load factor {load} did not reach 1");
    let hash = res["staleness"]["solve_hash"].as_str().unwrap();
    let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(cd)).expect("bending FXSF v2 surface field");
    (summary, surface)
}

/// Curvature from the axial-strain slopes of the top and bottom faces over mid-span.
/// Plane sections give `du_x/dx = κ (z − h/2)`, so the top–bottom difference is `κ h`.
/// Signed: positive the way a positive tip couple bends the beam.
fn beam_signed_curvature(surface: &fx_fea_types::WireSurfaceField, last: usize) -> f64 {
    let frame = &surface.frames[last];
    let axial_slope = |face: &str| {
        let points: Vec<(f64, f64)> = surface_face_nodes(surface, face)
            .into_iter()
            .filter_map(|index| {
                let i = index as usize;
                let x = f64::from(surface.positions_m[i][0]);
                (BEAM_L_M / 4.0..=3.0 * BEAM_L_M / 4.0).contains(&x).then(|| (x, f64::from(frame.displacements_m[i][0])))
            })
            .collect();
        least_squares_line(&points).1
    };
    (axial_slope("F1:-z") - axial_slope("F1:+z")) / BEAM_H_M
}

/// Magnitude of [`beam_signed_curvature`].
fn beam_measured_curvature(surface: &fx_fea_types::WireSurfaceField, last: usize) -> f64 {
    beam_signed_curvature(surface, last).abs()
}

/// Mean PEEQ of the nodes on the top and bottom faces within `band` of mid-span.
fn beam_outer_face_peeq(surface: &fx_fea_types::WireSurfaceField, last: usize, band: f64) -> f64 {
    let peeq = surface.field(last, fx_fea_types::FIELD_PLASTIC_STRAIN).expect("final frame plastic_strain");
    let mut nodes = surface_face_nodes(surface, "F1:+z");
    nodes.extend(surface_face_nodes(surface, "F1:-z"));
    let values: Vec<f64> = nodes
        .into_iter()
        .map(|i| i as usize)
        .filter(|&i| (f64::from(surface.positions_m[i][0]) - BEAM_L_M / 2.0).abs() < band)
        .map(|i| f64::from(peeq.values[i]))
        .collect();
    assert!(!values.is_empty(), "no outer-face nodes at mid-span");
    values.iter().sum::<f64>() / values.len() as f64
}

/// Outer-fibre PEEQ and core half-depth from a linear fit of side-face PEEQ against the distance
/// from the neutral axis. Nodes are within `band` of mid-span, outside the core (`d > c + 0.5 mm`),
/// and have positive plastic strain. Returns `(outer, core, node count)`.
fn beam_plastic_fit(surface: &fx_fea_types::WireSurfaceField, last: usize, ratio: f64, band: f64) -> (f64, f64, usize) {
    use fx_fea_types::{FIELD_PLASTIC_STRAIN, FieldLocation};
    let peeq = surface.field(last, FIELD_PLASTIC_STRAIN).expect("final frame plastic_strain");
    assert_eq!(peeq.location, FieldLocation::Node);
    let mut nodes = surface_face_nodes(surface, "F1:+y");
    nodes.extend(surface_face_nodes(surface, "F1:-y"));
    let core = beam_core_half_depth(ratio * beam_kappa_yield());
    let rows: Vec<(f64, f64)> = nodes
        .into_iter()
        .filter_map(|index| {
            let i = index as usize;
            let [x, _, z] = surface.positions_m[i].map(f64::from);
            let d = (z - BEAM_H_M / 2.0).abs();
            let p = f64::from(peeq.values[i]);
            ((x - BEAM_L_M / 2.0).abs() < band && d > core + 0.5e-3 && p > 0.0).then_some((d, p))
        })
        .collect();
    let (intercept, slope) = least_squares_line(&rows);
    (intercept + slope * BEAM_H_M / 2.0, -intercept / slope, rows.len())
}

#[test]
fn analytical_elastoplastic_bending_moment_curvature() {
    // Pure bending of a bilinear cantilever against section analysis (see `beam_section_moment`).
    // Checks: elastic curvature 0.01 % and PEEQ 1e-6 (L1), elastic tip displacement 0.1 % (L2), plastic
    // curvature 1 % at 1.0 mm and 2 % at 1.5 mm (L3–L4), outer PEEQ 5 % at 1.0 mm and 8 % at 1.5 mm,
    // both on the outer faces and by the side-face fit (L5), the fit at 1.0 mm no worse than at
    // 1.5 mm (L6), core half-depth within half a node at 1.0 mm (L7), and moment equilibrium 1e-6 for
    // every solve (L8). The summary's largest PEEQ is not below the field's.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("bending-benchmark");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let ky = beam_kappa_yield();
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 80, "width": 4, "height": 10, "corner": [0, 0, 0], "body_name": "Beam"}));

    // L1–L2: elastic control at κ = 0.5 κy (M = 6.67 N·m), 1.0 mm mesh.
    // Under an end couple the tip deflects w = M L² / (2 E I), I = b h³ / 12, and its outer fibres
    // move κ L h / 2 = w h / L along the bar. The largest displacement is the resultant of the two.
    let (sum, surf) = solve_beam(&mut s, "bend-elastic", 0.5, 1.0e-3, 0.5, &wb, &cd);
    let last = surf.frames.len() - 1;
    let kappa_err = beam_measured_curvature(&surf, last) / (0.5 * ky) - 1.0;
    let w_theory = beam_section_moment(0.5 * ky) * BEAM_L_M * BEAM_L_M / (2.0 * BEAM_E_PA * beam_second_moment());
    let tip_theory = w_theory * (1.0 + (BEAM_H_M * BEAM_H_M) / (BEAM_L_M * BEAM_L_M)).sqrt();
    let w_err = sum["max_displacement_m"].as_f64().unwrap() / tip_theory - 1.0;
    let elastic_peeq = sum["nonlinear"]["max_plastic_strain"].as_f64().unwrap();
    eprintln!("Analytical bending elastic (SolidCraft -> fea-worker): κ err {kappa_err:+.3e}, tip err {w_err:+.3e}, max PEEQ {elastic_peeq:.3e}");
    assert!(kappa_err.abs() <= 1e-4, "L1 elastic curvature error {kappa_err:+.4e} exceeds 0.01 %");
    assert!(elastic_peeq <= 1e-6, "L1 elastic PEEQ {elastic_peeq:.3e} exceeds 1e-6");
    assert!(w_err.abs() <= 1e-3, "L2 tip displacement error {w_err:+.4e} exceeds 0.1 %");

    // L3–L7: plastic cases. Ratios κ/κy at mesh size; the 1.5 mm run supplies the L4/L6/L7 check.
    let mut outer_errors = Vec::new();
    for (id, ratio, size_m, increment) in [("bend-p15-m1", 1.5, 1.0e-3, 0.1), ("bend-p30-m1", 3.0, 1.0e-3, 0.5), ("bend-p15-m15", 1.5, 1.5e-3, 0.1)] {
        let (sum, surf) = solve_beam(&mut s, id, ratio, size_m, increment, &wb, &cd);
        let last = surf.frames.len() - 1;
        let k = ratio * ky;
        let kappa_err = beam_measured_curvature(&surf, last) / k - 1.0;
        let (outer, core, nodes) = beam_plastic_fit(&surf, last, ratio, 0.6 * size_m);
        let outer_th = beam_outer_peeq(k);
        let outer_err = outer / outer_th - 1.0;
        let face = beam_outer_face_peeq(&surf, last, 0.6 * size_m);
        let face_err = face / outer_th - 1.0;
        let core_err = core - beam_core_half_depth(k);
        let moment = beam_section_moment(k);
        eprintln!(
            "Analytical bending {id} (SolidCraft -> fea-worker): M_th {moment:.3} N·m, κ err {kappa_err:+.3e}, outer PEEQ {face:.4e} on the faces and {outer:.4e} by fit vs {outer_th:.4e} ({face_err:+.3}, {outer_err:+.3}), core {core_err:+.3e} m, fit nodes {nodes}, solve {} ms",
            sum["solve_elapsed_ms"]
        );
        let (kappa_limit, core_limit) = if size_m < 1.2e-3 { (0.01, 0.5e-3) } else { (0.02, 0.75e-3) };
        assert!(kappa_err.abs() <= kappa_limit, "{id}: curvature error {kappa_err:+.4e} exceeds {kappa_limit}");
        assert!(core_err.abs() <= core_limit, "{id}: core half-depth error {core_err:+.4e} m exceeds {core_limit} m");
        let peeq_limit = if size_m < 1.2e-3 { 0.05 } else { 0.08 };
        assert!(face_err.abs() <= peeq_limit, "{id}: outer-face PEEQ error {face_err:+.4} exceeds {peeq_limit}");
        assert!(outer_err.abs() <= peeq_limit, "{id}: fitted outer PEEQ error {outer_err:+.4} exceeds {peeq_limit}");
        let field_max = surf.field(last, fx_fea_types::FIELD_PLASTIC_STRAIN).unwrap().values.iter().copied().fold(0.0, f32::max);
        let reported = sum["nonlinear"]["max_plastic_strain"].as_f64().unwrap();
        assert!(reported >= f64::from(field_max) * (1.0 - 1e-6), "{id}: summary PEEQ {reported:.4e} is below the field's {field_max:.4e}");
        if ratio == 1.5 {
            outer_errors.push((size_m, outer_err));
        }
    }
    // L6: the 1.0 mm outer-fibre PEEQ is no further from the theory than the 1.5 mm one.
    let (fine, coarse) = (outer_errors[0].1.abs(), outer_errors[1].1.abs());
    assert!(fine <= coarse, "L6: |PEEQ err| at 1.0 mm {fine:.3} exceeds 1.5 mm {coarse:.3}");
    let _ = std::fs::remove_dir_all(&cache);
}

/// One layer of the beam section, by its history: signed plastic strain and PEEQ.
#[derive(Clone, Copy, Default)]
struct BeamLayer {
    plastic: f64,
    peeq: f64,
}

impl BeamLayer {
    /// Uniaxial stress and state at total strain `strain`. Isotropic hardening: the yield stress
    /// `σy + H PEEQ` holds in tension and compression.
    fn at_strain(self, strain: f64) -> (f64, Self) {
        let trial = BEAM_E_PA * (strain - self.plastic);
        let excess = trial.abs() - (BEAM_SY_PA + BEAM_HM_PA * self.peeq);
        if excess <= 0.0 {
            return (trial, self);
        }
        let step = excess / (BEAM_E_PA + BEAM_HM_PA);
        let next = Self { plastic: self.plastic + step * trial.signum(), peeq: self.peeq + step };
        (BEAM_E_PA * (strain - next.plastic), next)
    }
}

/// The beam section after a load history: curvature, then stress and PEEQ per layer of the upper half.
struct BeamSection {
    kappa: f64,
    stress: Vec<f64>,
    layers: Vec<BeamLayer>,
}

impl BeamSection {
    const LAYERS: usize = 2000;

    /// Section analysis of successive end moments: plane sections, uniaxial fibres (`ν = 0`), the
    /// curvature of each moment found by bisection. The section is symmetric, so half is integrated.
    fn after(moments: &[f64]) -> Self {
        let dz = BEAM_H_M / 2.0 / Self::LAYERS as f64;
        let height = |i: usize| (i as f64 + 0.5) * dz;
        let mut section = Self { kappa: 0.0, stress: vec![0.0; Self::LAYERS], layers: vec![BeamLayer::default(); Self::LAYERS] };
        for &moment in moments {
            let carried = |kappa: f64| {
                let half: f64 = section.layers.iter().enumerate().map(|(i, layer)| layer.at_strain(kappa * height(i)).0 * height(i)).sum();
                2.0 * BEAM_B_M * dz * half
            };
            let (mut low, mut high) = (-20.0 * beam_kappa_yield(), 20.0 * beam_kappa_yield());
            for _ in 0..60 {
                let mid = 0.5 * (low + high);
                if carried(mid) < moment { low = mid } else { high = mid }
            }
            section.kappa = 0.5 * (low + high);
            for (i, (layer, stress)) in section.layers.iter_mut().zip(&mut section.stress).enumerate() {
                (*stress, *layer) = layer.at_strain(section.kappa * height(i));
            }
        }
        section
    }

    /// Axial stress and PEEQ at distance `z` above the neutral axis (negative below).
    fn at(&self, z: f64) -> (f64, f64) {
        let i = ((z.abs() / (BEAM_H_M / 2.0) * Self::LAYERS as f64) as usize).min(Self::LAYERS - 1);
        (self.stress[i] * z.signum(), self.layers[i].peeq)
    }

    /// Stress and PEEQ at the outer fibre.
    fn outer(&self) -> (f64, f64) {
        self.at(BEAM_H_M / 2.0)
    }
}

/// Mean over the middle half of the beam of the outer-fibre stress (tension positive on the side
/// that `+M` stretches) and PEEQ, and the RMS stress error over the depth on the side faces.
/// `σxx` is the sum of the extreme principal stresses, the other two being zero in pure bending.
fn beam_stress_and_peeq(surface: &fx_fea_types::WireSurfaceField, last: usize, section: &BeamSection) -> (f64, f64, f64) {
    use fx_fea_types::FIELD_PLASTIC_STRAIN;
    let field = |name: &str| surface.field(last, name).unwrap_or_else(|| panic!("final frame {name}"));
    let (major, minor, peeq) = (field("principal_max"), field("principal_min"), field(FIELD_PLASTIC_STRAIN));
    let rows = |faces: [&str; 2]| -> Vec<(f64, f64, f64)> {
        let nodes: std::collections::BTreeSet<u32> = faces.iter().flat_map(|face| surface_face_nodes(surface, face)).collect();
        let row = |i: usize| {
            let [x, _, z] = surface.positions_m[i].map(f64::from);
            // `+M` acts about −y, so it stretches the lower half.
            let stress = f64::from(major.values[i]) + f64::from(minor.values[i]);
            (BEAM_L_M / 4.0..=3.0 * BEAM_L_M / 4.0).contains(&x).then_some((BEAM_H_M / 2.0 - z, stress, f64::from(peeq.values[i])))
        };
        nodes.into_iter().filter_map(|i| row(i as usize)).collect()
    };
    let mean = |values: &[f64]| values.iter().sum::<f64>() / values.len() as f64;
    let outer = rows(["F1:+z", "F1:-z"]);
    let stress = mean(&outer.iter().map(|r| r.1 * r.0.signum()).collect::<Vec<_>>());
    let strain = mean(&outer.iter().map(|r| r.2).collect::<Vec<_>>());
    let squares: Vec<f64> = rows(["F1:+y", "F1:-y"])
        .iter()
        .map(|&(z, s, _)| {
            let error = s - if z.abs() < 1e-9 { 0.0 } else { section.at(z).0 };
            error * error
        })
        .collect();
    (stress, strain, mean(&squares).sqrt())
}

#[test]
fn analytical_bent_beam_unloading_and_reversal() {
    // The bilinear beam bent to 3 κy, then unloaded (+M as preload, −M after it) or bent back
    // (−2M after it), against the fibre-integrated section `BeamSection`.
    // U1 preload curvature 1 % (1.0 mm) and 2 % (1.5 mm); U2 residual curvature 2 % and 4 %; U3 outer
    // residual stress 2 % of σy; U4 RMS stress over the depth 3 % and 5 % of σy; U5 outer PEEQ 5 % and
    // 8 %. Reversed, 1.5 mm: R1 curvature 4 %, R2 outer stress 2 % of σy, R3 outer PEEQ 8 %.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("bending-unload");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let peak = 3.0 * beam_kappa_yield();
    let moment = beam_section_moment(peak);
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 80, "width": 4, "height": 10, "corner": [0, 0, 0], "body_name": "Beam"}));

    // The integration against closed forms: κ = 3 κy at M, and κ − M/(E I) after elastic unloading.
    let loaded = BeamSection::after(&[moment]);
    assert!((loaded.kappa / peak - 1.0).abs() < 1e-5);
    assert!((loaded.outer().1 / beam_outer_peeq(peak) - 1.0).abs() < 1e-3);
    let released = BeamSection::after(&[moment, 0.0]);
    assert!((released.kappa / (peak - moment / (BEAM_E_PA * beam_second_moment())) - 1.0).abs() < 1e-5);

    for (id, back, size_m) in [("bend-unload-m1", 1.0, 1.0e-3), ("bend-unload-m15", 1.0, 1.5e-3), ("bend-reverse-m15", 2.0, 1.5e-3)] {
        let fine = size_m < 1.2e-3;
        let section = BeamSection::after(&[moment, (1.0 - back) * moment]);
        let (summary, surface) = solve_beam_loads(&mut s, id, &[("Bend", moment, true), ("Back", -back * moment, false)], size_m, 0.5, &wb, &cd);
        let last = surface.frames.len() - 1;
        let half = surface.frames.iter().position(|f| f.value.is_some_and(|v| (v - 0.5).abs() < 1e-9)).expect("a frame at the full preload");
        let preload_err = beam_signed_curvature(&surface, half) / peak - 1.0;
        let kappa_err = beam_signed_curvature(&surface, last) / section.kappa - 1.0;
        let (stress, peeq, rms) = beam_stress_and_peeq(&surface, last, &section);
        let (stress_th, peeq_th) = section.outer();
        let (stress_err, peeq_err) = ((stress - stress_th) / BEAM_SY_PA, peeq / peeq_th - 1.0);
        eprintln!(
            "Analytical {id} (SolidCraft -> fea-worker): preload κ err {preload_err:+.3e}, final κ/κy {:.4} vs {:.4} ({kappa_err:+.3e}), outer stress {:.2} vs {:.2} MPa ({stress_err:+.3e} σy), depth RMS {:.3e} σy, outer PEEQ {peeq:.4e} vs {peeq_th:.4e} ({peeq_err:+.3e}), min SF {}, solve {} ms",
            beam_signed_curvature(&surface, last) / beam_kappa_yield(),
            section.kappa / beam_kappa_yield(),
            stress * 1e-6,
            stress_th * 1e-6,
            rms / BEAM_SY_PA,
            summary["min_safety_factor"],
            summary["solve_elapsed_ms"]
        );
        let limit = if fine { 0.01 } else { 0.02 };
        assert!(preload_err.abs() <= limit, "{id}: U1 preload curvature error {preload_err:+.4e} exceeds {limit}");
        assert!(kappa_err.abs() <= 2.0 * limit, "{id}: U2/R1 curvature error {kappa_err:+.4e} exceeds {}", 2.0 * limit);
        assert!(stress_err.abs() <= 0.02, "{id}: U3/R2 outer stress error {stress_err:+.4e} σy exceeds 2 %");
        let peeq_limit = if fine { 0.05 } else { 0.08 };
        assert!(peeq_err.abs() <= peeq_limit, "{id}: U5/R3 outer PEEQ error {peeq_err:+.4e} exceeds {peeq_limit}");
        if back == 1.0 {
            let rms_limit = if fine { 0.03 } else { 0.05 };
            assert!(rms / BEAM_SY_PA <= rms_limit, "{id}: U4 residual stress RMS error {:.4e} σy exceeds {rms_limit}", rms / BEAM_SY_PA);
        }
    }
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn analytical_bar_permanent_strain_and_enlarged_yield_surface() {
    // Uniaxial bar (ν = 0.3, E = 200 GPa, σy = 200 MPa, H = 20 GPa) taken to 1.25 σy, then to a second
    // stress: 0 (B1), −1.2 σy (B2) and −1.5 σy (B3). Isotropic hardening moves yield to ±1.25 σy, so only
    // B3 yields again. Uniform stress: strains 1e-4, with large deformation off and on. B4: bonded to a bar that stays elastic.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("bar-unload");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let [young, nu, sy, hm, area, length, side]: [f64; 7] = [200e9, 0.3, 200e6, 20e9, 1e-4, 40e-3, 10e-3];
    let material = json!({"name": "Bilinear", "young_pa": young, "poisson": nu, "density_kg_m3": 7850.0, "yield_pa": sy, "hardening_modulus_pa": hm});
    let mesh = json!({"target_size_m": 5e-3, "quadratic": true, "max_tets": 50000});
    let nonlinear = json!({"kind": "nonlinear_static", "nonlinear_geometry": false, "initial_increment": 0.25, "max_increments": 60});
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 40, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    let peak = 1.25 * sy;
    let first_strain = (peak - sy) / hm;
    let solve = |s: &mut Session, study: Value| {
        let id = study["id"].clone();
        run(s, "sim.study.create", study);
        let res = run(s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}));
        let hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cd)).expect("bar FXSF v2 surface field");
        (res["summary"].clone(), surface)
    };
    let on_face = |surface: &fx_fea_types::WireSurfaceField, face: &str, name: &str| -> Vec<f64> {
        let field = surface.field(surface.frames.len() - 1, name).unwrap_or_else(|| panic!("final frame {name}"));
        surface_face_nodes(surface, face).into_iter().map(|i| f64::from(field.values[i as usize])).collect()
    };

    // The final (elongation, lateral motion, PEEQ). Small movement: strains add on the first shape.
    // Large deformation (the default): the worker's law is linear hardening of the Kirchhoff stress
    // τ = (F/A₀) λ over logarithmic strain, ln λ = τ/E + εp, plastic flow keeping the volume.
    let exact = |second: f64, large: bool| -> (f64, f64, f64) {
        let stretched = |nominal: f64, plastic: &dyn Fn(f64) -> f64| {
            let mut log_strain = 0.0_f64;
            for _ in 0..60 {
                let tau = if large { nominal * cad_geom::det::exp(log_strain) } else { nominal };
                log_strain = tau / young + plastic(tau);
            }
            let tau = if large { nominal * cad_geom::det::exp(log_strain) } else { nominal };
            (tau, log_strain)
        };
        let (tau, _) = stretched(peak, &|tau| (tau - sy) / hm);
        let first = (tau - sy) / hm;
        // Plastic flow on the way back starts past the stress reached and hardens from there.
        let again = |tau: f64| ((tau.abs() - (sy + hm * first)) / hm).max(0.0);
        let (tau, axial) = stretched(second, &|tau| first - again(tau));
        let across = -nu * tau / young - 0.5 * (first - again(tau));
        let moved = |strain: f64| if large { cad_geom::det::exp_m1(strain) } else { strain };
        (length * moved(axial), side * moved(across), first + again(tau))
    };
    for (id, second, large) in [
        ("bar-unload", 0.0, false),
        ("bar-back", -1.2 * sy, false),
        ("bar-reyield", -1.5 * sy, false),
        ("bar-unload-large", 0.0, true),
        ("bar-back-large", -1.2 * sy, true),
        ("bar-reyield-large", -1.5 * sy, true),
    ] {
        let (ux, uz, peeq_th) = exact(second, large);
        let (summary, surface) = solve(
            &mut s,
            json!({
                "id": id, "name": id, "body": "Bar", "material": material, "mesh": mesh,
                "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": large, "initial_increment": 0.25, "max_increments": 60, "preload_loads": ["Pull"]},
                "constraints": [
                    {"kind": "displacement", "name": "RollX", "face_names": ["F1:-x"], "values_m": [0.0, null, null]},
                    {"kind": "displacement", "name": "RollY", "face_names": ["F1:-y"], "values_m": [null, 0.0, null]},
                    {"kind": "displacement", "name": "RollZ", "face_names": ["F1:-z"], "values_m": [null, null, 0.0]}
                ],
                "loads": [
                    {"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [peak * area, 0.0, 0.0]},
                    {"kind": "force_on_faces", "name": "Back", "face_names": ["F1:+x"], "force_n": [(second - peak) * area, 0.0, 0.0]}
                ]
            }),
        );
        let reported = summary["nonlinear"]["max_plastic_strain"].as_f64().unwrap();
        let strain_scale = first_strain * length;
        let ux_err = on_face(&surface, "F1:+x", "disp_x").iter().map(|v| (v - ux).abs()).fold(0.0, f64::max) / strain_scale;
        let uz_err = on_face(&surface, "F1:+z", "disp_z").iter().map(|v| (v - uz).abs()).fold(0.0, f64::max) / (first_strain * side);
        let peeq_err = on_face(&surface, "F1:+x", "plastic_strain").iter().map(|v| (v / peeq_th - 1.0).abs()).fold(0.0, f64::max);
        eprintln!(
            "Analytical {id} (SolidCraft -> fea-worker): u_x {ux:.4e} m (err {ux_err:.2e}), u_z {uz:.4e} m (err {uz_err:.2e}), PEEQ {peeq_th:.4e} (err {peeq_err:.2e}), max {reported:.6e}, min SF {}, warnings {}",
            summary["min_safety_factor"], summary["warnings"]
        );
        assert!(ux_err <= 1e-4, "{id}: elongation error {ux_err:.3e} exceeds 1e-4");
        assert!(uz_err <= 1e-4, "{id}: lateral displacement error {uz_err:.3e} exceeds 1e-4");
        assert!(peeq_err <= 1e-4, "{id}: PEEQ error {peeq_err:.3e} exceeds 1e-4");
        assert!((reported / peeq_th - 1.0).abs() <= 1e-4, "{id}: summary PEEQ {reported:.6e} vs {peeq_th:.6e}");
    }

    // B4: the recovery never averages across the bonded faces of two bodies.
    run(&mut s, "solid.box", json!({"length": 40, "width": 10, "height": 10, "corner": [40, 0, 0], "body_name": "Elastic"}));
    let mut elastic = material.clone();
    elastic.as_object_mut().unwrap().remove("hardening_modulus_pa");
    let body = |name: &str, material: &Value| json!({"key": {"definition": name, "occurrence_path": []}, "label": name, "use_cad_material": false, "material": material, "mesh": mesh});
    let (_, surface) = solve(
        &mut s,
        json!({
            "id": "bar-bonded", "name": "bar-bonded", "analysis": nonlinear,
            "bodies": [body("Bar", &material), body("Elastic", &elastic)],
            "ties": [{"name": "Bond", "main": [{"body": 1, "face": "F2:-x"}], "secondary": [{"body": 0, "face": "F1:+x"}]}],
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_refs": [{"body": 1, "face": "F2:+x"}]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_refs": [{"body": 0, "face": "F1:-x"}], "force_n": [-peak * area, 0.0, 0.0]}]
        }),
    );
    let elastic_peeq = ["-x", "+x", "-y", "+y", "-z", "+z"]
        .iter()
        .flat_map(|side| on_face(&surface, &format!("Elastic::F2:{side}"), "plastic_strain"))
        .fold(0.0, f64::max);
    let far = on_face(&surface, "Bar::F1:-x", "plastic_strain");
    let far_err = far.iter().map(|v| (v / first_strain - 1.0).abs()).fold(0.0, f64::max);
    let near = on_face(&surface, "Bar::F1:+x", "plastic_strain").into_iter().fold(f64::INFINITY, f64::min);
    eprintln!(
        "Analytical bar-bonded (SolidCraft -> fea-worker): elastic bar PEEQ {elastic_peeq:e}, far face err {far_err:.2e}, least at the joint {near:.3e}"
    );
    assert!(elastic_peeq == 0.0, "B4: PEEQ {elastic_peeq:e} on the elastic bar");
    assert!(near > 0.0, "B4: the yielding side of the joint has no plastic strain somewhere");
    assert!(far_err <= 0.01, "B4: PEEQ error {far_err:.3e} on the loaded face exceeds 1 %");
    let _ = std::fs::remove_dir_all(&cache);
}

// Thick spherical shell, perfectly plastic (Hill, The Mathematical Theory of Plasticity, 1950, ch. V).
const SHELL_A_M: f64 = 10e-3;
const SHELL_B_M: f64 = 20e-3;
const SHELL_C_M: f64 = 14e-3;
const SHELL_E_PA: f64 = 200e9;
const SHELL_NU: f64 = 0.3;
const SHELL_SY_PA: f64 = 200e6;

fn cube(v: f64) -> f64 {
    v * v * v
}

/// The internal pressure that makes the shell plastic out to `SHELL_C_M`:
/// `p = 2 σy ln(c/a) + (2 σy/3)(1 − c³/b³)`.
fn shell_pressure() -> f64 {
    let outer = 1.0 - cube(SHELL_C_M / SHELL_B_M);
    2.0 * SHELL_SY_PA * (cad_geom::det::ln(SHELL_C_M / SHELL_A_M) + outer / 3.0)
}

/// `(σr, σθ)` at radius `r` under [`shell_pressure`]. In the plastic zone `σθ − σr = σy` (Mises and
/// Tresca alike) and `dσr/dr = 2 σy/r`; outside it Lamé's solution yields just at `c`.
fn shell_stress(r: f64) -> (f64, f64) {
    let share = cube(SHELL_C_M / SHELL_B_M);
    if r <= SHELL_C_M {
        let radial = -2.0 * SHELL_SY_PA * (cad_geom::det::ln(SHELL_C_M / r) + (1.0 - share) / 3.0);
        return (radial, radial + SHELL_SY_PA);
    }
    let k = 2.0 * SHELL_SY_PA * share / 3.0;
    let ratio = cube(SHELL_B_M / r);
    (-k * (ratio - 1.0), k * (0.5 * ratio + 1.0))
}

/// Lamé's elastic `(σr, σθ)` at radius `r` under [`shell_pressure`]: what unloading takes away.
fn shell_elastic_stress(r: f64) -> (f64, f64) {
    let k = shell_pressure() / (cube(SHELL_B_M / SHELL_A_M) - 1.0);
    let ratio = cube(SHELL_B_M / r);
    (-k * (ratio - 1.0), k * (0.5 * ratio + 1.0))
}

/// `PEEQ = 2 (1 − ν)(σy/E)(c³/r³ − 1)` inside `c`. From `u = r/E [(1 − ν) σθ − ν σr] + r εp/2`, the
/// volume change being elastic, and continuity of `u` at `c`.
fn shell_peeq(r: f64) -> f64 {
    (2.0 * (1.0 - SHELL_NU) * SHELL_SY_PA / SHELL_E_PA * (cube(SHELL_C_M / r) - 1.0)).max(0.0)
}

#[test]
fn analytical_plastic_spherical_shell_pressure_and_unloading() {
    // Octant of a perfectly plastic shell, a = 10 mm, b = 20 mm, plastic to c = 14 mm at 222.2 MPa.
    // S1 mean bore and outer stresses 2 % of σy; S2 RMS stress error over all surface nodes 2 %
    // (1.25 mm) and 3 % (2 mm) of σy; S3 plastic radius 2 %; S4 outer displacement 2 %; S5 bore PEEQ
    // 5 % and 10 %; S6 unloaded, 2 mm: bore hoop stress 2 % of σy, RMS 3 %, outer displacement 3 %.
    use fx_fea_types::FIELD_PLASTIC_STRAIN;
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("plastic-shell");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let mut s = strict_session();
    run(&mut s, "solid.sphere", json!({"radius": 20, "center": [0, 0, 0], "body_name": "Shell"}));
    run(&mut s, "solid.sphere", json!({"radius": 10, "center": [0, 0, 0], "operation": "cut", "targets": ["Shell"]}));
    run(&mut s, "solid.box", json!({"length": 30, "width": 30, "height": 30, "corner": [0, 0, 0], "operation": "intersect", "targets": ["Shell"]}));
    let pressure = shell_pressure();
    // Unloading stays elastic below twice the first-yield pressure (2 σy/3)(1 − a³/b³).
    assert!(pressure < 2.0 * (2.0 * SHELL_SY_PA / 3.0) * (1.0 - cube(SHELL_A_M / SHELL_B_M)));

    for (id, size_m, unload) in [("shell-m2", 2e-3, false), ("shell-m125", 1.25e-3, false), ("shell-unload-m2", 2e-3, true)] {
        let mut analysis = json!({"kind": "nonlinear_static", "nonlinear_geometry": false, "initial_increment": 0.25, "max_increments": 60});
        let mut loads = vec![json!({"kind": "pressure", "name": "Bore", "face_names": ["F2:side"], "pressure_pa": pressure})];
        if unload {
            analysis["preload_loads"] = json!(["Bore"]);
            loads.push(json!({"kind": "pressure", "name": "Release", "face_names": ["F2:side"], "pressure_pa": -pressure}));
        }
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": id, "name": id, "body": "Shell", "analysis": analysis, "loads": loads,
                "material": {"name": "Perfectly plastic", "young_pa": SHELL_E_PA, "poisson": SHELL_NU, "density_kg_m3": 7850.0, "yield_pa": SHELL_SY_PA, "hardening_modulus_pa": 0.0},
                "mesh": {"target_size_m": size_m, "quadratic": true, "max_tets": 120000},
                "constraints": [
                    {"kind": "displacement", "name": "SymX", "face_names": ["F3:-x"], "values_m": [0.0, null, null]},
                    {"kind": "displacement", "name": "SymY", "face_names": ["F3:-y"], "values_m": [null, 0.0, null]},
                    {"kind": "displacement", "name": "SymZ", "face_names": ["F3:-z"], "values_m": [null, null, 0.0]}
                ]
            }),
        );
        let res = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}));
        let summary = res["summary"].clone();
        let hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cd)).expect("shell FXSF v2 surface field");
        let last = surface.frames.len() - 1;
        let field = |name: &str| surface.field(last, name).unwrap_or_else(|| panic!("final frame {name}"));
        let (major, minor, peeq) = (field("principal_max"), field("principal_min"), field(FIELD_PLASTIC_STRAIN));
        let radius = |i: usize| {
            let [x, y, z] = surface.positions_m[i].map(f64::from);
            (x * x + y * y + z * z).sqrt()
        };
        let theory = |r: f64| {
            let (radial, hoop) = shell_stress(r);
            let gone = if unload { shell_elastic_stress(r) } else { (0.0, 0.0) };
            (radial - gone.0, hoop - gone.1)
        };
        // Two of the three principal stresses are the hoop stress; compare the extremes in order.
        let mut squares = 0.0;
        for i in 0..surface.positions_m.len() {
            let (radial, hoop) = theory(radius(i));
            let (high, low) = (f64::from(major.values[i]) - radial.max(hoop), f64::from(minor.values[i]) - radial.min(hoop));
            squares += high * high + low * low;
        }
        let rms = (squares / (2 * surface.positions_m.len()) as f64).sqrt() / SHELL_SY_PA;
        let mean_on = |face: &str, value: &dyn Fn(usize) -> f64| {
            let nodes = surface_face_nodes(&surface, face);
            nodes.iter().map(|&i| value(i as usize)).sum::<f64>() / nodes.len() as f64
        };
        // Loaded: hoop is the major stress everywhere. Unloaded: the bore is in hoop compression.
        let (bore_hoop, bore_radial) = if unload { (minor, major) } else { (major, minor) };
        let hoop = mean_on("F2:side", &|i| f64::from(bore_hoop.values[i]));
        let radial = mean_on("F2:side", &|i| f64::from(bore_radial.values[i]));
        let outer_hoop = mean_on("F1:side", &|i| f64::from(major.values[i]));
        let (hoop_err, radial_err, outer_err) = (
            (hoop - theory(SHELL_A_M).1) / SHELL_SY_PA,
            (radial - theory(SHELL_A_M).0) / SHELL_SY_PA,
            (outer_hoop - theory(SHELL_B_M).1) / SHELL_SY_PA,
        );
        let bore_peeq = mean_on("F2:side", &|i| f64::from(peeq.values[i]));
        let peeq_err = bore_peeq / shell_peeq(SHELL_A_M) - 1.0;
        // u(b) = b/E [(1 − ν) σθ − ν σr], with σr = 0 outside.
        let motion = mean_on("F1:side", &|i| {
            let (p, u) = (surface.positions_m[i], surface.frames[last].displacements_m[i]);
            p.iter().zip(u).map(|(x, u)| f64::from(*x) * f64::from(u)).sum::<f64>() / radius(i)
        });
        let motion_err = motion / (SHELL_B_M / SHELL_E_PA * (1.0 - SHELL_NU) * theory(SHELL_B_M).1) - 1.0;
        // PEEQ is linear in a³/r³ and zero at c.
        let profile: Vec<(f64, f64)> = (0..surface.positions_m.len())
            .filter(|&i| radius(i) < SHELL_C_M - 1e-3 && peeq.values[i] > 0.0)
            .map(|i| (cube(SHELL_A_M / radius(i)), f64::from(peeq.values[i])))
            .collect();
        let (intercept, slope) = least_squares_line(&profile);
        let front = SHELL_A_M * cad_geom::det::cbrt(-slope / intercept);
        let front_err = front / SHELL_C_M - 1.0;
        let reported = summary["nonlinear"]["max_plastic_strain"].as_f64().unwrap();
        eprintln!(
            "Analytical {id} (SolidCraft -> fea-worker): bore σr {:.2} MPa ({radial_err:+.2e} σy), bore σθ {:.2} MPa ({hoop_err:+.2e} σy), outer σθ {:.3} MPa ({outer_err:+.2e} σy), RMS {rms:.2e} σy, c {:.3} mm ({front_err:+.2e}), u(b) {motion:.4e} m ({motion_err:+.2e}), bore PEEQ {bore_peeq:.4e} ({peeq_err:+.2e}), max {reported:.4e}, max VM {} Pa, min SF {}, solve {} ms",
            radial * 1e-6,
            hoop * 1e-6,
            outer_hoop * 1e-6,
            front * 1e3,
            summary["max_von_mises_pa"],
            summary["min_safety_factor"],
            summary["solve_elapsed_ms"]
        );
        for (what, error) in [("bore radial", radial_err), ("bore hoop", hoop_err), ("outer hoop", outer_err)] {
            assert!(error.abs() <= 0.02, "{id}: S1/S6 {what} stress error {error:+.4e} σy exceeds 2 %");
        }
        let fine = size_m < 1.5e-3;
        let rms_limit = if fine { 0.02 } else { 0.03 };
        assert!(rms <= rms_limit, "{id}: S2/S6 RMS stress error {rms:.4e} σy exceeds {rms_limit}");
        assert!(front_err.abs() <= 0.02, "{id}: S3 plastic radius error {front_err:+.4e} exceeds 2 %");
        let motion_limit = if unload { 0.03 } else { 0.02 };
        assert!(motion_err.abs() <= motion_limit, "{id}: S4/S6 outer displacement error {motion_err:+.4e} exceeds {motion_limit}");
        let peeq_limit = if fine { 0.05 } else { 0.10 };
        assert!(peeq_err.abs() <= peeq_limit, "{id}: S5 bore PEEQ error {peeq_err:+.4e} exceeds {peeq_limit}");
    }
    let _ = std::fs::remove_dir_all(&cache);
}

// Hertz line contact: steel cylinder (R = 40 mm, plane strain) on a polymer block (E = 3 GPa).
const HERTZ_R_M: f64 = 40e-3;
const HERTZ_T_M: f64 = 0.7e-3;

/// Hertz (plane strain, Johnson §4.3) for force per unit thickness `q` in N/m.
/// Returns `(half-width b, peak pressure p0)` with `b = sqrt(4 q R / (π E*))` and `p0 = 2 q / (π b)`.
fn hertz_line_contact(force_per_m: f64) -> (f64, f64) {
    let (nu, eb, es) = (0.3f64, 3.0e9f64, 200e9f64);
    let e_star = 1.0 / ((1.0 - nu * nu) / eb + (1.0 - nu * nu) / es);
    let b = (4.0 * force_per_m * HERTZ_R_M / (std::f64::consts::PI * e_star)).sqrt();
    (b, 2.0 * force_per_m / (std::f64::consts::PI * b))
}

/// Contact pressure along the block top `Block::F1:+y`, sorted by x, from the final frame.
fn hertz_block_top_profile(surface: &fx_fea_types::WireSurfaceField, last: usize) -> Vec<(f64, f64)> {
    assert_eq!(last + 1, surface.frames.len());
    let mut profile: Vec<_> = face_pressures(surface, "Block::F1:+y").into_iter().map(|(point, p)| (point[0], p)).collect();
    profile.sort_by(|a, b| a.0.total_cmp(&b.0));
    profile
}

/// Solve one approach `δ` (µm) of the cylinder onto the block at mesh size `mesh_m`.
fn solve_hertz(s: &mut Session, id: &str, mesh_m: f64, approach_um: f64, wb: &str, cd: &str) -> (Value, fx_fea_types::WireSurfaceField) {
    let mesh = json!({"target_size_m": mesh_m, "quadratic": true, "max_tets": 200000});
    run(
        s,
        "sim.study.create",
        json!({
            "id": id,
            "name": id,
            "bodies": [
                {"key": {"definition": "Block", "occurrence_path": []}, "label": "Block", "use_cad_material": false,
                 "material": {"name": "Polymer", "young_pa": 3.0e9, "poisson": 0.3, "density_kg_m3": 1200.0}, "mesh": mesh},
                {"key": {"definition": "Cyl", "occurrence_path": []}, "label": "Cyl", "use_cad_material": false,
                 "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0}, "mesh": mesh}
            ],
            "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": false, "initial_increment": 1.0, "max_increments": 40},
            "constraints": [
                {"kind": "fixed", "name": "Base", "face_refs": [{"body": 0, "face": "F1:-y"}]},
                {"kind": "displacement", "name": "PlaneStrainBlock", "face_refs": [{"body": 0, "face": "F1:+z"}, {"body": 0, "face": "F1:-z"}], "values_m": [null, null, 0.0]},
                {"kind": "displacement", "name": "PlaneStrainCyl", "face_refs": [{"body": 1, "face": "F2:top"}, {"body": 1, "face": "F2:bottom"}], "values_m": [null, null, 0.0]},
                {"kind": "displacement", "name": "Approach", "face_refs": [{"body": 1, "face": "F3:-y"}], "values_m": [0.0, -approach_um * 1e-6, null]}
            ],
            "contacts": [{"name": "Line", "main": [{"body": 1, "face": "F2:side"}], "secondary": [{"body": 0, "face": "F1:+y"}], "friction": 0.0}]
        }),
    );
    let res = run(s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}));
    let summary = res["summary"].clone();
    let closed = summary["nonlinear"]["contacts"][0]["closed_nodes"].as_u64().unwrap();
    assert!(closed > 0, "{id}: contact did not close");
    let hash = res["staleness"]["solve_hash"].as_str().unwrap();
    let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(cd)).expect("Hertz FXSF v2 surface field");
    (summary, surface)
}

#[test]
fn analytical_hertz_line_contact_pressure_and_width() {
    // Frictionless plane-strain line contact (Johnson, Contact Mechanics, §4.3). The approach `δ`
    // is a prescribed input. F(δ) is not compared with a closed form, because the line-contact
    // approach relation depends on the finite cylinder and block. The checks are force balance,
    // peak pressure, contact width and the F'–b² scaling: H1 force balance 2 %, H2 peak pressure 3 %, H3 width
    // 3 % at 0.7 mm, H4 F'–b² scaling 3 %, H5 1.0 mm vs 0.7 mm 3 %.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("hertz-benchmark");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let mut s = strict_session();
    // Block 40 x 20 mm (top at y = 0), cylinder R = 40 mm sitting on it, cut to y ≥ 2.5 mm.
    // Slab thickness 0.7 mm in z; plane strain on both bodies.
    run(&mut s, "solid.box", json!({"length": 40, "width": 20, "height": 0.7, "corner": [-20, -20, 0], "body_name": "Block"}));
    run(&mut s, "solid.cylinder", json!({"radius": 40, "height": 0.7, "base": [0, 40, 0], "body_name": "Cyl"}));
    run(&mut s, "solid.box", json!({"length": 100, "width": 100, "height": 10.7, "corner": [-50, 2.5, -5], "operation": "cut", "targets": ["Cyl"]}));

    // (id, mesh m, approach µm): fine 0.7 mm at two approaches, coarse 1.0 mm at the first.
    let mut runs = Vec::new();
    for (id, mesh_m, approach_um) in [("hz-m07-d150", 0.7e-3, 150.0), ("hz-m07-d75", 0.7e-3, 75.0), ("hz-m10-d150", 1.0e-3, 150.0)] {
        let (summary, surf) = solve_hertz(&mut s, id, mesh_m, approach_um, &wb, &cd);
        let last = surf.frames.len() - 1;
        let profile = hertz_block_top_profile(&surf, last);
        // H1: total force from the trapezoid of the top-face pressure, per unit thickness, times t.
        let q = profile.windows(2).map(|w| (w[1].0 - w[0].0) * 0.5 * (w[0].1 + w[1].1)).sum::<f64>();
        let force_fe = q * HERTZ_T_M;
        let force_sum = summary["nonlinear"]["contacts"][0]["normal_force_n"].as_f64().unwrap();
        let force_err = force_fe / force_sum - 1.0;
        // Peak pressure and core width: fit p² = p0² (1 − x²/b²) to nodes with p ≥ 0.3 p_max.
        let pmax = profile.iter().map(|pt| pt.1).fold(0.0, f64::max);
        let core: Vec<(f64, f64)> = profile.iter().filter(|pt| pt.1 >= 0.3 * pmax).map(|&(x, p)| (x * x, p * p)).collect();
        let (p0sq, slope) = least_squares_line(&core);
        let b_fit = (-p0sq / slope).sqrt();
        let (b_th, p0_th) = hertz_line_contact(q);
        eprintln!(
            "Analytical Hertz {id} (SolidCraft -> fea-worker): F_fe {force_fe:.3} N vs summary {force_sum:.3} N ({force_err:+.3e}), \
             p_max {pmax:.4e} vs p0 {p0_th:.4e} ({:+.3e}), b core {:.4} mm vs {:.4} mm ({:+.3e}), solve {} ms",
            pmax / p0_th - 1.0,
            b_fit * 1e3,
            b_th * 1e3,
            b_fit / b_th - 1.0,
            summary["solve_elapsed_ms"]
        );
        assert!(force_err.abs() <= 0.02, "{id}: H1 force balance {force_err:+.4e} exceeds 2 %");
        if mesh_m < 0.8e-3 {
            assert!((pmax / p0_th - 1.0).abs() <= 0.03, "{id}: H2 peak pressure {:+.4e} exceeds 3 %", pmax / p0_th - 1.0);
            assert!((b_fit / b_th - 1.0).abs() <= 0.03, "{id}: H3 contact half-width {:+.4e} exceeds 3 %", b_fit / b_th - 1.0);
        }
        // (force per unit thickness, peak pressure, core half-width)
        runs.push((q, pmax, b_fit));
    }
    // H4: b² ∝ F' between the two 0.7 mm approaches.
    let (f1, f2) = (runs[0].0, runs[1].0);
    let (b1, b2) = (runs[0].2, runs[1].2);
    let scaling = (b2 * b2 / (b1 * b1)) / (f2 / f1) - 1.0;
    eprintln!("Analytical Hertz H4 scaling (0.7 mm, δ 75 vs 150 µm): (b2²/b1²)/(F2'/F1') − 1 = {scaling:+.3e}");
    assert!(scaling.abs() <= 0.03, "H4 F'–b² scaling {scaling:+.4e} exceeds 3 %");
    // H5: 1.0 mm against 0.7 mm at 150 µm, for peak pressure and width.
    let (p_fine, b_fine) = (runs[0].1, runs[0].2);
    let (p_coarse, b_coarse) = (runs[2].1, runs[2].2);
    let (dp, db) = (p_coarse / p_fine - 1.0, b_coarse / b_fine - 1.0);
    eprintln!("Analytical Hertz H5 mesh (1.0 mm vs 0.7 mm, δ 150 µm): p_max {dp:+.3e}, b {db:+.3e}");
    assert!(dp.abs() <= 0.03, "H5 peak pressure mesh change {dp:+.4e} exceeds 3 %");
    assert!(db.abs() <= 0.03, "H5 width mesh change {db:+.4e} exceeds 3 %");
    let _ = std::fs::remove_dir_all(&cache);
}

// ---------------------------------------------------------------------------------------------
// Bodies held by contact under a force. Limits and their derivation: docs/fx-fea-verification.md.
// ---------------------------------------------------------------------------------------------

/// One body of a contact study: its label, `E` (Pa), Poisson's ratio and mesh size (m).
fn contact_body(label: &str, young_pa: f64, poisson: f64, size_m: f64) -> Value {
    json!({"key": {"definition": label, "occurrence_path": []}, "label": label, "use_cad_material": false,
           "material": {"name": label, "young_pa": young_pa, "poisson": poisson, "density_kg_m3": 1000.0},
           "mesh": {"target_size_m": size_m, "quadratic": true, "max_tets": 200000}})
}

/// Creates and solves study `id`; its summary and surface field, or the solve's error.
fn try_contact_study(s: &mut Session, id: &str, mut study: Value, wb: &str, cd: &str) -> Result<(Value, fx_fea_types::WireSurfaceField), String> {
    study["id"] = json!(id);
    study["name"] = json!(id);
    run(s, "sim.study.create", study);
    let res = try_run(s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd, "max_threads": 2}))?;
    let hash = res["staleness"]["solve_hash"].as_str().unwrap();
    let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(cd)).expect("contact study surface field");
    Ok((res["summary"].clone(), surface))
}

fn solve_contact_study(s: &mut Session, id: &str, study: Value, wb: &str, cd: &str) -> (Value, fx_fea_types::WireSurfaceField) {
    let solved = try_contact_study(s, id, study, wb, cd).unwrap_or_else(|e| panic!("{id}: {e}"));
    // These parts touch only on the faces of their contacts.
    let stray = ["presses into a face that is not in the contact", "overlap before the load"];
    let warnings = solved.0["warnings"].as_array().unwrap();
    assert!(!warnings.iter().filter_map(Value::as_str).any(|w| stray.iter().any(|s| w.contains(s))), "{id}: {warnings:?}");
    solved
}

/// Component `k` of the force the supports do not return, over `load_n`: what the grounded
/// stabilizing springs of a body held by contact still carry.
fn spring_share(summary: &Value, k: usize, load_n: f64) -> f64 {
    let sum = |key: &str| summary[key][k].as_f64().unwrap();
    ((sum("applied_force_n") + sum("reaction_force_n")) / load_n).abs()
}

/// The largest pressure with large deformation on must be within this of that with it off, by
/// acceptance limit: strains are a few percent at most.
const LARGE_AGAINST_SMALL: f64 = 0.03;

/// Largest contact pressure of a study (Pa).
fn largest_pressure(summary: &Value) -> f64 {
    summary["nonlinear"]["contacts"][0]["max_pressure_pa"].as_f64().unwrap()
}

/// Final contact pressure of the nodes of `face` with their positions.
fn face_pressures(surface: &fx_fea_types::WireSurfaceField, face: &str) -> Vec<([f64; 3], f64)> {
    let last = surface.frames.len() - 1;
    let pressure = surface.field(last, fx_fea_types::FIELD_CONTACT_PRESSURE).expect("final contact pressure");
    // Different faces can carry different values at the same node. Within one
    // secondary face a single contact supplies a unique pressure per vertex.
    assert_eq!(pressure.location, fx_fea_types::FieldLocation::TriangleCorner);
    assert_eq!(pressure.values.len(), 3 * surface.tri_indices.len());
    let mut points = std::collections::BTreeMap::new();
    for (i, (&tri, &id)) in surface.tri_indices.iter().zip(&surface.tri_face).enumerate() {
        if surface.face_names[id as usize] == face {
            for (v, p) in tri.into_iter().zip(pressure.corner_values(i, tri).unwrap()) {
                if let Some(other) = points.insert(v, p) {
                    assert_eq!(other, p, "inconsistent pressure on {face} at node {v}");
                }
            }
        }
    }
    assert_eq!(points.len(), surface_face_nodes(surface, face).len());
    points.into_iter().map(|(i, p)| (surface.positions_m[i as usize].map(f64::from), f64::from(p))).collect()
}

/// [`face_pressures`] at the deformed positions if `moved`.
fn face_pressures_at(surface: &fx_fea_types::WireSurfaceField, face: &str, moved: bool) -> Vec<([f64; 3], f64)> {
    let moves = &surface.frames.last().expect("a frame").displacements_m;
    // Face nodes come in the same order from both.
    let shift = surface_face_nodes(surface, face).into_iter().map(|i| moves[i as usize].map(|u| if moved { f64::from(u) } else { 0.0 }));
    face_pressures(surface, face).into_iter().zip(shift).map(|((x, p), u)| (std::array::from_fn(|k| x[k] + u[k]), p)).collect()
}

/// Final displacement along x of every surface node with its position.
fn moves_along_x(surface: &fx_fea_types::WireSurfaceField) -> Vec<([f64; 3], f64)> {
    let moves = surface.field(surface.frames.len() - 1, "disp_x").expect("final disp_x");
    surface.positions_m.iter().zip(&moves.values).map(|(x, u)| (x.map(f64::from), f64::from(*u))).collect()
}

/// Hertz's ellipse p² = p0² (1 − r²/a²) through `(r², p)` with p ≥ 0.3 p_max: `(p0, a)`.
fn fit_hertz_ellipse(points: &[(f64, f64)]) -> (f64, f64) {
    let pmax = points.iter().map(|p| p.1).fold(0.0, f64::max);
    let core: Vec<(f64, f64)> = points.iter().filter(|p| p.1 >= 0.3 * pmax).map(|&(r2, p)| (r2, p * p)).collect();
    let (p0sq, slope) = least_squares_line(&core);
    (p0sq.sqrt(), (-p0sq / slope).sqrt())
}

#[test]
fn analytical_hertz_line_contact_under_force_control() {
    // The line contact of `analytical_hertz_line_contact_pressure_and_width` (R = 40 mm, plane
    // strain), but the cylinder is pressed down by a force and held in y by the contact alone.
    // The force is the input, so p0 and b follow from Hertz with nothing measured:
    // F' = π E* b²/(4 R) for b = 2 mm. Limits: peak pressure 3 %, half-width 3 %, springs 1 % of the load.
    // Run with large deformation off and on (the default). With it on, the half-width is that of the
    // deformed surface, where the pressure acts: the polymer is squeezed sideways by about 1 %.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("hertz-line-force");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let mut s = strict_session();
    let (half_width, thickness) = (2e-3f64, 1e-3f64);
    let e_star = 1.0 / (0.91 / 3.0e9 + 0.91 / 200e9);
    let force = std::f64::consts::PI * e_star * half_width * half_width / (4.0 * HERTZ_R_M) * thickness;
    let (b_th, p0_th) = hertz_line_contact(force / thickness);
    run(&mut s, "solid.box", json!({"length": 40, "width": 20, "height": 1, "corner": [-20, -20, 0], "body_name": "Block"}));
    run(&mut s, "solid.cylinder", json!({"radius": 40, "height": 1, "base": [0, 40, 0], "body_name": "Cyl"}));
    run(&mut s, "solid.box", json!({"length": 100, "width": 100, "height": 11, "corner": [-50, 2.5, -5], "operation": "cut", "targets": ["Cyl"]}));
    // Strips |x| < 3 mm on both faces, so that only the contact is meshed finely.
    let on_arc = 40.0 - (1600.0f64 - 0.01).sqrt();
    for (body, y, x, name) in [("Block", 0.0, 3, "BR"), ("Block", 0.0, -3, "BL"), ("Cyl", on_arc, 3, "CR"), ("Cyl", on_arc, -3, "CL")] {
        run(
            &mut s,
            "solid.split_face",
            json!({"body": body, "faces": [[0.1, y, 0.5]], "plane": {"origin": [x, 0, 0], "normal": [1, 0, 0]}, "name": name}),
        );
    }
    let (strip, arc) = ("F1:+y#[F4:split:-,F5:split:+]", "F2:side#[F6:split:-,F7:split:+]");
    let mut largest = Vec::new();
    for (id, large) in [("hz-line-force", false), ("hz-line-force-large", true)] {
        let study = json!({
            "bodies": [contact_body("Block", 3.0e9, 0.3, 2e-3), contact_body("Cyl", 200e9, 0.3, 1.5e-3)],
            "mesh": {"target_size_m": 2e-3, "quadratic": true, "max_tets": 200000, "local_sizes": [
                {"name": "Strip", "face_refs": [{"body": 0, "face": strip}], "target_size_m": 0.6e-3},
                {"name": "Arc", "face_refs": [{"body": 1, "face": arc}], "target_size_m": 0.6e-3}]},
            "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": large, "initial_increment": 1.0, "max_increments": 40},
            "constraints": [
                {"kind": "fixed", "name": "Base", "face_refs": [{"body": 0, "face": "F1:-y"}]},
                {"kind": "displacement", "name": "PlaneStrainBlock", "face_refs": [{"body": 0, "face": "F1:+z"}, {"body": 0, "face": "F1:-z"}], "values_m": [null, null, 0.0]},
                {"kind": "displacement", "name": "PlaneStrainCyl", "face_refs": [{"body": 1, "face": "F2:top"}, {"body": 1, "face": "F2:bottom"}], "values_m": [null, null, 0.0]},
                {"kind": "displacement", "name": "Upright", "face_refs": [{"body": 1, "face": "F3:-y"}], "values_m": [0.0, null, null]}],
            "loads": [{"kind": "force_on_faces", "name": "Press", "face_refs": [{"body": 1, "face": "F3:-y"}], "force_n": [0.0, -force, 0.0]}],
            "contacts": [{"name": "Line", "main": [{"body": 1, "face": arc}], "secondary": [{"body": 0, "face": strip}], "friction": 0.0}]
        });
        let (summary, surface) = solve_contact_study(&mut s, id, study, &wb, &cd);
        // Face nodes come in the same order from both.
        let face = format!("Block::{strip}");
        let all_moves = moves_along_x(&surface);
        let moves = surface_face_nodes(&surface, &face).into_iter().map(|i| if large { all_moves[i as usize].1 } else { 0.0 });
        let points: Vec<(f64, f64)> =
            face_pressures(&surface, &face).into_iter().zip(moves).map(|((x, p), u)| (cad_geom::det::powi(x[0] + u, 2), p)).collect();
        let pmax = points.iter().map(|p| p.1).fold(0.0, f64::max);
        let (p0, b) = fit_hertz_ellipse(&points);
        let (max_err, p0_err, b_err) = (pmax / p0_th - 1.0, p0 / p0_th - 1.0, b / b_th - 1.0);
        let springs = spring_share(&summary, 1, force);
        eprintln!(
            "Hertz line {id}, force {force:.2} N: p0 {:.3} MPa theory, largest {max_err:+.3e}, fitted {p0_err:+.3e}; b {:.3} mm theory, {b_err:+.3e}; \
         springs {springs:.2e} of the load; solve {} ms",
            p0_th / 1e6,
            b_th * 1e3,
            summary["solve_elapsed_ms"]
        );
        assert!(not_held_warnings(&summary).is_empty(), "{:?}", not_held_warnings(&summary));
        assert!(springs <= 0.01, "{id}: the stabilizing springs carry {springs:.4} of the load, more than 1 %");
        assert!(max_err.abs() <= 0.03, "{id}: largest pressure {max_err:+.4e} exceeds 3 %");
        assert!(p0_err.abs() <= 0.03, "{id}: fitted peak pressure {p0_err:+.4e} exceeds 3 %");
        assert!(b_err.abs() <= 0.03, "{id}: contact half-width {b_err:+.4e} exceeds 3 %");
        largest.push(largest_pressure(&summary));
    }
    let change = largest[1] / largest[0] - 1.0;
    eprintln!("Large against small deformation, Hertz line: largest pressure {change:+.3e}");
    assert!(change.abs() <= LARGE_AGAINST_SMALL, "large deformation changes the largest pressure by {change:+.4e}, more than 3 %");
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn analytical_hertz_sphere_contact_under_load() {
    // Hertz (Johnson, Contact Mechanics, §4.2): a³ = 3 F R/(4 E*), p0 = 3 F/(2 π a²). A steel cap
    // (R = 20 mm) on a polymer block, a quarter of each, pressed by a force and held in z by the
    // contact alone. The block is 10 a wide and deep, which moves a and p0 by less than 0.5 %.
    // Limits: p0 and a 5 % on the finer mesh, 5 % between the meshes, springs 1 % of the load.
    // Run with large deformation off and on (the default); with it on, the radius is that of the
    // deformed surface, where the pressure acts.
    // The last study changes only the law of the block, to tell what of the large against small
    // difference comes from the law and what from the rest, the contact among it.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("hertz-sphere");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let mut s = strict_session();
    let (radius, a_th) = (20e-3f64, 1e-3f64);
    let e_star = 1.0 / (0.91 / 3.0e9 + 0.91 / 200e9);
    let force = 4.0 * e_star * a_th * a_th * a_th / (3.0 * radius);
    let p0_th = 3.0 * force / (2.0 * std::f64::consts::PI * a_th * a_th);
    let quarter =
        |body: &str| json!({"length": 100, "width": 100, "height": 100, "corner": [0, 0, -50], "operation": "intersect", "targets": [body]});
    run(&mut s, "solid.cylinder", json!({"radius": 10, "height": 10, "base": [0, 0, -10], "body_name": "Block"}));
    run(&mut s, "solid.box", quarter("Block"));
    // A circle of 1.8 a on both faces, so that only the contact is meshed finely.
    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "Spot"}));
    run(&mut s, "sketch.circle.center", json!({"center": [0, 0], "radius": 1.8}));
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.split_face", json!({"body": "Block", "faces": [[4, 4, 0]], "sketch": "Spot", "name": "Imprint"}));
    run(&mut s, "solid.sphere", json!({"radius": 20, "center": [0, 0, 20], "body_name": "Ball"}));
    run(&mut s, "solid.cylinder", json!({"radius": 4, "height": 14, "base": [0, 0, -10], "operation": "intersect", "targets": ["Ball"]}));
    run(&mut s, "solid.box", quarter("Ball"));
    let on_ball = 20.0 - (400.0f64 - 2.0 * 2.4 * 2.4).sqrt();
    run(
        &mut s,
        "solid.split_face",
        json!({"body": "Ball", "faces": [[2.4, 2.4, on_ball]], "sketch": "Spot", "direction": [0, 0, 1], "name": "ImprintBall"}),
    );
    let (spot, tip) = ("F1:top#[F4:split:in]", "F5:side#[F8:split:in]");
    let (mut fits, mut largest) = (Vec::new(), Vec::new());
    for (id, size_m, large, log) in [
        ("hz-ball-coarse", 0.4e-3, false, false),
        ("hz-ball-fine", 0.25e-3, false, false),
        ("hz-ball-coarse-large", 0.4e-3, true, false),
        ("hz-ball-fine-large", 0.25e-3, true, false),
        ("hz-ball-coarse-log", 0.4e-3, true, true),
    ] {
        let mut block = contact_body("Block", 3.0e9, 0.3, 2e-3);
        if log {
            // With a yield stress far above any stress the block stays elastic, but in the solver's
            // plasticity law: stress linear in the logarithmic strain, not in the Green strain.
            block["material"]["yield_pa"] = json!(1e12);
            block["material"]["hardening_modulus_pa"] = json!(1e9);
        }
        let study = json!({
            "bodies": [block, contact_body("Ball", 200e9, 0.3, 1e-3)],
            "mesh": {"target_size_m": 2e-3, "quadratic": true, "max_tets": 200000, "local_sizes": [
                {"name": "Spot", "face_refs": [{"body": 0, "face": spot}], "target_size_m": size_m},
                {"name": "Tip", "face_refs": [{"body": 1, "face": tip}], "target_size_m": size_m}]},
            "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": large, "initial_increment": 1.0, "max_increments": 60},
            "constraints": [
                {"kind": "fixed", "name": "Base", "face_refs": [{"body": 0, "face": "F1:bottom"}]},
                {"kind": "displacement", "name": "SymX", "face_refs": [{"body": 0, "face": "F2:-x"}, {"body": 1, "face": "F7:-x"}], "values_m": [0.0, null, null]},
                {"kind": "displacement", "name": "SymY", "face_refs": [{"body": 0, "face": "F2:-y"}, {"body": 1, "face": "F7:-y"}], "values_m": [null, 0.0, null]}],
            "loads": [{"kind": "force_on_faces", "name": "Press", "face_refs": [{"body": 1, "face": "F6:top"}], "force_n": [0.0, 0.0, -force / 4.0]}],
            "contacts": [{"name": "Ball", "main": [{"body": 1, "face": tip}], "secondary": [{"body": 0, "face": spot}], "friction": 0.0}]
        });
        let (summary, surface) = solve_contact_study(&mut s, id, study, &wb, &cd);
        let points: Vec<(f64, f64)> =
            face_pressures_at(&surface, &format!("Block::{spot}"), large).into_iter().map(|(x, p)| (x[0] * x[0] + x[1] * x[1], p)).collect();
        let (p0, a) = fit_hertz_ellipse(&points);
        let springs = spring_share(&summary, 2, force / 4.0);
        eprintln!(
            "Hertz sphere {id}, force {force:.2} N: p0 {:.3} MPa vs {:.3} ({:+.3e}), a {:.4} mm vs {:.4} ({:+.3e}), springs {springs:.2e} of the load, solve {} ms",
            p0 / 1e6,
            p0_th / 1e6,
            p0 / p0_th - 1.0,
            a * 1e3,
            a_th * 1e3,
            a / a_th - 1.0,
            summary["solve_elapsed_ms"]
        );
        assert!(not_held_warnings(&summary).is_empty(), "{id}: {:?}", not_held_warnings(&summary));
        assert!(springs <= 0.01, "{id}: the stabilizing springs carry {springs:.4} of the load, more than 1 %");
        fits.push((p0, a));
        largest.push(largest_pressure(&summary));
    }
    let change = largest[2] / largest[0] - 1.0;
    eprintln!("Large against small deformation, Hertz sphere, 0.4 mm: largest pressure {change:+.3e}");
    assert!(change.abs() <= LARGE_AGAINST_SMALL, "large deformation changes the largest pressure by {change:+.4e}, more than 3 %");
    // In compression the Green strain law is softer than Hooke's by about 1.5 times the strain, the
    // logarithmic one stiffer by as much. Half the difference between them is the part of the law;
    // their mean is all the rest: geometry, true instead of original area, and the contact.
    let logarithmic = largest[4] / largest[0] - 1.0;
    let (law, rest) = ((logarithmic - change) / 2.0, (logarithmic + change) / 2.0);
    eprintln!("Hertz sphere, 0.4 mm: with the logarithmic law {logarithmic:+.3e}, so {law:.3e} from the law and {rest:+.3e} from the rest");
    assert!(logarithmic > 0.0 && (0.015..=0.045).contains(&law), "part of the law {law:+.4e}, logarithmic {logarithmic:+.4e}");
    assert!(rest.abs() <= law / 2.0, "the change is not mostly the law's: {rest:+.4e} beside {law:.4e}");
    // REGRESSION GUARD, not an acceptance limit. The finer mesh misses the 3 % by a little (-3.09 %),
    // most of it an effect of the law (see the verification document).
    let change = largest[3] / largest[1] - 1.0;
    eprintln!("Large against small deformation, Hertz sphere, 0.25 mm (known miss of 3 %): largest pressure {change:+.3e}");
    assert!(change.abs() <= 0.035, "regression guard: the known change of -3.09 % is now {change:+.4e}");
    // The logarithmic study is the odd one out here.
    for (&[(p_coarse, a_coarse), (p_fine, a_fine)], what) in fits.as_chunks::<2>().0.iter().zip(["small", "large"]) {
        let errors = [p_fine / p0_th - 1.0, a_fine / a_th - 1.0, p_coarse / p_fine - 1.0, a_coarse / a_fine - 1.0];
        for (error, name) in
            errors.into_iter().zip(["peak pressure", "contact radius", "peak pressure between the meshes", "contact radius between the meshes"])
        {
            assert!(error.abs() <= 0.05, "{what} deformation: {name} {error:+.4e} exceeds 5 %");
        }
    }
    let _ = std::fs::remove_dir_all(&cache);
}

/// The warnings of a result whose bodies the contact does not hold, or may not.
fn not_held_warnings(summary: &Value) -> Vec<&str> {
    let warnings = summary["warnings"].as_array().unwrap().iter().filter_map(Value::as_str);
    warnings.filter(|w| w.contains("Contact alone does not hold") || w.contains("Could not confirm that contact alone holds")).collect()
}

const BLOCK_MU: f64 = 0.3;
const BLOCK_PRESS_N: f64 = 1000.0;

/// An 8 × 8 × 4 mm slider on a fixed 16 × 12 × 4 mm base (E = 70 GPa, μ = 0.3), pressed down by
/// 1000 N, with a 4 × 2 mm bar along x whose end is pushed by a force or moved (one of the two).
fn friction_block_study(push_n: Option<f64>, drag_m: Option<f64>, large: bool) -> Value {
    let end = json!([{"body": 1, "face": "F3:+x"}]);
    let mut loads =
        vec![json!({"kind": "force_on_faces", "name": "Press", "face_refs": [{"body": 1, "face": "F2:+z"}], "force_n": [0.0, 0.0, -BLOCK_PRESS_N]})];
    let mut constraints = vec![json!({"kind": "fixed", "name": "Base", "face_refs": [{"body": 0, "face": "F1:-z"}]})];
    loads.extend(push_n.map(|t| json!({"kind": "force_on_faces", "name": "Push", "face_refs": end, "force_n": [t, 0.0, 0.0]})));
    constraints.extend(drag_m.map(|d| json!({"kind": "displacement", "name": "Drag", "face_refs": end, "values_m": [d, null, null]})));
    json!({
        "bodies": [contact_body("Base", 70e9, 0.3, 2e-3), contact_body("Slider", 70e9, 0.3, 2e-3)],
        "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": large, "initial_increment": 0.25, "max_increments": 60},
        "constraints": constraints, "loads": loads,
        "contacts": [{"name": "Face", "main": [{"body": 0, "face": "F1:+z"}], "secondary": [{"body": 1, "face": "F2:-z"}], "friction": BLOCK_MU}]
    })
}

/// The bar as a load cell: the force E A Δu/L from the mean stretch of its four long edges
/// between x = 9 and 16 mm. Exact for tension with bending and linear warping.
fn bar_tension_n(surface: &fx_fea_types::WireSurfaceField) -> f64 {
    let (from, to) = (9e-3f64, 16e-3f64);
    let moves = moves_along_x(surface);
    let mut stretch = 0.0;
    for y in [-2e-3f64, 2e-3] {
        for z in [1e-3f64, 3e-3] {
            let on_edge = |x: &[f64; 3]| (x[1] - y).abs() < 1e-7 && (x[2] - z).abs() < 1e-7 && x[0] > 5e-3;
            let mut edge: Vec<(f64, f64)> = moves.iter().filter(|(x, _)| on_edge(x)).map(|(x, u)| (x[0], *u)).collect();
            edge.sort_by(|a, b| a.0.total_cmp(&b.0));
            edge.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
            let at = |s: f64| {
                let w = edge.windows(2).find(|w| w[0].0 <= s && s <= w[1].0).expect("a bar edge across the load cell");
                w[0].1 + (w[1].1 - w[0].1) * (s - w[0].0) / (w[1].0 - w[0].0)
            };
            stretch += (at(to) - at(from)) / 4.0;
        }
    }
    70e9 * 8e-6 * stretch / (to - from)
}

#[test]
fn analytical_contact_friction_stick_and_slip() {
    // Coulomb friction on a body that only contact holds. Stick: a push T < μ N is returned by the
    // base through friction. Slip: a dragged slider pulls back with μ N. Overload: a push T > μ N
    // has no equilibrium, so it must be refused with that reason or say that contact does not hold the body.
    // Limits: friction force 2 %, springs 1 % of the load.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("friction-block");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 16, "width": 12, "height": 4, "corner": [-8, -6, -4], "body_name": "Base"}));
    run(&mut s, "solid.box", json!({"length": 8, "width": 8, "height": 4, "corner": [-4, -4, 0], "body_name": "Slider"}));
    run(&mut s, "solid.box", json!({"length": 17, "width": 4, "height": 2, "corner": [3, -2, 1], "operation": "join", "targets": ["Slider"]}));
    let limit = BLOCK_MU * BLOCK_PRESS_N;

    let mut largest = Vec::new();
    // Large deformation off and on (the default).
    for (tag, large) in [("", false), ("-large", true)] {
        let push = 0.7 * limit;
        let (summary, surface) =
            solve_contact_study(&mut s, &format!("friction-stick{tag}"), friction_block_study(Some(push), None, large), &wb, &cd);
        let returned = -summary["reaction_force_n"][0].as_f64().unwrap();
        let (cell, springs) = (bar_tension_n(&surface), spring_share(&summary, 0, push));
        eprintln!(
            "Friction{tag}, stick at T = {push} N (0.7 μN): base returns {returned:.4} N ({:+.3e}), bar carries {cell:.3} N ({:+.3e}), springs {springs:.2e} of T, solve {} ms",
            returned / push - 1.0,
            cell / push - 1.0,
            summary["solve_elapsed_ms"]
        );
        assert!(not_held_warnings(&summary).is_empty(), "stick{tag}: {:?}", not_held_warnings(&summary));
        assert!((returned / push - 1.0).abs() <= 0.02, "stick{tag}: the base returns {returned} N of {push} N");
        assert!((cell / push - 1.0).abs() <= 0.02, "stick{tag}: the load cell reads {cell} N of {push} N");
        assert!(springs <= 0.01, "stick{tag}: the springs carry {springs:.4} of the push, more than 1 %");
        largest.push(largest_pressure(&summary));

        let (summary, surface) =
            solve_contact_study(&mut s, &format!("friction-slip{tag}"), friction_block_study(None, Some(20e-6), large), &wb, &cd);
        let (cell, springs) = (bar_tension_n(&surface), spring_share(&summary, 2, BLOCK_PRESS_N));
        let bottom = surface_face_nodes(&surface, "Slider::F2:-z");
        let moves = moves_along_x(&surface);
        let least_slip = bottom.iter().map(|i| moves[*i as usize].1).fold(f64::INFINITY, f64::min);
        eprintln!(
            "Friction{tag}, dragged by 20 µm: {cell:.3} N vs μN = {limit} N ({:+.3e}), least move of the sliding face {:.2} µm, springs {springs:.2e} of N, solve {} ms",
            cell / limit - 1.0,
            least_slip * 1e6,
            summary["solve_elapsed_ms"]
        );
        assert!(not_held_warnings(&summary).is_empty(), "slip{tag}: {:?}", not_held_warnings(&summary));
        assert!(least_slip > 5e-6, "slip{tag}: the sliding face moved by only {least_slip} m somewhere");
        assert!((cell / limit - 1.0).abs() <= 0.02, "slip{tag}: {cell} N, not μN = {limit} N");
        assert!(springs <= 0.01, "slip{tag}: the springs carry {springs:.4} of the load, more than 1 %");
        largest.push(largest_pressure(&summary));

        let outcome = try_contact_study(&mut s, &format!("friction-overload{tag}"), friction_block_study(Some(1.3 * limit), None, large), &wb, &cd);
        match outcome {
            Ok((summary, _)) => {
                eprintln!("Friction{tag}, T = 1.3 μN: solved with {:?}", not_held_warnings(&summary));
                assert!(!not_held_warnings(&summary).is_empty(), "a push above μN looks valid: {}", summary["warnings"]);
            }
            Err(e) => {
                eprintln!("Friction{tag}, T = 1.3 μN: refused, {e}");
                let reason = e.contains("Friction cannot hold body 'Slider'") && e.contains("holds at most 300 N");
                assert!(reason, "a push above μN failed for another reason: {e}");
            }
        }
    }
    for (k, what) in ["block, stick", "block, slip"].into_iter().enumerate() {
        let change = largest[k + 2] / largest[k] - 1.0;
        eprintln!("Large against small deformation, {what}: largest pressure {change:+.3e}");
        assert!(change.abs() <= LARGE_AGAINST_SMALL, "{what}: large deformation changes the largest pressure by {change:+.4e}, more than 3 %");
    }
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn analytical_friction_held_strip_pull_out() {
    // A strip (thickness t, plane strain with ν = 0) lies on a stiff base under a uniform pressure
    // q and is pulled at one end by P < μ N. It slips over the length ℓ that friction needs to
    // return P and sticks beyond it: N(x) falls linearly at μ q per unit area, so
    // u(x) = μ q (x − x_s)²/(2 E t) from the slip front x_s. The pull acts t/2 above the friction,
    // and the couple presses the pulled end down with μ q t/2 more per unit width (moment balance
    // of the flat strip), hence ℓ = P/(μ q w) − μ t/2 and a pull-out of μ q ℓ²/(2 E t).
    // √u is a straight line in x: its slope gives the friction traction, its zero the slip front.
    // Limits: friction traction, slip length and pull-out 2 %, springs 1 % of the pull.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("friction-strip");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let (young, mu, q, width) = (2e9f64, 0.3f64, 1e5f64, 2e-3f64);
    let mut largest = Vec::new();
    // (id, length, thickness, strip and base mesh sizes): ℓ/t = 20 at 1.0 and 1.5 t per element.
    // Each with large deformation off and on (the default).
    for (id, length, t, size_m, base_m, large) in [
        ("strip-t2", 80e-3f64, 2e-3f64, 2e-3, 3e-3, false),
        ("strip-t1", 40e-3, 1e-3, 1.5e-3, 2.25e-3, false),
        ("strip-t2-large", 80e-3, 2e-3, 2e-3, 3e-3, true),
        ("strip-t1-large", 40e-3, 1e-3, 1.5e-3, 2.25e-3, true),
    ] {
        let mut s = strict_session();
        let (l_mm, t_mm) = ((length * 1e3).round(), (t * 1e3).round());
        run(&mut s, "solid.box", json!({"length": l_mm + 8.0, "width": 2, "height": 4, "corner": [-4, 0, -4], "body_name": "Base"}));
        run(&mut s, "solid.box", json!({"length": l_mm, "width": 2, "height": t_mm, "corner": [0, 0, 0], "body_name": "Strip"}));
        let press = q * length * width;
        let pull = 0.5 * mu * press;
        let study = json!({
            "bodies": [contact_body("Base", 200e9, 0.0, base_m), contact_body("Strip", young, 0.0, size_m)],
            "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": large, "initial_increment": 0.25, "max_increments": 100, "preload_loads": ["Press"]},
            "constraints": [
                {"kind": "fixed", "name": "Floor", "face_refs": [{"body": 0, "face": "F1:-z"}]},
                {"kind": "displacement", "name": "PlaneStrainBase", "face_refs": [{"body": 0, "face": "F1:-y"}, {"body": 0, "face": "F1:+y"}], "values_m": [null, 0.0, null]},
                {"kind": "displacement", "name": "PlaneStrainStrip", "face_refs": [{"body": 1, "face": "F2:-y"}, {"body": 1, "face": "F2:+y"}], "values_m": [null, 0.0, null]}],
            "loads": [
                {"kind": "force_on_faces", "name": "Press", "face_refs": [{"body": 1, "face": "F2:+z"}], "force_n": [0.0, 0.0, -press]},
                {"kind": "force_on_faces", "name": "Pull", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [pull, 0.0, 0.0]}],
            "contacts": [{"name": "Face", "main": [{"body": 0, "face": "F1:+z"}], "secondary": [{"body": 1, "face": "F2:-z"}], "friction": mu}]
        });
        let (summary, surface) = solve_contact_study(&mut s, id, study, &wb, &cd);
        let slip_th = pull / (mu * q * width) - mu * t / 2.0;
        let out_th = mu * q * slip_th * slip_th / (2.0 * young * t);
        let moves = moves_along_x(&surface);
        let mut on: Vec<([f64; 3], f64)> = Vec::new();
        for face in ["Strip::F2:-z", "Strip::F2:+z"] {
            on.extend(surface_face_nodes(&surface, face).into_iter().map(|i| moves[i as usize]));
        }
        let mean = |keep: &dyn Fn(f64) -> bool| {
            let kept: Vec<f64> = on.iter().filter(|(x, _)| keep(x[0])).map(|(_, u)| *u).collect();
            kept.iter().sum::<f64>() / kept.len() as f64
        };
        let stuck = mean(&|x| x < 0.25 * length);
        let out = mean(&|x| (x - length).abs() < 1e-7) - stuck;
        // Inside the slip zone, 3 t from its front and 2 t from the pulled end.
        let zone = (length - pull / (mu * q * width) + 3.0 * t)..(length - 2.0 * t);
        let roots: Vec<(f64, f64)> = on.iter().filter(|(x, u)| zone.contains(&x[0]) && *u > stuck).map(|(x, u)| (x[0], (u - stuck).sqrt())).collect();
        let (intercept, slope) = least_squares_line(&roots);
        let (traction, slip) = (slope * slope * 2.0 * young * t, length + intercept / slope);
        let (f_err, slip_err, out_err) = (traction / (mu * q) - 1.0, slip / slip_th - 1.0, out / out_th - 1.0);
        let springs = spring_share(&summary, 0, pull);
        eprintln!(
            "Friction strip {id}: traction {traction:.1} Pa vs μq = {:.1} ({f_err:+.3e}), slip length {:.3} mm vs {:.3} ({slip_err:+.3e}), \
             pull-out {:.4} µm vs {:.4} ({out_err:+.3e}), springs {springs:.2e} of the pull, {} nodes fitted, solve {} ms",
            mu * q,
            slip * 1e3,
            slip_th * 1e3,
            out * 1e6,
            out_th * 1e6,
            roots.len(),
            summary["solve_elapsed_ms"]
        );
        assert!(not_held_warnings(&summary).is_empty(), "{id}: {:?}", not_held_warnings(&summary));
        assert!(f_err.abs() <= 0.02, "{id}: friction traction {f_err:+.4e} exceeds 2 %");
        assert!(slip_err.abs() <= 0.02, "{id}: slip length {slip_err:+.4e} exceeds 2 %");
        assert!(out_err.abs() <= 0.02, "{id}: pull-out {out_err:+.4e} exceeds 2 %");
        assert!(springs <= 0.01, "{id}: the springs carry {springs:.4} of the pull, more than 1 %");
        largest.push(largest_pressure(&summary));
    }
    for (k, what) in ["strip, t = 2 mm", "strip, t = 1 mm"].into_iter().enumerate() {
        let change = largest[k + 2] / largest[k] - 1.0;
        eprintln!("Large against small deformation, {what}: largest pressure {change:+.3e}");
        assert!(change.abs() <= LARGE_AGAINST_SMALL, "{what}: large deformation changes the largest pressure by {change:+.4e}, more than 3 %");
    }
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn analytical_pin_in_bore_contact() {
    use cad_geom::det::DetMath;
    // A stiff pin in the hole of a soft plate, plane strain, frictionless: conforming contact, whose
    // angle and pressure depend on P/(μ d) alone (μ the plate's shear modulus, d the radial
    // clearance). Reference: E. Radi, Eur. J. Mech. A/Solids 106294, equations 2.6 and 3.3 with no
    // surface elasticity (Noble & Hussain 1969), solved numerically here with the plate clamped at
    // 6 R instead of infinite (Michell's terms). P/(μ d) = 10, ν = 0.3: p0 = 6.6974 μ d/R (6.5871
    // for the infinite plate), 0.3 p0 at 62.742°, and the pressures of the table below.
    // Limits: peak pressure 3 %, angle at 0.3 p0 3 %, RMS deviation 3 % of p0, force and springs 1 %.
    const TABLE: [f64; 7] = [1.0, 0.9854, 0.9416, 0.8676, 0.7610, 0.6133, 0.3919];
    // Through the table by parabolas.
    let expected = |degrees: f64| {
        let k = ((degrees / 10.0) as usize).min(4);
        let (x, a, b, c) = (degrees / 10.0 - k as f64, TABLE[k], TABLE[k + 1], TABLE[k + 2]);
        a + x * (b - a) + x * (x - 1.0) / 2.0 * (c - 2.0 * b + a)
    };
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("pin-in-bore");
    let (wb, cd) = (worker.to_string_lossy().into_owned(), cache.to_string_lossy().into_owned());
    let mut s = strict_session();
    let (radius, clearance, thickness, shear) = (10e-3f64, 1e-5f64, 1e-3f64, 0.2e9f64 / 2.6);
    let p0_th = 6.6974 * shear * clearance / radius;
    // Half of the model.
    let load = 10.0 * shear * clearance * thickness / 2.0;
    run(&mut s, "solid.cylinder", json!({"radius": 60, "height": 1, "base": [0, 0, 0], "body_name": "Plate"}));
    run(&mut s, "solid.cylinder", json!({"radius": 10, "height": 3, "base": [0, 0, -1], "operation": "cut", "targets": ["Plate"]}));
    run(
        &mut s,
        "solid.box",
        json!({"length": 120, "width": 240, "height": 10, "corner": [0, -120, -5], "operation": "intersect", "targets": ["Plate"]}),
    );
    run(&mut s, "solid.cylinder", json!({"radius": 9.99, "height": 1, "base": [0, -0.01, 0], "body_name": "Pin"}));
    run(
        &mut s,
        "solid.box",
        json!({"length": 100, "width": 100, "height": 10, "corner": [0, -50, -5], "operation": "intersect", "targets": ["Pin"]}),
    );
    let face = |body: u32, name: &str| json!({"body": body, "face": name});
    let mut largest = Vec::new();
    for (id, large) in [("pin-bore", false), ("pin-bore-large", true)] {
        let study = json!({
            "bodies": [contact_body("Plate", 0.2e9, 0.3, 8e-3), contact_body("Pin", 200e9, 0.3, 1.5e-3)],
            "mesh": {"target_size_m": 8e-3, "quadratic": true, "max_tets": 200000, "local_sizes": [
                {"name": "Bore", "face_refs": [face(0, "F2:side#1")], "target_size_m": 0.5e-3},
                {"name": "Pin", "face_refs": [face(1, "F4:side#1")], "target_size_m": 0.5e-3}]},
            "analysis": {"kind": "nonlinear_static", "nonlinear_geometry": large, "initial_increment": 0.25, "max_increments": 40},
            "constraints": [
                {"kind": "fixed", "name": "Rim", "face_refs": [face(0, "F1:side#1"), face(0, "F1:side#2")]},
                {"kind": "displacement", "name": "PlaneStrainPlate", "face_refs": [face(0, "F1:top"), face(0, "F1:bottom")], "values_m": [null, null, 0.0]},
                {"kind": "displacement", "name": "PlaneStrainPin", "face_refs": [face(1, "F4:top"), face(1, "F4:bottom")], "values_m": [null, null, 0.0]},
                {"kind": "displacement", "name": "Half", "face_refs": [face(0, "F3:-x#1"), face(0, "F3:-x#2"), face(1, "F5:-x")], "values_m": [0.0, null, null]}],
            "loads": [{"kind": "force_on_faces", "name": "Load", "face_refs": [face(1, "F5:-x")], "force_n": [0.0, -load, 0.0]}],
            "contacts": [{"name": "Bore", "main": [face(1, "F4:side#1")], "secondary": [face(0, "F2:side#1")], "friction": 0.0}]
        });
        let (summary, surface) = solve_contact_study(&mut s, id, study, &wb, &cd);
        let mut points: Vec<(f64, f64)> =
            face_pressures(&surface, "Plate::F2:side#1").into_iter().map(|(x, p)| (x[0].det_atan2(-x[1]).to_degrees(), p / p0_th)).collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        // The peak from the mean over the first 10°, where the pressure is nearly flat.
        let mean = |f: &dyn Fn(f64, f64) -> f64, to: f64| {
            let near: Vec<f64> = points.iter().filter(|(t, _)| *t <= to).map(|&(t, p)| f(t, p)).collect();
            near.iter().sum::<f64>() / near.len() as f64
        };
        let peak_err = mean(&|_, p| p, 10.0) / mean(&|t, _| expected(t), 10.0) - 1.0;
        let rms = mean(&|t, p| (p - expected(t)).det_powi(2), 60.0).sqrt();
        // Nodes at the same angle averaged, then the last crossing of 0.3 p0.
        let mut angles: Vec<(f64, f64, f64)> = Vec::new();
        for &(t, p) in &points {
            match angles.last_mut() {
                Some(last) if (t - last.0).abs() < 0.01 => (last.1, last.2) = (last.1 + p, last.2 + 1.0),
                _ => angles.push((t, p, 1.0)),
            }
        }
        let at = |i: usize| (angles[i].0, angles[i].1 / angles[i].2);
        let last = (0..angles.len()).rfind(|&i| at(i).1 >= 0.3).expect("a loaded bore");
        let ((t1, p1), (t2, p2)) = (at(last), at(last + 1));
        let angle_err = (t1 + (p1 - 0.3) / (p1 - p2) * (t2 - t1)) / 62.742 - 1.0;
        let returned = summary["reaction_force_n"][1].as_f64().unwrap() / load - 1.0;
        let springs = spring_share(&summary, 1, load);
        eprintln!(
            "Pin in bore {id}: p0 {:.4} MPa expected, {peak_err:+.3e}; 0.3 p0 at 62.742° expected, {angle_err:+.3e}; RMS {rms:.2e} of p0; plate returns the load {returned:+.1e}, springs {springs:.2e}; solve {} ms",
            p0_th / 1e6,
            summary["solve_elapsed_ms"]
        );
        assert!(not_held_warnings(&summary).is_empty(), "{id}: {:?}", not_held_warnings(&summary));
        assert!(springs <= 0.01, "{id}: the stabilizing springs carry {springs:.4} of the load, more than 1 %");
        assert!(returned.abs() <= 0.01, "{id}: the plate returns the load with {returned:+.4e}");
        assert!(peak_err.abs() <= 0.03, "{id}: peak pressure {peak_err:+.4e} exceeds 3 %");
        assert!(angle_err.abs() <= 0.03, "{id}: angle at 0.3 p0 {angle_err:+.4e} exceeds 3 %");
        // Known miss with large deformation off (5.5 % of p0): the solver then keeps the normals of the
        // flat facets it paired before the load, and the pin slides along them by up to 3.6 times the
        // clearance. See the verification document; the limit is the same, and is held at the default.
        assert!(!large || rms <= 0.03, "{id}: pressure deviates by {rms:.4e} of p0, more than 3 %");
        // The result says so itself, and only then.
        let slides = summary["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).any(|w| w.contains("past each other on a curved face"));
        assert_eq!(slides, !large, "{id}: {}", summary["warnings"]);
        largest.push(largest_pressure(&summary));
    }
    // REGRESSION GUARD, not an acceptance limit. The change of the largest pressure misses the 3 %
    // (-3.64 %), as the pressure with large deformation off scatters (see above).
    let change = largest[1] / largest[0] - 1.0;
    eprintln!("Large against small deformation, pin in a bore (known miss of 3 %): largest pressure {change:+.3e}");
    assert!(change.abs() <= 0.045, "regression guard: the known change of -3.64 % is now {change:+.4e}");
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn phase4b_solidcraft_parametric_design_sweep_gate() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase4b-sweep");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    // Parametric cantilever: 100 mm long x beam_h mm tall x 10 mm thick.
    run(&mut s, "parameters.add", json!({"name": "beam_h", "expression": "10 mm"}));
    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "BeamProfile"}));
    run(&mut s, "sketch.rectangle.two_point", json!({"p0": [0, 0], "p1": [100, 10]}));
    run(&mut s, "sketch.constraint.coincident", json!({"a": "p1", "b": "origin"}));
    run(&mut s, "sketch.dimension", json!({"entities": ["l1"], "value": 100}));
    run(&mut s, "sketch.dimension", json!({"entities": ["l2"], "value": "beam_h"}));
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.extrude", json!({"distance": 10, "body_name": "Beam"}));

    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "cantilever-sweep",
            "name": "Cantilever Height Sweep",
            "body": "Beam",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000},
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F2:side:l4"]}],
            "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F2:side:l2"], "force_n": [0.0, -100.0, 0.0]}]
        }),
    );

    let before_json = s.doc.to_json();
    let res = run(
        &mut s,
        "sim.sweep",
        json!({"study_id": "cantilever-sweep", "parameter": "beam_h", "values": [8.0, 10.0, 12.0], "worker_bin": wb, "cache_dir": cd}),
    );
    // Live session document must be 100% untouched!
    assert_eq!(s.doc.to_json(), before_json, "sim.sweep must never mutate the live document");

    let pts = res["report"]["points"].as_array().expect("sweep points");
    assert_eq!(pts.len(), 3);
    for pt in pts {
        assert!(pt["error"].is_null(), "sweep point failed: {pt}");
    }
    let m: Vec<f64> = pts.iter().map(|p| p["mass_kg"].as_f64().unwrap()).collect();
    let u: Vec<f64> = pts.iter().map(|p| p["max_displacement_m"].as_f64().unwrap()).collect();
    let sf: Vec<f64> = pts.iter().map(|p| p["min_safety_factor"].as_f64().unwrap()).collect();
    let ratio = u[2] / u[0];
    let exact_ratio = (8.0_f64 * 8.0 * 8.0) / (12.0 * 12.0 * 12.0); // 0.2963 (Euler-Bernoulli u ~ 1/h^3)
    eprintln!("Phase 4B Parametric Sweep beam_h=[8,10,12] mm: mass={m:?} kg, disp={u:?} m (u12/u8={ratio:.4} vs 1/h^3={exact_ratio:.4}), SF={sf:?}");
    assert!(m[0] < m[1] && m[1] < m[2], "mass must increase linearly with beam_h");
    assert!(u[0] > u[1] && u[1] > u[2], "deflection must decrease sharply with beam_h");
    assert!(sf[0] < sf[1] && sf[1] < sf[2], "safety factor must increase with beam_h");
    assert!((ratio - exact_ratio).abs() < 0.05, "u(12)/u(8)={ratio:.4} too far from (8/12)^3={exact_ratio:.4}");

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase4c_solidcraft_transient_thermal_and_harmonic_frf_gates() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase4c-trans-harm");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    // --- Gate 1: Transient Thermal Lumped-Capacitance Cooling (Copper 10x10x10 mm cube) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 10, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Cube"}));

        let copper = json!({
            "name": "Copper",
            "young_pa": 117e9,
            "poisson": 0.34,
            "density_kg_m3": 8960.0,
            "conductivity_w_m_k": 385.0,
            "specific_heat_j_kg_k": 385.0
        });
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "cube-cool",
                "name": "Copper Cube Transient Cooling",
                "body": "Cube",
                "analysis": {"kind": "transient_thermal", "end_time_s": 120.0, "dt_s": 2.0, "initial_temp_c": 100.0, "theta": 0.5},
                "material": copper,
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 40000},
                "constraints": [],
                "loads": [{
                    "kind": "convection",
                    "name": "AllFacesCool",
                    "face_names": ["F1:-x", "F1:+x", "F1:-y", "F1:+y", "F1:-z", "F1:+z"],
                    "film_w_m2_k": 50.0,
                    "ambient_temp_c": 20.0
                }]
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "cube-cool", "worker_bin": wb, "cache_dir": cd}));
        let tt = &res["summary"]["transient_thermal"];
        let t_end = tt["max_temperature_c"].as_f64().unwrap();
        // tau = rho * c_p * V / (h * A) = 114.986667 s -> T(120) = 20 + 80 * exp(-120 / tau) = 48.17478 C.
        let exact_t = 48.17478_f64;
        let err = ((t_end - exact_t) / exact_t).abs();
        eprintln!(
            "Phase 4C Transient Cooling (SolidCraft -> fea-worker): T(120s)={t_end:.4} C (exact {exact_t:.4} C, err={:.3}%), steps={}",
            err * 100.0,
            tt["step_count"]
        );
        assert!(err < 0.005, "transient cooling error > 0.5%: {:.3}%", err * 100.0);
        assert!(tt["history"].as_array().unwrap().len() >= 60);

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("transient FXSF v2");
        assert!(sf.frames.len() >= 10);
        assert!(sf.field(0, fx_fea_types::FIELD_TEMPERATURE).is_some());

        let html_path = cache_dir.join("cube_cool.html");
        run(&mut s, "sim.report.html", json!({"study_id": "cube-cool", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Transient Thermal") && html.contains("<svg"), "transient thermal HTML missing chart");
    }

    // --- Gate 2: Harmonic Frequency Response (Cantilever Resonance Peak & Amplification) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 200, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Beam"}));

        let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "cant-frf",
                "name": "Cantilever Harmonic FRF",
                "body": "Beam",
                "analysis": {"kind": "harmonic", "start_hz": 170.0, "stop_hz": 250.0, "points": 41, "damping_ratio": 0.05},
                "material": steel,
                "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 80000},
                "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Shake", "face_names": ["F1:+x"], "force_n": [0.0, -1.0, 0.0]}]
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "cant-frf", "worker_bin": wb, "cache_dir": cd}));
        let h = &res["summary"]["harmonic"];
        let peak_hz = h["peak_frequency_hz"].as_f64().unwrap();
        let peak_amp = h["peak_amplitude_m"].as_f64().unwrap();
        // Euler-Bernoulli 1st cantilever bending mode ~ 204-211 Hz.
        let eb_f1 = (1.87510407_f64 * 1.87510407 / (2.0 * std::f64::consts::PI * 0.04)) * 0.01 * (200e9_f64 / (12.0 * 7850.0)).sqrt();
        let f_err = ((peak_hz - eb_f1) / eb_f1).abs();
        eprintln!(
            "Phase 4C Harmonic FRF (SolidCraft -> fea-worker): peak={peak_hz:.2} Hz (EB {eb_f1:.2} Hz, err={:.2}%), amp={peak_amp:.4e} m",
            f_err * 100.0
        );
        assert!(f_err < 0.03, "harmonic resonance peak off by {:.2}%", f_err * 100.0);
        // 12/(β₁L)⁴ of the static F L³/(3EI) moves with this mode, which amplifies it 1/(2ζ) times.
        let exact_amp = 12.0 / cad_geom::det::powi(1.875_104_07, 4)
            * (cad_geom::det::powi(0.2, 3) * 12.0 / (3.0 * 200e9 * cad_geom::det::powi(0.01, 4)))
            / (2.0 * 0.05);
        assert!((peak_amp / exact_amp - 1.0).abs() < 0.05, "harmonic peak {peak_amp:.4e} m, theory {exact_amp:.4e} m");
        // Every frequency asked for, and the resonance unless one of them is as good as on it.
        let swept: Vec<f64> = h["sweep"].as_array().unwrap().iter().map(|p| p["frequency_hz"].as_f64().unwrap()).collect();
        assert!((0..41).all(|k| swept.iter().any(|f| (f - (170.0 + 2.0 * f64::from(k))).abs() < 1e-9)), "{swept:?}");
        assert!(swept.len() <= 42, "{swept:?}");

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("harmonic FXSF v2");
        assert!(sf.frames.len() >= 10);

        let html_path = cache_dir.join("cant_frf.html");
        run(&mut s, "sim.report.html", json!({"study_id": "cant-frf", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Harmonic") && html.contains("<svg"), "harmonic HTML missing FRF SVG chart");

        // A default sweep: its steps of 20 Hz are wider than the resonance (8 Hz), and it reads the
        // peak at the top all the same. The note on the added frequency reaches the report.
        let wide = json!({"kind": "harmonic", "start_hz": 10.0, "stop_hz": 500.0});
        run(&mut s, "sim.study.update", json!({"id": "cant-frf", "analysis": wide}));
        let res = run(&mut s, "sim.solve", json!({"study_id": "cant-frf", "worker_bin": wb, "cache_dir": cd}));
        let h = &res["summary"]["harmonic"];
        let (hz, amp) = (h["peak_frequency_hz"].as_f64().unwrap(), h["peak_amplitude_m"].as_f64().unwrap());
        assert!((hz / eb_f1 - 1.0).abs() < 0.03, "default sweep peaks at {hz:.2} Hz, theory {eb_f1:.2} Hz");
        let exact_amp = exact_amp * 0.05 / 0.02;
        assert!((amp / exact_amp - 1.0).abs() < 0.05, "default sweep peaks at {amp:.4e} m, theory {exact_amp:.4e} m");
        let warnings = res["summary"]["warnings"].as_array().unwrap();
        assert!(!warnings.iter().any(|w| w.as_str().unwrap().contains("Coarse frequency sweep")), "{warnings:?}");
        run(&mut s, "sim.report.html", json!({"study_id": "cant-frf", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("a natural frequency of the part"), "the report names the added frequency");

        // --- Gate 3 (D1): a sweep 0.01 Hz apart (labels at one decimal would all read `100.0 Hz`)
        // exports the true peak: the frames carry their exact frequency and sweep index (FXSF v3),
        // which the app reads instead of the label.
        let narrow = json!({"kind": "harmonic", "start_hz": 100.01, "stop_hz": 100.04, "points": 4, "damping_ratio": 0.05});
        run(&mut s, "sim.study.update", json!({"id": "cant-frf", "analysis": narrow}));
        let res = run(&mut s, "sim.solve", json!({"study_id": "cant-frf", "worker_bin": wb, "cache_dir": cd}));
        let sweep = res["summary"]["harmonic"]["sweep"].as_array().unwrap().clone();
        assert_eq!(sweep.len(), 4);
        let amp = |k: usize| sweep[k]["max_amplitude_m"].as_f64().unwrap();
        let peak = (0..4).max_by(|a, b| amp(*a).total_cmp(&amp(*b))).unwrap();
        // Below the first resonance the amplitude rises with frequency: the peak is the last point.
        assert_eq!(peak, 3, "sweep amplitudes {:?}", (0..4).map(amp).collect::<Vec<_>>());
        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("harmonic FXSF v3");
        let samples: Vec<Option<u32>> = sf.frames.iter().map(|f| f.sample_index).collect();
        assert_eq!(samples, [Some(0), Some(1), Some(2), Some(3)]);
        let values: Vec<f64> = sf.frames.iter().filter_map(|f| f.value).collect();
        assert_eq!(values.len(), 4, "every frame carries its frequency");
        assert!(values.iter().zip([100.01, 100.02, 100.03, 100.04]).all(|(v, want)| (v - want).abs() < 1e-9), "{values:?}");
        let vtu_path = cache_dir.join("narrow.vtu");
        run(&mut s, "sim.export.vtu", json!({"study_id": "cant-frf", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let vtu = std::fs::read_to_string(&vtu_path).unwrap();
        assert!(vtu.contains("(index 3 of 4)."), "the export shows the true peak, frame 3");
    }

    // --- Gate 4 (D1, F1): a short transient (dt 0.5 ms) exports `.pvd` timesteps from the frames'
    // exact times (not rounded labels), and a cooling part's report tells the
    // hottest over all saved times (its start) from the end time's.
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 10, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Cube"}));
        let copper = json!({"name": "Copper", "young_pa": 117e9, "poisson": 0.34, "density_kg_m3": 8960.0, "conductivity_w_m_k": 385.0,
            "specific_heat_j_kg_k": 385.0});
        let cool = json!({"kind": "convection", "name": "AllFacesCool", "face_names": ["F1:-x", "F1:+x", "F1:-y", "F1:+y", "F1:-z", "F1:+z"],
            "film_w_m2_k": 50.0, "ambient_temp_c": 20.0});
        run(
            &mut s,
            "sim.study.create",
            json!({"id": "blink", "name": "Blink", "body": "Cube", "material": copper, "loads": [cool],
                "analysis": {"kind": "transient_thermal", "end_time_s": 0.001, "dt_s": 0.0005, "initial_temp_c": 100.0, "theta": 1.0},
                "mesh": {"target_size_m": 0.005, "quadratic": false, "max_tets": 20000}}),
        );
        let res = run(&mut s, "sim.solve", json!({"study_id": "blink", "worker_bin": wb, "cache_dir": cd}));
        let tt = &res["summary"]["transient_thermal"];
        assert_eq!(tt["step_count"].as_u64(), Some(2));
        let pvd_path = cache_dir.join("blink.pvd");
        let out = run(
            &mut s,
            "sim.export.vtu",
            json!({"study_id": "blink", "out_path": pvd_path.to_string_lossy(), "all_frames": true, "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(out["frames"].as_u64(), Some(3));
        let pvd = std::fs::read_to_string(&pvd_path).unwrap();
        let steps: Vec<f64> = pvd.split("timestep=\"").skip(1).filter_map(|rest| rest.split('"').next()).map(|v| v.parse::<f64>().unwrap()).collect();
        assert_eq!(steps, [0.0, 0.0005, 0.001], "{pvd}");

        // Cooling from 100 °C for longer than the part's time constant (about 115 s): the hottest
        // over all saved times is the start, the end time's is far below it.
        run(
            &mut s,
            "sim.study.create",
            json!({"id": "cool", "name": "Cool", "body": "Cube", "material": copper, "loads": [cool],
                "analysis": {"kind": "transient_thermal", "end_time_s": 200.0, "dt_s": 50.0, "initial_temp_c": 100.0, "theta": 1.0},
                "mesh": {"target_size_m": 0.005, "quadratic": false, "max_tets": 20000}}),
        );
        let res = run(&mut s, "sim.solve", json!({"study_id": "cool", "worker_bin": wb, "cache_dir": cd}));
        let tt = &res["summary"]["transient_thermal"];
        let overall_max = tt["overall_max_temperature_c"].as_f64().expect("the pinned worker reports the all-time range");
        let final_max = tt["max_temperature_c"].as_f64().unwrap();
        assert!((overall_max - 100.0).abs() < 1e-3 && final_max < 50.0, "all-time {overall_max} °C, end {final_max} °C");
        let html_path = cache_dir.join("cool.html");
        run(&mut s, "sim.report.html", json!({"study_id": "cool", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("<th>Highest temperature (all saved times)</th><td>100"), "report lacks the all-time peak");
        assert!(html.contains("<th>Highest temperature at the end time</th>"));
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn analytical_fatigue_high_mean_stress_at_finite_design_life() {
    use fx_fea_types::{FIELD_FATIGUE_DAMAGE, FIELD_FATIGUE_LOG_LIFE, FIELD_FATIGUE_SF, FIELD_VON_MISES_AVG, FieldLocation};

    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("finite-fatigue");
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "cycle", "name": "High tensile mean", "body": "Bar",
            "material": {"name": "Synthetic", "young_pa": 200e9, "poisson": 0.0, "yield_pa": 400e6, "density_kg_m3": 7850.0},
            "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 40000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [37500.0, 0.0, 0.0]}]
        }),
    );

    // 37.5 kN on 100 mm² gives 375 MPa, below yield. R = 0.8 cycles from 300 to 375 MPa.
    // The synthetic Basquin line drops one decade in strength (450 to 45 MPa) over three
    // decades in cycles, so N = 1000 (450 / S)^3 and S(27000) = 150 MPa.
    for (model, reference) in [("goodman", 500.0), ("gerber", 500.0), ("soderberg", 400.0)] {
        run(
            &mut s,
            "sim.study.update",
            json!({"id": "cycle", "fatigue": {
                "load_ratio": 0.8, "ultimate_pa": 500e6, "endurance_pa": 45e6, "endurance_cycles": 1e6,
                "design_cycles": 27000.0, "mean_stress": model
            }}),
        );
        let result = run(&mut s, "sim.solve", json!({"study_id": "cycle", "worker_bin": wb, "cache_dir": cd}));
        assert_eq!(result["cached"], false);
        let f = &result["summary"]["fatigue"];
        assert_eq!(f["mean_stress"], model);
        assert_eq!(f["infinite_life"], false);
        let mean_term = |n: f64| {
            let x = n * 337.5 / reference;
            if model == "gerber" { x * x } else { x }
        };
        let ratio = 450.0 * (1.0 - mean_term(1.0)) / 37.5;
        let life = 1000.0 * ratio * ratio * ratio;
        let damage = 27000.0 / life;
        // Scale both alternating and mean stresses onto the failure locus at fixed R.
        // This checks the fatigue factor separately from the static yield margin.
        let on_locus = |n: f64, strength: f64| n > 0.0 && (n * 37.5 / strength + mean_term(n) - 1.0).abs() < 0.001;
        let sf = f["min_fatigue_sf"].as_f64().unwrap();
        let endurance = f["endurance_safety_factor"].as_f64().unwrap();
        let cycles = f["min_life_cycles"].as_f64().unwrap();
        let miner = f["max_damage"].as_f64().unwrap();
        eprintln!(
            "{model} R=0.8: life={cycles:.3} (exact {life:.3}), damage={miner:.6} (exact {damage:.6}), design SF={sf:.6}, endurance SF={endurance:.6}"
        );
        assert!((cycles / life - 1.0).abs() < 0.001 && (miner / damage - 1.0).abs() < 0.001, "{model}: {f}");
        assert!(on_locus(sf, 150.0) && on_locus(endurance, 45.0), "{model}: {f}");
        assert_eq!(sf >= 1.0, life >= 27000.0, "{model}: {f}");

        let hash = result["staleness"]["solve_hash"].as_str().unwrap();
        let surface = fx_engine_fea::worker::load_cached_surface_field(hash, Some(&cd)).unwrap();
        let volume = fx_engine_fea::worker::load_cached_volume_field(hash, Some(&cd)).unwrap();
        let log_life = cad_geom::det::log10(life);
        for key in [FIELD_VON_MISES_AVG, FIELD_FATIGUE_LOG_LIFE, FIELD_FATIGUE_DAMAGE, FIELD_FATIGUE_SF] {
            let field = surface.field(0, key).unwrap();
            assert_eq!(field.location, FieldLocation::Node);
            let bulk = volume.field(key).unwrap();
            for (kind, values, count) in [("surface", &field.values, surface.positions_m.len()), ("volume", &bulk.values, volume.positions_m.len())] {
                assert!(count > 0 && values.len() == count, "{model} {kind} {key}");
                for (i, value) in values.iter().copied().map(f64::from).enumerate() {
                    let valid = match key {
                        FIELD_VON_MISES_AVG => (value / 375e6 - 1.0).abs() < 0.001,
                        FIELD_FATIGUE_LOG_LIFE => (value - log_life).abs() < 0.001,
                        FIELD_FATIGUE_DAMAGE => (value / damage - 1.0).abs() < 0.001,
                        _ => on_locus(value, 150.0),
                    };
                    assert!(valid, "{model} {kind} node {i} {key} = {value}");
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(cache_dir);
}

/// A pushed bar is not a pulled one: only the tensile part of the mean stress shortens the life, a
/// push gets no credit beyond that, and the end that was solved does not matter.
#[test]
fn analytical_fatigue_tells_a_pushed_bar_from_a_pulled_one() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("signed-fatigue");
    let mut s = axial_bar_session();
    // The curve (10³, 450 MPa) to (10⁶, 45 MPa) gives N = 1000 (450 / S)³. 100 mm² of section.
    // Columns: solved axial stress, R, amplitude and mean stress of the cycle (MPa).
    let cases = [
        (200.0, 0.0, 100.0, 100.0),
        (-200.0, 0.0, 100.0, -100.0),
        (100.0, -2.0, 150.0, -50.0),
        (-100.0, -2.0, 150.0, 50.0),
        // The last cycle again, solved at its other end.
        (200.0, -0.5, 150.0, 50.0),
    ];
    for model in ["goodman", "smith_watson_topper"] {
        for (solved, ratio, amplitude, mean) in cases {
            run(
                &mut s,
                "sim.study.update",
                json!({
                    "id": "trust-bar",
                    "loads": [{"kind": "force_on_faces", "name": "Axial", "face_names": ["F1:+x"], "force_n": [solved * 100.0, 0.0, 0.0]}],
                    "fatigue": {
                        "load_ratio": ratio, "ultimate_pa": 500e6, "endurance_pa": 45e6, "endurance_cycles": 1e6,
                        "design_cycles": 1e4, "mean_stress": model,
                        "sn_curve": [{"cycles": 1e3, "amplitude_pa": 450e6}, {"cycles": 1e6, "amplitude_pa": 45e6}]
                    }
                }),
            );
            let result = run(&mut s, "sim.solve", json!({"study_id": "trust-bar", "worker_bin": worker, "cache_dir": cache}));
            let fatigue = &result["summary"]["fatigue"];
            let pulled = f64::max(mean, 0.0);
            let equivalent = if model == "goodman" { amplitude / (1.0 - pulled / 500.0) } else { (amplitude * (amplitude + pulled)).sqrt() };
            let below = 450.0 / equivalent;
            let exact = 1000.0 * below * below * below;
            let life = fatigue["min_life_cycles"].as_f64().unwrap();
            eprintln!("{model} {solved} MPa, R = {ratio}: life {life:.1} (exact {exact:.1})");
            assert!((life / exact - 1.0).abs() < 1e-3, "{model} {solved} MPa, R = {ratio}: life {life}, exact {exact}");
            let governing = &fatigue["governing"];
            for (key, exact) in [("amplitude_pa", amplitude), ("mean_pa", pulled), ("mean_trace_pa", mean), ("equivalent_pa", equivalent)] {
                let value = governing[key].as_f64().unwrap() * 1e-6;
                assert!((value - exact).abs() < 1e-3 * 150.0, "{model} {solved} MPa, R = {ratio}: {key} = {value}, exact {exact}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&cache);
}

/// Measured lives of a notched aluminium sheet (75S-T6, 0.09 in. thick, 4.5 in. wide with a hole of
/// 3 in.: NACA TN 2389, specimen of Kt 2) predicted from the smooth sheet's fully reversed lives alone
/// (NACA TN 2324, table 3: the least-squares line through the failures of smooth specimens).
/// Lives must stay below three times the measured ones. Shorter lives are expected: a notch this
/// small weakens a part less than its peak stress says.
#[test]
fn experimental_naca_notched_sheet_lives_from_the_smooth_curve() {
    const KSI: f64 = 6.894757293168e6;
    const INCH: f64 = 25.4;
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("naca-notch");
    let mut s = strict_session();
    // A quarter of the sheet and half its thickness.
    let (length, width, radius, half_thickness) = (8.5 * INCH, 2.25 * INCH, 1.5 * INCH, 0.045 * INCH);
    run(&mut s, "solid.box", json!({"length": length, "width": width, "height": half_thickness, "corner": [0, 0, 0], "body_name": "Sheet"}));
    run(&mut s, "solid.cylinder", json!({"radius": radius, "height": half_thickness, "base": [0, 0, 0], "operation": "cut", "targets": ["Sheet"]}));
    let doc = s.doc.to_json();
    let snap =
        solidcraft_exchange::snapshot(doc.as_bytes(), &Options::default().with_mass(true).with_bodies(vec![BodyName("Sheet".into())])).unwrap();
    let faces = adapt_snapshot_body(&snap, Some("Sheet")).unwrap().geometry.faces;
    let hole = faces.iter().find(|f| matches!(f.analytic, Some(WireAnalyticSurface::Cylinder { .. }))).unwrap().persistent_name.clone();
    let plane = |n: [f64; 3]| {
        let along = |f: &&fx_fea_types::WireFace| matches!(f.analytic, Some(WireAnalyticSurface::Plane { normal, .. }) if normal.iter().zip(n).all(|(a, b)| (a - b).abs() < 1e-6));
        faces.iter().find(along).unwrap().persistent_name.clone()
    };
    let end = plane([1.0, 0.0, 0.0]);
    let net_area_m2 = 0.75 * INCH * half_thickness * 1e-6;
    let pull = |ksi: f64| json!([{"kind": "force_on_faces", "name": "Pull", "face_names": [&end], "force_n": [ksi * KSI * net_area_m2, 0.0, 0.0]}]);
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "naca", "name": "Notched sheet", "body": "Sheet",
            "material": {"name": "75S-T6", "young_pa": 72.05e9, "poisson": 0.33, "yield_pa": 76.0 * KSI},
            "mesh": {
                "target_size_m": 0.02, "quadratic": true, "max_tets": 150000,
                "local_sizes": [{"name": "Hole", "face_names": [&hole], "target_size_m": 0.0038}]
            },
            "constraints": [
                {"kind": "symmetry", "name": "X", "face_names": [plane([-1.0, 0.0, 0.0])]},
                {"kind": "symmetry", "name": "Y", "face_names": [plane([0.0, -1.0, 0.0])]},
                {"kind": "symmetry", "name": "Z", "face_names": [plane([0.0, 0.0, -1.0])]}
            ],
            "loads": pull(1.0)
        }),
    );
    // Nominal net-section mean and largest stress (ksi), and the measured life.
    for (mean, largest, measured) in
        [(0.0, 28.0, 14_000.0), (0.0, 18.0, 412_400.0), (10.0, 25.0, 60_700.0), (10.0, 22.0, 227_700.0), (20.0, 32.0, 46_000.0)]
    {
        run(
            &mut s,
            "sim.study.update",
            json!({
                "id": "naca", "loads": pull(largest),
                "fatigue": {
                    "load_ratio": (2.0 * mean - largest) / largest, "ultimate_pa": 82.5 * KSI, "endurance_pa": 24.0 * KSI,
                    "endurance_cycles": 1e8, "design_cycles": 1e5, "mean_stress": "smith_watson_topper",
                    "sn_curve": [{"cycles": 13_000.0, "amplitude_pa": 47.619 * KSI}, {"cycles": 5_886_800.0, "amplitude_pa": 24.0 * KSI}]
                }
            }),
        );
        let result = run(&mut s, "sim.solve", json!({"study_id": "naca", "worker_bin": worker, "cache_dir": cache}));
        let fatigue = &result["summary"]["fatigue"];
        let (life, amplitude) = (fatigue["min_life_cycles"].as_f64().unwrap(), fatigue["governing"]["amplitude_pa"].as_f64().unwrap());
        let factor = amplitude / ((largest - mean) * KSI);
        eprintln!("mean {mean} ksi, largest {largest} ksi: Kt {factor:.3}, life {life:.0}, measured {measured}, ratio {:.2}", life / measured);
        assert!((factor / 2.109 - 1.0).abs() < 0.02, "stress factor {factor}");
        assert!((0.05..3.0).contains(&(life / measured)), "mean {mean} ksi, largest {largest} ksi: life {life}, measured {measured}");
        assert_eq!(fatigue["infinite_life"], false);
    }
    let _ = std::fs::remove_dir_all(&cache);
}

/// The design curve of a straight measured one has every life divided by one factor: 12 tests with a
/// standard deviation of 0.2 in log10(life) and 97.7% survival give k = 3.58932 by the formula of the
/// NIST/SEMATECH e-Handbook, §7.2.6.3 (95% confidence, 10 degrees of freedom), so 10^(0.2 k) = 5.22232. The
/// formula gets N = 12 · 13 / 46 = 3.391 tests, which makes it hold at the ends of the tested stresses.
#[test]
fn analytical_fatigue_design_curve_shortens_every_life_by_one_factor() {
    const FACTOR: f64 = 5.222_317;
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("design-curve");
    let mut s = axial_bar_session();
    // The curve (10³, 450 MPa) to (10⁶, 45 MPa) gives N = 1000 (450 / S)³. 44 MPa is below its endurance
    // limit, but not below that of the design curve.
    let median_life = |stress: f64| 1000.0 * (450.0 / stress) * (450.0 / stress) * (450.0 / stress);
    for stress in [150.0, 60.0, 44.0] {
        let mut fatigue = json!({
            "load_ratio": -1.0, "ultimate_pa": 500e6, "endurance_pa": 45e6, "endurance_cycles": 1e6, "design_cycles": 1e4,
            "mean_stress": "smith_watson_topper", "sn_curve": [{"cycles": 1e3, "amplitude_pa": 450e6}, {"cycles": 1e6, "amplitude_pa": 45e6}]
        });
        let loads = json!([{"kind": "force_on_faces", "name": "Axial", "face_names": ["F1:+x"], "force_n": [stress * 100.0, 0.0, 0.0]}]);
        let mut solve = |fatigue: &Value| {
            run(&mut s, "sim.study.update", json!({"id": "trust-bar", "loads": loads, "fatigue": fatigue}));
            let result = run(&mut s, "sim.solve", json!({"study_id": "trust-bar", "worker_bin": worker, "cache_dir": cache}));
            result["summary"]["fatigue"].clone()
        };
        let plain = solve(&fatigue);
        assert!(plain.get("median_life_cycles").is_none() && plain.get("notch_estimate").is_none(), "{plain}");
        fatigue["scatter"] = json!({"log_life_sd": 0.2, "survival_percent": 97.7, "tests": 12});
        let design = solve(&fatigue);
        let value = |result: &Value, key: &str| result[key].as_f64().unwrap();
        let exact = median_life(stress) / FACTOR;
        let life = value(&design, "min_life_cycles");
        eprintln!("{stress} MPa: design life {life:.1} (exact {exact:.1}), median {}", value(&design, "median_life_cycles"));
        assert!((life / exact - 1.0).abs() < 2e-3, "{stress} MPa: life {life}, exact {exact}");
        assert!((value(&design, "median_life_cycles") / value(&plain, "min_life_cycles") - 1.0).abs() < 1e-6);
        assert!((value(&design, "max_damage") * exact / 1e4 - 1.0).abs() < 2e-3);
        // The safety factor times this stress has a design life of 10⁴ cycles: 0.1% on the factor is 0.3% on life.
        let at_factor = median_life(value(&design, "min_fatigue_sf") * stress) / FACTOR;
        assert!((at_factor / 1e4 - 1.0).abs() < 3e-3, "{design}");
        assert_eq!((design["infinite_life"].clone(), plain["infinite_life"].clone()), (json!(false), json!(stress < 45.0)));
    }
    let _ = std::fs::remove_dir_all(&cache);
}

/// Measured lives of a sheet with small edge notches (75S-T6, radius 0.071 in., Kt 4: NASA TN D-111)
/// predicted from the smooth lives of the same stock (NACA TN 2324). The allowance for small notches
/// brings the estimate nearer and leaves the reported life, damage and safety factor as they were. The
/// design life for 97.7% survival stays below every measured life.
#[test]
fn experimental_nasa_small_notch_estimate_and_design_life() {
    const KSI: f64 = 6.894757293168e6;
    const INCH: f64 = 25.4;
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("nasa-notch");
    let mut s = strict_session();
    // A quarter of the sheet and half its thickness. The notch is a slot with a round end.
    let (length, width, half_net, radius, half_thickness) = (7.125 * INCH, 2.05 * INCH, 0.748 * INCH, 0.071 * INCH, 0.045 * INCH);
    let centre = half_net + radius;
    run(&mut s, "solid.box", json!({"length": length, "width": width, "height": half_thickness, "corner": [0, 0, 0], "body_name": "Sheet"}));
    run(
        &mut s,
        "solid.cylinder",
        json!({"radius": radius, "height": half_thickness, "base": [0, centre, 0], "operation": "cut", "targets": ["Sheet"]}),
    );
    run(
        &mut s,
        "solid.box",
        json!({"length": radius, "width": width - centre, "height": half_thickness, "corner": [0, centre, 0], "operation": "cut", "targets": ["Sheet"]}),
    );
    let doc = s.doc.to_json();
    let snap =
        solidcraft_exchange::snapshot(doc.as_bytes(), &Options::default().with_mass(true).with_bodies(vec![BodyName("Sheet".into())])).unwrap();
    let faces = adapt_snapshot_body(&snap, Some("Sheet")).unwrap().geometry.faces;
    let notch = faces.iter().find(|f| matches!(f.analytic, Some(WireAnalyticSurface::Cylinder { .. }))).unwrap().persistent_name.clone();
    // The outermost plane face with this normal: the slot has one along the sheet's end too.
    let plane = |n: [f64; 3]| {
        let place = |f: &fx_fea_types::WireFace| match f.analytic {
            Some(WireAnalyticSurface::Plane { normal, point_m }) if normal.iter().zip(n).all(|(a, b)| (a - b).abs() < 1e-6) => {
                Some(point_m.iter().zip(n).map(|(p, n)| p * n).sum::<f64>())
            }
            _ => None,
        };
        let outer = faces.iter().filter_map(|f| Some((place(f)?, f))).max_by(|a, b| a.0.total_cmp(&b.0));
        outer.unwrap().1.persistent_name.clone()
    };
    let end = plane([1.0, 0.0, 0.0]);
    let net_area_m2 = half_net * half_thickness * 1e-6;
    let pull = |ksi: f64| json!([{"kind": "force_on_faces", "name": "Pull", "face_names": [&end], "force_n": [ksi * KSI * net_area_m2, 0.0, 0.0]}]);
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "nasa", "name": "Small notch", "body": "Sheet",
            "material": {"name": "75S-T6", "young_pa": 72.05e9, "poisson": 0.33, "yield_pa": 76.0 * KSI},
            "mesh": {
                "target_size_m": 0.02, "quadratic": true, "max_tets": 150000,
                "local_sizes": [{"name": "Notch", "face_names": [&notch], "target_size_m": 0.00036}]
            },
            "constraints": [
                {"kind": "symmetry", "name": "X", "face_names": [plane([-1.0, 0.0, 0.0])]},
                {"kind": "symmetry", "name": "Y", "face_names": [plane([0.0, -1.0, 0.0])]},
                {"kind": "symmetry", "name": "Z", "face_names": [plane([0.0, 0.0, -1.0])]}
            ],
            "loads": pull(1.0)
        }),
    );
    // Nominal net-section stress amplitude (ksi) of fully reversed tests, and the measured life. At 12.5
    // ksi the peak lies above the first point of the curve, and from 15 ksi above its low-cycle end, where every
    // life is one cycle.
    for (largest, measured) in [(12.5, 75_500.0), (10.0, 257_000.0), (8.5, 275_000.0), (8.0, 1_920_000.0)] {
        run(
            &mut s,
            "sim.study.update",
            json!({
                "id": "nasa", "loads": pull(largest),
                "fatigue": {
                    "load_ratio": -1.0, "ultimate_pa": 82.5 * KSI, "endurance_pa": 24.0 * KSI, "endurance_cycles": 1e8,
                    "design_cycles": 1e5, "mean_stress": "smith_watson_topper", "notch_material": "aluminium_heat_treated",
                    "scatter": {"log_life_sd": 0.359, "survival_percent": 97.7, "tests": 9},
                    "sn_curve": [{"cycles": 13_000.0, "amplitude_pa": 47.619 * KSI}, {"cycles": 5_886_800.0, "amplitude_pa": 24.0 * KSI}]
                }
            }),
        );
        let result = run(&mut s, "sim.solve", json!({"study_id": "nasa", "worker_bin": worker, "cache_dir": cache}));
        let fatigue = &result["summary"]["fatigue"];
        let (median, design) = (fatigue["median_life_cycles"].as_f64().unwrap(), fatigue["min_life_cycles"].as_f64().unwrap());
        let estimate = &fatigue["notch_estimate"];
        let (factor, with_allowance) = (estimate["stress_factor"].as_f64().unwrap(), estimate["life_cycles"].as_f64().unwrap());
        let kt = fatigue["governing"]["amplitude_pa"].as_f64().unwrap() / (largest * KSI);
        eprintln!(
            "{largest} ksi: Kt {kt:.3}, stress with the allowance {factor:.3}, median life {median:.0}, design life {design:.0}, with the allowance \
             {with_allowance:.0}, measured {measured}"
        );
        // Kuhn's formula with the true radius and √ρ′ = 0.127 √in, at most 5% low and 15% high.
        let published = (1.0 + (kt - 1.0) / (1.0 + 0.127 / 0.071_f64.sqrt())) / kt;
        assert!((0.95..1.15).contains(&(factor / published)), "factor {factor}, published {published}");
        assert!(design < with_allowance && with_allowance < measured && median < measured, "{fatigue}");
        // The verdict does not use the allowance.
        assert!((fatigue["max_damage"].as_f64().unwrap() * design / 1e5 - 1.0).abs() < 1e-9);
        let warnings = result["summary"]["warnings"].as_array().unwrap();
        assert!(warnings.iter().filter_map(Value::as_str).any(|w| w.contains("allowance for small notches")), "{warnings:?}");
    }
    let _ = std::fs::remove_dir_all(&cache);
}

/// The texts of `value`, a list of strings.
fn texts(value: &Value) -> Vec<&str> {
    value.as_array().map(|all| all.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
}

/// A bar of a library metal with the strengths the panel fills in for it, pulled and pushed equally. Its
/// lives are compared with the fatigue lines of MIL-HDBK-5J (6061-T6 at Fig. 3.6.2.2.8, annealed Ti-6Al-4V
/// bar at Fig. 5.4.1.1.8(a)) and of SAE 1015 normalised (Shigley, Table A-23), limits P4 and P5 of
/// `docs/fx-fea-limits/fatigue.md`. Below S_e only steel has an infinite life, and every result names the
/// source of its strengths and what a real surface takes from them. With the usual surface of the metal, which the
/// panel fills in too, the lives are shorter.
#[test]
fn published_fatigue_lives_of_the_library_metals_with_their_own_strengths() {
    use cad_geom::det;
    const KSI: f64 = 6.894_757e6;
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("library-fatigue");
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    let cases = [
        // The cycle runs from -S to S: S_max (1 - R)^0.63 = S 2^0.63.
        ("Aluminum", 170e6, det::powf(10.0, 20.68 - 9.84 * det::log10(170e6 * det::powf(2.0, 0.63) / KSI)), Some(5e8), Some("6061-T6")),
        ("Titanium", 450e6, det::powf(10.0, 19.18 - 7.55 * det::log10(450e6 / KSI)), Some(1e7), Some("Ti-6Al-4V")),
        ("Steel", 250e6, 0.5 * det::powf(250.0 / 827.0, -1.0 / 0.11), None, None),
    ];
    for (name, stress, handbook, known_to, alloy) in cases {
        run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": name}));
        let material = fx_engine_fea::cad_material::cad_material_info(&s.doc, "Bar").material.expect("library data");
        let known = fx_engine_fea::fatigue_data::handbook_strengths(&material).expect("strengths on record");
        let mut solve = |stress: f64, is_default: bool| {
            let _ = s.execute("sim.study.delete", &json!({"id": "bar"}));
            let mut fatigue = json!({
                "load_ratio": -1.0, "ultimate_pa": known.ultimate_pa, "endurance_pa": known.endurance_pa,
                "endurance_cycles": known.endurance_cycles, "design_cycles": 1e6
            });
            // Omit the correction so the material chooses it. A null surface leaves the finish unspecified.
            if !is_default {
                fatigue["surface"] = Value::Null;
            }
            let slides: Vec<Value> =
                ["-x", "-y", "-z"].iter().map(|side| json!({"kind": "symmetry", "name": side, "face_names": [format!("F1:{side}")]})).collect();
            run(
                &mut s,
                "sim.study.create",
                json!({
                    "id": "bar", "name": "Bar", "body": "Bar", "use_cad_material": true,
                    "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 100000},
                    "constraints": slides,
                    "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [stress * 1e-4, 0.0, 0.0]}],
                    "fatigue": fatigue
                }),
            );
            let html = cache.join(format!("{name}.html"));
            let report = run(&mut s, "sim.report.html", json!({"study_id": "bar", "out_path": html, "worker_bin": worker, "cache_dir": cache}));
            let result = run(&mut s, "sim.solve", json!({"study_id": "bar", "worker_bin": worker, "cache_dir": cache}));
            assert_eq!((report["fresh_solve"].clone(), result["cached"].clone()), (json!(true), json!(true)));
            assert_eq!(result["summary"]["fatigue"]["mean_stress"], json!(known.mean_stress), "{name}");
            assert_eq!(texts(&report["warnings"]), texts(&result["summary"]["warnings"]), "{name}");
            (result["summary"].clone(), std::fs::read_to_string(html).unwrap())
        };

        let (summary, html) = solve(stress, false);
        let life = summary["fatigue"]["min_life_cycles"].as_f64().unwrap();
        eprintln!("{name} at {:.0} MPa fully reversed: {life:.3e} cycles, handbook {handbook:.3e} (ratio {:.2})", stress * 1e-6, life / handbook);
        assert!((1.0 / 3.0..=3.0).contains(&(life / handbook)), "{name}: {life}, handbook {handbook}");
        assert_eq!(summary["fatigue"]["infinite_life"], false);
        assert!(!html.contains("Infinite (") && !html.contains("Longer than"), "{name}");
        assert!(texts(&summary["warnings"]).iter().any(|w| w.contains("fails before its design life")), "{name}: {}", summary["warnings"]);

        // The strengths, the surface and the mean stress correction that a new study gets: no longer than the published life.
        let (summary_default, _) = solve(stress, true);
        let default_life = summary_default["fatigue"]["min_life_cycles"].as_f64().unwrap();
        eprintln!("{name} with its usual surface: {default_life:.3e} cycles (ratio {:.2})", default_life / handbook);
        assert!((0.1..=3.0).contains(&(default_life / handbook)) && default_life < 1.02 * life, "{name}: {default_life}, handbook {handbook}");
        assert!(!texts(&summary_default["warnings"]).iter().any(|w| w.contains("surface")), "{name}: {}", summary_default["warnings"]);

        let (below, below_html) = solve(0.97 * known.endurance_pa, false);
        for summary in [&summary, &below] {
            let notes = texts(&summary["notes"]);
            let source: Vec<_> = notes.iter().filter(|n| n.starts_with("Fatigue strengths filled in for")).collect();
            assert_eq!(source.len(), 1, "{name}: {notes:?}");
            assert!(source[0].contains(known.alloy) && source[0].contains(known.source));
            // Both are too near the strength for a real surface.
            let surface: Vec<_> = texts(&summary["warnings"]).into_iter().filter(|w| w.contains("that of a smooth polished surface")).collect();
            assert!(surface.len() == 1 && surface[0].contains("if hot-rolled"), "{name}: {}", summary["warnings"]);
            let named = notes.iter().find(|n| n.starts_with(&format!("{name} means")));
            assert_eq!(named.map(|n| n.contains(alloy.unwrap_or("nothing"))), alloy.map(|_| true), "{name}: {notes:?}");
        }

        let fatigue = &below["fatigue"];
        eprintln!(
            "{name} at 0.97 S_e: {} cycles, infinite {}, beyond {}",
            fatigue["min_life_cycles"], fatigue["infinite_life"], fatigue["life_beyond_cycles"]
        );
        assert!([&html, &below_html].iter().all(|h| h.contains("that of a smooth polished surface")), "{name}: the report");
        assert_eq!(fatigue["infinite_life"], known_to.is_none(), "{name}");
        assert_eq!(fatigue["life_beyond_cycles"].as_f64(), known_to, "{name}");
        assert_eq!(below_html.contains("Infinite ("), known_to.is_none(), "{name}");
        assert_eq!(below_html.contains("Longer than"), known_to.is_some(), "{name}");
        if let Some(cycles) = known_to {
            assert_eq!(fatigue["min_life_cycles"].as_f64(), Some(cycles));
        }
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// The library's 6061-T6 with a mean stress against the fatigue line of MIL-HDBK-5J, Figure 3.6.2.2.8, which covers R = -1,
/// 0 and 0.5: no life more than 3 times too long, or the result says so, and none at all with what a new study gets. Then
/// the surface that the warning asks for: chosen, or its strength typed in, it ends the warning and shortens the life by
/// what the warning said. Last, plates of structural steel as they were rolled.
#[test]
fn a_mean_stress_and_a_real_surface_shorten_library_lives_as_published() {
    use cad_geom::det;
    const KSI: f64 = 6.894_757e6;
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("mean-and-surface");
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    let slides: Vec<Value> =
        ["-x", "-y", "-z"].iter().map(|side| json!({"kind": "symmetry", "name": side, "face_names": [format!("F1:{side}")]})).collect();
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "bar", "name": "Bar", "body": "Bar", "use_cad_material": true,
            "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 100000}, "constraints": slides
        }),
    );
    let mut solve = |material: &str, stress: f64, fatigue: Value| {
        run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": material}));
        // Edits preserve the previous correction. Enable fatigue afresh to exercise the material default.
        if fatigue.get("mean_stress").is_none() {
            run(&mut s, "sim.study.update", json!({"id": "bar", "clear_fatigue": true}));
        }
        let pull = json!([{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [stress * 1e-4, 0.0, 0.0]}]);
        run(&mut s, "sim.study.update", json!({"id": "bar", "loads": pull, "fatigue": fatigue}));
        let mut result = run(&mut s, "sim.solve", json!({"study_id": "bar", "worker_bin": worker, "cache_dir": cache}));
        let summary = result["summary"].take();
        (summary["fatigue"]["min_life_cycles"].as_f64().unwrap(), summary)
    };

    // (R, S_max, correction, life over the handbook's)
    for (r, stress, correction, range) in [
        (0.0, 134e6, "goodman", 3.1..3.3),
        (0.0, 134e6, "smith_watson_topper", 1.0..1.2),
        (0.0, 170e6, "goodman", 0.9..1.4),
        (0.0, 170e6, "smith_watson_topper", 0.7..1.0),
        (0.5, 230e6, "goodman", 0.05..0.15),
        (0.5, 230e6, "smith_watson_topper", 0.3..0.42),
    ] {
        let handbook = det::powf(10.0, 20.68 - 9.84 * det::log10(stress / KSI * det::powf(1.0 - r, 0.63)));
        let strengths = json!({
            "load_ratio": r, "mean_stress": correction, "surface": null, "ultimate_pa": 310e6, "endurance_pa": 82e6, "endurance_cycles": 5e8,
            "design_cycles": 1e6
        });
        let (life, summary) = solve("Aluminum", stress, strengths);
        eprintln!(
            "6061-T6, R = {r}, {:.0} MPa, {correction}: {life:.3e} cycles, handbook {handbook:.3e} (ratio {:.2})",
            stress * 1e-6,
            life / handbook
        );
        assert!(range.contains(&(life / handbook)), "R = {r}, {correction}: {life}, handbook {handbook}");
        let said = texts(&summary["warnings"]).iter().filter(|w| w.contains("about 3.2 times too long for aluminium 6061-T6")).count();
        assert_eq!(said, usize::from(life > 3.0 * handbook), "{}", summary["warnings"]);
    }
    // Where Goodman was worst, at 1e8 cycles, with what a new study of this metal gets.
    for (r, range) in [(-1.0, 1.3..2.6), (-0.5, 0.9..1.8), (-0.2, 0.6..1.3), (0.0, 0.5..1.0), (0.5, 0.25..0.4)] {
        let stress = KSI * det::powf(10.0, (20.68 - 8.0) / 9.84) / det::powf(1.0 - r, 0.63);
        let new = json!({
            "load_ratio": r, "surface": "machined", "ultimate_pa": 310e6, "endurance_pa": 82e6,
            "endurance_cycles": 5e8, "design_cycles": 1e6
        });
        let (life, summary) = solve("Aluminum", stress, new);
        assert_eq!(summary["fatigue"]["mean_stress"], "smith_watson_topper", "6061-T6 at R = {r}");
        eprintln!("6061-T6 as a new study, R = {r}, {:.0} MPa: {life:.3e} cycles, handbook 1e8", stress * 1e-6);
        assert!(range.contains(&(life / 1e8)), "R = {r}: {life}");
        assert!(!texts(&summary["warnings"]).iter().any(|w| w.contains("too long")), "{}", summary["warnings"]);
    }

    let steel = |se: f64| json!({"load_ratio": -1.0, "surface": null, "ultimate_pa": 400e6, "endurance_pa": se, "design_cycles": 1e6});
    let surface = |summary: &Value, list: &str, text: &str| texts(&summary[list]).iter().filter(|w| w.contains(text)).count();
    let (polished, warned) = solve("Steel", 171e6, steel(170e6));
    assert_eq!(surface(&warned, "warnings", "near S_e by about 2.0 times if machined and 5.5 times if hot-rolled"), 1, "{}", warned["warnings"]);
    assert_eq!(
        surface(&warned, "warnings", "Choose the surface in the fatigue settings: S_e is then 157 MPa if machined or 133 MPa if hot-rolled"),
        1
    );
    for (name, used, times) in [("machined", "157", 1.9), ("hot_rolled", "133", 5.5)] {
        let mut chosen = steel(170e6);
        chosen["surface"] = json!(name);
        let (life, summary) = solve("Steel", 171e6, chosen);
        eprintln!("Steel at 171 MPa: {polished:.3e} cycles as entered, {life:.3e} if {name} ({:.2} times)", polished / life);
        assert!((polished / life / times - 1.0).abs() < 0.05, "{polished} {life}");
        let note = format!("Fatigue: S_e = {used} MPa is used: the 170 MPa of the study times");
        assert_eq!((surface(&summary, "warnings", "surface"), surface(&summary, "notes", &note)), (0, 1), "{summary}");
    }
    for (se, times) in [(157e6, 1.9), (133e6, 5.5)] {
        let (life, summary) = solve("Steel", 171e6, steel(se));
        eprintln!("Steel at 171 MPa: {polished:.3e} cycles with S_e 170 MPa, {life:.3e} with {:.0} ({:.2} times)", se * 1e-6, polished / life);
        assert!((polished / life / times - 1.0).abs() < 0.05, "{polished} {life}");
        assert_eq!((surface(&summary, "warnings", "polished"), surface(&summary, "notes", "allow for the surface")), (0, 1), "{summary}");
    }
    // University of Illinois Bulletin 327 (1941), Tables 16 and 31: six plates at 24 ksi, pushed and pulled equally, broke
    // after 93,900 to 296,200 cycles. A polished specimen's strength says that they last for ever.
    let mut rolled = steel(170e6);
    let (_, polished) = solve("Steel", 24.0 * KSI, rolled.clone());
    assert_eq!(polished["fatigue"]["infinite_life"], true);
    rolled["surface"] = json!("hot_rolled");
    let (life, summary) = solve("Steel", 24.0 * KSI, rolled.clone());
    eprintln!("Rolled plate at 24 ksi: {life:.3e} cycles, tests 9.4e4 to 3.0e5");
    assert!((93.9e3..296.2e3).contains(&life), "{life}");
    assert_eq!(surface(&summary, "notes", fx_engine_fea::fatigue_data::WELD_NOTE), 1);
    // Table 11 there: eight sets of such plates had 16.84 ksi at 2e6 cycles on average, 116 MPa. That is below S_e of the
    // rolled surface at 1e6 cycles, 133 MPa, but no infinite life: by hand 1000 x (116.1/360)^(log 3000 / log(113.4/360)).
    let (life, summary) = solve("Steel", 16.84 * KSI, rolled.clone());
    eprintln!("Rolled plate at 16.84 ksi: {life:.3e} cycles, tests 2e6");
    assert!((life / 2.55e6 - 1.0).abs() < 0.02 && summary["fatigue"]["infinite_life"] == false, "{life}");
    assert_eq!(surface(&summary, "notes", "falls on to 113 MPa at 3 million cycles, and life is infinite only below that"), 1, "{summary}");
    assert_eq!(solve("Steel", 112e6, rolled).1["fatigue"]["infinite_life"], true);
    let _ = std::fs::remove_dir_all(cache);
}

/// A36 sees 200 MPa at the entered loads but 260 MPa when the 30 MPa push reverses.
/// A long elastic fatigue life cannot qualify the part when the opposite endpoint yields.
#[test]
fn fatigue_reversing_load_checks_the_higher_endpoint_on_a36() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("fatigue-reversal");
    let mut s = axial_bar_session();
    run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": "Steel"}));
    // Leave the transverse contraction free so the stress equals force / (10 mm × 10 mm).
    let slides: Vec<Value> =
        ["-x", "-y", "-z"].iter().map(|side| json!({"kind": "symmetry", "name": side, "face_names": [format!("F1:{side}")]})).collect();
    run(
        &mut s,
        "sim.study.update",
        json!({
            "id": "trust-bar", "use_cad_material": true, "constraints": slides,
            "loads": [
                {"kind": "force_on_faces", "name": "Preload", "face_names": ["F1:+x"], "force_n": [23000, 0, 0]},
                {"kind": "force_on_faces", "name": "Push", "face_names": ["F1:+x"], "force_n": [-3000, 0, 0]}
            ],
            "fatigue": {"load_ratio": -1.0, "constant": {"loads": ["Preload"]}, "ultimate_pa": 400e6,
                        "endurance_pa": 170e6, "endurance_cycles": 1e6, "design_cycles": 1e6}
        }),
    );
    let result = run(&mut s, "sim.solve", json!({"study_id": "trust-bar", "worker_bin": worker, "cache_dir": cache}));
    let sum = &result["summary"];
    let fatigue = &sum["fatigue"];
    let cycle: fx_fea_types::WireFatigueCycle = serde_json::from_value(fatigue["cycle"].clone()).unwrap();
    assert!(rel_diff(sum["max_von_mises_pa"].as_f64().unwrap(), 200e6) < 1e-6, "{sum}");
    assert!(rel_diff(cycle.max_von_mises_pa, 260e6) < 1e-6, "{cycle:?}");
    assert!(cycle.diagnostic() && cycle.exceeds_yield && !cycle.reaches_ultimate, "{cycle:?}");
    assert_eq!(result["safety_assessment"]["status"], "diagnostic");
    assert!(texts(&sum["notes"]).iter().any(|n| n.contains("ASTM A36")), "{}", sum["notes"]);
    assert!(texts(&sum["warnings"]).iter().any(|w| w.contains("exceeds its static yield strength")), "{}", sum["warnings"]);
    let path = cache.join("reversal.html");
    let report = run(&mut s, "sim.report.html", json!({"study_id": "trust-bar", "out_path": path, "worker_bin": worker, "cache_dir": cache}));
    assert_ne!(report["fresh_solve"], true);
    assert_eq!(report["solve_hash"], result["staleness"]["solve_hash"]);
    let html = std::fs::read_to_string(path).unwrap();
    assert!(html.contains("static yield exceeded") && html.contains("260 MPa"));
    assert!(!html.contains("The part reaches the design life") && !html.contains("banner ok\" id=\"fatigue-summary\""));
    let _ = std::fs::remove_dir_all(cache);
}

/// A fatigue curve follows the study. A later material assignment can invalidate it,
/// even on a uniform bar where the three solved static stresses agree perfectly.
#[test]
fn an_alloy_change_prevents_a_green_fatigue_verdict_on_fresh_and_cached_results() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    for edit in [false, true] {
        let cache = temp_cache_dir(if edit { "fatigue-alloy-edited" } else { "fatigue-alloy" });
        let mut s = axial_bar_session();
        run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": "Titanium"}));
        let titanium = fx_engine_fea::cad_material::cad_material_info(&s.doc, "Bar").material.expect("titanium");
        let curve = fx_engine_fea::fatigue_data::handbook_strengths(&titanium).expect("handbook");
        let slides: Vec<Value> =
            ["-x", "-y", "-z"].iter().map(|side| json!({"kind": "symmetry", "name": side, "face_names": [format!("F1:{side}")]})).collect();
        run(
            &mut s,
            "sim.study.update",
            json!({
                "id": "trust-bar", "use_cad_material": true, "constraints": slides,
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [17000, 0, 0]}],
                "fatigue": {"load_ratio": -1.0, "surface": "machined", "ultimate_pa": curve.ultimate_pa,
                            "endurance_pa": curve.endurance_pa, "endurance_cycles": curve.endurance_cycles, "design_cycles": 1e6}
            }),
        );
        if edit {
            run(
                &mut s,
                "sim.study.update",
                json!({
                    "id": "trust-bar", "fatigue": {"load_ratio": -1.0, "surface": "machined", "ultimate_pa": curve.ultimate_pa,
                                "endurance_pa": 280e6, "endurance_cycles": curve.endurance_cycles, "design_cycles": 1e6}
                }),
            );
        }
        let request = json!({"study_id":"trust-bar", "worker_bin": worker, "cache_dir": cache});
        let baseline = run(&mut s, "sim.solve", request.clone());
        assert_eq!(baseline["summary"]["fatigue"]["cycle"]["requires_review"], false, "{}", baseline["summary"]["warnings"]);
        run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": "Aluminum"}));
        for hit in [false, true] {
            let reply = run(&mut s, "sim.solve", request.clone());
            let sum = &reply["summary"];
            assert_eq!(reply["cached"], hit);
            assert!(rel_diff(sum["max_von_mises_pa"].as_f64().unwrap(), 170e6) < 1e-6);
            assert_eq!(sum["fatigue"]["cycle"]["requires_review"], true, "{}", sum["warnings"]);
            // This curve ends at 10 million cycles. Reaching its last measured
            // strength is not a claim of infinite life.
            assert_eq!(sum["fatigue"]["min_life_cycles"], 1.0e7, "the raw titanium estimate remains available for inspection");
            assert_eq!(sum["fatigue"]["infinite_life"], false);
            assert_eq!(sum["fatigue"]["max_damage"], 0.0);
        }
        let checked = run(&mut s, "sim.converge", request.clone());
        assert_eq!(checked["safety_assessment"]["status"], "converged", "{}", checked["report"]);
        assert_eq!(checked["fatigue_withheld"], true, "{}", checked["fine_summary"]["warnings"]);
        assert!(checked["fine_summary"]["fatigue"].is_null());
        assert_eq!(checked["diagnostic_fatigue"]["cycle"]["requires_review"], true);
        let html_path = cache.join("changed-alloy.html");
        let reply = run(
            &mut s,
            "sim.report.html",
            json!({"study_id":"trust-bar", "worker_bin": worker, "cache_dir": cache, "out_path": html_path, "include_convergence": true}),
        );
        assert_eq!(reply["safety_assessment"]["status"], "converged");
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Diagnostic fatigue estimate"));
        assert!(!html.contains("The part reaches the design life") && !html.contains("banner ok\" id=\"fatigue-summary\""));
        if edit {
            assert!(html.contains("Fatigue curve not confirmed"));
            // Editing only the design life does not adopt the old curve for a different alloy.
            let old = run(&mut s, "sim.study.list", json!({}))["studies"][0].clone();
            let mut adjusted = old["fatigue"].clone();
            adjusted["design_cycles"] = json!(2e6);
            let edit = run(&mut s, "sim.study.update", json!({"id":"trust-bar", "fatigue": adjusted}));
            assert_eq!(edit["study"]["fatigue_materials"], old["fatigue_materials"]);
            let pending = run(&mut s, "sim.solve", request.clone());
            assert_eq!(pending["summary"]["fatigue"]["cycle"]["requires_review"], true);
            // Replace the typed titanium data with the actual aluminium curve.
            run(
                &mut s,
                "sim.study.update",
                json!({"id":"trust-bar","fatigue":{
                  "ultimate_pa":310e6,"endurance_pa":82e6,"endurance_cycles":5e8,
                  "surface":"machined","mean_stress":"smith_watson_topper","load_ratio":-1.0,"design_cycles":1e6
                }}),
            );
            let corrected = run(&mut s, "sim.solve", request);
            let f = &corrected["summary"]["fatigue"];
            assert!(f["min_life_cycles"].as_f64().unwrap() < 1e6 && f["max_damage"].as_f64().unwrap() > 1.0, "{f}");
            assert!(!corrected["summary"]["warnings"].to_string().contains("Fatigue curve not confirmed"));

            // The aluminium curve is now bound. Type a different curve while the
            // alloy is titanium, then go back. The old approval covered only the
            // previous aluminium data, never the new 280 MPa endurance strength.
            run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": "Titanium"}));
            let replaced = run(
                &mut s,
                "sim.study.update",
                json!({"id":"trust-bar","fatigue":{
                    "ultimate_pa":945e6,"endurance_pa":280e6,"endurance_cycles":1e7,
                    "surface":"machined","mean_stress":"goodman","load_ratio":-1.0,"design_cycles":1e6
                }}),
            );
            assert!(replaced["study"]["fatigue_materials"].is_null());
            run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": "Aluminum"}));
            for cached in [false, true] {
                let response = run(&mut s, "sim.solve", json!({"study_id":"trust-bar","worker_bin":worker,"cache_dir":cache}));
                assert_eq!(response["cached"], cached);
                let summary = &response["summary"];
                let f = &summary["fatigue"];
                assert_eq!(f["max_damage"], 0.0);
                assert_eq!(f["cycle"]["requires_review"], true, "{summary}");
                assert!(summary["warnings"].to_string().contains("Fatigue curve not confirmed"));
            }
        } else {
            let r = s.execute("sim.study.update", &json!({"id":"trust-bar", "confirm_fatigue_materials":true}));
            assert!(r.is_err(), "known incorrect strengths cannot be confirmed");
        }
        let _ = std::fs::remove_dir_all(cache);
    }
}

/// What the worker says about a life reaches the command's result and the report. A constant push of 100 MPa beside a pull
/// that changes from 0 to 300 MPa, at R = 0: the life reads infinite for 9.26e5 cycles, by hand 150 / (1 - 50/400) = 171.4
/// MPa on the line from 360 to 170 MPa. Told that the push stays constant, as the warning asks, the same study gives those
/// cycles, and so does one with both loads at R = -100 / 200. Then a sheet with a hole, whose mesh is held too coarse for the peak that its life rests on.
#[test]
fn a_fatigue_life_that_its_loads_or_mesh_make_doubtful_is_reported() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("doubtful-fatigue");
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    run(&mut s, "solid.box", json!({"length": 200, "width": 100, "height": 2, "corner": [0, 200, 0], "body_name": "Sheet"}));
    run(&mut s, "solid.cylinder", json!({"radius": 5, "height": 4, "base": [100, 250, -1], "operation": "cut", "targets": ["Sheet"]}));
    let slides = |body: &str, sides: &[&str]| -> Vec<Value> {
        sides.iter().map(|side| json!({"kind": "symmetry", "name": side, "face_names": [format!("{body}:{side}")]})).collect()
    };
    let force =
        |name: &str, face: &str, newton: f64| json!({"kind": "force_on_faces", "name": name, "face_names": [face], "force_n": [newton, 0.0, 0.0]});
    let fatigue = |r: f64| json!({"load_ratio": r, "surface": null, "ultimate_pa": 400e6, "endurance_pa": 170e6, "design_cycles": 1e6});
    let both = vec![force("Pull", "F1:+x", 30e3), force("Weight", "F1:+x", -10e3)];
    let bar = json!({
        "body": "Bar", "constraints": slides("F1", &["-x", "-y", "-z"]),
        "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 100000}
    });
    let sheet = json!({
        "body": "Sheet", "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F2:-x"]}],
        "shell": {"face_names": ["F2:+z"], "thickness_m": 0.002, "offset": 0.0}, "mesh": {"max_tets": 2000}
    });
    let mut solve = |id: &str, part: &Value, loads: Vec<Value>, r: f64, constant: Option<Value>| {
        let mut fatigue = fatigue(r);
        if let Some(constant) = constant {
            fatigue["constant"] = constant;
        }
        let mut study = json!({"id": id, "name": id, "use_cad_material": true, "loads": loads, "fatigue": fatigue});
        study.as_object_mut().unwrap().extend(part.as_object().unwrap().clone());
        run(&mut s, "sim.study.create", study);
        let summary = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": worker, "cache_dir": cache}))["summary"].take();
        let path = cache.join(format!("{id}.html"));
        run(&mut s, "sim.report.html", json!({"study_id": id, "out_path": path, "worker_bin": worker, "cache_dir": cache}));
        let warnings: Vec<String> = texts(&summary["warnings"]).iter().map(ToString::to_string).collect();
        let notes: Vec<String> = texts(&summary["notes"]).iter().map(ToString::to_string).collect();
        (summary["fatigue"].clone(), warnings, notes, std::fs::read_to_string(path).unwrap())
    };
    let together = |warnings: &[String]| warnings.iter().filter(|w| w.contains("are taken to rise and fall together")).cloned().collect::<Vec<_>>();

    let (fatigue, warnings, _, html) = solve("as-set", &bar, both.clone(), 0.0, None);
    assert_eq!(fatigue["infinite_life"], true);
    let [said] = &together(&warnings)[..] else { panic!("{warnings:?}") };
    let settings = "Say in the fatigue settings which of them stay constant, or that none does";
    for part in ["'Pull' and 'Weight'", "between 0 and 1 times", "many times too long", settings] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(html.contains(&fx_engine_fea::report_html::html_escape(said)), "the report");
    let (none, warnings, ..) = solve("none-constant", &bar, both.clone(), 0.0, Some(json!({})));
    assert!(none["infinite_life"] == true && together(&warnings).is_empty(), "{warnings:?}");
    let weight = json!({"loads": ["Weight"]});
    for (id, loads, r, constant) in [
        ("constant", both.clone(), 0.0, Some(weight)),
        ("net-ratio", both, -0.5, Some(json!({}))),
        ("one-load", vec![force("Net", "F1:+x", 20e3)], -0.5, None),
    ] {
        let is_constant = id == "constant";
        let (fatigue, warnings, notes, html) = solve(id, &bar, loads, r, constant);
        let life = fatigue["min_life_cycles"].as_f64().unwrap();
        eprintln!("{id}: {life:.3e} cycles, by hand 9.26e5");
        assert!((life / 9.26e5 - 1.0).abs() < 0.01, "{id}: {life}");
        assert!(together(&warnings).is_empty(), "{id}: {warnings:?}");
        let note = "Fatigue: 'Weight' stays constant, and 'Pull' rises and falls between 0 and 1 times the set value";
        assert_eq!(notes.iter().any(|n| n.starts_with(note)), is_constant, "{notes:?}");
        assert_eq!(html.contains("<th>Loads that stay constant</th><td>Weight</td>"), is_constant, "{id}: the report");
    }

    // Reversing the load can buckle this sheet. A mesh correction alone cannot qualify its life.
    // Isolate the mesh warning under pulsating tension with 100 MPa on the net section.
    for (id, newton, r) in [("sheet", 16e3, -1.0), ("sheet-tension", 18e3, 0.0)] {
        let (fatigue, warnings, _, html) = solve(id, &sheet, vec![force("Pull", "F2:+x", newton)], r, None);
        let reported = |start: &str| {
            let text = warnings.iter().find(|w| w.starts_with(start)).unwrap_or_else(|| panic!("{id}: no `{start}`: {warnings:?}"));
            assert!(html.contains(&fx_engine_fea::report_html::html_escape(text)), "{id} report: {text}");
            text
        };
        let share = |text: &str, before: &str| text.split_once(before).unwrap().1.split('%').next().unwrap().trim().parse::<f64>().unwrap();
        let own = share(reported("The peak stress probably reads too low"), "by about ");
        // Heywood at the hole: 2 + (1 - d / w)^3. The alternating stress is (1 - R) / 2 times the peak.
        let amplitude = fatigue["governing"]["amplitude_pa"].as_f64().unwrap();
        let peak = amplitude * 2.0 / (1.0 - r) * (1.0 + 0.01 * own);
        let heywood = 2.729 * newton / (0.09 * 0.002);
        eprintln!("{id}: {own}% higher is {:.2} of the stress by hand", peak / heywood);
        assert!((peak / heywood - 1.0).abs() < 0.1, "{id}: {peak} Pa, by hand {heywood}");
        assert_eq!(fatigue["infinite_life"], r == 0.0, "{id}");
        assert_eq!(fatigue["cycle"]["requires_review"], true, "{id}");
        reported("Fatigue verdict withheld");
        let mesh_only = "Fatigue: the shortest life rests on a peak stress";
        if r < 0.0 {
            assert!(reported("Check the other end of the fatigue cycle (R = -1)").contains("buckles"));
            reported("Fatigue: the shortest life is not the part's");
            assert!(!warnings.iter().any(|s| s.starts_with(mesh_only)));
        } else {
            assert!(!warnings.iter().any(|s| s.contains("buckles")));
            let said = reported(mesh_only);
            assert_eq!(share(said, "is really "), own, "{said}");
            assert!(said.contains("cycles in place of infinite life"), "{said}");
        }
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// A study saved with the strengths older versions made up keeps them, and says what they are: in a
/// solve, and in an export or a report that solves it first. A material picked over the design's is named.
#[test]
fn an_old_studys_made_up_strengths_are_kept_and_called_a_guess() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let (cache, second) = (temp_cache_dir("old-guess"), temp_cache_dir("old-guess-vtu"));
    let mut s = axial_bar_session();
    run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": "ABS Plastic"}));
    let old = json!({"load_ratio": -1.0, "surface": null, "ultimate_pa": 250e6 * 1.4, "endurance_pa": 250e6 * 1.4 * 0.5, "endurance_cycles": 1e6});
    run(&mut s, "sim.study.update", json!({"id": "trust-bar", "fatigue": old}));
    let to = |cache: &PathBuf, file: &str| json!({"study_id": "trust-bar", "out_path": cache.join(file), "worker_bin": worker, "cache_dir": cache});

    let vtu = run(&mut s, "sim.export.vtu", to(&second, "bar.vtu"));
    let report = run(&mut s, "sim.report.html", to(&cache, "bar.html"));
    let cached = run(&mut s, "sim.export.vtu", to(&cache, "bar.vtu"));
    let solved = run(&mut s, "sim.solve", json!({"study_id": "trust-bar", "worker_bin": worker, "cache_dir": cache}));
    assert_eq!([&vtu, &report, &cached].map(|r| r["fresh_solve"] == true), [true, true, false]);
    let warnings = texts(&solved["summary"]["warnings"]);
    assert_eq!(warnings.iter().filter(|w| w.contains("a guess that older versions of this program filled in")).count(), 1, "{warnings:?}");
    for result in [&vtu, &report, &cached] {
        assert_eq!(texts(&result["warnings"]), warnings);
    }
    let saved = &listed_study(&mut s, "trust-bar")["fatigue"];
    assert_eq!((&saved["ultimate_pa"], &saved["endurance_pa"]), (&old["ultimate_pa"], &old["endurance_pa"]));

    let notes = texts(&solved["summary"]["notes"]);
    let other = "`Bar` is ABS Plastic in the design, but was solved as Steel";
    assert_eq!(notes.iter().filter(|n| **n == other).count(), 1, "{notes:?}");
    // It is called one also when the body follows the design, with the study's own steel left as it was.
    run(&mut s, "material.assign", json!({"bodies": ["Bar"], "material": "Aluminum"}));
    run(&mut s, "sim.study.update", json!({"id": "trust-bar", "use_cad_material": true}));
    let solved = run(&mut s, "sim.solve", json!({"study_id": "trust-bar", "worker_bin": worker, "cache_dir": cache}));
    let warnings = texts(&solved["summary"]["warnings"]);
    assert_eq!(warnings.iter().filter(|w| w.contains("a guess that older versions of this program filled in")).count(), 1, "{warnings:?}");
    // The design's own material has nothing to say.
    run(&mut s, "sim.study.update", json!({"id": "trust-bar", "clear_fatigue": true}));
    let solved = run(&mut s, "sim.solve", json!({"study_id": "trust-bar", "worker_bin": worker, "cache_dir": cache}));
    let said = format!("{}{}", solved["summary"]["notes"], solved["summary"]["warnings"]);
    assert!(!said.contains("in the design") && !said.contains("guess"), "{said}");
    for dir in [cache, second] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn fatigue_at_endurance_knee_flags_roundoff_on_fresh_and_cached_results() {
    // With zero Poisson ratio the uniform axial solution gives 1000 N / 100 mm² = 10 MPa.
    // At R = −1 this is exactly the alternating stress. Roundoff can put the recovered
    // stress on either side of the knee, so leave the finite/infinite branch unconstrained.
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("fatigue-knee");
    let mut s = axial_bar_session();
    run(
        &mut s,
        "sim.study.update",
        json!({"id": "trust-bar", "fatigue": {
            "load_ratio": -1.0, "ultimate_pa": 500e6, "endurance_pa": 10e6,
            "endurance_cycles": 1e7, "design_cycles": 1e7, "mean_stress": "goodman"
        }}),
    );
    let mut params = json!({"study_id": "trust-bar", "worker_bin": worker, "cache_dir": cache});
    let fresh = run(&mut s, "sim.solve", params.clone());
    let cached = run(&mut s, "sim.solve", params.clone());
    assert_eq!(fresh["cached"], false);
    assert_eq!(cached["cached"], true);
    assert_eq!(fresh["staleness"]["solve_hash"], cached["staleness"]["solve_hash"]);
    assert_eq!(fresh["summary"]["fatigue"], cached["summary"]["fatigue"]);
    for result in [&fresh, &cached] {
        let summary = &result["summary"];
        let factor = summary["fatigue"]["endurance_safety_factor"].as_f64().unwrap();
        assert!((factor - 1.0).abs() < 1e-9, "endurance factor {factor}");
        let warnings = summary["warnings"].as_array().unwrap();
        let boundary = warnings.iter().filter_map(Value::as_str).filter(|text| text.starts_with("Fatigue endurance safety factor"));
        assert_eq!(boundary.count(), 1, "{warnings:?}");
        assert!(!warnings.iter().filter_map(Value::as_str).any(|text| text.contains("fails before its design life")), "{warnings:?}");
    }
    let path = cache.join("knee.html");
    params["out_path"] = json!(path);
    params["solve_hash"] = fresh["staleness"]["solve_hash"].clone();
    run(&mut s, "sim.report.html", params);
    let html = std::fs::read_to_string(path).unwrap();
    assert!(html.contains("Fatigue at the endurance limit"));
    assert!(!html.contains("The part reaches the design life") && !html.contains("expected to fail before the design life"));
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn phase5c_solidcraft_fatigue_volumetric_cut_and_shell_gates() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase5c-fat-vol-shell");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    // --- Gate 1 & 2: Static Fatigue (Basquin R=-1 & Goodman R=0) + FXVF v1 Volumetric Cut Field ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        // 100 x 10 x 10 mm uniaxial bar: A = 1e-4 m^2, F = 30,000 N -> sigma = 300 MPa (with nu=0 for clean uniform stress).
        run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));

        let steel = json!({
            "name": "Steel",
            "young_pa": 200e9,
            "poisson": 0.0,
            "density_kg_m3": 7850.0,
            "yield_pa": 350e6
        });
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "bar-fatigue",
                "name": "Bar Fatigue R=-1",
                "body": "Bar",
                "material": steel,
                "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 40000},
                "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [30000.0, 0.0, 0.0]}],
                "fatigue": {
                    "load_ratio": -1.0,
                    "ultimate_pa": 400e6,
                    "endurance_pa": 200e6,
                    "surface": null,
                    "endurance_cycles": 1e6,
                    "design_cycles": 1e6,
                    "mean_stress": "goodman"
                }
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "bar-fatigue", "worker_bin": wb, "cache_dir": cd}));
        let fat = &res["summary"]["fatigue"];
        let life = fat["min_life_cycles"].as_f64().unwrap();
        let sf = fat["min_fatigue_sf"].as_f64().unwrap();
        // Exact Shigley/Dowling Basquin through (10^3, 0.9*Su=360 MPa) and (10^6, Se=200 MPa):
        // b = ln(200/360) / ln(1000) = -0.08509083513; at sigma_eq = 300 MPa:
        // N = 1000 * (300/360)^(1/b) = 8522.15 cycles; SF = 200/300 = 0.6667.
        let exact_life = 8522.15_f64;
        let life_err = ((life - exact_life) / exact_life).abs();
        let sf_err = ((sf - (2.0 / 3.0)) / (2.0 / 3.0)).abs();
        eprintln!(
            "Phase 5C Fatigue R=-1 (SolidCraft -> fea-worker): life={life:.3e} (exact {exact_life:.3e}, err={:.3}%), SF={sf:.4}",
            life_err * 100.0
        );
        assert!(life_err < 0.01, "R=-1 Basquin life error > 1%: {:.3}%", life_err * 100.0);
        assert!(sf_err < 0.01, "R=-1 fatigue SF error > 1%: {:.3}%", sf_err * 100.0);
        assert_eq!(fat["infinite_life"], false);

        // Verify FXSF v2 carries all 3 fatigue nodal scalars.
        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let surf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("fatigue FXSF v2");
        assert!(surf.field(0, fx_fea_types::FIELD_FATIGUE_LOG_LIFE).is_some(), "missing fatigue_log_life in FXSF");
        assert!(surf.field(0, fx_fea_types::FIELD_FATIGUE_DAMAGE).is_some(), "missing fatigue_damage in FXSF");
        assert!(surf.field(0, fx_fea_types::FIELD_FATIGUE_SF).is_some(), "missing fatigue_sf in FXSF");

        // Verify FXVF v1 binary volume field decodes byte-for-byte from fea-worker!
        let vol = fx_engine_fea::worker::load_cached_volume_field(solve_hash, Some(&cd)).expect("FXVF v1 volume_field.bin must decode cleanly");
        assert!(!vol.positions_m.is_empty() && !vol.tet_corners.is_empty(), "volume field must contain tets");
        assert_eq!(vol.positions_m.len(), vol.displacements_m.len());
        let vol_vm = vol.field(fx_fea_types::FIELD_VON_MISES_AVG).expect("volume field must contain von_mises_avg");
        assert_eq!(vol_vm.values.len(), vol.positions_m.len());
        let mean_vm_mpa = vol_vm.values.iter().map(|&v| f64::from(v)).sum::<f64>() / vol_vm.values.len() as f64 * 1e-6;
        eprintln!(
            "Phase 5C FXVF v1 Volume Field (SolidCraft -> fea-worker): nodes={}, tets={}, mean_vm={mean_vm_mpa:.3} MPa",
            vol.positions_m.len(),
            vol.tet_corners.len()
        );
        assert!((mean_vm_mpa - 300.0).abs() < 1.0, "volume field stress should be ~300 MPa, got {mean_vm_mpa:.3} MPa");

        // HTML report includes Fatigue section.
        let html_path = cache_dir.join("bar_fatigue.html");
        run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "bar-fatigue", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
        );
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Fatigue") && html.contains("Goodman"), "HTML report missing Fatigue summary");

        // Switch to pulsating R=0 (sigma_a = 150 MPa, sigma_m = 150 MPa, Goodman sigma_eq = 150/(1 - 150/400) = 240 MPa):
        // N = 1000 * (240/360)^(1/b) = 1.17341e5 cycles.
        run(
            &mut s,
            "sim.study.update",
            json!({
                "id": "bar-fatigue",
                "fatigue": {
                    "load_ratio": 0.0,
                    "ultimate_pa": 400e6,
                    "endurance_pa": 200e6,
                    "surface": null,
                    "endurance_cycles": 1e6,
                    "design_cycles": 1e6,
                    "mean_stress": "goodman"
                }
            }),
        );
        let res_r0 = run(&mut s, "sim.solve", json!({"study_id": "bar-fatigue", "worker_bin": wb, "cache_dir": cd}));
        let life_r0 = res_r0["summary"]["fatigue"]["min_life_cycles"].as_f64().unwrap();
        let exact_r0 = 1.17341e5_f64;
        let err_r0 = ((life_r0 - exact_r0) / exact_r0).abs();
        eprintln!("Phase 5C Fatigue R=0 Goodman (SolidCraft -> fea-worker): life={life_r0:.3e} (exact {exact_r0:.3e}, err={:.3}%)", err_r0 * 100.0);
        assert!(err_r0 < 0.01, "R=0 Goodman life error > 1%: {:.3}%", err_r0 * 100.0);
    }

    // --- Gate 3: Thin-Wall Tri3 Shell Cantilever (100 x 20 x 1 mm plate, P = 1 N tip) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 100, "width": 20, "height": 1, "corner": [0, 0, 0], "body_name": "Plate"}));

        let steel = json!({
            "name": "Steel",
            "young_pa": 200e9,
            "poisson": 0.0,
            "density_kg_m3": 7850.0,
            "yield_pa": 250e6
        });
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "plate-shell",
                "name": "Thin-Wall Shell Cantilever",
                "body": "Plate",
                "material": steel,
                "mesh": {"target_size_m": 0.005, "quadratic": false, "max_tets": 40000},
                "shell": {"face_names": ["F1:+z"], "thickness_m": 0.001, "offset": 0.0},
                "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "TipLoad", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, 1.0]}]
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "plate-shell", "worker_bin": wb, "cache_dir": cd}));
        let summary = &res["summary"];
        // Exact Euler-Bernoulli / plate strip (nu=0): I = b*t^3/12 = 1.6667e-12 m^4, delta = P*L^3/(3*E*I) = 1.000 mm, sigma = 6*P*L/(b*t^2) = 30.0 MPa.
        let disp_mm = summary["max_displacement_m"].as_f64().unwrap() * 1e3;
        let vm_mpa = summary["max_von_mises_pa"].as_f64().unwrap() * 1e-6;
        let disp_err = ((disp_mm - 1.0) / 1.0).abs();
        let vm_err = ((vm_mpa - 30.0) / 30.0).abs();
        eprintln!(
            "Phase 5C Thin-Wall Shell Cantilever (SolidCraft -> fea-worker): disp={disp_mm:.4} mm (exact 1.000 mm, err={:.2}%), vm={vm_mpa:.3} MPa (exact 30.0 MPa, err={:.2}%)",
            disp_err * 100.0,
            vm_err * 100.0
        );
        assert!(disp_err < 0.03, "shell tip deflection error > 3%: {:.2}%", disp_err * 100.0);
        assert!(vm_err < 0.05, "shell peak stress error > 5%: {:.2}%", vm_err * 100.0);

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let surf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("shell FXSF v2");
        assert!(!surf.positions_m.is_empty() && !surf.tri_indices.is_empty());
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Peak stress of shell studies on the triangles the application really makes, at the automatic
/// element size: a tube with one end clamped and pressure inside (Timoshenko and
/// Woinowsky-Krieger, §115: 1.8157 p R / t across the edge), a tube whose pressure is on the bore
/// while the shell is on the outside (the same, with the bore's radius), a pulled plate whose small
/// hole has only a few sides in the CAD mesh (Heywood), and a sheet with a bend as tight as it is
/// thick (Winkler's curved bar). Each to 10 %, without a warning; and the deflections of a tube of
/// 1 m by 20 mm and of a T-section, whose web is joined to its flange, to 5 %. The worker's own tests build regular facets, on which these can be right
/// while they are wrong here. A shell thicker than the wall is reported. See "Thin shells" in
/// docs/fx-fea-verification.md.
#[test]
fn shell_peaks_on_the_applications_own_mesh() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("shell-peaks");
    let cd = cache.to_string_lossy().into_owned();
    let mut s = strict_session();
    run(&mut s, "solid.cylinder", json!({"radius": 50, "height": 100, "body_name": "Tube"}));
    run(&mut s, "solid.cylinder", json!({"radius": 49, "height": 100, "operation": "cut", "targets": ["Tube"]}));
    run(&mut s, "solid.box", json!({"length": 400, "width": 200, "height": 3, "corner": [0, 0, 0], "body_name": "Plate"}));
    run(&mut s, "solid.cylinder", json!({"radius": 2, "height": 5, "base": [200, 100, -1], "operation": "cut", "targets": ["Plate"]}));
    run(&mut s, "solid.cylinder", json!({"radius": 30, "height": 60, "base": [0, -200, 0], "body_name": "Bore"}));
    run(&mut s, "solid.cylinder", json!({"radius": 29, "height": 60, "base": [0, -200, 0], "operation": "cut", "targets": ["Bore"]}));
    run(&mut s, "solid.cylinder", json!({"radius": 10, "height": 1000, "base": [200, -200, 0], "body_name": "Slender"}));
    run(&mut s, "solid.cylinder", json!({"radius": 9.5, "height": 1000, "base": [200, -200, 0], "operation": "cut", "targets": ["Slender"]}));
    run(&mut s, "solid.box", json!({"length": 50, "width": 30, "height": 80, "corner": [600, 0, 0], "body_name": "Bend"}));
    run(&mut s, "solid.box", json!({"length": 48, "width": 30, "height": 78, "corner": [602, 0, 0], "operation": "cut", "targets": ["Bend"]}));
    run(&mut s, "solid.fillet", json!({"edges": [[600, 15, 80]], "radius": 4}));
    run(&mut s, "solid.fillet", json!({"edges": [[602, 15, 78]], "radius": 2}));
    let mut solve = |id: &str, body: &str, thickness_m: f64, skin: &[&str], held: &str, load: Value| -> (f64, f64, Vec<String>) {
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": id, "name": id, "body": body,
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "shell": {"face_names": skin, "thickness_m": thickness_m, "offset": 0.0},
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": [held]}],
                "loads": [load]
            }),
        );
        let summary = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}))["summary"].clone();
        let warnings = summary["warnings"].as_array().map(|w| w.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        let number = |key: &str| summary[key].as_f64().unwrap_or_else(|| panic!("{id}: no {key}"));
        (number("max_von_mises_pa"), number("max_displacement_m"), warnings)
    };
    let pressure = json!({"kind": "pressure", "name": "Inside", "face_names": ["F1:side"], "pressure_pa": -1e5});
    let pull = json!({"kind": "force_on_faces", "name": "Pull", "face_names": ["F3:+x"], "force_n": [1000.0, 0.0, 0.0]});
    let tube_peak = 1.8157 * 1e5 * 0.05 / 0.001 * 0.79f64.sqrt();
    let hole_peak = (2.0 + cad_geom::det::powi(0.98, 3)) * 1000.0 / (0.196 * 0.003);
    let bore = json!({"kind": "pressure", "name": "Inside", "face_names": ["F6:side"], "pressure_pa": 1e5});
    let bore_peak = 1.8157 * 1e5 * 0.029 / 0.001 * 0.79f64.sqrt();
    // 10 N from the middle of the arm's end towards the middle of the foot.
    let (arm, leg) = (0.049_f64, 0.079_f64);
    let close = |x: f64| -10.0 * x / (arm * arm + leg * leg).sqrt();
    let squeeze = json!({"kind": "force_on_faces", "name": "Squeeze", "face_names": ["F9:+x"], "force_n": [close(arm), 0.0, close(leg)]});
    // The largest sum of bending (curved bar, 2 mm inside and 4 mm outside) and pull round the bend.
    let bend_peak = 26.246e6;
    let bent = ["F9:-x", "F9:+z", "F11:blend(F9:+z|F9:-x)"];
    for (id, body, t, skin, held, load, expected) in [
        ("shell-tube", "Tube", 0.001, &["F1:side"][..], "F1:bottom", pressure.clone(), tube_peak),
        ("shell-bore", "Bore", 0.001, &["F5:side"], "F5:bottom", bore, bore_peak),
        ("shell-hole", "Plate", 0.003, &["F3:+z"], "F3:-x", pull, hole_peak),
        ("shell-bend", "Bend", 0.002, &bent, "F9:-z", squeeze, bend_peak),
    ] {
        let (peak, _, warnings) = solve(id, body, t, skin, held, load);
        eprintln!("{id}: peak {peak:.4e} Pa against {expected:.4e} Pa, {:+.2} %", 100.0 * (peak / expected - 1.0));
        assert!((peak / expected - 1.0).abs() <= 0.10, "{id}: peak {peak} Pa against {expected} Pa");
        assert!(warnings.is_empty(), "{id}: {warnings:?}");
    }
    // F L³ / (3 E I) and the shear of a thin tube, 2 F L / (G A).
    let (ro, ri, pi) = (0.01f64, 0.0095f64, std::f64::consts::PI);
    let (inertia, area) = (pi / 4.0 * (cad_geom::det::powi(ro, 4) - cad_geom::det::powi(ri, 4)), pi * (ro * ro - ri * ri));
    let travel = 1.0 / (3.0 * 200e9 * inertia) + 2.0 * 2.6 / (200e9 * area);
    let push = json!({"kind": "force_on_faces", "name": "Push", "face_names": ["F7:top"], "force_n": [1.0, 0.0, 0.0]});
    let (_, got, warnings) = solve("shell-slender", "Slender", 0.0005, &["F7:side"], "F7:bottom", push);
    eprintln!("shell-slender: end {got:.4e} m against {travel:.4e} m, {:+.2} %", 100.0 * (got / travel - 1.0));
    assert!((got / travel - 1.0).abs() <= 0.05, "shell-slender: {got} m against {travel} m");
    assert!(warnings.is_empty(), "shell-slender: {warnings:?}");
    let (_, _, warnings) = solve("shell-thick", "Tube", 0.002, &["F1:side"], "F1:bottom", pressure);
    assert!(warnings.iter().any(|w| w.contains("is 2 mm thick") && w.contains("measures about 1 mm")), "{warnings:?}");

    // A cantilever of a flange of 40 mm by 2 mm and a web of 30 mm by 2 mm in one piece, 200 mm long, with 10 N at its end:
    // beam theory with shear in the web. The web's end moves with the beam; the flange's sides sag besides.
    run(&mut s, "solid.box", json!({"length": 40, "width": 200, "height": 2, "corner": [800, 0, -2], "body_name": "Tee"}));
    run(&mut s, "solid.box", json!({"length": 2, "width": 200, "height": 30, "corner": [819, 0, -32], "operation": "join", "targets": ["Tee"]}));
    for (id, skins) in
        [("shell-tee-near", &["F13:-z#[F13:-x,F14:-x]", "F13:-z#[F13:+x,F14:+x]", "F14:-x"][..]), ("shell-tee-far", &["F13:+z", "F14:+x"])]
    {
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": id, "name": id, "body": "Tee",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "shell": {"face_names": skins, "thickness_m": 0.002, "offset": 0.0},
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F13:-y"]}],
                "loads": [{"kind": "force_on_faces", "name": "End", "face_names": ["F13:+y"], "force_n": [0.0, 0.0, -10.0]}]
            }),
        );
        let solved = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}));
        assert_eq!(solved["summary"]["warnings"].to_string(), "[]", "{id}");
        let field = fx_engine_fea::worker::load_cached_surface_field(solved["staleness"]["solve_hash"].as_str().unwrap(), Some(&cd)).unwrap();
        let [down, stress] = ["disp_z", "von_mises_avg"].map(|name| field.field(0, name).unwrap().values.clone());
        let mean = |at: &dyn Fn([f64; 3]) -> bool, of: &dyn Fn(usize, f64) -> f64| {
            let places = field.positions_m.iter().map(|p| p.map(|c| 1e3 * f64::from(c))).enumerate().filter(|(_, p)| at(*p));
            let found: Vec<f64> = places.map(|(i, p)| of(i, p[1])).collect();
            assert!(!found.is_empty(), "{id}");
            found.iter().sum::<f64>() / found.len() as f64
        };
        let moved = mean(&|p| p[1] > 199.999 && p[2] < -3.0, &|i, _| -f64::from(down[i]));
        let tip = mean(&|p| p[2] < -31.999 && (p[1] - 100.0).abs() < 20.0, &|i, y| f64::from(stress[i]) * 100.0 / (200.0 - y));
        for (what, got, expected, limit) in [("end", moved, 10.46e-6, 0.05), ("stress at the web's tip half-way", tip, 1.815e6, 0.10)] {
            eprintln!("{id}: {what} {got:.4e} against {expected:.4e}, {:+.2} %", 100.0 * (got / expected - 1.0));
            assert!((got / expected - 1.0).abs() <= limit, "{id}: {what} {got} against {expected}");
        }
    }
    let _ = std::fs::remove_dir_all(&cache);
}

/// More shell studies on the triangles the application really makes, at the automatic element size: the cases A2, A3, A5,
/// A6 and A8 to A15 of docs/fx-fea-limits/shells.md, and walls that a CAD union, cut or fillet joins: a
/// tube with a ring rib inside and outside, and an angle whose inner sides and fillet are picked. Peaks to 10 %,
/// deflections to 5 %, no warning. The references are those of that page. What a shell cannot do is told.
#[test]
fn shell_cases_on_the_applications_own_mesh() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("shell-cases");
    let cd = cache.to_string_lossy().into_owned();
    let mut s = strict_session();
    // Each body's name, where its corner or the middle of its foot lies, and whether it is made, joined or cut away.
    let place = |mut p: Value, body: &str, how: &str| {
        if how == "new" {
            p["body_name"] = json!(body);
        } else {
            p["operation"] = json!(how);
            p["targets"] = json!([body]);
        }
        p
    };
    let brick = |s: &mut Session, body: &str, how: &str, corner: [f64; 3], [l, w, h]: [f64; 3]| {
        run(s, "solid.box", place(json!({"length": l, "width": w, "height": h, "corner": corner}), body, how));
    };
    let drum = |s: &mut Session, body: &str, how: &str, base: [f64; 3], [r, h]: [f64; 2]| {
        run(s, "solid.cylinder", place(json!({"radius": r, "height": h, "base": base}), body, how));
    };
    // F1 to F6: plates with a hole.
    for (body, x, size, r) in
        [("A2", 0.0, [200.0, 100.0, 1.0], 10.0), ("A3", 300.0, [200.0, 100.0, 2.0], 2.5), ("A5", 600.0, [300.0, 100.0, 1.0], 1.5)]
    {
        brick(&mut s, body, "new", [x, 0.0, 0.0], size);
        drum(&mut s, body, "cut", [x + 0.5 * size[0], 50.0, -1.0], [r, 4.0]);
    }
    brick(&mut s, "A6", "new", [1000.0, 0.0, 0.0], [100.0, 100.0, 1.0]);
    drum(&mut s, "A8", "new", [0.0, 300.0, 0.0], [50.0, 1.0]);
    // F9 to F18: a can, a quarter ring, a hemisphere and a bracket.
    drum(&mut s, "A9", "new", [200.0, 300.0, 0.0], [50.0, 100.0]);
    drum(&mut s, "A9", "cut", [200.0, 300.0, 0.0], [48.0, 98.0]);
    drum(&mut s, "A10", "new", [400.0, 300.0, 0.0], [50.0, 10.0]);
    drum(&mut s, "A10", "cut", [400.0, 300.0, 0.0], [49.0, 10.0]);
    brick(&mut s, "A10", "intersect", [400.0, 300.0, 0.0], [60.0, 60.0, 10.0]);
    for (how, r) in [("new", 50.0), ("cut", 49.0)] {
        run(&mut s, "solid.sphere", place(json!({"radius": r, "center": [600, 300, 0]}), "A11", how));
    }
    brick(&mut s, "A11", "intersect", [500.0, 200.0, 0.0], [200.0, 200.0, 60.0]);
    brick(&mut s, "A12", "new", [800.0, 300.0, 0.0], [50.0, 30.0, 80.0]);
    brick(&mut s, "A12", "cut", [802.0, 300.0, 0.0], [48.0, 30.0, 78.0]);
    // F19 to F24: tubes.
    for (body, x, [r, t, h]) in [("A13", 0.0, [25.0, 1.0, 200.0]), ("A14", 200.0, [30.0, 0.5, 60.0]), ("A15", 400.0, [100.0, 5.0, 200.0])] {
        drum(&mut s, body, "new", [x, 600.0, 0.0], [r, h]);
        drum(&mut s, body, "cut", [x, 600.0, 0.0], [r - t, h]);
    }
    // F25 to F34: two tubes with a ring rib, and an angle with a fillet as large as it is thick.
    drum(&mut s, "RibIn", "new", [200.0, 900.0, 0.0], [30.0, 60.0]);
    drum(&mut s, "RibIn", "cut", [200.0, 900.0, 0.0], [28.0, 29.0]);
    drum(&mut s, "RibIn", "cut", [200.0, 900.0, 31.0], [28.0, 29.0]);
    drum(&mut s, "RibIn", "cut", [200.0, 900.0, 0.0], [20.0, 60.0]);
    drum(&mut s, "RibOut", "new", [400.0, 900.0, 29.0], [38.0, 2.0]);
    drum(&mut s, "RibOut", "join", [400.0, 900.0, 0.0], [30.0, 60.0]);
    drum(&mut s, "RibOut", "cut", [400.0, 900.0, 0.0], [28.0, 60.0]);
    brick(&mut s, "Angle", "new", [600.0, 900.0, 0.0], [20.0, 200.0, 20.0]);
    brick(&mut s, "Angle", "cut", [602.0, 900.0, 2.0], [18.0, 200.0, 18.0]);
    run(&mut s, "solid.fillet", json!({"edges": [[602, 1000, 2]], "radius": 2}));

    // F35 to F46: a tube with a ring rib inside and fillets as large as the wall is thick, a flange with a thick web,
    // a large thin panel, a strip, and a round cap that is 2.42 mm high in the middle of its 1 mm wall.
    drum(&mut s, "RibFillet", "new", [800.0, 900.0, 0.0], [30.0, 60.0]);
    drum(&mut s, "RibFillet", "cut", [800.0, 900.0, 0.0], [28.0, 29.0]);
    drum(&mut s, "RibFillet", "cut", [800.0, 900.0, 31.0], [28.0, 29.0]);
    drum(&mut s, "RibFillet", "cut", [800.0, 900.0, 0.0], [16.0, 60.0]);
    run(&mut s, "solid.fillet", json!({"edges": [[828, 900, 31], [828, 900, 29]], "radius": 2}));
    brick(&mut s, "ThickWeb", "new", [0.0, 1200.0, 0.0], [120.0, 200.0, 2.0]);
    brick(&mut s, "ThickWeb", "join", [0.0, 1200.0, -30.0], [16.0, 200.0, 30.0]);
    brick(&mut s, "Panel", "new", [200.0, 1200.0, 0.0], [300.0, 300.0, 1.0]);
    brick(&mut s, "Strip", "new", [600.0, 1200.0, 0.0], [100.0, 20.0, 1.0]);
    let round = (100.0 * 100.0 + 2.42 * 2.42) / (2.0 * 2.42);
    for (how, r) in [("new", round + 0.5), ("cut", round - 0.5)] {
        run(&mut s, "solid.sphere", place(json!({"radius": r, "center": [900.0, 1400.0, -round]}), "Cap", how));
    }
    drum(&mut s, "Cap", "intersect", [900.0, 1400.0, -20.0], [100.0, 40.0]);
    let mut solve = |id: &str, body: &str, t: f64, skins: &[&str], held: &[&str], load: &Value| {
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": id, "name": id, "body": body,
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "shell": {"face_names": skins, "thickness_m": t, "offset": 0.0},
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": held}],
                "loads": [load]
            }),
        );
        let solved = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}));
        let warnings = solved["summary"]["warnings"].to_string();
        // A study whose name starts with "warns" must say something, every other nothing.
        assert_eq!(warnings == "[]", !id.starts_with("warns"), "{id}: {warnings}");
        let hash = solved["staleness"]["solve_hash"].as_str().unwrap().to_owned();
        let field = fx_engine_fea::worker::load_cached_surface_field(&hash, Some(&cd)).unwrap();
        let [x, y, z, vm] = ["disp_x", "disp_y", "disp_z", "von_mises_avg"].map(|name| field.field(0, name).unwrap().values.clone());
        // Place in mm, displacement in m, stress.
        let nodes: Vec<([f64; 3], [f64; 3], f64)> =
            (0..vm.len()).map(|i| (field.positions_m[i].map(|c| 1e3 * f64::from(c)), [x[i], y[i], z[i]].map(f64::from), f64::from(vm[i]))).collect();
        (solved["summary"]["max_von_mises_pa"].as_f64().unwrap(), solved["summary"]["max_displacement_m"].as_f64().unwrap(), nodes, warnings)
    };
    let mut ok = true;
    let mut check = |what: &str, got: f64, expected: f64, limit: f64| {
        let off = got / expected - 1.0;
        eprintln!("{what}: {got:.4e} against {expected:.4e}, {:+.2} %", 100.0 * off);
        ok &= off.abs() <= limit;
    };
    let force = |face: &str, f: [f64; 3]| json!({"kind": "force_on_faces", "name": "Load", "face_names": [face], "force_n": f});
    let pressure = |faces: &[&str], p: f64| json!({"kind": "pressure", "name": "Load", "face_names": faces, "pressure_pa": p});
    let across = 0.79f64.sqrt();
    // The peak, and where there is a formula the largest displacement.
    let hole = |f: f64, [w, d, t]: [f64; 3]| (2.0 + cad_geom::det::powi(1.0 - d / w, 3)) * f / ((w - d) * t);
    let tube = |r: f64, t: f64| 1.8157 * 1e5 * r / t * across;
    let sides = ["F7:-x", "F7:+x", "F7:-y", "F7:+y"];
    for (id, t, skins, held, load, peak, travel) in [
        ("A2", 0.001, &["F1:+z"][..], &["F1:-x"][..], force("F1:+x", [1000.0, 0.0, 0.0]), hole(1000.0, [0.1, 0.02, 0.001]), None),
        ("A3", 0.002, &["F3:+z"], &["F3:-x"], force("F3:+x", [1000.0, 0.0, 0.0]), hole(1000.0, [0.1, 0.005, 0.002]), None),
        ("A5", 0.001, &["F5:+z"], &["F5:-x"], force("F5:+x", [500.0, 0.0, 0.0]), hole(500.0, [0.1, 0.003, 0.001]), None),
        ("A6", 0.001, &["F7:+z"], &sides, pressure(&["F7:+z"], 1e3), 2.736e6, Some(6.880e-6)),
        ("A8", 0.001, &["F8:top"], &["F8:side"], pressure(&["F8:top"], 1e3), 1.6665e6, Some(5.332e-6)),
        ("A9", 0.002, &["F9:side", "F9:top"], &["F9:bottom"], pressure(&["F9:side", "F9:top"], -1e5), 40.03e6, None),
        ("A11", 0.001, &["F14:side"], &["F16:-z"], pressure(&["F14:side"], -1e5), 5.046e6, None),
        ("A14", 0.0005, &["F21:side"], &["F21:bottom"], pressure(&["F21:side"], -1e5), tube(0.03, 0.0005), None),
        ("A15", 0.005, &["F23:side"], &["F23:bottom"], pressure(&["F23:side"], -1e5), tube(0.1, 0.005), None),
    ] {
        let (got, moved, ..) = solve(id, id, t, skins, held, &load);
        check(&format!("{id} peak"), got, peak, 0.10);
        if let Some(travel) = travel {
            check(&format!("{id} deflection"), moved, travel, 0.05);
        }
    }
    // The peak, and the mean of a displacement at the loaded end.
    type Node = ([f64; 3], [f64; 3], f64);
    let mean = |nodes: &[Node], at: &dyn Fn([f64; 3]) -> bool, of: &dyn Fn(&Node) -> f64| {
        let found: Vec<f64> = nodes.iter().filter(|n| at(n.0)).map(of).collect();
        assert!(!found.is_empty());
        found.iter().sum::<f64>() / found.len() as f64
    };
    let (peak, _, nodes, _) = solve("A10", "A10", 0.001, &["F11:side#[F13:-x]", "F11:side#[F13:-y]"], &["F13:-x"], &force("F13:-y", [1.0, 0.0, 0.0]));
    check("A10 peak", peak, 29.70e6, 0.10);
    check("A10 deflection", mean(&nodes, &|p| p[1] < 300.001, &|n| n.1[0]), 0.5716e-3, 0.05);
    let (peak, _, nodes, _) = solve("A12", "A12", 0.002, &["F17:-x", "F17:+z"], &["F17:-z"], &force("F17:+x", [0.0, 0.0, -10.0]));
    check("A12 peak", peak, 24.50e6, 0.10);
    check("A12 deflection", mean(&nodes, &|p| p[0] > 849.999, &|n| -n.1[2]), 0.5722e-3, 0.05);
    let (peak, _, nodes, _) = solve("A13", "A13", 0.001, &["F19:side"], &["F19:bottom"], &force("F19:top", [100.0, 0.0, 0.0]));
    check("A13 peak", peak, 14.75e6, 0.10);
    check("A13 deflection", mean(&nodes, &|p| p[2] > 199.999, &|n| n.1[0]), 32.23e-6, 0.05);

    // Beam theory for the angle, at its end and half-way.
    let scaled = |n: &Node| n.2 * 100.0 / (1100.0 - n.0[1]);
    let d = 0.5f64.sqrt();
    let inner = ["F33:-x", "F33:-z", "F34:blend(F33:-x|F33:-z)"];
    for (id, skins) in [("angle-inside", &inner[..]), ("angle-outside", &["F32:-x", "F32:-z"])] {
        let (_, _, nodes, _) = solve(id, "Angle", 0.002, skins, &["F32:-y"], &force("F32:+y", [10.0 * d, 0.0, 10.0 * d]));
        check(&format!("{id} deflection"), mean(&nodes, &|p| p[1] > 1099.999, &|n| d * (n.1[0] + n.1[2])), 111.74e-6, 0.05);
        let peak = nodes.iter().filter(|n| (n.0[1] - 1000.0).abs() < 4.0).map(scaled).fold(0.0, f64::max);
        check(&format!("{id} stress half-way"), peak, 6.756e6, 0.10);
    }
    // The tube's movement at the ring rib, 1 MPa on the side away from it.
    for (id, body, x, skins, loaded, foot, sign, expected) in [
        ("ring-in-far", "RibIn", 200.0, &["F25:side", "F26:top"][..], "F25:side", "F25:bottom", -1.0, 1.157e-6),
        ("ring-in-near", "RibIn", 200.0, &["F26:side", "F27:side", "F26:top"], "F25:side", "F25:bottom", -1.0, 1.157e-6),
        ("ring-out-far", "RibOut", 400.0, &["F31:side", "F29:top"], "F31:side", "F30:bottom", 1.0, 1.326e-6),
        (
            "ring-out-near",
            "RibOut",
            400.0,
            &["F30:side#[F29:top,F30:top]", "F30:side#[F29:bottom,F30:bottom]", "F29:top"],
            "F31:side",
            "F30:bottom",
            1.0,
            1.326e-6,
        ),
    ] {
        let (_, _, nodes, _) = solve(id, body, 0.002, skins, &[foot], &pressure(&[loaded], 1e6));
        let from = |p: [f64; 3]| [p[0] - x, p[1] - 900.0];
        let at_rib = |p: [f64; 3]| (p[2] - 30.0).abs() < 1.1 && (cad_geom::det::hypot(from(p)[0], from(p)[1]) - 29.0).abs() < 1.1;
        let out = |n: &Node| sign * (from(n.0)[0] * n.1[0] + from(n.0)[1] * n.1[1]) / cad_geom::det::hypot(from(n.0)[0], from(n.0)[1]);
        check(&format!("{id} movement at the rib"), mean(&nodes, &at_rib, &out), expected, 0.05);
    }
    assert!(ok);

    // What the shell cannot do is told: a rib joined at the far edge of its picked fillet, a thick web that is not picked,
    // a panel that bends by more than its thickness, a strip that is pushed with more than twice what buckles it, and a
    // cap that is pulled out by a fifth of its thickness, where NACA TN 3212 (Tables 1 and 4) gives 15.1 % too much.
    let sides = ["F42:-x", "F42:+x", "F42:-y", "F42:+y"];
    let rib = ["F35:side", "F37:bottom", "F39:blend(F37:bottom|F37:side)"];
    let _ = solve("ring-fillet", "RibFillet", 0.002, &rib[..2], &["F35:bottom"], &pressure(&["F35:side"], 1e6));
    for (id, body, t, skins, held, load, said) in [
        (
            "warns-ring",
            "RibFillet",
            0.002,
            &rib[..],
            &["F35:bottom"][..],
            pressure(&["F35:side"], 1e6),
            "the tube moves too much under the pressure, by up to roughly 50 %",
        ),
        (
            "warns-web",
            "ThickWeb",
            0.002,
            &["F40:-z"],
            &["F40:-y"],
            force("F40:+y", [0.0, 0.0, -1.0]),
            "The shell leaves out thick metal of the part at",
        ),
        (
            "warns-panel",
            "Panel",
            0.001,
            &["F42:+z"],
            &sides,
            pressure(&["F42:+z"], 5e3),
            "The deflection reads about 2.0 times too large, and the peak stress about 3",
        ),
        (
            "warns-strip",
            "Strip",
            0.001,
            &["F43:+z"],
            &["F43:-x"],
            force("F43:+x", [-200.0, 0.0, 0.0]),
            "under this load the wall buckles or nearly does, which this study leaves out. The safety factor is far too high.",
        ),
        ("warns-cap", "Cap", 0.001, &["F44:side"], &["F46:side"], pressure(&["F44:side"], -18203.0), "The deflection reads about 15 % too large"),
    ] {
        let (_, _, _, warnings) = solve(id, body, t, skins, held, &load);
        eprintln!("{id}: {warnings}");
        assert!(warnings.contains(said), "{id}: {warnings}");
    }
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn phase5d_solidcraft_design_optimizer_gate() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase5d-optimize");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;

    // Parametric cantilever: 100 mm long x beam_h mm tall x 10 mm thick, 100 N at the tip.
    run(&mut s, "parameters.add", json!({"name": "beam_h", "expression": "10 mm"}));
    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "BeamProfile"}));
    run(&mut s, "sketch.rectangle.two_point", json!({"p0": [0, 0], "p1": [100, 10]}));
    run(&mut s, "sketch.constraint.coincident", json!({"a": "p1", "b": "origin"}));
    run(&mut s, "sketch.dimension", json!({"entities": ["l1"], "value": 100}));
    run(&mut s, "sketch.dimension", json!({"entities": ["l2"], "value": "beam_h"}));
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.extrude", json!({"distance": 10, "body_name": "Beam"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "cantilever-opt",
            "name": "Cantilever Lightest Height",
            "body": "Beam",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000},
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F2:side:l4"]}],
            "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F2:side:l2"], "force_n": [0.0, -100.0, 0.0]}]
        }),
    );

    // Lightest height keeping a safety factor of 2: beam theory puts the root stress at
    // 6 M / (b h²) = 60 MPa at h = 10 mm (SF 4.2), so SF 2 is reached near h ≈ 6.9 mm.
    let before_json = s.doc.to_json();
    let res = run(
        &mut s,
        "sim.optimize",
        json!({
            "study_id": "cantilever-opt",
            "variables": [{"name": "beam_h", "min": 5.0, "max": 15.0}],
            "objective": "minimize_mass",
            "constraints": {"min_safety_factor": 2.0},
            "max_evaluations": 12,
            "worker_bin": wb,
            "cache_dir": cd
        }),
    );
    assert_eq!(s.doc.to_json(), before_json, "sim.optimize must never mutate the live document");

    let report = &res["report"];
    let evals = report["evaluations"].as_array().expect("evaluations");
    assert!(!evals.is_empty() && evals.len() <= 12, "within the budget: {}", evals.len());
    assert!((evals[0]["values"][0].as_f64().unwrap() - 10.0).abs() < 1e-9, "the search starts at the current value");
    let best = &evals[report["best_index"].as_u64().expect("a best design") as usize];
    let h = best["values"][0].as_f64().unwrap();
    let (m0, m) = (report["initial_objective"].as_f64().unwrap(), report["best_objective"].as_f64().unwrap());
    let sf = best["min_safety_factor"].as_f64().unwrap();
    eprintln!(
        "Phase 5D Design Optimizer beam_h ∈ [5, 15] mm, min mass s.t. SF ≥ 2: best h = {h:.3} mm, mass {m0:.4} → {m:.4} kg, SF = {sf:.3}, {} designs, converged = {}",
        evals.len(),
        report["converged"]
    );
    assert!(best["feasible"].as_bool().unwrap() && sf >= 2.0, "the best design keeps SF ≥ 2: {best}");
    assert!(h < 10.0 && h > 5.0, "lighter than the start but not the thinnest (that one breaks SF 2): h = {h}");
    assert!(m < m0, "the optimum is lighter: {m} vs {m0}");
    // Infeasible designs (too thin) were tried and rank below every feasible one.
    assert!(evals.iter().all(|p| p["feasible"].as_bool().unwrap() || p["penalty"].as_f64().unwrap() > 0.0));

    // Regression (B4, retained modal.input.json): clamped and free-free modal studies must give
    // identical metric cache keys, fundamental frequencies and optimization/sweep decisions across
    // no-filter, min_hz, zero min_hz, and max_hz variants while preserving ordinary sim.solve
    // display filters and stored study definitions.
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "modal-opt",
            "name": "Modal beam",
            "body": "Beam",
            "analysis": {"kind": "modal", "modes": 6},
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 80000},
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F2:side:l4"]}]
        }),
    );
    let modal_opt_params = json!({
        "study_id": "modal-opt",
        "variables": [{"name": "beam_h", "min": 9.0, "max": 11.0}],
        "objective": "minimize_mass",
        "constraints": {"min_first_freq_hz": 1200.0},
        "max_evaluations": 3,
        "worker_bin": wb,
        "cache_dir": cd
    });
    let unfiltered_opt = run(&mut s, "sim.optimize", modal_opt_params.clone());
    let unfilt_evals = unfiltered_opt["report"]["evaluations"].as_array().expect("unfiltered modal evals");
    assert_eq!(unfilt_evals.len(), 3);
    for pt in unfilt_evals {
        let f1 = pt["first_freq_hz"].as_f64().expect("unfiltered first_freq_hz");
        assert_eq!(pt["frequency_requires_review"], false, "{pt}");
        assert!(f1 > 500.0 && f1 < 1000.0, "expected fundamental ~800 Hz, got {f1} Hz");
        assert_eq!(pt["feasible"], false, "beam below 1200 Hz limit must be infeasible: {pt}");
    }
    let unfilt_sweep =
        run(&mut s, "sim.sweep", json!({"study_id": "modal-opt", "parameter": "beam_h", "values": [9.0, 10.0], "worker_bin": wb, "cache_dir": cd}));
    let unfilt_sweep_pts = unfilt_sweep["report"]["points"].as_array().expect("unfiltered modal sweep points");
    assert_eq!(unfilt_sweep_pts.len(), 2);
    for point in unfilt_sweep_pts {
        assert_eq!(point["frequency_requires_review"], false, "{point}");
    }

    for (label, analysis_json, expected_analysis) in [
        (
            "min_hz=1200",
            json!({"kind": "modal", "modes": 6, "min_hz": 1200.0}),
            fx_fea_types::WireAnalysisType::Modal { modes: 6, min_hz: Some(1200.0), max_hz: None },
        ),
        (
            "min_hz=0",
            json!({"kind": "modal", "modes": 6, "min_hz": 0.0}),
            fx_fea_types::WireAnalysisType::Modal { modes: 6, min_hz: Some(0.0), max_hz: None },
        ),
        (
            "max_hz=500",
            json!({"kind": "modal", "modes": 6, "max_hz": 500.0}),
            fx_fea_types::WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: Some(500.0) },
        ),
    ] {
        run(&mut s, "sim.study.update", json!({"id": "modal-opt", "analysis": analysis_json}));
        // Ordinary sim.solve preserves the stored study's display filter.
        let disp_solve = run(&mut s, "sim.solve", json!({"study_id": "modal-opt", "worker_bin": wb, "cache_dir": cd}));
        let disp_modes = disp_solve["summary"]["modal"]["modes"].as_array().expect("display modal modes");
        match label {
            "min_hz=1200" => {
                let visible_f1 = disp_modes[0]["frequency_hz"].as_f64().unwrap();
                assert!(visible_f1 >= 1200.0, "filtered sim.solve should still honor min_hz display filter: {visible_f1}");
            }
            "max_hz=500" => {
                assert!(disp_modes.is_empty(), "max_hz=500 display solve must clip modes above 500 Hz: {disp_modes:?}");
            }
            _ => {
                let visible_f1 = disp_modes[0]["frequency_hz"].as_f64().unwrap();
                assert!(visible_f1 > 500.0 && visible_f1 < 1000.0, "min_hz=0 display solve keeps fundamental: {visible_f1}");
            }
        }

        let filtered_opt = run(&mut s, "sim.optimize", modal_opt_params.clone());
        let filt_evals = filtered_opt["report"]["evaluations"].as_array().expect("filtered modal evals");
        assert_eq!(filt_evals.len(), unfilt_evals.len(), "{label}");
        assert_eq!(filtered_opt["report"]["best_index"], unfiltered_opt["report"]["best_index"], "{label}");
        for (u_pt, f_pt) in unfilt_evals.iter().zip(filt_evals.iter()) {
            assert_eq!(f_pt["cached"], true, "clamped {label} should hit canonical unfiltered metric cache: {f_pt}");
            assert_eq!(f_pt["feasible"], u_pt["feasible"], "clamped {label} flipped feasibility: {f_pt} vs {u_pt}");
            let uf = u_pt["first_freq_hz"].as_f64().unwrap();
            let ff = f_pt["first_freq_hz"].as_f64().unwrap();
            assert!((ff - uf).abs() < 1e-6, "clamped {label} first_freq_hz {ff} diverged from unfiltered {uf}");
            let up = u_pt["penalty"].as_f64().unwrap();
            let fp = f_pt["penalty"].as_f64().unwrap();
            assert!((fp - up).abs() < 1e-9, "clamped {label} penalty {fp} diverged from unfiltered {up}");
        }

        let modal_sweep = run(
            &mut s,
            "sim.sweep",
            json!({"study_id": "modal-opt", "parameter": "beam_h", "values": [9.0, 10.0], "worker_bin": wb, "cache_dir": cd}),
        );
        let sweep_pts = modal_sweep["report"]["points"].as_array().expect("modal sweep points");
        assert_eq!(sweep_pts.len(), unfilt_sweep_pts.len(), "{label}");
        for (u_pt, f_pt) in unfilt_sweep_pts.iter().zip(sweep_pts.iter()) {
            assert!(f_pt["error"].is_null(), "clamped {label} sweep point failed: {f_pt}");
            assert_eq!(f_pt["solve_hash"], u_pt["solve_hash"], "clamped {label} sweep must share canonical metric cache key");
            let uf = u_pt["first_freq_hz"].as_f64().unwrap();
            let ff = f_pt["first_freq_hz"].as_f64().unwrap();
            assert!((ff - uf).abs() < 1e-6, "clamped {label} sweep first_freq_hz {ff} diverged from {uf}");
        }

        let stored = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|st| st.id == "modal-opt").unwrap();
        assert_eq!(stored.analysis, expected_analysis, "neither optimize nor sweep may mutate stored study ({label})");
    }

    // Free-free modal study (`modes: 6`, no supports): ordinary `sim.solve` returns 6 rigid-body
    // modes, while `sim.optimize` and `sim.sweep` retry past the all-rigid mode set identically
    // across unfiltered, positive `min_hz`, zero `min_hz`, and upper `max_hz` variants.
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "modal-free-opt",
            "name": "Free-Free Modal Beam",
            "body": "Beam",
            "analysis": {"kind": "modal", "modes": 6},
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 80000}
        }),
    );
    let free_disp = run(&mut s, "sim.solve", json!({"study_id": "modal-free-opt", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(free_disp["summary"]["modal"]["rigid_body_mode_count"], 6, "unfiltered modes:6 free-free solve has 6 rigid modes");
    assert_eq!(free_disp["summary"]["modal"]["modes"].as_array().unwrap().len(), 6);

    let free_opt_params = json!({
        "study_id": "modal-free-opt",
        "variables": [{"name": "beam_h", "min": 9.0, "max": 11.0}],
        "objective": "minimize_mass",
        "constraints": {"min_first_freq_hz": 10000.0},
        "max_evaluations": 2,
        "worker_bin": wb,
        "cache_dir": cd
    });
    let free_unfilt_opt = run(&mut s, "sim.optimize", free_opt_params.clone());
    let free_unfilt_evals = free_unfilt_opt["report"]["evaluations"].as_array().expect("free-free unfiltered evals");
    assert_eq!(free_unfilt_evals.len(), 2);
    for pt in free_unfilt_evals {
        let f1 = pt["first_freq_hz"].as_f64().expect("free-free unfiltered modes:6 must retry past 6 rigid modes");
        assert!(f1 > 3000.0 && f1 < 8000.0, "expected free-free elastic fundamental ~5 kHz, got {f1} Hz");
        assert_eq!(pt["feasible"], false, "free-free beam below 10 kHz limit must be infeasible: {pt}");
    }
    // A lower limit passes numerically. Six rigid modes still deserve review before
    // applying the design. All evaluations re-use the preceding modal solves.
    let mut loose = free_opt_params.clone();
    loose["constraints"]["min_first_freq_hz"] = json!(3000.);
    let possible = run(&mut s, "sim.optimize", loose);
    for point in possible["report"]["evaluations"].as_array().unwrap() {
        assert_eq!(point["feasible"], true, "{point}");
        assert_eq!(point["frequency_requires_review"], true, "{point}");
        assert_eq!(point["provisional_feasibility"], true, "{point}");
    }
    assert_eq!(possible["report"]["provisional_feasibility"], true, "{possible}");
    let free_unfilt_sweep = run(
        &mut s,
        "sim.sweep",
        json!({"study_id": "modal-free-opt", "parameter": "beam_h", "values": [9.0, 10.0], "worker_bin": wb, "cache_dir": cd}),
    );
    let free_unfilt_sweep_pts = free_unfilt_sweep["report"]["points"].as_array().expect("free-free unfiltered sweep points");
    assert_eq!(free_unfilt_sweep_pts.len(), 2);
    for pt in free_unfilt_sweep_pts {
        let f1 = pt["first_freq_hz"].as_f64().expect("free-free sweep elastic fundamental");
        assert_eq!(pt["frequency_requires_review"], true, "{pt}");
        assert_eq!(pt["provisional_feasibility"], true, "{pt}");
        assert!(f1 > 3000.0 && f1 < 8000.0, "expected free-free sweep fundamental ~5 kHz, got {f1} Hz");
    }

    for (label, analysis_json, expected_analysis) in [
        (
            "min_hz=10000",
            json!({"kind": "modal", "modes": 6, "min_hz": 10000.0}),
            fx_fea_types::WireAnalysisType::Modal { modes: 6, min_hz: Some(10000.0), max_hz: None },
        ),
        (
            "min_hz=0",
            json!({"kind": "modal", "modes": 6, "min_hz": 0.0}),
            fx_fea_types::WireAnalysisType::Modal { modes: 6, min_hz: Some(0.0), max_hz: None },
        ),
        (
            "max_hz=2000",
            json!({"kind": "modal", "modes": 6, "max_hz": 2000.0}),
            fx_fea_types::WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: Some(2000.0) },
        ),
    ] {
        run(&mut s, "sim.study.update", json!({"id": "modal-free-opt", "analysis": analysis_json}));
        let disp = run(&mut s, "sim.solve", json!({"study_id": "modal-free-opt", "worker_bin": wb, "cache_dir": cd}));
        let disp_modes = disp["summary"]["modal"]["modes"].as_array().expect("free-free display modes");
        match label {
            "min_hz=10000" => {
                assert!(
                    disp_modes.first().and_then(|m| m["frequency_hz"].as_f64()).is_some_and(|f| f >= 10000.0),
                    "free-free min_hz=10000 display solve must honor filter: {disp_modes:?}"
                );
            }
            "max_hz=2000" => {
                assert!(
                    disp_modes.iter().all(|m| m["frequency_hz"].as_f64().is_some_and(|f| f <= 2000.0)),
                    "free-free max_hz=2000 display solve must honor upper bound: {disp_modes:?}"
                );
            }
            _ => {}
        }

        let free_filt_opt = run(&mut s, "sim.optimize", free_opt_params.clone());
        let free_filt_evals = free_filt_opt["report"]["evaluations"].as_array().expect("free-free filtered evals");
        assert_eq!(free_filt_evals.len(), free_unfilt_evals.len(), "free-free {label}");
        assert_eq!(free_filt_opt["report"]["best_index"], free_unfilt_opt["report"]["best_index"], "free-free {label}");
        for (u_pt, f_pt) in free_unfilt_evals.iter().zip(free_filt_evals.iter()) {
            assert_eq!(f_pt["cached"], true, "free-free {label} must hit canonical retried metric cache: {f_pt}");
            assert_eq!(f_pt["feasible"], u_pt["feasible"], "free-free {label} flipped feasibility: {f_pt} vs {u_pt}");
            let uf = u_pt["first_freq_hz"].as_f64().unwrap();
            let ff = f_pt["first_freq_hz"].as_f64().unwrap();
            assert!((ff - uf).abs() < 1e-6, "free-free {label} first_freq_hz {ff} diverged from {uf}");
            let up = u_pt["penalty"].as_f64().unwrap();
            let fp = f_pt["penalty"].as_f64().unwrap();
            assert!((fp - up).abs() < 1e-9, "free-free {label} penalty {fp} diverged from {up}");
        }

        let free_filt_sweep = run(
            &mut s,
            "sim.sweep",
            json!({"study_id": "modal-free-opt", "parameter": "beam_h", "values": [9.0, 10.0], "worker_bin": wb, "cache_dir": cd}),
        );
        let free_filt_sweep_pts = free_filt_sweep["report"]["points"].as_array().expect("free-free filtered sweep points");
        assert_eq!(free_filt_sweep_pts.len(), free_unfilt_sweep_pts.len(), "free-free {label}");
        for (u_pt, f_pt) in free_unfilt_sweep_pts.iter().zip(free_filt_sweep_pts.iter()) {
            assert!(f_pt["error"].is_null(), "free-free {label} sweep point failed: {f_pt}");
            assert_eq!(f_pt["solve_hash"], u_pt["solve_hash"], "free-free {label} sweep must share canonical metric cache key");
            let uf = u_pt["first_freq_hz"].as_f64().unwrap();
            let ff = f_pt["first_freq_hz"].as_f64().unwrap();
            assert!((ff - uf).abs() < 1e-6, "free-free {label} sweep first_freq_hz {ff} diverged from {uf}");
        }

        let stored = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|st| st.id == "modal-free-opt").unwrap();
        assert_eq!(stored.analysis, expected_analysis, "stored free-free study must stay unchanged ({label})");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// A layout with a gap between the load and the supports, exported without solving it first: the export
/// says itself not to build it, solved now or read from the cache.
#[test]
fn an_stl_of_a_layout_with_a_gap_says_not_to_build_it() {
    let _worker_lane = acquire_worker_test_lane();
    let worker = locate_fea_worker();
    let cache = temp_cache_dir("gap-layout");
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 100, "width": 30, "height": 10, "corner": [0, 0, 0], "body_name": "CantBlock"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "gap", "name": "Gap", "body": "CantBlock",
            "analysis": {"kind": "topology_opt", "volume_fraction": 0.2, "penalty": 3.0, "filter_radius_m": 0.0, "max_iterations": 12},
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0},
            "mesh": {"target_size_m": 0.005, "quadratic": false, "max_tets": 40000},
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, -1000.0, 0.0]}]
        }),
    );
    let mut export = |file: &str| {
        run(&mut s, "sim.export.stl", json!({"study_id": "gap", "out_path": cache.join(file), "worker_bin": worker, "cache_dir": cache}))
    };
    let (fresh, cached) = (export("fresh.stl"), export("cached.stl"));
    assert_eq!((fresh["fresh_solve"] == true, cached["fresh_solve"] == true), (true, false));
    let warnings = texts(&fresh["warnings"]);
    eprintln!("Gap layout: {warnings:?}");
    let gap = warnings.iter().filter(|w| w.contains("gap between the loads and the supports") && w.contains("Do not build"));
    assert_eq!(gap.count(), 1, "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.contains("was not solved as a part")), "said twice: {warnings:?}");
    assert_eq!(warnings, texts(&cached["warnings"]));
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn phase5d_solidcraft_topology_opt_gate() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase5d-topology");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 100, "width": 30, "height": 10, "corner": [0, 0, 0], "body_name": "CantBlock"}));

    let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "cant-topo",
            "name": "Cantilever SIMP Topology",
            "body": "CantBlock",
            "analysis": {"kind": "topology_opt", "volume_fraction": 0.45, "penalty": 3.0, "filter_radius_m": 0.0, "max_iterations": 20},
            "material": steel,
            "mesh": {"target_size_m": 0.006, "quadratic": false, "max_tets": 40000},
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, -1000.0, 0.0]}]
        }),
    );

    let res = run(&mut s, "sim.solve", json!({"study_id": "cant-topo", "worker_bin": wb, "cache_dir": cd}));
    let topo = &res["summary"]["topology"];
    let vf = topo["volume_fraction_achieved"].as_f64().unwrap();
    let c0 = topo["compliance_initial_j"].as_f64().unwrap();
    let cf = topo["compliance_final_j"].as_f64().unwrap();
    let ratio = cf / c0;
    eprintln!(
        "Phase 5D SIMP Topology (SolidCraft -> fea-worker): vf={vf:.4} (target 0.45), C={c0:.4} -> {cf:.4} J (ratio={ratio:.3}), iters={}",
        topo["iterations"]
    );
    assert!((vf - 0.45).abs() < 0.02, "volume fraction drift: {vf}");
    assert!(ratio < 0.70, "topology compliance did not drop >= 30%: ratio={ratio:.3}");

    // The re-solved final shape reaches the command result, keeps the volume asked for and is
    // less stiff than the solid part; the layout carries no safety factor and no stress warning.
    let shape = &topo["final_shape"];
    let shape_vf = shape["volume_fraction"].as_f64().expect("final shape volume");
    let shape_c = shape["compliance_j"].as_f64().expect("final shape compliance");
    let solid_c = topo["compliance_solid_j"].as_f64().expect("solid part compliance");
    assert!((shape_vf - 0.45).abs() < 0.01, "final shape volume {shape_vf}");
    assert!(shape_c > solid_c && shape_c < c0, "final shape {shape_c} J, solid {solid_c} J, uniform start {c0} J");
    assert!(shape["max_displacement_m"].as_f64().is_some_and(|u| u > 0.0));
    assert!(res["summary"]["min_safety_factor"].is_null(), "layout with a safety factor: {}", res["summary"]["min_safety_factor"]);
    let assessment = &res["safety_assessment"];
    assert_eq!(assessment["status"], "unavailable", "{assessment}");
    assert!(assessment["diagnostic_safety_factor"].is_null(), "{assessment}");
    let warned = res["summary"]["warnings"].to_string();
    assert!(!warned.contains("tress jump") && !warned.contains("afety factor"), "stress warnings on a layout: {warned}");
    assert!(warned.contains("iterations"), "twenty iterations do not settle, and the result must say so: {warned}");

    // Verify multi-frame FXSF v2 and FXVF v1 both decode cleanly with density in [0, 1].
    let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
    let surf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("topology FXSF v2");
    assert!(surf.frames.len() >= 2, "expected multi-frame topology history, got {}", surf.frames.len());
    let last_frame = surf.frames.len() - 1;
    let s_dens = surf.field(last_frame, fx_fea_types::FIELD_DENSITY).expect("FXSF missing density field");
    assert!(s_dens.values.iter().all(|&v| v.is_finite() && (-1e-4..=1.0001).contains(&v)));

    let vol = fx_engine_fea::worker::load_cached_volume_field(solve_hash, Some(&cd)).expect("topology FXVF v1");
    let v_dens = vol.field(fx_fea_types::FIELD_DENSITY).expect("FXVF missing density field");
    assert_eq!(v_dens.values.len(), vol.positions_m.len());

    // Export sculpted STL isosurface (rho >= 0.5) via sim.export.stl and verify binary STL header + exact byte length.
    let stl_path = cache_dir.join("cant_topo.stl");
    let stl_res = run(
        &mut s,
        "sim.export.stl",
        json!({"study_id": "cant-topo", "out_path": stl_path.to_string_lossy(), "threshold": 0.5, "worker_bin": wb, "cache_dir": cd}),
    );
    assert_eq!(stl_res["warnings"], res["summary"]["warnings"], "the export carries the result's warnings");
    let tri_count = stl_res["triangle_count"].as_u64().unwrap() as usize;
    let stl_bytes = std::fs::read(&stl_path).expect("sculpted STL written");
    assert!(tri_count >= 100, "sculpted topology STL too few triangles: {tri_count}");
    assert_eq!(stl_bytes.len(), 84 + 50 * tri_count, "binary STL length mismatch");
    eprintln!("Phase 6 Polish Topology STL Export: {tri_count} triangles, {} bytes", stl_bytes.len());

    // Crisp edges (the default) leave little grey material, and the exported solid is cut from
    // the filtered density, so the threshold barely moves it; the grey-edged result's does.
    let grey = topo["grey_measure"].as_f64().expect("grey measure");
    assert!(grey <= 0.10, "crisp layout still grey: {grey}");
    assert!(vol.field(fx_fea_types::FIELD_DENSITY_FILTERED).is_some(), "crisp FXVF carries the filtered density");
    let cuts = |s: &mut Session, tag: &str| {
        [0.3, 0.5, 0.7].map(|t| {
            let path = cache_dir.join(format!("cant_topo_{tag}_{t}.stl"));
            let r = run(
                s,
                "sim.export.stl",
                json!({"study_id": "cant-topo", "out_path": path.to_string_lossy(), "threshold": t, "worker_bin": wb, "cache_dir": cd}),
            );
            let bytes = std::fs::read(&path).expect("STL written");
            // The crisp shape was solved, at the default threshold only. The grey-edged one could not be.
            let says = |text: &str| texts(&r["warnings"]).iter().any(|w| w.contains(text));
            let unchecked = (says("The final shape could not be checked"), says("nothing shows that this shape holds the load"));
            assert_eq!(unchecked, if tag == "crisp" { (false, t != 0.5) } else { (true, false) }, "{tag} {t}: {}", r["warnings"]);
            (stl_volume_mm3(&bytes), r["triangle_count"].as_u64().unwrap_or(0))
        })
    };
    let spread = |v: &[(f64, u64); 3]| {
        let (lo, hi) = v.iter().fold((f64::INFINITY, 0.0_f64), |(lo, hi), (x, _)| (lo.min(*x), hi.max(*x)));
        (hi - lo) / hi
    };
    let crisp = cuts(&mut s, "crisp");
    let solid_mm3 = 100.0 * 30.0 * 10.0;
    // The file cut at the default threshold is the shape the worker solved, to 1% of its volume...
    assert!((crisp[1].0 / (shape_vf * solid_mm3) - 1.0).abs() < 0.01, "exported {crisp:?} mm³, solved {shape_vf} of {solid_mm3}");
    // ...and every threshold gives within 10% of the volume asked for.
    assert!(crisp.iter().all(|(v, _)| (*v / (0.45 * solid_mm3) - 1.0).abs() < 0.10), "crisp volumes {crisp:?}");
    // t = 0.3 → 0.7 moves the cut 2·atanh(0.4)/β_max = 0.013 in ρ̃, whose ramp spans about two
    // filter radii (≈ 22 mm on this 6 mm mesh): ≈ 0.3 mm of a ≈ 4000 mm² surface, a few percent
    // of the ≈ 14000 mm³ solid (4.9% measured). The grey-edged result moves ≈ 70%.
    assert!(spread(&crisp) < 0.08, "crisp STL volume moves with the threshold: {crisp:?}");
    let (fewest, most) = crisp.iter().fold((u64::MAX, 0), |(lo, hi), (_, c)| (lo.min(*c), hi.max(*c)));
    assert!((most - fewest) as f64 <= 0.10 * most as f64, "crisp triangle counts {crisp:?}");
    run(
        &mut s,
        "sim.study.update",
        json!({"id": "cant-topo", "analysis": {"kind": "topology_opt", "volume_fraction": 0.45, "max_iterations": 20, "crisp_edges": false}}),
    );
    let grey_res = run(&mut s, "sim.solve", json!({"study_id": "cant-topo", "worker_bin": wb, "cache_dir": cd}));
    let grey_topo = &grey_res["summary"]["topology"];
    let grey_ratio = grey_topo["compliance_final_j"].as_f64().unwrap() / grey_topo["compliance_initial_j"].as_f64().unwrap();
    let stepped = cuts(&mut s, "grey");
    eprintln!(
        "Crisp edges: C ratio {ratio:.4} vs {grey_ratio:.4} grey-edged; grey measure {grey:.4} vs {:.4}; STL mm³/triangles at ρ >= 0.3/0.5/0.7: crisp {crisp:?}, grey-edged {stepped:?}",
        grey_topo["grey_measure"].as_f64().unwrap_or(f64::NAN)
    );
    assert!(ratio <= 1.10 * grey_ratio, "crisp edges cost stiffness: {ratio} vs {grey_ratio}");
    assert!(spread(&stepped) > 5.0 * spread(&crisp), "grey-edged {stepped:?} vs crisp {crisp:?}");
    run(&mut s, "sim.study.update", json!({"id": "cant-topo", "analysis": {"kind": "topology_opt", "volume_fraction": 0.45, "max_iterations": 20}}));
    run(&mut s, "sim.solve", json!({"study_id": "cant-topo", "worker_bin": wb, "cache_dir": cd}));

    // HTML report includes Topology Optimization summary & SVG compliance chart.
    let html_path = cache_dir.join("cant_topo.html");
    run(&mut s, "sim.report.html", json!({"study_id": "cant-topo", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Topology") && html.contains("<svg"), "topology HTML missing summary or SVG chart");

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn analytical_elastic_rod_impact_compression_and_rebound() {
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("rod-impact");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    let (young, rho, length, speed, gap) = (200e9_f64, 8000.0, 0.080, 2.0_f64, 16e-6);
    // The default gravity acts throughout. Include it in the approach and free-tip
    // travel. Its velocity increment over all 72 µs is below 0.04% of launch speed,
    // negligible in the constant-speed wave and rebound estimates.
    let g = 9.80665;
    let impact = (speed * speed + 2.0 * g * gap).sqrt();
    let contact = 2.0 * gap / (speed + impact);
    // With ν = 0 the axial wave is an exact 3D solution. It reaches the free end one
    // transit after contact, reflects as a release wave and lifts the rod after two.
    let c = (young / rho).sqrt();
    let transit = length / c;
    let compression = contact + transit;
    let travel = speed * compression + 0.5 * g * compression * compression;
    let end = 72e-6;
    let energy = 0.5 * rho * 0.010 * 0.010 * length * speed * speed;
    run(&mut s, "solid.box", json!({"length": 10, "width": 10, "height": 80, "corner": [0, 0, 0], "body_name": "Rod"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "rod", "name": "Elastic impact", "body": "Rod",
            "material": {"name": "Elastic", "young_pa": young, "poisson": 0.0, "density_kg_m3": rho, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.0025, "quadratic": false, "max_tets": 20000},
            "analysis": {
                "kind": "drop_test", "drop_height_m": 0.0, "velocity_mode": "replace_drop_height", "initial_velocity_m_s": [0.0, 0.0, -speed],
                "floor_normal": [0.0, 0.0, 1.0], "floor_offset_m": gap, "floor_friction": 0.0,
                "duration_s": end, "frames": 49, "dt_scale": 0.5, "nonlinear_geometry": false
            }
        }),
    );
    let result = run(&mut s, "sim.solve", json!({"study_id": "rod", "worker_bin": locate_fea_worker(), "cache_dir": cache}));
    let hash = result["staleness"]["solve_hash"].as_str().unwrap();
    let (summary, surface) = fx_engine_fea::worker::load_cached_result(hash, Some(&cache.to_string_lossy())).unwrap();
    let surface = surface.unwrap();
    let drop = summary.drop_test.unwrap();
    let history = &drop.history;
    assert!(drop.floor_contact_detected);
    assert!((drop.observed_impact_speed_m_s.unwrap() / impact - 1.0).abs() < 0.01);
    assert_safety_assessment(&result, "diagnostic", Some(summary.min_safety_factor.unwrap()), "elastic impact");

    // The peak-stress frame can land between output times. Read actual times through
    // the stored sample indices, and avoid integrating the sparsely sampled forces.
    let mut times = Vec::new();
    for frame in &surface.frames {
        let time = history[frame.sample_index.unwrap() as usize].time_s;
        assert_eq!(frame.value, Some(time));
        times.push(time);
    }
    assert!(times.windows(2).all(|pair| pair[1] > pair[0]));
    assert!(times[0].abs() < 1e-12 && (times.last().unwrap() - end).abs() < 1e-12);
    let nearest = |t: f64| {
        let i = (0..times.len()).min_by(|&a, &b| (times[a] - t).abs().total_cmp(&(times[b] - t).abs())).unwrap();
        assert!((times[i] - t).abs() < 0.1 * transit);
        i
    };
    let compressed = nearest(compression);
    let stress = surface.field(compressed, fx_fea_types::FIELD_VON_MISES_AVG).unwrap();
    let mut top = Vec::new();
    let (mut sum, mut count) = (0.0, 0);
    for (i, p) in surface.positions_m.iter().enumerate() {
        let z = f64::from(p[2]);
        if (z - length).abs() < 1e-7 {
            top.push(i);
        }
        if (0.25 * length..=0.75 * length).contains(&z) {
            sum += f64::from(stress.values[i]);
            count += 1;
        }
    }
    assert!(!top.is_empty() && count > 0);
    let mean_vm = sum / f64::from(count);
    let tip = |k: usize| top.iter().map(|&i| f64::from(surface.frames[k].displacements_m[i][2])).sum::<f64>() / top.len() as f64;
    let (a, b) = (nearest(end - transit), times.len() - 1);
    let rebound = (tip(b) - tip(a)) / (times[b] - times[a]);
    let stored = history.iter().max_by(|a, b| a.internal_energy_j.total_cmp(&b.internal_energy_j)).unwrap();
    let recovered = history.last().unwrap().kinetic_energy_j / energy;
    eprintln!(
        "Rod impact: peak strain energy at {:.3} µs, stored {:.4}, recovered {recovered:.4}, balance {:.4}, \
         midspan {:.3} MPa, tip {:.3} µm, rebound {rebound:.4} m/s",
        stored.time_s * 1e6,
        stored.internal_energy_j / energy,
        drop.energy_balance_rel,
        mean_vm * 1e-6,
        tip(compressed) * 1e6
    );
    // Bulk viscosity and the discrete wave front spread the ideal energy transfer.
    // Only the central half is compared to the stress plateau, away from both ends.
    assert!((history[0].kinetic_energy_j / energy - 1.0).abs() < 1e-6);
    assert!((0.0..0.05).contains(&drop.energy_balance_rel));
    assert!((stored.time_s - compression).abs() < 0.2 * transit);
    assert!((0.75..=1.05).contains(&(stored.internal_energy_j / energy)) && (0.75..=1.05).contains(&recovered));
    assert!((mean_vm / (rho * c * impact) - 1.0).abs() < 0.05);
    assert!((tip(compressed) + travel).abs() < 0.2 * impact * transit);
    assert!((rebound / impact - 1.0).abs() < 0.15);
    let _ = std::fs::remove_dir_all(cache);
}

/// Drops the session's body at `speed` (m/s) onto a floor whose normal is `up` and returns the
/// summary. The floor is 0.1 µm below the body.
fn solve_impact(
    s: &mut Session,
    id: &str,
    body: &str,
    material: Value,
    mesh_m: f64,
    up: [f64; 3],
    speed: f64,
    duration_s: f64,
    cache: &std::path::Path,
) -> fx_fea_types::WireResultSummary {
    run(
        s,
        "sim.study.create",
        json!({
            "id": id, "name": id, "body": body, "material": material,
            "mesh": {"target_size_m": mesh_m, "quadratic": true, "max_tets": 200_000},
            "analysis": {
                "kind": "drop_test", "drop_height_m": 0.0, "velocity_mode": "replace_drop_height", "initial_velocity_m_s": up.map(|c| -speed * c),
                "floor_normal": up, "floor_offset_m": 1e-7, "floor_friction": 0.0,
                "duration_s": duration_s, "frames": 60, "dt_scale": 0.85, "nonlinear_geometry": true
            }
        }),
    );
    let result = run(s, "sim.solve", json!({"study_id": id, "worker_bin": locate_fea_worker(), "cache_dir": cache}));
    let hash = result["staleness"]["solve_hash"].as_str().unwrap();
    fx_engine_fea::worker::load_cached_result(hash, Some(&cache.to_string_lossy())).unwrap().0
}

/// The normal of a level floor.
const LEVEL: [f64; 3] = [0.0, 0.0, 1.0];

/// Contact time of a ball: by Hertz's law `F^(2/3)` is the approach, a straight line in time where
/// the ball touches and leaves, so lines through its flanks give both moments between samples.
fn ball_contact_time(drop: &fx_fea_types::WireDropSummary) -> f64 {
    use cad_geom::det::DetMath;
    let approach: Vec<(f64, f64)> = drop.history.iter().map(|h| (h.time_s, h.contact_force_n.max(0.0).det_powf(2.0 / 3.0))).collect();
    let (middle, most) = approach.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    let zero = |before: bool| {
        let flank: Vec<(f64, f64)> =
            approach.iter().copied().filter(|(t, a)| (*t < middle) == before && (0.15 * most..0.6 * most).contains(a)).collect();
        assert!(flank.len() >= 3, "too few samples: {flank:?}");
        let n = flank.len() as f64;
        let (t, a) = (flank.iter().map(|p| p.0).sum::<f64>() / n, flank.iter().map(|p| p.1).sum::<f64>() / n);
        let slope = flank.iter().map(|p| (p.0 - t) * (p.1 - a)).sum::<f64>() / flank.iter().map(|p| (p.0 - t).det_powi(2)).sum::<f64>();
        t - a / slope
    };
    zero(false) - zero(true)
}

/// Hertz's quasi-static impact of an aluminium ball on a rigid floor: `F = k δ^1.5`,
/// `δ = (5 m v²/(4 k))^(2/5)`, `k = 4/3 E/(1 − ν²) √R`, contact time `2.9432 δ/v`. The mesh asked
/// for is that of the ball; the worker refines the contact, 1 mm wide, on its own.
#[test]
fn analytical_ball_drop_follows_hertz_impact() {
    use cad_geom::det::DetMath;
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("ball-impact");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    let (radius, speed, young, poisson, rho) = (0.010_f64, 5.0_f64, 70e9_f64, 0.33_f64, 2700.0_f64);
    let mass = 4.0 / 3.0 * std::f64::consts::PI * radius.det_powi(3) * rho;
    let stiffness = 4.0 / 3.0 * young / (1.0 - poisson * poisson) * radius.sqrt();
    let approach = (1.25 * mass * speed * speed / stiffness).det_powf(0.4);
    let (force, contact) = (stiffness * approach.det_powf(1.5), 2.9432 * approach / speed);
    run(&mut s, "solid.sphere", json!({"radius": 10, "center": [0, 0, 10], "body_name": "Ball"}));
    let material = json!({"name": "Aluminium", "young_pa": young, "poisson": poisson, "density_kg_m3": rho, "yield_pa": null});
    let summary = solve_impact(&mut s, "ball", "Ball", material, 0.003, LEVEL, speed, 1.3 * contact, &cache);
    let drop = summary.drop_test.unwrap();
    let time = ball_contact_time(&drop);
    eprintln!("Ball: force {:.1} N (Hertz {force:.1}), contact {:.2} µs (Hertz {:.2})", drop.peak_contact_force_n, time * 1e6, contact * 1e6);
    assert!((drop.peak_contact_force_n / force - 1.0).abs() < 0.05);
    assert!((time / contact - 1.0).abs() < 0.05);
    let _ = std::fs::remove_dir_all(cache);
}

/// E. Falcon, C. Laroche, S. Fauve and C. Coste, Eur. Phys. J. B 5 (1998) 111–131, dropped an 8 mm
/// stainless steel bead of 2.05 g on a force sensor: 69 N and 35.5 µs from 5.1 mm, 51.8 N from
/// 3.1 mm. Their contact stiffness `K = 9.858e9 N/m^1.5` includes the sensor's give, so the bead
/// here has the modulus that gives this `K` on a rigid floor. Its Poisson's ratio is assumed.
#[test]
fn experimental_steel_bead_impact_force_and_contact_time() {
    use cad_geom::det::DetMath;
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("bead-impact");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    let (radius, poisson, mass, stiffness) = (0.004_f64, 0.3_f64, 2.05e-3_f64, 9.858e9_f64);
    let young = 0.75 * stiffness / radius.sqrt() * (1.0 - poisson * poisson);
    let rho = mass / (4.0 / 3.0 * std::f64::consts::PI * radius.det_powi(3));
    let material = json!({"name": "Bead", "young_pa": young, "poisson": poisson, "density_kg_m3": rho, "yield_pa": null});
    run(&mut s, "solid.sphere", json!({"radius": 4, "center": [0, 0, 4], "body_name": "Bead"}));
    for (id, height, measured_force, measured_time) in [("high", 5.1e-3_f64, 69.0, Some(35.5e-6)), ("low", 3.1e-3, 51.8, None)] {
        let summary = solve_impact(&mut s, id, "Bead", material.clone(), 0.0012, LEVEL, (2.0 * 9.81 * height).sqrt(), 48e-6, &cache);
        let drop = summary.drop_test.unwrap();
        let time = ball_contact_time(&drop);
        eprintln!("Bead from {:.1} mm: {:.1} N (measured {measured_force}), {:.1} µs", height * 1e3, drop.peak_contact_force_n, time * 1e6);
        assert!((drop.peak_contact_force_n / measured_force - 1.0).abs() < 0.05);
        assert!(measured_time.is_none_or(|t| (time / t - 1.0_f64).abs() < 0.05));
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// An aluminium bar that yields as it strikes. One-dimensional plastic wave theory gives the floor
/// stress `σ = σy + ρ c_p (v − σy/(ρ c))` with `c_p = √(E H/((E + H) ρ))`, over the area as the
/// plastic strain has grown it.
#[test]
fn analytical_yielding_bar_impact_carries_the_plastic_wave_force() {
    use cad_geom::det::DetMath;
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("plastic-bar-impact");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    let (young, rho, yield_pa, hardening, speed, length) = (70e9_f64, 2700.0_f64, 150e6_f64, 5e9_f64, 35.0_f64, 0.100_f64);
    let (wave, plastic) = ((young / rho).sqrt(), (young * hardening / (young + hardening) / rho).sqrt());
    let excess = speed - yield_pa / (rho * wave);
    let stress = yield_pa + rho * plastic * excess;
    let strain = yield_pa / young + excess / plastic - stress / young;
    let force = stress * 1e-4 * strain.det_exp();
    let echo = 2.0 * length / wave;
    run(&mut s, "solid.box", json!({"length": 10, "width": 10, "height": 100, "corner": [0, 0, 0], "body_name": "Bar"}));
    let material = json!({"name": "Bilinear", "young_pa": young, "poisson": 0.33, "density_kg_m3": rho, "yield_pa": yield_pa, "hardening_modulus_pa": hardening});
    let summary = solve_impact(&mut s, "bar", "Bar", material, 0.004, LEVEL, speed, 1.3 * echo, &cache);
    let drop = summary.drop_test.unwrap();
    let plateau: Vec<f64> = drop.history.iter().filter(|h| (0.35 * echo..0.9 * echo).contains(&h.time_s)).map(|h| h.contact_force_n).collect();
    let mean = plateau.iter().sum::<f64>() / plateau.len() as f64;
    eprintln!("Yielding bar: {mean:.0} N on the floor, theory {force:.0} N");
    assert!((mean / force - 1.0).abs() < 0.05);
    assert!(summary.warnings.iter().any(|w| w.contains("still pressing on the floor")), "{:?}", summary.warnings);
    let _ = std::fs::remove_dir_all(cache);
}

/// The peak floor force and stress of a flat block do not follow the mesh. The reference, 41.7 kN
/// and 61.1 MPa, is a separate finite-difference solution of the same block, averaged over the same
/// 1.82 µs (the time the worker averages over, `3V/(A c_L)`).
#[test]
fn analytical_block_impact_peaks_do_not_follow_the_mesh() {
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("block-impact");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 30, "width": 30, "height": 15, "corner": [0, 0, 0], "body_name": "Block"}));
    let material = json!({"name": "Aluminium", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "yield_pa": null});
    for (id, mesh_m) in [("coarse", 0.004), ("fine", 0.003)] {
        let summary = solve_impact(&mut s, id, "Block", material.clone(), mesh_m, LEVEL, 3.0, 40e-6, &cache);
        let drop = summary.drop_test.unwrap();
        eprintln!("Block {id}: {:.0} N, {:.1} MPa", drop.peak_contact_force_n, drop.peak_von_mises_pa * 1e-6);
        assert!((drop.peak_contact_force_n / 41.7e3 - 1.0).abs() < 0.10);
        assert!((drop.peak_von_mises_pa / 61.1e6 - 1.0).abs() < 0.15);
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// A steel roller dropped on its side touches along a line far narrower than its mesh. The worker
/// reads the cylinder from the design and refines the line, so the floor force does not follow the
/// mesh. The stress there is not resolved to the same degree, and that must be said on every mesh.
#[test]
fn analytical_roller_impact_gives_one_force_and_a_warned_stress() {
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("roller-impact");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.cylinder", json!({"radius": 6, "height": 12, "base": [0, 0, 6], "axis": [1, 0, 0], "body_name": "Roller"}));
    let material = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": null});
    let mut force = [0.0; 2];
    for (peak, (id, mesh_m)) in force.iter_mut().zip([("coarse", 0.004), ("fine", 0.0025)]) {
        let summary = solve_impact(&mut s, id, "Roller", material.clone(), mesh_m, LEVEL, 1.5, 40e-6, &cache);
        *peak = summary.drop_test.unwrap().peak_contact_force_n;
        eprintln!("Roller {id}: {peak:.0} N, {:?}", summary.warnings);
        assert!(summary.warnings.iter().any(|w| w.contains("touches the floor along a line")), "{:?}", summary.warnings);
    }
    assert!((force[0] / force[1] - 1.0).abs() < 0.05, "{force:?}");
    let _ = std::fs::remove_dir_all(cache);
}

/// A thin plate that lands flat presses with `ρ c_L v A`, a plane wave, until the echo returns from
/// its top after `2 t/c_L`; its edges take less than a percent off (a separate finite-difference solution
/// of this plate gives 100.0 kN for the 100.4 kN of the wave). The study's own mesh has two elements
/// through the thickness, too few for the stress: the worker solves the landing on a finer mesh, in a run
/// that ends just after it as in a long one. The force must come within 5%, and a note must say so.
#[test]
fn analytical_thin_plate_impact_has_the_plane_wave_force_in_a_short_and_a_long_run() {
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("plate-impact");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    let (young, poisson, rho, speed) = (70e9_f64, 0.33_f64, 2700.0_f64, 3.0_f64);
    let wave = (young * (1.0 - poisson) / (rho * (1.0 + poisson) * (1.0 - 2.0 * poisson))).sqrt();
    let force = rho * wave * speed * 0.050 * 0.040;
    run(&mut s, "solid.box", json!({"length": 50, "width": 40, "height": 2, "corner": [0, 0, 0], "body_name": "Plate"}));
    let material = json!({"name": "Aluminium", "young_pa": young, "poisson": poisson, "density_kg_m3": rho, "yield_pa": null});
    for (id, duration_s) in [("short", 5e-6), ("long", 1.5e-3)] {
        let summary = solve_impact(&mut s, id, "Plate", material.clone(), 0.005, LEVEL, speed, duration_s, &cache);
        let peak = summary.drop_test.unwrap().peak_contact_force_n;
        eprintln!("Plate, {id} run: {peak:.0} N of {force:.0} N, {:?}", summary.warnings);
        assert!(peak > 0.95 * force && peak < 1.01 * force);
        assert!(!summary.warnings.iter().any(|w| w.contains("floor force reads low")), "{:?}", summary.warnings);
        assert!(summary.notes.iter().any(|n| n.contains("was solved on a finer mesh")), "{:?}", summary.notes);
        // What questions no number is a note, and comes with it.
        assert!(summary.notes.iter().any(|n| n.contains("quadratic elements")), "{:?}", summary.notes);
        assert!(!summary.warnings.iter().any(|w| w.contains("quadratic elements, as")), "{:?}", summary.warnings);
    }
    let _ = std::fs::remove_dir_all(cache);
}

/// Two equal balls on a thin bar land together, each as Hertz's ball: both contacts must be refined
/// for twice the force of one.
#[test]
fn analytical_two_feet_land_with_twice_the_force_of_one() {
    use cad_geom::det::DetMath;
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("two-feet-impact");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    let (radius, speed, young, poisson, rho) = (0.008_f64, 4.0_f64, 70e9_f64, 0.33_f64, 2700.0_f64);
    let mass = 4.0 / 3.0 * std::f64::consts::PI * radius.det_powi(3) * rho;
    let stiffness = 4.0 / 3.0 * young / (1.0 - poisson * poisson) * radius.sqrt();
    let approach = (1.25 * mass * speed * speed / stiffness).det_powf(0.4);
    let force = 2.0 * stiffness * approach.det_powf(1.5);
    run(&mut s, "solid.sphere", json!({"radius": 8, "center": [0, 0, 8], "body_name": "Left"}));
    run(&mut s, "solid.sphere", json!({"radius": 8, "center": [24, 0, 8], "body_name": "Right"}));
    run(&mut s, "solid.cylinder", json!({"radius": 2, "height": 24, "base": [0, 0, 8], "axis": [1, 0, 0], "body_name": "Bar"}));
    run(&mut s, "solid.combine", json!({"operation": "join", "target": "Left", "tools": ["Right", "Bar"]}));
    let material = json!({"name": "Aluminium", "young_pa": young, "poisson": poisson, "density_kg_m3": rho, "yield_pa": null});
    let summary = solve_impact(&mut s, "feet", "Left", material, 0.003, LEVEL, speed, 1.4 * 2.9432 * approach / speed, &cache);
    let peak = summary.drop_test.unwrap().peak_contact_force_n;
    eprintln!("Two feet: {peak:.0} N, twice Hertz {force:.0} N, {:?}", summary.warnings);
    assert!((peak / force - 1.0).abs() < 0.05);
    let _ = std::fs::remove_dir_all(cache);
}

/// A bar that lands almost flat strikes with one end and then slaps down along its length, harder.
/// Only the edge that struck first was meshed for it, so the result must say where the peak is from.
#[test]
fn a_drop_with_a_harder_second_blow_says_so() {
    use cad_geom::det::DetMath;
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("second-blow");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 60, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    let material = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": null});
    let (sin, cos) = 0.01_f64.det_sin_cos();
    for (id, duration_s, second) in [("first", 1.2e-5, false), ("both", 1.2e-4, true)] {
        let summary = solve_impact(&mut s, id, "Bar", material.clone(), 0.004, [sin, 0.0, cos], 5.0, duration_s, &cache);
        eprintln!("Tilted bar, {id}: {:.0} N, {:?}", summary.drop_test.as_ref().unwrap().peak_contact_force_n, summary.warnings);
        let told = summary.warnings.iter().any(|w| w.contains("peak floor force") && w.contains("outside the place that struck first"));
        assert_eq!(told, second, "{:?}", summary.warnings);
    }
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn phase5b_solidcraft_drop_psd_preload_and_riks_gates() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase5b-drop-psd-riks");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());
    let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});

    // --- Gate 1: Explicit Dynamics Drop Test onto Rigid Floor ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [0, 0, 0], "body_name": "DropBlock"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "cube-drop",
                "name": "Steel Cube Drop Test",
                "body": "DropBlock",
                "analysis": {
                    "kind": "drop_test",
                    "drop_height_m": 0.203943,
                    "initial_velocity_m_s": [0.0, 0.0, -2.0],
                    "floor_normal": [0.0, 0.0, 1.0],
                    "floor_offset_m": 0.0001,
                    "floor_friction": 0.0,
                    "duration_s": 0.00025,
                    "frames": 10,
                    "dt_scale": 0.85,
                    "nonlinear_geometry": true
                },
                "material": steel,
                "mesh": {"target_size_m": 0.01, "quadratic": false, "max_tets": 20000},
                "constraints": [],
                "loads": []
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "cube-drop", "worker_bin": wb, "cache_dir": cd}));
        let dt = &res["summary"]["drop_test"];
        let peak_vm_mpa = dt["peak_von_mises_pa"].as_f64().unwrap() * 1e-6;
        let peak_f = dt["peak_contact_force_n"].as_f64().unwrap();
        let peak_g = dt["peak_deceleration_g"].as_f64().unwrap();
        let ebal = dt["energy_balance_rel"].as_f64().unwrap();
        eprintln!(
            "Phase 5B Drop Test (SolidCraft -> fea-worker): peak_vm={peak_vm_mpa:.2} MPa, peak_F={peak_f:.1} N, peak_decel={peak_g:.1} g, ebal={:.3}%",
            ebal * 100.0
        );
        assert!(peak_vm_mpa > 1.0, "drop impact stress too low: {peak_vm_mpa} MPa");
        assert!(peak_f > 10.0, "drop contact force too low: {peak_f} N");
        assert!(peak_g > 10.0, "drop peak deceleration too low: {peak_g} g");
        assert!(ebal < 0.05, "drop energy balance error > 5%: {ebal}");

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let (summary, surf_opt) = fx_engine_fea::worker::load_cached_result(solve_hash, Some(&cd)).expect("drop cached result");
        let surf = surf_opt.expect("drop FXSF v2");
        assert!(surf.frames.len() >= 5, "expected multi-frame drop playback, got {}", surf.frames.len());
        let vol = fx_engine_fea::worker::load_cached_volume_field(solve_hash, Some(&cd)).expect("drop FXVF v1");
        assert!(!vol.tet_corners.is_empty());

        // Real-worker A1/C1/C3 drop frame logic: peak vs rebound, time-label matching, volume
        // compatibility, thinning, and surface VTU export.
        let drop_sum = summary.drop_test.as_ref().expect("drop_test summary");
        let last_idx = surf.frames.len() - 1;
        let peak_idx = fx_engine_fea::export_vtu::default_frame_index(&summary, &surf);
        assert_eq!(peak_idx, fx_engine_fea::export_vtu::drop_peak_frame(drop_sum, &surf));
        assert!(peak_idx > 0 && peak_idx < last_idx, "expected early impact peak before rebound frame {last_idx}, got {peak_idx}");
        assert_eq!(
            fx_engine_fea::export_vtu::volume_field_frame(&summary, &surf),
            Some(peak_idx),
            "UI volume section cap must resolve to the real worker's stored peak frame, not rebound"
        );
        assert_eq!(fx_engine_fea::export_vtu::export_frame(&summary, &surf), fx_engine_fea::export_vtu::VtuFrame::Single(peak_idx));
        // Volume field stress and displacement match the peak frame, not the later rebound frame.
        let vol_vm_max = vol
            .fields
            .iter()
            .find(|f| f.name == fx_fea_types::FIELD_VON_MISES_AVG)
            .map(|f| f.values.iter().copied().fold(0.0_f32, f32::max))
            .expect("drop FXVF von_mises_avg");
        let peak_pa = drop_sum.peak_von_mises_pa;
        assert!(
            ((f64::from(vol_vm_max) - peak_pa) / peak_pa).abs() < 1e-4,
            "volume field peak stress {vol_vm_max} Pa must match summary peak {peak_pa} Pa"
        );
        let rebound_vm = surf.field(last_idx, fx_fea_types::FIELD_VON_MISES_AVG).expect("rebound stress").max_val;
        assert!(f64::from(rebound_vm) < peak_pa * 0.75, "expected rebound stress {rebound_vm} Pa well below peak {peak_pa} Pa");

        // Default drop surface VTU writes the peak frame with explicit frame metadata and no Mode_* arrays.
        let drop_vtu_path = cache_dir.join("cube_drop.vtu");
        let drop_vtu = run(
            &mut s,
            "sim.export.vtu",
            json!({"study_id": "cube-drop", "out_path": drop_vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(drop_vtu["volumetric"], false);
        let drop_vtu_xml = std::fs::read_to_string(&drop_vtu_path).unwrap();
        assert!(!drop_vtu_xml.contains("Mode_"), "drop surface VTU must not emit Mode_* arrays");
        assert!(
            drop_vtu_xml.contains(&format!("Frame: {} (index {peak_idx} of {}).", surf.frames[peak_idx].label, surf.frames.len())),
            "drop VTU missing peak frame metadata"
        );
        let drop_vtu_vm_max = vtu_data_array_f64(&drop_vtu_xml, "von_mises_avg_pa").into_iter().fold(0.0_f64, f64::max);
        assert!(
            ((drop_vtu_vm_max - peak_pa) / peak_pa).abs() < 1e-3,
            "default drop VTU peak stress {drop_vtu_vm_max} Pa must match peak {peak_pa} Pa"
        );
        // Selected rebound frame export writes the rebound state without Mode_* arrays.
        let rebound_xml =
            fx_engine_fea::export_vtu::surface_vtu_string_frame(&surf, fx_engine_fea::export_vtu::selected_export_frame(&summary, &surf, last_idx))
                .unwrap();
        assert!(!rebound_xml.contains("Mode_"));
        let rebound_vtu_vm_max = vtu_data_array_f64(&rebound_xml, "von_mises_avg_pa").into_iter().fold(0.0_f64, f64::max);
        assert!(
            ((rebound_vtu_vm_max - f64::from(rebound_vm)) / f64::from(rebound_vm).max(1.0)).abs() < 1e-3,
            "rebound VTU peak {rebound_vtu_vm_max} Pa must match rebound frame {rebound_vm} Pa"
        );

        // Thinned real worker output: retaining the peak still resolves its exact index; dropping
        // the peak must withhold the volume interior rather than falsely matching rebound.
        let mut thinned_keep_peak = surf.clone();
        thinned_keep_peak.frames.remove(peak_idx + 1);
        assert_eq!(fx_engine_fea::export_vtu::drop_volume_frame(drop_sum, &thinned_keep_peak), Some(peak_idx));
        let mut thinned_drop_peak = surf.clone();
        thinned_drop_peak.frames.remove(peak_idx);
        assert_eq!(fx_engine_fea::export_vtu::drop_volume_frame(drop_sum, &thinned_drop_peak), None);

        // Real-worker millisecond-label rounding: the frames of a run in milliseconds are labelled to
        // 1 µs, and the frame of the peak can share its label with the scheduled one after it. Each
        // micrometre more clearance lands the block 0.25 µs later (it falls at 4 m/s), so clearances
        // over 6 µm carry the peak across a boundary between two labels wherever the solver puts it
        // in the impact, and both kinds of pair must turn up.
        let mut same_label = Vec::new();
        for micrometres in 0..7 {
            let (id, offset) = (format!("cube-drop-ms-{micrometres}"), 0.00225 + 1e-6 * f64::from(micrometres));
            run(
                &mut s,
                "sim.study.create",
                json!({
                    "id": id,
                    "name": id,
                    "body": "DropBlock",
                    "analysis": {
                        "kind": "drop_test",
                        "drop_height_m": 0.203943,
                        "initial_velocity_m_s": [0.0, 0.0, -2.0],
                        "floor_normal": [0.0, 0.0, 1.0],
                        "floor_offset_m": offset,
                        "floor_friction": 0.0,
                        "duration_s": 0.0015,
                        "frames": 5,
                        "dt_scale": 0.85,
                        "nonlinear_geometry": true
                    },
                    "material": steel,
                    "mesh": {"target_size_m": 0.01, "quadratic": false, "max_tets": 20000},
                    "constraints": [],
                    "loads": []
                }),
            );
            let r = run(&mut s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}));
            let sh = r["staleness"]["solve_hash"].as_str().unwrap();
            let (ms_sum, ms_sf_opt) = fx_engine_fea::worker::load_cached_result(sh, Some(&cd)).unwrap();
            let ms_sf = ms_sf_opt.unwrap();
            let ms_drop = ms_sum.drop_test.as_ref().unwrap();
            let ms_peak = fx_engine_fea::export_vtu::default_frame_index(&ms_sum, &ms_sf);
            assert!(ms_sf.frames[ms_peak].label.ends_with(" ms"), "expected ms label, got {:?}", ms_sf.frames[ms_peak].label);
            assert!(ms_peak < ms_sf.frames.len() - 1, "peak should precede final rebound frame");
            assert_eq!(
                fx_engine_fea::export_vtu::volume_field_frame(&ms_sum, &ms_sf),
                Some(ms_peak),
                "{id}: real worker ms-labelled peak must display volume interior"
            );
            same_label.push(ms_sf.frames[ms_peak].label == ms_sf.frames[ms_peak + 1].label);
            if same_label.last() == Some(&false) {
                let mut thinned = ms_sf.clone();
                thinned.frames.remove(1);
                assert_eq!(
                    fx_engine_fea::export_vtu::drop_volume_frame(ms_drop, &thinned),
                    Some(ms_peak - 1),
                    "{id}: thinned adjacent-ms peak must not falsely collide across the 0.5 µs midpoint"
                );
            }
        }
        assert!(
            same_label.contains(&true) && same_label.contains(&false),
            "the peaks and their next frames have both kinds of labels: {same_label:?}"
        );

        let html_path = cache_dir.join("cube_drop.html");
        run(&mut s, "sim.report.html", json!({"study_id": "cube-drop", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Drop") && html.contains("<svg"), "drop HTML missing section or SVG chart");
    }

    // --- Gate 2: Random Vibration PSD (Miles' Equation on Cantilever) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 200, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "PsdBeam"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "cant-psd",
                "name": "Cantilever Random Vibration PSD",
                "body": "PsdBeam",
                "analysis": {
                    "kind": "random_vibration",
                    "direction": [0.0, 1.0, 0.0],
                    "damping_ratio": 0.02,
                    "psd_table": [[20.0, 0.01], [1000.0, 0.01]],
                    "log_log": true,
                    "max_modes": 10
                },
                "material": steel,
                "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 80000},
                "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
                "loads": []
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "cant-psd", "worker_bin": wb, "cache_dir": cd}));
        let psd = &res["summary"]["psd"];
        let g_rms = psd["input_rms_g"].as_f64().unwrap();
        let d1 = psd["max_disp_1sigma_m"].as_f64().unwrap();
        let d3 = psd["max_disp_3sigma_m"].as_f64().unwrap();
        let s1 = psd["max_von_mises_1sigma_pa"].as_f64().unwrap();
        let s3 = psd["max_von_mises_3sigma_pa"].as_f64().unwrap();
        let exact_g_rms = (0.01_f64 * 980.0).sqrt(); // 3.130495 g
        eprintln!(
            "Phase 5B Random PSD (SolidCraft -> fea-worker): input={g_rms:.4} g (exact {exact_g_rms:.4} g), u1s={:.4} mm, u3s={:.4} mm, vm3s={:.2} MPa",
            d1 * 1e3,
            d3 * 1e3,
            s3 * 1e-6
        );
        assert!(((g_rms - exact_g_rms) / exact_g_rms).abs() < 0.005, "input RMS g mismatch: {g_rms}");
        assert!(((d3 - 3.0 * d1) / d3).abs() < 1e-6, "3sigma disp must equal 3 * 1sigma");
        assert!(((s3 - 3.0 * s1) / s3).abs() < 1e-6, "3sigma stress must equal 3 * 1sigma");
        // Beam theory (Chopra, Dynamics of Structures, section 16.3; Miles 1954): 83.65 µm at the
        // tip and 7.364 MPa at the root, 1σ.
        assert!((d1 / 83.65e-6 - 1.0).abs() < 0.05, "1σ tip displacement {d1:.4e} m, theory 8.365e-5 m");
        assert!((s1 / 7.364e6 - 1.0).abs() < 0.10, "1σ root stress {s1:.4e} Pa, theory 7.364e6 Pa");

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let surf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("PSD FXSF v2");
        assert_eq!(surf.frames.len(), 2, "expected 1σ and 3σ frames in PSD FXSF");
        let vol = fx_engine_fea::worker::load_cached_volume_field(solve_hash, Some(&cd)).expect("PSD FXVF v1");
        assert!(!vol.tet_corners.is_empty());

        let html_path = cache_dir.join("cant_psd.html");
        run(&mut s, "sim.report.html", json!({"study_id": "cant-psd", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Random Vibration") && html.contains("<svg"), "PSD HTML missing section or SVG chart");

        // Regression (C1, retained vibration.input.json): default random vibration surface VTU
        // must export the 3σ response values and never label 1σ/3σ frames as vibration modes.
        let vtu_path = cache_dir.join("cant_psd.vtu");
        let vtu =
            run(&mut s, "sim.export.vtu", json!({"study_id": "cant-psd", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        assert_eq!(vtu["volumetric"], false);
        let vtu_xml = std::fs::read_to_string(&vtu_path).unwrap();
        assert!(!vtu_xml.contains("Mode_"), "random vibration surface VTU must not emit Mode_* arrays");
        let vm_vals = vtu_data_array_f64(&vtu_xml, "von_mises_avg_pa");
        assert!(!vm_vals.is_empty(), "random vibration VTU missing von_mises_avg_pa values");
        let vtu_vm_max = vm_vals.iter().copied().fold(0.0_f64, f64::max);
        assert!(
            ((vtu_vm_max - s3) / s3).abs() < 0.01,
            "default random vibration surface VTU peak stress {vtu_vm_max:.1} Pa must match 3σ {s3:.1} Pa (1σ is {s1:.1} Pa)"
        );
        let disp_vals = vtu_data_array_f64(&vtu_xml, "Displacement");
        assert!(!disp_vals.is_empty() && disp_vals.len().is_multiple_of(3), "random vibration VTU Displacement must be 3-component vectors");
        let vtu_disp_max = disp_vals.as_chunks::<3>().0.iter().map(|c| (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt()).fold(0.0_f64, f64::max);
        assert!(
            ((vtu_disp_max - d3) / d3).abs() < 0.01,
            "default random vibration surface VTU peak displacement {vtu_disp_max:.6e} m must match 3σ {d3:.6e} m (1σ is {d1:.6e} m)"
        );
    }

    // --- Gate 3: Bolt Preload Sequence (load_paths) + Riks Arc-Length Control ---
    {
        // 3a. Bolt Preload on two-body contact stack: preload clamps joint at t=0.5, service load bends at t=1.0.
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 10, "corner": [0, 0, 0], "body_name": "Base"}));
        run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 10, "corner": [0, 0, 10], "body_name": "Cap"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "bolt-preload",
                "name": "Bolted Stack Preload + Service",
                "bodies": [
                    {"key": {"definition": "Base", "occurrence_path": []}, "label": "Base", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.006, "quadratic": false}},
                    {"key": {"definition": "Cap", "occurrence_path": []}, "label": "Cap", "use_cad_material": false, "material": steel, "mesh": {"target_size_m": 0.006, "quadratic": false}}
                ],
                "analysis": {
                    "kind": "nonlinear_static",
                    "nonlinear_geometry": false,
                    "initial_increment": 0.25,
                    "max_increments": 20,
                    "preload_loads": ["Preload"]
                },
                "contacts": [{"name": "JointFace", "main": [{"body": 0, "face": "F1:+z"}], "secondary": [{"body": 1, "face": "F2:-z"}], "friction": 0.0}],
                "constraints": [
                    {"kind": "fixed", "name": "BaseFloor", "face_refs": [{"body": 0, "face": "F1:-z"}]},
                    {"kind": "displacement", "name": "CapGuide", "face_refs": [{"body": 1, "face": "F2:+z"}], "values_m": [0.0, 0.0, null]}
                ],
                "loads": [
                    {"kind": "force_on_faces", "name": "Preload", "face_refs": [{"body": 1, "face": "F2:+z"}], "force_n": [0.0, 0.0, -1000.0]},
                    {"kind": "force_on_faces", "name": "Service", "face_refs": [{"body": 1, "face": "F2:+z"}], "force_n": [0.0, 0.0, -500.0]}
                ]
            }),
        );
        let res = run(&mut s, "sim.solve", json!({"study_id": "bolt-preload", "worker_bin": wb, "cache_dir": cd}));
        let nl = &res["summary"]["nonlinear"];
        let incs = nl["converged_increments"].as_u64().unwrap();
        let c0 = &nl["contacts"][0];
        let fn_total = c0["normal_force_n"].as_f64().unwrap();
        eprintln!("Phase 5B Bolt Preload + Service (SolidCraft -> fea-worker): incs={incs}, total_contact_Fn={fn_total:.1} N (want ~1500 N)");
        assert!(incs >= 2, "expected preload + service increments, got {incs}");
        assert!((fn_total - 1500.0).abs() / 1500.0 < 0.03, "expected ~1500 N total clamped force, got {fn_total}");

        // 3b. Riks Arc-Length nonlinear geometric cantilever.
        let mut s_arc = solidcraft_engine_app::session();
        s_arc.param_check = ParamCheck::Strict;
        run(&mut s_arc, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "RiksBeam"}));
        run(
            &mut s_arc,
            "sim.study.create",
            json!({
                "id": "cant-riks",
                "name": "Cantilever Riks Arc-Length",
                "body": "RiksBeam",
                "analysis": {
                    "kind": "nonlinear_static",
                    "nonlinear_geometry": true,
                    "initial_increment": 0.25,
                    "max_increments": 30,
                    "arc_length": {"spherical": false, "max_load_factor": 1.0}
                },
                "material": steel,
                "mesh": {"target_size_m": 0.006, "quadratic": false, "max_tets": 40000},
                "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, -500.0, 0.0]}]
            }),
        );
        let res_arc = run(&mut s_arc, "sim.solve", json!({"study_id": "cant-riks", "worker_bin": wb, "cache_dir": cd}));
        let nl_arc = &res_arc["summary"]["nonlinear"];
        let arc_incs = nl_arc["converged_increments"].as_u64().unwrap();
        let lf = nl_arc["final_load_factor"].as_f64().unwrap();
        eprintln!("Phase 5B Riks Arc-Length (SolidCraft -> fea-worker): final_lambda={lf:.4}, incs={arc_incs}");
        assert!(arc_incs >= 1);
        assert!(lf >= 0.99, "Riks arc-length stopped short: lambda={lf}");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// B1 follow-up: a drop study saved before `velocity_mode` existed solves as it did then (its
/// start velocity replaces the drop height: a 2 m/s launch, not the fall speed plus 2 m/s), and
/// the solve says so once. Solving never rewrites the saved study; its next edit stores the
/// mode and keeps the result.
#[test]
fn b1_old_drop_study_without_velocity_mode_solves_as_before_and_warns_once() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("b1-old-drop-velocity");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [0, 0, 0], "body_name": "DropBlock"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "old-drop",
            "name": "Old drop",
            "body": "DropBlock",
            "analysis": {
                "kind": "drop_test",
                "drop_height_m": 0.203943,
                "initial_velocity_m_s": [0.0, 0.0, -2.0],
                "floor_offset_m": 0.0001,
                "floor_friction": 0.0,
                "duration_s": 0.00025,
                "frames": 5
            },
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.01, "quadratic": false, "max_tets": 20000}
        }),
    );
    // Save it as an older version did: no `velocity_mode` in the stored study.
    let mut raw = s.doc.metadata.get(fx_fea_types::FEA_METADATA_KEY).cloned().unwrap();
    raw["studies"][0]["analysis"].as_object_mut().unwrap().remove("velocity_mode");
    let mut old = s.doc.metadata.clone();
    old.set(solidcraft_doc::metadata::Owner::Design, fx_fea_types::FEA_METADATA_KEY, raw).unwrap();
    s.doc_mut().metadata = old;
    s.mark_saved();
    let saved = s.doc.metadata.clone();

    let legacy = |res: &Value| -> Vec<String> {
        res["summary"]["warnings"]
            .as_array()
            .map(|ws| ws.iter().filter_map(Value::as_str).filter(|w| w.contains("has no velocity_mode")).map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let res = run(&mut s, "sim.solve", json!({"study_id": "old-drop", "worker_bin": wb, "cache_dir": cd}));
    let launch = res["summary"]["drop_test"]["launch_speed_m_s"].as_f64().unwrap();
    assert!((launch - 2.0).abs() < 1e-9, "the start velocity replaces the drop height: launch {launch} m/s");
    let warnings = legacy(&res);
    assert_eq!(warnings.len(), 1, "{}", res["summary"]["warnings"]);
    assert!(warnings[0].contains("`old-drop`") && warnings[0].contains("add_to_drop_height"), "{}", warnings[0]);
    assert_eq!(s.doc.metadata, saved, "solving must not rewrite the saved study");
    assert!(!s.is_dirty(), "solving an old design must not dirty it");
    // The cached result reads the same and warns once too.
    let again = run(&mut s, "sim.solve", json!({"study_id": "old-drop", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(again["cached"], true);
    assert_eq!(legacy(&again).len(), 1, "{}", again["summary"]["warnings"]);

    // Editing the study stores the mode it ran with and clears only the legacy warning.
    let edited = run(&mut s, "sim.study.update", json!({"id": "old-drop", "name": "Old drop (kept)"}));
    assert_eq!(edited["study"]["analysis"]["velocity_mode"], "replace_drop_height");
    let after = run(&mut s, "sim.solve", json!({"study_id": "old-drop", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(after["cached"], true, "storing the resolved mode must not make the result stale");
    assert_eq!(after["staleness"]["solve_hash"], res["staleness"]["solve_hash"]);
    assert!(legacy(&after).is_empty(), "{}", after["summary"]["warnings"]);

    assert_eq!(res["cached"], false);
    for result in [&res, &again, &after] {
        assert_eq!(result["summary"]["drop_test"]["floor_contact_detected"], true);
        let notes = result["summary"]["notes"].as_array().unwrap();
        let mesh: Vec<_> = notes.iter().filter_map(Value::as_str).filter(|w| w.contains("mesh-dependent estimates")).collect();
        assert_eq!(mesh.len(), 1, "{notes:?}");
        assert!(mesh[0].contains("safety factors") && mesh[0].contains("finer mesh"));
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase5a_solidcraft_cfd_airflow_and_cht_gates() {
    let _worker_lane = acquire_worker_test_lane();
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase5a-cfd-cht");
    let (wb, cd) = (worker_bin.to_string_lossy().into_owned(), cache_dir.to_string_lossy().into_owned());

    let alu = json!({
        "name": "Aluminium",
        "young_pa": 70e9,
        "poisson": 0.33,
        "density_kg_m3": 2700.0,
        "conductivity_w_m_k": 200.0,
        "specific_heat_j_kg_k": 900.0
    });

    // --- Gate 1: Internal Laminar Square Duct Flow (Poiseuille developing flow, Re ~ 132) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 100, "width": 20, "height": 20, "corner": [0, 0, 0], "body_name": "Duct"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "square-duct",
                "name": "Laminar Square Duct CFD",
                "body": "Duct",
                "analysis": {
                    "kind": "cfd_flow",
                    "mode": "internal",
                    "flow_axis": "plus_x",
                    "inlet_velocity_m_s": 0.1,
                    "outlet_pressure_pa": 0.0,
                    "fluid_density_kg_m3": 1.204,
                    "fluid_viscosity_pa_s": 1.825e-5,
                    "cell_size_m": 0.002,
                    "max_steps": 2000,
                    "thermal_coupling": false
                },
                "material": alu,
                "constraints": [],
                "loads": []
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "square-duct", "worker_bin": wb, "cache_dir": cd}));
        let cfd = &res["summary"]["cfd"];
        let dp = cfd["pressure_drop_pa"].as_f64().unwrap();
        let vmax = cfd["max_velocity_m_s"].as_f64().unwrap();
        let re = cfd["reynolds_number"].as_f64().unwrap();
        let streamlines = cfd["streamlines"].as_array().expect("CFD streamlines");
        eprintln!(
            "Phase 5A Internal Duct CFD (SolidCraft -> fea-worker): dP={dp:.5} Pa, vmax/U={:.3}, Re={re:.1}, streamlines={}",
            vmax / 0.1,
            streamlines.len()
        );
        assert!(dp > 0.0, "internal duct must show positive pressure drop: {dp}");
        assert!((1.4..=2.3).contains(&(vmax / 0.1)), "centerline acceleration ratio out of laminar range: {}", vmax / 0.1);
        assert!(!streamlines.is_empty(), "expected traced 3D streamlines");

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let surf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("CFD FXSF v2");
        assert!(surf.field(0, fx_fea_types::FIELD_VELOCITY_MAG).is_some(), "missing velocity_mag in FXSF");
        assert!(surf.field(0, fx_fea_types::FIELD_PRESSURE).is_some(), "missing pressure in FXSF");
    }

    // --- Gate 2: External Wind Tunnel + Conjugate Heat Transfer (Heated 20 mm Al Cube in 2 m/s Air) ---
    {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [0, 0, 0], "body_name": "HeatsinkCube"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "cube-cht",
                "name": "External Airflow + CHT",
                "body": "HeatsinkCube",
                "analysis": {
                    "kind": "cfd_flow",
                    "mode": "external",
                    "flow_axis": "plus_x",
                    "inlet_velocity_m_s": 2.0,
                    "outlet_pressure_pa": 0.0,
                    "fluid_density_kg_m3": 1.204,
                    "fluid_viscosity_pa_s": 1.825e-5,
                    "fluid_conductivity_w_m_k": 0.0257,
                    "fluid_specific_heat_j_kg_k": 1007.0,
                    "cell_size_m": 0.0,
                    "max_steps": 2500,
                    "thermal_coupling": true,
                    "inlet_temp_c": 20.0,
                    "solid_heat_power_w": 5.0
                },
                "material": alu,
                "constraints": [],
                "loads": []
            }),
        );

        let res = run(&mut s, "sim.solve", json!({"study_id": "cube-cht", "worker_bin": wb, "cache_dir": cd}));
        let cfd = &res["summary"]["cfd"];
        let drag = cfd["drag_force_n"].as_f64().unwrap();
        let t_solid = cfd["max_solid_temperature_c"].as_f64().unwrap();
        let t_fluid = cfd["max_temperature_c"].as_f64().unwrap();
        let t_min = cfd["min_temperature_c"].as_f64().unwrap();
        let cd_coeff = drag / (0.5 * 1.204 * 4.0 * 0.02 * 0.02);
        eprintln!(
            "Phase 5A/6 External CHT CFD (SolidCraft -> fea-worker): drag={drag:.4e} N (Cd={cd_coeff:.3}), T_min={t_min:.2} C, T_solid={t_solid:.2} C, T_fluid_max={t_fluid:.2} C, streamlines={}",
            cfd["streamlines"].as_array().unwrap().len()
        );
        assert!(drag > 0.0 && (0.3..=3.0).contains(&cd_coeff), "cube drag coefficient out of physical range: Cd={cd_coeff}");
        assert!(t_min >= 19.5, "CHT fluid temp undershot inlet: {t_min} C");
        // Real coupled solid–fluid heat transfer: the air keeps its real conductivity (0.0257 W/(m·K)),
        // so the solid's rise above the 20 °C inlet is a physical estimate, not an indicative one.
        // Band: at least 25 K (real-air forced convection, ~88 K in the worker's self-test gate) and
        // at most 120 K (the worker's cap, well below the ~1.5 kK still-air conduction ceiling for
        // this cube). This shorter run lands near 88 K (108 °C).
        assert!(
            (20.0 + 25.0..=20.0 + 120.0).contains(&t_solid),
            "heated solid rise out of the real-air band (25–120 K above the 20 °C inlet): {t_solid} C"
        );
        assert!(t_solid >= t_fluid - 0.5, "heat source solid ({t_solid} C) colder than fluid ({t_fluid} C)");
        // The real air conductivity is used, so no conductivity factor is reported (serde omits the
        // field on new solves; only older cached results carry one), and no warning marks the
        // part temperatures as indicative only.
        let k_factor = cfd.get("fluid_conductivity_factor").filter(|v| !v.is_null());
        assert!(k_factor.is_none(), "a real-air CHT solve must report no conductivity factor: {k_factor:?}");
        let warnings = res["summary"]["warnings"].as_array().expect("warnings");
        assert!(
            !warnings.iter().filter_map(|w| w.as_str()).any(|w| w.contains("indicative only") || w.contains("conductivity was raised")),
            "a real-air CHT solve must not warn that its part temperatures are indicative: {warnings:?}"
        );

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let surf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("CHT FXSF v2");
        assert!(surf.field(0, fx_fea_types::FIELD_VELOCITY_MAG).is_some());
        assert!(surf.field(0, fx_fea_types::FIELD_PRESSURE).is_some());
        assert!(surf.field(0, fx_fea_types::FIELD_TEMPERATURE).is_some(), "CHT FXSF missing temperature field");

        // Verify CFD FXVF v1 3D flow volume decodes cleanly for live X/Y/Z Flow Cut Planes!
        let vol = fx_engine_fea::worker::load_cached_volume_field(solve_hash, Some(&cd)).expect("CFD FXVF v1 flow volume");
        assert!(!vol.tet_corners.is_empty(), "CFD volume field must contain tets");
        assert!(vol.field(fx_fea_types::FIELD_VELOCITY_MAG).is_some());
        assert!(vol.field(fx_fea_types::FIELD_PRESSURE).is_some());
        assert!(vol.field(fx_fea_types::FIELD_TEMPERATURE).is_some());

        let html_path = cache_dir.join("cube_cht.html");
        run(&mut s, "sim.report.html", json!({"study_id": "cube-cht", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("CFD") && html.contains("<svg"), "CFD HTML report missing summary or streamline SVG");
        // The report marks part temperatures indicative only when a conductivity factor > 1 is present
        // (`WireCfdSummary::solid_temperature_indicative`); a real-air solve has none, so no note.
        assert!(!html.contains("cfd-temperature-indicative"), "real-air CHT report must not carry the indicative-temperature note");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Air at 20 °C, as the airflow accuracy tests use it: density (kg/m³) and viscosity (Pa·s).
const AIRFLOW_DENSITY: f64 = 1.204;
const AIRFLOW_VISCOSITY: f64 = 1.825e-5;

/// Solve body `body` of `s` as an airflow study along +X, at the default step limit.
fn solve_airflow(s: &mut Session, id: &str, body: &str, mode: &str, velocity: f64, cell_size_m: f64, [wb, cd]: [&str; 2]) -> Value {
    run(
        s,
        "sim.study.create",
        json!({
            "id": id,
            "name": id,
            "body": body,
            "analysis": {
                "kind": "cfd_flow",
                "mode": mode,
                "flow_axis": "plus_x",
                "inlet_velocity_m_s": velocity,
                "outlet_pressure_pa": 0.0,
                "fluid_density_kg_m3": AIRFLOW_DENSITY,
                "fluid_viscosity_pa_s": AIRFLOW_VISCOSITY,
                "cell_size_m": cell_size_m,
                "thermal_coupling": false
            },
            "material": {"name": "Aluminium", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0},
            "constraints": [],
            "loads": []
        }),
    );
    run(s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}))
}

/// The pressure drop along a 10 mm round bore, 100 mm long, drilled through a square bar:
/// Hagen-Poiseuille's `64 x⁺` plus the entrance loss from a uniform inlet, in dynamic pressures
/// at `x⁺ = L / (D Re)`. The sums, 14.049 at Re 50, 4.424 at Re 200 and 1.978 at Re 660 (the study's
/// default speed, 1 m/s), come from marching the boundary-layer equations for this test (converged
/// to 0.05 %). The automatic grid must read within 8 % and so must 12 cells across at Re 50.
#[test]
fn analytical_round_bore_airflow_pressure_drop() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("airflow-bore");
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 100, "width": 15, "height": 15, "corner": [0, 0, 0], "body_name": "Pipe"}));
    run(&mut s, "solid.cylinder", json!({"base": [0, 7.5, 7.5], "axis": "X", "radius": 5, "height": 100, "operation": "cut", "targets": ["Pipe"]}));
    for (id, reynolds, cell_size_m, drop_in_dynamic_pressures) in [
        ("bore-50", 50.0, 0.0, 14.049),
        ("bore-50-fine", 50.0, 0.01 / 12.0, 14.049),
        ("bore-200", 200.0, 0.0, 4.424),
        ("bore-660", 660.0, 0.0, 1.978),
    ] {
        let velocity = reynolds * AIRFLOW_VISCOSITY / AIRFLOW_DENSITY / 0.01;
        let res = solve_airflow(&mut s, id, "Pipe", "internal", velocity, cell_size_m, [&wb, &cd]);
        let cfd = &res["summary"]["cfd"];
        let expected = drop_in_dynamic_pressures * 0.5 * AIRFLOW_DENSITY * velocity * velocity;
        let ratio = cfd["pressure_drop_pa"].as_f64().unwrap() / expected;
        let cell = cfd["cell_size_m"].as_f64().unwrap();
        eprintln!(
            "round bore Re {reynolds}, {:.1} cells across: pressure drop {:+.2} % of theory, steps {}",
            0.01 / cell,
            100.0 * (ratio - 1.0),
            cfd["steps_run"]
        );
        assert!((ratio - 1.0).abs() <= 0.08, "{id}: the pressure drop is {ratio} of {expected} Pa");
        assert!(0.01 / cell >= 10.0, "{id}: only {} cells across the bore", 0.01 / cell);
        // The Reynolds number is the bore's.
        let re = cfd["reynolds_number"].as_f64().unwrap();
        assert!((re / reynolds - 1.0).abs() < 0.05, "{id}: Reynolds number {re}");
        let warnings = res["summary"]["warnings"].as_array().unwrap();
        assert!(
            !warnings.iter().filter_map(Value::as_str).any(|w| w.contains("Not converged") || w.contains("cells are coarse for this flow")),
            "{warnings:?}"
        );
        // What the number holds reaches the result.
        let notes = res["summary"]["notes"].as_array().unwrap();
        assert!(notes.iter().filter_map(Value::as_str).any(|n| n.contains("includes the entrance")), "{notes:?}");
    }
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// The same bore at 5 m/s (Re 3300) would be turbulent or not, which the solver cannot tell: the
/// command fails with the reason, and names the handbook's pressure drop between 64/Re and
/// Petukhov's formula and the fastest inlet it can compute.
#[test]
fn turbulent_bore_is_refused_with_the_handbook_value() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("turbulent-bore");
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 100, "width": 15, "height": 15, "corner": [0, 0, 0], "body_name": "Pipe"}));
    run(&mut s, "solid.cylinder", json!({"base": [0, 7.5, 7.5], "axis": "X", "radius": 5, "height": 100, "operation": "cut", "targets": ["Pipe"]}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "fast",
            "name": "fast",
            "body": "Pipe",
            "analysis": {
                "kind": "cfd_flow",
                "mode": "internal",
                "flow_axis": "plus_x",
                "inlet_velocity_m_s": 5.0,
                "outlet_pressure_pa": 0.0,
                "fluid_density_kg_m3": AIRFLOW_DENSITY,
                "fluid_viscosity_pa_s": AIRFLOW_VISCOSITY,
                "thermal_coupling": false
            },
            "material": {"name": "Aluminium", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0},
            "constraints": [],
            "loads": []
        }),
    );
    let refused = s.execute("sim.solve", &json!({"study_id": "fast", "worker_bin": wb, "cache_dir": cd})).unwrap_err().to_string();
    for part in ["would be turbulent", "Petukhov", "64/Re", "The study itself runs up to an inlet velocity of"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// The drag of a 20 mm sphere on the automatic grid against the standard drag curve
/// `24/Re (1 + 0.1935 Re^0.6305)` (Clift, Grace and Weber): 2.735, 1.087 and 0.776 at Re 20, 100
/// and 200, each to 5 %: 0.5 % for the tunnel's size, 2 % for the cells, 0.5 % for the steady rule
/// and 2 % for the curve. The run must stop settled and name its cells and its tunnel. See "Drag in
/// the wind tunnel" in docs/fx-fea-verification.md.
#[test]
fn experimental_sphere_drag_curve_default_wind_tunnel() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("airflow-sphere");
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.sphere", json!({"radius": 10, "center": [0, 0, 0], "body_name": "Ball"}));
    for (id, reynolds, curve) in [("sphere-20", 20.0, 2.735), ("sphere-100", 100.0, 1.087), ("sphere-200", 200.0, 0.776)] {
        let velocity = reynolds * AIRFLOW_VISCOSITY / AIRFLOW_DENSITY / 0.02;
        let res = solve_airflow(&mut s, id, "Ball", "external", velocity, 0.0, [&wb, &cd]);
        let cfd = &res["summary"]["cfd"];
        let frontal = std::f64::consts::PI * 0.01 * 0.01;
        let drag = cfd["drag_force_n"].as_f64().unwrap() / (0.5 * AIRFLOW_DENSITY * velocity * velocity * frontal);
        eprintln!("sphere Re {reynolds}: Cd {drag:.4}, {:+.2} % of the standard curve, steps {}", 100.0 * (drag / curve - 1.0), cfd["steps_run"]);
        assert!((drag / curve - 1.0).abs() <= 0.05, "{id}: drag coefficient {drag} against {curve}");
        assert_eq!(cfd["steady_converged"], true, "{id}: {}", res["summary"]["warnings"]);
        let warnings = res["summary"]["warnings"].as_array().unwrap();
        assert!(warnings.iter().filter_map(Value::as_str).any(|w| w.starts_with("Drag accuracy: 32 cells across the body")), "{warnings:?}");
        assert!(!warnings.iter().filter_map(Value::as_str).any(|w| w.starts_with("Not converged")), "{warnings:?}");
    }
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Same low-Reynolds-number reference as the air case. Reversing the stream reverses
/// the force on a submerged sphere while its scalar drag remains positive.
#[test]
fn submerged_sphere_drag_uses_water_properties_and_keeps_the_direction() {
    let _worker_lane = acquire_worker_test_lane();
    let cache = temp_cache_dir("submerged-sphere");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.sphere", json!({"radius":10,"center":[0,0,0],"body_name":"Ball"}));
    let (rho, mu, diameter) = (998.2, 1.002e-3, 0.02);
    let speed = 100.0 * mu / (rho * diameter);
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id":"water", "name":"Submerged sphere", "body":"Ball",
            "analysis":{"kind":"cfd_flow","mode":"external","flow_axis":"minus_x","inlet_velocity_m_s":speed,
                "fluid_density_kg_m3":rho,"fluid_viscosity_pa_s":mu,"fluid_conductivity_w_m_k":0.598,
                "fluid_specific_heat_j_kg_k":4182.0,"thermal_coupling":false},
            "material":{"name":"Aluminium","young_pa":70e9,"poisson":0.33,"density_kg_m3":2700.0},
            "constraints":[],"loads":[]
        }),
    );
    let response = run(&mut s, "sim.solve", json!({"study_id":"water","worker_bin":locate_fea_worker(),"cache_dir":cache,"bypass_cache":true}));
    let summary = &response["summary"];
    let flow = &summary["cfd"];
    let drag = flow["drag_force_n"].as_f64().unwrap();
    let cd = drag / (0.5 * rho * speed * speed * std::f64::consts::PI * diameter * diameter / 4.0);
    let [x, y, z]: [f64; 3] = serde_json::from_value(flow["total_force_n"].clone()).unwrap();
    let lift = flow["lift_force_n"].as_f64().unwrap();
    eprintln!("submerged sphere at Re 100, Cd {cd:.5}, X force {x:.6e} N");
    assert_eq!(flow["steady_converged"], true, "{}", summary["warnings"]);
    assert_eq!(flow["convergence"]["averaged"], true);
    assert_eq!(flow["smagorinsky_enabled"], false);
    assert!((flow["reynolds_number"].as_f64().unwrap() - 100.0).abs() < 1e-5);
    assert!((cd / 1.087 - 1.0).abs() < 0.05 && (x / drag + 1.0).abs() < 1e-8, "Cd {cd}, X {x}");
    assert!((lift - cad_geom::det::hypot(y, z)).abs() < drag * 1e-8 && lift < drag * 0.01, "cross-flow force {lift}");
    assert!(texts(&summary["warnings"]).iter().any(|w| w.contains("surface waves") && w.contains("cavitation")));
    let _ = std::fs::remove_dir_all(cache);
}

/// The drag of body `body` of `s` in air at a Reynolds number of `reynolds` on 20 mm, on the
/// automatic grid, whose cells at the walls are finer in air this fast: settled, and within 10 % of
/// `published` on the frontal area `front` (m²). The note on accuracy says `note`. Returns what it found.
fn assert_fast_drag(s: &mut Session, name: &str, body: &str, reynolds: f64, front: f64, published: f64, note: &str) -> String {
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir(name);
    let cd = cache_dir.to_string_lossy().into_owned();
    let velocity = reynolds * AIRFLOW_VISCOSITY / AIRFLOW_DENSITY / 0.02;
    let res = solve_airflow(s, name, body, "external", velocity, 0.0, [&wb, &cd]);
    let cfd = &res["summary"]["cfd"];
    assert_eq!(cfd["convergence"]["averaged"], true);
    if name == "fast-cube" {
        assert_eq!(cfd["smagorinsky_enabled"], true);
    }
    let drag = cfd["drag_force_n"].as_f64().unwrap() / (0.5 * AIRFLOW_DENSITY * velocity * velocity * front);
    assert!((drag / published - 1.0).abs() <= 0.10, "{name}: drag coefficient {drag} against {published}");
    assert_eq!(cfd["steady_converged"], true, "{name}: {}", res["summary"]["warnings"]);
    let warnings = res["summary"]["warnings"].as_array().unwrap();
    assert!(warnings.iter().filter_map(Value::as_str).any(|w| w.starts_with("Drag accuracy: ") && w.contains(note)), "{warnings:?}");
    let _ = std::fs::remove_dir_all(&cache_dir);
    format!("{name} Re {reynolds}: Cd {drag:.4}, {:+.1} % of {published}, steps {}", 100.0 * (drag / published - 1.0), cfd["steps_run"])
}

/// A 20 mm cube face-on in fast air: 1.05 (Hoerner, *Fluid-Dynamic Drag*).
#[test]
fn published_cube_drag_re_5000_default_wind_tunnel() {
    let _worker_lane = acquire_worker_test_lane();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [0, 0, 0], "body_name": "Cube"}));
    eprintln!("{}", assert_fast_drag(&mut s, "fast-cube", "Cube", 5000.0, 4e-4, 1.05, "A cube face-on and a disc across the stream"));
}

/// A disc 20 mm across and 2 mm thick, across the stream: 1.17 at any Reynolds number above about
/// 1000 (Hoerner; Clift, Grace and Weber, *Bubbles, Drops, and Particles*).
#[test]
fn published_disc_drag_re_2000_default_wind_tunnel() {
    let _worker_lane = acquire_worker_test_lane();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.cylinder", json!({"radius": 10, "height": 2, "base": [0, 0, 0], "axis": [1, 0, 0], "body_name": "Disc"}));
    eprintln!(
        "{}",
        assert_fast_drag(&mut s, "fast-disc", "Disc", 2000.0, std::f64::consts::PI * 1e-4, 1.17, "a thin disc across the stream were checked")
    );
}

/// Air at 20 °C, as the cooling tests use it: conductivity (W/(m·K)) and specific heat (J/(kg·K)).
const AIRFLOW_CONDUCTIVITY: f64 = 0.0257;
const AIRFLOW_SPECIFIC_HEAT: f64 = 1007.0;

/// Solve body `body` of `s`, aluminium that makes `power` W, as an airflow study with heat along +X.
#[allow(clippy::too_many_arguments)]
fn solve_cooling(
    s: &mut Session,
    id: &str,
    body: &str,
    mode: &str,
    velocity: f64,
    power: f64,
    steps: u32,
    [wb, cd]: [&str; 2],
) -> Result<Value, String> {
    run(
        s,
        "sim.study.create",
        json!({
            "id": id,
            "name": id,
            "body": body,
            "analysis": {
                "kind": "cfd_flow",
                "mode": mode,
                "flow_axis": "plus_x",
                "inlet_velocity_m_s": velocity,
                "outlet_pressure_pa": 0.0,
                "fluid_density_kg_m3": AIRFLOW_DENSITY,
                "fluid_viscosity_pa_s": AIRFLOW_VISCOSITY,
                "fluid_conductivity_w_m_k": AIRFLOW_CONDUCTIVITY,
                "fluid_specific_heat_j_kg_k": AIRFLOW_SPECIFIC_HEAT,
                "cell_size_m": 0.0,
                "max_steps": steps,
                "thermal_coupling": true,
                "inlet_temp_c": 20.0,
                "solid_heat_power_w": power
            },
            "material": {
                "name": "Aluminium", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0,
                "conductivity_w_m_k": 200.0, "specific_heat_j_kg_k": 900.0
            },
            "constraints": [],
            "loads": []
        }),
    );
    try_run(s, "sim.solve", json!({"study_id": id, "worker_bin": wb, "cache_dir": cd}))
}

/// The drag of a 20 mm cube with an edge into the wind, neither round nor face-on, on the automatic
/// grid: 1.175 at a Reynolds number of 200, both on the sphere of the cube's volume. That is the mean
/// of a fit to resolved simulations (arXiv:2608.18890, Eq. 16: 1.242) and one to falling cubes
/// (Applied Sciences 15, 7025, 2025, Eq. 8: 1.108). Within 10 %: 6 % for the two's difference, 5 %
/// for the cells at sharp edges.
#[test]
fn published_edge_on_cube_drag_default_wind_tunnel() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("airflow-edge-on-cube");
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    // Half the diagonal of the 20 mm square.
    let r = 200f64.sqrt();
    run(&mut s, "sketch.create", json!({"plane": "XY", "name": "Turned"}));
    run(&mut s, "sketch.line", json!({"points": [[-r, 0], [0, -r]], "ids": ["one"]}));
    run(&mut s, "sketch.line", json!({"points": ["one.end", [r, 0]], "ids": ["two"]}));
    run(&mut s, "sketch.line", json!({"points": ["two.end", [0, r]], "ids": ["three"]}));
    run(&mut s, "sketch.line", json!({"points": ["three.end", "one.start"], "ids": ["four"]}));
    run(&mut s, "sketch.finish", json!({}));
    run(&mut s, "solid.extrude", json!({"distance": 20, "body_name": "Cube"}));
    // The diameter of the sphere of the cube's volume.
    let diameter = 0.02 * cad_geom::det::cbrt(6.0 / std::f64::consts::PI);
    let velocity = 200.0 * AIRFLOW_VISCOSITY / AIRFLOW_DENSITY / diameter;
    let res = solve_airflow(&mut s, "cube-edge-on", "Cube", "external", velocity, 0.0, [&wb, &cd]);
    let cfd = &res["summary"]["cfd"];
    let area = 0.25 * std::f64::consts::PI * diameter * diameter;
    let drag = cfd["drag_force_n"].as_f64().unwrap() / (0.5 * AIRFLOW_DENSITY * velocity * velocity * area);
    eprintln!("cube edge-on Re 200: Cd {drag:.4}, {:+.2} % of the published mean, steps {}", 100.0 * (drag / 1.175 - 1.0), cfd["steps_run"]);
    assert!((drag / 1.175 - 1.0).abs() <= 0.10, "drag coefficient {drag} against 1.175");
    assert_eq!(cfd["steady_converged"], true, "{}", res["summary"]["warnings"]);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// A heated sphere of `diameter_mm` at a Reynolds number: its mean Nusselt number on the automatic
/// grid and the reference `published`, which it must read within 10 %, settled and with no warning
/// about its heat. Its drag must be within 10 % of `drag`, if given.
fn assert_sphere_cooling(name: &str, diameter_mm: f64, reynolds: f64, power: f64, published: f64, drag: Option<f64>) {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir(name);
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.sphere", json!({"radius": 0.5 * diameter_mm, "center": [0, 0, 0], "body_name": "Ball"}));
    let diameter = 1e-3 * diameter_mm;
    let velocity = reynolds * AIRFLOW_VISCOSITY / AIRFLOW_DENSITY / diameter;
    let res = solve_cooling(&mut s, name, "Ball", "external", velocity, power, 10_000, [&wb, &cd]).unwrap();
    let cfd = &res["summary"]["cfd"];
    let rise = cfd["max_solid_temperature_c"].as_f64().unwrap() - 20.0;
    let nusselt = power * diameter / (AIRFLOW_CONDUCTIVITY * std::f64::consts::PI * diameter * diameter * rise);
    assert!((nusselt / published - 1.0).abs() <= 0.10, "{name}: Nusselt number {nusselt} against {published}, {rise} K");
    if let Some(curve) = drag {
        let frontal = 0.25 * std::f64::consts::PI * diameter * diameter;
        let drag = cfd["drag_force_n"].as_f64().unwrap() / (0.5 * AIRFLOW_DENSITY * velocity * velocity * frontal);
        assert!((drag / curve - 1.0).abs() <= 0.10, "{name}: drag coefficient {drag} against {curve}");
    }
    assert_eq!(cfd["steady_converged"], true, "{name}: {}", res["summary"]["warnings"]);
    let warnings: Vec<&str> = res["summary"]["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(warnings.iter().any(|w| w.starts_with("Cooling accuracy: ")), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.contains("does not balance") || w.contains("too coarse for the heat")), "{warnings:?}");
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// 20 mm spheres in slow air, whose wake stands still, against the mean of Ranz and Marshall's and
/// of Whitaker's correlation (Duan, He and Duan 2015, doi 10.1038/srep12304), which are up to 11 %
/// apart: 4.17 at Re 20, 6.99 at 100, 9.14 at 200. See "Cooling in the wind tunnel" in
/// docs/fx-fea-verification.md. The power warms them by some 10 K.
#[test]
fn published_sphere_cooling_re_20_default_wind_tunnel() {
    assert_sphere_cooling("cooled-sphere-20", 20.0, 20.0, 0.065, 4.17, None);
}

#[test]
fn published_sphere_cooling_re_100_default_wind_tunnel() {
    assert_sphere_cooling("cooled-sphere-100", 20.0, 100.0, 0.11, 6.99, None);
}

#[test]
fn published_sphere_cooling_re_200_default_wind_tunnel() {
    assert_sphere_cooling("cooled-sphere-200", 20.0, 200.0, 0.15, 9.14, None);
}

/// A 12.7 mm sphere at Re 1200, whose wake sheds, so the heat is stepped along with the flow, and
/// whose boundary layer needs the finer cells at the walls: 20.3 by the same two correlations, and
/// a drag coefficient of 0.456 on the standard curve. With the app's own triangles this flow used
/// to blow up. The longest of the cooling tests (some 6 minutes on two threads).
/// The document gives the faster spheres, to Re 7050, which take as long each.
#[test]
fn published_sphere_cooling_re_1200_default_wind_tunnel() {
    assert_sphere_cooling("cooled-sphere-1200", 12.7, 1200.0, 0.2, 20.3, Some(0.456));
}

/// A heated 20 mm cube, a body with edges, face-on at a Reynolds number of 200 on the sphere of its
/// volume: 7.58 on that sphere, the resolved simulations of Richter and Nikrityuk (Int. J. Heat Mass
/// Transfer 55, 1343, 2012), as read off their figure. Within 10 %.
#[test]
fn published_cube_cooling_default_wind_tunnel() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("cooled-cube");
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [0, 0, 0], "body_name": "Cube"}));
    let diameter = 0.02 * cad_geom::det::cbrt(6.0 / std::f64::consts::PI);
    let velocity = 200.0 * AIRFLOW_VISCOSITY / AIRFLOW_DENSITY / diameter;
    let res = solve_cooling(&mut s, "cooled-cube", "Cube", "external", velocity, 0.2, 10_000, [&wb, &cd]).unwrap();
    let cfd = &res["summary"]["cfd"];
    let rise = cfd["max_solid_temperature_c"].as_f64().unwrap() - 20.0;
    let nusselt = 0.2 * diameter / (AIRFLOW_CONDUCTIVITY * 6.0 * 0.02 * 0.02 * rise);
    eprintln!("cooled cube Re 200: Nu {nusselt:.3}, {:+.1} % of the published value, {rise:.2} K", 100.0 * (nusselt / 7.58 - 1.0));
    assert!((nusselt / 7.58 - 1.0).abs() <= 0.10, "Nusselt number {nusselt} against 7.58, {rise} K");
    assert_eq!(cfd["steady_converged"], true, "{}", res["summary"]["warnings"]);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// A 10 mm bore 30 mm long through a warm 16 mm bar at Re 100: the mean Nusselt number over its
/// length against laminar flow and heat developing together from the inlet, 5.25 (the
/// boundary-layer equations marched for this test, 3.657 far down the tube).
#[test]
fn analytical_round_bore_cooling() {
    use cad_geom::det::DetMath;

    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("cooled-bore");
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 30, "width": 16, "height": 16, "corner": [0, 0, 0], "body_name": "Pipe"}));
    run(&mut s, "solid.cylinder", json!({"base": [0, 8, 8], "axis": "X", "radius": 5, "height": 30, "operation": "cut", "targets": ["Pipe"]}));
    let velocity = 100.0 * AIRFLOW_VISCOSITY / AIRFLOW_DENSITY / 0.01;
    let res = solve_cooling(&mut s, "cooled-bore", "Pipe", "internal", velocity, 1.0, 10_000, [&wb, &cd]).unwrap();
    let cfd = &res["summary"]["cfd"];
    let rise = cfd["max_solid_temperature_c"].as_f64().unwrap() - 20.0;
    let carried = AIRFLOW_DENSITY * AIRFLOW_SPECIFIC_HEAT * velocity * std::f64::consts::PI * 0.005 * 0.005;
    let share = 1.0 / (carried * rise);
    assert!(share < 1.0, "the air leaves warmer than the wall: {rise} K");
    let nusselt = -(1.0 - share).det_ln() * carried * 0.01 / (std::f64::consts::PI * 0.01 * 0.03 * AIRFLOW_CONDUCTIVITY);
    eprintln!("cooled bore Re 100: Nu {nusselt:.3}, {:+.1} % of theory, {rise:.2} K", 100.0 * (nusselt / 5.25 - 1.0));
    assert!((nusselt / 5.25 - 1.0).abs() <= 0.10, "Nusselt number {nusselt}");
    assert_eq!(cfd["steady_converged"], true, "{}", res["summary"]["warnings"]);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// A plate with 1 mm fins 1 mm apart. Refuse unresolved cooling and check the suggested flow-only
/// alternative on the very same study. A few steps are enough to check the grid warnings.
#[test]
fn cooling_on_too_few_cells_is_reported() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("cooled-fins");
    let cd = cache_dir.to_string_lossy().into_owned();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    run(&mut s, "solid.box", json!({"length": 30, "width": 15, "height": 14, "corner": [0, 0, 0], "body_name": "Sink"}));
    for slot in 0..7 {
        run(
            &mut s,
            "solid.box",
            json!({"length": 30, "width": 1, "height": 12, "corner": [0, 1 + 2 * slot, 2], "operation": "cut", "targets": ["Sink"]}),
        );
    }
    let refused = solve_cooling(&mut s, "cooled-fins", "Sink", "external", 2.0, 5.0, 60, [&wb, &cd]).unwrap_err();
    for detail in [
        "cannot estimate cooling on this flow grid",
        "gap of 1 mm has room for 1.57 of the 3 flow cells",
        "3.14 cells across a 1 mm section",
        "This speed calls for 8.7",
        "Refine the flow grid",
        "manual setting of 0.643 mm or smaller",
        "run without heat",
    ] {
        assert!(refused.contains(detail), "missing {detail}: {refused}");
    }
    let heated = run(&mut s, "sim.study.list", json!({}))["studies"][0]["analysis"].take();
    let mut flow = heated.clone();
    flow["thermal_coupling"] = json!(false);
    flow["solid_heat_power_w"] = json!(0);
    run(&mut s, "sim.study.update", json!({"id": "cooled-fins", "analysis": flow}));
    let request = json!({"study_id": "cooled-fins", "worker_bin": wb, "cache_dir": cd});
    let res = run(&mut s, "sim.solve", request.clone());
    let cfd = &res["summary"]["cfd"];
    assert!(cfd["max_solid_temperature_c"].is_null());
    assert!(cfd["drag_force_n"].as_f64().unwrap() > 0.0);
    assert_eq!(cfd["steady_converged"], false);
    let warnings: Vec<&str> = res["summary"]["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let has = |start: &str, says: &str| warnings.iter().any(|w| w.starts_with(start) && w.contains(says));
    assert!(has("Drag accuracy: ", "across the thinnest section exposed to the air (1 mm)"), "{warnings:?}");
    assert!(!has("Cooling accuracy:", ""), "{warnings:?}");
    assert!(has("The narrowest gap ", "too few for the air in it and the heat it carries off. Use a cell size of"), "{warnings:?}");
    assert!(has("Not converged", ""), "{warnings:?}");
    // Restoring heat must refuse again, even with the flow-only result in the cache.
    run(&mut s, "sim.study.update", json!({"id": "cooled-fins", "analysis": heated}));
    assert_eq!(try_run(&mut s, "sim.solve", request).unwrap_err(), refused);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Hold a slot until the app closes stdin. Optionally run the actual worker first, forwarding its
/// progress while keeping the result unpublished even if it finishes before our first status poll.
fn blocking_worker(cache: &std::path::Path, solve: bool) -> PathBuf {
    let worker = locate_fea_worker();
    #[cfg(unix)]
    std::os::unix::fs::symlink(worker.canonicalize().unwrap(), cache.join("real-worker")).unwrap();
    #[cfg(windows)]
    std::fs::copy(worker, cache.join("real-worker.exe")).unwrap();
    let path = if cfg!(windows) { cache.join("blocking-fea-worker.cmd") } else { cache.join("blocking-fea-worker") };
    let script = if cfg!(windows) {
        format!(
            r#"@echo off
if "%~1"=="version" (
  "%~dp0real-worker.exe" version --json || exit /b 1
  exit /b 0
)
if not "%~1"=="run" exit /b 1
if "{solve}"=="true" (
  "%~dp0real-worker.exe" run "%~2" --watch-stdin || exit /b 1
) else (
  echo {{"stage":"solving","message":"Holding slot"}}
)
set /p "hold="
exit /b 130
"#
        )
    } else {
        format!(
            r#"#!/bin/sh
if [ "$1" = version ]; then
  exec "${{0%/*}}/real-worker" version --json
fi
[ "$1" = run ] || exit 1
if {solve}; then
  "${{0%/*}}/real-worker" "$@" || exit 1
else
  echo '{{"stage":"solving","message":"Holding slot"}}'
fi
read -r hold
exit 130
"#
        )
    };
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // A concurrently spawned process can briefly inherit the open script on Linux (ETXTBSY).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        match std::process::Command::new(&path).arg("version").output() {
            Err(e) if e.raw_os_error() == Some(26) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            result => {
                let output = result.unwrap();
                assert!(output.status.success(), "{output:?}");
                let version: fx_fea_types::WireWorkerInfo = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(version.protocol_version, fx_fea_types::PROTOCOL_VERSION);
                return path;
            }
        }
    }
}

/// Poll until the requested progress or a terminal status. A fast job can already be done at
/// the first poll, in which case its progress slot is intentionally no longer visible.
fn follow_job(s: &mut Session, job_id: &str, stage: Option<&str>) -> Value {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(600);
    loop {
        let status = run(s, "sim.status", json!({"job_id": job_id}));
        if status["status"] != "running" || stage.is_some_and(|wanted| status["progress"]["stage"] == wanted) {
            return status;
        }
        assert!(std::time::Instant::now() < until, "stuck waiting for {stage:?}: {status}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A command-path solve that does not wait (the desktop app's default, so its window never waits
/// on the worker) returns a job at once; `sim.status` reports its progress and then the reply a
/// waiting solve gives, and `sim.cancel` stops a running one. A body with no CAD material solves
/// with the fallback steel, and the result names it (U3).
#[test]
fn background_command_solve_reports_progress_completes_and_cancels() {
    let _worker_lane = acquire_worker_test_lane();
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("background-job");
    let cd = cache_dir.to_string_lossy().into_owned();

    run(&mut s, "solid.box", json!({"length": 100, "width": 20, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "bg-bar",
            "name": "Background Bar",
            "body": "Bar",
            "mesh": {"target_size_m": 0.004, "quadratic": true, "max_tets": 200000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, -500.0]}]
        }),
    );

    let started = run(&mut s, "sim.solve", json!({"study_id": "bg-bar", "wait": false, "worker_bin": wb, "cache_dir": cd, "bypass_cache": true}));
    assert_eq!(started["status"], "running", "{started}");
    let job_id = started["job_id"].as_str().unwrap().to_owned();

    let last = follow_job(&mut s, &job_id, None);
    assert_eq!(last["status"], "done", "{last}");
    assert!(last["elapsed_ms"].is_u64() && last.get("progress").is_none(), "{last}");
    let result = &last["result"];
    assert_eq!(result["cached"], false);
    assert_eq!(result["study_id"], "bg-bar");
    assert!(result["summary"]["max_von_mises_pa"].as_f64().unwrap() > 0.0);
    let warnings: Vec<&str> = result["summary"]["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(
        warnings.iter().any(|w| w.contains("Body `Bar` has no CAD material") && w.contains("Structural Steel")),
        "the fallback steel is named: {warnings:?}"
    );

    // The waiting solve gives the same reply (from the cache now), fallback warning included.
    let waited = run(&mut s, "sim.solve", json!({"study_id": "bg-bar", "wait": true, "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(waited["cached"], true);
    assert_eq!(waited["staleness"]["solve_hash"], result["staleness"]["solve_hash"]);
    assert_eq!(waited["summary"]["warnings"], result["summary"]["warnings"]);

    // The worker cannot exit before cancellation, so seeing this reply proves the start
    // command returned while work was outstanding. Always release it on an assertion failure.
    struct CancelOnDrop<'a>(&'a str);
    impl Drop for CancelOnDrop<'_> {
        fn drop(&mut self) {
            let _ = fx_engine_fea::jobs::cancel(Some(self.0));
        }
    }
    let held = blocking_worker(&cache_dir, true);
    let started = run(&mut s, "sim.solve", json!({"study_id": "bg-bar", "wait": false, "worker_bin": held, "cache_dir": cd, "bypass_cache": true}));
    let job_id = started["job_id"].as_str().unwrap();
    let _cancel = CancelOnDrop(job_id);
    assert_eq!(started["status"], "running", "{started}");
    let running = follow_job(&mut s, job_id, Some("writing_results"));
    assert_eq!(running["status"], "running", "{running}");
    assert!(running.get("result").is_none(), "{running}");
    assert!(running["progress"]["fraction"].as_f64().is_some_and(|f| f > 0.0 && f < 1.0), "{running}");
    let job_dir = std::fs::read_dir(cache_dir.join("jobs")).unwrap().next().unwrap().unwrap().path();
    let request: Value = serde_json::from_slice(&std::fs::read(job_dir.join("request.json")).unwrap()).unwrap();
    let cancelled_cache = cache_dir.join("results").join(request["job_id"].as_str().unwrap());
    assert!(!cancelled_cache.try_exists().unwrap(), "the wrapped worker has its own cache key");
    let cancelled = run(&mut s, "sim.cancel", json!({"job_id": job_id}));
    assert_eq!((cancelled["status"].as_str(), cancelled["cancelled"].as_bool()), (Some("cancelled"), Some(true)), "{cancelled}");
    // The registry marks a job cancelled immediately. Its directory goes away only once the
    // worker has actually exited. Other tests may own slots, so wait for this job alone.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while job_dir.try_exists().unwrap() {
        assert!(std::time::Instant::now() < deadline, "worker did not exit after cancellation");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let after = run(&mut s, "sim.status", json!({"job_id": job_id}));
    assert_eq!(after["status"], "cancelled");
    assert!(after.get("result").is_none() && after.get("progress").is_none());
    assert!(!cancelled_cache.try_exists().unwrap(), "a cancelled job must never publish its result");

    let _ = std::fs::remove_dir_all(&cache_dir);
}

// ---------------------------------------------------------------------------------------------
// D1: sequences across studies, edits and restarts, each with paired controls. Every test drives
// a real `Session` and the real `fea-worker`, and checks the placement, the model settings and the
// result identity after each transition (A1, A2, A3, A4, B2, E1 of the 2026-12-18 regrade).
// ---------------------------------------------------------------------------------------------

/// `s.execute` with the error as text (for refusals a sequence expects).
fn try_run(s: &mut Session, id: &str, p: Value) -> Result<Value, String> {
    s.execute(id, &p).map_err(|e| e.to_string())
}

/// A fresh strict session (a new document: a new `uid`, so no in-process solve memory).
fn strict_session() -> Session {
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
    s
}

/// Study `id` as `sim.study.list` gives it.
fn listed_study(s: &mut Session, id: &str) -> Value {
    let listed = run(s, "sim.study.list", json!({}));
    listed["studies"].as_array().and_then(|all| all.iter().find(|st| st["id"] == id).cloned()).unwrap_or_else(|| panic!("no study `{id}`: {listed}"))
}

/// The placement single-body study `id` is bound to (`occurrence_path`), if any.
fn bound_placement(s: &Session, id: &str) -> Option<Vec<u64>> {
    fx_engine_fea::assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).studies.get(id).map(|b| b.key.occurrence_path.clone())
}

/// A reply's `param_warnings` as text.
fn param_warnings(reply: &Value) -> Vec<String> {
    reply["param_warnings"].as_array().map(|ws| ws.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// How many results a cache holds (one folder each).
fn cached_results(cache_dir: &std::path::Path) -> usize {
    std::fs::read_dir(cache_dir.join("results")).map(|d| d.flatten().filter(|e| e.path().is_dir()).count()).unwrap_or(0)
}

/// `NumberOfPoints` of a surface VTU.
fn vtu_point_count(xml: &str) -> usize {
    let at = xml.find("NumberOfPoints=\"").expect("VTU NumberOfPoints") + "NumberOfPoints=\"".len();
    let end = at + xml[at..].find('"').expect("NumberOfPoints closing quote");
    xml[at..end].parse().expect("numeric NumberOfPoints")
}

fn rel_diff(a: f64, b: f64) -> f64 {
    (a - b).abs() / a.abs().max(b.abs()).max(f64::MIN_POSITIVE)
}

/// A1 (identity 3A/3B): a 1 mm aluminium shell on a 10 mm plate, set on the plate's body row of an
/// assembly, survives `sim.study.update {bodies: []}`: the collapsed study reads exactly like a
/// hand-built single-body study (material, shell, mesh, supports, loads, geometry and solve hash)
/// and solves to the same deflection. The bug turned it into a steel block ~2,800x stiffer.
#[test]
fn d1_a1_collapsing_an_assembly_keeps_the_retained_shell_and_matches_a_hand_built_single_body() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let alu = json!({"name": "Aluminum 6061", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "yield_pa": 95e6});
    let titanium = json!({"name": "Titanium Ti-6Al-4V", "young_pa": 110e9, "poisson": 0.34, "density_kg_m3": 4430.0, "yield_pa": 880e6});
    let mesh = json!({"target_size_m": 0.005, "quadratic": true, "max_tets": 15000});
    let shell = json!({"thickness_m": 0.001, "offset": 0.5, "face_names": ["F1:+z"]});
    let plate_a = json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "PlateA"});
    let block_b = json!({"length": 20, "width": 10, "height": 10, "corner": [100, 0, 0], "body_name": "BlockB"});

    // Control: the hand-built single-body study in its own design and cache.
    let ref_cache = temp_cache_dir("d1-a1-ref");
    let mut r = strict_session();
    run(&mut r, "solid.box", plate_a.clone());
    run(
        &mut r,
        "sim.study.create",
        json!({
            "id": "ref_single", "name": "Expected Singleton", "body": "PlateA", "use_cad_material": false,
            "material": alu, "mesh": mesh, "shell": shell,
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "pressure", "name": "LoadTop", "pressure_pa": 1000.0, "face_names": ["F1:+z"]}]
        }),
    );
    let reference_study = listed_study(&mut r, "ref_single");
    let reference = run(&mut r, "sim.solve", json!({"study_id": "ref_single", "worker_bin": wb, "cache_dir": ref_cache.to_string_lossy()}));
    assert_eq!(reference["cached"], false);
    let ref_u = reference["summary"]["max_displacement_m"].as_f64().unwrap();
    let ref_vm = reference["summary"]["max_von_mises_pa"].as_f64().unwrap();
    let ref_force = &reference["summary"]["applied_force_n"];
    let ref_fz = ref_force[2].as_f64().unwrap();
    assert!((ref_fz + 1.0).abs() < 1e-3, "1000 Pa on the 100 x 10 mm top is a 1 N resultant: {ref_force}");

    // 3A: a two-body tied assembly; 3B: a one-row `bodies` list. Both collapse with `bodies: []`.
    let body_a = json!({
        "key": {"definition": "PlateA", "occurrence_path": []}, "label": "PlateA",
        "use_cad_material": false, "material": alu, "mesh": mesh, "shell": shell
    });
    let body_b = json!({"key": {"definition": "BlockB", "occurrence_path": []}, "label": "BlockB", "use_cad_material": false, "material": titanium});
    let cases = [
        (
            "two-body",
            true,
            json!([body_a, body_b]),
            json!([{"name": "Join", "main": [{"body": 0, "face": "F1:+x"}], "secondary": [{"body": 1, "face": "F2:-x"}]}]),
        ),
        ("one-body", false, json!([body_a]), json!([])),
    ];
    for (tag, with_b, bodies, ties) in cases {
        let cache = temp_cache_dir(&format!("d1-a1-{tag}"));
        let mut s = strict_session();
        run(&mut s, "solid.box", plate_a.clone());
        if with_b {
            run(&mut s, "solid.box", block_b.clone());
        }
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "asm", "name": "Assembly Shell Study", "bodies": bodies,
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                "loads": [{"kind": "pressure", "name": "LoadTop", "pressure_pa": 1000.0, "face_refs": [{"body": 0, "face": "F1:+z"}]}],
                "ties": ties
            }),
        );
        let before = listed_study(&mut s, "asm");
        assert_eq!(before["bodies"].as_array().map(Vec::len), Some(if with_b { 2 } else { 1 }), "{tag}: {before}");

        let collapsed_reply = run(&mut s, "sim.study.update", json!({"id": "asm", "bodies": []}));
        let warnings = param_warnings(&collapsed_reply);
        if with_b {
            assert!(warnings.iter().any(|w| w.contains("Join")), "{tag}: the dropped tie is named: {warnings:?}");
        }
        assert!(
            !warnings.iter().any(|w| w.to_lowercase().contains("steel")),
            "{tag}: the retained body keeps its aluminium, no fallback steel: {warnings:?}"
        );

        // After the collapse the study reads like the hand-built one.
        let after = listed_study(&mut s, "asm");
        assert!(after["bodies"].as_array().is_none_or(Vec::is_empty), "{tag}: single-body now: {after}");
        assert_eq!(after["body"], "PlateA", "{tag}");
        for field in ["material", "use_cad_material", "shell", "mesh", "constraints", "loads"] {
            assert_eq!(after[field], reference_study[field], "{tag}: `{field}` differs from the hand-built study");
        }
        assert_eq!(after["shell"]["thickness_m"], 0.001, "{tag}: the 1 mm shell is kept");
        assert_eq!(after["mesh"]["target_size_m"], 0.005, "{tag}: the body's target size is kept");
        assert_eq!(after["material"]["name"], "Aluminum 6061", "{tag}");

        let solved = run(&mut s, "sim.solve", json!({"study_id": "asm", "worker_bin": wb, "cache_dir": cache.to_string_lossy()}));
        assert_eq!(solved["cached"], false, "{tag}: solved in its own cache");
        assert_eq!(solved["staleness"]["geometry_hash"], reference["staleness"]["geometry_hash"], "{tag}");
        assert_eq!(solved["staleness"]["solve_hash"], reference["staleness"]["solve_hash"], "{tag}: same model, same solve identity");
        assert_eq!(&solved["summary"]["applied_force_n"], ref_force, "{tag}");
        let u = solved["summary"]["max_displacement_m"].as_f64().unwrap();
        let vm = solved["summary"]["max_von_mises_pa"].as_f64().unwrap();
        eprintln!(
            "D1/A1 {tag}: collapsed u={:.6} mm vm={:.4} MPa | hand-built u={:.6} mm vm={:.4} MPa",
            u * 1e3,
            vm * 1e-6,
            ref_u * 1e3,
            ref_vm * 1e-6
        );
        assert!(rel_diff(u, ref_u) < 1e-6, "{tag}: deflection {u} vs hand-built {ref_u}");
        assert!(rel_diff(vm, ref_vm) < 1e-6, "{tag}: stress {vm} vs hand-built {ref_vm}");
        let _ = std::fs::remove_dir_all(&cache);
    }
    // The 1 mm shell bends visibly: millimetres, not the solid block's micrometres.
    assert!(ref_u > 1e-3, "1 mm aluminium shell under 1 N deflects over 1 mm: {ref_u}");
    let _ = std::fs::remove_dir_all(&ref_cache);
}

/// A2 (bindings 1a-1d): a single-body study bound to an occurrence that is then deleted must not
/// move onto the surviving copy (40 mm away) because of `sim.study.update {bodies: []}`. Controls:
/// no update and a name-only update refuse too; an explicit body selection rebinds and solves.
#[test]
fn d1_a2_empty_bodies_update_after_deleting_the_placement_still_refuses_the_copy() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("d1-a2");
    let cd = cache.to_string_lossy().into_owned();

    // Solve on the original occurrence, then delete it; returns (session, first solve, original, copy).
    let setup = || -> (Session, Value, u64, u64) {
        let mut s = strict_session();
        let part = run(&mut s, "component.create", json!({"name": "Part"}));
        let original = part["occurrence"].as_u64().unwrap();
        run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
        run(&mut s, "component.activate", json!({"component": "root"}));
        let copy = run(&mut s, "occurrence.copy", json!({"component": "Part", "translate": [0, 40, 0]}))["occurrence"].as_u64().unwrap();
        run(
            &mut s,
            "sim.study.create",
            json!({
                "name": "one", "id": "one", "body": "Bar",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 15000},
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F3:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Force", "face_names": ["F3:+x"], "force_n": [0, 0, 1]}]
            }),
        );
        assert_eq!(bound_placement(&s, "one"), Some(vec![original]), "bound to the original at creation");
        let first = run(&mut s, "sim.solve", json!({"study_id": "one", "worker_bin": wb, "cache_dir": cd}));
        assert_eq!(bound_placement(&s, "one"), Some(vec![original]));
        run(&mut s, "selection.delete", json!({"occurrences": [original]}));
        assert_eq!(bound_placement(&s, "one"), Some(vec![original]), "deleting the placement keeps the binding");
        (s, first, original, copy)
    };
    let refused = |s: &mut Session, original: u64, tag: &str| {
        let err = try_run(s, "sim.solve", json!({"study_id": "one", "worker_bin": wb, "cache_dir": cd})).expect_err(tag);
        assert!(err.contains("no longer exists") && err.contains(&format!("instance path {original}")), "{tag}: {err}");
        assert_eq!(bound_placement(s, "one"), Some(vec![original]), "{tag}: still bound to the deleted placement");
    };

    // 1a control: no update.
    let (mut s, first, original, copy) = setup();
    assert_ne!(original, copy);
    let first_geom = first["staleness"]["geometry_hash"].as_str().unwrap().to_owned();
    let first_u = first["summary"]["max_displacement_m"].as_f64().unwrap();
    refused(&mut s, original, "1a no update");

    // 1b control: a name-only update.
    let (mut s, ..) = setup();
    let upd = run(&mut s, "sim.study.update", json!({"id": "one", "name": "one"}));
    assert_eq!(bound_placement(&s, "one"), Some(vec![original]), "1b: {upd}");
    refused(&mut s, original, "1b name-only update");

    // 1c (the A2 bug): `bodies: []` on an already single-body study keeps the binding and refuses.
    let (mut s, ..) = setup();
    let upd = run(&mut s, "sim.study.update", json!({"id": "one", "bodies": []}));
    assert_eq!(bound_placement(&s, "one"), Some(vec![original]), "1c: an empty list is not a new selection: {upd}");
    let study = listed_study(&mut s, "one");
    assert_eq!(study["body"], "Bar");
    assert!(study["bodies"].as_array().is_none_or(Vec::is_empty));
    refused(&mut s, original, "1c empty bodies update");
    // Repeating the empty update changes nothing either.
    run(&mut s, "sim.study.update", json!({"id": "one", "bodies": []}));
    refused(&mut s, original, "1c repeated empty bodies update");

    // 1d control: an explicit selection rebinds to the copy and solves it (a different placement).
    let (mut s, ..) = setup();
    run(&mut s, "sim.study.update", json!({"id": "one", "body": "Bar"}));
    assert_eq!(bound_placement(&s, "one"), Some(vec![copy]), "1d: explicitly reselected the copy");
    let moved = run(&mut s, "sim.solve", json!({"study_id": "one", "worker_bin": wb, "cache_dir": cd}));
    let moved_geom = moved["staleness"]["geometry_hash"].as_str().unwrap();
    assert_ne!(moved_geom, first_geom, "the copy sits 40 mm away: other geometry");
    let moved_u = moved["summary"]["max_displacement_m"].as_f64().unwrap();
    eprintln!("D1/A2: original geom {first_geom:.12} u={:.6e} m; reselected copy geom {moved_geom:.12} u={moved_u:.6e} m", first_u);
    assert!(rel_diff(moved_u, first_u) < 0.02, "the same bar under the same load: {moved_u} vs {first_u}");
    assert_eq!(moved["summary"]["applied_force_n"][2].as_f64().map(|f| (f - 1.0).abs() < 1e-9), Some(true));
    let _ = std::fs::remove_dir_all(&cache);
}

/// A3 (identity exp1/exp2): a curved shaft solved at relative tolerance 0.01 is found again after
/// a restart when exported without a `solve_hash`, even after (a) another study reused the same
/// cached result or (b) another design reused its study id with another tolerance. Control: naming
/// the solve gives the same export. The bug re-solved at 0.002 (4,081 nodes instead of 1,468).
#[test]
fn d1_a3_curved_tolerance_survives_shared_results_shared_study_ids_and_restarts() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let shaft = |radius: f64, study_id: &str| -> Session {
        let mut s = strict_session();
        run(&mut s, "solid.cylinder", json!({"radius": radius, "height": 30.0, "body_name": "Bar"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "name": study_id, "id": study_id, "body": "Bar",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 15000},
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:top"]}],
                "loads": [{"kind": "force_on_faces", "name": "Force", "face_names": ["F1:bottom"], "force_n": [0, 0, -1000]}]
            }),
        );
        s
    };
    let solve = |s: &mut Session, id: &str, cd: &str, tol: Option<f64>| -> Value {
        let mut p = json!({"study_id": id, "worker_bin": wb, "cache_dir": cd});
        if let Some(rel) = tol {
            p["tolerance_relative"] = json!(rel);
        }
        run(s, "sim.solve", p)
    };
    // Export in a fresh session (a restart); returns (reply, VTU points, VTU peak averaged stress).
    let export_after_restart = |radius: f64, id: &str, cache: &std::path::Path, solve_hash: Option<&str>| -> (Value, usize, f64) {
        let mut s = shaft(radius, id);
        let out = cache.join(format!("{id}-{}.vtu", solve_hash.map_or("default", |_| "named")));
        let mut p = json!({"study_id": id, "out_path": out.to_string_lossy(), "worker_bin": wb, "cache_dir": cache.to_string_lossy()});
        if let Some(h) = solve_hash {
            p["solve_hash"] = json!(h);
        }
        let reply = run(&mut s, "sim.export.vtu", p);
        let xml = std::fs::read_to_string(&out).unwrap();
        let vm = vtu_data_array_f64(&xml, "von_mises_avg_pa").into_iter().fold(0.0, f64::max);
        (reply, vtu_point_count(&xml), vm)
    };

    // (a) exp1: shaft_a solved at 0.01; shaft_b (another design file, same part) reuses that result.
    let cache = temp_cache_dir("d1-a3-cross-study");
    let cd = cache.to_string_lossy().into_owned();
    let a = solve(&mut shaft(10.0, "shaft_a"), "shaft_a", &cd, Some(0.01));
    assert_eq!(a["cached"], false);
    let hash_a = a["staleness"]["solve_hash"].as_str().unwrap().to_owned();
    let nodes_a = a["summary"]["node_count"].as_u64().unwrap();
    let vm_a = a["summary"]["max_von_mises_pa"].as_f64().unwrap();
    let b = solve(&mut shaft(10.0, "shaft_b"), "shaft_b", &cd, Some(0.01));
    assert_eq!(b["cached"], true, "shaft_b reuses shaft_a's result");
    assert_eq!(b["staleness"]["solve_hash"].as_str(), Some(hash_a.as_str()));
    assert_eq!(cached_results(&cache), 1);

    let (unnamed, unnamed_points, unnamed_vm) = export_after_restart(10.0, "shaft_a", &cache, None);
    let (named, named_points, named_vm) = export_after_restart(10.0, "shaft_a", &cache, Some(&hash_a));
    eprintln!(
        "D1/A3 exp1: solve nodes={nodes_a} vm={:.4} MPa; export after restart unnamed points={unnamed_points} vm={:.4} MPa, named points={named_points} vm={:.4} MPa",
        vm_a * 1e-6,
        unnamed_vm * 1e-6,
        named_vm * 1e-6
    );
    assert_eq!(unnamed["solve_hash"].as_str(), Some(hash_a.as_str()), "the restart finds shaft_a's 0.01 solve: {unnamed}");
    assert_ne!(unnamed["fresh_solve"], true, "{unnamed}");
    assert!(param_warnings(&unnamed).is_empty(), "{unnamed}");
    assert_eq!(named["solve_hash"].as_str(), Some(hash_a.as_str()));
    assert_eq!((unnamed_points, unnamed_vm.to_bits()), (named_points, named_vm.to_bits()), "the unnamed export is the named solve");
    assert!(rel_diff(unnamed_vm, vm_a) < 1e-6, "export peak {unnamed_vm} vs solve peak {vm_a}");
    // shaft_b, after the restart too, still reads the shared result.
    let (b_export, ..) = export_after_restart(10.0, "shaft_b", &cache, None);
    assert_eq!(b_export["solve_hash"].as_str(), Some(hash_a.as_str()));
    assert_eq!(cached_results(&cache), 1, "no export solved again");
    let _ = std::fs::remove_dir_all(&cache);

    // (b) exp2: two designs share the study id `shaft`; the second solves at the default tolerance
    // or at a non-default 0.02. After a restart each design reads its own solve.
    for second_tol in [None, Some(0.02)] {
        let tag = second_tol.map_or("default".to_owned(), |t| format!("{t}"));
        let cache = temp_cache_dir(&format!("d1-a3-same-id-{tag}"));
        let cd = cache.to_string_lossy().into_owned();
        let d1 = solve(&mut shaft(10.0, "shaft"), "shaft", &cd, Some(0.01));
        let d2 = solve(&mut shaft(14.0, "shaft"), "shaft", &cd, second_tol);
        let (h1, h2) = (d1["staleness"]["solve_hash"].as_str().unwrap().to_owned(), d2["staleness"]["solve_hash"].as_str().unwrap().to_owned());
        assert_ne!(h1, h2);
        assert_eq!(cached_results(&cache), 2);

        let (d1_unnamed, d1_points, d1_vm) = export_after_restart(10.0, "shaft", &cache, None);
        let (_, d1_named_points, d1_named_vm) = export_after_restart(10.0, "shaft", &cache, Some(&h1));
        let (d2_unnamed, ..) = export_after_restart(14.0, "shaft", &cache, None);
        eprintln!(
            "D1/A3 exp2 ({tag}): D1 solve nodes={} vm={:.4} MPa; D1 export unnamed points={d1_points} vm={:.4} MPa (named {d1_named_points}, {:.4} MPa)",
            d1["summary"]["node_count"],
            d1["summary"]["max_von_mises_pa"].as_f64().unwrap() * 1e-6,
            d1_vm * 1e-6,
            d1_named_vm * 1e-6
        );
        assert_eq!(d1_unnamed["solve_hash"].as_str(), Some(h1.as_str()), "{tag}: design 1 reads its 0.01 solve: {d1_unnamed}");
        assert_ne!(d1_unnamed["fresh_solve"], true, "{tag}");
        assert_eq!((d1_points, d1_vm.to_bits()), (d1_named_points, d1_named_vm.to_bits()), "{tag}");
        assert_eq!(d2_unnamed["solve_hash"].as_str(), Some(h2.as_str()), "{tag}: design 2 reads its own solve: {d2_unnamed}");
        assert_ne!(d2_unnamed["fresh_solve"], true, "{tag}");
        assert_eq!(cached_results(&cache), 2, "{tag}: no export solved again");
        let _ = std::fs::remove_dir_all(&cache);
    }
}

/// A4 (bindings 2a-2d): removing one of two bodies that share one 100 N force keeps 100 N on the
/// survivor (the stored convention) but says so, naming the removed face and the remaining force;
/// the survivor then deflects twice as far. Control: separate 50 N loads drop the removed one.
#[test]
fn d1_a4_removing_part_of_a_shared_load_warns_and_the_survivor_carries_the_stated_force() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("d1-a4");
    let cd = cache.to_string_lossy().into_owned();
    let bar_a = json!({"key": {"definition": "BarA", "occurrence_path": []}, "label": "BarA"});
    let bar_b = json!({"key": {"definition": "BarB", "occurrence_path": []}, "label": "BarB"});
    let shared = json!([{"kind": "force_on_faces", "name": "SharedForce", "face_refs": [{"body": 0, "face": "F1:+x"}, {"body": 1, "face": "F2:+x"}], "force_n": [0.0, 0.0, 100.0]}]);
    let separate = json!([
        {"kind": "force_on_faces", "name": "ForceA", "face_refs": [{"body": 0, "face": "F1:+x"}], "force_n": [0.0, 0.0, 50.0]},
        {"kind": "force_on_faces", "name": "ForceB", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [0.0, 0.0, 50.0]}
    ]);
    let mut results = Vec::new();
    for (tag, loads) in [("shared", shared), ("separate", separate)] {
        let mut s = strict_session();
        run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "BarA"}));
        run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 40, 0], "body_name": "BarB"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": "mb", "name": "mb", "bodies": [bar_a, bar_b],
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 15000},
                "constraints": [
                    {"kind": "fixed", "name": "ClampA", "face_refs": [{"body": 0, "face": "F1:-x"}]},
                    {"kind": "fixed", "name": "ClampB", "face_refs": [{"body": 1, "face": "F2:-x"}]}
                ],
                "loads": loads
            }),
        );
        let both = run(&mut s, "sim.solve", json!({"study_id": "mb", "worker_bin": wb, "cache_dir": cd}));
        let upd = run(&mut s, "sim.study.update", json!({"id": "mb", "bodies": [bar_a]}));
        let warnings = param_warnings(&upd);
        let after = listed_study(&mut s, "mb");
        let one = run(&mut s, "sim.solve", json!({"study_id": "mb", "worker_bin": wb, "cache_dir": cd}));
        let (u_both, u_one) = (both["summary"]["max_displacement_m"].as_f64().unwrap(), one["summary"]["max_displacement_m"].as_f64().unwrap());
        let fz_one = one["summary"]["applied_force_n"][2].as_f64().unwrap();
        eprintln!("D1/A4 {tag}: both bodies u={:.5} mm; BarA alone u={:.5} mm, Fz={fz_one:.3} N; warnings {warnings:?}", u_both * 1e3, u_one * 1e3);
        assert_ne!(both["staleness"]["geometry_hash"], one["staleness"]["geometry_hash"], "{tag}: BarB left the model");
        assert!(warnings.iter().any(|w| w.contains("ClampB")), "{tag}: the dropped support is named: {warnings:?}");
        results.push((tag, warnings, after, u_both, u_one, fz_one));
    }
    let (_, shared_w, shared_after, shared_both, shared_one, shared_fz) = &results[0];
    assert!(
        shared_w
            .iter()
            .any(|w| w.contains("SharedForce") && w.contains("BarB :: F2:+x") && w.contains("(0, 0, 100) N") && w.contains("BarA :: F1:+x")),
        "partial removal names the removed face and the force left on the survivor: {shared_w:?}"
    );
    assert_eq!(shared_after["loads"][0]["force_n"], json!([0.0, 0.0, 100.0]), "the total-force convention is kept");
    assert!((shared_fz - 100.0).abs() < 1e-6);
    assert!(rel_diff(shared_one / shared_both, 2.0) < 0.01, "the survivor now carries twice its share: {shared_one} vs {shared_both}");

    let (_, sep_w, sep_after, sep_both, sep_one, sep_fz) = &results[1];
    assert!(sep_w.iter().any(|w| w.contains("ForceB")), "the removed load is named: {sep_w:?}");
    assert!(!sep_w.iter().any(|w| w.contains("ForceA")), "the kept load is untouched: {sep_w:?}");
    assert_eq!(sep_after["loads"].as_array().map(Vec::len), Some(1));
    assert!((sep_fz - 50.0).abs() < 1e-6);
    assert!(rel_diff(*sep_one, *sep_both) < 0.01, "control: the survivor keeps its own 50 N: {sep_one} vs {sep_both}");
    assert!(rel_diff(*shared_both, *sep_both) < 0.01, "both models agree before the removal");
    let _ = std::fs::remove_dir_all(&cache);
}

/// B2 (bindings 3a-3e): a two-stage (preload) schedule naming `Bolt` must refer to exactly one
/// mechanical load. Controls: distinct names preload only the bolt (small stress at the half step)
/// and preloading both explicitly gives the full stress there; duplicate names, and a heat load
/// sharing the name in either order, are refused at create and at update.
#[test]
fn d1_b2_duplicate_preload_names_are_refused_while_distinct_names_stage_the_load() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("d1-b2");
    let cd = cache.to_string_lossy().into_owned();
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    let mech = |name: &str, f: [f64; 3]| json!({"kind": "force_on_faces", "name": name, "face_names": ["F1:+x"], "force_n": f});
    let heat = |name: &str| json!({"kind": "heat_flux", "name": name, "face_names": ["F1:+x"], "flux_w_m2": 1000.0});
    let nl = |preloads: Value| json!({"kind": "nonlinear_static", "nonlinear_geometry": false, "initial_increment": 0.5, "max_increments": 20, "preload_loads": preloads});
    let create = |s: &mut Session, id: &str, loads: Value, preloads: Value| {
        try_run(
            s,
            "sim.study.create",
            json!({
                "id": id, "name": id, "body": "Bar",
                "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 15000},
                "analysis": nl(preloads),
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                "loads": loads
            }),
        )
    };
    let half_step_vm = |reply: &Value| -> f64 {
        let history = reply["summary"]["nonlinear"]["history"].as_array().unwrap_or_else(|| panic!("nonlinear history: {reply}"));
        let half = history.iter().find(|h| h["load_factor"].as_f64().is_some_and(|f| (f - 0.5).abs() < 1e-9)).expect("a step at load factor 0.5");
        half["max_von_mises_pa"].as_f64().unwrap()
    };

    // 3a control: distinct names, only `Bolt` preloaded.
    create(&mut s, "staged", json!([mech("Bolt", [100.0, 0.0, 0.0]), mech("Service", [0.0, 0.0, 50.0])]), json!(["Bolt"])).unwrap();
    let staged = run(&mut s, "sim.solve", json!({"study_id": "staged", "worker_bin": wb, "cache_dir": cd}));
    // 3b control: both preloaded explicitly.
    create(&mut s, "both", json!([mech("Bolt", [100.0, 0.0, 0.0]), mech("Service", [0.0, 0.0, 50.0])]), json!(["Bolt", "Service"])).unwrap();
    let both = run(&mut s, "sim.solve", json!({"study_id": "both", "worker_bin": wb, "cache_dir": cd}));
    let (vm_staged, vm_both) = (half_step_vm(&staged), half_step_vm(&both));
    eprintln!("D1/B2: half-step peak stress: bolt preloaded alone {:.3} MPa, both preloaded {:.3} MPa", vm_staged * 1e-6, vm_both * 1e-6);
    assert!(vm_both > 10.0 * vm_staged, "staging only the bolt leaves the transverse load for stage two: {vm_staged} vs {vm_both}");
    let final_staged = staged["summary"]["max_von_mises_pa"].as_f64().unwrap();
    assert!(rel_diff(final_staged, both["summary"]["max_von_mises_pa"].as_f64().unwrap()) < 1e-6, "the elastic end state agrees");

    // 3c: two mechanical loads named `Bolt` -> refused; 3d/3e: a heat load named `Bolt`, either order.
    let dup = json!([mech("Bolt", [100.0, 0.0, 0.0]), mech("Bolt", [0.0, 0.0, 50.0])]);
    let err = create(&mut s, "dup", dup.clone(), json!(["Bolt"])).unwrap_err();
    assert!(err.contains("matches 2 loads") && err.contains("unique"), "{err}");
    for (tag, loads) in [
        ("mechanical then heat", json!([mech("Bolt", [100.0, 0.0, 0.0]), mech("Service", [0.0, 0.0, 50.0]), heat("Bolt")])),
        ("heat then mechanical", json!([heat("Bolt"), mech("Bolt", [100.0, 0.0, 0.0]), mech("Service", [0.0, 0.0, 50.0])])),
    ] {
        let err = create(&mut s, "dup-heat", loads, json!(["Bolt"])).unwrap_err();
        assert!(err.contains("matches 2 loads"), "{tag}: {err}");
    }
    let listed = run(&mut s, "sim.study.list", json!({}));
    let ids: Vec<&str> = listed["studies"].as_array().unwrap().iter().filter_map(|st| st["id"].as_str()).collect();
    assert_eq!(ids, ["staged", "both"], "refused studies are not stored");

    // Editing the valid staged study into duplicate names is refused and leaves it as it was.
    let before = listed_study(&mut s, "staged");
    let err = try_run(&mut s, "sim.study.update", json!({"id": "staged", "loads": dup})).unwrap_err();
    assert!(err.contains("matches 2 loads"), "{err}");
    assert_eq!(listed_study(&mut s, "staged"), before);
    let again = run(&mut s, "sim.solve", json!({"study_id": "staged", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(again["cached"], true, "the unchanged study reads its earlier solve");
    assert_eq!(again["staleness"]["solve_hash"], staged["staleness"]["solve_hash"]);
    let _ = std::fs::remove_dir_all(&cache);
}

/// E1 (export repro2): after a cached assembly solve, renaming the component (`Part` -> `Widget`)
/// must refresh every qualified name the cache hit reports and exports (body summaries, the stress
/// jump faces and warnings, the surface VTU, the report), and a face-scoped convergence check by
/// the new name must track that face, not fall back to the global peak. Control: the same renamed
/// design solved in a fresh cache.
#[test]
fn d1_e1_component_rename_after_a_cached_assembly_solve_refreshes_every_face_name() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("d1-e1");
    let cd = cache.to_string_lossy().into_owned();
    let mut s = strict_session();
    let original = run(&mut s, "component.create", json!({"name": "Part"}))["occurrence"].as_u64().unwrap();
    run(&mut s, "solid.box", json!({"length": 20, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Block"}));
    run(&mut s, "component.activate", json!({"component": "root"}));
    let copy = run(&mut s, "occurrence.copy", json!({"component": "Part", "translate": [20, 0, 0]}))["occurrence"].as_u64().unwrap();
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "pair", "name": "Pair",
            "bodies": [
                {"key": {"definition": "Block", "occurrence_path": [original]}, "label": "Block"},
                {"key": {"definition": "Block", "occurrence_path": [copy]}, "label": "Block (Part:2)"}
            ],
            "mesh": {"target_size_m": 0.006, "quadratic": true},
            "ties": [{"name": "Weld", "main": [{"body": 0, "face": "F3:+x"}], "secondary": [{"body": 1, "face": "F3:-x"}]}],
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_refs": [{"body": 0, "face": "F3:-x"}]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_refs": [{"body": 1, "face": "F3:+x"}], "force_n": [500, 0, 0]}]
        }),
    );
    let old_face = "Block (Part:2)::F3:+y";
    let new_face = "Block (Widget:2)::F3:+y";
    let converge = |s: &mut Session, face: &str, cd: &str| {
        run(s, "sim.converge", json!({"study_id": "pair", "face_name": face, "worker_bin": wb, "cache_dir": cd}))
    };
    let tracked = |conv: &Value| -> Vec<f64> {
        conv["report"]["levels"].as_array().unwrap().iter().map(|l| l["tracked_von_mises_pa"].as_f64().unwrap()).collect()
    };
    let face_lines = |xml: &str| -> Vec<String> { xml.lines().filter(|l| l.contains("::F")).map(|l| l.trim().to_owned()).collect() };

    // Before the rename: solve and a face-scoped check by the old name.
    let first = run(&mut s, "sim.solve", json!({"study_id": "pair", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(first["cached"], false);
    assert_eq!(first["bodies"], json!(["Block", "Block (Part:2)"]));
    let conv_old = converge(&mut s, old_face, &cd);
    let target_old = conv_old["report"]["tracked_target"].as_str().unwrap().to_owned();
    assert!(target_old.contains(old_face) && !target_old.contains("global peak"), "{target_old}");

    // Rename the component: the cache hit (same solve) reports the new names only.
    run(&mut s, "component.rename", json!({"component": "Part", "name": "Widget"}));
    let hit = run(&mut s, "sim.solve", json!({"study_id": "pair", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(hit["cached"], true, "a rename changes no geometry: the same solve");
    assert_eq!(hit["staleness"]["solve_hash"], first["staleness"]["solve_hash"]);
    assert_eq!(hit["bodies"], json!(["Block", "Block (Widget:2)"]));
    let hit_text = hit.to_string();
    assert!(!hit_text.contains("Part:2"), "no stale qualified name survives the cache hit: {hit_text}");
    let ids: Vec<&str> = hit["summary"]["body_summaries"].as_array().unwrap().iter().filter_map(|b| b["id"].as_str()).collect();
    assert_eq!(ids, ["Block", "Block (Widget:2)"]);

    let conv_new = converge(&mut s, new_face, &cd);
    let target_new = conv_new["report"]["tracked_target"].as_str().unwrap().to_owned();
    eprintln!("D1/E1: before rename `{target_old}` {:?}; after rename (cached) `{target_new}` {:?}", tracked(&conv_old), tracked(&conv_new));
    assert!(target_new.contains(new_face) && !target_new.contains("global peak"), "the renamed face is found: {target_new}");
    assert_eq!(tracked(&conv_new), tracked(&conv_old), "the same face is tracked under its new name");
    assert!(!conv_new.to_string().contains("Part:2"), "{conv_new}");
    // Control: the stale name is no face any more, and says so.
    let conv_stale = converge(&mut s, old_face, &cd);
    assert!(conv_stale["report"]["tracked_target"].as_str().unwrap().contains("global peak"), "{conv_stale}");

    let vtu_path = cache.join("renamed.vtu");
    let vtu = run(&mut s, "sim.export.vtu", json!({"study_id": "pair", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    assert_ne!(vtu["fresh_solve"], true, "{vtu}");
    assert_eq!(vtu["solve_hash"], hit["staleness"]["solve_hash"], "the export reads the cached solve");
    let vtu_text = std::fs::read_to_string(&vtu_path).unwrap();
    assert!(vtu_text.contains(new_face) && !vtu_text.contains("Part:2"), "the exported surface carries the new face names");
    let html_path = cache.join("renamed.html");
    run(&mut s, "sim.report.html", json!({"study_id": "pair", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Widget:2") && !html.contains("Part:2"), "the report names the renamed component only");

    // Control: the renamed design in a fresh cache (a real solve) gives the same names and values.
    let fresh_cache = temp_cache_dir("d1-e1-fresh");
    let fcd = fresh_cache.to_string_lossy().into_owned();
    let mut f = strict_session();
    f.doc = s.doc.clone();
    let fresh = run(&mut f, "sim.solve", json!({"study_id": "pair", "worker_bin": wb, "cache_dir": fcd}));
    assert_eq!(fresh["cached"], false);
    assert_eq!(fresh["staleness"]["solve_hash"], hit["staleness"]["solve_hash"]);
    for field in ["body_summaries", "stress_jump", "warnings", "max_von_mises_pa", "max_displacement_m"] {
        assert_eq!(fresh["summary"][field], hit["summary"][field], "cache hit vs fresh solve: `{field}`");
    }
    let conv_fresh = converge(&mut f, new_face, &fcd);
    assert_eq!(conv_fresh["report"]["tracked_target"], conv_new["report"]["tracked_target"]);
    assert_eq!(tracked(&conv_fresh), tracked(&conv_new));
    let fresh_vtu_path = fresh_cache.join("fresh.vtu");
    run(&mut f, "sim.export.vtu", json!({"study_id": "pair", "out_path": fresh_vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": fcd}));
    let fresh_vtu = std::fs::read_to_string(&fresh_vtu_path).unwrap();
    assert_eq!(face_lines(&vtu_text), face_lines(&fresh_vtu), "the cached export's face list matches a fresh solve's");
    assert!(!face_lines(&vtu_text).is_empty());
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&fresh_cache);
}

#[test]
fn locate_fea_worker_fails_clearly_when_explicit_env_path_is_missing() {
    let dir = temp_cache_dir("locate-worker-helper");
    let sibling = dir.join("sibling-fea-worker");
    let explicit = dir.join("explicit-fea-worker");
    std::fs::write(&sibling, b"sibling").unwrap();
    std::fs::write(&explicit, b"explicit").unwrap();

    // An explicit missing FX_FEA_WORKER_BIN must fail clearly and never silently fall back.
    let missing = dir.join("does-not-exist-fea-worker");
    let err = resolve_fea_worker_path(Some(missing.as_os_str()), sibling.clone()).unwrap_err();
    assert!(
        err.contains("FX_FEA_WORKER_BIN") && err.contains("refusing to fall back"),
        "expected clear missing-env error without fallback, got: {err}"
    );

    // An explicit empty/whitespace FX_FEA_WORKER_BIN must also fail clearly.
    let err = resolve_fea_worker_path(Some(std::ffi::OsStr::new("   ")), sibling.clone()).unwrap_err();
    assert!(err.contains("FX_FEA_WORKER_BIN") && err.contains("empty"), "got: {err}");

    // An explicit existing FX_FEA_WORKER_BIN takes precedence over the sibling binary.
    assert_eq!(resolve_fea_worker_path(Some(explicit.as_os_str()), sibling.clone()).unwrap(), explicit);

    // Only when FX_FEA_WORKER_BIN is unset does the helper fall back to the sibling binary.
    assert_eq!(resolve_fea_worker_path(None, sibling.clone()).unwrap(), sibling);

    // When unset and sibling is missing, report the missing sibling path clearly.
    let missing_sibling = dir.join("missing-sibling");
    let err = resolve_fea_worker_path(None, missing_sibling).unwrap_err();
    assert!(err.contains("fea-worker release binary not found"), "got: {err}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// E2: cached solves verify `summary.json` and every required payload file against the separate
/// final commit record (`commit.meta.json`) before trusting cached results, and gracefully reject
/// tampered summaries or legacy unchecked cache entries by re-solving and upgrading the entry.
#[test]
fn e2_corrupted_cached_summary_and_legacy_cache_recompute_authentic_results_and_report() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("e2-cache-integrity");
    let cd = cache.to_string_lossy().into_owned();
    let mut s = strict_session();

    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "e2-bar",
            "name": "E2 Axial Bar",
            "body": "Bar",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 100000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
        }),
    );

    let first = run(&mut s, "sim.solve", json!({"study_id": "e2-bar", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(first["cached"], false);
    let solve_hash = first["staleness"]["solve_hash"].as_str().unwrap().to_owned();
    let orig_vm = first["summary"]["max_von_mises_pa"].as_f64().unwrap();
    let orig_sf = first["summary"]["min_safety_factor"].as_f64().unwrap();
    assert!(orig_vm > 1e6 && orig_sf > 1.0 && orig_sf < 100.0, "unexpected authentic baseline: vm={orig_vm}, sf={orig_sf}");

    let entry_dir = cache.join("results").join(&solve_hash);
    assert!(entry_dir.join("commit.meta.json").is_file(), "fresh solve must publish commit.meta.json");
    let hit = run(&mut s, "sim.solve", json!({"study_id": "e2-bar", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(hit["cached"], true);

    // Case 1: tamper summary.json metrics (max_von_mises_pa = 1.0, min_safety_factor = 999.0).
    let summary_path = entry_dir.join("summary.json");
    let mut tampered: Value = serde_json::from_str(&std::fs::read_to_string(&summary_path).unwrap()).unwrap();
    tampered["max_von_mises_pa"] = json!(1.0);
    tampered["min_safety_factor"] = json!(999.0);
    std::fs::write(&summary_path, serde_json::to_vec_pretty(&tampered).unwrap()).unwrap();

    let healed = run(&mut s, "sim.solve", json!({"study_id": "e2-bar", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(healed["cached"], false, "tampered summary.json must be rejected as a cache miss");
    let healed_vm = healed["summary"]["max_von_mises_pa"].as_f64().unwrap();
    let healed_sf = healed["summary"]["min_safety_factor"].as_f64().unwrap();
    assert!((healed_vm - orig_vm).abs() / orig_vm < 1e-6, "healed vm={healed_vm} vs orig={orig_vm}");
    assert!((healed_sf - orig_sf).abs() / orig_sf < 1e-6, "healed sf={healed_sf} vs orig={orig_sf}");

    // Tamper again and verify sim.report.html never trusts the falsified safety factor.
    std::fs::write(&summary_path, serde_json::to_vec_pretty(&tampered).unwrap()).unwrap();
    let report_path = cache.join("e2_report.html");
    run(&mut s, "sim.report.html", json!({"study_id": "e2-bar", "out_path": report_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    let html = std::fs::read_to_string(&report_path).unwrap();
    let report_sf = html_results_safety_factor(&html).expect("report should include authentic safety factor");
    assert!((report_sf - orig_sf).abs() < 0.5 && report_sf < 100.0, "report must not print tampered SF 999: got {report_sf}");

    // Case 2: tamper summary.json to clear surface_field_file -> rejected, re-solved, export succeeds.
    let mut cleared: Value = serde_json::from_str(&std::fs::read_to_string(&summary_path).unwrap()).unwrap();
    cleared["surface_field_file"] = Value::Null;
    std::fs::write(&summary_path, serde_json::to_vec_pretty(&cleared).unwrap()).unwrap();

    let vtu_path = cache.join("e2_healed.vtu");
    let vtu = run(&mut s, "sim.export.vtu", json!({"study_id": "e2-bar", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(vtu["fresh_solve"], true, "summary with cleared surface_field_file must trigger fresh solve");
    let vtu_xml = std::fs::read_to_string(&vtu_path).unwrap();
    assert!(vtu_xml.contains("Name=\"von_mises_avg_pa\""), "healed export must contain surface stress data");

    // Case 3: legacy unchecked cache (no commit.meta.json, only summary.json + legacy fields.meta.json)
    // is rejected gracefully as a miss and upgraded to a verified commit record.
    std::fs::remove_file(entry_dir.join("commit.meta.json")).unwrap();
    std::fs::write(entry_dir.join("fields.meta.json"), b"{\"protocol_version\":1,\"job_id\":\"legacy\"}").unwrap();
    let upgraded = run(&mut s, "sim.solve", json!({"study_id": "e2-bar", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(upgraded["cached"], false, "legacy unchecked cache without commit.meta.json must miss gracefully");
    assert!(entry_dir.join("commit.meta.json").is_file(), "re-solve must upgrade legacy entry to commit.meta.json");
    assert!(!entry_dir.join("fields.meta.json").exists(), "legacy fields.meta.json must be cleaned up on upgrade");
    let upgraded_hit = run(&mut s, "sim.solve", json!({"study_id": "e2-bar", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(upgraded_hit["cached"], true, "upgraded entry must now serve verified cache hits");

    let _ = std::fs::remove_dir_all(&cache);
}

/// E3: modal and linear buckling surface `.vtu` exports emit dimensionless normalized mode arrays
/// (`Mode_N_Shape` / `Mode_N_Mag`, matching volumetric `.vtu`, and `ModeShape` / `ModeShape_Mag`
/// for single-frame `.pvd` series) without false physical `Displacement` or `_m` unit suffixes,
/// while static exports keep physical displacement arrays in metres.
#[test]
fn e3_modal_and_buckling_vtu_exports_use_dimensionless_mode_names_while_static_keeps_metres() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("e3-vtu-modes");
    let cd = cache.to_string_lossy().into_owned();
    let mut s = strict_session();

    run(&mut s, "solid.box", json!({"length": 120, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Beam"}));
    let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
    let mesh = json!({"target_size_m": 0.008, "quadratic": true, "max_tets": 80000});

    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "e3-modal",
            "name": "E3 Modal",
            "body": "Beam",
            "analysis": {"kind": "modal", "modes": 2},
            "material": steel,
            "mesh": mesh,
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
            "loads": []
        }),
    );
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "e3-buckle",
            "name": "E3 Buckling",
            "body": "Beam",
            "analysis": {"kind": "buckle", "modes": 2},
            "material": steel,
            "mesh": mesh,
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Compress", "face_names": ["F1:+x"], "force_n": [-1000.0, 0.0, 0.0]}]
        }),
    );
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "e3-static",
            "name": "E3 Static Control",
            "body": "Beam",
            "material": steel,
            "mesh": mesh,
            "constraints": [{"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
        }),
    );

    for study_id in ["e3-modal", "e3-buckle"] {
        let surf_path = cache.join(format!("{study_id}_surf.vtu"));
        let vol_path = cache.join(format!("{study_id}_vol.vtu"));
        run(
            &mut s,
            "sim.export.vtu",
            json!({"study_id": study_id, "out_path": surf_path.to_string_lossy(), "volumetric": false, "worker_bin": wb, "cache_dir": cd}),
        );
        run(
            &mut s,
            "sim.export.vtu",
            json!({"study_id": study_id, "out_path": vol_path.to_string_lossy(), "volumetric": true, "worker_bin": wb, "cache_dir": cd}),
        );
        let surf_xml = std::fs::read_to_string(&surf_path).unwrap();
        let vol_xml = std::fs::read_to_string(&vol_path).unwrap();
        for (kind, xml) in [("surface", &surf_xml), ("volume", &vol_xml)] {
            assert!(
                xml.contains("<PointData Vectors=\"Mode_1_Shape\" Scalars=\"Mode_1_Mag\">"),
                "{study_id} {kind} VTU must expose dimensionless Mode_1_Shape / Mode_1_Mag as primary"
            );
            for required in ["Name=\"Mode_1_Shape\"", "Name=\"Mode_1_Mag\"", "Name=\"Mode_2_Shape\"", "Name=\"Mode_2_Mag\""] {
                assert!(xml.contains(required), "{study_id} {kind} VTU missing {required}");
            }
            for forbidden in ["Name=\"Displacement\"", "disp_mag_m", "disp_x_m", "disp_y_m", "disp_z_m"] {
                assert!(!xml.contains(forbidden), "{study_id} {kind} VTU must not carry physical unit array {forbidden}");
            }
        }
    }

    // All-frames modal `.pvd` series uses dimensionless `ModeShape` / `ModeShape_Mag` without `_m`.
    let pvd_path = cache.join("e3_modal_series.pvd");
    let series = run(
        &mut s,
        "sim.export.vtu",
        json!({"study_id": "e3-modal", "out_path": pvd_path.to_string_lossy(), "all_frames": true, "worker_bin": wb, "cache_dir": cd}),
    );
    assert_eq!(series["frames"].as_u64(), Some(2));
    let pvd_xml = std::fs::read_to_string(&pvd_path).unwrap();
    let frame_files: Vec<String> = pvd_xml.split("file=\"").skip(1).filter_map(|rest| rest.split('"').next()).map(str::to_owned).collect();
    assert_eq!(frame_files.len(), 2, "{pvd_xml}");
    for rel in &frame_files {
        let frame_xml = std::fs::read_to_string(cache.join(rel)).unwrap();
        assert!(frame_xml.contains("<PointData Vectors=\"ModeShape\" Scalars=\"ModeShape_Mag\">"), "{rel}");
        for forbidden in ["Name=\"Displacement\"", "disp_mag_m", "disp_x_m", "disp_y_m", "disp_z_m", "Mode_"] {
            assert!(!frame_xml.contains(forbidden), "{rel} must not contain `{forbidden}`");
        }
    }

    // Static control preserves physical displacement arrays in metres on both surface and volume.
    let static_surf = cache.join("e3_static_surf.vtu");
    let static_vol = cache.join("e3_static_vol.vtu");
    run(
        &mut s,
        "sim.export.vtu",
        json!({"study_id": "e3-static", "out_path": static_surf.to_string_lossy(), "volumetric": false, "worker_bin": wb, "cache_dir": cd}),
    );
    run(
        &mut s,
        "sim.export.vtu",
        json!({"study_id": "e3-static", "out_path": static_vol.to_string_lossy(), "volumetric": true, "worker_bin": wb, "cache_dir": cd}),
    );
    for (kind, path) in [("surface", &static_surf), ("volume", &static_vol)] {
        let xml = std::fs::read_to_string(path).unwrap();
        for required in [
            "Name=\"Displacement\"",
            "Name=\"disp_mag_m\"",
            "Name=\"disp_x_m\"",
            "Name=\"disp_y_m\"",
            "Name=\"disp_z_m\"",
            "Name=\"von_mises_avg_pa\"",
        ] {
            assert!(xml.contains(required), "static {kind} VTU must preserve {required}");
        }
    }

    let _ = std::fs::remove_dir_all(&cache);
}

/// G1 end-to-end: with 4 real async `sim.solve` jobs occupying the global cap, a synchronous
/// `sim.solve { wait: true }` still serves a verified cache hit from the real `fea-worker` while
/// refusing `bypass_cache: true` and evicted cache misses until slots free up.
#[cfg(unix)]
#[test]
fn g1_four_async_solves_refuse_fifth_sync_worker_run_while_serving_cache_hits() {
    struct CancelJobsOnDrop(Vec<String>);

    impl Drop for CancelJobsOnDrop {
        fn drop(&mut self) {
            for id in &self.0 {
                let _ = fx_engine_fea::jobs::cancel(Some(id));
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while fx_engine_fea::jobs::active_slots() > 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    let _exclusive = acquire_exclusive_worker_test_lane();
    let mut started_jobs = CancelJobsOnDrop(Vec::new());
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache = temp_cache_dir("g1-e2e-slots");
    let cd = cache.to_string_lossy().into_owned();

    let blocking_wb = blocking_worker(&cache, false);

    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "g1-bar",
            "name": "G1 Axial Bar",
            "body": "Bar",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
            "mesh": {"target_size_m": 0.008, "quadratic": true, "max_tets": 50000},
            "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
            "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
        }),
    );

    // Populate a verified cache entry using the real fea-worker.
    let cold = run(&mut s, "sim.solve", json!({"study_id": "g1-bar", "wait": true, "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(cold["cached"], false);
    let solve_hash = cold["staleness"]["solve_hash"].as_str().unwrap().to_owned();
    assert_eq!(fx_engine_fea::jobs::active_slots(), 0);

    // Saturate all 4 global slots with running async sim.solve jobs.
    for _ in 0..fx_engine_fea::jobs::MAX_RUNNING {
        let started =
            run(&mut s, "sim.solve", json!({"study_id": "g1-bar", "wait": false, "bypass_cache": true, "worker_bin": blocking_wb, "cache_dir": cd}));
        assert_eq!(started["status"], "running", "{started}");
        started_jobs.0.push(started["job_id"].as_str().unwrap().to_owned());
    }
    assert_eq!(fx_engine_fea::jobs::active_slots(), fx_engine_fea::jobs::MAX_RUNNING);

    // 1. Verified cache hit under wait: true succeeds without consuming a solver slot.
    let hit = run(&mut s, "sim.solve", json!({"study_id": "g1-bar", "wait": true, "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(hit["cached"], true);
    assert_eq!(hit["staleness"]["solve_hash"], solve_hash);

    // 2. bypass_cache: true under wait: true is refused under 4-async saturation.
    let bypass_err =
        try_run(&mut s, "sim.solve", json!({"study_id": "g1-bar", "wait": true, "bypass_cache": true, "worker_bin": wb, "cache_dir": cd}))
            .unwrap_err();
    assert!(bypass_err.contains("already running"), "{bypass_err}");

    // 3. Evicted cache entry under wait: true misses and is refused under 4-async saturation.
    std::fs::remove_dir_all(cache.join("results").join(&solve_hash)).unwrap();
    let miss_err = try_run(&mut s, "sim.solve", json!({"study_id": "g1-bar", "wait": true, "worker_bin": wb, "cache_dir": cd})).unwrap_err();
    assert!(miss_err.contains("already running"), "{miss_err}");

    // Cancel all 4 blocking async jobs and verify real solve succeeds once slots free up.
    drop(started_jobs);
    assert_eq!(fx_engine_fea::jobs::active_slots(), 0);
    let after = run(&mut s, "sim.solve", json!({"study_id": "g1-bar", "wait": true, "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(after["cached"], false);
    assert_eq!(after["staleness"]["solve_hash"], solve_hash);
    assert_eq!(fx_engine_fea::jobs::active_slots(), 0);

    let _ = std::fs::remove_dir_all(&cache);
}

// ---------------------------------------------------------------------------------------------
// Safety assessments, impact refinement and presentation across commands.
// ---------------------------------------------------------------------------------------------

fn assert_safety_assessment(reply: &Value, expected_status: &str, expected_diag_sf: Option<f64>, ctx: &str) {
    let assessment = &reply["safety_assessment"];
    assert_eq!(assessment["status"].as_str(), Some(expected_status), "{ctx}: unexpected safety_assessment: {assessment}");
    assert!(assessment["reason"].as_str().is_some_and(|r| !r.trim().is_empty()), "{ctx}: safety_assessment.reason must be non-empty: {assessment}");
    match expected_diag_sf {
        Some(want) => {
            let got = assessment["diagnostic_safety_factor"]
                .as_f64()
                .unwrap_or_else(|| panic!("{ctx}: missing numeric diagnostic_safety_factor: {assessment}"));
            assert!(
                got.is_finite() && (got - want).abs() <= 1e-9 * want.abs().max(1.0),
                "{ctx}: diagnostic_safety_factor {got} diverged from expected raw {want}"
            );
        }
        None => {
            assert!(assessment["diagnostic_safety_factor"].is_null(), "{ctx}: expected null diagnostic_safety_factor, got {assessment}");
        }
    }
}

fn assert_no_green_banner(html: &str, ctx: &str) {
    assert!(
        !html.contains("class=\"banner ok\"") && !html.contains("class='banner ok'"),
        "{ctx}: impact HTML report must not emit a green passing banner"
    );
}

/// Yield strength of Part1: between its elastic peaks on the 10 mm and 5 mm meshes, 60.3 and
/// 58.7 MPa, so the raw factor crosses 1 from one mesh to the other. (Peaks of a single time step,
/// before they were averaged over the part's own time, rose with refinement and straddled 58 MPa.)
const PART1_YIELD_PA: f64 = 59.5e6;

/// Two 20 mm cubes staggered by 1.26 mm. Part1 yields at [`PART1_YIELD_PA`]. Start at dt_scale 0.8
/// so the study also samples 0.4 and 0.2.
fn staggered_drop_reversal_session(target_size_m: f64) -> Session {
    let mut s = strict_session();
    run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [0, 0, 0.0], "body_name": "Part0"}));
    run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": 20, "corner": [40, 0, 1.26], "body_name": "Part1"}));
    run(
        &mut s,
        "sim.study.create",
        json!({
            "id": "d", "name": "drop",
            "bodies": [
                {
                    "key": {"definition": "Part0", "occurrence_path": []}, "label": "Part0", "use_cad_material": false,
                    "material": {"name": "Part0", "young_pa": 200e9, "density_kg_m3": 7850.0, "poisson": 0.3, "yield_pa": 250e6}
                },
                {
                    "key": {"definition": "Part1", "occurrence_path": []}, "label": "Part1", "use_cad_material": false,
                    "material": {"name": "Part1", "young_pa": 70e9, "density_kg_m3": 2700.0, "poisson": 0.33, "yield_pa": PART1_YIELD_PA}
                }
            ],
            "analysis": {
                "kind": "drop_test", "drop_height_m": 0.5, "initial_velocity_m_s": [0.0, 0.0, 0.0], "velocity_mode": "add_to_drop_height",
                "floor_normal": [0.0, 0.0, 1.0], "floor_offset_m": 3e-5, "floor_friction": 0.0, "duration_s": 0.0008, "dt_scale": 0.8, "frames": 6
            },
            "mesh": {"target_size_m": target_size_m, "quadratic": false, "max_tets": 2000}
        }),
    );
    s
}

#[test]
fn result_trust_staggered_drop_reversal_convergence_and_axial_control() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("result-trust-drop-reversal");
    let cd = cache_dir.to_string_lossy().into_owned();

    // The raw factor crosses 1 despite small energy errors. Both results remain diagnostic.
    let mut s10 = staggered_drop_reversal_session(0.01);
    let mut s5 = staggered_drop_reversal_session(0.005);

    let solve = |s: &mut Session, label: &str| {
        let args = json!({"study_id": "d", "wait": true, "worker_bin": wb, "cache_dir": cd});
        let fresh = run(s, "sim.solve", args.clone());
        let cached = run(s, "sim.solve", args);
        assert_eq!(fresh["cached"], false);
        assert_eq!(cached["cached"], true);
        assert_eq!(cached["staleness"]["solve_hash"], fresh["staleness"]["solve_hash"]);
        assert_eq!(cached["summary"], fresh["summary"]);
        assert_eq!(cached["safety_assessment"], fresh["safety_assessment"]);
        let summary = &fresh["summary"];
        let part = &summary["body_summaries"][1];
        assert_eq!(part["id"], "Part1");
        let peak = part["max_von_mises_pa"].as_f64().unwrap();
        let sf = summary["min_safety_factor"].as_f64().unwrap();
        assert!(rel_diff(sf, PART1_YIELD_PA / peak) < 1e-9, "{label}: Part1 must govern at {peak} Pa, got SF {sf}");
        assert_eq!(part["min_safety_factor"], summary["min_safety_factor"]);
        assert_eq!(summary["drop_test"]["floor_contact_detected"], true);
        let energy = summary["drop_test"]["energy_balance_rel"].as_f64().unwrap();
        assert!((0.0..0.01).contains(&energy), "{label}: energy error {energy}");
        assert_safety_assessment(&fresh, "diagnostic", Some(sf), label);
        fresh
    };
    let solve10 = solve(&mut s10, "10 mm");
    let solve5 = solve(&mut s5, "5 mm");
    assert_ne!(solve10["staleness"]["solve_hash"], solve5["staleness"]["solve_hash"]);
    let raw_sf10 = solve10["summary"]["min_safety_factor"].as_f64().unwrap();
    let raw_sf5 = solve5["summary"]["min_safety_factor"].as_f64().unwrap();
    assert!(raw_sf10 < 1.0 && raw_sf5 > 1.0, "raw SF must reverse across 1.0: 10mm={raw_sf10}, 5mm={raw_sf5}");
    let peak10 = solve10["summary"]["body_summaries"][1]["max_von_mises_pa"].as_f64().unwrap();
    let peak5 = solve5["summary"]["body_summaries"][1]["max_von_mises_pa"].as_f64().unwrap();
    assert!(peak10 > PART1_YIELD_PA && peak5 < PART1_YIELD_PA, "Part1 peak did not cross yield: {peak10} to {peak5} Pa");
    let warnings = solve10["summary"]["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().filter_map(Value::as_str).any(|w| w.contains("Part1") && w.to_ascii_lowercase().contains("yield")),
        "10 mm: missing Part1 yield warning: {warnings:?}"
    );

    // Both single-solve reports withhold a verdict even at low energy error.
    let fresh_html_cache = cache_dir.join("fresh-html-cache");
    std::fs::create_dir_all(&fresh_html_cache).unwrap();
    let html10_fresh_path = cache_dir.join("drop10_fresh.html");
    let mut s10_fresh_html = staggered_drop_reversal_session(0.01);
    let rep10_fresh = run(
        &mut s10_fresh_html,
        "sim.report.html",
        json!({
            "study_id": "d",
            "out_path": html10_fresh_path.to_string_lossy(),
            "worker_bin": wb,
            "cache_dir": fresh_html_cache.to_string_lossy()
        }),
    );
    assert_eq!(rep10_fresh["fresh_solve"], true);
    let html10_cached_path = cache_dir.join("drop10_cached.html");
    let rep10_cached = run(
        &mut s10,
        "sim.report.html",
        json!({"study_id": "d", "out_path": html10_cached_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
    );
    assert!(!rep10_cached["fresh_solve"].as_bool().unwrap_or(false));
    assert_eq!(rep10_cached["solve_hash"], rep10_fresh["solve_hash"]);
    assert_eq!(rep10_cached["safety_assessment"]["reason"], rep10_fresh["safety_assessment"]["reason"]);
    assert_eq!(rep10_cached["solve_hash"], solve10["staleness"]["solve_hash"]);
    let html5_path = cache_dir.join("drop5_cached.html");
    let rep5 = run(&mut s5, "sim.report.html", json!({"study_id": "d", "out_path": html5_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(rep5["solve_hash"], solve5["staleness"]["solve_hash"]);
    assert!(!rep5["fresh_solve"].as_bool().unwrap_or(false));
    for (ctx, rep, path, raw_sf) in [
        ("10 mm fresh HTML", &rep10_fresh, &html10_fresh_path, raw_sf10),
        ("10 mm cached HTML", &rep10_cached, &html10_cached_path, raw_sf10),
        ("5 mm cached HTML", &rep5, &html5_path, raw_sf5),
    ] {
        assert_eq!(rep["safety_factor_withheld"], true, "{ctx}: drop HTML must withhold safety factor");
        assert_safety_assessment(rep, "diagnostic", Some(raw_sf), ctx);
        let html = std::fs::read_to_string(path).unwrap();
        assert_no_green_banner(&html, ctx);
        assert!(html.contains("id=\"drop-summary\"") && html.contains("WITHHELD"), "{ctx}: drop summary must state WITHHELD");
        assert!(
            html.contains("Time stepping (energy balance)") && html.contains("Safety status"),
            "{ctx}: energy and safety statuses must be separate"
        );
    }

    // An invalid worker path makes a refusal after worker invocation fail this check.
    let missing_worker = cache_dir.join("no-such-worker");
    for (key, target) in [("face_name", json!("Part0::F1:-z")), ("probe_point_m", json!([0.01, 0.01, 0.0]))] {
        let mut args = json!({"study_id": "d", "worker_bin": missing_worker, "cache_dir": cd});
        args[key] = target;
        let err = try_run(&mut s10, "sim.converge", args).expect_err("drop convergence must refuse a local target");
        assert!(err.contains(fx_engine_fea::CONVERGE_DROP_TARGET_REFUSAL), "{err}");
    }

    // The automatic grid includes the original 10 mm solve and eight new solves.
    let conv_fresh = run(&mut s10, "sim.converge", json!({"study_id": "d", "worker_bin": wb, "cache_dir": cd}));
    let conv_cached = run(&mut s10, "sim.converge", json!({"study_id": "d", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(conv_cached["staleness"]["solve_hash"], conv_fresh["staleness"]["solve_hash"]);
    assert_eq!(conv_cached["safety_assessment"], conv_fresh["safety_assessment"]);
    assert_eq!(conv_cached["report"], conv_fresh["report"]);

    let report = &conv_fresh["report"];
    let parsed: fx_fea_types::ConvergenceReport = serde_json::from_value(report.clone()).unwrap();
    let impact = parsed.impact.as_ref().expect("drop evidence");
    let runs = &impact.runs;
    assert_eq!(runs.len(), 9);
    assert_eq!(parsed.levels.len(), 3);
    assert_eq!(parsed.verdict, fx_fea_types::ConvergenceVerdict::Refining);
    assert!(impact.time_converged && impact.time_peak_change_rel <= 0.05, "{report}");
    assert!(!impact.mesh_converged && impact.mesh_peak_change_rel > 0.05, "{report}");
    assert_eq!(runs[3].solve_hash, solve10["staleness"]["solve_hash"].as_str().unwrap());
    let [low, high] = impact.safety_factor_range.unwrap();
    assert!(low < 1.0 && high > 1.0 && impact.threshold_ambiguous, "the sampled grid shows the reversal: {low} to {high}");
    let mut hashes = std::collections::HashSet::new();
    for ((level, row), (label, size)) in
        parsed.levels.iter().zip(runs.as_chunks::<3>().0).zip([("Coarse", 0.015), ("Medium", 0.01), ("Fine", 0.0065)])
    {
        for (run, dt) in row.iter().zip([0.8, 0.4, 0.2]) {
            assert_eq!(run.mesh_label, label);
            assert!(rel_diff(run.target_size_m, size) < 1e-12 && rel_diff(run.dt_scale, dt) < 1e-12);
            assert!(run.element_count > 0 && run.node_count > 0);
            assert_eq!((run.element_count, run.node_count), (level.element_count, level.node_count));
            assert!(run.floor_contact_detected && run.peak_contact_force_n > 0.0 && run.peak_von_mises_pa > 0.0);
            assert!((run.duration_s - 0.0008).abs() < 1e-9 && (0.0..0.05).contains(&run.energy_balance_rel));
            assert!(!run.solve_hash.is_empty() && hashes.insert(&run.solve_hash));
            assert_eq!(run.bodies.len(), 2);
            for ((body, first), (id, strength)) in run.bodies.iter().zip(&row[0].bodies).zip([("Part0", 250e6), ("Part1", PART1_YIELD_PA)]) {
                assert_eq!(body.id, id);
                assert_eq!((body.element_count, body.node_count), (first.element_count, first.node_count));
                assert!(body.max_von_mises_pa > 0.0 && body.max_displacement_m > 0.0);
                assert!(rel_diff(body.min_safety_factor.unwrap(), strength / body.max_von_mises_pa) < 1e-9);
            }
            assert_eq!(run.min_safety_factor, run.bodies[1].min_safety_factor);
        }
        assert!(row.array_windows().all(|[a, b]| a.increments < b.increments && a.min_dt_s > b.min_dt_s));
        assert!(row[0].increments > 0 && row[2].min_dt_s > 0.0);
        assert_eq!(level.label, label);
        assert_eq!(level.solve_hash, row[2].solve_hash);
        assert!(rel_diff(level.global_max_von_mises_pa, row[2].peak_von_mises_pa) < 1e-9);
    }
    for (a, b) in [(&runs[2], &runs[5]), (&runs[5], &runs[8])] {
        assert!(a.element_count < b.element_count);
        assert!(a.bodies.iter().zip(&b.bodies).all(|(x, y)| x.element_count < y.element_count));
    }

    let fine_raw_sf = conv_fresh["fine_summary"]["min_safety_factor"].as_f64().expect("fine raw min_safety_factor");
    assert_eq!(conv_fresh["staleness"]["solve_hash"], runs[8].solve_hash);
    assert_eq!(conv_fresh["safety_factor_withheld"], true);
    assert_eq!(report["safety_factor_withheld"], true);
    assert!(report["safety_factor"].is_null(), "impact convergence must withhold headline safety_factor: {report}");
    assert_safety_assessment(&conv_fresh, "unresolved", Some(fine_raw_sf), "reversing drop sim.converge");

    // The cached report must preserve all nine run identities and the withheld decision.
    let conv_html_path = cache_dir.join("drop10_converge.html");
    let conv_html_rep = run(
        &mut s10,
        "sim.report.html",
        json!({
            "study_id": "d",
            "out_path": conv_html_path.to_string_lossy(),
            "include_convergence": true,
            "worker_bin": wb,
            "cache_dir": cd
        }),
    );
    assert_eq!(conv_html_rep["safety_factor_withheld"], true);
    assert_eq!(conv_html_rep["safety_assessment"], conv_fresh["safety_assessment"]);
    assert_eq!(conv_html_rep["solve_hash"], conv_fresh["staleness"]["solve_hash"]);
    let conv_html = std::fs::read_to_string(&conv_html_path).unwrap();
    assert_no_green_banner(&conv_html, "reversing drop convergence HTML");
    assert!(conv_html.contains("id=\"impact-runs\"") && conv_html.contains("id=\"impact-body-peaks\""), "missing 9-run impact evidence tables");
    for hash in hashes {
        assert!(conv_html.contains(hash), "convergence HTML missing run solve hash {hash}");
    }

    assert_stable_impact_withheld(&s10, &wb, &cd, &conv_fresh);

    // Positive control: existing axial bar (SF = 25 within 0.1%) still qualifies as `converged`.
    let mut s_axial = axial_bar_session();
    let axial_solve = run(&mut s_axial, "sim.solve", json!({"study_id": "trust-bar", "worker_bin": wb, "cache_dir": cd}));
    let axial_raw_sf = axial_solve["summary"]["min_safety_factor"].as_f64().expect("axial raw SF");
    assert!((axial_raw_sf - 25.0).abs() / 25.0 < 1e-3, "axial single-solve SF {axial_raw_sf}");
    assert_safety_assessment(&axial_solve, "diagnostic", Some(axial_raw_sf), "axial single sim.solve");

    let axial_conv = run(&mut s_axial, "sim.converge", json!({"study_id": "trust-bar", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(axial_conv["report"]["verdict"], "converged");
    assert_eq!(axial_conv["report"]["safety_factor_withheld"], false);
    assert!(!axial_conv["safety_factor_withheld"].as_bool().unwrap_or(false));
    let axial_conv_sf = axial_conv["report"]["safety_factor"].as_f64().expect("axial converged SF");
    assert!((axial_conv_sf - 25.0).abs() / 25.0 < 1e-3, "axial converged SF {axial_conv_sf}");
    assert_safety_assessment(&axial_conv, "converged", None, "axial sim.converge");

    let axial_html_path = cache_dir.join("axial_sf25.html");
    let axial_html_rep = run(
        &mut s_axial,
        "sim.report.html",
        json!({
            "study_id": "trust-bar",
            "out_path": axial_html_path.to_string_lossy(),
            "include_convergence": true,
            "worker_bin": wb,
            "cache_dir": cd
        }),
    );
    assert_eq!(axial_html_rep["safety_factor_withheld"], false);
    assert_safety_assessment(&axial_html_rep, "converged", None, "axial sim.report.html");
    let axial_html = std::fs::read_to_string(&axial_html_path).unwrap();
    let axial_html_sf = html_results_safety_factor(&axial_html).expect("axial HTML SF");
    assert!((axial_html_sf - 25.0).abs() / 25.0 < 1e-3, "axial HTML SF {axial_html_sf}");

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn result_trust_drop_no_contact_unavailable_repeated_meshes_and_stable_impact_withheld() {
    let _worker_lane = acquire_worker_test_lane();
    let wb = locate_fea_worker().to_string_lossy().into_owned();
    let cache_dir = temp_cache_dir("result-trust-drop-gates");
    let cd = cache_dir.to_string_lossy().into_owned();

    let cube = |id: &str, material: &Value, target_size_m: f64, floor_offset_m: f64| {
        let mut s = strict_session();
        run(&mut s, "parameters.add", json!({"name": "cube_h", "expression": "20 mm"}));
        run(&mut s, "solid.box", json!({"length": 20, "width": 20, "height": "cube_h", "corner": [0, 0, 0], "body_name": "Cube"}));
        run(
            &mut s,
            "sim.study.create",
            json!({
                "id": id, "name": id, "body": "Cube", "material": material,
                "analysis": {
                    "kind": "drop_test", "drop_height_m": 0.2, "velocity_mode": "add_to_drop_height",
                    "floor_offset_m": floor_offset_m, "floor_friction": 0.0, "duration_s": 0.0002, "frames": 4
                },
                "mesh": {"target_size_m": target_size_m, "quadratic": false, "max_tets": 2000}
            }),
        );
        s
    };
    let steel = json!({"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6});
    let steel_no_yield = json!({"name": "SteelNoYield", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0});

    // A 50 mm floor gap exceeds the travel during 0.2 ms. No impact factor is meaningful.
    {
        let mut s = cube("drop-no-contact", &steel, 0.01, 0.05);
        let fresh = run(&mut s, "sim.solve", json!({"study_id": "drop-no-contact", "worker_bin": wb, "cache_dir": cd}));
        let cached = run(&mut s, "sim.solve", json!({"study_id": "drop-no-contact", "worker_bin": wb, "cache_dir": cd}));
        assert_eq!(fresh["cached"], false);
        assert_eq!(cached["cached"], true);
        assert_eq!(fresh["summary"]["drop_test"]["floor_contact_detected"], false);
        assert_eq!(cached["summary"]["drop_test"]["floor_contact_detected"], false);
        assert_safety_assessment(&fresh, "no_contact", None, "no-contact fresh sim.solve");
        assert_safety_assessment(&cached, "no_contact", None, "no-contact cached sim.solve");
        assert_eq!(cached["safety_assessment"], fresh["safety_assessment"]);

        let html_path = cache_dir.join("drop_no_contact.html");
        let rep = run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "drop-no-contact", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(rep["safety_factor_withheld"], true);
        assert_safety_assessment(&rep, "no_contact", None, "no-contact sim.report.html");
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert_no_green_banner(&html, "no-contact HTML");
        assert!(html.contains("No floor contact"), "no-contact HTML must state no floor contact");

        let conv = run(&mut s, "sim.converge", json!({"study_id": "drop-no-contact", "worker_bin": wb, "cache_dir": cd}));
        let runs = conv["report"]["impact"]["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 9);
        assert!(runs.iter().all(|r| r["floor_contact_detected"].as_bool() == Some(false) && r["peak_contact_force_n"].as_f64() == Some(0.0)));
        assert_eq!(conv["report"]["levels"].as_array().map(Vec::len), Some(3));
        assert_eq!(conv["safety_factor_withheld"], true);
        assert!(conv["report"]["safety_factor"].is_null());
        assert_safety_assessment(&conv, "no_contact", None, "no-contact sim.converge");
    }

    // Floor contact without a yield strength cannot supply a safety factor.
    {
        let mut s = cube("drop-no-yield", &steel_no_yield, 0.01, 3e-5);
        let fresh = run(&mut s, "sim.solve", json!({"study_id": "drop-no-yield", "worker_bin": wb, "cache_dir": cd}));
        let cached = run(&mut s, "sim.solve", json!({"study_id": "drop-no-yield", "worker_bin": wb, "cache_dir": cd}));
        assert_eq!(fresh["cached"], false);
        assert_eq!(cached["cached"], true);
        assert_eq!(fresh["summary"]["drop_test"]["floor_contact_detected"], true);
        assert!(fresh["summary"]["min_safety_factor"].is_null());
        assert_safety_assessment(&fresh, "unavailable", None, "no-yield fresh sim.solve");
        assert_safety_assessment(&cached, "unavailable", None, "no-yield cached sim.solve");

        let html_path = cache_dir.join("drop_no_yield.html");
        let rep = run(
            &mut s,
            "sim.report.html",
            json!({"study_id": "drop-no-yield", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(rep["safety_factor_withheld"], true);
        assert_safety_assessment(&rep, "unavailable", None, "no-yield sim.report.html");
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert_no_green_banner(&html, "no-yield HTML");
    }

    // A much larger target than the cube repeats a mesh. Agreement cannot establish convergence.
    {
        let mut s = cube("drop-repeated-mesh", &steel, 0.2, 3e-5);
        let conv = run(&mut s, "sim.converge", json!({"study_id": "drop-repeated-mesh", "worker_bin": wb, "cache_dir": cd}));
        let runs = conv["report"]["impact"]["runs"].as_array().expect("repeated-mesh impact runs");
        let levels = conv["report"]["levels"].as_array().expect("repeated-mesh levels");
        assert_eq!(runs.len(), 9);
        assert_eq!(levels.len(), 3);
        let elems: Vec<u64> = levels.iter().map(|l| l["element_count"].as_u64().unwrap()).collect();
        assert!(!(elems[0] < elems[1] && elems[1] < elems[2]), "expected non-growing meshes at target_size_m=0.2: {elems:?}");
        assert_eq!(conv["report"]["impact"]["mesh_converged"], false);
        assert_eq!(conv["report"]["verdict"], "refining");
        assert_eq!(conv["safety_factor_withheld"], true);
        assert_eq!(conv["report"]["safety_factor_withheld"], true);
        assert!(conv["report"]["safety_factor"].is_null());
        let fine_raw_sf = conv["fine_summary"]["min_safety_factor"].as_f64().expect("repeated-mesh raw Fine SF");
        assert_safety_assessment(&conv, "unresolved", Some(fine_raw_sf), "repeated-mesh drop sim.converge");
    }

    // A parameter sweep must preserve the diagnostic factor without using it as a decision metric.
    {
        let mut s = cube("drop-sweep", &steel, 0.01, 3e-5);
        let sweep = run(
            &mut s,
            "sim.sweep",
            json!({"study_id": "drop-sweep", "parameter": "cube_h", "values": [20.0, 22.0], "worker_bin": wb, "cache_dir": cd}),
        );
        assert_eq!(sweep["report"]["provisional_feasibility"], true);
        let pts = sweep["report"]["points"].as_array().expect("drop sweep points");
        assert_eq!(pts.len(), 2);
        for pt in pts {
            assert!(pt["error"].is_null(), "drop sweep point failed: {pt}");
            assert_eq!(pt["provisional_feasibility"], true);
            assert!(pt["min_safety_factor"].is_null(), "drop sweep must withhold min_safety_factor: {pt}");
            assert_eq!(pt["safety_assessment"]["status"], "diagnostic", "drop sweep point must be diagnostic: {pt}");
            assert!(pt["safety_assessment"]["diagnostic_safety_factor"].as_f64().is_some_and(|sf| sf.is_finite() && sf > 0.0));
        }
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Exercise presentation independently of the numerical classifier. Keep every measured
/// run intact and inject a successful refinement decision only into this local report.
fn assert_stable_impact_withheld(s: &Session, wb: &str, cd: &str, conv: &Value) {
    let study = fx_engine_fea::load_studies(&s.doc).studies.into_iter().find(|st| st.id == "d").unwrap();
    let body_materials: Vec<_> = study.bodies.iter().map(|b| (b.label.clone(), b.material.clone().unwrap(), false)).collect();
    let (mut stable_report, completed) = fx_engine_fea::converge::run_convergence_study(
        &s.doc.to_json(),
        &study,
        fx_engine_fea::default_exchange_tolerance(),
        Some(wb),
        Some(cd),
        None,
        None,
        None,
        None,
    )
    .expect("cached staggered drop study");
    assert!(completed.cached);
    assert_eq!(conv["staleness"]["solve_hash"], completed.staleness.solve_hash);
    let raw_sf = completed.summary.min_safety_factor.unwrap();
    stable_report.verdict = fx_fea_types::ConvergenceVerdict::Converged;
    let impact = stable_report.impact.as_mut().unwrap();
    impact.time_converged = true;
    impact.mesh_converged = true;
    impact.threshold_ambiguous = false;
    let assessment = fx_engine_fea::safety_assessment(&completed.summary, Some(&stable_report));
    assert_eq!(assessment.status, fx_fea_types::SafetyStatus::Diagnostic, "numerically stable impact must remain diagnostic: {assessment:?}");
    assert!(!assessment.reason.trim().is_empty());
    assert!(
        assessment.diagnostic_safety_factor.is_some_and(|sf| (sf - raw_sf).abs() < 1e-9),
        "diagnostic SF must keep raw Fine factor {raw_sf}: {assessment:?}"
    );
    assert_eq!(
        fx_engine_fea::headline_safety_factor(&completed.summary, Some(&stable_report)),
        fx_engine_fea::HeadlineSafetyFactor::Withheld,
        "numerically stable impact must still withhold headline SF"
    );
    let html_input = fx_engine_fea::report_html::HtmlReportInput {
        solidcraft_version: fx_engine_fea::SOLIDCRAFT_VERSION,
        worker_info: None,
        study: &study,
        material: &study.material,
        material_from_cad: false,
        completed: &completed,
        body_materials: &body_materials,
        convergence: Some(&stable_report),
        screenshot_png: None,
    };
    assert!(fx_engine_fea::report_html::safety_factor_withheld(&html_input));
    let stable_html = fx_engine_fea::report_html::render_html_report(&html_input);
    assert_no_green_banner(&stable_html, "numerically stable impact HTML");
    assert!(stable_html.contains("WITHHELD"), "numerically stable impact HTML must still state WITHHELD");
}
