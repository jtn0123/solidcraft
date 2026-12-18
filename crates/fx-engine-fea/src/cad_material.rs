//! The physical material assigned to a study's CAD body, as an isotropic [`WireMaterial`].
//!
//! A design material with an engineering card supplies its own elastic data; a built-in library
//! material (which carries only a density) supplies typical room-temperature handbook values
//! from [`BUILTIN_ELASTIC`], thermal conductivity, expansion and specific heat included. A body with no
//! assignment, or a material with no isotropic elastic data (wood, the plain "Default"), has
//! none: the study's own `material` is used instead.

use fx_fea_exchange::{AdaptedBody, isotropic_conductivity, isotropic_expansion, usable_specific_heat};
use fx_fea_types::{FeaStudy, WireMaterial};
use solidcraft_doc::physical_material::{Elasticity, PropertyData};
use solidcraft_doc::{Document, ModelState};
use solidcraft_engine::Session;
use solidcraft_exchange::Snapshot;

/// Typical isotropic room-temperature data for the built-in library materials, by library name:
/// `(name, Young's modulus Pa, Poisson's ratio, yield strength Pa, thermal conductivity W/(m·K),
/// coefficient of thermal expansion 1/K, specific heat J/(kg·K))`. Brittle materials have no
/// yield strength (no safety factor is reported for them).
const BUILTIN_ELASTIC: &[(&str, f64, f64, Option<f64>, f64, f64, f64)] = &[
    ("ABS Plastic", 2.2e9, 0.35, Some(40e6), 0.18, 90e-6, 1400.0),
    ("Aluminum", 68.9e9, 0.33, Some(276e6), 167.0, 23.1e-6, 896.0),
    ("Brass", 100e9, 0.34, Some(200e6), 109.0, 19e-6, 380.0),
    ("Cast Iron", 110e9, 0.26, None, 55.0, 10.8e-6, 460.0),
    ("Copper", 117e9, 0.34, Some(70e6), 385.0, 16.5e-6, 385.0),
    ("Glass", 70e9, 0.22, None, 1.05, 8.5e-6, 840.0),
    ("Nylon", 2.7e9, 0.39, Some(70e6), 0.25, 80e-6, 1700.0),
    ("PLA", 3.5e9, 0.36, Some(50e6), 0.13, 68e-6, 1800.0),
    ("Polycarbonate", 2.4e9, 0.37, Some(62e6), 0.20, 65e-6, 1200.0),
    ("Stainless Steel", 193e9, 0.29, Some(215e6), 16.0, 17e-6, 500.0),
    ("Steel", 200e9, 0.30, Some(250e6), 50.0, 12e-6, 490.0),
    ("Titanium", 114e9, 0.34, Some(880e6), 6.7, 8.6e-6, 522.0),
];

/// The material a new study falls back to when its body has none with elastic data.
#[must_use]
pub fn fallback_material() -> WireMaterial {
    WireMaterial {
        hardening_modulus_pa: None,
        name: "Structural Steel".to_owned(),
        young_pa: 200e9,
        poisson: 0.30,
        density_kg_m3: Some(7850.0),
        yield_pa: Some(250e6),
        conductivity_w_m_k: Some(50.0),
        thermal_expansion_1_k: Some(12e-6),
        reference_temp_c: None,
        specific_heat_j_kg_k: Some(490.0),
    }
}

fn usable_density(d: Option<f64>) -> Option<f64> {
    d.filter(|d| d.is_finite() && *d > 0.0 && *d <= 1e6)
}

/// A built-in library material's typical elastic and thermal data, by name (case-insensitive), with the
/// density SolidCraft computes its mass with (kg/m³).
#[must_use]
pub fn builtin_elastic_material(name: &str, density_kg_m3: Option<f64>) -> Option<WireMaterial> {
    let name = name.trim();
    let &(lib_name, young_pa, poisson, yield_pa, conductivity, expansion, specific_heat) =
        BUILTIN_ELASTIC.iter().find(|(n, ..)| n.eq_ignore_ascii_case(name))?;
    Some(WireMaterial {
        hardening_modulus_pa: None,
        name: lib_name.to_owned(),
        young_pa,
        poisson,
        density_kg_m3: usable_density(density_kg_m3),
        yield_pa,
        conductivity_w_m_k: Some(conductivity),
        thermal_expansion_1_k: Some(expansion),
        reference_temp_c: None,
        specific_heat_j_kg_k: Some(specific_heat),
    })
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
    assigned_material_info(doc, doc.resolved_body_material(body))
}

/// The material of the body the world shows as `world` in `doc` evaluated to `model`, read as the
/// solve's snapshot reads it: its definition's (every placement of a part's body shares it, so a
/// copy named `Block (Part:2)` has `Block`'s), else its own name's.
#[must_use]
pub fn cad_material_info_world(doc: &Document, model: &ModelState, world: &str) -> CadMaterialInfo {
    let definition = crate::assembly::list_live_bodies(doc, model).into_iter().find(|e| e.world_name == world).map(|e| e.key.definition);
    let assigned = definition.as_deref().and_then(|d| doc.resolved_body_material(d)).or_else(|| doc.resolved_body_material(world));
    assigned_material_info(doc, assigned)
}

fn assigned_material_info(doc: &Document, assigned: Option<&str>) -> CadMaterialInfo {
    let Some(name) = assigned.and_then(|m| doc.material_name(m)) else {
        return CadMaterialInfo::default();
    };
    // g/cm³ to kg/m³, as the exchange snapshot reports it.
    let density = usable_density(doc.material_density(&name).map(|d| d * 1000.0));
    let from_card = doc.user_material(&name).and_then(|m| m.physical_card.as_ref()).and_then(|card| {
        let mut elastic: Option<(f64, f64)> = None;
        let mut card_density: Option<f64> = None;
        let mut yield_pa: Option<f64> = None;
        let mut conductivity: Option<f64> = None;
        let mut expansion: Option<f64> = None;
        let mut specific_heat: Option<f64> = None;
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
                PropertyData::ThermalConductivity { w_m_k, .. } if conductivity.is_none() => conductivity = isotropic_conductivity(w_m_k),
                PropertyData::ThermalExpansion { per_k, .. } if expansion.is_none() => expansion = isotropic_expansion(per_k),
                PropertyData::SpecificHeat { j_kg_k } if specific_heat.is_none() => specific_heat = usable_specific_heat(*j_kg_k),
                _ => {}
            }
        }
        let (young_pa, poisson) = elastic?;
        Some(WireMaterial {
            hardening_modulus_pa: None,
            name: name.clone(),
            young_pa,
            poisson,
            density_kg_m3: density.or(card_density),
            yield_pa,
            conductivity_w_m_k: conductivity,
            thermal_expansion_1_k: expansion,
            reference_temp_c: None,
            specific_heat_j_kg_k: specific_heat,
        })
    });
    let material = from_card.or_else(|| builtin_elastic_material(&name, density));
    CadMaterialInfo { assigned: Some(name), material }
}

/// The CAD material of world body `body` in the session's design ([`cad_material_info_world`]),
/// when it has isotropic elastic data.
#[must_use]
pub fn cad_material_for_body(session: &Session, body: &str) -> Option<WireMaterial> {
    cad_material_info_world(&session.doc, &session.model.state(), body).material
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
