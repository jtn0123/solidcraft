//! 3D FEA contour & deformed-shape overlay builder for `solidcraft_viewport_gpu::view::GpuScene`.
//!
//! Every coloured triangle is emitted once through `GpuScene::tri_value` with its corner values and
//! shaded per pixel by the shader's `AnalysisMode::ScalarField` (mode 100): a scientific palette
//! (Turbo, Inferno, Coolwarm, Viridis or the safety-factor ramp) under the studio lighting, with
//! optional discrete bands ([`ContourStyle::Banded`]), anti-aliased isolines, a magenta highlight
//! for values past the scale (yielding, `SF < 1`) and an iso-clip that dims the safe region.
//! [`palette_rgb`] gives legends the same palette colours the shader uses before lighting.
//!
//! The undeformed shape rides along ([`OverlayMesh::undeformed_mm`]) as a translucent ghost with
//! its CAD face boundaries, so the deformation reads against where the part started.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use cad_values::Vec3;
use fx_fea_types::{
    FIELD_CONTACT_PRESSURE, FIELD_DENSITY, FIELD_DISP_MAG, FIELD_DISP_X, FIELD_DISP_Y, FIELD_DISP_Z, FIELD_FATIGUE_DAMAGE, FIELD_FATIGUE_LOG_LIFE,
    FIELD_FATIGUE_SF, FIELD_HEAT_FLUX_MAG, FIELD_PLASTIC_STRAIN, FIELD_PRESSURE, FIELD_PRINCIPAL_MAX, FIELD_PRINCIPAL_MIN, FIELD_TEMPERATURE,
    FIELD_VELOCITY_MAG, FIELD_VON_MISES_AVG, FIELD_VON_MISES_UNAVG, NamedScalarField, WireSurfaceField, WireVolumeField,
};
use solidcraft_theme::Tokens;
use solidcraft_viewport::{AnalysisMode, ScalarPalette};
use solidcraft_viewport_gpu::view::GpuScene;

/// Discrete bands the shader draws for [`ContourStyle::Banded`].
pub const BAND_COUNT: u32 = 12;
/// Isolines the shader draws over the contour when they are on.
pub const ISOLINE_COUNT: u32 = 10;
/// The safety-factor scale: failing at or below 1, safe from 3.
pub const SF_RANGE: (f32, f32) = (1.0, 3.0);
/// The fatigue life scale (`log10` cycles): failing at or below 10³, safe from 10⁶.
pub const LOG_LIFE_RANGE: (f32, f32) = (3.0, 6.0);
/// A `log10` life at or above this reads as at least 10⁹ cycles (the worker caps lives there).
pub const INFINITE_LOG_LIFE: f32 = 8.99;
/// Miner damage past which a part fails before its design life (highlighted).
pub const DAMAGE_LIMIT: f32 = 1.0;
/// The safety factor above which Iso-Clip dims a region as safe.
pub const SF_ISO_HIGH: f32 = 1.5;
/// Largest safety factor plotted (a near-unstressed corner would otherwise read thousands).
pub const SF_CAP: f32 = 15.0;
/// The shader's over-scale (yielding, `SF < low`) highlight, sRGB 0..1.
pub const OVER_HIGHLIGHT_RGB: [f32; 3] = ScalarPalette::OVER_HIGHLIGHT_RGB;
/// The shader's iso-clip slate for the dimmed safe region, sRGB 0..1.
pub const ISO_CLIP_RGB: [f32; 3] = ScalarPalette::ISO_CLIP_RGB;
/// Base colour of the valued overlay triangles (the shader replaces it with the palette).
pub const NEUTRAL_RGBA: [u8; 4] = [180, 185, 195, 255];
/// The undeformed ghost's translucent glass.
pub const GHOST_RGBA: [u8; 4] = [175, 185, 200, 42];
/// The undeformed ghost's face-boundary lines.
pub const GHOST_EDGE_RGBA: [u8; 4] = [165, 175, 195, 90];

/// Which scalar result field to plot on the 3D contour overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResultQuantity {
    #[default]
    VonMisesAvgMpa,
    VonMisesUnavgMpa,
    /// Local safety factor `yield / von Mises (avg)`, per body's yield strength.
    SafetyFactor,
    PrincipalMaxMpa,
    PrincipalMinMpa,
    DisplacementMagMm,
    DisplacementXMm,
    DisplacementYMm,
    DisplacementZMm,
    /// Temperature (°C), from a thermal or thermal stress solve.
    TemperatureC,
    /// Heat flux magnitude (W/m²), from a thermal or thermal stress solve.
    HeatFluxWm2,
    /// Equivalent plastic strain (PEEQ, shown in %), from a nonlinear static solve.
    PlasticStrain,
    /// Contact pressure (MPa), from a nonlinear static solve with contact pairs.
    ContactPressure,
    /// Fatigue life `log10(N)` (cycles), from a fatigue (S–N) evaluation.
    FatigueLogLife,
    /// Miner damage `design cycles / N`, from a fatigue (S–N) evaluation.
    FatigueDamage,
    /// Fatigue safety factor at the design life, from a fatigue (S–N) evaluation.
    FatigueSf,
    /// Material density `ρ` (unitless `0..1`), from a SIMP topology optimization.
    Density,
    /// Airflow speed |v| (m/s), from a CFD solve.
    Velocity,
    /// Air (gauge) pressure (Pa), from a CFD solve.
    Pressure,
}

impl ResultQuantity {
    /// Every quantity, in panel order.
    pub const ALL: &'static [ResultQuantity] = &[
        ResultQuantity::VonMisesAvgMpa,
        ResultQuantity::VonMisesUnavgMpa,
        ResultQuantity::SafetyFactor,
        ResultQuantity::PrincipalMaxMpa,
        ResultQuantity::PrincipalMinMpa,
        ResultQuantity::DisplacementMagMm,
        ResultQuantity::DisplacementXMm,
        ResultQuantity::DisplacementYMm,
        ResultQuantity::DisplacementZMm,
        ResultQuantity::TemperatureC,
        ResultQuantity::HeatFluxWm2,
        ResultQuantity::PlasticStrain,
        ResultQuantity::ContactPressure,
        ResultQuantity::FatigueLogLife,
        ResultQuantity::FatigueDamage,
        ResultQuantity::FatigueSf,
        ResultQuantity::Density,
        ResultQuantity::Velocity,
        ResultQuantity::Pressure,
    ];

    /// The frame-0 field name written by `fea-worker` (the safety factor derives from von Mises).
    #[must_use]
    pub const fn field_name(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesAvgMpa | ResultQuantity::SafetyFactor => FIELD_VON_MISES_AVG,
            ResultQuantity::VonMisesUnavgMpa => FIELD_VON_MISES_UNAVG,
            ResultQuantity::PrincipalMaxMpa => FIELD_PRINCIPAL_MAX,
            ResultQuantity::PrincipalMinMpa => FIELD_PRINCIPAL_MIN,
            ResultQuantity::DisplacementMagMm => FIELD_DISP_MAG,
            ResultQuantity::DisplacementXMm => FIELD_DISP_X,
            ResultQuantity::DisplacementYMm => FIELD_DISP_Y,
            ResultQuantity::DisplacementZMm => FIELD_DISP_Z,
            ResultQuantity::TemperatureC => FIELD_TEMPERATURE,
            ResultQuantity::HeatFluxWm2 => FIELD_HEAT_FLUX_MAG,
            ResultQuantity::PlasticStrain => FIELD_PLASTIC_STRAIN,
            ResultQuantity::ContactPressure => FIELD_CONTACT_PRESSURE,
            ResultQuantity::FatigueLogLife => FIELD_FATIGUE_LOG_LIFE,
            ResultQuantity::FatigueDamage => FIELD_FATIGUE_DAMAGE,
            ResultQuantity::FatigueSf => FIELD_FATIGUE_SF,
            ResultQuantity::Density => FIELD_DENSITY,
            ResultQuantity::Velocity => FIELD_VELOCITY_MAG,
            ResultQuantity::Pressure => FIELD_PRESSURE,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesAvgMpa => "von Mises (avg)",
            ResultQuantity::VonMisesUnavgMpa => "von Mises (elem)",
            ResultQuantity::SafetyFactor => "Safety Factor",
            ResultQuantity::PrincipalMaxMpa => "Principal σ1 (max)",
            ResultQuantity::PrincipalMinMpa => "Principal σ3 (min)",
            ResultQuantity::DisplacementMagMm => "Displacement |u|",
            ResultQuantity::DisplacementXMm => "Displacement Ux",
            ResultQuantity::DisplacementYMm => "Displacement Uy",
            ResultQuantity::DisplacementZMm => "Displacement Uz",
            ResultQuantity::TemperatureC => "Temperature",
            ResultQuantity::HeatFluxWm2 => "Heat Flux |q|",
            ResultQuantity::PlasticStrain => "Plastic Strain (PEEQ)",
            ResultQuantity::ContactPressure => "Contact Pressure",
            ResultQuantity::FatigueLogLife => "Fatigue Life",
            ResultQuantity::FatigueDamage => "Fatigue Damage",
            ResultQuantity::FatigueSf => "Fatigue SF",
            ResultQuantity::Density => "Material Density",
            ResultQuantity::Velocity => "Velocity",
            ResultQuantity::Pressure => "Pressure",
        }
    }

    /// Compact chip label for the panel's field selector.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesAvgMpa => "von Mises (avg)",
            ResultQuantity::VonMisesUnavgMpa => "von Mises (elem)",
            ResultQuantity::SafetyFactor => "Safety Factor",
            ResultQuantity::PrincipalMaxMpa => "Principal σ1",
            ResultQuantity::PrincipalMinMpa => "Principal σ3",
            ResultQuantity::DisplacementMagMm => "|u|",
            ResultQuantity::DisplacementXMm => "Ux",
            ResultQuantity::DisplacementYMm => "Uy",
            ResultQuantity::DisplacementZMm => "Uz",
            ResultQuantity::TemperatureC => "Temperature",
            ResultQuantity::HeatFluxWm2 => "Heat Flux",
            ResultQuantity::PlasticStrain => "Plastic Strain",
            ResultQuantity::ContactPressure => "Contact Press.",
            ResultQuantity::FatigueLogLife => "Fatigue Life",
            ResultQuantity::FatigueDamage => "Damage",
            ResultQuantity::FatigueSf => "Fatigue SF",
            ResultQuantity::Density => "Density",
            ResultQuantity::Velocity => "Velocity",
            ResultQuantity::Pressure => "Pressure",
        }
    }

    #[must_use]
    pub const fn unit(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesAvgMpa
            | ResultQuantity::VonMisesUnavgMpa
            | ResultQuantity::PrincipalMaxMpa
            | ResultQuantity::PrincipalMinMpa
            | ResultQuantity::ContactPressure => "MPa",
            ResultQuantity::SafetyFactor | ResultQuantity::FatigueDamage | ResultQuantity::FatigueSf | ResultQuantity::Density => "",
            ResultQuantity::FatigueLogLife => "log10(N)",
            ResultQuantity::PlasticStrain => "%",
            ResultQuantity::TemperatureC => "°C",
            ResultQuantity::HeatFluxWm2 => "W/m²",
            ResultQuantity::Velocity => "m/s",
            ResultQuantity::Pressure => "Pa",
            _ => "mm",
        }
    }

    /// Multiplier from the wire unit (Pa, m, °C, W/m², m/s or a strain) to the display unit (MPa,
    /// mm, °C, W/m², m/s or %; air pressure stays in Pa); the safety factor is computed in its
    /// display form.
    #[must_use]
    pub const fn scale(self) -> f32 {
        match self {
            ResultQuantity::VonMisesAvgMpa
            | ResultQuantity::VonMisesUnavgMpa
            | ResultQuantity::PrincipalMaxMpa
            | ResultQuantity::PrincipalMinMpa
            | ResultQuantity::ContactPressure => 1e-6,
            ResultQuantity::TemperatureC
            | ResultQuantity::HeatFluxWm2
            | ResultQuantity::SafetyFactor
            | ResultQuantity::FatigueLogLife
            | ResultQuantity::FatigueDamage
            | ResultQuantity::FatigueSf
            | ResultQuantity::Density
            | ResultQuantity::Velocity
            | ResultQuantity::Pressure => 1.0,
            ResultQuantity::PlasticStrain => 100.0,
            _ => 1e3,
        }
    }

    /// A displacement quantity (the ones a mode-shape frame carries: modal or buckling).
    #[must_use]
    pub const fn is_displacement(self) -> bool {
        matches!(
            self,
            ResultQuantity::DisplacementMagMm | ResultQuantity::DisplacementXMm | ResultQuantity::DisplacementYMm | ResultQuantity::DisplacementZMm
        )
    }

    /// A thermal quantity (temperature or heat flux), from a thermal or thermal stress solve.
    #[must_use]
    pub const fn is_thermal(self) -> bool {
        matches!(self, ResultQuantity::TemperatureC | ResultQuantity::HeatFluxWm2)
    }

    /// A structural quantity (stress, safety factor or displacement).
    #[must_use]
    pub const fn is_structural(self) -> bool {
        !self.is_thermal() && !self.is_cfd()
    }

    /// An airflow quantity (velocity or pressure), from a CFD solve: offered only when the
    /// result carries its field.
    #[must_use]
    pub const fn is_cfd(self) -> bool {
        matches!(self, ResultQuantity::Velocity | ResultQuantity::Pressure)
    }

    /// A quantity only a nonlinear static solve writes (plastic strain, contact pressure): offered
    /// only when the result carries its field.
    #[must_use]
    pub const fn is_nonlinear(self) -> bool {
        matches!(self, ResultQuantity::PlasticStrain | ResultQuantity::ContactPressure)
    }

    /// A fatigue (S–N) quantity (life, damage, fatigue safety factor): offered only when the
    /// result carries its field.
    #[must_use]
    pub const fn is_fatigue(self) -> bool {
        matches!(self, ResultQuantity::FatigueLogLife | ResultQuantity::FatigueDamage | ResultQuantity::FatigueSf)
    }

    /// The material density of a topology optimization: offered only when the result carries
    /// its field.
    #[must_use]
    pub const fn is_topology(self) -> bool {
        matches!(self, ResultQuantity::Density)
    }

    /// A quantity only some solves write (nonlinear, fatigue, topology or CFD): offered, and
    /// drawn, only where the result carries its field.
    #[must_use]
    pub const fn is_field_gated(self) -> bool {
        self.is_nonlinear() || self.is_fatigue() || self.is_topology() || self.is_cfd()
    }

    /// A quantity read on the safety-factor ramp (low is failing, high is safe).
    #[must_use]
    pub const fn uses_safety_ramp(self) -> bool {
        matches!(self, ResultQuantity::SafetyFactor | ResultQuantity::FatigueLogLife | ResultQuantity::FatigueSf)
    }

    /// A stress quantity (MPa).
    #[must_use]
    pub const fn is_stress(self) -> bool {
        matches!(
            self,
            ResultQuantity::VonMisesAvgMpa | ResultQuantity::VonMisesUnavgMpa | ResultQuantity::PrincipalMaxMpa | ResultQuantity::PrincipalMinMpa
        )
    }

    /// Whether the scale may stop at the yield strength ([`ScaleMode::YieldCap`]).
    #[must_use]
    pub const fn supports_yield_cap(self) -> bool {
        matches!(self, ResultQuantity::VonMisesAvgMpa | ResultQuantity::VonMisesUnavgMpa | ResultQuantity::PrincipalMaxMpa)
    }

    /// The palette [`PaletteChoice::Auto`] picks: Turbo for magnitudes, Inferno for heat,
    /// Coolwarm for signed components, the safety-factor ramp for the safety factor.
    #[must_use]
    pub const fn default_palette(self) -> ScalarPalette {
        match self {
            ResultQuantity::VonMisesAvgMpa
            | ResultQuantity::VonMisesUnavgMpa
            | ResultQuantity::DisplacementMagMm
            | ResultQuantity::ContactPressure
            | ResultQuantity::Velocity => ScalarPalette::Turbo,
            // Yielded zones glow hot.
            ResultQuantity::TemperatureC | ResultQuantity::HeatFluxWm2 | ResultQuantity::PlasticStrain | ResultQuantity::FatigueDamage => {
                ScalarPalette::Inferno
            }
            ResultQuantity::DisplacementXMm
            | ResultQuantity::DisplacementYMm
            | ResultQuantity::DisplacementZMm
            | ResultQuantity::PrincipalMaxMpa
            | ResultQuantity::PrincipalMinMpa
            // Pressure is signed about the outlet: suction blue, stagnation red.
            | ResultQuantity::Pressure => ScalarPalette::Coolwarm,
            ResultQuantity::SafetyFactor | ResultQuantity::FatigueLogLife | ResultQuantity::FatigueSf => ScalarPalette::SafetyFactor,
            // Void reads dark, solid bright.
            ResultQuantity::Density => ScalarPalette::Viridis,
        }
    }

    /// The legend label; a normalised mode shape (modal or buckling) has no physical size.
    #[must_use]
    pub const fn label_for(self, mode_shape: bool) -> &'static str {
        match (mode_shape, self) {
            (true, ResultQuantity::DisplacementMagMm) => "Mode Amplitude",
            (true, ResultQuantity::DisplacementXMm) => "Ux (norm)",
            (true, ResultQuantity::DisplacementYMm) => "Uy (norm)",
            (true, ResultQuantity::DisplacementZMm) => "Uz (norm)",
            _ => self.label(),
        }
    }

    /// The field-selector chip label.
    #[must_use]
    pub const fn short_label_for(self, mode_shape: bool) -> &'static str {
        match (mode_shape, self) {
            (true, ResultQuantity::DisplacementMagMm) => "Amplitude",
            (true, ResultQuantity::DisplacementXMm) => "Ux (norm)",
            (true, ResultQuantity::DisplacementYMm) => "Uy (norm)",
            (true, ResultQuantity::DisplacementZMm) => "Uz (norm)",
            _ => self.short_label(),
        }
    }

    /// The display unit: none for a mode shape's normalised displacements.
    #[must_use]
    pub const fn unit_for(self, mode_shape: bool) -> &'static str {
        if mode_shape && self.is_displacement() { "" } else { self.unit() }
    }

    /// Multiplier from the wire value to the display value (1 for normalised mode shapes).
    #[must_use]
    pub const fn scale_for(self, mode_shape: bool) -> f32 {
        if mode_shape && self.is_displacement() { 1.0 } else { self.scale() }
    }
}

/// The colour palette the panel picks; [`PaletteChoice::Auto`] follows the quantity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaletteChoice {
    #[default]
    Auto,
    Turbo,
    Inferno,
    Coolwarm,
    Viridis,
}

impl PaletteChoice {
    /// Every choice, in panel order.
    pub const ALL: &'static [PaletteChoice] =
        &[PaletteChoice::Auto, PaletteChoice::Turbo, PaletteChoice::Inferno, PaletteChoice::Coolwarm, PaletteChoice::Viridis];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            PaletteChoice::Auto => "Auto",
            PaletteChoice::Turbo => "Turbo",
            PaletteChoice::Inferno => "Inferno",
            PaletteChoice::Coolwarm => "Coolwarm",
            PaletteChoice::Viridis => "Viridis",
        }
    }

    /// The shader palette for `quantity`. The safety factor, fatigue life and fatigue safety
    /// factor always use the safety ramp: its highlight marks the low end (failing), which only
    /// that ramp means.
    #[must_use]
    pub const fn resolve(self, quantity: ResultQuantity) -> ScalarPalette {
        if quantity.uses_safety_ramp() {
            return ScalarPalette::SafetyFactor;
        }
        match self {
            PaletteChoice::Auto => quantity.default_palette(),
            PaletteChoice::Turbo => ScalarPalette::Turbo,
            PaletteChoice::Inferno => ScalarPalette::Inferno,
            PaletteChoice::Coolwarm => ScalarPalette::Coolwarm,
            PaletteChoice::Viridis => ScalarPalette::Viridis,
        }
    }
}

/// How the colour scale's range is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ScaleMode {
    /// The field's own minimum and maximum (a signed Coolwarm field centred on 0; the safety
    /// factor on 1..3).
    #[default]
    Auto,
    /// Minimum to the 98th percentile of the corner values, the rest highlighted: one sharp
    /// corner no longer crushes the rest of the part into one colour.
    Percentile98,
    /// 0 to the lowest yield strength, yielded regions highlighted.
    YieldCap,
    /// A fixed range typed by the user.
    Custom { low: f32, high: f32 },
}

impl ScaleMode {
    /// The panel chip label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            ScaleMode::Auto => "Auto",
            ScaleMode::Percentile98 => "98%",
            ScaleMode::YieldCap => "Yield",
            ScaleMode::Custom { .. } => "Custom",
        }
    }

    /// The legend's status tag (none for Auto).
    #[must_use]
    pub const fn tag(self) -> Option<&'static str> {
        match self {
            ScaleMode::Auto => None,
            ScaleMode::Percentile98 => Some("98% Clip"),
            ScaleMode::YieldCap => Some("Yield Cap"),
            ScaleMode::Custom { .. } => Some("Custom"),
        }
    }
}

/// The scale choices the panel holds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScaleSettings {
    pub mode: ScaleMode,
    /// When `mode` is [`ScaleMode::Custom`], the rendered quantity those limits belong to (`None`
    /// applies regardless). If `Some(q)` differs from `overlay.quantity`, [`resolve_scale`] falls
    /// back to Auto so wrong-unit limits never colour a fallback frame.
    pub custom_quantity: Option<ResultQuantity>,
    /// Dim the safe region to slate so only the critical one stays coloured.
    pub iso_clip: bool,
    /// [`ScaleMode::Custom`]: highlight values past the scale.
    pub custom_highlight: bool,
    /// [`ResultQuantity::Density`] with iso-clip: the density from which an element reads as
    /// solid (`None`: [`DEFAULT_SOLID_THRESHOLD`]); lighter material is dimmed.
    pub solid_threshold: Option<f32>,
}

/// The density from which a topology layout's material reads as solid by default.
pub const DEFAULT_SOLID_THRESHOLD: f32 = 0.45;

/// The solid-threshold slider's range.
pub const SOLID_THRESHOLD_RANGE: (f32, f32) = (0.05, 0.95);

/// `threshold` within [`SOLID_THRESHOLD_RANGE`] ([`DEFAULT_SOLID_THRESHOLD`] when not finite).
#[must_use]
pub fn tidy_solid_threshold(threshold: Option<f32>) -> f32 {
    match threshold {
        Some(t) if t.is_finite() => t.clamp(SOLID_THRESHOLD_RANGE.0, SOLID_THRESHOLD_RANGE.1),
        _ => DEFAULT_SOLID_THRESHOLD,
    }
}

/// The colour scale in effect: what the shader and the legends draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedScale {
    pub low: f32,
    pub high: f32,
    /// Values past the scale (below `low` for the safety factor) glow magenta.
    pub over_highlight: bool,
    /// The safe region (below `low`, above `high` for the safety factor) is dimmed to slate.
    pub iso_clip: bool,
    /// The mode in effect (a mode that does not apply falls back to Auto).
    pub mode: ScaleMode,
}

impl ResolvedScale {
    /// The legend's status tags: the mode's, then Iso-Clip.
    #[must_use]
    pub fn tags(&self) -> Vec<&'static str> {
        self.mode.tag().into_iter().chain(self.iso_clip.then_some("Iso-Clip")).collect()
    }
}

/// Yield strengths (MPa) of the bodies a result covers, by world name (non-positive for a body
/// without a yield strength), and the study's own for faces that name no body (a single-body
/// result).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BodyYields {
    pub by_body: Vec<(String, f32)>,
    pub fallback_mpa: Option<f32>,
}

fn positive(v: f32) -> Option<f32> {
    (v.is_finite() && v > 0.0).then_some(v)
}

fn yields_agree(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0)
}

/// The owning solved face name of triangle `tri` in `field`, when `tri_face` points to a valid
/// entry in `face_names`.
#[must_use]
pub fn tri_face_name(field: &WireSurfaceField, tri: usize) -> Option<&str> {
    let fid = *field.tri_face.get(tri)?;
    field.face_names.get(fid as usize).map(String::as_str)
}

impl BodyYields {
    /// Whether any body has a positive yield strength (the safety factor can be plotted).
    #[must_use]
    pub fn any_positive(&self) -> bool {
        self.min_mpa().is_some()
    }

    /// The lowest positive yield strength (MPa), for the yield-capped scale.
    #[must_use]
    pub fn min_mpa(&self) -> Option<f32> {
        self.by_body.iter().map(|(_, y)| *y).chain(self.fallback_mpa).filter_map(positive).reduce(f32::min)
    }

    /// The owning body name for a body-qualified surface face (`<body>::<face>`): the longest
    /// matching body prefix in `by_body`, or `None` when `by_body` is empty, the face is
    /// unqualified, or no body matches.
    #[must_use]
    pub fn body_for_face<'a>(&'a self, face_name: &str) -> Option<&'a str> {
        if self.by_body.is_empty() || !face_name.contains("::") {
            return None;
        }
        self.by_body
            .iter()
            .filter(|(body, _)| !body.is_empty() && face_name.strip_prefix(body.as_str()).is_some_and(|rest| rest.starts_with("::")))
            .max_by_key(|(body, _)| body.len())
            .map(|(body, _)| body.as_str())
    }

    /// The yield strength (MPa) for surface face `face_name`.
    ///
    /// When `by_body` is populated and `face_name` is body-qualified (`<body>::<face>`), only the
    /// longest matching body's own positive yield strength is returned: unknown bodies, bodies
    /// without a positive yield, and conflicting duplicate entries return `None` rather than
    /// borrowing another body's yield. An unqualified face name (or a single-body result with
    /// empty `by_body`) takes `fallback_mpa`.
    #[must_use]
    pub fn for_face(&self, face_name: &str) -> Option<f32> {
        if !self.by_body.is_empty() && face_name.contains("::") {
            let mut best_len = 0usize;
            let mut resolved: Option<Option<f32>> = None;
            for (body, y) in &self.by_body {
                if !body.is_empty() && face_name.strip_prefix(body.as_str()).is_some_and(|rest| rest.starts_with("::")) {
                    let val = positive(*y);
                    if body.len() > best_len {
                        best_len = body.len();
                        resolved = Some(val);
                    } else if body.len() == best_len {
                        let agrees = match (resolved.flatten(), val) {
                            (Some(a), Some(b)) => yields_agree(a, b),
                            _ => false,
                        };
                        if !agrees {
                            resolved = Some(None);
                        }
                    }
                }
            }
            return resolved.flatten();
        }
        self.fallback_mpa.and_then(positive)
    }

    /// Resolve the yield strength (MPa) of triangle `tri` in `field` from its owning solved face.
    ///
    /// A triangle with a valid face tag resolves strictly through [`Self::for_face`]. A triangle
    /// without a valid face tag may use `fallback_mpa` only for single-body results (`by_body`
    /// empty); multi-body results withhold (`None`).
    #[must_use]
    pub fn for_tri(&self, field: &WireSurfaceField, tri: usize) -> Option<f32> {
        if let Some(face_name) = tri_face_name(field, tri) {
            return self.for_face(face_name);
        }
        self.by_body.is_empty().then(|| self.fallback_mpa.and_then(positive)).flatten()
    }

    /// Resolve the owning body name of triangle `tri` in `field`, when `by_body` is populated and
    /// `tri`'s solved face is body-qualified.
    #[must_use]
    pub fn body_for_tri<'a>(&'a self, field: &WireSurfaceField, tri: usize) -> Option<&'a str> {
        tri_face_name(field, tri).and_then(|name| self.body_for_face(name))
    }

    /// A single positive yield strength (MPa) valid for every body in `self`, or `None` when
    /// bodies disagree or any body lacks a positive yield strength.
    #[must_use]
    pub fn uniform_mpa(&self) -> Option<f32> {
        if self.by_body.is_empty() {
            return self.fallback_mpa.and_then(positive);
        }
        let mut first: Option<f32> = None;
        for (_, y) in &self.by_body {
            let y = positive(*y)?;
            match first {
                None => first = Some(y),
                Some(ref_y) if yields_agree(y, ref_y) => {}
                Some(_) => return None,
            }
        }
        if let (Some(u), Some(fb)) = (first, self.fallback_mpa.and_then(positive))
            && !yields_agree(u, fb)
        {
            return None;
        }
        first
    }

    /// The single positive yield strength (MPa) valid for a volume section fill across
    /// `body_count` solved bodies, or `None` when the assembly has mixed or incomplete yields
    /// (since [`WireVolumeField`] carries no per-element body identity).
    #[must_use]
    pub fn section_yield_mpa(&self, body_count: usize) -> Option<f32> {
        if body_count > 1 && self.by_body.len() < body_count {
            return None;
        }
        self.uniform_mpa()
    }
}

/// Which frame of a surface field is shown: frame 0 of a static solve, one mode of a modal or
/// linear buckling solve (frame `idx` is mode `idx + 1`), or one converged load increment of a
/// nonlinear static solve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameSel {
    pub idx: usize,
    /// The frame is a normalised mode shape (modal or buckling), not a physical static result.
    pub is_mode: bool,
}

impl FrameSel {
    /// Frame 0 of a static solve.
    pub const STATIC: FrameSel = FrameSel { idx: 0, is_mode: false };

    /// Mode frame `idx` of a modal or linear buckling solve.
    #[must_use]
    pub const fn mode(idx: usize) -> Self {
        Self { idx, is_mode: true }
    }

    /// Converged load increment `idx` of a nonlinear static solve (a physical result).
    #[must_use]
    pub const fn increment(idx: usize) -> Self {
        Self { idx, is_mode: false }
    }
}

/// How the contour is coloured; both are per-pixel `AnalysisMode::ScalarField` shading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContourStyle {
    /// A continuous palette ramp.
    #[default]
    Smooth,
    /// [`BAND_COUNT`] crisp bands.
    Banded,
}

impl ContourStyle {
    /// The shader's band count (0: smooth).
    #[must_use]
    pub const fn bands(self) -> u32 {
        match self {
            ContourStyle::Smooth => 0,
            ContourStyle::Banded => BAND_COUNT,
        }
    }
}

/// One exact field sample on the overlay: where it is (deformed, display millimetres), which
/// undeformed surface vertex and display triangle corner carries it, and its display-unit value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldSample {
    pub pos_mm: [f32; 3],
    pub vertex: u32,
    pub tri: u32,
    pub corner: u8,
    pub value: f32,
}

/// Prepared display-space (millimetres) triangle mesh + per-corner scalar values ready for `GpuScene`.
#[derive(Clone, Debug)]
pub struct OverlayMesh {
    /// Every body the result covers (world names): all are hidden while the overlay shows.
    pub bodies: Vec<String>,
    /// Deformed positions in display millimetres.
    pub positions_mm: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Undeformed positions in display millimetres (the ghost).
    pub undeformed_mm: Vec<[f32; 3]>,
    /// Smooth vertex normals of the undeformed shape.
    pub undeformed_normals: Vec<[f32; 3]>,
    pub tri_indices: Vec<[u32; 3]>,
    /// Display-unit value at each corner of each triangle (works for Node and TriangleCorner fields).
    pub tri_values: Vec<[f32; 3]>,
    /// Named CAD face of each triangle for face-specific pressure paths. Empty when the field
    /// is nodal, another quantity is plotted or the face tags cannot identify owners.
    pub(crate) pressure_tri_face: Vec<u32>,
    /// Tet10 element boundary edges for the wireframe.
    pub element_edges: Vec<[u32; 2]>,
    /// CAD face boundary and open edges of the surface, for the ghost's outline.
    pub feature_edges: Vec<[u32; 2]>,
    /// Exact field extremes (display units) over every drawn corner.
    pub field_min: f32,
    pub field_max: f32,
    /// The 98th percentile of the finite corner values ([`ScaleMode::Percentile98`]).
    pub field_p98: Option<f32>,
    pub min_sample: Option<FieldSample>,
    pub max_sample: Option<FieldSample>,
    /// Whether the selected field exists in the result (else the overlay is the bare deformed shape).
    pub field_available: bool,
    pub quantity: ResultQuantity,
    /// The deformation exaggeration drawn (negative while a mode shape swings back).
    pub deform_scale: f32,
    /// The frame drawn.
    pub frame: FrameSel,
}

impl OverlayMesh {
    /// The legend label of the plotted quantity in this frame.
    #[must_use]
    pub fn quantity_label(&self) -> &'static str {
        self.quantity.label_for(self.frame.is_mode)
    }

    /// The display unit of the plotted quantity in this frame (empty for mode shapes).
    #[must_use]
    pub fn unit(&self) -> &'static str {
        self.quantity.unit_for(self.frame.is_mode)
    }

    /// The range of a fixed override (ordered) when finite, else the field's own extremes.
    #[must_use]
    pub fn active_range(&self, range_override: Option<(f32, f32)>) -> (f32, f32) {
        match range_override {
            Some((a, b)) if a.is_finite() && b.is_finite() => (a.min(b), a.max(b)),
            _ => (self.field_min, self.field_max),
        }
    }

    /// Deformed position (mm) of the legend maximum.
    #[must_use]
    pub fn max_pos_mm(&self) -> Option<[f32; 3]> {
        self.max_sample.map(|s| s.pos_mm)
    }

    /// Deformed position (mm) of the legend minimum.
    #[must_use]
    pub fn min_pos_mm(&self) -> Option<[f32; 3]> {
        self.min_sample.map(|s| s.pos_mm)
    }
}

/// Where the values of the selected quantity come from in a surface field.
enum Source<'a> {
    Field(&'a NamedScalarField),
    /// `|u|` derived from the frame's displacements when the worker sent no `disp_mag` field.
    DispMag(&'a [[f32; 3]]),
    /// One displacement component derived from the frame's displacements.
    DispComponent(&'a [[f32; 3]], usize),
    /// `yield / von Mises (avg)`, with each CAD face's body yield strength (MPa).
    SafetyFactor {
        vm: &'a NamedScalarField,
        tri_face: &'a [u32],
        face_yield: Vec<Option<f32>>,
        fallback: Option<f32>,
    },
}

pub(crate) fn magnitude3(v: [f32; 3]) -> f32 {
    let sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if sq.is_finite() && sq > 0.0 { sq.sqrt() } else { 0.0 }
}

fn face_yield_for_tri(tri: usize, tri_face: &[u32], face_yield: &[Option<f32>], fallback: Option<f32>) -> Option<f32> {
    if let Some(&fid) = tri_face.get(tri)
        && let Some(entry) = face_yield.get(fid as usize)
    {
        return *entry;
    }
    fallback
}

fn source_for<'a>(field: &'a WireSurfaceField, frame: FrameSel, quantity: ResultQuantity, yields: Option<&BodyYields>) -> Option<Source<'a>> {
    if frame.is_mode && !quantity.is_displacement() {
        // Mode shapes carry no stress.
        return None;
    }
    if quantity == ResultQuantity::SafetyFactor {
        let yields = yields.filter(|y| y.any_positive())?;
        let vm = field.field(frame.idx, FIELD_VON_MISES_AVG)?;
        let face_yield: Vec<Option<f32>> = field.face_names.iter().map(|n| yields.for_face(n)).collect();
        let fallback = yields.by_body.is_empty().then(|| yields.fallback_mpa.and_then(positive)).flatten();
        let resolved = if field.tri_indices.is_empty() {
            face_yield.iter().any(Option::is_some) || fallback.is_some()
        } else {
            (0..field.tri_indices.len()).any(|ti| face_yield_for_tri(ti, &field.tri_face, &face_yield, fallback).is_some())
        };
        if !resolved {
            return None;
        }
        return Some(Source::SafetyFactor { vm, tri_face: &field.tri_face, face_yield, fallback });
    }
    if let Some(f) = field.field(frame.idx, quantity.field_name()) {
        return Some(Source::Field(f));
    }
    let disp = frame_displacements(field, frame.idx);
    if disp.len() != field.positions_m.len() || disp.is_empty() {
        return None;
    }
    match quantity {
        ResultQuantity::DisplacementMagMm => Some(Source::DispMag(disp)),
        ResultQuantity::DisplacementXMm => Some(Source::DispComponent(disp, 0)),
        ResultQuantity::DisplacementYMm => Some(Source::DispComponent(disp, 1)),
        ResultQuantity::DisplacementZMm => Some(Source::DispComponent(disp, 2)),
        _ => None,
    }
}

/// The safety factor of a von Mises stress `vm_pa` (Pa) against `yield_mpa`, within `0..=SF_CAP`.
#[must_use]
pub fn safety_factor(yield_mpa: f32, vm_pa: f32) -> f32 {
    let vm_mpa = (vm_pa * 1e-6).max(1e-3);
    let sf = yield_mpa / vm_mpa;
    if sf.is_finite() { sf.clamp(0.0, SF_CAP) } else { SF_CAP }
}

fn source_corner_values(src: &Source<'_>, tri: usize, corners: [u32; 3]) -> Option<[f32; 3]> {
    match src {
        Source::Field(f) => f.corner_values(tri, corners),
        Source::DispMag(d) => {
            Some([magnitude3(*d.get(corners[0] as usize)?), magnitude3(*d.get(corners[1] as usize)?), magnitude3(*d.get(corners[2] as usize)?)])
        }
        Source::DispComponent(d, k) => {
            let k = *k;
            Some([*d.get(corners[0] as usize)?.get(k)?, *d.get(corners[1] as usize)?.get(k)?, *d.get(corners[2] as usize)?.get(k)?])
        }
        Source::SafetyFactor { vm, tri_face, face_yield, fallback } => {
            let vm = vm.corner_values(tri, corners)?;
            let y = face_yield_for_tri(tri, tri_face, face_yield, *fallback)?;
            Some(vm.map(|v| safety_factor(y, v)))
        }
    }
}

/// Frame `idx`'s nodal displacements, else empty.
#[must_use]
pub fn frame_displacements(field: &WireSurfaceField, idx: usize) -> &[[f32; 3]] {
    field.frame(idx).map_or(&[], |f| f.displacements_m.as_slice())
}

/// The display-unit value of `quantity` in `frame` at corner `corner` of triangle `tri` (vertex
/// indices `corners`), when the result carries it (the safety factor needs the yields: never).
#[must_use]
pub fn corner_value(
    field: &WireSurfaceField,
    frame: FrameSel,
    quantity: ResultQuantity,
    tri: usize,
    corners: [u32; 3],
    corner: usize,
) -> Option<f32> {
    let src = source_for(field, frame, quantity, None)?;
    let v = *source_corner_values(&src, tri, corners)?.get(corner)?;
    let scaled = v * quantity.scale_for(frame.is_mode);
    scaled.is_finite().then_some(scaled)
}

/// Whether `frame` carries values for `quantity` (directly or derived from displacements).
#[must_use]
pub fn quantity_available(field: &WireSurfaceField, frame: FrameSel, quantity: ResultQuantity) -> bool {
    source_for(field, frame, quantity, None).is_some()
}

/// [`quantity_available`] with the bodies' yield strengths: the safety factor is available with
/// the von Mises field and at least one positive yield strength.
#[must_use]
pub fn quantity_available_with(field: &WireSurfaceField, frame: FrameSel, quantity: ResultQuantity, yields: &BodyYields) -> bool {
    source_for(field, frame, quantity, Some(yields)).is_some()
}

/// What to build an overlay of.
#[derive(Clone, Copy, Debug)]
pub struct OverlayRequest<'a> {
    pub frame: FrameSel,
    pub quantity: ResultQuantity,
    /// Signed deformation exaggeration (a mode shape swings through negative values).
    pub deform_scale: f32,
    pub yields: &'a BodyYields,
}

/// Build an [`OverlayMesh`] of frame 0 of a static result in SolidCraft display coordinates (mm)
/// from a SI [`WireSurfaceField`]; a negative or non-finite `deform_scale` draws the undeformed shape.
#[must_use]
pub fn build_overlay(
    bodies: Vec<String>,
    field: &WireSurfaceField,
    quantity: ResultQuantity,
    deform_scale: f32,
    fallback_normals: Option<&[[f32; 3]]>,
) -> OverlayMesh {
    let scale = if deform_scale.is_finite() && deform_scale >= 0.0 { deform_scale } else { 0.0 };
    build_overlay_for_frame(bodies, field, FrameSel::STATIC, quantity, scale, fallback_normals)
}

/// Build an [`OverlayMesh`] of `frame` with a signed deformation scale: a mode shape animates by
/// swinging `deform_scale` through negative values, while the contour stays the frame's own values.
#[must_use]
pub fn build_overlay_for_frame(
    bodies: Vec<String>,
    field: &WireSurfaceField,
    frame: FrameSel,
    quantity: ResultQuantity,
    deform_scale: f32,
    fallback_normals: Option<&[[f32; 3]]>,
) -> OverlayMesh {
    let yields = BodyYields::default();
    build_overlay_with(bodies, field, OverlayRequest { frame, quantity, deform_scale, yields: &yields }, fallback_normals, None)
}

/// Smooth display normals through solidcore's kernel service, else `fallback`, else +Z.
fn smooth_normals(points_mm: &[[f32; 3]], tris: &[[u32; 3]], fallback: Option<&[[f32; 3]]>) -> Vec<[f32; 3]> {
    let nv = points_mm.len();
    let pts: Vec<Vec3> = points_mm.iter().map(|q| Vec3::new(f64::from(q[0]), f64::from(q[1]), f64::from(q[2]))).collect();
    match solidcraft_engine::kernel::form_maths::vertex_normals(&pts, tris) {
        Ok(ns) if ns.len() == nv => ns.into_iter().map(|n| [n.x as f32, n.y as f32, n.z as f32]).collect(),
        _ => match fallback {
            Some(prev) if prev.len() == nv => prev.to_vec(),
            _ => vec![[0.0, 0.0, 1.0]; nv],
        },
    }
}

/// Preserve the solver's triangle-to-face mapping only when each tag means a distinct named
/// face. A legacy nodal pressure may be a maximum over several pairs and has no face owner.
fn pressure_tri_face(field: &WireSurfaceField, bodies: &[String], frame: FrameSel, quantity: ResultQuantity) -> Vec<u32> {
    if quantity != ResultQuantity::ContactPressure
        || field.field(frame.idx, FIELD_CONTACT_PRESSURE).is_none_or(|p| {
            p.location != fx_fea_types::FieldLocation::TriangleCorner || field.tri_indices.len().checked_mul(3) != Some(p.values.len())
        })
        || field.tri_face.len() != field.tri_indices.len()
        || field.tri_face.iter().any(|&id| id as usize >= field.face_names.len())
    {
        return Vec::new();
    }
    let mut names = std::collections::HashSet::new();
    for name in &field.face_names {
        if name.trim().is_empty() || !names.insert(name) {
            return Vec::new();
        }
        if bodies.len() > 1
            && !bodies.iter().any(|body| {
                !body.is_empty() && name.strip_prefix(body.as_str()).and_then(|s| s.strip_prefix("::")).is_some_and(|face| !face.trim().is_empty())
            })
        {
            return Vec::new();
        }
    }
    field.tri_face.clone()
}

/// The overlay of `request` with every option: the safety factor reads `request.yields`, and
/// `reuse` (the previous overlay of the same field) lends its undeformed normals and outline so an
/// animation frame does not recompute them.
#[must_use]
pub fn build_overlay_with(
    bodies: Vec<String>,
    field: &WireSurfaceField,
    request: OverlayRequest<'_>,
    fallback_normals: Option<&[[f32; 3]]>,
    reuse: Option<&OverlayMesh>,
) -> OverlayMesh {
    let OverlayRequest { frame, quantity, deform_scale, yields } = request;
    let scale = if deform_scale.is_finite() { deform_scale } else { 0.0 };
    let disp = frame_displacements(field, frame.idx);
    let finite_or_zero = |c: f32| if c.is_finite() { c } else { 0.0 };

    let undeformed_mm: Vec<[f32; 3]> = field.positions_m.iter().map(|p| p.map(|c| finite_or_zero(c * 1000.0))).collect();
    let mut positions_mm = Vec::with_capacity(undeformed_mm.len());
    for (i, p) in field.positions_m.iter().enumerate() {
        let u = disp.get(i).copied().unwrap_or([0.0; 3]);
        // SI metres -> display millimetres with optional deformation exaggeration.
        positions_mm.push([0, 1, 2].map(|k| finite_or_zero((p[k] + scale * u[k]) * 1000.0)));
    }

    let src = source_for(field, frame, quantity, Some(yields));
    let has_src = src.is_some();
    let qscale = quantity.scale_for(frame.is_mode);
    let mut tri_values = Vec::with_capacity(field.tri_indices.len());
    let mut min_sample: Option<FieldSample> = None;
    let mut max_sample: Option<FieldSample> = None;
    for (ti, tri) in field.tri_indices.iter().enumerate() {
        let Some(raw) = src.as_ref().and_then(|s| source_corner_values(s, ti, *tri)) else {
            // Withheld/unknown triangles stay NaN when a field is plotted, so they never fabricate
            // a safe cap or zero-failure value or enter the legend extremes.
            tri_values.push(if has_src { [f32::NAN; 3] } else { [0.0; 3] });
            continue;
        };
        let mut vals = [f32::NAN; 3];
        for c in 0..3 {
            let v = raw[c] * qscale;
            if !v.is_finite() {
                continue;
            }
            vals[c] = v;
            let vertex = tri[c];
            let pos_mm = positions_mm.get(vertex as usize).copied().unwrap_or([0.0; 3]);
            let sample = FieldSample { pos_mm, vertex, tri: ti as u32, corner: c as u8, value: v };
            if min_sample.is_none_or(|m| v < m.value) {
                min_sample = Some(sample);
            }
            if max_sample.is_none_or(|m| v > m.value) {
                max_sample = Some(sample);
            }
        }
        tri_values.push(vals);
    }
    let field_available = has_src && (field.tri_indices.is_empty() || min_sample.is_some());

    let (field_min, field_max) = match (min_sample, max_sample) {
        (Some(lo), Some(hi)) => (lo.value, hi.value),
        _ => (0.0, 1.0),
    };
    let field_p98 = if field_available { percentile(tri_values.iter().flatten().copied(), 0.98) } else { None };

    let normals = smooth_normals(&positions_mm, &field.tri_indices, fallback_normals);
    let same_shape = reuse.filter(|r| r.undeformed_mm == undeformed_mm && r.tri_indices == field.tri_indices);
    let undeformed_normals = if scale == 0.0 {
        normals.clone()
    } else {
        match same_shape {
            Some(r) if r.undeformed_normals.len() == undeformed_mm.len() => r.undeformed_normals.clone(),
            _ => smooth_normals(&undeformed_mm, &field.tri_indices, Some(&normals)),
        }
    };
    let feature_edges = match same_shape {
        Some(r) => r.feature_edges.clone(),
        None => feature_edges(&field.tri_indices, &field.tri_face),
    };

    OverlayMesh {
        pressure_tri_face: pressure_tri_face(field, &bodies, frame, quantity),
        bodies,
        positions_mm,
        normals,
        undeformed_mm,
        undeformed_normals,
        tri_indices: field.tri_indices.clone(),
        tri_values,
        element_edges: field.element_edges.clone(),
        feature_edges,
        field_min,
        field_max,
        field_p98,
        min_sample,
        max_sample,
        field_available,
        quantity,
        deform_scale: scale,
        frame,
    }
}

/// The `p` quantile (0..=1, nearest rank) of the finite `values`, in linear time.
#[must_use]
pub fn percentile(values: impl Iterator<Item = f32>, p: f32) -> Option<f32> {
    let mut finite: Vec<f32> = values.filter(|v| v.is_finite()).collect();
    let last = finite.len().checked_sub(1)?;
    let p = if p.is_finite() { p.clamp(0.0, 1.0) } else { 1.0 };
    let k = ((p * last as f32).round() as usize).min(last);
    let (_, nth, _) = finite.select_nth_unstable_by(k, f32::total_cmp);
    Some(*nth)
}

/// The surface edges where two CAD faces meet, plus open (single-triangle) edges, sorted.
#[must_use]
pub fn feature_edges(tris: &[[u32; 3]], tri_face: &[u32]) -> Vec<[u32; 2]> {
    // (face of the first triangle, triangles using the edge, faces differ)
    let mut seen: HashMap<(u32, u32), (u32, u32, bool)> = HashMap::with_capacity(tris.len() * 2);
    for (ti, t) in tris.iter().enumerate() {
        let face = tri_face.get(ti).copied().unwrap_or(u32::MAX);
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let key = if a < b { (a, b) } else { (b, a) };
            match seen.entry(key) {
                Entry::Vacant(e) => {
                    e.insert((face, 1, false));
                }
                Entry::Occupied(mut e) => {
                    let slot = e.get_mut();
                    slot.1 += 1;
                    slot.2 |= slot.0 != face;
                }
            }
        }
    }
    let mut out: Vec<[u32; 2]> = seen.into_iter().filter(|(_, (_, n, crease))| *n == 1 || *crease).map(|(k, _)| [k.0, k.1]).collect();
    out.sort_unstable();
    out
}

/// Suggest an automatic deformation exaggeration factor (~5% of model bounding span) for visual clarity.
#[must_use]
pub fn auto_deform_scale(field: &WireSurfaceField) -> f32 {
    physical_deform_scale(field, field.max_displacement_m())
}

/// ~5% of the model's span for a physical peak displacement `max_u` (m), within 1..=10000.
fn physical_deform_scale(field: &WireSurfaceField, max_u: f32) -> f32 {
    if !(max_u > 1e-12) {
        return 1.0;
    }
    bounding_span_m(field).map_or(1.0, |span| ((0.05 * span) / max_u).clamp(1.0, 10_000.0))
}

/// A normalised mode shape's peak displacement (the worker scales each mode to `max |u| = 1`).
const NORMALISED_PEAK: f32 = 1.0;

/// [`auto_deform_scale`] for frame `frame_idx`. A normalised mode shape (peak `|u|` of 1) is drawn
/// with its peak at about 8% of the model's largest extent, which may be well below 1.
#[must_use]
pub fn auto_deform_scale_for_frame(field: &WireSurfaceField, frame_idx: usize) -> f32 {
    let max_u = field.frame(frame_idx).map_or(0.0, |f| f.max_displacement_m);
    if (max_u - NORMALISED_PEAK).abs() > 1e-4 {
        return physical_deform_scale(field, max_u);
    }
    bounding_span_m(field).map_or(1.0, |span| (0.08 * span / NORMALISED_PEAK).clamp(1e-9, 10_000.0))
}

/// [`auto_deform_scale`] for physical frame `frame_idx` (a nonlinear load increment): never read
/// as a normalised mode shape, whatever its peak.
#[must_use]
pub fn auto_deform_scale_physical(field: &WireSurfaceField, frame_idx: usize) -> f32 {
    physical_deform_scale(field, field.frame(frame_idx).map_or(0.0, |f| f.max_displacement_m))
}

/// The largest bounding-box extent of `points`, when they have one.
#[must_use]
pub fn bounding_span(points: &[[f32; 3]]) -> Option<f32> {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in points {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(hi[2] - lo[2]);
    (span.is_finite() && span > 0.0).then_some(span)
}

/// The model's largest bounding-box extent in metres, when it has one.
fn bounding_span_m(field: &WireSurfaceField) -> Option<f32> {
    bounding_span(&field.positions_m)
}

// ---------------------------------------------------------------------------------------------
// Scientific palettes (single source of truth on `ScalarPalette`, uploaded into `u.ana_c`)
// ---------------------------------------------------------------------------------------------

/// Sample `palette` at `t` in `[0, 1]` (clamped, non-finite reads 0). The returned sRGB values
/// match the shader's palette before lighting and overlay effects.
#[must_use]
pub fn palette_rgb(palette: ScalarPalette, t: f32) -> [f32; 3] {
    palette.rgb(t)
}

/// [`palette_rgb`] with the shader's banding: `bands > 1` samples each band's middle.
#[must_use]
pub fn banded_rgb(palette: ScalarPalette, t: f32, bands: u32) -> [f32; 3] {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    if bands > 1 {
        let n = bands as f32;
        return palette_rgb(palette, ((t * n).min(n - 1.0).floor() + 0.5) / n);
    }
    palette_rgb(palette, t)
}

/// Map `v` into `[lo, hi]` as `t`; a flat or non-finite range maps everything to the middle (0.5).
#[must_use]
pub fn normalize_value(v: f32, lo: f32, hi: f32) -> f32 {
    let span = hi - lo;
    if !(span.is_finite() && span > 0.0) || !v.is_finite() {
        return 0.5;
    }
    let t = (v - lo) / span;
    if t.is_finite() { t } else { 0.5 }
}

// ---------------------------------------------------------------------------------------------
// The colour scale
// ---------------------------------------------------------------------------------------------

/// The colour scale for `overlay` on `palette` with `settings`; `min_yield_mpa` is the lowest
/// yield strength of the result's bodies (for [`ScaleMode::YieldCap`]).
#[must_use]
pub fn resolve_scale(overlay: &OverlayMesh, palette: ScalarPalette, settings: ScaleSettings, min_yield_mpa: Option<f32>) -> ResolvedScale {
    let (fmin, fmax) =
        if overlay.field_min.is_finite() && overlay.field_max.is_finite() { (overlay.field_min, overlay.field_max) } else { (0.0, 1.0) };
    let sf = palette == ScalarPalette::SafetyFactor;
    let log_life = overlay.quantity == ResultQuantity::FatigueLogLife;
    let density = overlay.quantity == ResultQuantity::Density;
    let auto = || {
        if density {
            // Void to solid: the layouts of every iteration share one scale.
            (0.0, 1.0, false, ScaleMode::Auto)
        } else if sf && log_life {
            (LOG_LIFE_RANGE.0, LOG_LIFE_RANGE.1, true, ScaleMode::Auto)
        } else if sf {
            (SF_RANGE.0, SF_RANGE.1, true, ScaleMode::Auto)
        } else if overlay.quantity == ResultQuantity::FatigueDamage {
            // Damage past 1 fails before the design life: the scale stops there, the rest glows.
            let high = fmax.min(DAMAGE_LIMIT);
            (fmin.min(high), high, fmax > DAMAGE_LIMIT, ScaleMode::Auto)
        } else if palette == ScalarPalette::Coolwarm && fmin < 0.0 && fmax > 0.0 {
            // A signed field centred on 0: zero sits in the palette's neutral middle.
            let m = fmin.abs().max(fmax.abs());
            (-m, m, false, ScaleMode::Auto)
        } else {
            (fmin, fmax, false, ScaleMode::Auto)
        }
    };
    let (mut low, mut high, over_highlight, mode) = match settings.mode {
        ScaleMode::Custom { low, high } if low.is_finite() && high.is_finite() && settings.custom_quantity.is_none_or(|q| q == overlay.quantity) => {
            (low.min(high), low.max(high), settings.custom_highlight, settings.mode)
        }
        // Only when there is something above the percentile to clip.
        ScaleMode::Percentile98 if !sf => match overlay.field_p98 {
            Some(p) if p.is_finite() && p < fmax => (fmin, p.max(fmin), true, ScaleMode::Percentile98),
            _ => auto(),
        },
        ScaleMode::YieldCap if !sf && overlay.quantity.supports_yield_cap() => match min_yield_mpa.and_then(positive) {
            Some(y) => (0.0, y, true, ScaleMode::YieldCap),
            None => auto(),
        },
        _ => auto(),
    };
    if settings.iso_clip && !matches!(mode, ScaleMode::Custom { .. }) {
        if density {
            // Only material past the solid threshold keeps its colour.
            low = tidy_solid_threshold(settings.solid_threshold).min(high);
        } else if sf && !log_life {
            high = SF_ISO_HIGH.max(low);
        } else if sf {
            // Lives past the middle of the scale read as safe.
            high = low + 0.5 * (high - low);
        } else {
            low += 0.5 * (high - low);
        }
    }
    if !(high > low) {
        // A flat field: a small symmetric span puts every value in the palette's middle.
        let pad = (low.abs() * 1e-3).max(1e-6);
        (low, high) = (low - pad, low + pad);
    }
    ResolvedScale { low, high, over_highlight, iso_clip: settings.iso_clip, mode }
}

/// The shader [`AnalysisMode::ScalarField`] that draws `scale` on `palette` in `style`.
#[must_use]
pub fn scalar_field_mode(scale: &ResolvedScale, style: ContourStyle, palette: ScalarPalette, isolines: bool) -> AnalysisMode {
    AnalysisMode::ScalarField {
        low: f64::from(scale.low),
        high: f64::from(scale.high),
        palette,
        bands: style.bands(),
        isolines: if isolines { ISOLINE_COUNT } else { 0 },
        over_highlight: scale.over_highlight,
        iso_clip: scale.iso_clip,
    }
}

// ---------------------------------------------------------------------------------------------
// Section cut
// ---------------------------------------------------------------------------------------------

/// The axis a section plane is normal to (`Off`: no cut).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SectionAxis {
    #[default]
    Off,
    X,
    Y,
    Z,
}

impl SectionAxis {
    /// Every choice, in panel order.
    pub const ALL: &'static [SectionAxis] = &[SectionAxis::Off, SectionAxis::X, SectionAxis::Y, SectionAxis::Z];

    /// The coordinate index the plane is normal to (`None` while off).
    #[must_use]
    pub const fn index(self) -> Option<usize> {
        match self {
            SectionAxis::Off => None,
            SectionAxis::X => Some(0),
            SectionAxis::Y => Some(1),
            SectionAxis::Z => Some(2),
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            SectionAxis::Off => "Off",
            SectionAxis::X => "X",
            SectionAxis::Y => "Y",
            SectionAxis::Z => "Z",
        }
    }
}

/// Smallest and largest cut position, as a share of the model's size along the axis, so the
/// plane never sits exactly on the outermost skin.
pub const SECTION_FRACTION_RANGE: (f32, f32) = (0.01, 0.99);

/// A section plane through the results: everything past it along `axis` is cut away (`flip`
/// keeps the other side), so the contour inside thick parts, holes and bonded interfaces shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SectionCut {
    pub axis: SectionAxis,
    /// Where the plane sits, as a share of the deformed model's size along `axis` (`0..1`).
    pub fraction: f32,
    /// Keep the side past the plane instead of the side before it.
    pub flip: bool,
}

impl Default for SectionCut {
    fn default() -> Self {
        Self { axis: SectionAxis::Off, fraction: 0.5, flip: false }
    }
}

impl SectionCut {
    /// Whether a plane cuts the results.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !matches!(self.axis, SectionAxis::Off)
    }

    /// The fraction actually used: clamped to [`SECTION_FRACTION_RANGE`] (a non-finite one is the middle).
    #[must_use]
    pub fn clamped_fraction(&self) -> f32 {
        if self.fraction.is_finite() { self.fraction.clamp(SECTION_FRACTION_RANGE.0, SECTION_FRACTION_RANGE.1) } else { 0.5 }
    }

    /// The plane through `bounds` (`[min, max]`, display mm), or `None` while off or when the
    /// bounds are not finite.
    #[must_use]
    pub fn plane(&self, bounds: [[f32; 3]; 2]) -> Option<SectionPlane> {
        let axis = self.axis.index()?;
        let (lo, hi) = (*bounds[0].get(axis)?, *bounds[1].get(axis)?);
        let cut = lo + self.clamped_fraction() * (hi - lo);
        cut.is_finite().then_some(SectionPlane { axis, cut, flip: self.flip })
    }
}

/// An exact axis-aligned cutting plane: a point `p` is kept when `p[axis] <= cut` (`>=` when flipped).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SectionPlane {
    pub axis: usize,
    /// The plane's coordinate along `axis` (display mm).
    pub cut: f32,
    pub flip: bool,
}

impl SectionPlane {
    /// How far past the plane `p` is: kept when `<= 0`.
    #[must_use]
    pub fn past(&self, p: [f32; 3]) -> f32 {
        let c = p.get(self.axis).copied().unwrap_or(self.cut);
        if self.flip { self.cut - c } else { c - self.cut }
    }

    /// Whether `p` stays (on the plane counts as kept).
    #[must_use]
    pub fn keeps(&self, p: [f32; 3]) -> bool {
        self.past(p) <= 0.0
    }

    /// The part of segment `a → b` on the kept side, with the share along it of each end
    /// (`None`: all of it is cut away).
    #[must_use]
    pub fn clip_segment(&self, a: [f32; 3], b: [f32; 3]) -> Option<(f32, f32)> {
        let (da, db) = (self.past(a), self.past(b));
        match (da <= 0.0, db <= 0.0) {
            (true, true) => Some((0.0, 1.0)),
            (false, false) => None,
            (true, false) => Some((0.0, crossing(da, db))),
            (false, true) => Some((crossing(da, db), 1.0)),
        }
    }
}

/// The share along an edge from a point `da` past the plane to one `db` past it where it
/// crosses the plane (the two lie on opposite sides).
fn crossing(da: f32, db: f32) -> f32 {
    let den = da - db;
    if den != 0.0 && den.is_finite() { (da / den).clamp(0.0, 1.0) } else { 0.0 }
}

/// `a + s (b - a)` component-wise.
#[must_use]
pub fn lerp3(a: [f32; 3], b: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] + s * (b[0] - a[0]), a[1] + s * (b[1] - a[1]), a[2] + s * (b[2] - a[2])]
}

/// The axis-aligned bounds `[min, max]` of the finite `points` (display mm).
#[must_use]
pub fn bounds_mm(points: &[[f32; 3]]) -> Option<[[f32; 3]; 2]> {
    let mut out: Option<[[f32; 3]; 2]> = None;
    for p in points.iter().filter(|p| p.iter().all(|c| c.is_finite())) {
        let b = out.get_or_insert([*p, *p]);
        for k in 0..3 {
            b[0][k] = b[0][k].min(p[k]);
            b[1][k] = b[1][k].max(p[k]);
        }
    }
    out
}

/// The section plane through `overlay`'s deformed bounds (`None` while the cut is off).
#[must_use]
pub fn section_plane(overlay: &OverlayMesh, cut: SectionCut) -> Option<SectionPlane> {
    if !cut.is_active() {
        return None;
    }
    cut.plane(bounds_mm(&overlay.positions_mm)?)
}

/// One triangle corner carried through a cut: position, normal and value, each interpolated
/// linearly along the edge it was cut from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClipVertex {
    pub p: [f32; 3],
    pub n: [f32; 3],
    pub v: f32,
}

impl ClipVertex {
    fn lerp(self, other: ClipVertex, s: f32) -> ClipVertex {
        ClipVertex { p: lerp3(self.p, other.p, s), n: lerp3(self.n, other.n, s), v: self.v + s * (other.v - self.v) }
    }
}

/// What is left of one triangle after a cut: up to two triangles on the kept side (same
/// winding) and, for a triangle the plane passes through, the cut edge across it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClippedTriangle {
    tris: [[ClipVertex; 3]; 2],
    count: usize,
    /// The two points where the plane crosses the triangle (with their normals), when it does.
    pub edge: Option<[ClipVertex; 2]>,
}

impl ClippedTriangle {
    /// The whole triangle, uncut.
    #[must_use]
    pub fn whole(corners: [ClipVertex; 3]) -> Self {
        let mut out = Self::default();
        out.tris[0] = corners;
        out.count = 1;
        out
    }

    /// The kept triangles (none, one or two).
    #[must_use]
    pub fn tris(&self) -> &[[ClipVertex; 3]] {
        self.tris.get(..self.count).unwrap_or(&[])
    }
}

/// Cut triangle `corners` by `plane` exactly: a triangle wholly on the kept side comes back
/// unchanged, one wholly past it comes back empty, and one the plane passes through comes back
/// as the one or two triangles of its kept part plus the cut edge, every new corner's position,
/// normal and value interpolated linearly along the edge it lies on.
#[must_use]
pub fn clip_triangle(plane: &SectionPlane, corners: [ClipVertex; 3]) -> ClippedTriangle {
    let d = corners.map(|c| plane.past(c.p));
    let mut out = ClippedTriangle::default();
    if d.iter().all(|v| *v <= 0.0) {
        return ClippedTriangle::whole(corners);
    }
    if !d.iter().any(|v| *v < 0.0) {
        // Nothing strictly inside: at most an edge lies on the plane, which the kept neighbour draws.
        return out;
    }
    // Sutherland–Hodgman against one plane: the kept polygon has three or four corners.
    let mut poly = [ClipVertex::default(); 4];
    let mut len = 0usize;
    let mut on_plane = [ClipVertex::default(); 2];
    let mut on_len = 0usize;
    fn push(buf: &mut [ClipVertex], len: &mut usize, v: ClipVertex) {
        if let Some(slot) = buf.get_mut(*len) {
            *slot = v;
            *len += 1;
        }
    }
    for i in 0..3 {
        let j = (i + 1) % 3;
        let (a, b, da, db) = (corners[i], corners[j], d[i], d[j]);
        if da <= 0.0 {
            push(&mut poly, &mut len, a);
            if da == 0.0 {
                push(&mut on_plane, &mut on_len, a);
            }
        }
        if (da < 0.0 && db > 0.0) || (da > 0.0 && db < 0.0) {
            let x = a.lerp(b, crossing(da, db));
            push(&mut poly, &mut len, x);
            push(&mut on_plane, &mut on_len, x);
        }
    }
    if len >= 3 {
        out.tris[0] = [poly[0], poly[1], poly[2]];
        out.count = 1;
        if len == 4 {
            out.tris[1] = [poly[0], poly[2], poly[3]];
            out.count = 2;
        }
    }
    if on_len == 2 {
        out.edge = Some(on_plane);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------------

/// What [`draw_overlay`] draws besides the contour.
#[derive(Clone, Copy, Debug, Default)]
pub struct DrawOptions {
    /// The mesh edges over the deformed contour ([`wireframe_edges`]).
    pub show_edges: bool,
    /// The undeformed shape as translucent glass with its face boundaries.
    pub show_ghost: bool,
    /// The section plane cutting the contour, the ghost and the edges ([`section_plane`]).
    pub section: Option<SectionPlane>,
    /// Isolate's dimmed region: mesh edges wholly inside it are left out.
    pub iso_clip: Option<IsoClip>,
}

/// The region Isolate dims ([`ResolvedScale::iso_clip`]): values below the scale's low end, or
/// above its high end for the safety factor palette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IsoClip {
    Below(f32),
    Above(f32),
}

impl IsoClip {
    /// The dimmed region of `scale` drawn in `palette`, when Isolate is on.
    #[must_use]
    pub fn of(scale: &ResolvedScale, palette: ScalarPalette) -> Option<Self> {
        if !scale.iso_clip {
            return None;
        }
        Some(if palette == ScalarPalette::SafetyFactor { IsoClip::Above(scale.high) } else { IsoClip::Below(scale.low) })
    }

    /// Whether `v` is dimmed (a non-finite value is not).
    #[must_use]
    pub fn dims(self, v: f32) -> bool {
        match self {
            IsoClip::Below(low) => v < low,
            IsoClip::Above(high) => v > high,
        }
    }
}

/// Most mesh edges the Mesh Edges view draws (a larger mesh shows an even sample of them).
pub const MAX_WIREFRAME_EDGES: usize = 60_000;

/// The mesh edges the Mesh Edges view draws: the Tet10 element boundary edges when the result
/// carries them, else every surface triangle edge once (as `(min, max)` vertex pairs); at most
/// [`MAX_WIREFRAME_EDGES`], spread evenly over the mesh.
#[must_use]
pub fn wireframe_edges(overlay: &OverlayMesh) -> Vec<[u32; 2]> {
    let all: Vec<[u32; 2]> = if overlay.element_edges.is_empty() {
        let mut seen = std::collections::HashSet::with_capacity(overlay.tri_indices.len().saturating_mul(3) / 2);
        let mut out = Vec::new();
        for t in &overlay.tri_indices {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let e = [a.min(b), a.max(b)];
                if a != b && seen.insert(e) {
                    out.push(e);
                }
            }
        }
        out
    } else {
        overlay.element_edges.clone()
    };
    if all.len() <= MAX_WIREFRAME_EDGES {
        return all;
    }
    let stride = all.len().div_ceil(MAX_WIREFRAME_EDGES).max(1);
    all.into_iter().step_by(stride).take(MAX_WIREFRAME_EDGES).collect()
}

/// Each vertex's plotted value (from its triangles' corners; `NaN` where none).
fn vertex_field(overlay: &OverlayMesh) -> Vec<f32> {
    if overlay.quantity == ResultQuantity::ContactPressure {
        // An edge can border both a loaded and a free face. Withhold conflicting corner
        // values so iso-clipping keeps that edge regardless of triangle order.
        return crate::pins::vertex_values(overlay);
    }
    let mut v = vec![f32::NAN; overlay.positions_mm.len()];
    for (t, vals) in overlay.tri_indices.iter().zip(&overlay.tri_values) {
        for k in 0..3 {
            if vals[k].is_finite()
                && let Some(slot) = v.get_mut(t[k] as usize)
            {
                *slot = vals[k];
            }
        }
    }
    v
}

/// Width (pixels) of the cut boundary drawn where the section plane meets the surface.
pub const SECTION_EDGE_WIDTH: f32 = 2.0;

fn tri_corners(points: &[[f32; 3]], normals: &[[f32; 3]], tri: [u32; 3]) -> Option<[([f32; 3], [f32; 3]); 3]> {
    let get = |i: u32| -> Option<([f32; 3], [f32; 3])> { Some((*points.get(i as usize)?, *normals.get(i as usize)?)) };
    Some([get(tri[0])?, get(tri[1])?, get(tri[2])?])
}

/// Every kept part of the triangle with `corners` and corner `values`: the whole triangle without
/// a section, else what [`clip_triangle`] leaves (with the cut edge).
fn section_parts(section: Option<&SectionPlane>, corners: [([f32; 3], [f32; 3]); 3], values: [f32; 3]) -> ClippedTriangle {
    let verts = [0, 1, 2].map(|c| ClipVertex { p: corners[c].0, n: corners[c].1, v: values[c] });
    match section {
        Some(plane) => clip_triangle(plane, verts),
        None => ClippedTriangle::whole(verts),
    }
}

/// The kept part of segment `a → b` (with normals `na`, `nb`), or `None` when cut away.
fn section_segment(
    section: Option<&SectionPlane>,
    a: [f32; 3],
    b: [f32; 3],
    na: [f32; 3],
    nb: [f32; 3],
) -> Option<([f32; 3], [f32; 3], [[f32; 3]; 2])> {
    let Some(plane) = section else { return Some((a, b, [na, nb])) };
    let (s0, s1) = plane.clip_segment(a, b)?;
    (s1 > s0).then(|| (lerp3(a, b, s0), lerp3(a, b, s1), [lerp3(na, nb, s0), lerp3(na, nb, s1)]))
}

/// Push the contour overlay mesh (valued triangles for `AnalysisMode::ScalarField`), the optional
/// undeformed ghost and the optional element wireframe into the live `GpuScene`. With a section
/// plane, every triangle and edge is cut exactly at the plane and the cut boundary is drawn in
/// the accent colour.
pub fn draw_overlay(overlay: &OverlayMesh, sc: &mut GpuScene, opts: DrawOptions) {
    let tk = Tokens::get();
    let base = sc.color(NEUTRAL_RGBA);
    let section = opts.section.as_ref();
    let cut_col = section.map(|_| sc.color(tk.accent.to_srgba_unmultiplied()));
    for (tri, vals) in overlay.tri_indices.iter().zip(&overlay.tri_values) {
        let Some(corners) = tri_corners(&overlay.positions_mm, &overlay.normals, *tri) else { continue };
        let valued = overlay.field_available && vals.iter().all(|v| v.is_finite());
        let parts = section_parts(section, corners, if valued { *vals } else { [0.0; 3] });
        for part in parts.tris() {
            for c in part {
                if valued {
                    // Raw values: the shader needs those past the scale for its highlight and clip.
                    sc.tri_value(c.p, c.n, base, c.v);
                } else {
                    sc.tri(c.p, c.n, base);
                }
            }
        }
        if let (Some(col), Some([a, b])) = (cut_col, parts.edge) {
            sc.lifted_line(a.p, b.p, col, SECTION_EDGE_WIDTH, [a.n, b.n]);
        }
    }

    if opts.show_ghost && !overlay.undeformed_mm.is_empty() {
        // Glass carries no value, so the scalar-field shading leaves it as glass.
        let ghost = sc.color(GHOST_RGBA);
        for tri in &overlay.tri_indices {
            let Some(corners) = tri_corners(&overlay.undeformed_mm, &overlay.undeformed_normals, *tri) else { continue };
            for part in section_parts(section, corners, [0.0; 3]).tris() {
                for c in part {
                    sc.glass_tri(c.p, c.n, ghost);
                }
            }
        }
        if !opts.show_edges {
            let edge = sc.color(GHOST_EDGE_RGBA);
            for e in &overlay.feature_edges {
                if let (Some(&a), Some(&b)) = (overlay.undeformed_mm.get(e[0] as usize), overlay.undeformed_mm.get(e[1] as usize))
                    && let Some((a, b, _)) = section_segment(section, a, b, [0.0; 3], [0.0; 3])
                {
                    sc.line(a, b, edge, 1.0, false);
                }
            }
        }
    }

    if opts.show_edges {
        let edge_col = sc.color(tk.body_edge.to_srgba_unmultiplied());
        let clip = opts.iso_clip.filter(|_| overlay.field_available);
        let values = clip.map(|_| vertex_field(overlay));
        for e in &wireframe_edges(overlay) {
            let (a, b) = (e[0] as usize, e[1] as usize);
            if let (Some(clip), Some(values)) = (clip, values.as_ref()) {
                let dimmed = |i: usize| values.get(i).is_some_and(|v| clip.dims(*v));
                if dimmed(a) && dimmed(b) {
                    continue;
                }
            }
            if let (Some(&p0), Some(&p1), Some(&n0), Some(&n1)) =
                (overlay.positions_mm.get(a), overlay.positions_mm.get(b), overlay.normals.get(a), overlay.normals.get(b))
                && let Some((p0, p1, normals)) = section_segment(section, p0, p1, n0, n1)
            {
                sc.lifted_line(p0, p1, edge_col, 1.0, normals);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Filled section caps (marching tetrahedra through the solid's volume field)
// ---------------------------------------------------------------------------------------------

/// The crossing of tet edge `a → b` (`a` past the plane by `da`, `b` by `db`, on opposite sides).
fn edge_crossing(pa: [f32; 3], pb: [f32; 3], va: f32, vb: f32, da: f32, db: f32) -> ([f32; 3], f32) {
    let s = crossing(da, db);
    (lerp3(pa, pb, s), va + s * (vb - va))
}

/// Component `k` of `(b - a) × (c - a)`, by index (the plane's own axis of the triangle's normal).
fn normal_component(a: [f32; 3], b: [f32; 3], c: [f32; 3], k: usize) -> f32 {
    let (i, j) = ((k + 1) % 3, (k + 2) % 3);
    let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
    u[i] * v[j] - u[j] * v[i]
}

/// Push triangle `pts`/`vals` wound so it faces the cut-away side (normal `n`), unless degenerate.
fn push_cap(out: &mut Vec<[ClipVertex; 3]>, plane: &SectionPlane, n: [f32; 3], pts: [[f32; 3]; 3], vals: [f32; 3]) {
    let along = normal_component(pts[0], pts[1], pts[2], plane.axis);
    if !(along.is_finite() && along != 0.0) {
        return;
    }
    // Not flipped, the cut-away side is +axis: the triangle must face +axis (and -axis flipped).
    let order = if (along > 0.0) != plane.flip { [0, 1, 2] } else { [0, 2, 1] };
    out.push(order.map(|c| ClipVertex { p: pts[c], n, v: vals[c] }));
}

/// The filled cap where `plane` cuts the solid of tetrahedra `tets` (corner indices into
/// `positions_mm` and the per-node `values`): marching tetrahedra, exact per tet. A tet with one
/// corner on the far side of the others gives one triangle, one split two and two a quad (two
/// triangles); every corner's position and value is interpolated linearly along the edge it lies
/// on, and every triangle is flat with its normal toward the cut-away side. A corner on the plane
/// counts as kept; tets with an index out of range or a non-finite corner are skipped.
#[must_use]
pub fn march_section(positions_mm: &[[f32; 3]], values: &[f32], tets: &[[u32; 4]], plane: &SectionPlane) -> Vec<[ClipVertex; 3]> {
    let mut n = [0.0f32; 3];
    if let Some(slot) = n.get_mut(plane.axis) {
        *slot = if plane.flip { -1.0 } else { 1.0 };
    }
    let mut out = Vec::new();
    for tet in tets {
        let mut p = [[0.0f32; 3]; 4];
        let mut v = [0.0f32; 4];
        let mut d = [0.0f32; 4];
        let mut ok = true;
        for c in 0..4 {
            match (positions_mm.get(tet[c] as usize), values.get(tet[c] as usize)) {
                (Some(pc), Some(vc)) if pc.iter().all(|x| x.is_finite()) && vc.is_finite() => {
                    p[c] = *pc;
                    v[c] = *vc;
                    d[c] = plane.past(*pc);
                }
                _ => ok = false,
            }
        }
        if !ok {
            continue;
        }
        let mut above = [0usize; 4];
        let mut below = [0usize; 4];
        let (mut na, mut nb) = (0usize, 0usize);
        for (c, dc) in d.iter().enumerate() {
            if *dc > 0.0 {
                above[na] = c;
                na += 1;
            } else {
                below[nb] = c;
                nb += 1;
            }
        }
        let cross = |a: usize, b: usize| edge_crossing(p[a], p[b], v[a], v[b], d[a], d[b]);
        match (na, nb) {
            (1, 3) | (3, 1) => {
                // The lone corner and the three edges leaving it.
                let (lone, others) = if na == 1 { (above[0], [below[0], below[1], below[2]]) } else { (below[0], [above[0], above[1], above[2]]) };
                let x = others.map(|o| cross(lone, o));
                push_cap(&mut out, plane, n, x.map(|e| e.0), x.map(|e| e.1));
            }
            (2, 2) => {
                let ([a, b], [c, e]) = ([above[0], above[1]], [below[0], below[1]]);
                // In order round the quad: edges a-c, a-e, b-e, b-c.
                let x = [cross(a, c), cross(a, e), cross(b, e), cross(b, c)];
                push_cap(&mut out, plane, n, [x[0].0, x[1].0, x[2].0], [x[0].1, x[1].1, x[2].1]);
                push_cap(&mut out, plane, n, [x[0].0, x[2].0, x[3].0], [x[0].1, x[2].1, x[3].1]);
            }
            _ => {}
        }
    }
    out
}

/// The display-unit values of `quantity` at every node of `volume` (`None` when the volume field
/// does not carry it). The safety factor reads `yield_mpa` against the interior von Mises stress.
#[must_use]
pub fn volume_values(volume: &WireVolumeField, quantity: ResultQuantity, yield_mpa: Option<f32>) -> Option<Vec<f32>> {
    let nn = volume.positions_m.len();
    let values: Vec<f32> = if quantity == ResultQuantity::SafetyFactor {
        let y = yield_mpa.and_then(positive)?;
        volume.field(FIELD_VON_MISES_AVG)?.values.iter().map(|v| safety_factor(y, *v)).collect()
    } else if let Some(f) = volume.field(quantity.field_name()) {
        f.values.iter().map(|v| v * quantity.scale()).collect()
    } else if volume.displacements_m.len() == nn {
        let qs = quantity.scale();
        match quantity {
            ResultQuantity::DisplacementMagMm => volume.displacements_m.iter().map(|u| magnitude3(*u) * qs).collect(),
            ResultQuantity::DisplacementXMm => volume.displacements_m.iter().map(|u| u[0] * qs).collect(),
            ResultQuantity::DisplacementYMm => volume.displacements_m.iter().map(|u| u[1] * qs).collect(),
            ResultQuantity::DisplacementZMm => volume.displacements_m.iter().map(|u| u[2] * qs).collect(),
            _ => return None,
        }
    } else {
        return None;
    };
    (values.len() == nn).then_some(values)
}

/// The filled section caps of `volume` cut by `plane`, with the deformation exaggerated by
/// `deform_scale` as the surface overlay draws it (display millimetres).
#[must_use]
pub fn section_caps(
    volume: &WireVolumeField,
    quantity: ResultQuantity,
    deform_scale: f32,
    yield_mpa: Option<f32>,
    plane: &SectionPlane,
) -> Vec<[ClipVertex; 3]> {
    let Some(values) = volume_values(volume, quantity, yield_mpa) else { return Vec::new() };
    let scale = if deform_scale.is_finite() { deform_scale } else { 0.0 };
    let positions_mm: Vec<[f32; 3]> = volume
        .positions_m
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let u = volume.displacements_m.get(i).copied().unwrap_or([0.0; 3]);
            [0, 1, 2].map(|k| (p[k] + scale * u[k]) * 1000.0)
        })
        .collect();
    march_section(&positions_mm, &values, &volume.tet_corners, plane)
}

/// Push the filled section caps (valued triangles, shaded like the contour).
pub fn draw_section_caps(caps: &[[ClipVertex; 3]], sc: &mut GpuScene) {
    let base = sc.color(NEUTRAL_RGBA);
    for tri in caps {
        for c in tri {
            sc.tri_value(c.p, c.n, base, c.v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fx_fea_types::{FieldLocation, SurfaceFrame};

    fn corner_field() -> WireSurfaceField {
        WireSurfaceField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0], [0.01, 0.01, 0.0]],
            tri_indices: vec![[0, 1, 2], [1, 3, 2]],
            tri_face: vec![0, 0],
            face_names: vec!["F1".into()],
            element_edges: vec![[0, 1], [1, 3], [3, 2], [2, 0]],
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vec![[0.0; 3], [1e-6, 0.0, 0.0], [0.0, 2e-6, 0.0], [0.0, 0.0, 3e-6]],
                max_displacement_m: 3e-6,
                fields: vec![fx_fea_types::NamedScalarField {
                    name: FIELD_VON_MISES_UNAVG.into(),
                    unit: "Pa".into(),
                    location: FieldLocation::TriangleCorner,
                    min_val: 1e6,
                    max_val: 9e6,
                    values: vec![1e6, 2e6, 3e6, 9e6, 4e6, 5e6],
                }],
                value: None,
                sample_index: None,
            }],
        }
    }

    fn node_field(name: &str, values: Vec<f32>) -> NamedScalarField {
        let min_val = values.iter().copied().fold(f32::INFINITY, f32::min);
        let max_val = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        NamedScalarField { name: name.into(), unit: "Pa".into(), location: FieldLocation::Node, min_val, max_val, values }
    }

    /// A strip of `n` vertex pairs (2n vertices, 2(n-1) triangles) along X, faces alternating per
    /// segment, with a node von Mises field `vm(i)` (Pa).
    fn strip(n: usize, vm: impl Fn(usize) -> f32, face_names: Vec<String>) -> WireSurfaceField {
        let mut positions_m = Vec::new();
        let mut vm_values = Vec::new();
        for i in 0..n {
            positions_m.push([i as f32 * 0.001, 0.0, 0.0]);
            positions_m.push([i as f32 * 0.001, 0.001, 0.0]);
            vm_values.push(vm(2 * i));
            vm_values.push(vm(2 * i + 1));
        }
        let mut tri_indices = Vec::new();
        let mut tri_face = Vec::new();
        let faces = face_names.len().max(1) as u32;
        for i in 0..n.saturating_sub(1) {
            let (a, b, c, d) = ((2 * i) as u32, (2 * i + 1) as u32, (2 * i + 2) as u32, (2 * i + 3) as u32);
            tri_indices.push([a, c, b]);
            tri_indices.push([b, c, d]);
            let f = if (i as u32) < (n as u32 - 1) / 2 { 0 } else { faces - 1 };
            tri_face.push(f);
            tri_face.push(f);
        }
        let nv = positions_m.len();
        WireSurfaceField {
            positions_m,
            tri_indices,
            tri_face,
            face_names,
            element_edges: Vec::new(),
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vec![[0.0, 0.0, 1e-6]; nv],
                max_displacement_m: 1e-6,
                fields: vec![node_field(FIELD_VON_MISES_AVG, vm_values)],
                value: None,
                sample_index: None,
            }],
        }
    }

    #[test]
    fn overlay_tracks_exact_extremes_for_corner_and_derived_fields() {
        let sf = corner_field();
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::VonMisesUnavgMpa, 0.0, None);
        assert!(ov.field_available);
        assert_eq!(ov.field_max, 9.0);
        assert_eq!(ov.field_min, 1.0);
        let max = ov.max_sample.unwrap();
        assert_eq!((max.tri, max.corner, max.vertex), (1, 0, 1));
        assert_eq!(ov.max_pos_mm(), Some([10.0, 0.0, 0.0]));
        assert_eq!(ov.element_edges.len(), 4);
        // The undeformed ghost and its outline ride along; a flat drawing shares its normals.
        assert_eq!(ov.undeformed_mm, ov.positions_mm);
        assert_eq!(ov.undeformed_normals, ov.normals);
        assert_eq!(ov.feature_edges, vec![[0, 1], [0, 2], [1, 3], [2, 3]], "one face: only the open rim");

        // Missing stress field: unavailable, bare deformed shape.
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        assert!(!ov.field_available);
        assert!(ov.max_sample.is_none());

        // Displacement fields derive from frame-0 displacements when not sent.
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::DisplacementZMm, 0.0, None);
        assert!(ov.field_available);
        assert!((ov.field_max - 3e-3).abs() < 1e-9);
        assert_eq!(ov.max_sample.unwrap().vertex, 3);
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::DisplacementMagMm, 1000.0, None);
        assert!((ov.field_max - 3e-3).abs() < 1e-9);
        // Deformed position includes the 1000x exaggeration: z = 3e-6 m * 1000 -> 3 mm.
        assert!((ov.max_pos_mm().unwrap()[2] - 3.0).abs() < 1e-4);
        // The ghost stays where the part started.
        assert!((ov.undeformed_mm[3][2]).abs() < 1e-6);
        assert_eq!(ov.undeformed_normals.len(), 4);

        // Fixed ranges are ordered; non-finite overrides fall back to auto.
        assert_eq!(ov.active_range(Some((5.0, 1.0))), (1.0, 5.0));
        assert_eq!(ov.active_range(Some((f32::NAN, 1.0))), (ov.field_min, ov.field_max));
    }

    #[test]
    fn every_palette_is_finite_in_range_with_distinct_ends_and_matches_the_shader_stops() {
        for p in [ScalarPalette::Turbo, ScalarPalette::Inferno, ScalarPalette::Coolwarm, ScalarPalette::Viridis, ScalarPalette::SafetyFactor] {
            for i in 0..=200 {
                let c = palette_rgb(p, i as f32 / 200.0);
                assert!(c.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)), "{p:?} at {i}: {c:?}");
            }
            let (a, b) = (palette_rgb(p, 0.0), palette_rgb(p, 1.0));
            assert!((0..3).map(|k| (a[k] - b[k]).abs()).sum::<f32>() > 0.3, "{p:?}: ends {a:?} {b:?}");
            // Out-of-range and non-finite inputs clamp.
            assert_eq!(palette_rgb(p, -4.0), a);
            assert_eq!(palette_rgb(p, 9.0), b);
            assert_eq!(palette_rgb(p, f32::NAN), a);
        }
        // Exact shader stops.
        assert_eq!(palette_rgb(ScalarPalette::Inferno, 0.0), [0.08, 0.04, 0.21]);
        assert_eq!(palette_rgb(ScalarPalette::Viridis, 1.0), [0.99, 0.91, 0.15]);
        let mid = palette_rgb(ScalarPalette::Coolwarm, 0.4);
        assert!((0..3).all(|k| (mid[k] - [0.78, 0.82, 0.88][k]).abs() < 1e-5), "Coolwarm's neutral middle: {mid:?}");
        // Turbo: dark blue-violet at 0, dark red at 1 (the polynomial's ends).
        let (lo, hi) = (palette_rgb(ScalarPalette::Turbo, 0.0), palette_rgb(ScalarPalette::Turbo, 1.0));
        assert!((lo[0] - 0.135_721_38).abs() < 1e-6 && (lo[1] - 0.091_402_61).abs() < 1e-6 && (lo[2] - 0.106_673_3).abs() < 1e-6);
        assert!(hi[0] > hi[1] && hi[0] > hi[2]);
        // The safety-factor ramp: red failing end, blue safe end.
        let (fail, safe) = (palette_rgb(ScalarPalette::SafetyFactor, 0.0), palette_rgb(ScalarPalette::SafetyFactor, 1.0));
        assert!(fail[0] > 0.9 && fail[0] > fail[1] && fail[0] > fail[2], "failing is red: {fail:?}");
        assert!(safe[2] > safe[0] && safe[2] > 0.6, "safe is blue: {safe:?}");
        // Banding samples band middles.
        assert_eq!(banded_rgb(ScalarPalette::Viridis, 0.01, 12), palette_rgb(ScalarPalette::Viridis, 0.5 / 12.0));
        assert_eq!(banded_rgb(ScalarPalette::Viridis, 1.0, 12), palette_rgb(ScalarPalette::Viridis, 11.5 / 12.0));
        assert_eq!(banded_rgb(ScalarPalette::Viridis, 0.3, 0), palette_rgb(ScalarPalette::Viridis, 0.3));
    }

    #[test]
    fn auto_palettes_follow_the_quantity_and_the_safety_factor_keeps_its_ramp() {
        use ResultQuantity as Q;
        for (q, p) in [
            (Q::VonMisesAvgMpa, ScalarPalette::Turbo),
            (Q::VonMisesUnavgMpa, ScalarPalette::Turbo),
            (Q::DisplacementMagMm, ScalarPalette::Turbo),
            (Q::TemperatureC, ScalarPalette::Inferno),
            (Q::HeatFluxWm2, ScalarPalette::Inferno),
            (Q::DisplacementXMm, ScalarPalette::Coolwarm),
            (Q::DisplacementYMm, ScalarPalette::Coolwarm),
            (Q::DisplacementZMm, ScalarPalette::Coolwarm),
            (Q::PrincipalMaxMpa, ScalarPalette::Coolwarm),
            (Q::PrincipalMinMpa, ScalarPalette::Coolwarm),
            (Q::SafetyFactor, ScalarPalette::SafetyFactor),
        ] {
            assert_eq!(PaletteChoice::Auto.resolve(q), p, "{q:?}");
        }
        assert_eq!(PaletteChoice::Viridis.resolve(Q::VonMisesAvgMpa), ScalarPalette::Viridis);
        assert_eq!(PaletteChoice::Turbo.resolve(Q::SafetyFactor), ScalarPalette::SafetyFactor);
        assert_eq!(Q::SafetyFactor.label(), "Safety Factor");
        assert_eq!(Q::SafetyFactor.short_label(), "Safety Factor");
        assert_eq!(Q::SafetyFactor.unit(), "");
        assert!(Q::SafetyFactor.is_structural() && !Q::SafetyFactor.is_stress());
    }

    #[test]
    fn the_safety_factor_uses_each_bodys_own_yield_strength() {
        // Left half on the steel body (250 MPa), right half on the aluminium one (276 MPa).
        let names = vec!["Steel Plate::F1:+z".to_owned(), "Al Bracket::F2:+z".to_owned()];
        let field = strip(10, |_| 100e6, names);
        let yields = BodyYields { by_body: vec![("Steel Plate".into(), 250.0), ("Al Bracket".into(), 276.0)], fallback_mpa: None };
        let req = OverlayRequest { frame: FrameSel::STATIC, quantity: ResultQuantity::SafetyFactor, deform_scale: 0.0, yields: &yields };
        let ov = build_overlay_with(vec!["Steel Plate".into(), "Al Bracket".into()], &field, req, None, None);
        assert!(ov.field_available);
        let first = ov.tri_values.first().copied().unwrap();
        let last = ov.tri_values.last().copied().unwrap();
        assert!(first.iter().all(|v| (v - 2.5).abs() < 1e-4), "steel: 250 / 100 = 2.5, got {first:?}");
        assert!(last.iter().all(|v| (v - 2.76).abs() < 1e-4), "aluminium: 276 / 100 = 2.76, got {last:?}");
        assert!((ov.field_min - 2.5).abs() < 1e-4 && (ov.field_max - 2.76).abs() < 1e-4);
        assert!(quantity_available_with(&field, FrameSel::STATIC, ResultQuantity::SafetyFactor, &yields));

        // The longest body name wins, an unqualified face takes the fallback, unknown qualified
        // bodies withhold instead of borrowing fallback, and none is none.
        let y = BodyYields { by_body: vec![("Al".into(), 1.0), ("Al Bracket".into(), 276.0)], fallback_mpa: Some(40.0) };
        assert_eq!(y.for_face("Al Bracket::F2:+z"), Some(276.0));
        assert_eq!(y.body_for_face("Al Bracket::F2:+z"), Some("Al Bracket"));
        assert_eq!(y.for_face("F1:+z"), Some(40.0));
        assert_eq!(y.for_face("Other::F1"), None);
        assert_eq!(y.body_for_face("Other::F1"), None);
        assert_eq!(y.min_mpa(), Some(1.0));
        assert_eq!(BodyYields::default().for_face("Al::F"), None);

        // A longer body prefix without yield strength withholds rather than matching a shorter
        // prefix or falling back.
        let shadowed = BodyYields { by_body: vec![("Al".into(), 250.0), ("Al::Sub".into(), 0.0)], fallback_mpa: Some(40.0) };
        assert_eq!(shadowed.body_for_face("Al::Sub::F1"), Some("Al::Sub"));
        assert_eq!(shadowed.for_face("Al::Sub::F1"), None);
        assert_eq!(shadowed.for_face("Al::F1"), Some(250.0));

        // Conflicting duplicate body entries withhold.
        let dup = BodyYields { by_body: vec![("Bar".into(), 250.0), ("Bar".into(), 50.0)], fallback_mpa: None };
        assert_eq!(dup.for_face("Bar::F1"), None);

        // No positive yield strength anywhere: no safety factor.
        let none = BodyYields { by_body: vec![("Steel Plate".into(), 0.0)], fallback_mpa: Some(f32::NAN) };
        assert!(!none.any_positive());
        assert!(!quantity_available_with(&field, FrameSel::STATIC, ResultQuantity::SafetyFactor, &none));
        assert!(!quantity_available(&field, FrameSel::STATIC, ResultQuantity::SafetyFactor), "the yields are needed");
        // Mode shapes carry no stress.
        assert!(!quantity_available_with(&field, FrameSel::mode(0), ResultQuantity::SafetyFactor, &yields));

        // Clamped into 0..=15, and a near-zero stress reads the cap.
        assert_eq!(safety_factor(250.0, 0.0), SF_CAP);
        assert_eq!(safety_factor(250.0, 500e6), 0.5);
        assert_eq!(safety_factor(250.0, f32::NAN), SF_CAP);
    }

    #[test]
    fn mixed_material_safety_overlay_withholds_unknown_body_faces_and_ambiguous_section_fills() {
        use solidcraft_viewport_gpu::view::{NO_VALUE, TRI_SIZE, TRI_VALUE_AT};

        // Left half on SteelBar (250 MPa), right half on GlassBar (no yield strength -> 0.0).
        let names = vec!["SteelBar::F1:+z".to_owned(), "GlassBar::F2:+z".to_owned()];
        let field = strip(10, |_| 100e6, names);
        let partial = BodyYields { by_body: vec![("SteelBar".into(), 250.0), ("GlassBar".into(), 0.0)], fallback_mpa: None };
        let req = OverlayRequest { frame: FrameSel::STATIC, quantity: ResultQuantity::SafetyFactor, deform_scale: 0.0, yields: &partial };
        let ov = build_overlay_with(vec!["SteelBar".into(), "GlassBar".into()], &field, req, None, None);
        assert!(ov.field_available, "SteelBar still has valid safety factor values");
        let first = ov.tri_values.first().copied().unwrap();
        let last = ov.tri_values.last().copied().unwrap();
        assert!(first.iter().all(|v| (v - 2.5).abs() < 1e-4), "SteelBar: 250 / 100 = 2.5, got {first:?}");
        assert!(last.iter().all(|v| v.is_nan()), "GlassBar without yield must withhold (NaN), not fabricate SF_CAP: {last:?}");
        assert!((ov.field_min - 2.5).abs() < 1e-4 && (ov.field_max - 2.5).abs() < 1e-4, "unknown body must not enter legend extremes");
        assert!(ov.max_sample.is_some_and(|s| s.value < 3.0), "no fabricated SF_CAP max sample");

        // Drawing emits scalar values for SteelBar and NO_VALUE neutral triangles for GlassBar.
        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions::default());
        let words: Vec<u32> = sc
            .tris
            .as_chunks::<TRI_SIZE>()
            .0
            .iter()
            .map(|r| u32::from_le_bytes([r[TRI_VALUE_AT], r[TRI_VALUE_AT + 1], r[TRI_VALUE_AT + 2], r[TRI_VALUE_AT + 3]]))
            .collect();
        let valued_verts = words.iter().filter(|&&w| w != NO_VALUE).count();
        let neutral_verts = words.iter().filter(|&&w| w == NO_VALUE).count();
        assert!(valued_verts > 0 && neutral_verts > 0, "expected both valued ({valued_verts}) and neutral ({neutral_verts}) vertices");

        // When no solved triangle matches a known positive yield, the safety factor is unavailable.
        let unmatched = BodyYields { by_body: vec![("OtherBody".into(), 250.0)], fallback_mpa: None };
        assert!(!quantity_available_with(&field, FrameSel::STATIC, ResultQuantity::SafetyFactor, &unmatched));
        let ov_none =
            build_overlay_with(vec!["SteelBar".into(), "GlassBar".into()], &field, OverlayRequest { yields: &unmatched, ..req }, None, None);
        assert!(!ov_none.field_available && ov_none.min_sample.is_none() && ov_none.max_sample.is_none());

        // Section fill yield resolution: unambiguous only for single-body or uniform multi-body.
        let single = BodyYields { by_body: Vec::new(), fallback_mpa: Some(250.0) };
        let uniform = BodyYields { by_body: vec![("SteelBar".into(), 250.0), ("SteelCap".into(), 250.0)], fallback_mpa: None };
        let mixed = BodyYields { by_body: vec![("SteelBar".into(), 250.0), ("AlBar".into(), 50.0)], fallback_mpa: None };
        assert_eq!(single.section_yield_mpa(1), Some(250.0));
        assert_eq!(single.section_yield_mpa(2), None, "fallback-only yields cannot safely fill a 2-body volume");
        assert_eq!(uniform.section_yield_mpa(2), Some(250.0));
        assert_eq!(uniform.section_yield_mpa(3), None, "missing third body suppresses volume safety fill");
        assert_eq!(mixed.section_yield_mpa(2), None, "mixed-material volume lacks body identity");
        assert_eq!(partial.section_yield_mpa(2), None, "missing body yield suppresses volume safety fill");
    }

    #[test]
    fn the_safety_factor_scale_spans_one_to_three_and_highlights_failure() {
        let field = strip(6, |i| if i == 0 { 400e6 } else { 50e6 }, vec!["F1".into()]);
        let yields = BodyYields { by_body: Vec::new(), fallback_mpa: Some(250.0) };
        let req = OverlayRequest { frame: FrameSel::STATIC, quantity: ResultQuantity::SafetyFactor, deform_scale: 0.0, yields: &yields };
        let ov = build_overlay_with(vec!["B".into()], &field, req, None, None);
        assert!((ov.field_min - 0.625).abs() < 1e-4, "a yielding corner: {}", ov.field_min);
        let palette = PaletteChoice::Auto.resolve(ov.quantity);
        let s = resolve_scale(&ov, palette, ScaleSettings::default(), yields.min_mpa());
        assert_eq!((s.low, s.high, s.over_highlight, s.iso_clip), (1.0, 3.0, true, false));
        match scalar_field_mode(&s, ContourStyle::Smooth, palette, true) {
            AnalysisMode::ScalarField { low, high, palette, bands, isolines, over_highlight, iso_clip } => {
                assert_eq!((low, high, palette, bands, isolines), (1.0, 3.0, ScalarPalette::SafetyFactor, 0, ISOLINE_COUNT));
                assert!(over_highlight && !iso_clip);
            }
            other => panic!("expected ScalarField, got {other:?}"),
        }
        // Iso-Clip lights only SF <= 1.5.
        let s = resolve_scale(&ov, palette, ScaleSettings { iso_clip: true, ..Default::default() }, None);
        assert_eq!((s.low, s.high, s.iso_clip), (1.0, SF_ISO_HIGH, true));
        assert_eq!(s.tags(), vec!["Iso-Clip"]);
        // 98% and Yield do not apply to the safety factor.
        let s = resolve_scale(&ov, palette, ScaleSettings { mode: ScaleMode::YieldCap, ..Default::default() }, Some(250.0));
        assert_eq!((s.low, s.high, s.mode), (1.0, 3.0, ScaleMode::Auto));
    }

    #[test]
    fn the_98_percent_scale_ignores_one_singular_corner() {
        // 100 vertices: one sharp corner at 1000 MPa, every other at 50 MPa.
        let field = strip(50, |i| if i == 7 { 1000e6 } else { 50e6 }, vec!["F1".into()]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        assert_eq!(ov.field_max, 1000.0);
        let s = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings { mode: ScaleMode::Percentile98, ..Default::default() }, None);
        assert!((s.high - 50.0).abs() < 0.1, "capped near the 50 MPa bulk, not the 1000 MPa spike: {}", s.high);
        assert!(s.low <= 50.0);
        assert!(s.over_highlight, "the spike glows past the scale");
        assert_eq!(s.mode, ScaleMode::Percentile98);
        assert_eq!(s.tags(), vec!["98% Clip"]);
        // Auto keeps the full range.
        let s = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings::default(), None);
        assert_eq!((s.high, s.over_highlight), (1000.0, false));
        // A varied bulk caps at its own 98th percentile.
        let field = strip(50, |i| if i == 7 { 1000e6 } else { (40.0 + (i % 11) as f32) * 1e6 }, vec!["F1".into()]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        let s = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings { mode: ScaleMode::Percentile98, ..Default::default() }, None);
        assert!(s.high <= 50.0 && s.high >= 48.0 && s.low == 40.0, "{s:?}");
        // Nothing above the percentile: Auto.
        let field = strip(4, |i| i as f32 * 1e6, vec!["F1".into()]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        let s = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings { mode: ScaleMode::Percentile98, ..Default::default() }, None);
        assert_eq!(s.mode, ScaleMode::Auto);
        assert_eq!(percentile([3.0, 1.0, 2.0, f32::NAN].into_iter(), 0.5), Some(2.0));
        assert_eq!(percentile(std::iter::empty(), 0.98), None);
    }

    #[test]
    fn yield_cap_iso_clip_custom_and_signed_scales_set_the_shader_mode() {
        let field = strip(10, |i| (i as f32 + 1.0) * 40e6, vec!["F1".into()]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        assert_eq!((ov.field_min, ov.field_max), (40.0, 800.0));

        // Yield Cap: 0 .. yield, yielded regions magenta.
        let s = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings { mode: ScaleMode::YieldCap, ..Default::default() }, Some(250.0));
        assert_eq!((s.low, s.high, s.over_highlight, s.mode), (0.0, 250.0, true, ScaleMode::YieldCap));
        assert_eq!(s.tags(), vec!["Yield Cap"]);
        match scalar_field_mode(&s, ContourStyle::Banded, ScalarPalette::Turbo, false) {
            AnalysisMode::ScalarField { low, high, bands, isolines, over_highlight, iso_clip, .. } => {
                assert_eq!((low, high, bands, isolines), (0.0, 250.0, BAND_COUNT, 0));
                assert!(over_highlight && !iso_clip);
            }
            other => panic!("expected ScalarField, got {other:?}"),
        }
        // No yield strength: Auto.
        let s = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings { mode: ScaleMode::YieldCap, ..Default::default() }, None);
        assert_eq!((s.low, s.high, s.mode), (40.0, 800.0, ScaleMode::Auto));

        // Iso-Clip on Auto: the lower half dims to slate.
        let s = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings { iso_clip: true, ..Default::default() }, None);
        assert_eq!((s.low, s.high, s.iso_clip), (420.0, 800.0, true));
        match scalar_field_mode(&s, ContourStyle::Smooth, ScalarPalette::Turbo, true) {
            AnalysisMode::ScalarField { iso_clip, low, .. } => assert!(iso_clip && low == 420.0),
            other => panic!("expected ScalarField, got {other:?}"),
        }

        // Custom: typed range (ordered) and its own highlight; Iso-Clip keeps the typed range.
        let custom = ScaleSettings {
            mode: ScaleMode::Custom { low: 500.0, high: 100.0 },
            custom_quantity: Some(ResultQuantity::VonMisesAvgMpa),
            iso_clip: true,
            custom_highlight: true,
            solid_threshold: None,
        };
        let s = resolve_scale(&ov, ScalarPalette::Turbo, custom, None);
        assert_eq!((s.low, s.high, s.over_highlight, s.iso_clip), (100.0, 500.0, true, true));
        assert_eq!(s.tags(), vec!["Custom", "Iso-Clip"]);
        // Custom limits belonging to a different quantity never colour this overlay (falls back to Auto).
        let wrong_unit = ScaleSettings { custom_quantity: Some(ResultQuantity::HeatFluxWm2), iso_clip: false, ..custom };
        let s = resolve_scale(&ov, ScalarPalette::Turbo, wrong_unit, None);
        assert_eq!((s.low, s.high, s.mode), (40.0, 800.0, ScaleMode::Auto));

        // A signed Coolwarm field centres 0.
        let field = strip(4, |i| if i == 0 { -2e6 } else { 5e6 }, vec!["F1".into()]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        let s = resolve_scale(&ov, ScalarPalette::Coolwarm, ScaleSettings::default(), None);
        assert_eq!((s.low, s.high), (-5.0, 5.0));
        // A flat field gets a small span around its value.
        let field = strip(4, |_| 7e6, vec!["F1".into()]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        let s = resolve_scale(&ov, ScalarPalette::Turbo, ScaleSettings::default(), None);
        assert!(s.low < 7.0 && s.high > 7.0 && s.high - s.low < 0.1);
    }

    #[test]
    fn mesh_edges_fall_back_to_deduped_surface_edges_honour_isolate_and_are_capped() {
        let line_size = solidcraft_viewport_gpu::view::LINE_SIZE;
        // A 10-quad strip, no element edges: each triangle edge once (shared diagonals and rungs too).
        let field = strip(11, |i| i as f32 * 1e6, vec!["F1".into()]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        assert!(ov.element_edges.is_empty());
        let edges = wireframe_edges(&ov);
        // 11 rungs + 2 × 10 rails + 10 diagonals.
        assert_eq!(edges.len(), 11 + 20 + 10);
        assert!(edges.iter().all(|e| e[0] < e[1]), "(min, max) pairs");
        let mut sorted = edges.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), edges.len(), "no edge twice");
        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions { show_edges: true, ..DrawOptions::default() });
        assert_eq!(sc.lines.len() / line_size, edges.len());

        // Isolate: edges with both ends in the dimmed low region drop out; the others stay.
        let clip = IsoClip::Below(10.0);
        let mut clipped = GpuScene::default();
        draw_overlay(&ov, &mut clipped, DrawOptions { show_edges: true, iso_clip: Some(clip), ..DrawOptions::default() });
        let kept = clipped.lines.len() / line_size;
        assert!(kept > 0 && kept < edges.len(), "{kept} of {}", edges.len());
        assert!(clip.dims(5.0) && !clip.dims(15.0) && !clip.dims(f32::NAN));
        assert!(IsoClip::Above(4.0).dims(5.0) && !IsoClip::Above(4.0).dims(3.0));
        let scale = ResolvedScale { low: 1.0, high: 4.0, over_highlight: false, iso_clip: true, mode: ScaleMode::Auto };
        assert_eq!(IsoClip::of(&scale, ScalarPalette::SafetyFactor), Some(IsoClip::Above(4.0)));
        assert_eq!(IsoClip::of(&scale, ScalarPalette::Turbo), Some(IsoClip::Below(1.0)));
        assert_eq!(IsoClip::of(&ResolvedScale { iso_clip: false, ..scale }, ScalarPalette::Turbo), None);

        // A huge mesh draws an even sample of at most the cap.
        let mut big = ov.clone();
        big.element_edges = (0..(MAX_WIREFRAME_EDGES as u32 * 2 + 7)).map(|i| [i, i + 1]).collect();
        let sample = wireframe_edges(&big);
        assert!(sample.len() <= MAX_WIREFRAME_EDGES && sample.len() >= MAX_WIREFRAME_EDGES / 2, "{}", sample.len());
        assert_eq!(sample.first(), Some(&[0, 1]));
        // Element edges win when the result carries them.
        big.element_edges = vec![[0, 1]];
        assert_eq!(wireframe_edges(&big), vec![[0, 1]]);
    }

    #[test]
    fn contact_pressure_iso_clip_keeps_shared_edges_in_either_triangle_order() {
        let mut sf = corner_field();
        let p = &mut sf.frames[0].fields[0];
        p.name = FIELD_CONTACT_PRESSURE.into();
        p.min_val = 0.0;
        p.values = vec![9e6, 9e6, 9e6, 0.0, 0.0, 0.0];
        sf.element_edges = vec![[1, 2]];
        let mut ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::ContactPressure, 0.0, None);
        assert_eq!(ov.tri_values, [[9.0; 3], [0.0; 3]]);
        for _ in 0..2 {
            let mut scene = GpuScene::default();
            draw_overlay(&ov, &mut scene, DrawOptions { show_edges: true, iso_clip: Some(IsoClip::Below(5.0)), ..DrawOptions::default() });
            assert_eq!(scene.lines.len(), solidcraft_viewport_gpu::view::LINE_SIZE);
            ov.tri_indices.reverse();
            ov.tri_values.reverse();
        }
    }

    #[test]
    fn draw_overlay_emits_valued_triangles_ghost_glass_and_edges() {
        let sf = corner_field();
        let tri_size = solidcraft_viewport_gpu::view::TRI_SIZE;
        let line_size = solidcraft_viewport_gpu::view::LINE_SIZE;
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::VonMisesUnavgMpa, 1000.0, None);
        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions { show_edges: true, show_ghost: false, section: None, iso_clip: None });
        // One valued vertex per corner: no CPU band splitting.
        assert_eq!(sc.tris.len() / tri_size, 6);
        assert!(sc.glass.is_empty());
        assert_eq!(sc.lines.len() / line_size, 4);

        // The ghost: the undeformed triangles as glass, outlined by its face boundaries.
        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions { show_edges: false, show_ghost: true, section: None, iso_clip: None });
        assert_eq!(sc.tris.len() / tri_size, 6);
        assert_eq!(sc.glass.len() / tri_size, 6, "every undeformed triangle as glass");
        assert_eq!(sc.lines.len() / line_size, ov.feature_edges.len());

        // A missing field draws the bare shape without values.
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions::default());
        assert_eq!(sc.tris.len() / tri_size, 6);
    }

    fn cv(p: [f32; 3], v: f32) -> ClipVertex {
        ClipVertex { p, n: [0.0, 0.0, 1.0], v }
    }

    /// Twice the signed area of a triangle in the XY plane (positive: counter-clockwise).
    fn area2(t: &[ClipVertex; 3]) -> f32 {
        (t[1].p[0] - t[0].p[0]) * (t[2].p[1] - t[0].p[1]) - (t[2].p[0] - t[0].p[0]) * (t[1].p[1] - t[0].p[1])
    }

    #[test]
    fn section_cut_clips_triangles_exactly() {
        let tri = [cv([0.0, 0.0, 0.0], 0.0), cv([10.0, 0.0, 0.0], 10.0), cv([10.0, 10.0, 0.0], 20.0)];
        let keep_below = |cut: f32| SectionPlane { axis: 0, cut, flip: false };

        // Wholly on the kept side: unchanged, no cut edge.
        let r = clip_triangle(&keep_below(20.0), tri);
        assert_eq!(r.tris(), &[tri]);
        assert!(r.edge.is_none());
        // Wholly past the plane: nothing.
        let r = clip_triangle(&keep_below(-1.0), tri);
        assert!(r.tris().is_empty() && r.edge.is_none());

        // One corner kept, two cut away: one triangle and the cut edge, values exact.
        let r = clip_triangle(&keep_below(2.5), tri);
        assert_eq!(r.tris().len(), 1);
        let kept = r.tris()[0];
        assert_eq!(kept[0], tri[0]);
        assert_eq!((kept[1].p, kept[1].v), ([2.5, 0.0, 0.0], 2.5));
        assert_eq!((kept[2].p, kept[2].v), ([2.5, 2.5, 0.0], 5.0));
        assert_eq!(kept[1].n, [0.0, 0.0, 1.0], "normals interpolate along the edge");
        let [e0, e1] = r.edge.unwrap();
        assert_eq!((e0.p, e0.v, e1.p, e1.v), ([2.5, 0.0, 0.0], 2.5, [2.5, 2.5, 0.0], 5.0), "the cut edge carries the exact values");
        assert!(area2(&kept) > 0.0, "the winding is kept");
        assert_eq!(area2(&kept), 2.0 * 3.125);

        // Flipped: the other two corners kept, as two triangles, with the same cut edge.
        let flipped = SectionPlane { flip: true, ..keep_below(2.5) };
        let r = clip_triangle(&flipped, tri);
        assert_eq!(r.tris().len(), 2);
        assert!(r.tris().iter().all(|t| area2(t) > 0.0));
        let area: f32 = r.tris().iter().map(area2).sum();
        assert_eq!(area, 2.0 * (50.0 - 3.125), "kept and cut-away parts make the whole triangle");
        assert!(r.tris().iter().flatten().all(|c| c.p[0] >= 2.5), "flip keeps x >= cut");
        let [e0, e1] = r.edge.unwrap();
        assert_eq!((e0.v.min(e1.v), e0.v.max(e1.v)), (2.5, 5.0));

        // A corner on the plane: one triangle and an edge from that corner; an edge lying on
        // the plane of a triangle past it draws nothing (its kept neighbour draws the edge).
        let through = [cv([5.0, 0.0, 0.0], 1.0), cv([0.0, 5.0, 0.0], 2.0), cv([10.0, 5.0, 0.0], 4.0)];
        let r = clip_triangle(&keep_below(5.0), through);
        assert_eq!(r.tris().len(), 1);
        let [e0, e1] = r.edge.unwrap();
        assert_eq!((e0.p, e1.p, e1.v), ([5.0, 0.0, 0.0], [5.0, 5.0, 0.0], 3.0));
        let on_plane = [cv([0.0, 0.0, 0.0], 0.0), cv([5.0, 0.0, 0.0], 0.0), cv([0.0, 5.0, 0.0], 0.0)];
        let r = clip_triangle(&keep_below(0.0), on_plane);
        assert!(r.tris().is_empty() && r.edge.is_none());

        // Hostile corners never panic.
        let bad = [cv([f32::NAN, 0.0, 0.0], 0.0), cv([f32::INFINITY, 0.0, 0.0], 0.0), cv([-1.0, 0.0, 0.0], 0.0)];
        let _ = clip_triangle(&keep_below(0.0), bad);
    }

    #[test]
    fn section_cut_planes_follow_the_bounds_axis_fraction_and_flip() {
        let bounds = [[0.0, -10.0, 5.0], [120.0, 10.0, 5.0]];
        assert!(SectionCut::default().plane(bounds).is_none(), "off by default");
        assert_eq!((SectionCut::default().fraction, SectionCut::default().flip), (0.5, false));
        let x = SectionCut { axis: SectionAxis::X, fraction: 0.5, flip: false }.plane(bounds).unwrap();
        assert_eq!((x.axis, x.cut), (0, 60.0));
        assert!(x.keeps([60.0, 0.0, 0.0]) && x.keeps([10.0, 0.0, 0.0]) && !x.keeps([61.0, 0.0, 0.0]));
        let y = SectionCut { axis: SectionAxis::Y, fraction: 0.25, flip: true }.plane(bounds).unwrap();
        assert_eq!((y.axis, y.cut), (1, -5.0));
        assert!(y.keeps([0.0, 0.0, 0.0]) && !y.keeps([0.0, -6.0, 0.0]), "flip keeps the far side");
        // The fraction is clamped off the outer skin; a hostile one sits in the middle.
        let z = SectionCut { axis: SectionAxis::Z, fraction: 7.0, flip: false };
        assert_eq!(z.clamped_fraction(), 0.99);
        assert_eq!(SectionCut { fraction: f32::NAN, ..z }.clamped_fraction(), 0.5);
        let x0 = SectionCut { axis: SectionAxis::X, fraction: -1.0, flip: false }.plane(bounds).unwrap();
        assert!((x0.cut - 1.2).abs() < 1e-5);
        assert_eq!(bounds_mm(&[[1.0, 2.0, 3.0], [f32::NAN, 0.0, 0.0], [-1.0, 5.0, 0.0]]), Some([[-1.0, 2.0, 0.0], [1.0, 5.0, 3.0]]));
        assert!(bounds_mm(&[]).is_none());
        // Segments keep the part on the kept side.
        assert_eq!(x.clip_segment([0.0; 3], [120.0, 0.0, 0.0]), Some((0.0, 0.5)));
        assert_eq!(x.clip_segment([120.0, 0.0, 0.0], [0.0; 3]), Some((0.5, 1.0)));
        assert_eq!(x.clip_segment([70.0, 0.0, 0.0], [80.0, 0.0, 0.0]), None);
    }

    #[test]
    fn draw_overlay_cuts_the_contour_ghost_and_edges_at_the_section() {
        let sf = corner_field();
        let (tri_size, line_size) = (solidcraft_viewport_gpu::view::TRI_SIZE, solidcraft_viewport_gpu::view::LINE_SIZE);
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::VonMisesUnavgMpa, 0.0, None);
        let cut = SectionCut { axis: SectionAxis::X, fraction: 0.5, flip: false };
        let plane = section_plane(&ov, cut).unwrap();
        assert_eq!(plane.cut, 5.0);
        let xs = |bytes: &[u8]| -> Vec<f32> { bytes.chunks_exact(tri_size).map(|r| f32::from_le_bytes([r[0], r[1], r[2], r[3]])).collect() };
        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions { show_edges: false, show_ghost: true, section: Some(plane), iso_clip: None });
        // Square [0,10]² as two triangles: x <= 5 keeps one triangle of each, both cut.
        assert_eq!(sc.tris.len() / tri_size, 3 * 3, "[0,1,2] keeps a quad (two triangles), [1,3,2] one triangle");
        assert!(xs(&sc.tris).iter().all(|x| *x <= 5.0 + 1e-6), "nothing past the plane");
        assert!(xs(&sc.glass).iter().all(|x| *x <= 5.0 + 1e-6), "the ghost is cut too");
        assert_eq!(sc.glass.len(), sc.tris.len());
        // Two cut edges (one per triangle) plus the ghost's outline kept below the plane.
        let cut_edges = 2;
        let ghost_lines = ov
            .feature_edges
            .iter()
            .filter(|e| plane.clip_segment(ov.undeformed_mm[e[0] as usize], ov.undeformed_mm[e[1] as usize]).is_some_and(|(a, b)| b > a))
            .count();
        assert_eq!(sc.lines.len() / line_size, cut_edges + ghost_lines);
        // Flipped, the other half shows.
        let mut sc = GpuScene::default();
        let flipped = SectionPlane { flip: true, ..plane };
        draw_overlay(&ov, &mut sc, DrawOptions { show_edges: true, show_ghost: false, section: Some(flipped), iso_clip: None });
        assert!(xs(&sc.tris).iter().all(|x| *x >= 5.0 - 1e-6));
        assert_eq!(sc.tris.len() / tri_size, 3 * 3);
        // Without a section everything draws, as before.
        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions::default());
        assert_eq!(sc.tris.len() / tri_size, 6);
    }

    #[test]
    fn feature_edges_follow_face_boundaries() {
        // Two triangles of one face: the shared diagonal is no feature edge.
        assert_eq!(feature_edges(&[[0, 1, 2], [1, 3, 2]], &[0, 0]).len(), 4);
        // Different faces: the shared diagonal is.
        assert_eq!(feature_edges(&[[0, 1, 2], [1, 3, 2]], &[0, 1]).len(), 5);
        assert!(feature_edges(&[], &[]).is_empty());
    }

    #[test]
    fn normalize_value_handles_flat_and_non_finite_ranges() {
        assert_eq!(normalize_value(5.0, 5.0, 5.0), 0.5);
        assert_eq!(normalize_value(5.0, 6.0, 5.0), 0.5);
        assert_eq!(normalize_value(f32::NAN, 0.0, 1.0), 0.5);
        assert_eq!(normalize_value(2.5, 0.0, 10.0), 0.25);
    }

    /// The unit tet cut at `z = 0.5`.
    const Z_HALF: SectionPlane = SectionPlane { axis: 2, cut: 0.5, flip: false };

    fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-6)
    }

    /// Twice the signed area of `tri` projected on the plane's axis (positive: faces `+axis`).
    fn facing(tri: &[ClipVertex; 3], axis: usize) -> f32 {
        normal_component(tri[0].p, tri[1].p, tri[2].p, axis)
    }

    #[test]
    fn marching_a_tet_with_one_corner_past_the_plane_gives_one_exact_triangle() {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let values = [2.0, 4.0, 6.0, 10.0];
        let caps = march_section(&positions, &values, &[[0, 1, 2, 3]], &Z_HALF);
        assert_eq!(caps.len(), 1);
        let tri = caps[0];
        // Crossings on edges 3-0, 3-1 and 3-2 at their middles, values interpolated exactly.
        let mut got: Vec<([f32; 3], f32)> = tri.iter().map(|c| (c.p, c.v)).collect();
        got.sort_by(|a, b| a.1.total_cmp(&b.1));
        let want = [([0.0, 0.0, 0.5], 6.0), ([0.5, 0.0, 0.5], 7.0), ([0.0, 0.5, 0.5], 8.0)];
        for ((p, v), (wp, wv)) in got.iter().zip(want) {
            assert!(close3(*p, wp) && (v - wv).abs() < 1e-6, "{p:?} = {v} (want {wp:?} = {wv})");
        }
        assert!(tri.iter().all(|c| c.n == [0.0, 0.0, 1.0]), "the cap faces the cut-away side");
        assert!(facing(&tri, 2) > 0.0, "wound to face +z");

        // Three corners past the plane (the lone kept corner at the top) is one triangle too.
        let low = SectionPlane { axis: 2, cut: 0.5, flip: true };
        let caps = march_section(&positions, &values, &[[0, 1, 2, 3]], &low);
        assert_eq!(caps.len(), 1);
        assert!(caps[0].iter().all(|c| c.n == [0.0, 0.0, -1.0] && (c.p[2] - 0.5).abs() < 1e-6));
        assert!(facing(&caps[0], 2) < 0.0, "a flipped cut faces -z");
        // A corner-ordering that winds the other way still faces the cut-away side.
        let caps = march_section(&positions, &values, &[[1, 0, 2, 3]], &Z_HALF);
        assert!(caps.len() == 1 && facing(&caps[0], 2) > 0.0);
    }

    #[test]
    fn marching_a_tet_split_two_and_two_gives_a_quad_of_two_triangles() {
        // Corners 2 and 3 sit at z = 1, corners 0 and 1 at z = 0.
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 1.0], [0.0, 0.0, 1.0]];
        let values = [0.0, 2.0, 4.0, 8.0];
        for order in [[0, 1, 2, 3], [2, 0, 3, 1], [3, 2, 1, 0]] {
            let caps = march_section(&positions, &values, &[order], &Z_HALF);
            assert_eq!(caps.len(), 2, "{order:?}");
            let area: f32 = caps.iter().map(|t| 0.5 * facing(t, 2)).sum();
            assert!((area - 0.25).abs() < 1e-6, "the quad is a 0.5 × 0.5 square: {area}");
            for tri in &caps {
                assert!(facing(tri, 2) > 0.0 && tri.iter().all(|c| c.n == [0.0, 0.0, 1.0] && (c.p[2] - 0.5).abs() < 1e-6));
            }
            // Every corner is a crossing of a kept and a cut-away corner, at its middle.
            let mut corners: Vec<([f32; 3], f32)> = caps.iter().flatten().map(|c| (c.p, c.v)).collect();
            corners.sort_by(|a, b| a.1.total_cmp(&b.1));
            corners.dedup_by(|a, b| close3(a.0, b.0));
            let want = [([0.0, 0.5, 0.5], 2.0), ([0.0, 0.0, 0.5], 4.0), ([0.5, 0.5, 0.5], 3.0), ([0.5, 0.0, 0.5], 5.0)];
            assert_eq!(corners.len(), 4);
            for (wp, wv) in want {
                assert!(corners.iter().any(|(p, v)| close3(*p, wp) && (v - wv).abs() < 1e-6), "{order:?} lacks {wp:?} = {wv}");
            }
        }
    }

    #[test]
    fn marching_skips_untouched_hostile_and_flat_tets() {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.4], [0.0, 0.0, f32::NAN]];
        let values = [1.0, 1.0, 1.0, 1.0, 1.0];
        // Wholly kept, out of range, non-finite: nothing.
        assert!(march_section(&positions, &values, &[[0, 1, 2, 3], [0, 1, 2, 9], [0, 1, 2, 4]], &Z_HALF).is_empty());
        assert!(march_section(&positions, &[1.0], &[[0, 1, 2, 3]], &SectionPlane { axis: 2, cut: 0.1, flip: false }).is_empty());
        // A plane through a face of the tet leaves no zero-area triangle.
        let on_face = SectionPlane { axis: 2, cut: 0.0, flip: false };
        assert!(march_section(&positions, &values, &[[0, 1, 2, 3]], &on_face).iter().all(|t| facing(t, 2) > 0.0));
    }

    fn unit_volume() -> WireVolumeField {
        WireVolumeField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.001, 0.0, 0.0], [0.0, 0.001, 0.0], [0.0, 0.0, 0.001]],
            displacements_m: vec![[0.0; 3], [0.0; 3], [0.0; 3], [0.0, 0.0, 0.0001]],
            tet_corners: vec![[0, 1, 2, 3]],
            fields: vec![
                fx_fea_types::WireVolumeScalar { name: FIELD_VON_MISES_AVG.into(), values: vec![100e6, 100e6, 100e6, 300e6] },
                fx_fea_types::WireVolumeScalar { name: FIELD_FATIGUE_LOG_LIFE.into(), values: vec![9.0, 9.0, 9.0, 5.0] },
            ],
        }
    }

    #[test]
    fn section_caps_read_the_volume_field_in_display_units() {
        let volume = unit_volume();
        let plane = SectionPlane { axis: 2, cut: 0.5, flip: false };
        // Undeformed, in millimetres: von Mises in MPa at the middle of edges 3-k.
        let caps = section_caps(&volume, ResultQuantity::VonMisesAvgMpa, 0.0, None, &plane);
        assert_eq!(caps.len(), 1);
        assert!(caps[0].iter().all(|c| (c.v - 200.0).abs() < 1e-3 && (c.p[2] - 0.5).abs() < 1e-5), "{caps:?}");
        // Deformed ×5: corner 3 moves to z = 1.5 mm, the plane meets its edges at a third.
        let caps = section_caps(&volume, ResultQuantity::FatigueLogLife, 5.0, None, &plane);
        assert!(caps[0].iter().all(|c| (c.v - (9.0 - 4.0 / 3.0)).abs() < 1e-4), "{caps:?}");
        // The safety factor reads the yield against the interior von Mises at each node (4 and
        // 4/3), interpolated like the surface contour's corners.
        let caps = section_caps(&volume, ResultQuantity::SafetyFactor, 0.0, Some(400.0), &plane);
        assert!(caps[0].iter().all(|c| (c.v - 8.0 / 3.0).abs() < 1e-4), "{caps:?}");
        assert!(section_caps(&volume, ResultQuantity::SafetyFactor, 0.0, None, &plane).is_empty(), "no yield, no safety factor");
        // Displacements derive from the volume's own; a quantity it lacks draws no cap.
        let caps = section_caps(&volume, ResultQuantity::DisplacementZMm, 0.0, None, &plane);
        assert!(caps[0].iter().all(|c| (c.v - 0.05).abs() < 1e-5), "{caps:?}");
        assert!(section_caps(&volume, ResultQuantity::TemperatureC, 0.0, None, &plane).is_empty());
        assert!(
            volume_values(
                &WireVolumeField {
                    fields: vec![fx_fea_types::WireVolumeScalar { name: FIELD_FATIGUE_SF.into(), values: vec![1.0] }],
                    ..unit_volume()
                },
                ResultQuantity::FatigueSf,
                None
            )
            .is_none(),
            "a short field is refused"
        );
    }

    #[test]
    fn fatigue_quantities_have_their_labels_units_and_scales() {
        type Q = ResultQuantity;
        for q in [Q::FatigueLogLife, Q::FatigueDamage, Q::FatigueSf] {
            assert!(Q::ALL.contains(&q) && q.is_fatigue() && q.is_field_gated() && !q.is_nonlinear() && q.is_structural());
            assert_eq!(q.scale(), 1.0);
        }
        assert_eq!(
            (Q::FatigueLogLife.label(), Q::FatigueLogLife.short_label(), Q::FatigueLogLife.unit()),
            ("Fatigue Life", "Fatigue Life", "log10(N)")
        );
        assert_eq!((Q::FatigueDamage.label(), Q::FatigueDamage.short_label(), Q::FatigueDamage.unit()), ("Fatigue Damage", "Damage", ""));
        assert_eq!((Q::FatigueSf.label(), Q::FatigueSf.unit()), ("Fatigue SF", ""));
        assert_eq!(Q::FatigueLogLife.field_name(), FIELD_FATIGUE_LOG_LIFE);
        assert_eq!(Q::FatigueDamage.field_name(), FIELD_FATIGUE_DAMAGE);
        assert_eq!(Q::FatigueSf.field_name(), FIELD_FATIGUE_SF);
        // Life and fatigue SF read on the safety ramp whatever the palette; damage glows hot.
        for choice in PaletteChoice::ALL {
            assert_eq!(choice.resolve(Q::FatigueLogLife), ScalarPalette::SafetyFactor);
            assert_eq!(choice.resolve(Q::FatigueSf), ScalarPalette::SafetyFactor);
        }
        assert_eq!(PaletteChoice::Auto.resolve(Q::FatigueDamage), ScalarPalette::Inferno);

        let mut field = corner_field();
        let frame = field.frames.first_mut().unwrap();
        frame.fields.push(node_field(FIELD_FATIGUE_LOG_LIFE, vec![4.0, 5.0, 7.0, 9.0]));
        frame.fields.push(node_field(FIELD_FATIGUE_DAMAGE, vec![0.0, 0.5, 2.0, 0.1]));
        frame.fields.push(node_field(FIELD_FATIGUE_SF, vec![0.8, 1.2, 2.0, 5.0]));
        let settings = ScaleSettings::default();
        let ov = build_overlay(vec!["B".into()], &field, Q::FatigueLogLife, 0.0, None);
        assert!(ov.field_available);
        let s = resolve_scale(&ov, PaletteChoice::Auto.resolve(Q::FatigueLogLife), settings, None);
        assert_eq!((s.low, s.high, s.over_highlight), (3.0, 6.0, true), "lives under 10³ cycles glow");
        let clipped = resolve_scale(&ov, ScalarPalette::SafetyFactor, ScaleSettings { iso_clip: true, ..settings }, None);
        assert_eq!((clipped.low, clipped.high), (3.0, 4.5), "Iso-Clip dims lives past the middle of the scale");
        let ov = build_overlay(vec!["B".into()], &field, Q::FatigueSf, 0.0, None);
        let s = resolve_scale(&ov, ScalarPalette::SafetyFactor, settings, None);
        assert_eq!((s.low, s.high, s.over_highlight), (SF_RANGE.0, SF_RANGE.1, true));
        let ov = build_overlay(vec!["B".into()], &field, Q::FatigueDamage, 0.0, None);
        let s = resolve_scale(&ov, ScalarPalette::Inferno, settings, None);
        assert_eq!((s.low, s.high, s.over_highlight), (0.0, DAMAGE_LIMIT, true), "damage past 1 glows");
        field.frames.first_mut().unwrap().fields.retain(|f| f.name != FIELD_FATIGUE_DAMAGE);
        field.frames.first_mut().unwrap().fields.push(node_field(FIELD_FATIGUE_DAMAGE, vec![0.0, 0.25, 0.5, 0.1]));
        let ov = build_overlay(vec!["B".into()], &field, Q::FatigueDamage, 0.0, None);
        let s = resolve_scale(&ov, ScalarPalette::Inferno, settings, None);
        assert_eq!((s.low, s.high, s.over_highlight), (0.0, 0.5, false), "below 1 the scale is the field's own");
    }

    #[test]
    fn density_is_a_unitless_field_gated_quantity_whose_isolate_keeps_the_solid_material() {
        use ResultQuantity as Q;
        assert!(Q::ALL.contains(&Q::Density) && Q::Density.is_topology() && Q::Density.is_field_gated() && Q::Density.is_structural());
        assert!(!Q::Density.is_nonlinear() && !Q::Density.is_fatigue() && !Q::Density.uses_safety_ramp() && !Q::Density.supports_yield_cap());
        assert_eq!((Q::Density.label(), Q::Density.short_label(), Q::Density.unit(), Q::Density.scale()), ("Material Density", "Density", "", 1.0));
        assert_eq!(Q::Density.field_name(), FIELD_DENSITY);
        assert_eq!(PaletteChoice::Auto.resolve(Q::Density), ScalarPalette::Viridis);
        assert_eq!(PaletteChoice::Inferno.resolve(Q::Density), ScalarPalette::Inferno);
        assert!(Q::ALL.iter().filter(|q| q.is_topology()).eq([Q::Density].iter()));

        let mut field = corner_field();
        assert!(!quantity_available(&field, FrameSel::STATIC, Q::Density), "a static result has no density");
        field.frames.first_mut().unwrap().fields.push(node_field(FIELD_DENSITY, vec![0.001, 0.3, 0.6, 0.95]));
        assert!(quantity_available(&field, FrameSel::STATIC, Q::Density));
        let ov = build_overlay(vec!["B".into()], &field, Q::Density, 0.0, None);
        assert!(ov.field_available);
        let settings = ScaleSettings::default();
        let s = resolve_scale(&ov, ScalarPalette::Viridis, settings, None);
        assert_eq!((s.low, s.high, s.over_highlight, s.iso_clip), (0.0, 1.0, false, false), "void to solid, whatever the field's extremes");
        let iso = ScaleSettings { iso_clip: true, ..settings };
        let s = resolve_scale(&ov, ScalarPalette::Viridis, iso, None);
        assert_eq!((s.low, s.high, s.iso_clip), (DEFAULT_SOLID_THRESHOLD, 1.0, true));
        let s = resolve_scale(&ov, ScalarPalette::Viridis, ScaleSettings { solid_threshold: Some(0.8), ..iso }, None);
        assert_eq!(s.low, 0.8);
        // Hostile thresholds land in range.
        for (t, want) in [(Some(f32::NAN), DEFAULT_SOLID_THRESHOLD), (Some(-3.0), 0.05), (Some(7.0), 0.95), (None, DEFAULT_SOLID_THRESHOLD)] {
            assert_eq!(tidy_solid_threshold(t), want);
            assert_eq!(resolve_scale(&ov, ScalarPalette::Viridis, ScaleSettings { solid_threshold: t, ..iso }, None).low, want);
        }
        // A typed range wins over the threshold.
        let custom = ScaleSettings { mode: ScaleMode::Custom { low: 0.2, high: 0.9 }, ..iso };
        let s = resolve_scale(&ov, ScalarPalette::Viridis, custom, None);
        assert_eq!((s.low, s.high), (0.2, 0.9));
    }

    #[test]
    fn velocity_and_pressure_are_field_gated_cfd_quantities_in_si_units() {
        use ResultQuantity as Q;
        for q in [Q::Velocity, Q::Pressure] {
            assert!(Q::ALL.contains(&q) && q.is_cfd() && q.is_field_gated());
            assert!(!q.is_structural() && !q.is_thermal() && !q.is_stress() && !q.is_displacement() && !q.uses_safety_ramp());
            assert!(!q.supports_yield_cap() && !q.is_nonlinear() && !q.is_fatigue() && !q.is_topology());
            assert_eq!(q.scale(), 1.0, "shown in the units the worker writes");
        }
        assert_eq!((Q::Velocity.label(), Q::Velocity.short_label(), Q::Velocity.unit()), ("Velocity", "Velocity", "m/s"));
        assert_eq!((Q::Pressure.label(), Q::Pressure.short_label(), Q::Pressure.unit()), ("Pressure", "Pressure", "Pa"));
        assert_eq!((Q::Velocity.field_name(), Q::Pressure.field_name()), (FIELD_VELOCITY_MAG, FIELD_PRESSURE));
        assert_eq!(
            (PaletteChoice::Auto.resolve(Q::Velocity), PaletteChoice::Auto.resolve(Q::Pressure)),
            (ScalarPalette::Turbo, ScalarPalette::Coolwarm)
        );
        assert!(Q::ALL.iter().filter(|q| q.is_cfd()).eq([Q::Velocity, Q::Pressure].iter()));
        assert!(Q::ALL.iter().filter(|q| q.is_structural()).all(|q| !q.is_cfd()));

        let mut field = corner_field();
        assert!(!quantity_available(&field, FrameSel::STATIC, Q::Velocity), "a static result has no airflow");
        field.frames.first_mut().unwrap().fields.push(node_field(FIELD_VELOCITY_MAG, vec![0.0, 0.5, 1.0, 2.0]));
        field.frames.first_mut().unwrap().fields.push(node_field(FIELD_PRESSURE, vec![-3.0, 1.0, 2.0, 5.0]));
        let ov = build_overlay(vec!["B".into()], &field, Q::Velocity, 0.0, None);
        assert!(ov.field_available && ov.field_min == 0.0 && ov.field_max == 2.0);
        let ov = build_overlay(vec!["B".into()], &field, Q::Pressure, 0.0, None);
        assert!(ov.field_available && ov.field_min == -3.0 && ov.field_max == 5.0, "suction stays negative");
    }

    /// One sample of every analysis mode. The match is exhaustive, so a mode upstream adds stops
    /// this from compiling until it is listed here and its shader id checked below.
    fn every_analysis_mode() -> Vec<solidcraft_viewport::AnalysisMode> {
        use solidcraft_viewport::{AnalysisMode as A, ScalarPalette};
        let all = vec![
            A::Zebra { stripes: 8.0, direction: cad_values::Vec3::new(0.0, 0.0, 1.0), width: 0.5 },
            A::Draft { pull: cad_values::Vec3::new(0.0, 0.0, 1.0), angle: 1.0 },
            A::Overhang { direction: cad_values::Vec3::new(0.0, 0.0, 1.0), angle: 45.0, plate_level: Some(0.0) },
            A::Curvature { radius: 1.0 },
            A::Environment,
            A::Access { dir: cad_values::Vec3::new(0.0, 0.0, 1.0) },
            A::Values { low: 0.0, high: 1.0 },
            A::Thickness { low: -2.0, high: -1.0, clip_low: false, focus: false },
            A::ScalarField { low: 0.0, high: 1.0, palette: ScalarPalette::Turbo, bands: 0, isolines: 0, over_highlight: false, iso_clip: false },
        ];
        for m in &all {
            match m {
                A::Zebra { .. }
                | A::Draft { .. }
                | A::Overhang { .. }
                | A::Curvature { .. }
                | A::Environment
                | A::Access { .. }
                | A::Values { .. }
                | A::Thickness { .. }
                | A::ScalarField { .. } => {}
            }
        }
        all
    }

    /// The FEA contour's shader id sits outside upstream's sequence (A4): no other mode shares
    /// it, the shader tests the same threshold, and every mode keeps a distinct id.
    #[test]
    fn scalar_field_mode_id_is_distinct_and_matches_the_shader() {
        use solidcraft_viewport::AnalysisMode as A;
        use solidcraft_viewport_gpu::view::{SHADER, analysis_uniform};
        let mut ids: Vec<(f32, String)> = Vec::new();
        for m in every_analysis_mode() {
            let id = analysis_uniform(Some(m), None)[0];
            assert!(id > 0.5, "{m:?} draws as an analysis");
            assert!(!ids.iter().any(|(other, _)| *other == id), "{m:?} shares id {id} with {ids:?}");
            ids.push((id, format!("{m:?}")));
        }
        let fea = analysis_uniform(
            Some(A::ScalarField {
                low: 0.0,
                high: 1.0,
                palette: solidcraft_viewport::ScalarPalette::Turbo,
                bands: 0,
                isolines: 0,
                over_highlight: false,
                iso_clip: false,
            }),
            None,
        )[0];
        assert_eq!(fea, 100.0);
        for (id, mode) in &ids {
            if *id != fea {
                assert!(*id < 99.5, "{mode} (id {id}) would draw as the FEA contour");
            }
        }
        assert!(SHADER.contains("if (u.ana.x > 99.5) {"), "the shader tests the FEA contour's id first");
        for p in [ScalarPalette::Turbo, ScalarPalette::Inferno, ScalarPalette::Coolwarm, ScalarPalette::Viridis, ScalarPalette::SafetyFactor] {
            let packed = solidcraft_viewport_gpu::view::scalar_field_colors(p, 0.0);
            for (k, stop) in p.shader_stops().iter().enumerate() {
                assert_eq!(&packed[4 * k..4 * k + 3], stop, "{p:?} stop {k}");
            }
            assert_eq!(&packed[24..27], &OVER_HIGHLIGHT_RGB);
            assert_eq!(&packed[28..31], &ISO_CLIP_RGB);
            assert_eq!(&packed[32..35], &ScalarPalette::ISOLINE_RGB);
        }
    }
}
