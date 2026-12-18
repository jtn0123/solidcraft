//! Protocol v3 golden fixture mirrored byte-for-byte from `fea-worker/crates/fx-sim-wire`.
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
