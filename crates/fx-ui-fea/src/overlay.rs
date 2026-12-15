//! 3D FEA contour & deformed-shape overlay builder for `solidcraft_viewport_gpu::view::GpuScene`.
//!
//! Renders curved Tet10 boundary surface results via `GpuScene::tri_value` and
//! `AnalysisMode::Thickness`, requiring zero modifications to `viewport-gpu`.

use cad_values::Vec3;
use fx_fea_types::WireSurfaceField;
use solidcraft_theme::Tokens;
use solidcraft_viewport::AnalysisMode;
use solidcraft_viewport_gpu::view::GpuScene;

/// Which nodal scalar field to plot on the 3D contour overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResultQuantity {
    #[default]
    VonMisesMpa,
    DisplacementMm,
}

impl ResultQuantity {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesMpa => "von Mises (MPa)",
            ResultQuantity::DisplacementMm => "Displacement (mm)",
        }
    }

    #[must_use]
    pub const fn unit(self) -> &'static str {
        match self {
            ResultQuantity::VonMisesMpa => "MPa",
            ResultQuantity::DisplacementMm => "mm",
        }
    }
}

/// Prepared display-space (millimetres) triangle mesh + per-vertex scalar values ready for `GpuScene`.
#[derive(Clone, Debug)]
pub struct OverlayMesh {
    pub body: String,
    pub positions_mm: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tri_indices: Vec<[u32; 3]>,
    pub values: Vec<f32>,
    pub low: f32,
    pub high: f32,
    pub quantity: ResultQuantity,
    pub deform_scale: f32,
}

/// Build an [`OverlayMesh`] in SolidCraft display coordinates (mm) from a SI [`WireSurfaceField`].
#[must_use]
pub fn build_overlay(
    body: String,
    field: &WireSurfaceField,
    quantity: ResultQuantity,
    deform_scale: f32,
    fallback_normals: Option<&[[f32; 3]]>,
) -> OverlayMesh {
    let nv = field.positions_m.len();
    let scale = if deform_scale.is_finite() && deform_scale >= 0.0 { deform_scale } else { 0.0 };

    let mut positions_mm = Vec::with_capacity(nv);
    let mut vec3_pts = Vec::with_capacity(nv);
    let mut values = Vec::with_capacity(nv);
    let mut low = f32::INFINITY;
    let mut high = f32::NEG_INFINITY;

    for i in 0..nv {
        let p = field.positions_m.get(i).copied().unwrap_or([0.0; 3]);
        let u = field.displacements_m.get(i).copied().unwrap_or([0.0; 3]);
        // Convert SI metres -> SolidCraft display millimetres with optional deformation exaggeration.
        let px = (p[0] + scale * u[0]) * 1000.0;
        let py = (p[1] + scale * u[1]) * 1000.0;
        let pz = (p[2] + scale * u[2]) * 1000.0;
        positions_mm.push([px, py, pz]);
        vec3_pts.push(Vec3::new(f64::from(px), f64::from(py), f64::from(pz)));

        let val = match quantity {
            ResultQuantity::VonMisesMpa => field.von_mises_pa.get(i).copied().unwrap_or(0.0) * 1e-6,
            ResultQuantity::DisplacementMm => {
                let sq = u[0] * u[0] + u[1] * u[1] + u[2] * u[2];
                sq.max(0.0).sqrt() * 1000.0
            }
        };
        let clean = if val.is_finite() { val } else { 0.0 };
        low = low.min(clean);
        high = high.max(clean);
        values.push(clean);
    }

    if !low.is_finite() || !high.is_finite() {
        low = 0.0;
        high = 1.0;
    }

    // Compute smooth display normals through solidcore's kernel service; fall back cleanly if refused.
    let normals: Vec<[f32; 3]> = match solidcraft_engine::kernel::form_maths::vertex_normals(&vec3_pts, &field.tri_indices) {
        Ok(ns) if ns.len() == nv => ns.into_iter().map(|n| [n.x as f32, n.y as f32, n.z as f32]).collect(),
        _ => match fallback_normals {
            Some(prev) if prev.len() == nv => prev.to_vec(),
            _ => vec![[0.0, 0.0, 1.0]; nv],
        },
    };

    OverlayMesh { body, positions_mm, normals, tri_indices: field.tri_indices.clone(), values, low, high, quantity, deform_scale: scale }
}

/// Suggest an automatic deformation exaggeration factor (~5% of model bounding span) for visual clarity.
#[must_use]
pub fn auto_deform_scale(field: &WireSurfaceField) -> f32 {
    if field.positions_m.is_empty() || !(field.max_displacement_m > 1e-12) {
        return 1.0;
    }
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in &field.positions_m {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(hi[2] - lo[2]);
    if !span.is_finite() || span <= 0.0 {
        return 1.0;
    }
    ((0.05 * span) / field.max_displacement_m).clamp(1.0, 10_000.0)
}

/// Push the contour overlay mesh into the live `GpuScene` using `tri_value`.
pub fn draw_overlay(overlay: &OverlayMesh, sc: &mut GpuScene) {
    let tk = Tokens::get();
    let rgba = tk.dialog_body.to_array();
    let base_col = sc.color(rgba);
    for tri in &overlay.tri_indices {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if let (Some(&p0), Some(&p1), Some(&p2), Some(&n0), Some(&n1), Some(&n2), Some(&v0), Some(&v1), Some(&v2)) = (
            overlay.positions_mm.get(i0),
            overlay.positions_mm.get(i1),
            overlay.positions_mm.get(i2),
            overlay.normals.get(i0),
            overlay.normals.get(i1),
            overlay.normals.get(i2),
            overlay.values.get(i0),
            overlay.values.get(i1),
            overlay.values.get(i2),
        ) {
            sc.tri_value(p0, n0, base_col, v0);
            sc.tri_value(p1, n1, base_col, v1);
            sc.tri_value(p2, n2, base_col, v2);
        }
    }
}

/// Corresponding [`AnalysisMode`] for the shader uniform (`Thickness` leaves unvalued bodies shaded normally).
#[must_use]
pub fn overlay_analysis_mode(overlay: &OverlayMesh) -> AnalysisMode {
    let low = f64::from(overlay.low);
    // Keep `high` slightly above the peak so no vertex trips Thickness's >high hatch clip.
    let span = (f64::from(overlay.high) - low).abs();
    let pad = (span * 0.002).max(1e-6);
    let high = f64::from(overlay.high) + pad;
    AnalysisMode::Thickness { low, high, clip_low: false, focus: false }
}
