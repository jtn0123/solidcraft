//! `FXSF` v2 golden binary fixture mirrored byte-for-byte from `fea-worker/crates/fx-sim-wire`.
//!
//! Ensures the binary surface field layout never drifts between `fea-worker` and SolidCraft.

use fx_fea_types::{FieldLocation, SURFACE_FIELD_VERSION, WireSurfaceField};

const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fxsf_v2_golden.bin");

#[test]
fn mirrored_fxsf_v2_golden_round_trips_byte_for_byte() {
    let bytes = std::fs::read(GOLDEN_PATH).expect("mirrored fxsf_v2_golden.bin exists");
    let parsed = WireSurfaceField::from_bytes(&bytes).expect("golden FXSF v2 decodes into fx-fea-types");
    assert_eq!(parsed.positions_m.len(), 4);
    assert_eq!(parsed.face_names.len(), 2);
    assert_eq!(parsed.element_edges.len(), 6);
    assert_eq!(parsed.frames.len(), 2);
    assert_eq!(parsed.frames[0].fields[0].location, FieldLocation::Node);
    assert_eq!(parsed.frames[0].fields[1].location, FieldLocation::TriangleCorner);
    assert_eq!(parsed.frames[1].label, "Mode 1");
    assert!(parsed.frames[1].fields.is_empty());

    let reencoded = parsed.to_bytes().expect("re-encodes cleanly");
    assert_eq!(reencoded, bytes, "FXSF v2 re-serialization must match fea-worker golden byte-for-byte");

    // Confirm v1 header is explicitly rejected.
    let mut v1 = bytes.clone();
    v1[4..8].copy_from_slice(&1u32.to_le_bytes());
    let err = WireSurfaceField::from_bytes(&v1).expect_err("v1 FXSF must be rejected");
    assert!(
        err.contains(&format!("expected {SURFACE_FIELD_VERSION}")),
        "unexpected v1 rejection message: {err}"
    );
}
