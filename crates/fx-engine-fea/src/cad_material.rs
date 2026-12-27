//! The physical material assigned to a study's CAD body, as an isotropic [`WireMaterial`].
//!
//! A design material with an engineering card supplies its own elastic data; a built-in library
//! material (which carries only a density) supplies typical room-temperature handbook values
//! from [`BUILTIN_ELASTIC`], thermal conductivity, expansion and specific heat included. A body with no
//! assignment, or a material with no isotropic elastic data (wood, the plain "Default"), has
//! none: the study's own `material` is used instead.

use fx_fea_exchange::{
    AdaptedBody, directional_conductivity, directional_expansion, extract_directional_thermal, isotropic_conductivity, isotropic_expansion,
    usable_specific_heat,
};
pub use fx_fea_exchange::{AveragedDirectionalProperty, DirectionalThermalSummary};
use fx_fea_types::{FeaStudy, WireAnalysisType, WireMaterial};
use solidcraft_doc::physical_material::{Elasticity, PropertyData};
use solidcraft_doc::{Document, ModelState};
use solidcraft_engine::Session;
use solidcraft_exchange::Snapshot;

use crate::material_needs as needs;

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
pub fn snapshot_cad_material(snapshot: &Snapshot, adapted: &AdaptedBody) -> CadMaterialInfo {
    let name = snapshot.bodies.iter().find(|b| b.name.0 == adapted.body_name).and_then(|b| b.material.as_ref());
    let material = adapted.snapshot_material.clone().or_else(|| {
        let name = name?;
        let density = snapshot.materials.iter().find(|m| m.name == *name).and_then(|m| m.density_kg_m3);
        builtin_elastic_material(&name.0, density)
    });
    CadMaterialInfo { assigned: name.map(|n| n.0.clone()), material }
}

/// Directional (unequal-axis) thermal properties on `body`'s CAD material card in `doc` (straight
/// from the design, no evaluation), when that card supplies usable isotropic elastic data.
#[must_use]
pub fn cad_directional_thermal(doc: &Document, body: &str) -> DirectionalThermalSummary {
    assigned_directional_thermal(doc, doc.resolved_body_material(body))
}

/// Directional (unequal-axis) thermal properties of world body `world` in `doc` evaluated to
/// `model`, resolved through its definition name as [`cad_material_info_world`] does.
#[must_use]
pub fn cad_directional_thermal_world(doc: &Document, model: &ModelState, world: &str) -> DirectionalThermalSummary {
    let definition = crate::assembly::list_live_bodies(doc, model).into_iter().find(|e| e.world_name == world).map(|e| e.key.definition);
    let assigned = definition.as_deref().and_then(|d| doc.resolved_body_material(d)).or_else(|| doc.resolved_body_material(world));
    assigned_directional_thermal(doc, assigned)
}

fn assigned_directional_thermal(doc: &Document, assigned: Option<&str>) -> DirectionalThermalSummary {
    let Some(name) = assigned.and_then(|m| doc.material_name(m)) else {
        return DirectionalThermalSummary::default();
    };
    let Some(card) = doc.user_material(&name).and_then(|m| m.physical_card.as_ref()) else {
        return DirectionalThermalSummary::default();
    };
    let mut has_isotropic_elastic = false;
    let mut seen_conductivity = false;
    let mut seen_expansion = false;
    let mut out = DirectionalThermalSummary::default();
    for prop in &card.card().properties {
        match &prop.data {
            PropertyData::Elasticity { model: Elasticity::Isotropic { young_modulus_pa, poisson_ratio } }
                if young_modulus_pa.is_finite()
                    && *young_modulus_pa > 0.0
                    && poisson_ratio.is_finite()
                    && *poisson_ratio > -1.0
                    && *poisson_ratio < 0.5 =>
            {
                has_isotropic_elastic = true;
            }
            PropertyData::ThermalConductivity { w_m_k, .. } if !seen_conductivity && isotropic_conductivity(w_m_k).is_some() => {
                seen_conductivity = true;
                out.conductivity_w_m_k = directional_conductivity(w_m_k);
            }
            PropertyData::ThermalExpansion { per_k, .. } if !seen_expansion && isotropic_expansion(per_k).is_some() => {
                seen_expansion = true;
                out.expansion_1_k = directional_expansion(per_k);
            }
            _ => {}
        }
    }
    if has_isotropic_elastic { out } else { DirectionalThermalSummary::default() }
}

/// Directional (unequal-axis) thermal properties on an adapted snapshot body's CAD material card,
/// when that body's solved material comes from its card rather than a built-in library preset.
#[must_use]
pub fn snapshot_directional_thermal(snapshot: &Snapshot, adapted: &AdaptedBody) -> DirectionalThermalSummary {
    if adapted.snapshot_material.is_none() {
        return DirectionalThermalSummary::default();
    }
    let Some(body) = snapshot.bodies.iter().find(|b| b.name.0 == adapted.body_name) else {
        return DirectionalThermalSummary::default();
    };
    let Some(name) = body.material.as_ref() else {
        return DirectionalThermalSummary::default();
    };
    let Some(mat) = snapshot.materials.iter().find(|m| m.name == *name) else {
        return DirectionalThermalSummary::default();
    };
    extract_directional_thermal(mat)
}

fn fmt_thermal_scalar(v: f64) -> String {
    if !v.is_finite() {
        return format!("{v}");
    }
    let v = if v == 0.0 { 0.0 } else { v };
    let abs = v.abs();
    if abs == 0.0 {
        "0".to_owned()
    } else if (1e-3..1e6).contains(&abs) {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        format!("{v:.4e}")
    }
}

fn fmt_thermal_axes(axes: [f64; 3]) -> String {
    format!("[{}, {}, {}]", fmt_thermal_scalar(axes[0]), fmt_thermal_scalar(axes[1]), fmt_thermal_scalar(axes[2]))
}

/// Disclosure warning when a CAD material card's directional thermal conductivity was collapsed
/// to an isotropic scalar average.
#[must_use]
pub fn directional_conductivity_warning(body: &str, material_name: &str, prop: AveragedDirectionalProperty) -> String {
    format!(
        "Body `{body}` uses CAD material `{material_name}` with directional thermal conductivity {} W/(m·K), \
         averaged to isotropic {} W/(m·K): the solver assumes isotropic heat conduction (set an explicit scalar material override to acknowledge or adjust)",
        fmt_thermal_axes(prop.source_axes),
        fmt_thermal_scalar(prop.average)
    )
}

/// Disclosure warning when a CAD material card's directional thermal expansion coefficient was
/// collapsed to an isotropic scalar average.
#[must_use]
pub fn directional_expansion_warning(body: &str, material_name: &str, prop: AveragedDirectionalProperty) -> String {
    format!(
        "Body `{body}` uses CAD material `{material_name}` with directional thermal expansion {} 1/K, \
         averaged to isotropic {} 1/K: the solver assumes isotropic thermal expansion (set an explicit scalar material override to acknowledge or adjust)",
        fmt_thermal_axes(prop.source_axes),
        fmt_thermal_scalar(prop.average)
    )
}

/// Disclosure warnings for directional thermal properties that affect `analysis` on `body`.
///
/// Thermal, transient-thermal, thermal-stress and conjugate-heat-transfer CFD studies disclose
/// averaged directional conductivity; thermal-stress studies also disclose averaged directional
/// thermal expansion. Non-thermal analyses emit no warning.
#[must_use]
pub fn directional_thermal_warnings(
    body: &str,
    material_name: &str,
    analysis: &WireAnalysisType,
    thermal: &DirectionalThermalSummary,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if (analysis.uses_thermal() || analysis.is_cfd_thermal())
        && let Some(prop) = thermal.conductivity_w_m_k
    {
        warnings.push(directional_conductivity_warning(body, material_name, prop));
    }
    if analysis.is_thermal_stress()
        && let Some(prop) = thermal.expansion_1_k
    {
        warnings.push(directional_expansion_warning(body, material_name, prop));
    }
    warnings
}

/// Library materials whose yield strength is that of one alloy, though their name is a metal's:
/// `(library name, yield strength Pa, alloy)`.
const GENERIC_ALLOYS: &[(&str, f64, &str)] = &[("Aluminum", 276e6, "6061-T6"), ("Titanium", 880e6, "Ti-6Al-4V")];

/// The alloy behind the yield strength of `material`, when it is a library material named after a
/// metal only.
#[must_use]
pub fn generic_alloy(material: &WireMaterial) -> Option<&'static str> {
    GENERIC_ALLOYS.iter().find(|(name, yield_pa, _)| material.name == *name && material.yield_pa == Some(*yield_pa)).map(|(.., alloy)| *alloy)
}

/// Largest relative difference between two values that count as the same data: handbooks round
/// expansion coefficients that far apart.
const SAME_VALUE_REL: f64 = 0.03;

/// Whether `a` and `b` give `study` the same answer: elastic data and yield strength, and each other
/// property its analysis reads.
fn same_data(study: &FeaStudy, a: &WireMaterial, b: &WireMaterial) -> bool {
    let close = |a: f64, b: f64| (a - b).abs() <= SAME_VALUE_REL * a.abs().max(b.abs());
    let close_opt = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => close(a, b),
        (a, b) => a.is_none() && b.is_none(),
    };
    close(a.young_pa, b.young_pa)
        && close(a.poisson, b.poisson)
        && close_opt(a.yield_pa, b.yield_pa)
        && (!(needs::reads_density(study) || needs::needs_mass(study)) || close_opt(a.density_kg_m3, b.density_kg_m3))
        && (!needs::needs_conductivity(study) || close_opt(a.conductivity_w_m_k, b.conductivity_w_m_k))
        && (!needs::needs_specific_heat(study) || close_opt(a.specific_heat_j_kg_k, b.specific_heat_j_kg_k))
        && (!needs::needs_expansion(study) || close_opt(a.thermal_expansion_1_k, b.thermal_expansion_1_k))
}

/// The note that `body` is one material in the design and was solved with another's data (`solved`).
/// `None` without an assigned material, when the data are the same, or when the study reads no material
/// (airflow that heats nothing).
#[must_use]
pub fn other_material_note(study: &FeaStudy, body: &str, cad: &CadMaterialInfo, solved: &WireMaterial) -> Option<String> {
    let assigned = cad.assigned.as_deref()?;
    if (study.analysis.is_cfd() && !needs::needs_conductivity(study)) || cad.material.as_ref().is_some_and(|m| same_data(study, m, solved)) {
        return None;
    }
    Some(if assigned.eq_ignore_ascii_case(solved.name.trim()) {
        format!("`{body}` was solved with the study's own values for {}, not the design's", solved.name)
    } else {
        format!("`{body}` is {assigned} in the design, but was solved as {}", solved.name)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn library(name: &str) -> WireMaterial {
        builtin_elastic_material(name, Some(1000.0)).unwrap()
    }

    fn assigned(name: &str) -> CadMaterialInfo {
        CadMaterialInfo { assigned: Some(name.to_owned()), material: builtin_elastic_material(name, Some(1000.0)) }
    }

    fn study(analysis: serde_json::Value) -> FeaStudy {
        serde_json::from_value(serde_json::json!({
            "id": "s", "name": "S", "body": "Bar", "material": fallback_material(), "mesh": {}, "analysis": analysis, "constraints": [], "loads": []
        }))
        .unwrap()
    }

    #[test]
    fn a_body_solved_as_another_material_is_named_with_both() {
        let of = study(serde_json::json!({"kind": "static"}));
        let steel = fallback_material();
        let note = |cad: &CadMaterialInfo, solved: &WireMaterial| other_material_note(&of, "Bar", cad, solved);
        assert_eq!(note(&assigned("ABS Plastic"), &steel).as_deref(), Some("`Bar` is ABS Plastic in the design, but was solved as Structural Steel"));
        // Also when the design's has no elastic data.
        assert_eq!(note(&assigned("Oak"), &steel).as_deref(), Some("`Bar` is Oak in the design, but was solved as Structural Steel"));
        // The same data under another name, and no material in the design, say nothing.
        assert_eq!(note(&assigned("Steel"), &steel), None);
        assert_eq!(note(&assigned("Aluminum"), &WireMaterial { name: "Aluminum 6061-T6".into(), ..library("Aluminum") }), None);
        assert_eq!(note(&CadMaterialInfo::default(), &steel), None);
        // The same name with other values.
        let weaker = WireMaterial { yield_pa: Some(145e6), ..library("Aluminum") };
        assert_eq!(
            note(&assigned("Aluminum"), &weaker).as_deref(),
            Some("`Bar` was solved with the study's own values for Aluminum, not the design's")
        );

        // Only what the analysis reads counts: a specific heat no stress study uses, or the solid of cold air.
        let warmer = WireMaterial { specific_heat_j_kg_k: Some(2000.0), ..library("Aluminum") };
        assert_eq!(note(&assigned("Aluminum"), &warmer), None);
        let transient = study(serde_json::json!({"kind": "transient_thermal", "end_time_s": 1.0, "dt_s": 0.1}));
        assert!(other_material_note(&transient, "Bar", &assigned("Aluminum"), &warmer).is_some());
        let air = study(serde_json::json!({"kind": "cfd_flow"}));
        assert_eq!(other_material_note(&air, "Bar", &assigned("ABS Plastic"), &steel), None);
    }

    #[test]
    fn only_a_metals_plain_name_needs_its_alloy_named() {
        assert_eq!(generic_alloy(&library("Aluminum")), Some("6061-T6"));
        assert_eq!(generic_alloy(&library("Titanium")), Some("Ti-6Al-4V"));
        assert_eq!(generic_alloy(&library("Steel")), None);
        assert_eq!(generic_alloy(&WireMaterial { yield_pa: Some(145e6), ..library("Aluminum") }), None, "its own card's strength");
        assert_eq!(generic_alloy(&WireMaterial { name: "Aluminum 6061-T6".into(), ..library("Aluminum") }), None);
    }
}
