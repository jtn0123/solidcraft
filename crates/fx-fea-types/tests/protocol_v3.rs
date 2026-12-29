//! Protocol golden fixture (currently v4; filename kept as `protocol_v3_golden.json` for
//! downstream fixture-path compatibility) mirrored byte-for-byte from
//! `fea-worker/crates/fx-sim-wire`.
//!
//! Ensures the wire JSON schema never silently drifts between SolidCraft (`fx-fea-types`) and
//! `fea-worker` (`fx-sim-wire`).

use fx_fea_types::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct GoldenBundle {
    worker_info: WireWorkerInfo,
    job: WireJob,
    progress: WireProgress,
    summary: WireResultSummary,
    error: WireError,
}

const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/protocol_v3_golden.json");

/// Older results have no independent displacement check. An explicit false must survive
/// serialization even when a local stress issue requires review.
#[test]
fn displacement_review_distinguishes_legacy_results_from_checked_displacements() {
    let text = std::fs::read_to_string(GOLDEN_PATH).expect("golden");
    let mut summary = serde_json::from_str::<GoldenBundle>(&text).expect("bundle").summary;
    assert_eq!(summary.displacement_requires_review, None);
    for stress in [false, true] {
        summary.stress_requires_review = stress;
        for movement in [None, Some(false), Some(true)] {
            summary.displacement_requires_review = movement;
            let json = serde_json::to_value(&summary).expect("summary");
            assert_eq!(json.get("displacement_requires_review").is_some(), movement.is_some());
            assert_eq!(json.get("displacement_requires_review").and_then(serde_json::Value::as_bool), movement);
            let restored: WireResultSummary = serde_json::from_value(json).expect("summary parses");
            assert_eq!(restored, summary);
        }
    }
}

fn golden_text(bundle: &GoldenBundle) -> String {
    let mut text = serde_json::to_string_pretty(bundle).expect("bundle serializes");
    text.push('\n');
    text
}

#[test]
fn mirrored_protocol_v3_golden_round_trips_byte_for_byte() {
    let text = std::fs::read_to_string(GOLDEN_PATH).expect("mirrored golden fixture exists");
    let parsed: GoldenBundle = serde_json::from_str(&text).expect("golden fixture parses into fx-fea-types");
    assert_eq!(parsed.worker_info.protocol_version, PROTOCOL_VERSION);
    assert_eq!(parsed.worker_info.capabilities, WORKER_CAPABILITIES.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    assert_eq!(parsed.job.protocol_version, PROTOCOL_VERSION);
    assert_eq!(parsed.summary.protocol_version, PROTOCOL_VERSION);
    assert_eq!(parsed.error.protocol_version, PROTOCOL_VERSION);
    assert_eq!(parsed.summary.worker_fingerprint, parsed.worker_info.cache_fingerprint());
    assert!(parsed.summary.stress_is_nodal_averaged);
    assert_eq!(golden_text(&parsed), text, "re-serialization must match fea-worker golden byte-for-byte");
}

/// Audit fixes D1, F1, H1 and C2 (mirrors `fea-worker`'s
/// `audit_transient_extrema_body_references_and_port_refs_round_trip`): every addition is
/// optional, left out when empty and read back as empty from older JSON, so older results and
/// requests stay byte-identical.
#[test]
fn audit_transient_extrema_body_references_and_port_refs_round_trip() {
    // F1: the final range stays distinct from the all-time range; requested vs actual step.
    let cooling = WireTransientThermalSummary {
        end_time_s: 120.0,
        dt_s: 35.0,
        initial_temp_c: 100.0,
        step_count: 4,
        min_temperature_c: 46.0,
        max_temperature_c: 46.36,
        history: vec![
            WireTimeTempPoint { time_s: 0.0, min_temperature_c: 100.0, max_temperature_c: 100.0 },
            WireTimeTempPoint { time_s: 120.0, min_temperature_c: 46.0, max_temperature_c: 46.36 },
        ],
        actual_dt_s: Some(30.0),
        overall_min_temperature_c: Some(46.0),
        overall_max_temperature_c: Some(100.0),
    };
    let v = serde_json::to_value(&cooling).expect("transient");
    assert_eq!((v["dt_s"].as_f64(), v["actual_dt_s"].as_f64()), (Some(35.0), Some(30.0)));
    assert_eq!((v["max_temperature_c"].as_f64(), v["overall_max_temperature_c"].as_f64()), (Some(46.36), Some(100.0)));
    assert_eq!(serde_json::from_value::<WireTransientThermalSummary>(v).expect("parses"), cooling);
    let older = WireTransientThermalSummary { actual_dt_s: None, overall_min_temperature_c: None, overall_max_temperature_c: None, ..cooling };
    let text = serde_json::to_string(&older).expect("older");
    assert!(!text.contains("actual_dt_s") && !text.contains("overall_"), "{text}");
    assert_eq!(serde_json::from_str::<WireTransientThermalSummary>(&text).expect("older parses"), older);

    // H1: the study's reference is the fallback; each body's effective value is listed.
    let thermal = WireThermalSummary {
        min_temperature_c: 35.0,
        max_temperature_c: 35.0,
        max_heat_flux_w_m2: 0.0,
        total_heat_in_w: 0.0,
        total_heat_out_w: 0.0,
        heat_balance_error_rel: 0.0,
        reference_temp_c: Some(35.0),
        body_reference_temps_c: vec![-10.0, 35.0],
        heat_balance_abs_w: None,
        heat_flow_negligible: false,
        boundary_heat_flows: Vec::new(),
    };
    let v = serde_json::to_value(&thermal).expect("thermal");
    assert_eq!(v["body_reference_temps_c"], serde_json::json!([-10.0, 35.0]));
    assert_eq!(serde_json::from_value::<WireThermalSummary>(v).expect("parses"), thermal);
    let steady = WireThermalSummary { reference_temp_c: None, body_reference_temps_c: Vec::new(), ..thermal };
    let text = serde_json::to_string(&steady).expect("steady");
    assert!(!text.contains("reference"), "{text}");
    assert_eq!(serde_json::from_str::<WireThermalSummary>(&text).expect("steady parses"), steady);

    // C2: body-qualified ports sit beside the plain names and are left out when empty.
    let ports: WireAnalysisType = serde_json::from_value(serde_json::json!({
        "kind": "cfd_flow",
        "mode": "internal",
        "inlet_face_refs": [{ "body": 1, "face": "X_MIN" }],
        "outlet_face_refs": [{ "body": 0, "face": "X_MIN" }]
    }))
    .expect("qualified ports");
    let WireAnalysisType::CfdFlow { inlet_faces, inlet_face_refs, outlet_face_refs, .. } = ports.clone() else {
        panic!("not a CFD study");
    };
    assert!(inlet_faces.is_empty());
    assert_eq!(inlet_face_refs, vec![WireFaceRef { body: 1, face: "X_MIN".into() }]);
    assert_eq!(outlet_face_refs, vec![WireFaceRef { body: 0, face: "X_MIN".into() }]);
    let text = serde_json::to_string(&ports).expect("serializes");
    assert!(text.contains(r#""inlet_face_refs":[{"body":1,"face":"X_MIN"}]"#), "{text}");
    assert_eq!(serde_json::from_str::<WireAnalysisType>(&text).expect("parses"), ports);
    let bare = serde_json::to_string(&serde_json::from_value::<WireAnalysisType>(serde_json::json!({ "kind": "cfd_flow" })).expect("bare"))
        .expect("bare serializes");
    assert!(!bare.contains("face_refs"), "{bare}");
}

/// Protocol v4 additions (mirrors `fea-worker`'s
/// `protocol_v4_capabilities_drop_fatigue_thermal_and_equilibrium_round_trip`).
#[test]
fn protocol_v4_capabilities_drop_fatigue_thermal_and_equilibrium_round_trip() {
    assert_eq!(PROTOCOL_VERSION, 4);
    assert_eq!(STUDY_SCHEMA_VERSION, 1);
    assert_eq!(
        WORKER_CAPABILITIES,
        &[
            "cfd_body_ports",
            "drop_velocity_mode",
            "fatigue_constant_loads",
            "fatigue_design_life_sf",
            "fatigue_measured_curve",
            "fatigue_notch_support",
            "fatigue_per_body",
            "fatigue_scatter",
            "fatigue_signed_stress",
            "fatigue_strength_cycles",
            "shell_offset_end_load",
            "thermal_boundary_heat",
            "volume_aligned_fields",
        ]
    );

    // F1: older worker declaration without `capabilities` still deserializes cleanly.
    let old_info: WireWorkerInfo =
        serde_json::from_str(r#"{"protocol_version":3,"worker_version":"0.1.0","worker_git_rev":"41ff7d21","fieldcraft_rev":"cd61ee70"}"#)
            .expect("older worker info parses");
    assert!(old_info.capabilities.is_empty());
    assert!(!old_info.has_capability(CAP_CFD_BODY_PORTS));
    assert_eq!(old_info.missing_capabilities(&[CAP_CFD_BODY_PORTS]), vec![CAP_CFD_BODY_PORTS]);
    assert!(!serde_json::to_string(&old_info).expect("old info").contains("capabilities"));

    // B1: DropTest velocity_mode and WireDropSummary observed floor contact.
    let old_drop: WireAnalysisType = serde_json::from_value(serde_json::json!({
        "kind": "drop_test",
        "drop_height_m": 1.0,
        "initial_velocity_m_s": [0.0, 0.0, -0.5]
    }))
    .expect("old drop study parses");
    // A study from before `velocity_mode` existed gives none; its non-zero initial velocity
    // replaces the drop height, as the older worker did.
    let WireAnalysisType::DropTest { velocity_mode, .. } = &old_drop else {
        panic!("not a drop test");
    };
    assert_eq!(*velocity_mode, None);
    assert_eq!(old_drop.drop_velocity_mode(), Some(WireDropVelocityMode::ReplaceDropHeight));
    assert!(old_drop.legacy_drop_velocity_warning("old").is_some());
    let replace_drop: WireAnalysisType = serde_json::from_value(serde_json::json!({
        "kind": "drop_test",
        "drop_height_m": 1.0,
        "initial_velocity_m_s": [1.0, 0.0, 0.0],
        "velocity_mode": "replace_drop_height"
    }))
    .expect("replace drop study parses");
    let WireAnalysisType::DropTest { velocity_mode, .. } = replace_drop else {
        panic!("not a drop test");
    };
    assert_eq!(velocity_mode, Some(WireDropVelocityMode::ReplaceDropHeight));

    let no_contact = WireDropSummary {
        impact_velocity_m_s: 0.0,
        duration_s: 0.002,
        increments: 50,
        min_dt_s: 1e-6,
        peak_von_mises_pa: 0.0,
        peak_displacement_m: 0.002,
        peak_contact_force_n: 0.0,
        peak_deceleration_g: 0.0,
        energy_balance_rel: 0.0,
        history: Vec::new(),
        launch_speed_m_s: Some(1.0),
        observed_impact_speed_m_s: None,
        floor_contact_detected: false,
    };
    let text = serde_json::to_string(&no_contact).expect("drop summary");
    assert!(!text.contains("observed_impact_speed_m_s"), "{text}");
    assert_eq!(serde_json::from_str::<WireDropSummary>(&text).expect("drop summary parses"), no_contact);

    // B3 & B5: Fatigue design-life SF, endurance SF, and per-body fatigue results.
    let fatigue = WireFatigueSummary {
        cycle: None,
        load_ratio: 0.0,
        mean_stress: WireMeanStressCorrection::Soderberg,
        min_life_cycles: 149_448.0,
        max_damage: 0.0669,
        min_fatigue_sf: 1.42,
        design_cycles: 10_000.0,
        infinite_life: false,
        life_beyond_cycles: None,
        endurance_safety_factor: Some(0.80),
        body_results: vec![WireFatigueBodySummary {
            body_name: "SteelBar".into(),
            max_von_mises_pa: 150e6,
            max_stress_amplitude_pa: 75e6,
            min_cycles: 1e9,
            max_damage: 0.0,
            min_safety_factor: 1.86,
            endurance_safety_factor: Some(1.86),
            yield_pa: Some(250e6),
            uts_pa: Some(400e6),
        }],
        governing: None,
        median_life_cycles: None,
        notch_estimate: None,
    };
    let text = serde_json::to_string(&fatigue).expect("fatigue");
    assert_eq!(serde_json::from_str::<WireFatigueSummary>(&text).expect("fatigue parses"), fatigue);
    assert!(!text.contains("life_beyond_cycles"), "absent for steels, as from an older worker");
    assert!(!text.contains("\"cycle\""), "previous workers only supplied the static peak");
    let cycle = fx_fea_types::WireFatigueCycle { max_von_mises_pa: 260e6, exceeds_yield: true, reaches_ultimate: false, requires_review: true };
    let checked = WireFatigueSummary { cycle: Some(cycle), ..fatigue.clone() };
    let text = serde_json::to_string(&checked).expect("checked fatigue");
    assert_eq!(serde_json::from_str::<WireFatigueSummary>(&text).expect("cycle parses"), checked);
    let past = WireFatigueSummary { min_life_cycles: 5e8, life_beyond_cycles: Some(5e8), ..fatigue };
    let back: WireFatigueSummary = serde_json::from_str(&serde_json::to_string(&past).expect("fatigue")).expect("fatigue parses");
    assert!(back == past && past.longer_than(5e8) && !past.longer_than(4e8));

    // B10 & B13: Thermal boundary heat flows and negligible-flow flag.
    let thermal = WireThermalSummary {
        min_temperature_c: 35.0,
        max_temperature_c: 35.0,
        max_heat_flux_w_m2: 0.0,
        total_heat_in_w: 0.0,
        total_heat_out_w: 0.0,
        heat_balance_error_rel: 0.0,
        reference_temp_c: None,
        body_reference_temps_c: Vec::new(),
        heat_balance_abs_w: Some(1e-13),
        heat_flow_negligible: true,
        boundary_heat_flows: vec![
            WireBoundaryHeatFlow { name: "Hot".into(), net_heat_w: 2.0 },
            WireBoundaryHeatFlow { name: "Cold".into(), net_heat_w: -2.0 },
        ],
    };
    let text = serde_json::to_string(&thermal).expect("thermal");
    assert_eq!(serde_json::from_str::<WireThermalSummary>(&text).expect("thermal parses"), thermal);

    // B11: Equilibrium force/moment diagnostics on WireResultSummary.
    let golden_text = std::fs::read_to_string(GOLDEN_PATH).expect("golden");
    let mut bundle: GoldenBundle = serde_json::from_str(&golden_text).expect("bundle");
    bundle.summary.equilibrium_force_residual_n = Some(2.9e-9);
    bundle.summary.equilibrium_force_scale_n = Some(1000.0);
    bundle.summary.moment_equilibrium_error_rel = Some(1.2e-12);
    bundle.summary.moment_equilibrium_residual_n_m = Some(1.2e-11);
    let text = serde_json::to_string(&bundle.summary).expect("summary");
    assert_eq!(serde_json::from_str::<WireResultSummary>(&text).expect("summary parses"), bundle.summary);
}
