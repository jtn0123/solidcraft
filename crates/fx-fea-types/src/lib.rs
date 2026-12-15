//! Kernel-free FEA wire protocol and study definition types.
//!
//! # Canonical Units
//! All coordinates and geometry entering [`WireGeometry`] are in **metres (SI)**,
//! stresses/moduli in **pascals (Pa)**, forces in **newtons (N)**, density in
//! **kg/m³**, and acceleration in **m/s²**. SolidCraft's millimetre coordinates
//! (`mm`, `mm²`, `mm³`) are converted exactly once at the SolidCraft -> wire boundary
//! using [`mm_to_m`], [`mm2_to_m2`], and [`mm3_to_m3`].
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Wire protocol version matching `fx-sim-wire` in `fea-worker`.
pub const PROTOCOL_VERSION: u32 = 2;

/// Worker binary & solver identity returned by `fea-worker version --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireWorkerInfo {
    pub protocol_version: u32,
    pub worker_version: String,
    pub worker_git_rev: String,
    pub fieldcraft_rev: String,
}

impl WireWorkerInfo {
    #[must_use]
    pub fn cache_fingerprint(&self) -> String {
        format!("p{}:{}:{}:{}", self.protocol_version, self.worker_version, self.worker_git_rev, self.fieldcraft_rev)
    }
}

/// Reverse-DNS key under `document.metadata` for persisted FEA study definitions.
pub const FEA_METADATA_KEY: &str = "com.jtn0123.fea";

/// Current schema version of the study data stored under [`FEA_METADATA_KEY`].
pub const STUDY_SCHEMA_VERSION: u32 = 1;

/// Maximum serialized size of `document.metadata["com.jtn0123.fea"]` (64 KiB cap).
pub const MAX_METADATA_BYTES: usize = 64 * 1024;

/// Maximum number of studies stored in a single document.
pub const MAX_STUDIES: usize = 64;

/// Maximum number of constraints or loads per study.
pub const MAX_BC_OR_LOADS: usize = 256;

/// Maximum number of face names referenced by a single constraint or load.
pub const MAX_FACES_PER_ITEM: usize = 1024;

pub const MM_TO_M: f64 = 1e-3;
pub const MM2_TO_M2: f64 = 1e-6;
pub const MM3_TO_M3: f64 = 1e-9;

#[inline]
#[must_use]
pub fn mm_to_m(v: [f64; 3]) -> [f64; 3] {
    [v[0] * MM_TO_M, v[1] * MM_TO_M, v[2] * MM_TO_M]
}

#[inline]
#[must_use]
pub fn mm2_to_m2(area_mm2: f64) -> f64 {
    area_mm2 * MM2_TO_M2
}

#[inline]
#[must_use]
pub fn mm3_to_m3(vol_mm3: f64) -> f64 {
    vol_mm3 * MM3_TO_M3
}

/// Top-level immutable analysis job written to `request.json` for `fea-worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireJob {
    pub protocol_version: u32,
    pub job_id: String,
    pub study_id: String,
    pub geometry: WireGeometry,
    pub material: WireMaterial,
    pub mesh: WireMeshSettings,
    pub constraints: Vec<WireConstraint>,
    pub loads: Vec<WireLoad>,
    #[serde(default)]
    pub limits: WireLimits,
}

/// Face-tagged closed boundary triangulation in SI metres, plus exact analytic surfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireGeometry {
    /// Vertex positions in metres.
    pub positions_m: Vec<[f64; 3]>,
    /// Outward-oriented triangles indexing into `positions_m`.
    #[serde(rename = "triangles")]
    pub tri_indices: Vec<[u32; 3]>,
    /// Per-triangle face index into `faces`.
    pub tri_face: Vec<u32>,
    /// Per-face metadata, persistent SolidCraft name, and optional analytic surface.
    pub faces: Vec<WireFace>,
    /// CAD reference volume in m³ (for post-mesh parity checks).
    pub cad_volume_m3: Option<f64>,
    /// Absolute weld tolerance in metres.
    #[serde(default)]
    pub weld_distance_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireFace {
    pub persistent_name: String,
    /// True when SolidCraft history naming fell back to geometric inference.
    #[serde(default)]
    pub inferred: bool,
    /// CAD reference face area in m² (for post-mesh parity checks).
    pub cad_area_m2: Option<f64>,
    pub analytic: Option<WireAnalyticSurface>,
}

/// Analytic surface primitives in SI metres (matching `fieldcraft_mesh::tet::geometry::AnalyticSurface`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAnalyticSurface {
    Plane { point_m: [f64; 3], normal: [f64; 3] },
    Cylinder { origin_m: [f64; 3], axis: [f64; 3], radius_m: f64 },
    Cone { apex_m: [f64; 3], axis: [f64; 3], half_angle_rad: f64 },
    Sphere { center_m: [f64; 3], radius_m: f64 },
    Torus { center_m: [f64; 3], axis: [f64; 3], major_m: f64, minor_m: f64 },
}

/// Isotropic engineering material in SI units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireMaterial {
    pub name: String,
    pub young_pa: f64,
    pub poisson: f64,
    #[serde(default)]
    pub density_kg_m3: Option<f64>,
    #[serde(default)]
    pub yield_pa: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireMeshSettings {
    /// Target element edge length in metres (`None` = automatic).
    #[serde(default)]
    pub target_size_m: Option<f64>,
    /// Quadratic Tet10 (recommended) vs linear Tet4.
    #[serde(default = "default_true")]
    pub quadratic: bool,
    #[serde(default = "default_max_tets")]
    pub max_tets: usize,
}

impl Default for WireMeshSettings {
    fn default() -> Self {
        Self { target_size_m: None, quadratic: true, max_tets: default_max_tets() }
    }
}

fn default_true() -> bool {
    true
}

fn default_max_tets() -> usize {
    500_000
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireConstraint {
    Fixed {
        name: String,
        face_names: Vec<String>,
    },
    Displacement {
        name: String,
        face_names: Vec<String>,
        /// Prescribed displacement in metres (`None` = free).
        values_m: [Option<f64>; 3],
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireLoad {
    /// Total force distributed over faces in newtons (converted to uniform face traction = F / A).
    ForceOnFaces { name: String, face_names: Vec<String>, force_n: [f64; 3] },
    /// Uniform pressure in pascals (positive pushing inward against outward normal).
    Pressure { name: String, face_names: Vec<String>, pressure_pa: f64 },
    /// Body gravity acceleration in m/s².
    Gravity { name: String, acceleration_m_s2: [f64; 3] },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WireLimits {
    #[serde(default)]
    pub max_threads: Option<usize>,
    #[serde(default)]
    pub max_dofs: Option<usize>,
    #[serde(default)]
    pub max_factor_entries: Option<usize>,
}

/// Machine-readable failure classification returned by `fea-worker` in `results/error.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireErrorCode {
    ProtocolMismatch,
    UnknownFace,
    EmptyBoundaryFace,
    UnderConstrained,
    SingularMatrix,
    MeshQuality,
    LimitExceeded,
    InvalidInput,
    Cancelled,
    Internal,
}

/// Structured error payload written to `results/error.json` when `fea-worker` fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireError {
    pub protocol_version: u32,
    pub code: WireErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub free_motions: Vec<String>,
}

/// Coarse execution stage reported on stdout as NDJSON by `fea-worker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireStage {
    Validating,
    Meshing,
    Assembling,
    Solving,
    RecoveringStress,
    WritingResults,
}

/// Live progress update emitted as one JSON line per event on `fea-worker` stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireProgress {
    pub stage: WireStage,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f32>,
}

/// Compact summary written to `results/summary.json` by `fea-worker` and returned to CLI/MCP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireResultSummary {
    pub protocol_version: u32,
    pub job_id: String,
    pub study_id: String,
    pub node_count: usize,
    pub element_count: usize,
    pub dof_count: usize,
    pub equation_count: usize,
    pub factor_entries: usize,
    pub mesh_volume_m3: f64,
    pub cad_volume_error_rel: Option<f64>,
    pub min_scaled_jacobian: f64,
    pub straightened_edges: usize,
    pub unsnapped_vertices: usize,
    pub max_displacement_m: f64,
    pub max_von_mises_pa: f64,
    pub min_safety_factor: Option<f64>,
    pub applied_force_n: [f64; 3],
    pub reaction_force_n: [f64; 3],
    pub equilibrium_error_rel: f64,
    pub strain_energy_j: f64,
    pub mesh_elapsed_ms: u64,
    pub solve_elapsed_ms: u64,
    pub warnings: Vec<String>,
    /// Optional relative filename of the exterior surface result field (`surface_field.bin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_field_file: Option<String>,
    #[serde(default)]
    pub surface_max_von_mises_pa: f64,
    #[serde(default)]
    pub stress_is_nodal_averaged: bool,
    #[serde(default)]
    pub worker_fingerprint: String,
}

pub const SURFACE_FIELD_MAGIC: [u8; 4] = *b"FXSF";
pub const SURFACE_FIELD_VERSION: u32 = 1;
pub const MAX_SURFACE_VERTICES: usize = 10_000_000;
pub const MAX_SURFACE_TRIANGLES: usize = 20_000_000;

/// Compact exterior boundary surface mesh + nodal FEA results in SI units (`surface_field.bin`).
#[derive(Debug, Clone, PartialEq)]
pub struct WireSurfaceField {
    /// Undeformed exterior vertex positions in SI metres (`[x, y, z]`).
    pub positions_m: Vec<[f32; 3]>,
    /// Nodal displacement vectors in SI metres (`[ux, uy, uz]`).
    pub displacements_m: Vec<[f32; 3]>,
    /// Nodal von Mises stress in SI Pascals (`Pa`).
    pub von_mises_pa: Vec<f32>,
    /// Outward-oriented linear display triangles (Tet10 boundary faces subdivided 1 -> 4).
    pub tri_indices: Vec<[u32; 3]>,
    /// Per-triangle CAD face index (into `WireGeometry.faces`).
    pub tri_face: Vec<u32>,
    pub min_von_mises_pa: f32,
    pub max_von_mises_pa: f32,
    pub max_displacement_m: f32,
}

impl WireSurfaceField {
    /// Serialize to a deterministic little-endian binary blob (`FXSF` v1).
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let nv = self.positions_m.len();
        let nt = self.tri_indices.len();
        if self.displacements_m.len() != nv || self.von_mises_pa.len() != nv {
            return Err("WireSurfaceField vertex array length mismatch".into());
        }
        if self.tri_face.len() != nt {
            return Err("WireSurfaceField triangle face tag length mismatch".into());
        }
        if nv > MAX_SURFACE_VERTICES || nt > MAX_SURFACE_TRIANGLES {
            return Err("WireSurfaceField exceeds size limits".into());
        }
        let byte_len = 28 + nv * 28 + nt * 16;
        let mut out = Vec::with_capacity(byte_len);
        out.extend_from_slice(&SURFACE_FIELD_MAGIC);
        out.extend_from_slice(&SURFACE_FIELD_VERSION.to_le_bytes());
        out.extend_from_slice(&(nv as u32).to_le_bytes());
        out.extend_from_slice(&(nt as u32).to_le_bytes());
        out.extend_from_slice(&self.min_von_mises_pa.to_le_bytes());
        out.extend_from_slice(&self.max_von_mises_pa.to_le_bytes());
        out.extend_from_slice(&self.max_displacement_m.to_le_bytes());
        for p in &self.positions_m {
            for c in p {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        for u in &self.displacements_m {
            for c in u {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        for &vm in &self.von_mises_pa {
            out.extend_from_slice(&vm.to_le_bytes());
        }
        for t in &self.tri_indices {
            for idx in t {
                out.extend_from_slice(&idx.to_le_bytes());
            }
        }
        for &face in &self.tri_face {
            out.extend_from_slice(&face.to_le_bytes());
        }
        Ok(out)
    }

    /// Deserialize and validate a little-endian `FXSF` v1 binary blob.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 28 {
            return Err("surface field too short".into());
        }
        if bytes.get(0..4) != Some(SURFACE_FIELD_MAGIC.as_slice()) {
            return Err("invalid surface field magic".into());
        }
        let read_u32 = |off: usize| -> Result<u32, String> {
            let slice = bytes.get(off..off + 4).ok_or("unexpected EOF reading u32")?;
            let arr: [u8; 4] = slice.try_into().map_err(|_| "u32 slice error")?;
            Ok(u32::from_le_bytes(arr))
        };
        let read_f32 = |off: usize| -> Result<f32, String> {
            let slice = bytes.get(off..off + 4).ok_or("unexpected EOF reading f32")?;
            let arr: [u8; 4] = slice.try_into().map_err(|_| "f32 slice error")?;
            Ok(f32::from_le_bytes(arr))
        };
        let version = read_u32(4)?;
        if version != SURFACE_FIELD_VERSION {
            return Err(format!("unsupported surface field version {version}"));
        }
        let nv = read_u32(8)? as usize;
        let nt = read_u32(12)? as usize;
        if nv > MAX_SURFACE_VERTICES || nt > MAX_SURFACE_TRIANGLES {
            return Err("surface field exceeds size limits".into());
        }
        let expected_len =
            28usize.checked_add(nv.saturating_mul(28)).and_then(|n| n.checked_add(nt.saturating_mul(16))).ok_or("surface field size overflow")?;
        if bytes.len() != expected_len {
            return Err(format!("surface field byte length mismatch: got {}, expected {expected_len}", bytes.len()));
        }
        let min_von_mises_pa = read_f32(16)?;
        let max_von_mises_pa = read_f32(20)?;
        let max_displacement_m = read_f32(24)?;
        let mut off = 28usize;

        let mut positions_m = Vec::with_capacity(nv);
        for _ in 0..nv {
            let p = [read_f32(off)?, read_f32(off + 4)?, read_f32(off + 8)?];
            off += 12;
            positions_m.push(p);
        }
        let mut displacements_m = Vec::with_capacity(nv);
        for _ in 0..nv {
            let u = [read_f32(off)?, read_f32(off + 4)?, read_f32(off + 8)?];
            off += 12;
            displacements_m.push(u);
        }
        let mut von_mises_pa = Vec::with_capacity(nv);
        for _ in 0..nv {
            von_mises_pa.push(read_f32(off)?);
            off += 4;
        }
        let mut tri_indices = Vec::with_capacity(nt);
        for _ in 0..nt {
            let t = [read_u32(off)?, read_u32(off + 4)?, read_u32(off + 8)?];
            off += 12;
            if t.iter().any(|&i| (i as usize) >= nv) {
                return Err("surface field triangle index out of bounds".into());
            }
            tri_indices.push(t);
        }
        let mut tri_face = Vec::with_capacity(nt);
        for _ in 0..nt {
            tri_face.push(read_u32(off)?);
            off += 4;
        }
        Ok(Self { positions_m, displacements_m, von_mises_pa, tri_indices, tri_face, min_von_mises_pa, max_von_mises_pa, max_displacement_m })
    }
}

/// 4-stage chained staleness keys: `geometry -> mesh -> stiffness -> solve`.
///
/// - `geometry_hash`: content hash of body triangulation + persistent face names + analytic surfaces only.
/// - `mesh_hash`: `H(geometry_hash, mesh settings)`.
/// - `stiffness_hash`: `H(mesh_hash, material, constraints)`.
/// - `solve_hash`: `H(stiffness_hash, protocol_version, solver_fingerprint, loads)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StalenessKeys {
    pub geometry_hash: String,
    pub mesh_hash: String,
    pub stiffness_hash: String,
    pub solve_hash: String,
}

/// Compact study definition persisted inside `document.metadata["com.jtn0123.fea"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FeaStudy {
    pub id: String,
    pub name: String,
    pub body: String,
    pub material: WireMaterial,
    #[serde(default)]
    pub mesh: WireMeshSettings,
    #[serde(default)]
    pub constraints: Vec<WireConstraint>,
    #[serde(default)]
    pub loads: Vec<WireLoad>,
    #[serde(default)]
    pub limits: WireLimits,
}

/// Top-level payload stored under `document.metadata["com.jtn0123.fea"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FeaDocumentData {
    #[serde(default = "default_study_schema_version")]
    pub version: u32,
    #[serde(default)]
    pub studies: Vec<FeaStudy>,
}

impl Default for FeaDocumentData {
    fn default() -> Self {
        Self { version: STUDY_SCHEMA_VERSION, studies: Vec::new() }
    }
}

fn default_study_schema_version() -> u32 {
    STUDY_SCHEMA_VERSION
}

/// Compute the 4-stage staleness chain (`geometry -> mesh -> stiffness -> solve`) given a
/// precomputed `geometry_hash`, the study definition, and the worker/solver cache fingerprint.
#[must_use]
pub fn compute_staleness_keys(geometry_hash: &str, study: &FeaStudy, solver_fingerprint: &str) -> StalenessKeys {
    let mesh_hash = hash_stage("mesh", geometry_hash, &study.mesh);
    let stiffness_hash = hash_stage("stiffness", &mesh_hash, &(&study.material, &study.constraints));
    let solve_hash = hash_stage("solve", &stiffness_hash, &(PROTOCOL_VERSION, solver_fingerprint, &study.loads));
    StalenessKeys { geometry_hash: geometry_hash.to_owned(), mesh_hash, stiffness_hash, solve_hash }
}

fn hash_stage<T: Serialize>(tag: &str, parent_hash: &str, payload: &T) -> String {
    let mut hasher = Sha256::new();
    hasher.update(tag.as_bytes());
    hasher.update([0u8]);
    hasher.update(parent_hash.as_bytes());
    hasher.update([0u8]);
    if let Ok(bytes) = serde_json::to_vec(payload) {
        hasher.update(bytes);
    }
    hex_encode(&hasher.finalize())
}

/// Lowercase hex encoding without extra dependencies.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_study() -> FeaStudy {
        FeaStudy {
            id: "study-1".into(),
            name: "Axial Bar".into(),
            body: "Body1".into(),
            material: WireMaterial { name: "Steel".into(), young_pa: 200e9, poisson: 0.3, density_kg_m3: Some(7850.0), yield_pa: Some(250e6) },
            mesh: WireMeshSettings { target_size_m: Some(0.005), quadratic: true, max_tets: 100_000 },
            constraints: vec![WireConstraint::Fixed { name: "Clamp".into(), face_names: vec!["F1".into()] }],
            loads: vec![WireLoad::ForceOnFaces { name: "Pull".into(), face_names: vec!["F2".into()], force_n: [1000.0, 0.0, 0.0] }],
            limits: WireLimits::default(),
        }
    }

    #[test]
    fn unit_conversion_helpers_are_exact() {
        assert_eq!(mm_to_m([100.0, 10.0, 10.0]), [0.1, 0.01, 0.01]);
        assert!((mm2_to_m2(100.0) - 1e-4).abs() < 1e-18);
        assert!((mm3_to_m3(10_000.0) - 1e-5).abs() < 1e-20);
    }

    #[test]
    fn staleness_chain_invalidates_only_downstream_stages() {
        let base = sample_study();
        let fp = "p2:0.2.0:abc123:def456";
        let k0 = compute_staleness_keys("geo-aaa", &base, fp);

        // Changing solver fingerprint keeps geometry, mesh, and stiffness hashes identical, changing only solve_hash.
        let k_fp = compute_staleness_keys("geo-aaa", &base, "p2:0.2.1:xyz999:def456");
        assert_eq!(k0.geometry_hash, k_fp.geometry_hash);
        assert_eq!(k0.mesh_hash, k_fp.mesh_hash);
        assert_eq!(k0.stiffness_hash, k_fp.stiffness_hash);
        assert_ne!(k0.solve_hash, k_fp.solve_hash);

        // Changing a load keeps geometry, mesh, and stiffness hashes identical, changing only solve_hash.
        let mut load_changed = base.clone();
        load_changed.loads = vec![WireLoad::ForceOnFaces { name: "Pull".into(), face_names: vec!["F2".into()], force_n: [2000.0, 0.0, 0.0] }];
        let k_load = compute_staleness_keys("geo-aaa", &load_changed, fp);
        assert_eq!(k0.geometry_hash, k_load.geometry_hash);
        assert_eq!(k0.mesh_hash, k_load.mesh_hash);
        assert_eq!(k0.stiffness_hash, k_load.stiffness_hash);
        assert_ne!(k0.solve_hash, k_load.solve_hash);

        // Changing material keeps geometry and mesh hashes, changes stiffness and solve.
        let mut mat_changed = base.clone();
        mat_changed.material.young_pa = 70e9;
        let k_mat = compute_staleness_keys("geo-aaa", &mat_changed, fp);
        assert_eq!(k0.geometry_hash, k_mat.geometry_hash);
        assert_eq!(k0.mesh_hash, k_mat.mesh_hash);
        assert_ne!(k0.stiffness_hash, k_mat.stiffness_hash);
        assert_ne!(k0.solve_hash, k_mat.solve_hash);

        // Changing mesh size keeps geometry hash, changes mesh, stiffness, solve.
        let mut mesh_changed = base.clone();
        mesh_changed.mesh.target_size_m = Some(0.002);
        let k_mesh = compute_staleness_keys("geo-aaa", &mesh_changed, fp);
        assert_eq!(k0.geometry_hash, k_mesh.geometry_hash);
        assert_ne!(k0.mesh_hash, k_mesh.mesh_hash);
        assert_ne!(k0.stiffness_hash, k_mesh.stiffness_hash);
        assert_ne!(k0.solve_hash, k_mesh.solve_hash);

        // Changing geometry changes all four.
        let k_geo = compute_staleness_keys("geo-bbb", &base, fp);
        assert_ne!(k0.geometry_hash, k_geo.geometry_hash);
        assert_ne!(k0.mesh_hash, k_geo.mesh_hash);
        assert_ne!(k0.stiffness_hash, k_geo.stiffness_hash);
        assert_ne!(k0.solve_hash, k_geo.solve_hash);
    }

    #[test]
    fn wire_job_roundtrips_json() {
        let job = WireJob {
            protocol_version: PROTOCOL_VERSION,
            job_id: "j1".into(),
            study_id: "s1".into(),
            geometry: WireGeometry {
                positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]],
                tri_indices: vec![[0, 1, 2]],
                tri_face: vec![0],
                faces: vec![WireFace {
                    persistent_name: "F1".into(),
                    inferred: true,
                    cad_area_m2: None,
                    analytic: Some(WireAnalyticSurface::Plane { point_m: [0.0, 0.0, 0.0], normal: [0.0, 0.0, 1.0] }),
                }],
                cad_volume_m3: Some(1e-5),
                weld_distance_m: 1e-9,
            },
            material: sample_study().material,
            mesh: WireMeshSettings::default(),
            constraints: sample_study().constraints,
            loads: sample_study().loads,
            limits: WireLimits { max_threads: Some(4), max_dofs: Some(500_000), max_factor_entries: Some(50_000_000) },
        };
        let encoded = serde_json::to_string(&job).unwrap();
        let decoded: WireJob = serde_json::from_str(&encoded).unwrap();
        assert_eq!(job, decoded);
    }

    #[test]
    fn protocol_v2_golden_json_roundtrip() {
        let info = WireWorkerInfo {
            protocol_version: PROTOCOL_VERSION,
            worker_version: "0.2.0".into(),
            worker_git_rev: "deadbeef".into(),
            fieldcraft_rev: "cafebabe".into(),
        };
        assert_eq!(info.cache_fingerprint(), "p2:0.2.0:deadbeef:cafebabe");
        let info_json = serde_json::to_string(&info).unwrap();
        assert_eq!(serde_json::from_str::<WireWorkerInfo>(&info_json).unwrap(), info);

        let progress = WireProgress { stage: WireStage::RecoveringStress, message: "Recovering nodal stresses".into(), fraction: Some(0.85) };
        let prog_json = serde_json::to_string(&progress).unwrap();
        assert!(prog_json.contains(r#""stage":"recovering_stress""#));
        assert_eq!(serde_json::from_str::<WireProgress>(&prog_json).unwrap(), progress);

        let err = WireError {
            protocol_version: PROTOCOL_VERSION,
            code: WireErrorCode::UnderConstrained,
            message: "Body is not fully constrained against rigid-body motion".into(),
            owner: Some("Clamp".into()),
            hint: Some("Add a Fixed support or orthogonal displacement constraints".into()),
            free_motions: vec!["translation along Z".into(), "rotation about X".into()],
        };
        let err_json = serde_json::to_string(&err).unwrap();
        assert!(err_json.contains(r#""code":"under_constrained""#));
        assert_eq!(serde_json::from_str::<WireError>(&err_json).unwrap(), err);

        let summary = WireResultSummary {
            protocol_version: PROTOCOL_VERSION,
            job_id: "hash-1".into(),
            study_id: "study-1".into(),
            node_count: 1200,
            element_count: 600,
            dof_count: 3600,
            equation_count: 3500,
            factor_entries: 90_000,
            mesh_volume_m3: 1e-5,
            cad_volume_error_rel: Some(1e-6),
            min_scaled_jacobian: 0.72,
            straightened_edges: 0,
            unsnapped_vertices: 0,
            max_displacement_m: 5e-6,
            max_von_mises_pa: 12e6,
            min_safety_factor: Some(20.8),
            applied_force_n: [1000.0, 0.0, 0.0],
            reaction_force_n: [-1000.0, 0.0, 0.0],
            equilibrium_error_rel: 1e-12,
            strain_energy_j: 0.0025,
            mesh_elapsed_ms: 40,
            solve_elapsed_ms: 15,
            warnings: vec!["Thin wall detected".into()],
            surface_field_file: Some("surface_field.bin".into()),
            surface_max_von_mises_pa: 10e6,
            stress_is_nodal_averaged: true,
            worker_fingerprint: info.cache_fingerprint(),
        };
        let sum_json = serde_json::to_string(&summary).unwrap();
        assert_eq!(serde_json::from_str::<WireResultSummary>(&sum_json).unwrap(), summary);

        // Verify serde defaults allow older summary JSON without the 3 new trailing fields.
        let mut val: serde_json::Value = serde_json::from_str(&sum_json).unwrap();
        let obj = val.as_object_mut().unwrap();
        obj.remove("surface_max_von_mises_pa");
        obj.remove("stress_is_nodal_averaged");
        obj.remove("worker_fingerprint");
        let legacy: WireResultSummary = serde_json::from_value(val).unwrap();
        assert_eq!(legacy.surface_max_von_mises_pa, 0.0);
        assert!(!legacy.stress_is_nodal_averaged);
        assert!(legacy.worker_fingerprint.is_empty());
    }
}
