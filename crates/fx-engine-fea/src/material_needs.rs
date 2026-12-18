//! Which material properties a study's analysis needs, shared by the panel's readiness checks
//! and [`crate::check_analysis_ready`] so the two never disagree.

use fx_fea_types::{FeaStudy, WireAnalysisType, WireLoad, WireMaterial};

/// A material property a study's kind needs but its solved-with material lacks: what the panel's
/// one-click "Apply … defaults" fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialGap {
    /// A positive mass density (modal, harmonic, drop, random vibration, transient thermal, and
    /// buckling with a gravity or centrifugal load).
    Density,
    /// A positive thermal conductivity (thermal, thermal stress, transient thermal, CFD with
    /// conjugate heat transfer).
    Conductivity,
    /// A positive specific heat (transient thermal, and CFD heating the solid: the worker refuses
    /// a heated part without one).
    SpecificHeat,
    /// A thermal expansion coefficient (thermal stress: the expansion is its load).
    Expansion,
}

impl MaterialGap {
    /// The missing property, in words for a sentence (`"a positive mass density"`).
    #[must_use]
    pub const fn property(self) -> &'static str {
        match self {
            MaterialGap::Density => "a positive mass density",
            MaterialGap::Conductivity => "a positive thermal conductivity",
            MaterialGap::SpecificHeat => "a positive specific heat",
            MaterialGap::Expansion => "a thermal expansion coefficient",
        }
    }
}

/// Whether a material value is usable: finite and above zero.
pub fn positive(v: Option<f64>) -> bool {
    v.is_some_and(|v| v.is_finite() && v > 0.0)
}

/// Whether `study`'s kind needs the material's mass density.
#[must_use]
pub fn needs_density(study: &FeaStudy) -> bool {
    match study.analysis {
        WireAnalysisType::Modal { .. }
        | WireAnalysisType::TransientThermal { .. }
        | WireAnalysisType::Harmonic { .. }
        | WireAnalysisType::DropTest { .. }
        | WireAnalysisType::RandomVibration { .. } => true,
        WireAnalysisType::Buckle { .. } => needs_mass(study),
        _ => false,
    }
}

/// Whether `study` is airflow that heats its solid (conjugate heat transfer with a solid heat
/// power): the worker then needs every heated body's density, conductivity and specific heat.
#[must_use]
pub fn heats_cfd_solid(study: &FeaStudy) -> bool {
    matches!(study.analysis, WireAnalysisType::CfdFlow { thermal_coupling: true, solid_heat_power_w, .. } if solid_heat_power_w > 0.0)
}

/// Whether `study`'s kind stores heat, so needs the material's specific heat: a transient thermal
/// study, or airflow heating the solid ([`heats_cfd_solid`]).
#[must_use]
pub fn needs_specific_heat(study: &FeaStudy) -> bool {
    study.analysis.is_transient_thermal() || heats_cfd_solid(study)
}

/// Whether `study`'s kind loads the part by thermal expansion, so needs the material's expansion
/// coefficient (thermal stress).
#[must_use]
pub fn needs_expansion(study: &FeaStudy) -> bool {
    study.analysis.is_thermal_stress()
}

/// Whether `study`'s kind conducts heat through the solid, so needs its thermal conductivity.
#[must_use]
pub fn needs_conductivity(study: &FeaStudy) -> bool {
    match study.analysis {
        WireAnalysisType::Thermal | WireAnalysisType::ThermalStress { .. } | WireAnalysisType::TransientThermal { .. } => true,
        WireAnalysisType::CfdFlow { thermal_coupling, .. } => thermal_coupling,
        _ => false,
    }
}

/// The first material property `study` needs that `density_kg_m3` / `conductivity_w_m_k` (the
/// solved-with material's) lack; density first.
#[must_use]
pub fn material_gap(study: &FeaStudy, density_kg_m3: Option<f64>, conductivity_w_m_k: Option<f64>) -> Option<MaterialGap> {
    if needs_density(study) && !positive(density_kg_m3) {
        return Some(MaterialGap::Density);
    }
    (needs_conductivity(study) && !positive(conductivity_w_m_k)).then_some(MaterialGap::Conductivity)
}

/// The first property `study`'s analysis needs that `material` lacks: [`material_gap`], then the
/// specific heat ([`needs_specific_heat`]), the expansion coefficient ([`needs_expansion`]) and,
/// for airflow heating the solid ([`heats_cfd_solid`]), the density.
#[must_use]
pub fn material_gap_of(study: &FeaStudy, material: &WireMaterial) -> Option<MaterialGap> {
    material_gap(study, material.density_kg_m3, material.conductivity_w_m_k)
        .or_else(|| (needs_specific_heat(study) && !positive(material.specific_heat_j_kg_k)).then_some(MaterialGap::SpecificHeat))
        .or_else(|| (needs_expansion(study) && !material.thermal_expansion_1_k.is_some_and(f64::is_finite)).then_some(MaterialGap::Expansion))
        .or_else(|| (heats_cfd_solid(study) && !positive(material.density_kg_m3)).then_some(MaterialGap::Density))
}

/// Whether `study` reads the material's mass density: [`needs_density`], or airflow heating the
/// solid ([`heats_cfd_solid`]).
#[must_use]
pub fn reads_density(study: &FeaStudy) -> bool {
    needs_density(study) || heats_cfd_solid(study)
}

/// Whether `study` has a load that needs the material's mass (gravity or centrifugal).
#[must_use]
pub fn needs_mass(study: &FeaStudy) -> bool {
    study.loads.iter().any(|l| matches!(l, WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. }))
}
