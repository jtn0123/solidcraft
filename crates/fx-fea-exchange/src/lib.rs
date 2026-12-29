//! Adapter from [`solidcraft_exchange::Snapshot`] to canonical SI [`WireGeometry`].
//!
//! Performs the mm -> m conversion exactly once, maps exact analytic surfaces
//! (`Plane`, `Cylinder`, `Cone`, `Sphere`, `Torus`) without needing `Options::with_record(true)`,
//! propagates [`solidcraft_exchange::Face::inferred`], and computes the deterministic geometry
//! staleness hash over mesh + face names + analytic surfaces only.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use fx_fea_types::{MM_TO_M, WireAnalyticSurface, WireFace, WireGeometry, WireMaterial, hex_encode, mm_to_m, mm3_to_m3};
use sha2::{Digest, Sha256};
use solidcraft_exchange::{Body, Elasticity, Material, Property, Snapshot, Surface};

/// Default absolute weld distance in metres (1 nanometre = 1e-6 mm).
pub const DEFAULT_WELD_DISTANCE_M: f64 = 1e-9;

#[derive(Debug, thiserror::Error)]
pub enum ExchangeAdaptError {
    #[error("body `{0}` not found in exchange snapshot")]
    BodyNotFound(String),
    #[error("body `{0}` is not a closed solid (open/surface mesh cannot be volume-meshed)")]
    BodyNotClosed(String),
    #[error("body `{0}` has no boundary triangles")]
    EmptyMesh(String),
    #[error("body `{0}` contains non-finite coordinate data")]
    NonFiniteGeometry(String),
    #[error("body `{0}` has an invalid CAD volume. Check that it is a closed solid with a finite, positive volume and rebuild it before solving")]
    InvalidCadVolume(String),
    #[error("body `{0}` has inconsistent face metadata: {1}")]
    InvalidFaceTopology(String, String),
}

/// Result of adapting a SolidCraft exchange [`Body`] into canonical SI wire geometry.
#[derive(Debug, Clone)]
pub struct AdaptedBody {
    pub body_name: String,
    pub geometry: WireGeometry,
    /// Deterministic SHA-256 hash over mesh vertices, triangles, face tags, persistent face names,
    /// and analytic surfaces (ignoring visual/non-geometric document metadata).
    pub geometry_hash: String,
    /// Persistent names of faces whose `inferred` flag was true.
    pub inferred_faces: Vec<String>,
    /// Optional isotropic material extracted from the snapshot's material table, if assigned.
    pub snapshot_material: Option<WireMaterial>,
}

/// Adapt the named body (or the sole body if `body_name` is `None` and the snapshot has 1 body)
/// from a [`Snapshot`] into SI [`WireGeometry`].
pub fn adapt_snapshot_body(snapshot: &Snapshot, body_name: Option<&str>) -> Result<AdaptedBody, ExchangeAdaptError> {
    let body = match body_name {
        Some(name) => snapshot.bodies.iter().find(|b| b.name.as_str() == name).ok_or_else(|| ExchangeAdaptError::BodyNotFound(name.to_owned()))?,
        None => {
            if snapshot.bodies.len() == 1 {
                snapshot.bodies.first().ok_or_else(|| ExchangeAdaptError::BodyNotFound("<default>".into()))?
            } else {
                return Err(ExchangeAdaptError::BodyNotFound(format!("expected body name (snapshot has {} bodies)", snapshot.bodies.len())));
            }
        }
    };
    let snapshot_material =
        body.material.as_ref().and_then(|mat_name| snapshot.materials.iter().find(|m| m.name == *mat_name)).and_then(extract_isotropic_material);

    adapt_body(body, snapshot_material)
}

/// Adapt a single [`Body`] from `solidcraft-exchange` into canonical SI [`WireGeometry`].
pub fn adapt_body(body: &Body, snapshot_material: Option<WireMaterial>) -> Result<AdaptedBody, ExchangeAdaptError> {
    if !body.closed {
        return Err(ExchangeAdaptError::BodyNotClosed(body.name.0.clone()));
    }

    let (tri_indices, tri_face) = body.tagged_triangles();
    if tri_indices.is_empty() || body.positions.is_empty() {
        return Err(ExchangeAdaptError::EmptyMesh(body.name.0.clone()));
    }

    let mut positions_m = Vec::with_capacity(body.positions.len());
    for pt in &body.positions {
        let coords = pt.0;
        if !coords.iter().all(|c| c.is_finite()) {
            return Err(ExchangeAdaptError::NonFiniteGeometry(body.name.0.clone()));
        }
        positions_m.push(mm_to_m(coords));
    }

    let mut faces = Vec::with_capacity(body.faces.len());
    let mut inferred_faces = Vec::new();
    let mut seen_names = std::collections::BTreeSet::new();
    for (i, face) in body.faces.iter().enumerate() {
        if face.index.0 as usize != i {
            return Err(ExchangeAdaptError::InvalidFaceTopology(body.name.0.clone(), format!("face at slot {i} has index {}", face.index.0)));
        }
        if face.name.0.trim().is_empty() {
            return Err(ExchangeAdaptError::InvalidFaceTopology(body.name.0.clone(), format!("face {i} has an empty persistent name")));
        }
        if !seen_names.insert(face.name.0.as_str()) {
            return Err(ExchangeAdaptError::InvalidFaceTopology(body.name.0.clone(), format!("duplicate persistent face name `{}`", face.name.0)));
        }
        if face.inferred {
            inferred_faces.push(face.name.0.clone());
        }
        let analytic = convert_surface(&face.surface)?;
        faces.push(WireFace { persistent_name: face.name.0.clone(), inferred: face.inferred, cad_area_m2: None, analytic });
    }
    if let Some(&bad_tag) = tri_face.iter().find(|&&tag| (tag as usize) >= faces.len()) {
        return Err(ExchangeAdaptError::InvalidFaceTopology(
            body.name.0.clone(),
            format!("triangle face tag {bad_tag} out of range (faces={})", faces.len()),
        ));
    }

    // Only actual absence permits the worker to use its faceted reference. Check after conversion too:
    // a positive subnormal in mm³ can become zero in m³.
    let cad_volume_m3 = body.mass.map(|mass| mm3_to_m3(mass.volume));
    if cad_volume_m3.is_some_and(|v| !v.is_finite() || v <= 0.0) {
        return Err(ExchangeAdaptError::InvalidCadVolume(body.name.0.clone()));
    }

    let geometry = WireGeometry { positions_m, tri_indices, tri_face, faces, cad_volume_m3, weld_distance_m: DEFAULT_WELD_DISTANCE_M };
    let geometry_hash = compute_geometry_hash(&geometry);

    Ok(AdaptedBody { body_name: body.name.0.clone(), geometry, geometry_hash, inferred_faces, snapshot_material })
}

/// Map `solidcraft_exchange::Surface` (mm) to `WireAnalyticSurface` (SI metres).
fn convert_surface(surface: &Surface) -> Result<Option<WireAnalyticSurface>, ExchangeAdaptError> {
    let check3 = |v: [f64; 3]| {
        if v.iter().all(|c| c.is_finite()) { Ok(v) } else { Err(ExchangeAdaptError::NonFiniteGeometry("analytic surface vector".into())) }
    };
    let check1 = |v: f64| {
        if v.is_finite() { Ok(v) } else { Err(ExchangeAdaptError::NonFiniteGeometry("analytic surface scalar".into())) }
    };

    match surface {
        Surface::Plane { point, normal } => {
            Ok(Some(WireAnalyticSurface::Plane { point_m: mm_to_m(check3(point.0)?), normal: check3(normal.get())? }))
        }
        Surface::Cylinder { origin, axis, radius } => {
            let r = check1(radius.0)?;
            if r <= 0.0 {
                return Ok(None);
            }
            Ok(Some(WireAnalyticSurface::Cylinder { origin_m: mm_to_m(check3(origin.0)?), axis: check3(axis.get())?, radius_m: r * MM_TO_M }))
        }
        Surface::Cone { apex, axis, half_angle } => {
            let angle = check1(half_angle.0)?;
            if angle <= 0.0 || angle >= std::f64::consts::FRAC_PI_2 {
                return Ok(None);
            }
            Ok(Some(WireAnalyticSurface::Cone { apex_m: mm_to_m(check3(apex.0)?), axis: check3(axis.get())?, half_angle_rad: angle }))
        }
        Surface::Sphere { center, radius } => {
            let r = check1(radius.0)?;
            if r <= 0.0 {
                return Ok(None);
            }
            Ok(Some(WireAnalyticSurface::Sphere { center_m: mm_to_m(check3(center.0)?), radius_m: r * MM_TO_M }))
        }
        Surface::Torus { center, axis, major, minor } => {
            let maj = check1(major.0)?;
            let min = check1(minor.0)?;
            if min <= 0.0 {
                return Ok(None);
            }
            Ok(Some(WireAnalyticSurface::Torus {
                center_m: mm_to_m(check3(center.0)?),
                axis: check3(axis.get())?,
                major_m: maj * MM_TO_M,
                minor_m: min * MM_TO_M,
            }))
        }
        // NURBS and unknown surfaces fall back to piecewise-linear mesh representation in Phase 0/1.
        _ => Ok(None),
    }
}

/// Largest thermal conductivity a material may carry (W/(m·K)).
pub const MAX_CONDUCTIVITY_W_M_K: f64 = 1e6;
/// Largest magnitude a coefficient of thermal expansion may carry (1/K).
pub const MAX_THERMAL_EXPANSION_1_K: f64 = 1e-2;
/// Largest specific heat capacity a material may carry (J/(kg·K)).
pub const MAX_SPECIFIC_HEAT_J_KG_K: f64 = 1e6;
/// Relative tolerance below which three axis values are treated as isotropic (equal).
pub const DIRECTIONAL_THERMAL_REL_TOL: f64 = 1e-9;

/// A directional (anisotropic) 3-axis thermal property on a material card that was collapsed to
/// its scalar arithmetic mean for the isotropic FEA solver.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AveragedDirectionalProperty {
    /// Original three-axis values from the material card (`[axis1, axis2, axis3]`).
    pub source_axes: [f64; 3],
    /// Isotropic scalar arithmetic mean passed to the solver.
    pub average: f64,
}

/// Directional thermal properties on a CAD material card that were collapsed to scalar averages.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DirectionalThermalSummary {
    /// Set when the card's thermal conductivity has unequal axis components (`W/(m·K)`).
    pub conductivity_w_m_k: Option<AveragedDirectionalProperty>,
    /// Set when the card's thermal expansion has unequal axis components (`1/K`).
    pub expansion_1_k: Option<AveragedDirectionalProperty>,
}

impl DirectionalThermalSummary {
    /// Whether any thermal property on the card had unequal directional components.
    #[must_use]
    pub fn has_anisotropy(&self) -> bool {
        self.conductivity_w_m_k.is_some() || self.expansion_1_k.is_some()
    }
}

/// A card's specific heat capacity, when finite and in `(0, 1e6]` J/(kg·K).
#[must_use]
pub fn usable_specific_heat(j_kg_k: f64) -> Option<f64> {
    (j_kg_k.is_finite() && j_kg_k > 0.0 && j_kg_k <= MAX_SPECIFIC_HEAT_J_KG_K).then_some(j_kg_k)
}

/// Whether three finite axis components differ beyond floating-point noise (relative to the
/// largest component magnitude, or an absolute floor near zero).
#[must_use]
pub fn has_unequal_axes(v: &[f64; 3]) -> bool {
    if !v.iter().all(|c| c.is_finite()) {
        return false;
    }
    let min = v[0].min(v[1]).min(v[2]);
    let max = v[0].max(v[1]).max(v[2]);
    let scale = v[0].abs().max(v[1].abs()).max(v[2].abs());
    let tol = (scale * DIRECTIONAL_THERMAL_REL_TOL).max(1e-18);
    (max - min) > tol
}

/// The isotropic (axis-averaged) thermal conductivity of a card's three axis values, when every
/// value is finite and the average lies in `(0, 1e6]` W/(m·K).
#[must_use]
pub fn isotropic_conductivity(w_m_k: &[f64; 3]) -> Option<f64> {
    axis_average(w_m_k).filter(|k| *k > 0.0 && *k <= MAX_CONDUCTIVITY_W_M_K)
}

/// Detect whether `w_m_k` is a usable thermal conductivity with unequal directional components,
/// returning both the source axes and the scalar average sent to the solver.
#[must_use]
pub fn directional_conductivity(w_m_k: &[f64; 3]) -> Option<AveragedDirectionalProperty> {
    let average = isotropic_conductivity(w_m_k)?;
    has_unequal_axes(w_m_k).then_some(AveragedDirectionalProperty { source_axes: *w_m_k, average })
}

/// The isotropic (axis-averaged) coefficient of thermal expansion of a card's three axis values,
/// when every value is finite and the average lies in `[-1e-2, 1e-2]` 1/K.
#[must_use]
pub fn isotropic_expansion(per_k: &[f64; 3]) -> Option<f64> {
    axis_average(per_k).filter(|a| a.abs() <= MAX_THERMAL_EXPANSION_1_K)
}

/// Detect whether `per_k` is a usable coefficient of thermal expansion with unequal directional
/// components, returning both the source axes and the scalar average sent to the solver.
#[must_use]
pub fn directional_expansion(per_k: &[f64; 3]) -> Option<AveragedDirectionalProperty> {
    let average = isotropic_expansion(per_k)?;
    has_unequal_axes(per_k).then_some(AveragedDirectionalProperty { source_axes: *per_k, average })
}

fn axis_average(v: &[f64; 3]) -> Option<f64> {
    v.iter().all(|c| c.is_finite()).then(|| v.iter().sum::<f64>() / 3.0).filter(|a| a.is_finite())
}

/// Extract directional (unequal-axis) thermal properties from an exchange [`Material`] card,
/// following the exact first-valid property selection of [`extract_isotropic_material`].
#[must_use]
pub fn extract_directional_thermal(mat: &Material) -> DirectionalThermalSummary {
    let mut seen_conductivity = false;
    let mut seen_expansion = false;
    let mut out = DirectionalThermalSummary::default();
    for prop in &mat.properties {
        match &prop.property {
            Property::ThermalConductivity { w_m_k, .. } if !seen_conductivity => {
                if let Some(average) = isotropic_conductivity(w_m_k) {
                    seen_conductivity = true;
                    if has_unequal_axes(w_m_k) {
                        out.conductivity_w_m_k = Some(AveragedDirectionalProperty { source_axes: *w_m_k, average });
                    }
                }
            }
            Property::ThermalExpansion { per_k, .. } if !seen_expansion => {
                if let Some(average) = isotropic_expansion(per_k) {
                    seen_expansion = true;
                    if has_unequal_axes(per_k) {
                        out.expansion_1_k = Some(AveragedDirectionalProperty { source_axes: *per_k, average });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Extract an isotropic [`WireMaterial`] from a `solidcraft-exchange` [`Material`] card if it
/// specifies valid Young's modulus and Poisson's ratio (thermal conductivity and expansion are
/// picked up, axis-averaged, and the specific heat as is, when the card has them).
#[must_use]
pub fn extract_isotropic_material(mat: &Material) -> Option<WireMaterial> {
    let mut young_pa: Option<f64> = None;
    let mut poisson: Option<f64> = None;
    let mut density_kg_m3: Option<f64> = mat.density_kg_m3.filter(|d| d.is_finite() && *d > 0.0);
    let mut yield_pa: Option<f64> = None;
    let mut conductivity_w_m_k: Option<f64> = None;
    let mut thermal_expansion_1_k: Option<f64> = None;
    let mut specific_heat_j_kg_k: Option<f64> = None;

    for prop in &mat.properties {
        match &prop.property {
            Property::Elasticity { elasticity: Elasticity::Isotropic { young_modulus_pa, poisson_ratio } }
                if young_modulus_pa.is_finite()
                    && *young_modulus_pa > 0.0
                    && poisson_ratio.is_finite()
                    && *poisson_ratio > -1.0
                    && *poisson_ratio < 0.5 =>
            {
                young_pa = Some(*young_modulus_pa);
                poisson = Some(*poisson_ratio);
            }
            Property::Density { kg_m3 } if density_kg_m3.is_none() && kg_m3.is_finite() && *kg_m3 > 0.0 => {
                density_kg_m3 = Some(*kg_m3);
            }
            Property::YieldStrength { pa } if yield_pa.is_none() && pa.is_finite() && *pa > 0.0 => {
                yield_pa = Some(*pa);
            }
            Property::ThermalConductivity { w_m_k, .. } if conductivity_w_m_k.is_none() => {
                conductivity_w_m_k = isotropic_conductivity(w_m_k);
            }
            Property::ThermalExpansion { per_k, .. } if thermal_expansion_1_k.is_none() => {
                thermal_expansion_1_k = isotropic_expansion(per_k);
            }
            Property::SpecificHeat { j_kg_k } if specific_heat_j_kg_k.is_none() => {
                specific_heat_j_kg_k = usable_specific_heat(*j_kg_k);
            }
            _ => {}
        }
    }

    Some(WireMaterial {
        hardening_modulus_pa: None,
        name: mat.name.0.clone(),
        young_pa: young_pa?,
        poisson: poisson?,
        density_kg_m3,
        yield_pa,
        conductivity_w_m_k,
        thermal_expansion_1_k,
        reference_temp_c: None,
        specific_heat_j_kg_k,
    })
}

/// Deterministic content hash over positions, triangle connectivity, per-triangle face tags,
/// persistent face names, and analytic surface definitions. The CAD volume qualifies the solid mesh
/// separately, so it first contributes to the mesh key.
#[must_use]
pub fn compute_geometry_hash(geo: &WireGeometry) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"fx-fea-geometry-v1\0");
    hasher.update((geo.positions_m.len() as u64).to_le_bytes());
    for pos in &geo.positions_m {
        for &coord in pos {
            let bits = if coord == 0.0 { 0.0_f64.to_bits() } else { coord.to_bits() };
            hasher.update(bits.to_le_bytes());
        }
    }
    hasher.update((geo.tri_indices.len() as u64).to_le_bytes());
    for tri in &geo.tri_indices {
        for &idx in tri {
            hasher.update(idx.to_le_bytes());
        }
    }
    hasher.update((geo.tri_face.len() as u64).to_le_bytes());
    for &tag in &geo.tri_face {
        hasher.update(tag.to_le_bytes());
    }
    hasher.update((geo.faces.len() as u64).to_le_bytes());
    for face in &geo.faces {
        hasher.update((face.persistent_name.len() as u64).to_le_bytes());
        hasher.update(face.persistent_name.as_bytes());
        hasher.update([u8::from(face.inferred)]);
        if let Some(analytic) = face.analytic {
            hash_analytic(&mut hasher, analytic);
        } else {
            hasher.update([0u8]);
        }
    }
    hex_encode(&hasher.finalize())
}

fn hash_f64(hasher: &mut Sha256, v: f64) {
    let bits = if v == 0.0 { 0.0_f64.to_bits() } else { v.to_bits() };
    hasher.update(bits.to_le_bytes());
}

fn hash_f64x3(hasher: &mut Sha256, v: [f64; 3]) {
    for c in v {
        hash_f64(hasher, c);
    }
}

fn hash_analytic(hasher: &mut Sha256, a: WireAnalyticSurface) {
    match a {
        WireAnalyticSurface::Plane { point_m, normal } => {
            hasher.update([1u8]);
            hash_f64x3(hasher, point_m);
            hash_f64x3(hasher, normal);
        }
        WireAnalyticSurface::Cylinder { origin_m, axis, radius_m } => {
            hasher.update([2u8]);
            hash_f64x3(hasher, origin_m);
            hash_f64x3(hasher, axis);
            hash_f64(hasher, radius_m);
        }
        WireAnalyticSurface::Cone { apex_m, axis, half_angle_rad } => {
            hasher.update([3u8]);
            hash_f64x3(hasher, apex_m);
            hash_f64x3(hasher, axis);
            hash_f64(hasher, half_angle_rad);
        }
        WireAnalyticSurface::Sphere { center_m, radius_m } => {
            hasher.update([4u8]);
            hash_f64x3(hasher, center_m);
            hash_f64(hasher, radius_m);
        }
        WireAnalyticSurface::Torus { center_m, axis, major_m, minor_m } => {
            hasher.update([5u8]);
            hash_f64x3(hasher, center_m);
            hash_f64x3(hasher, axis);
            hash_f64(hasher, major_m);
            hash_f64(hasher, minor_m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use solidcraft_exchange::{BodyName, Direction, Face, FaceIndex, FaceName, Mass, MeshVertex, Mm, Point, Radians};

    fn make_test_body() -> Body {
        let mut body = Body::default();
        body.name = BodyName("Part1".into());
        body.closed = true;
        body.positions = vec![Point([0.0, 0.0, 0.0]), Point([100.0, 0.0, 0.0]), Point([0.0, 10.0, 0.0]), Point([0.0, 0.0, 10.0])];
        let mut f0 = Face::default();
        f0.index = FaceIndex(0);
        f0.name = FaceName("Box1.X-".into());
        f0.surface = Surface::Plane { point: Point([0.0, 0.0, 0.0]), normal: Direction::new([-1.0, 0.0, 0.0]).unwrap() };
        f0.triangles = vec![[MeshVertex(0), MeshVertex(1), MeshVertex(2)]];
        f0.inferred = false;

        let mut f1 = Face::default();
        f1.index = FaceIndex(1);
        f1.name = FaceName("Cyl1.Wall".into());
        f1.surface = Surface::Cylinder { origin: Point([10.0, 20.0, 0.0]), axis: Direction::Z, radius: Mm(25.0) };
        f1.triangles = vec![[MeshVertex(0), MeshVertex(2), MeshVertex(3)]];
        f1.inferred = true;

        let mut f2 = Face::default();
        f2.index = FaceIndex(2);
        f2.name = FaceName("Cone1.Wall".into());
        f2.surface = Surface::Cone { apex: Point([0.0, 0.0, 50.0]), axis: Direction::Z, half_angle: Radians(0.5) };
        f2.triangles = vec![[MeshVertex(1), MeshVertex(3), MeshVertex(2)]];

        let mut f3 = Face::default();
        f3.index = FaceIndex(3);
        f3.name = FaceName("Sphere1.Wall".into());
        f3.surface = Surface::Sphere { center: Point([0.0, 0.0, 0.0]), radius: Mm(15.0) };
        f3.triangles = vec![[MeshVertex(0), MeshVertex(3), MeshVertex(1)]];

        let mut f4 = Face::default();
        f4.index = FaceIndex(4);
        f4.name = FaceName("Torus1.Wall".into());
        f4.surface = Surface::Torus { center: Point([0.0, 0.0, 0.0]), axis: Direction::Z, major: Mm(30.0), minor: Mm(5.0) };
        f4.triangles = vec![];

        body.faces = vec![f0, f1, f2, f3, f4];
        let mut mass = Mass::default();
        mass.volume = 10_000.0;
        mass.area = 4_200.0;
        body.mass = Some(mass);
        body
    }

    #[test]
    fn converts_units_analytics_and_inferred_flags() {
        let body = make_test_body();
        let adapted = adapt_body(&body, None).unwrap();
        assert_eq!(adapted.body_name, "Part1");
        assert_eq!(adapted.geometry.positions_m[1], [0.1, 0.0, 0.0]);
        assert!((adapted.geometry.cad_volume_m3.unwrap() - 1e-5).abs() < 1e-18);
        assert_eq!(adapted.inferred_faces, vec!["Cyl1.Wall"]);
        assert!(adapted.geometry.faces[1].inferred);
        assert!(!adapted.geometry.faces[0].inferred);

        match adapted.geometry.faces[1].analytic {
            Some(WireAnalyticSurface::Cylinder { origin_m, axis, radius_m }) => {
                assert_eq!(origin_m, [0.01, 0.02, 0.0]);
                assert_eq!(axis, [0.0, 0.0, 1.0]);
                assert!((radius_m - 0.025).abs() < 1e-15);
            }
            other => panic!("expected Cylinder, got {other:?}"),
        }
        assert!(matches!(adapted.geometry.faces[2].analytic, Some(WireAnalyticSurface::Cone { .. })));
        assert!(matches!(adapted.geometry.faces[3].analytic, Some(WireAnalyticSurface::Sphere { .. })));
        assert!(matches!(adapted.geometry.faces[4].analytic, Some(WireAnalyticSurface::Torus { .. })));
    }

    #[test]
    fn rejects_open_body() {
        let mut body = make_test_body();
        body.closed = false;
        assert!(matches!(adapt_body(&body, None), Err(ExchangeAdaptError::BodyNotClosed(_))));
    }

    #[test]
    fn geometry_hash_is_deterministic() {
        let body = make_test_body();
        let a = adapt_body(&body, None).unwrap();
        let b = adapt_body(&body, None).unwrap();
        assert_eq!(a.geometry_hash, b.geometry_hash);
        assert_eq!(a.geometry_hash.len(), 64);
    }

    #[test]
    fn cad_volume_must_be_valid_or_truly_absent_and_does_not_change_geometry() {
        let mut body = make_test_body();
        let initial = adapt_body(&body, None).unwrap();
        body.mass.as_mut().unwrap().volume *= 2.0;
        let changed = adapt_body(&body, None).unwrap();
        assert_eq!(changed.geometry_hash, initial.geometry_hash);
        assert_ne!(changed.geometry.cad_volume_m3, initial.geometry.cad_volume_m3);
        for volume in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, -0.0, 0.0, f64::from_bits(1)] {
            body.mass.as_mut().unwrap().volume = volume;
            let error = adapt_body(&body, None).unwrap_err();
            assert!(matches!(&error, ExchangeAdaptError::InvalidCadVolume(name) if name == "Part1"), "{volume}: {error}");
            assert!(error.to_string().contains("closed solid"), "{error}");
        }
        body.mass = None;
        let absent = adapt_body(&body, None).unwrap();
        assert_eq!(absent.geometry.cad_volume_m3, None);
        assert_eq!(absent.geometry_hash, initial.geometry_hash);
    }

    fn card(props: Vec<Property>) -> Material {
        let mut m = Material::default();
        m.name = solidcraft_exchange::MaterialName("Card".into());
        m.properties = props
            .into_iter()
            .map(|property| {
                let mut p = solidcraft_exchange::MaterialProperty::default();
                p.property = property;
                p
            })
            .collect();
        m
    }

    #[test]
    fn isotropic_material_picks_up_thermal_card_properties() {
        let elastic = Property::Elasticity { elasticity: Elasticity::Isotropic { young_modulus_pa: 70e9, poisson_ratio: 0.33 } };
        let axes = solidcraft_exchange::MaterialAxes::default();
        let m = extract_isotropic_material(&card(vec![
            elastic.clone(),
            Property::ThermalConductivity { w_m_k: [160.0, 170.0, 171.0], axes },
            Property::ThermalExpansion { per_k: [23e-6; 3], axes },
            Property::SpecificHeat { j_kg_k: 896.0 },
        ]))
        .unwrap();
        assert_eq!(m.specific_heat_j_kg_k, Some(896.0));
        assert!((m.conductivity_w_m_k.unwrap() - 167.0).abs() < 1e-9, "axis average");
        assert!((m.thermal_expansion_1_k.unwrap() - 23e-6).abs() < 1e-18);
        assert_eq!(m.reference_temp_c, None);

        let plain = extract_isotropic_material(&card(vec![elastic.clone()])).unwrap();
        assert_eq!((plain.conductivity_w_m_k, plain.thermal_expansion_1_k, plain.specific_heat_j_kg_k), (None, None, None));

        // Hostile values are dropped, not passed to the solver.
        let hostile = extract_isotropic_material(&card(vec![
            elastic,
            Property::ThermalConductivity { w_m_k: [f64::NAN, 1.0, 1.0], axes },
            Property::ThermalExpansion { per_k: [1.0, 1.0, 1.0], axes },
            Property::SpecificHeat { j_kg_k: f64::NAN },
        ]))
        .unwrap();
        assert_eq!((hostile.conductivity_w_m_k, hostile.thermal_expansion_1_k, hostile.specific_heat_j_kg_k), (None, None, None));
        for bad in [0.0, -1.0, 2e6, f64::INFINITY] {
            assert_eq!(usable_specific_heat(bad), None, "{bad}");
        }
        assert_eq!(usable_specific_heat(1e6), Some(1e6));
        assert_eq!(isotropic_conductivity(&[-1.0, -1.0, -1.0]), None);
        assert_eq!(isotropic_conductivity(&[2e6, 2e6, 2e6]), None);
        assert_eq!(isotropic_expansion(&[-5e-6, -5e-6, -5e-6]), Some(-5e-6));
        assert_eq!(isotropic_expansion(&[f64::INFINITY, 0.0, 0.0]), None);
    }

    #[test]
    fn directional_thermal_detection_reports_unequal_axes_and_skips_isotropic_cards() {
        let elastic = Property::Elasticity { elasticity: Elasticity::Isotropic { young_modulus_pa: 70e9, poisson_ratio: 0.33 } };
        let axes = solidcraft_exchange::MaterialAxes::default();

        // Isotropic card: no directional disclosure.
        let iso = extract_directional_thermal(&card(vec![
            elastic.clone(),
            Property::ThermalConductivity { w_m_k: [167.0, 167.0, 167.0], axes },
            Property::ThermalExpansion { per_k: [23.1e-6, 23.1e-6, 23.1e-6], axes },
        ]));
        assert!(!iso.has_anisotropy());
        assert_eq!(iso, DirectionalThermalSummary::default());

        // Anisotropic card matching A3 replay: [400, 1, 1] -> 134 and [1e-6, 5e-5, 5e-5] -> 3.3667e-5.
        let aniso = extract_directional_thermal(&card(vec![
            elastic.clone(),
            Property::ThermalConductivity { w_m_k: [400.0, 1.0, 1.0], axes },
            Property::ThermalExpansion { per_k: [1e-6, 5e-5, 5e-5], axes },
        ]));
        assert!(aniso.has_anisotropy());
        let k = aniso.conductivity_w_m_k.unwrap();
        assert_eq!(k.source_axes, [400.0, 1.0, 1.0]);
        assert!((k.average - 134.0).abs() < 1e-12);
        let a = aniso.expansion_1_k.unwrap();
        assert_eq!(a.source_axes, [1e-6, 5e-5, 5e-5]);
        assert!((a.average - (1e-6 + 5e-5 + 5e-5) / 3.0).abs() < 1e-18);

        // First invalid property is skipped just as in `extract_isotropic_material`.
        let fallback_second = extract_directional_thermal(&card(vec![
            elastic,
            Property::ThermalConductivity { w_m_k: [f64::NAN, 1.0, 1.0], axes },
            Property::ThermalConductivity { w_m_k: [10.0, 20.0, 30.0], axes },
        ]));
        assert_eq!(fallback_second.conductivity_w_m_k.unwrap().source_axes, [10.0, 20.0, 30.0]);
        assert!(!has_unequal_axes(&[f64::NAN, 1.0, 2.0]));
        assert!(!has_unequal_axes(&[0.0, 0.0, 0.0]));
    }
}
