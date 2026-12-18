//! `FXSF` v2 and v3 golden binary fixtures mirrored byte-for-byte from
//! `fea-worker/crates/fx-sim-wire`.
//!
//! Ensures the binary surface field layout never drifts between `fea-worker` and SolidCraft: a
//! field without frame values still writes v2 byte for byte; one whose frames carry a value or a
//! sample index writes v3.

use fx_fea_types::{FieldLocation, SURFACE_FIELD_VERSION, SURFACE_FIELD_VERSION_V2, WireSurfaceField};

const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fxsf_v2_golden.bin");
const GOLDEN_V3_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fxsf_v3_golden.bin");

fn version(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[4], b[5], b[6], b[7]])
}

/// Byte offset of frame `label`'s flags byte in `bytes` (right after the length-prefixed label).
fn flags_offset(bytes: &[u8], label: &str) -> usize {
    let mut prefixed = (label.len() as u32).to_le_bytes().to_vec();
    prefixed.extend_from_slice(label.as_bytes());
    bytes.windows(prefixed.len()).position(|w| w == prefixed.as_slice()).expect("label present") + prefixed.len()
}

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
    assert!(err.contains(&format!("expected {SURFACE_FIELD_VERSION}")), "unexpected v1 rejection message: {err}");
    assert_eq!(err, "unsupported surface field version 1 (expected 3, or 2 without frame values)");
    // A v2 blob has no frame identity, and v2 bytes relabelled v3 or v4 are refused.
    assert!(parsed.frames.iter().all(|f| f.value.is_none() && f.sample_index.is_none()));
    assert!(!parsed.has_frame_values());
    assert_eq!(version(&bytes), SURFACE_FIELD_VERSION_V2);
    let mut relabelled = bytes.clone();
    relabelled[4..8].copy_from_slice(&3u32.to_le_bytes());
    assert!(WireSurfaceField::from_bytes(&relabelled).is_err());
    relabelled[4..8].copy_from_slice(&4u32.to_le_bytes());
    assert!(WireSurfaceField::from_bytes(&relabelled).expect_err("v4 refused").contains("version 4"));
}

#[test]
fn mirrored_fxsf_v3_golden_round_trips_byte_for_byte() {
    let v2 = std::fs::read(GOLDEN_PATH).expect("mirrored fxsf_v2_golden.bin exists");
    let bytes = std::fs::read(GOLDEN_V3_PATH).expect("mirrored fxsf_v3_golden.bin exists");
    assert_eq!(version(&bytes), SURFACE_FIELD_VERSION);
    let parsed = WireSurfaceField::from_bytes(&bytes).expect("golden FXSF v3 decodes into fx-fea-types");
    assert_eq!((parsed.frames[0].label.as_str(), parsed.frames[0].value, parsed.frames[0].sample_index), ("Static", None, None));
    assert_eq!((parsed.frames[1].label.as_str(), parsed.frames[1].value, parsed.frames[1].sample_index), ("100.04 Hz", Some(100.04), Some(3)));
    assert!(parsed.has_frame_values());
    assert_eq!(parsed.to_bytes().expect("re-encodes cleanly"), bytes, "FXSF v3 re-serialization must match fea-worker golden byte-for-byte");
    // v3 adds 13 bytes per frame; frame 1's label grew by 3 bytes ("Mode 1" -> "100.04 Hz").
    assert_eq!(bytes.len(), v2.len() + 2 * 13 + 3);

    // The frozen frame record: flags byte, f64 value, u32 sample index, then max displacement.
    let at = flags_offset(&bytes, "Static");
    assert_eq!(bytes[at], 0);
    assert_eq!(&bytes[at + 1..at + 13], &[0u8; 12]);
    assert_eq!(f32::from_le_bytes([bytes[at + 13], bytes[at + 14], bytes[at + 15], bytes[at + 16]]), 5e-6);
    let at = flags_offset(&bytes, "100.04 Hz");
    assert_eq!(bytes[at], 0b11);
    let mut value = [0u8; 8];
    value.copy_from_slice(&bytes[at + 1..at + 9]);
    assert_eq!(f64::from_le_bytes(value), 100.04);
    assert_eq!(u32::from_le_bytes([bytes[at + 9], bytes[at + 10], bytes[at + 11], bytes[at + 12]]), 3);

    // Dropping the frame identities writes the v2 golden again, byte for byte.
    let mut plain = parsed.clone();
    plain.frames[1].label = "Mode 1".into();
    plain.frames[1].value = None;
    plain.frames[1].sample_index = None;
    assert_eq!(plain.to_bytes().expect("v2 re-encode"), v2);
}

#[test]
fn only_frame_values_switch_the_encoder_to_v3() {
    let v2 = WireSurfaceField::from_bytes(&std::fs::read(GOLDEN_PATH).expect("v2 golden")).expect("v2 decodes");
    // A sample index alone (or a value alone) is enough, and each round-trips on its own.
    for (value, sample_index) in [(None, Some(0)), (Some(0.0), None), (Some(-1.5e-9), Some(u32::MAX))] {
        let mut f = v2.clone();
        f.frames[0].value = value;
        f.frames[0].sample_index = sample_index;
        let bytes = f.to_bytes().expect("encodes");
        assert_eq!(version(&bytes), SURFACE_FIELD_VERSION);
        let back = WireSurfaceField::from_bytes(&bytes).expect("decodes");
        assert_eq!(back, f);
        assert_eq!(back.to_bytes().expect("re-encodes"), bytes);
    }
}

#[test]
fn bad_v3_frame_records_are_refused() {
    let base = std::fs::read(GOLDEN_V3_PATH).expect("v3 golden");
    let none = flags_offset(&base, "Static");
    let both = flags_offset(&base, "100.04 Hz");
    for flags in [4u8, 0x80, 0xFF] {
        let mut b = base.clone();
        b[both] = flags;
        assert!(WireSurfaceField::from_bytes(&b).expect_err("unknown flags").contains("unknown flags"), "{flags:#x}");
    }
    let field = WireSurfaceField::from_bytes(&base).expect("v3 decodes");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut b = base.clone();
        b[both + 1..both + 9].copy_from_slice(&bad.to_le_bytes());
        assert!(WireSurfaceField::from_bytes(&b).expect_err("non-finite").contains("non-finite"), "{bad}");
        let mut f = field.clone();
        f.frames[1].value = Some(bad);
        assert!(f.to_bytes().expect_err("non-finite").contains("non-finite"), "{bad}");
    }
    // An absent value or index stored as anything but zero (even -0.0).
    let mut b = base.clone();
    b[none + 1..none + 9].copy_from_slice(&(-0.0f64).to_le_bytes());
    assert!(WireSurfaceField::from_bytes(&b).expect_err("-0.0").contains("value its flags mark absent"));
    let mut b = base.clone();
    b[none + 9] = 1;
    assert!(WireSurfaceField::from_bytes(&b).expect_err("index").contains("sample index its flags mark absent"));
    for len in 0..base.len() {
        assert!(WireSurfaceField::from_bytes(&base[..len]).is_err(), "prefix of {len} bytes decoded");
    }
    let mut b = base.clone();
    b.push(0);
    assert!(WireSurfaceField::from_bytes(&b).expect_err("trailing").contains("trailing"));
}
