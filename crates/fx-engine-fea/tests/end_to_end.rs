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

fn locate_fea_worker() -> PathBuf {
    if let Ok(env_bin) = std::env::var("FX_FEA_WORKER_BIN") {
        let pb = PathBuf::from(env_bin);
        if pb.is_file() {
            return pb;
        }
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().and_then(|p| p.parent()).unwrap();
    let sibling = workspace_root.parent().unwrap().join("fea-worker").join("target").join("release").join(if cfg!(windows) {
        "fea-worker.exe"
    } else {
        "fea-worker"
    });
    assert!(
        sibling.is_file(),
        "fea-worker release binary not found at {}; build it with `cargo build --release` in fea-worker or set FX_FEA_WORKER_BIN",
        sibling.display()
    );
    sibling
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
fn cad_to_worker_curved_quarter_cylinder_lame_gate() {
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
            "mesh": {"target_size_m": 0.006, "quadratic": true, "max_tets": 100000},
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

    // Exact plane-strain Lamé inner radial displacement:
    // u_r(ri) = ((1+nu)*p*ri / (E*(ro^2 - ri^2))) * ((1-2*nu)*ri^2 + ro^2)
    let (ri, ro, p, e, nu) = (0.02_f64, 0.04_f64, 10e6_f64, 200e9_f64, 0.3_f64);
    let expected_ur = ((1.0 + nu) * p * ri / (e * (ro * ro - ri * ri))) * ((1.0 - 2.0 * nu) * ri * ri + ro * ro);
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

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase2a_staleness_undo_broken_bc_and_under_constrained_gates() {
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
        let snap = solidcraft_exchange::snapshot(
            doc_json.as_bytes(),
            &Options::default().with_mass(true).with_bodies(vec![BodyName("Plate".into())]),
        )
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
            res["summary"]["element_count"],
            p1_max_mpa,
            eq_err
        );
        assert!(
            (31.5..=37.5).contains(&p1_max_mpa),
            "plate-with-hole peak principal stress out of expected finite-width band (31.5..37.5 MPa): {p1_max_mpa:.2} MPa"
        );
        assert!(eq_err < 1e-6, "plate-with-hole equilibrium error too high: {eq_err:e}");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase2d_axial_bar_mesh_study_converges_and_exports_a_vtu_and_report() {
    let worker_bin = locate_fea_worker();
    let cache_dir = temp_cache_dir("phase2d-bar");
    let mut s = solidcraft_engine_app::session();
    s.param_check = ParamCheck::Strict;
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

    // Default export folder: <cache>/exports/<study>.vtu.
    let vtu_default = run(&mut s, "sim.export.vtu", json!({"study_id": "trust-bar", "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(PathBuf::from(vtu_default["path"].as_str().unwrap()), cache_dir.join("exports").join("trust-bar.vtu"));

    // Volume mesh: must now be written by fea-worker as volumetric Tet10 VTU (cell type 24).
    let vol_vtu = run(&mut s, "sim.export.vtu", json!({"study_id": "trust-bar", "volumetric": true, "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(vol_vtu["volumetric"], true);
    let vol_text = std::fs::read_to_string(vol_vtu["path"].as_str().unwrap()).unwrap();
    assert!(
        vol_text.contains("<VTKFile type=\"UnstructuredGrid\"")
            && vol_text.contains("Name=\"von_mises_elem_max_pa\"")
            && vol_text.contains("24"),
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
    assert_eq!(rep["solve_hash"], levels[2]["solve_hash"], "the report shows the Fine level, served from the mesh study's cache");
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Trust &lt;Bar&gt;") && html.contains(levels[2]["solve_hash"].as_str().unwrap()));
    assert!(html.contains("Mesh convergence study") && html.contains("Converged"));

    // Bad inputs are refused before any work.
    let bad_shot = cache_dir.join("not-a-png.png");
    std::fs::write(&bad_shot, b"GIF89a").unwrap();
    assert!(s.execute("sim.report.html", &json!({"study_id": "trust-bar", "screenshot_path": bad_shot.to_string_lossy()})).is_err());
    assert!(s.execute("sim.converge", &json!({"study_id": "trust-bar", "probe_point_m": [f64::MAX, 0.0, 0.0]})).is_err());
    assert!(s.execute("sim.export.vtu", &json!({"study_id": "missing"})).is_err());
    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase2d_plate_hole_converges_and_sharp_l_bracket_flags_singularity_with_sf_withheld() {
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
                "mesh": {
                    "target_size_m": 0.008,
                    "quadratic": true,
                    "max_tets": 180000,
                    "layers_through_thickness": 2.0,
                    "local_sizes": [{"name": "CornerRefine", "face_names": ["F2:side:inner_h", "F2:side:inner_v"], "target_size_m": 0.004}]
                },
                "constraints": [{"kind": "fixed", "name": "TopClamp", "face_names": ["F2:side:top"]}],
                "loads": [{"kind": "force_on_faces", "name": "TipPull", "face_names": ["F2:side:tip"], "force_n": [0.0, -500.0, 0.0]}]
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
        assert!(report["safety_factor"].is_null(), "safety factor must be withheld for singular corner");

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
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("WITHHELD"), "HTML report must prominently state WITHHELD for singular corner");
        assert!(html.contains("cd61ee70") && html.contains("<svg"), "HTML report must include FieldCraft rev and inline SVG charts");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase3a_solidcraft_modal_cantilever_and_free_free_oracles() {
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
    let modes = modal["modes"].as_array().expect("modal.modes array");
    assert_eq!(modes.len(), 6);
    let f1 = modes[0]["frequency_hz"].as_f64().unwrap();
    let f1_err = ((f1 - f1_cantilever) / f1_cantilever).abs();
    eprintln!("Phase 3A Cantilever Modal (SolidCraft -> fea-worker): f1={f1:.3} Hz (Euler-Bernoulli {f1_cantilever:.3} Hz, err={:.3}%)", f1_err * 100.0);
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
    let rep = run(&mut s, "sim.report.html", json!({"study_id": "modal-cantilever", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(rep["safety_factor_withheld"], false);
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Modal") && html.contains("Hz") && html.contains("<svg"), "modal HTML report missing modal section/chart");

    let vtu_path = cache_dir.join("modal_cantilever.vtu");
    let vtu = run(&mut s, "sim.export.vtu", json!({"study_id": "modal-cantilever", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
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
    let free_modes = free_modal["modes"].as_array().expect("free-free modes");
    assert_eq!(free_modes.len(), 10);
    for (i, m) in free_modes.iter().take(6).enumerate() {
        assert_eq!(m["is_rigid_body"], true, "mode {} should be rigid-body: {m}", i + 1);
    }
    let f7 = free_modes[6]["frequency_hz"].as_f64().unwrap();
    let f7_err = ((f7 - f1_free_free) / f1_free_free).abs();
    eprintln!("Phase 3A Free-Free Modal (SolidCraft -> fea-worker): 6 rigid-body modes + f7={f7:.2} Hz (Euler-Bernoulli {f1_free_free:.2} Hz, err={:.2}%)", f7_err * 100.0);
    assert!(f7_err < 0.02, "free-free 1st elastic mode error > 2%: {:.2}%", f7_err * 100.0);

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase3b_solidcraft_euler_column_linear_buckling_gate() {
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
    eprintln!(
        "Phase 3B Euler Column Buckling (SolidCraft -> fea-worker): BLF1={blf1:.4} (Euler {expected_blf:.4}, err={:.3}%)",
        blf_err * 100.0
    );
    assert!(blf_err < 0.02, "Euler column BLF1 error > 2%: {:.2}%", blf_err * 100.0);
    assert!(
        buckle["conservative_warning"].as_str().is_some_and(|w| !w.is_empty()),
        "buckling summary must carry conservative upper-bound warning"
    );

    // Multi-frame FXSF v2 surface field has 4 buckling mode frames.
    let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
    let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("FXSF v2 buckling surface field");
    assert_eq!(sf.frames.len(), 4);

    // Static convergence cleanly refuses buckling studies.
    assert!(s.execute("sim.converge", &json!({"study_id": "euler-column", "worker_bin": wb, "cache_dir": cd})).is_err());

    // Buckling HTML report (conservative banner + SVG chart) & multi-mode VTU export.
    let html_path = cache_dir.join("euler_buckling.html");
    let rep = run(&mut s, "sim.report.html", json!({"study_id": "euler-column", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(rep["safety_factor_withheld"], false);
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Linear Buckling") || html.contains("buckling"), "HTML report missing buckling section");
    assert!(html.contains("upper bound") && html.contains("<svg"), "HTML report missing conservative warning or SVG chart");

    let vtu_path = cache_dir.join("euler_buckling.vtu");
    let vtu = run(&mut s, "sim.export.vtu", json!({"study_id": "euler-column", "out_path": vtu_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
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
    eprintln!("Phase 3B Tension Column Reversal (SolidCraft -> fea-worker): neg_BLF1={neg0:.4} (expected -{expected_blf:.4}, err={:.3}%)", neg_err * 100.0);
    assert!(neg_err < 0.02, "tension negative BLF1 error > 2%: {:.2}%", neg_err * 100.0);

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase3c_solidcraft_tied_multibody_and_reordered_assembly_gates() {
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

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase3d_solidcraft_thermal_and_thermo_mechanical_gates() {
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
        eprintln!("Phase 3D 1D Conduction (SolidCraft -> fea-worker): T=[{t_min:.4}, {t_max:.4}] C, q_max={q_max:.2} W/m^2, Q_in={q_in:.6} W, bal={bal:.2e}");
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
        run(&mut s, "sim.report.html", json!({"study_id": "thermal-slab", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("<h2>Thermal Results</h2>") && html.contains("100 °C") && html.contains("20 °C"), "thermal HTML missing thermal results");

        let surf_vtu = cache_dir.join("thermal_slab_surf.vtu");
        run(&mut s, "sim.export.vtu", json!({"study_id": "thermal-slab", "out_path": surf_vtu.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let surf_xml = std::fs::read_to_string(&surf_vtu).unwrap();
        assert!(surf_xml.contains("Temperature_C") && surf_xml.contains("HeatFlux_W_m2"), "surface thermal VTU missing thermal arrays");

        let vol_vtu = cache_dir.join("thermal_slab_vol.vtu");
        run(&mut s, "sim.export.vtu", json!({"study_id": "thermal-slab", "out_path": vol_vtu.to_string_lossy(), "volumetric": true, "worker_bin": wb, "cache_dir": cd}));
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
        run(&mut s, "sim.report.html", json!({"study_id": "constrained-ts", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("<h2>Thermal Results</h2>") && html.contains("120 °C") && html.contains("240 MPa"), "coupled HTML missing thermal or stress values");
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
        run(&mut s, "sim.study.update", json!({"id": "tied-thermal", "ties": [{"name": "ThermalBond", "main": [s0["main"]], "secondary": [s0["secondary"]]}]}));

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
        eprintln!("Phase 4A Contact Separation (SolidCraft -> fea-worker): normal_force={:.3e} N, closed={}", sc0["normal_force_n"].as_f64().unwrap(), sc0["closed_nodes"]);
        assert_eq!(sc0["closed_nodes"].as_u64().unwrap(), 0);
        assert!(sc0["normal_force_n"].as_f64().unwrap().abs() < 1e-3);
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase4b_solidcraft_parametric_design_sweep_gate() {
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
        eprintln!("Phase 4C Transient Cooling (SolidCraft -> fea-worker): T(120s)={t_end:.4} C (exact {exact_t:.4} C, err={:.3}%), steps={}", err * 100.0, tt["step_count"]);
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
        assert_eq!(h["sweep"].as_array().unwrap().len(), 41);

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let sf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("harmonic FXSF v2");
        assert!(sf.frames.len() >= 10);

        let html_path = cache_dir.join("cant_frf.html");
        run(&mut s, "sim.report.html", json!({"study_id": "cant-frf", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Harmonic") && html.contains("<svg"), "harmonic HTML missing FRF SVG chart");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase5c_solidcraft_fatigue_volumetric_cut_and_shell_gates() {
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
        run(&mut s, "sim.report.html", json!({"study_id": "bar-fatigue", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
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

#[test]
fn phase5d_solidcraft_design_optimizer_gate() {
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

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn phase5d_solidcraft_topology_opt_gate() {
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
            (stl_volume_mm3(&bytes), r["triangle_count"].as_u64().unwrap_or(0))
        })
    };
    let spread = |v: &[(f64, u64); 3]| {
        let (lo, hi) = v.iter().fold((f64::INFINITY, 0.0_f64), |(lo, hi), (x, _)| (lo.min(*x), hi.max(*x)));
        (hi - lo) / hi
    };
    let crisp = cuts(&mut s, "crisp");
    let solid_mm3 = 100.0 * 30.0 * 10.0;
    assert!(crisp.iter().all(|(v, _)| *v > 0.3 * solid_mm3 && *v < 0.6 * solid_mm3), "crisp volumes {crisp:?}");
    // t = 0.3 → 0.7 moves the cut 2·atanh(0.4)/β_max = 0.013 in ρ̃, whose ramp spans about two
    // filter radii (≈ 22 mm on this 6 mm mesh): ≈ 0.3 mm of a ≈ 4000 mm² surface, a few percent
    // of the ≈ 14000 mm³ solid (4.4% measured). The grey-edged result moves ≈ 70%.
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
fn phase5b_solidcraft_drop_psd_preload_and_riks_gates() {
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
        let surf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("drop FXSF v2");
        assert!(surf.frames.len() >= 5, "expected multi-frame drop playback, got {}", surf.frames.len());
        let vol = fx_engine_fea::worker::load_cached_volume_field(solve_hash, Some(&cd)).expect("drop FXVF v1");
        assert!(!vol.tet_corners.is_empty());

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
        assert!(d1 > 1e-5 && s3 > 1e5, "PSD response unexpectedly small");

        let solve_hash = res["staleness"]["solve_hash"].as_str().unwrap();
        let surf = fx_engine_fea::worker::load_cached_surface_field(solve_hash, Some(&cd)).expect("PSD FXSF v2");
        assert_eq!(surf.frames.len(), 2, "expected 1σ and 3σ frames in PSD FXSF");
        let vol = fx_engine_fea::worker::load_cached_volume_field(solve_hash, Some(&cd)).expect("PSD FXVF v1");
        assert!(!vol.tet_corners.is_empty());

        let html_path = cache_dir.join("cant_psd.html");
        run(&mut s, "sim.report.html", json!({"study_id": "cant-psd", "out_path": html_path.to_string_lossy(), "worker_bin": wb, "cache_dir": cd}));
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("Random Vibration") && html.contains("<svg"), "PSD HTML missing section or SVG chart");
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
        eprintln!(
            "Phase 5B Bolt Preload + Service (SolidCraft -> fea-worker): incs={incs}, total_contact_Fn={fn_total:.1} N (want ~1500 N)"
        );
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

#[test]
fn phase5a_solidcraft_cfd_airflow_and_cht_gates() {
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
        assert!(t_solid > 25.0 && t_solid < 500.0, "heated solid temp out of range: {t_solid} C");
        assert!(t_solid >= t_fluid - 0.5, "heat source solid ({t_solid} C) colder than fluid ({t_fluid} C)");
        // The grid raises the air's conductivity at this speed (cell Péclet number ~157), so the
        // part temperatures are indicative only: the result says by how much, and warns.
        let k_factor = cfd["fluid_conductivity_factor"].as_f64().expect("CHT reports the raised conductivity factor");
        assert!(k_factor > 1.0, "raised conductivity factor {k_factor}");
        let warnings = res["summary"]["warnings"].as_array().expect("warnings");
        assert!(
            warnings.iter().filter_map(|w| w.as_str()).any(|w| w.contains("conductivity was raised") && w.contains("indicative only")),
            "CHT conductivity warning must say the part temperatures are indicative: {warnings:?}"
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
        assert!(html.contains("cfd-temperature-indicative"), "CFD HTML report missing the indicative-temperature note");
    }

    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Poll `sim.status` for `job_id` until the job leaves `running`, returning every reply seen.
fn follow_job(s: &mut Session, job_id: &str) -> Vec<Value> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(600);
    let mut seen = Vec::new();
    loop {
        let status = run(s, "sim.status", json!({"job_id": job_id}));
        let running = status["status"] == "running";
        seen.push(status);
        if !running || std::time::Instant::now() > until {
            return seen;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A command-path solve that does not wait (the desktop app's default, so its window never waits
/// on the worker) returns a job at once; `sim.status` reports its progress and then the reply a
/// waiting solve gives, and `sim.cancel` stops a running one. A body with no CAD material solves
/// with the fallback steel, and the result names it (U3).
#[test]
fn background_command_solve_reports_progress_completes_and_cancels() {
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

    let t0 = std::time::Instant::now();
    let started = run(&mut s, "sim.solve", json!({"study_id": "bg-bar", "wait": false, "worker_bin": wb, "cache_dir": cd, "bypass_cache": true}));
    let start_ms = t0.elapsed().as_millis();
    assert_eq!(started["status"], "running", "{started}");
    let job_id = started["job_id"].as_str().unwrap().to_owned();

    let seen = follow_job(&mut s, &job_id);
    let last = seen.last().unwrap();
    assert_eq!(last["status"], "done", "{last}");
    let elapsed_ms = last["elapsed_ms"].as_u64().unwrap();
    assert!((start_ms as u64) < elapsed_ms, "starting ({start_ms} ms) returned before the solve ended ({elapsed_ms} ms)");
    assert!(seen.iter().any(|v| v["status"] == "running"), "the job was seen running");
    assert!(seen.iter().any(|v| v.get("progress").is_some_and(|p| p["stage"].is_string())), "a running job reports its stage");
    let result = &last["result"];
    assert_eq!(result["study_id"], "bg-bar");
    assert!(result["summary"]["max_von_mises_pa"].as_f64().unwrap() > 0.0);
    let warnings: Vec<&str> = result["summary"]["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(
        warnings.iter().any(|w| w.contains("Body `Bar` has no CAD material") && w.contains("Structural Steel")),
        "the fallback steel is named: {warnings:?}"
    );

    // The waiting solve gives the same reply (from the cache now), fallback warning included.
    let waited = run(&mut s, "sim.solve", json!({"study_id": "bg-bar", "wait": true, "worker_bin": wb, "cache_dir": cd}));
    assert_eq!(waited["staleness"]["solve_hash"], result["staleness"]["solve_hash"]);
    assert_eq!(waited["summary"]["warnings"], result["summary"]["warnings"]);

    // Cancel stops a running solve.
    let started = run(&mut s, "sim.solve", json!({"study_id": "bg-bar", "wait": false, "worker_bin": wb, "cache_dir": cd, "bypass_cache": true}));
    let job_id = started["job_id"].as_str().unwrap().to_owned();
    let cancelled = run(&mut s, "sim.cancel", json!({"job_id": job_id}));
    assert_eq!((cancelled["status"].as_str(), cancelled["cancelled"].as_bool()), (Some("cancelled"), Some(true)), "{cancelled}");
    let after = follow_job(&mut s, &job_id);
    assert_eq!(after.last().unwrap()["status"], "cancelled");
    assert!(after.last().unwrap().get("result").is_none());

    let _ = std::fs::remove_dir_all(&cache_dir);
}
