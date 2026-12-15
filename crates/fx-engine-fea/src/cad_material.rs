//! The physical material assigned to a study's CAD body, as an isotropic [`WireMaterial`].
//!
//! A design material with an engineering card supplies its own elastic data; a built-in library
//! material (which carries only a density) supplies typical room-temperature handbook values
//! from [`BUILTIN_ELASTIC`]. A body with no assignment, or a material with no isotropic elastic
//! data (wood, the plain "Default"), has none: the study's own `material` is used instead.

use fx_fea_exchange::AdaptedBody;
use fx_fea_types::{FeaStudy, WireMaterial};
use solidcraft_doc::Document;
use solidcraft_doc::physical_material::{Elasticity, PropertyData};
use solidcraft_engine::Session;
use solidcraft_exchange::Snapshot;

/// Typical isotropic elastic data for the built-in library materials, by library name:
/// `(name, Young's modulus Pa, Poisson's ratio, yield strength Pa)`. Brittle materials have no
/// yield strength (no safety factor is reported for them).
const BUILTIN_ELASTIC: &[(&str, f64, f64, Option<f64>)] = &[
    ("ABS Plastic", 2.2e9, 0.35, Some(40e6)),
    ("Aluminum", 68.9e9, 0.33, Some(276e6)),
    ("Brass", 100e9, 0.34, Some(200e6)),
    ("Cast Iron", 110e9, 0.26, None),
    ("Copper", 117e9, 0.34, Some(70e6)),
    ("Glass", 70e9, 0.22, None),
    ("Nylon", 2.7e9, 0.39, Some(70e6)),
    ("PLA", 3.5e9, 0.36, Some(50e6)),
    ("Polycarbonate", 2.4e9, 0.37, Some(62e6)),
    ("Stainless Steel", 193e9, 0.29, Some(215e6)),
    ("Steel", 200e9, 0.30, Some(250e6)),
    ("Titanium", 114e9, 0.34, Some(880e6)),
];

/// The material a new study falls back to when its body has none with elastic data.
#[must_use]
pub fn fallback_material() -> WireMaterial {
    WireMaterial { name: "Structural Steel".to_owned(), young_pa: 200e9, poisson: 0.30, density_kg_m3: Some(7850.0), yield_pa: Some(250e6) }
}

fn usable_density(d: Option<f64>) -> Option<f64> {
    d.filter(|d| d.is_finite() && *d > 0.0 && *d <= 1e6)
}

/// A built-in library material's typical elastic data, by name (case-insensitive), with the
/// density SolidCraft computes its mass with (kg/m³).
#[must_use]
pub fn builtin_elastic_material(name: &str, density_kg_m3: Option<f64>) -> Option<WireMaterial> {
    let name = name.trim();
    let &(lib_name, young_pa, poisson, yield_pa) = BUILTIN_ELASTIC.iter().find(|(n, ..)| n.eq_ignore_ascii_case(name))?;
    Some(WireMaterial { name: lib_name.to_owned(), young_pa, poisson, density_kg_m3: usable_density(density_kg_m3), yield_pa })
}

/// What the CAD body says about its material: the assigned material's name (if any) and, when it
/// has isotropic elastic data, the material to solve with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CadMaterialInfo {
    pub assigned: Option<String>,
    pub material: Option<WireMaterial>,
}

/// The material assigned to `body` in `doc` (straight from the design, no evaluation).
#[must_use]
pub fn cad_material_info(doc: &Document, body: &str) -> CadMaterialInfo {
    let Some(name) = doc.resolved_body_material(body).and_then(|m| doc.material_name(m)) else {
        return CadMaterialInfo::default();
    };
    // g/cm³ to kg/m³, as the exchange snapshot reports it.
    let density = usable_density(doc.material_density(&name).map(|d| d * 1000.0));
    let from_card = doc.user_material(&name).and_then(|m| m.physical_card.as_ref()).and_then(|card| {
        let mut elastic: Option<(f64, f64)> = None;
        let mut card_density: Option<f64> = None;
        let mut yield_pa: Option<f64> = None;
        for prop in &card.card().properties {
            match &prop.data {
                PropertyData::Elasticity { model: Elasticity::Isotropic { young_modulus_pa, poisson_ratio } }
                    if elastic.is_none()
                        && young_modulus_pa.is_finite()
                        && *young_modulus_pa > 0.0
                        && poisson_ratio.is_finite()
                        && *poisson_ratio > -1.0
                        && *poisson_ratio < 0.5 =>
                {
                    elastic = Some((*young_modulus_pa, *poisson_ratio));
                }
                PropertyData::Density { kg_m3 } if card_density.is_none() => card_density = usable_density(Some(*kg_m3)),
                PropertyData::YieldStrength { pa } if yield_pa.is_none() && pa.is_finite() && *pa > 0.0 => yield_pa = Some(*pa),
                _ => {}
            }
        }
        let (young_pa, poisson) = elastic?;
        Some(WireMaterial { name: name.clone(), young_pa, poisson, density_kg_m3: density.or(card_density), yield_pa })
    });
    let material = from_card.or_else(|| builtin_elastic_material(&name, density));
    CadMaterialInfo { assigned: Some(name), material }
}

/// The CAD material of `body` in the session's design, when it has isotropic elastic data.
#[must_use]
pub fn cad_material_for_body(session: &Session, body: &str) -> Option<WireMaterial> {
    cad_material_info(&session.doc, body).material
}

/// The CAD material of an adapted snapshot body: its card's elastic data, else the built-in
/// library values for its assigned material.
#[must_use]
pub fn snapshot_cad_material(snapshot: &Snapshot, adapted: &AdaptedBody) -> Option<WireMaterial> {
    adapted.snapshot_material.clone().or_else(|| {
        let body = snapshot.bodies.iter().find(|b| b.name.0 == adapted.body_name)?;
        let name = body.material.as_ref()?;
        let density = snapshot.materials.iter().find(|m| m.name == *name).and_then(|m| m.density_kg_m3);
        builtin_elastic_material(&name.0, density)
    })
}

/// The material `study` solves with: the CAD body's (`cad`) when the study follows it and it has
/// elastic data, else the study's own.
#[must_use]
pub fn effective_material(study: &FeaStudy, cad: Option<&WireMaterial>) -> WireMaterial {
    match cad {
        Some(m) if study.use_cad_material => m.clone(),
        _ => study.material.clone(),
    }
}
