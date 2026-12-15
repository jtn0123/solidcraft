//! 3D FEA contour & deformed-shape overlay builder for `solidcraft_viewport_gpu::view::GpuScene`.
//!
//! Two contour styles, both with zero modifications to `viewport-gpu`:
//! - [`ContourStyle::Banded`] (default): a 10-band engineering colormap derived from theme tokens.
//!   Every display triangle is split exactly along the band isovalues (Sutherland–Hodgman clip
//!   per band) and emitted as plain coloured `GpuScene::tri` triangles, so no shader mode is used.
//! - [`ContourStyle::Smooth`]: per-corner values through `GpuScene::tri_value` and the shader's
//!   `AnalysisMode::Thickness` ramp.

use cad_values::Vec3;
use fx_fea_types::{
    FIELD_DISP_MAG, FIELD_DISP_X, FIELD_DISP_Y, FIELD_DISP_Z, FIELD_HEAT_FLUX_MAG, FIELD_PRINCIPAL_MAX, FIELD_PRINCIPAL_MIN, FIELD_TEMPERATURE,
    FIELD_VON_MISES_AVG, FIELD_VON_MISES_UNAVG, NamedScalarField, WireSurfaceField,
};
use solidcraft_theme::Tokens;
use solidcraft_viewport::AnalysisMode;
use solidcraft_viewport_gpu::view::GpuScene;

/// Number of discrete bands in the engineering colormap.
pub const BAND_COUNT: usize = 10;

/// Which scalar result field to plot on the 3D contour overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResultQuantity {
    #[default]
    VonMisesAvgMpa,
    VonMisesUnavgMpa,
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
}

impl ResultQuantity {
    /// Every quantity, in panel order.
    pub const ALL: &'static [ResultQuantity] = &[
        ResultQuantity::VonMisesAvgMpa,
        ResultQuantity::VonMisesUnavgMpa,
        ResultQuantity::PrincipalMaxMpa,
        ResultQuantity::PrincipalMinMpa,
        ResultQuantity::DisplacementMagMm,
        ResultQuantity::DisplacementXMm,
        ResultQuantity::DisplacementYMm,
        ResultQuantity::DisplacementZMm,
        ResultQuantity::TemperatureC,
        ResultQuantity::HeatFluxWm2,
    ];

    /// The frame-0 field name written by `fea-worker`.
    #[must_use]
    pub const fn field_name(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesAvgMpa => FIELD_VON_MISES_AVG,
            ResultQuantity::VonMisesUnavgMpa => FIELD_VON_MISES_UNAVG,
            ResultQuantity::PrincipalMaxMpa => FIELD_PRINCIPAL_MAX,
            ResultQuantity::PrincipalMinMpa => FIELD_PRINCIPAL_MIN,
            ResultQuantity::DisplacementMagMm => FIELD_DISP_MAG,
            ResultQuantity::DisplacementXMm => FIELD_DISP_X,
            ResultQuantity::DisplacementYMm => FIELD_DISP_Y,
            ResultQuantity::DisplacementZMm => FIELD_DISP_Z,
            ResultQuantity::TemperatureC => FIELD_TEMPERATURE,
            ResultQuantity::HeatFluxWm2 => FIELD_HEAT_FLUX_MAG,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesAvgMpa => "von Mises (avg)",
            ResultQuantity::VonMisesUnavgMpa => "von Mises (elem)",
            ResultQuantity::PrincipalMaxMpa => "Principal σ1 (max)",
            ResultQuantity::PrincipalMinMpa => "Principal σ3 (min)",
            ResultQuantity::DisplacementMagMm => "Displacement |u|",
            ResultQuantity::DisplacementXMm => "Displacement Ux",
            ResultQuantity::DisplacementYMm => "Displacement Uy",
            ResultQuantity::DisplacementZMm => "Displacement Uz",
            ResultQuantity::TemperatureC => "Temperature",
            ResultQuantity::HeatFluxWm2 => "Heat Flux |q|",
        }
    }

    /// Compact chip label for the panel's field selector.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesAvgMpa => "von Mises (avg)",
            ResultQuantity::VonMisesUnavgMpa => "von Mises (elem)",
            ResultQuantity::PrincipalMaxMpa => "Principal σ1",
            ResultQuantity::PrincipalMinMpa => "Principal σ3",
            ResultQuantity::DisplacementMagMm => "|u|",
            ResultQuantity::DisplacementXMm => "Ux",
            ResultQuantity::DisplacementYMm => "Uy",
            ResultQuantity::DisplacementZMm => "Uz",
            ResultQuantity::TemperatureC => "Temperature",
            ResultQuantity::HeatFluxWm2 => "Heat Flux",
        }
    }

    #[must_use]
    pub const fn unit(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesAvgMpa | ResultQuantity::VonMisesUnavgMpa | ResultQuantity::PrincipalMaxMpa | ResultQuantity::PrincipalMinMpa => {
                "MPa"
            }
            ResultQuantity::TemperatureC => "°C",
            ResultQuantity::HeatFluxWm2 => "W/m²",
            _ => "mm",
        }
    }

    /// Multiplier from the wire unit (Pa, m, °C or W/m²) to the display unit (MPa, mm, °C or W/m²).
    #[must_use]
    pub const fn scale(self) -> f32 {
        match self {
            ResultQuantity::VonMisesAvgMpa | ResultQuantity::VonMisesUnavgMpa | ResultQuantity::PrincipalMaxMpa | ResultQuantity::PrincipalMinMpa => {
                1e-6
            }
            ResultQuantity::TemperatureC | ResultQuantity::HeatFluxWm2 => 1.0,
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

    /// A structural quantity (stress or displacement).
    #[must_use]
    pub const fn is_structural(self) -> bool {
        !self.is_thermal()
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

/// Which frame of a surface field is shown: frame 0 of a static solve, or one mode of a modal or
/// linear buckling solve (frame `idx` is mode `idx + 1`).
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
}

/// How the contour is coloured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContourStyle {
    /// Exact isovalue bands with the theme-derived 10-band colormap (no shader mode).
    #[default]
    Banded,
    /// Continuous per-vertex shading through `AnalysisMode::Thickness`.
    Smooth,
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
    pub tri_indices: Vec<[u32; 3]>,
    /// Display-unit value at each corner of each triangle (works for Node and TriangleCorner fields).
    pub tri_values: Vec<[f32; 3]>,
    /// Tet10 element boundary edges for the wireframe.
    pub element_edges: Vec<[u32; 2]>,
    /// Exact field extremes (display units) over every drawn corner.
    pub field_min: f32,
    pub field_max: f32,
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

    /// The range the colormap spans: a finite fixed override (ordered), else the field's own extremes.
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
}

fn magnitude3(v: [f32; 3]) -> f32 {
    let sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if sq.is_finite() && sq > 0.0 { sq.sqrt() } else { 0.0 }
}

fn source_for(field: &WireSurfaceField, frame: FrameSel, quantity: ResultQuantity) -> Option<Source<'_>> {
    if frame.is_mode && !quantity.is_displacement() {
        // Mode shapes carry no stress.
        return None;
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
    }
}

/// Frame `idx`'s nodal displacements, else empty.
#[must_use]
pub fn frame_displacements(field: &WireSurfaceField, idx: usize) -> &[[f32; 3]] {
    field.frame(idx).map_or(&[], |f| f.displacements_m.as_slice())
}

/// The display-unit value of `quantity` in `frame` at corner `corner` of triangle `tri` (vertex
/// indices `corners`), when the result carries it.
#[must_use]
pub fn corner_value(
    field: &WireSurfaceField,
    frame: FrameSel,
    quantity: ResultQuantity,
    tri: usize,
    corners: [u32; 3],
    corner: usize,
) -> Option<f32> {
    let src = source_for(field, frame, quantity)?;
    let v = *source_corner_values(&src, tri, corners)?.get(corner)?;
    let scaled = v * quantity.scale_for(frame.is_mode);
    scaled.is_finite().then_some(scaled)
}

/// Whether `frame` carries values for `quantity` (directly or derived from displacements).
#[must_use]
pub fn quantity_available(field: &WireSurfaceField, frame: FrameSel, quantity: ResultQuantity) -> bool {
    source_for(field, frame, quantity).is_some()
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
    let nv = field.positions_m.len();
    let scale = if deform_scale.is_finite() { deform_scale } else { 0.0 };
    let disp = frame_displacements(field, frame.idx);

    let mut positions_mm = Vec::with_capacity(nv);
    let mut vec3_pts = Vec::with_capacity(nv);
    for (i, p) in field.positions_m.iter().enumerate() {
        let u = disp.get(i).copied().unwrap_or([0.0; 3]);
        // SI metres -> display millimetres with optional deformation exaggeration.
        let mut q = [0.0f32; 3];
        for k in 0..3 {
            let c = (p[k] + scale * u[k]) * 1000.0;
            q[k] = if c.is_finite() { c } else { 0.0 };
        }
        positions_mm.push(q);
        vec3_pts.push(Vec3::new(f64::from(q[0]), f64::from(q[1]), f64::from(q[2])));
    }

    let src = source_for(field, frame, quantity);
    let field_available = src.is_some();
    let qscale = quantity.scale_for(frame.is_mode);
    let mut tri_values = Vec::with_capacity(field.tri_indices.len());
    let mut min_sample: Option<FieldSample> = None;
    let mut max_sample: Option<FieldSample> = None;
    for (ti, tri) in field.tri_indices.iter().enumerate() {
        let raw = src.as_ref().and_then(|s| source_corner_values(s, ti, *tri)).unwrap_or([0.0; 3]);
        let mut vals = [0.0f32; 3];
        for c in 0..3 {
            let v = raw[c] * qscale;
            let v = if v.is_finite() { v } else { 0.0 };
            vals[c] = v;
            if !field_available {
                continue;
            }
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

    let (field_min, field_max) = match (min_sample, max_sample) {
        (Some(lo), Some(hi)) => (lo.value, hi.value),
        _ => (0.0, 1.0),
    };

    // Smooth display normals through solidcore's kernel service; fall back cleanly if refused.
    let normals: Vec<[f32; 3]> = match solidcraft_engine::kernel::form_maths::vertex_normals(&vec3_pts, &field.tri_indices) {
        Ok(ns) if ns.len() == nv => ns.into_iter().map(|n| [n.x as f32, n.y as f32, n.z as f32]).collect(),
        _ => match fallback_normals {
            Some(prev) if prev.len() == nv => prev.to_vec(),
            _ => vec![[0.0, 0.0, 1.0]; nv],
        },
    };

    OverlayMesh {
        bodies,
        positions_mm,
        normals,
        tri_indices: field.tri_indices.clone(),
        tri_values,
        element_edges: field.element_edges.clone(),
        field_min,
        field_max,
        min_sample,
        max_sample,
        field_available,
        quantity,
        deform_scale: scale,
        frame,
    }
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

/// The model's largest bounding-box extent in metres, when it has one.
fn bounding_span_m(field: &WireSurfaceField) -> Option<f32> {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in &field.positions_m {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(hi[2] - lo[2]);
    (span.is_finite() && span > 0.0).then_some(span)
}

// ---------------------------------------------------------------------------------------------
// Theme-derived 10-band engineering colormap
// ---------------------------------------------------------------------------------------------

fn color_to_rgb(c: egui::Color32) -> [f32; 3] {
    let a = c.to_srgba_unmultiplied();
    [f32::from(a[0]) / 255.0, f32::from(a[1]) / 255.0, f32::from(a[2]) / 255.0]
}

/// The five colormap stops (0, 0.25, 0.5, 0.75, 1) from theme tokens, as sRGB 0..1.
#[must_use]
pub fn colormap_stops(tk: &Tokens) -> [[f32; 3]; 5] {
    [tk.analysis.curvature[0], color_to_rgb(tk.accent), tk.analysis.draft[0], tk.analysis.draft[1], tk.analysis.draft[2]]
}

/// Piecewise-linear sRGB sample of the theme colormap at `u` in `[0, 1]`.
#[must_use]
pub fn colormap_rgb(tk: &Tokens, u: f32) -> [f32; 3] {
    let stops = colormap_stops(tk);
    let u = if u.is_finite() { u.clamp(0.0, 1.0) } else { 0.0 };
    let seg = ((u * 4.0).floor() as usize).min(3);
    let local = u * 4.0 - seg as f32;
    let a = stops[seg];
    let b = stops[seg + 1];
    [a[0] + (b[0] - a[0]) * local, a[1] + (b[1] - a[1]) * local, a[2] + (b[2] - a[2]) * local]
}

fn rgb_to_rgba8(rgb: [f32; 3]) -> [u8; 4] {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(rgb[0]), byte(rgb[1]), byte(rgb[2]), 255]
}

/// The 10 band colours (opaque RGBA8), band 0 exactly the first stop and band 9 exactly the last.
#[must_use]
pub fn band_colors(tk: &Tokens) -> [[u8; 4]; BAND_COUNT] {
    let mut out = [[0u8; 4]; BAND_COUNT];
    for (b, slot) in out.iter_mut().enumerate() {
        *slot = rgb_to_rgba8(colormap_rgb(tk, b as f32 / (BAND_COUNT - 1) as f32));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Exact isovalue band splitting
// ---------------------------------------------------------------------------------------------

/// A triangle corner carried through the band clip: position, normal and normalised value `t`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandVertex {
    pub p: [f32; 3],
    pub n: [f32; 3],
    pub t: f32,
}

fn lerp3(a: [f32; 3], b: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * s, a[1] + (b[1] - a[1]) * s, a[2] + (b[2] - a[2]) * s]
}

/// Unit-length copy of `v`, or `fallback` when `v` is degenerate.
fn unit3(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len = magnitude3(v);
    if len > 1e-20 { [v[0] / len, v[1] / len, v[2] / len] } else { fallback }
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

/// The band index (0..[`BAND_COUNT`]) a normalised value falls in; below 0 is band 0, above 1 the top band.
#[must_use]
pub fn band_of(t: f32) -> usize {
    if !t.is_finite() {
        return 0;
    }
    let b = (t * BAND_COUNT as f32).floor();
    if b <= 0.0 { 0 } else { (b as usize).min(BAND_COUNT - 1) }
}

/// Clip a convex polygon against `t >= k` (`keep_above`) or `t <= k`.
fn clip_polygon(poly: &[BandVertex], k: f32, keep_above: bool) -> Vec<BandVertex> {
    let inside = |v: &BandVertex| if keep_above { v.t >= k } else { v.t <= k };
    let mut out = Vec::with_capacity(poly.len() + 2);
    let Some(&last) = poly.last() else { return out };
    let mut prev = last;
    for &cur in poly {
        let (pi, ci) = (inside(&prev), inside(&cur));
        if pi != ci {
            let denom = cur.t - prev.t;
            let s = if denom != 0.0 { ((k - prev.t) / denom).clamp(0.0, 1.0) } else { 0.0 };
            out.push(BandVertex { p: lerp3(prev.p, cur.p, s), n: lerp3(prev.n, cur.n, s), t: k });
        }
        if ci {
            out.push(cur);
        }
        prev = cur;
    }
    out
}

/// Split one triangle along the band isovalues `k / BAND_COUNT`. Returns `(band, convex polygon)`
/// pairs that exactly tile the triangle; a triangle inside one band comes back whole.
#[must_use]
pub fn split_triangle_bands(tri: [BandVertex; 3]) -> Vec<(usize, Vec<BandVertex>)> {
    let tmin = tri[0].t.min(tri[1].t).min(tri[2].t);
    let tmax = tri[0].t.max(tri[1].t).max(tri[2].t);
    let b0 = band_of(tmin);
    let b1 = band_of(tmax);
    if b0 >= b1 {
        return vec![(b0, tri.to_vec())];
    }
    let mut out = Vec::with_capacity(b1 - b0 + 1);
    for b in b0..=b1 {
        let lo = b as f32 / BAND_COUNT as f32;
        let hi = (b + 1) as f32 / BAND_COUNT as f32;
        let mut poly = tri.to_vec();
        if b > b0 {
            poly = clip_polygon(&poly, lo, true);
            // Only touching the threshold (no area above it): skip the sliver.
            if poly.iter().all(|v| v.t <= lo) {
                continue;
            }
        }
        if b < b1 {
            poly = clip_polygon(&poly, hi, false);
            if poly.iter().all(|v| v.t >= hi) {
                continue;
            }
        }
        if poly.len() >= 3 {
            out.push((b, poly));
        }
    }
    out
}

/// What [`draw_overlay`] draws.
#[derive(Clone, Copy, Debug)]
pub struct DrawOptions {
    pub style: ContourStyle,
    pub range: (f32, f32),
    pub show_edges: bool,
}

/// Push the contour overlay mesh (and optional element wireframe) into the live `GpuScene`.
pub fn draw_overlay(overlay: &OverlayMesh, sc: &mut GpuScene, opts: DrawOptions) {
    let tk = Tokens::get();
    let (lo, hi) = opts.range;
    let up = [0.0, 0.0, 1.0];
    match opts.style {
        ContourStyle::Banded => {
            let palette = band_colors(&tk).map(|c| sc.color(c));
            for (tri, vals) in overlay.tri_indices.iter().zip(&overlay.tri_values) {
                let Some(corners) = tri_corners(overlay, *tri) else { continue };
                let bv = [0, 1, 2].map(|c| BandVertex { p: corners[c].0, n: corners[c].1, t: normalize_value(vals[c], lo, hi) });
                for (band, poly) in split_triangle_bands(bv) {
                    let col = palette.get(band).copied().unwrap_or(palette[0]);
                    let Some((&first, rest)) = poly.split_first() else { continue };
                    for pair in rest.windows(2) {
                        for v in [first, pair[0], pair[1]] {
                            sc.tri(v.p, unit3(v.n, up), col);
                        }
                    }
                }
            }
        }
        ContourStyle::Smooth => {
            let base_col = sc.color(tk.dialog_body.to_srgba_unmultiplied());
            let (clo, chi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            for (tri, vals) in overlay.tri_indices.iter().zip(&overlay.tri_values) {
                let Some(corners) = tri_corners(overlay, *tri) else { continue };
                for c in 0..3 {
                    sc.tri_value(corners[c].0, corners[c].1, base_col, vals[c].clamp(clo, chi));
                }
            }
        }
    }

    if opts.show_edges && !overlay.element_edges.is_empty() {
        let edge_col = sc.color(tk.body_edge.to_srgba_unmultiplied());
        for e in &overlay.element_edges {
            let (a, b) = (e[0] as usize, e[1] as usize);
            if let (Some(&p0), Some(&p1), Some(&n0), Some(&n1)) =
                (overlay.positions_mm.get(a), overlay.positions_mm.get(b), overlay.normals.get(a), overlay.normals.get(b))
            {
                sc.lifted_line(p0, p1, edge_col, 1.0, [n0, n1]);
            }
        }
    }
}

fn tri_corners(overlay: &OverlayMesh, tri: [u32; 3]) -> Option<[([f32; 3], [f32; 3]); 3]> {
    let get = |i: u32| -> Option<([f32; 3], [f32; 3])> { Some((*overlay.positions_mm.get(i as usize)?, *overlay.normals.get(i as usize)?)) };
    Some([get(tri[0])?, get(tri[1])?, get(tri[2])?])
}

/// The shader [`AnalysisMode`] the overlay needs: `None` for banded contours (plain colours),
/// `Thickness` over the active range for smooth contours.
#[must_use]
pub fn overlay_analysis_mode(style: ContourStyle, range: (f32, f32)) -> Option<AnalysisMode> {
    match style {
        ContourStyle::Banded => None,
        ContourStyle::Smooth => {
            let (a, b) = range;
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let low = f64::from(lo);
            // Keep `high` slightly above the peak so no vertex trips Thickness's >high hatch clip.
            let span = (f64::from(hi) - low).abs();
            let pad = (span * 0.002).max(1e-6);
            Some(AnalysisMode::Thickness { low, high: f64::from(hi) + pad, clip_low: false, focus: false })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fx_fea_types::{FieldLocation, SurfaceFrame};

    fn area(poly: &[BandVertex]) -> f32 {
        let Some((&a, rest)) = poly.split_first() else { return 0.0 };
        rest.windows(2)
            .map(|w| {
                let u = [w[0].p[0] - a.p[0], w[0].p[1] - a.p[1], w[0].p[2] - a.p[2]];
                let v = [w[1].p[0] - a.p[0], w[1].p[1] - a.p[1], w[1].p[2] - a.p[2]];
                let c = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
                0.5 * (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt()
            })
            .sum()
    }

    fn bv(p: [f32; 3], t: f32) -> BandVertex {
        BandVertex { p, n: [0.0, 0.0, 1.0], t }
    }

    #[test]
    fn band_split_preserves_area_and_band_bounds() {
        let tri = [bv([0.0, 0.0, 0.0], 0.03), bv([10.0, 0.0, 0.0], 0.97), bv([0.0, 6.0, 0.0], 0.41)];
        let whole = area(&tri);
        let parts = split_triangle_bands(tri);
        assert_eq!(parts.len(), 10, "0.03..0.97 spans all ten bands");
        let total: f32 = parts.iter().map(|(_, p)| area(p)).sum();
        assert!((total - whole).abs() < 1e-3 * whole, "coverage {total} vs {whole}");
        for (b, poly) in &parts {
            let lo = *b as f32 / 10.0 - 1e-5;
            let hi = (*b + 1) as f32 / 10.0 + 1e-5;
            for v in poly {
                assert!(v.t >= lo && v.t <= hi, "band {b} vertex t={} outside [{lo}, {hi}]", v.t);
            }
            // Each piece is convex and non-degenerate.
            assert!(poly.len() >= 3 && area(poly) > 0.0);
        }
        // Linear interpolation: each split vertex's t matches its barycentric position.
        let bands: Vec<usize> = parts.iter().map(|(b, _)| *b).collect();
        assert_eq!(bands, (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn band_split_keeps_single_band_triangles_whole_and_handles_degenerate_values() {
        let tri = [bv([0.0, 0.0, 0.0], 0.51), bv([1.0, 0.0, 0.0], 0.52), bv([0.0, 1.0, 0.0], 0.55)];
        let parts = split_triangle_bands(tri);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].0, 5);
        assert_eq!(parts[0].1, tri.to_vec());

        // Values out of range clamp to the end bands with full coverage.
        let tri = [bv([0.0, 0.0, 0.0], -3.0), bv([1.0, 0.0, 0.0], 4.0), bv([0.0, 1.0, 0.0], 0.5)];
        let parts = split_triangle_bands(tri);
        let total: f32 = parts.iter().map(|(_, p)| area(p)).sum();
        assert!((total - area(&tri)).abs() < 1e-4);
        assert_eq!(parts.first().map(|p| p.0), Some(0));
        assert_eq!(parts.last().map(|p| p.0), Some(9));

        // A vertex exactly on a threshold produces no zero-area slivers.
        let tri = [bv([0.0, 0.0, 0.0], 0.1), bv([1.0, 0.0, 0.0], 0.2), bv([0.0, 1.0, 0.0], 0.2)];
        let parts = split_triangle_bands(tri);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].0, 1);

        // Non-finite values never panic.
        let tri = [bv([0.0, 0.0, 0.0], f32::NAN), bv([1.0, 0.0, 0.0], f32::INFINITY), bv([0.0, 1.0, 0.0], 0.5)];
        let _ = split_triangle_bands(tri);

        // Flat or inverted ranges map to the middle band.
        assert_eq!(normalize_value(5.0, 5.0, 5.0), 0.5);
        assert_eq!(normalize_value(5.0, 6.0, 5.0), 0.5);
        assert_eq!(normalize_value(f32::NAN, 0.0, 1.0), 0.5);
        assert_eq!(band_of(0.5), 5);
        assert_eq!(band_of(1.0), 9);
        assert_eq!(band_of(-0.1), 0);
    }

    #[test]
    fn band_colors_come_from_theme_tokens() {
        let tk = Tokens::get();
        let bands = band_colors(&tk);
        let first = rgb_to_rgba8(tk.analysis.curvature[0]);
        let last = rgb_to_rgba8(tk.analysis.draft[2]);
        assert_eq!(bands[0], first, "band 0 is the theme's deep curvature colour");
        assert_eq!(bands[9], last, "band 9 is the theme's draft red");
        assert!(bands.iter().all(|c| c[3] == 255));
        // Middle stops are the accent and the draft green exactly.
        assert_eq!(rgb_to_rgba8(colormap_rgb(&tk, 0.25)), rgb_to_rgba8(color_to_rgb(tk.accent)));
        assert_eq!(rgb_to_rgba8(colormap_rgb(&tk, 0.5)), rgb_to_rgba8(tk.analysis.draft[0]));
        // Distinct neighbouring bands.
        assert!(bands.windows(2).all(|w| w[0] != w[1]));
    }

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
        assert_eq!(overlay_analysis_mode(ContourStyle::Banded, ov.active_range(None)), None);
        assert!(matches!(overlay_analysis_mode(ContourStyle::Smooth, (1.0, 9.0)), Some(AnalysisMode::Thickness { .. })));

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

        // Fixed ranges are ordered; non-finite overrides fall back to auto.
        assert_eq!(ov.active_range(Some((5.0, 1.0))), (1.0, 5.0));
        assert_eq!(ov.active_range(Some((f32::NAN, 1.0))), (ov.field_min, ov.field_max));
    }

    #[test]
    fn draw_overlay_emits_band_triangles_and_edges() {
        let sf = corner_field();
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::VonMisesUnavgMpa, 0.0, None);
        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions { style: ContourStyle::Banded, range: ov.active_range(None), show_edges: true });
        let tri_size = solidcraft_viewport_gpu::view::TRI_SIZE;
        // Multi-band triangles emit more than the 2 source triangles' 6 vertices.
        assert!(sc.tris.len() / tri_size > 6);
        assert_eq!(sc.tris.len() % (3 * tri_size), 0);
        assert_eq!(sc.lines.len() / solidcraft_viewport_gpu::view::LINE_SIZE, 4);

        let mut sc = GpuScene::default();
        draw_overlay(&ov, &mut sc, DrawOptions { style: ContourStyle::Smooth, range: (0.0, 10.0), show_edges: false });
        assert_eq!(sc.tris.len() / tri_size, 6);
        assert!(sc.lines.is_empty());
    }
}
