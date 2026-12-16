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
