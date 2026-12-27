//! Screen-space `MAX` / `MIN` callout pins and the nearest-node click probe.
//!
//! Everything here works from a projection callback (`[f32; 3]` display millimetres to a screen
//! position), so the host keeps the one camera path and these helpers stay testable.

use std::borrow::Cow;

use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2, vec2};
use fx_fea_types::WireSurfaceField;
use solidcraft_theme::Tokens;

use crate::State;
use solidcraft_viewport::ScalarPalette;

use crate::overlay::{
    BodyYields, FieldSample, FrameSel, INFINITE_LOG_LIFE, ISO_CLIP_RGB, OVER_HIGHLIGHT_RGB, OverlayMesh, ResolvedScale, ResultQuantity, banded_rgb,
    corner_value, frame_displacements, lerp3, magnitude3, palette_rgb, section_plane,
};

/// Pick radius of the probe, in screen points.
pub const PROBE_RADIUS_PX: f32 = 20.0;

/// World (display mm) to screen projection supplied by the host viewport.
pub type ProjectFn<'a> = dyn Fn([f32; 3]) -> Option<Pos2> + 'a;

/// Every field value at one probed surface node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProbeReadout {
    /// Owning solved body name for a multi-body result when unambiguous, else `None`.
    pub body: Option<String>,
    pub von_mises_avg_mpa: Option<f32>,
    pub von_mises_unavg_mpa: Option<f32>,
    pub principal_max_mpa: Option<f32>,
    pub principal_min_mpa: Option<f32>,
    /// `[ux, uy, uz]` in millimetres (normalised, unitless, for a mode shape).
    pub disp_mm: Option<[f32; 3]>,
    pub disp_mag_mm: Option<f32>,
    /// Local safety factor `yield / von Mises (avg)` when the material has a yield strength.
    pub safety_factor: Option<f32>,
    /// Temperature (°C) of a thermal or thermal stress result.
    pub temperature_c: Option<f32>,
    /// Heat flux magnitude (W/m²) of a thermal or thermal stress result.
    pub heat_flux_w_m2: Option<f32>,
    /// Equivalent plastic strain (%) of a nonlinear static result.
    pub plastic_strain_pct: Option<f32>,
    /// Contact pressure (MPa) of a nonlinear static result with contact pairs.
    pub contact_pressure_mpa: Option<f32>,
    /// Fatigue life `log10(N)` of a fatigue (S–N) evaluation.
    pub fatigue_log_life: Option<f32>,
    /// Miner damage `design cycles / N` of a fatigue (S–N) evaluation.
    pub fatigue_damage: Option<f32>,
    /// Fatigue safety factor evaluated at the requested design life (`design_cycles`) under
    /// proportional load-cycle scaling, matching [`fx_fea_types::WireFatigueSummary::min_fatigue_sf`]
    /// (distinct from the infinite-life endurance safety factor).
    pub fatigue_sf: Option<f32>,
    /// Airflow speed (m/s) next to the wall, of a CFD result.
    pub velocity_m_s: Option<f32>,
    /// Air pressure (Pa) at the wall, of a CFD result.
    pub pressure_pa: Option<f32>,
}

/// A probed surface node.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeHit {
    pub vertex: u32,
    /// The exact triangle corner when the probe snapped onto a `MAX` / `MIN` sample.
    pub corner: Option<(u32, u8)>,
    pub quantity: ResultQuantity,
    /// Value of the plotted quantity (display units), equal to the legend extreme when snapped.
    pub value: f32,
    pub readout: ProbeReadout,
}

/// Every `(triangle, corner)` that uses surface vertex `v`.
fn incident_corners(tris: &[[u32; 3]], v: u32) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (ti, t) in tris.iter().enumerate() {
        for (c, &i) in t.iter().enumerate() {
            if i == v {
                out.push((ti, c));
            }
        }
    }
    out
}

/// Value of `quantity` at vertex `v`: the hinted corner when given, else the largest of the
/// incident corners (identical for nodal fields; the conservative pick for element fields).
fn value_at(sf: &WireSurfaceField, frame: FrameSel, quantity: ResultQuantity, corners: &[(usize, usize)], hint: Option<(u32, u8)>) -> Option<f32> {
    let tri_of = |ti: usize| sf.tri_indices.get(ti).copied();
    if let Some((ti, c)) = hint
        && let Some(t) = tri_of(ti as usize)
    {
        return corner_value(sf, frame, quantity, ti as usize, t, usize::from(c));
    }
    corners.iter().filter_map(|&(ti, c)| corner_value(sf, frame, quantity, ti, tri_of(ti)?, c)).reduce(f32::max)
}

/// Resolve the owning body name at surface vertex `v` (or the hinted triangle corner) when
/// `yields` carries per-body entries and every incident triangle agrees on one body; `None` for
/// single-body results, unknown faces, or vertices shared across multiple bodies.
#[must_use]
pub fn probe_body_name<'a>(sf: &WireSurfaceField, v: u32, hint: Option<(u32, u8)>, yields: &'a BodyYields) -> Option<&'a str> {
    if yields.by_body.is_empty() {
        return None;
    }
    if let Some((ti, _)) = hint {
        return yields.body_for_tri(sf, ti as usize);
    }
    let corners = incident_corners(&sf.tri_indices, v);
    let mut resolved: Option<&str> = None;
    for &(ti, _) in &corners {
        let body = yields.body_for_tri(sf, ti)?;
        match resolved {
            None => resolved = Some(body),
            Some(prev) if prev == body => {}
            Some(_) => return None,
        }
    }
    resolved
}

/// Resolve the yield strength (MPa) at surface vertex `v` (or the hinted triangle corner
/// `(tri, corner)`) from its owning solved face(s).
///
/// Withholds (`None`) when the owning body lacks a positive yield strength, a multi-body face does
/// not match a known body, or an unhinted vertex sits across triangles with conflicting owning
/// bodies or yield strengths.
#[must_use]
pub fn probe_yield_mpa(sf: &WireSurfaceField, v: u32, hint: Option<(u32, u8)>, yields: &BodyYields) -> Option<f32> {
    if let Some((ti, _)) = hint {
        return yields.for_tri(sf, ti as usize);
    }
    let corners = incident_corners(&sf.tri_indices, v);
    if corners.is_empty() {
        return yields.by_body.is_empty().then(|| yields.fallback_mpa.filter(|y| y.is_finite() && *y > 0.0)).flatten();
    }
    let mut resolved_yield: Option<f32> = None;
    let mut resolved_body: Option<Option<&str>> = None;
    for &(ti, _) in &corners {
        let y = yields.for_tri(sf, ti)?;
        let body = yields.body_for_tri(sf, ti);
        if !yields.by_body.is_empty() {
            match resolved_body {
                None => resolved_body = Some(body),
                Some(prev) if prev == body => {}
                Some(_) => return None,
            }
        }
        match resolved_yield {
            None => resolved_yield = Some(y),
            Some(prev) if (y - prev).abs() <= 1e-6 * prev.abs().max(y.abs()).max(1.0) => {}
            Some(_) => return None,
        }
    }
    resolved_yield
}

/// The full readout at vertex `v` of frame 0 of a static surface field using a single yield (Pa).
#[must_use]
pub fn readout_at(sf: &WireSurfaceField, v: u32, hint: Option<(u32, u8)>, yield_pa: Option<f64>) -> ProbeReadout {
    readout_in_frame(sf, FrameSel::STATIC, v, hint, yield_pa)
}

/// The full readout at vertex `v` of frame 0 of a static surface field using per-body yields.
#[must_use]
pub fn readout_at_with(sf: &WireSurfaceField, v: u32, hint: Option<(u32, u8)>, yields: &BodyYields) -> ProbeReadout {
    readout_in_frame_with(sf, FrameSel::STATIC, v, hint, yields)
}

/// The full readout at vertex `v` of `frame` using a single study yield (Pa).
#[must_use]
pub fn readout_in_frame(sf: &WireSurfaceField, frame: FrameSel, v: u32, hint: Option<(u32, u8)>, yield_pa: Option<f64>) -> ProbeReadout {
    let fallback_mpa = yield_pa.filter(|y| y.is_finite() && *y > 0.0).map(|y| (y * 1e-6) as f32);
    let yields = BodyYields { by_body: Vec::new(), fallback_mpa };
    readout_in_frame_with(sf, frame, v, hint, &yields)
}

/// The full readout at vertex `v` of `frame` (a mode shape reads its normalised displacements),
/// resolving local safety factor from the owning solved face's material in `yields`.
#[must_use]
pub fn readout_in_frame_with(sf: &WireSurfaceField, frame: FrameSel, v: u32, hint: Option<(u32, u8)>, yields: &BodyYields) -> ProbeReadout {
    let corners = incident_corners(&sf.tri_indices, v);
    let at = |q: ResultQuantity| value_at(sf, frame, q, &corners, hint);
    let von_mises_avg_mpa = at(ResultQuantity::VonMisesAvgMpa);
    let k = ResultQuantity::DisplacementXMm.scale_for(frame.is_mode);
    let disp_mm = frame_displacements(sf, frame.idx).get(v as usize).map(|u| [u[0] * k, u[1] * k, u[2] * k]);
    let yield_mpa = probe_yield_mpa(sf, v, hint, yields);
    let safety_factor = match (yield_mpa, von_mises_avg_mpa) {
        (Some(y), Some(vm)) if y.is_finite() && y > 0.0 && vm > 0.0 => {
            let sf = y / vm;
            sf.is_finite().then_some(sf)
        }
        _ => None,
    };
    ProbeReadout {
        body: probe_body_name(sf, v, hint, yields).map(str::to_owned),
        von_mises_avg_mpa,
        von_mises_unavg_mpa: at(ResultQuantity::VonMisesUnavgMpa),
        principal_max_mpa: at(ResultQuantity::PrincipalMaxMpa),
        principal_min_mpa: at(ResultQuantity::PrincipalMinMpa),
        disp_mm,
        disp_mag_mm: at(ResultQuantity::DisplacementMagMm),
        safety_factor,
        temperature_c: at(ResultQuantity::TemperatureC),
        heat_flux_w_m2: at(ResultQuantity::HeatFluxWm2),
        plastic_strain_pct: at(ResultQuantity::PlasticStrain),
        contact_pressure_mpa: at(ResultQuantity::ContactPressure),
        fatigue_log_life: at(ResultQuantity::FatigueLogLife),
        fatigue_damage: at(ResultQuantity::FatigueDamage),
        fatigue_sf: at(ResultQuantity::FatigueSf),
        velocity_m_s: at(ResultQuantity::Velocity),
        pressure_pa: at(ResultQuantity::Pressure),
    }
}

/// The yields [`probe_vertex`] reads: `st.body_yields` whenever populated, synced from the
/// session, or for any multi-body result; falls back to `st.yield_pa` only for unsynced
/// single-body states (such as unit tests that set `st.yield_pa` directly).
fn effective_probe_yields(st: &State) -> Cow<'_, BodyYields> {
    let single_body = st.last_result.as_ref().is_none_or(|r| r.bodies.len() <= 1);
    if single_body
        && !st.has_synced_yields()
        && st.body_yields.by_body.is_empty()
        && st.body_yields.fallback_mpa.is_none()
        && let Some(y_pa) = st.yield_pa
        && y_pa.is_finite()
        && y_pa > 0.0
    {
        return Cow::Owned(BodyYields { by_body: Vec::new(), fallback_mpa: Some((y_pa * 1e-6) as f32) });
    }
    Cow::Borrowed(&st.body_yields)
}

/// The probe result at surface vertex `vertex`, read at triangle corner `corner` when given
/// (the exact `MAX` / `MIN` sample corner), else over the corners that meet at the vertex.
#[must_use]
pub fn probe_vertex(st: &State, vertex: u32, corner: Option<(u32, u8)>) -> Option<ProbeHit> {
    let overlay = st.cached_overlay.as_ref()?;
    let sf = st.last_result.as_ref()?.surface_field.as_ref()?;
    if vertex as usize >= overlay.positions_mm.len() {
        return None;
    }
    let yields = effective_probe_yields(st);
    let mut readout = readout_in_frame_with(sf, overlay.frame, vertex, corner, &yields);
    if !st.allows_strength_fields() {
        readout.safety_factor = None;
        readout.fatigue_log_life = None;
        readout.fatigue_damage = None;
        readout.fatigue_sf = None;
    }
    let exact = corner.and_then(|(t, c)| overlay.tri_values.get(t as usize).and_then(|v| v.get(usize::from(c))).copied());
    let value = if overlay.quantity == ResultQuantity::SafetyFactor && probe_yield_mpa(sf, vertex, corner, &yields).is_none() {
        f32::NAN
    } else {
        match exact {
            Some(v) => v,
            None => {
                let corners = incident_corners(&overlay.tri_indices, vertex);
                let pick = if critical_at_min(overlay.quantity) { f32::min } else { f32::max };
                corners
                    .iter()
                    .filter_map(|&(ti, c)| overlay.tri_values.get(ti).and_then(|v| v.get(c)).copied().filter(|v| v.is_finite()))
                    .reduce(pick)
                    .unwrap_or(if overlay.field_available { f32::NAN } else { 0.0 })
            }
        }
    };
    Some(ProbeHit { vertex, corner, quantity: overlay.quantity, value, readout })
}

/// Probe the nearest overlay node within [`PROBE_RADIUS_PX`] of `screen_pos`. A `MAX` / `MIN`
/// pin at (or nearer than) the nearest node wins, so clicking the `MAX` pin reads the exact
/// legend maximum.
#[must_use]
pub fn probe_at_screen_pos(st: &State, screen_pos: Pos2, project: &ProjectFn<'_>) -> Option<ProbeHit> {
    let overlay = st.cached_overlay.as_ref()?;
    let r2 = PROBE_RADIUS_PX * PROBE_RADIUS_PX;
    // Nodes the section plane cuts away are hidden, so they cannot be picked.
    let plane = section_plane(overlay, st.section);
    let shown = |p: [f32; 3]| plane.is_none_or(|pl| pl.keeps(p));
    let mut best: Option<(u32, f32)> = None;
    for (i, p) in overlay.positions_mm.iter().enumerate() {
        if !shown(*p) {
            continue;
        }
        let Some(q) = project(*p) else { continue };
        let d2 = (q - screen_pos).length_sq();
        if d2 <= r2 && best.is_none_or(|(_, b)| d2 < b) {
            best = Some((i as u32, d2));
        }
    }
    let pin_d2 = |s: &FieldSample| shown(s.pos_mm).then(|| project(s.pos_mm)).flatten().map(|q| (q - screen_pos).length_sq()).filter(|d2| *d2 <= r2);
    let mut snap: Option<(FieldSample, f32)> = None;
    for s in [overlay.max_sample, overlay.min_sample].into_iter().flatten() {
        if let Some(d2) = pin_d2(&s)
            && snap.is_none_or(|(_, b)| d2 < b)
        {
            snap = Some((s, d2));
        }
    }
    match (snap, best) {
        (Some((s, sd)), Some((_, bd))) if sd <= bd + 0.25 => probe_vertex(st, s.vertex, Some((s.tri, s.corner))),
        (Some((s, _)), None) => probe_vertex(st, s.vertex, Some((s.tri, s.corner))),
        (_, Some((v, _))) => probe_vertex(st, v, None),
        (None, None) => None,
    }
}

/// Compact engineering formatting for pin labels and readouts.
#[must_use]
pub fn fmt_value(v: f32) -> String {
    let a = v.abs();
    if !v.is_finite() {
        "—".to_owned()
    } else if a == 0.0 {
        "0".to_owned()
    } else if a >= 1000.0 {
        format!("{v:.0}")
    } else if a >= 100.0 {
        format!("{v:.1}")
    } else if a >= 1.0 {
        format!("{v:.2}")
    } else if a >= 0.01 {
        format!("{v:.3}")
    } else {
        format!("{v:.2e}")
    }
}

/// A temperature for pins and readouts: `42.0 °C`.
#[must_use]
pub fn fmt_temperature(v: f32) -> String {
    if v.is_finite() { format!("{v:.1} °C") } else { "—".to_owned() }
}

/// A heat flux for pins and readouts, in W/m², kW/m² or MW/m² by size: `40.0 kW/m²`.
#[must_use]
pub fn fmt_heat_flux(v: f32) -> String {
    let a = v.abs();
    if !v.is_finite() {
        "—".to_owned()
    } else if a >= 1e6 {
        format!("{:.1} MW/m²", v * 1e-6)
    } else if a >= 1e3 {
        format!("{:.1} kW/m²", v * 1e-3)
    } else {
        format!("{v:.1} W/m²")
    }
}

/// `10^(k / 10)` for `k` in `0..10`: the cycles of a life shown to a tenth of a decade.
const DECI_DECADES: [f64; 10] = [1.0, 1.258_925, 1.584_893, 1.995_262, 2.511_886, 3.162_278, 3.981_072, 5.011_872, 6.309_573, 7.943_282];

/// A fatigue life given as `log10(N)`, for pins and readouts, to a tenth of a decade:
/// `10^6.0 (1.0e6 cyc)`, or `≥10⁹ cyc` from [`INFINITE_LOG_LIFE`] up: the field stops there and does not
/// say whether the material has an endurance limit. The cycles are those of the exponent shown (a life
/// under one cycle reads as one).
#[must_use]
pub fn fmt_log_life(log_n: f32) -> String {
    if !log_n.is_finite() {
        "—".to_owned()
    } else if log_n >= INFINITE_LOG_LIFE {
        "≥10⁹ cyc".to_owned()
    } else {
        let tenths = (log_n.max(0.0) * 10.0).round() as u32;
        let (whole, tenth) = (tenths / 10, tenths % 10);
        let mantissa = DECI_DECADES.get(tenth as usize).copied().unwrap_or(1.0);
        format!("10^{whole}.{tenth} ({mantissa:.1}e{whole} cyc)")
    }
}

/// A value of `quantity` (display units) with its unit, for pins and readouts; `mode_shape`
/// drops the size of a normalised mode shape.
#[must_use]
pub fn fmt_quantity(quantity: ResultQuantity, mode_shape: bool, v: f32) -> String {
    match quantity {
        ResultQuantity::TemperatureC => fmt_temperature(v),
        ResultQuantity::HeatFluxWm2 => fmt_heat_flux(v),
        ResultQuantity::FatigueLogLife => fmt_log_life(v),
        _ if !v.is_finite() => "—".to_owned(),
        _ => format!("{} {}", fmt_value(v), quantity.unit_for(mode_shape)).trim_end().to_owned(),
    }
}

/// The pill rectangle a callout with `text` would take at `anchor + offset`.
fn callout_rect(painter: &Painter, anchor: Pos2, offset: Vec2, text: &str) -> (Rect, std::sync::Arc<egui::Galley>) {
    let t = Tokens::get();
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(t.font_small), t.text);
    let pad = vec2(t.space_6, t.space_3);
    let size = galley.size() + 2.0 * pad;
    let end = anchor + offset;
    // Pill sits beside the stem end on the side the stem points to.
    let half = vec2(0.0, size.y * 0.5);
    let min = if offset.x >= 0.0 { end - half } else { end - half - vec2(size.x, 0.0) };
    (Rect::from_min_size(min, size), galley)
}

fn paint_callout(painter: &Painter, anchor: Pos2, offset: Vec2, rect: Rect, galley: std::sync::Arc<egui::Galley>, accent: Color32) {
    let t = Tokens::get();
    let end = anchor + offset;
    painter.line_segment([anchor, end], Stroke::new(1.5, accent));
    painter.circle_filled(anchor, 4.0, accent);
    painter.circle_stroke(anchor, 4.0, Stroke::new(1.0, t.overlay));
    painter.rect_filled(rect, f32::from(t.radius_sm), t.overlay);
    painter.rect_stroke(rect, f32::from(t.radius_sm), Stroke::new(1.5, accent), egui::StrokeKind::Inside);
    let pad = vec2(t.space_6, t.space_3);
    painter.galley(rect.min + pad, galley, t.text);
}

/// One min/max callout pin: where it sits, its text, which end of the field it marks and whether
/// it is the headline pin (the subtle one is the other end, smaller and muted).
#[derive(Clone, Debug, PartialEq)]
pub struct PinSpec {
    pub sample: FieldSample,
    pub text: String,
    /// It marks the field's low end (else its high end).
    pub low_end: bool,
    /// The headline pin; `false` for the subtle tag at the other end.
    pub primary: bool,
}

/// Whether `quantity` is read at its minimum: a safety factor or a fatigue life, where the low end
/// is the critical one.
#[must_use]
pub const fn critical_at_min(quantity: ResultQuantity) -> bool {
    matches!(quantity, ResultQuantity::SafetyFactor | ResultQuantity::FatigueSf | ResultQuantity::FatigueLogLife)
}

/// The min/max pins for `overlay`. A static safety factor pins its minimum (`MIN SF 1.75`), a
/// design-life fatigue safety factor pins its minimum (`MIN DESIGN SF 1.75`), and a fatigue life
/// pins only its shortest; every other quantity pins its maximum (`MAX 142.5 MPa`) and, as a
/// subtle tag, its minimum when that is a different place with a meaningfully different value.
/// Nothing without a plotted field.
#[must_use]
pub fn extreme_pin_plan(overlay: &OverlayMesh) -> Vec<PinSpec> {
    if !overlay.field_available {
        return Vec::new();
    }
    let q = overlay.quantity;
    let text_of = |v: f32| fmt_quantity(q, overlay.frame.is_mode, v);
    let finite = |s: &&FieldSample| s.value.is_finite() && s.pos_mm.iter().all(|c| c.is_finite());
    let max = overlay.max_sample.as_ref().filter(finite);
    let min = overlay.min_sample.as_ref().filter(finite);
    let mut out = Vec::new();
    if critical_at_min(q) {
        if let Some(s) = min {
            let label = match q {
                ResultQuantity::SafetyFactor => "MIN SF",
                ResultQuantity::FatigueSf => "MIN DESIGN SF",
                _ => "MIN",
            };
            out.push(PinSpec { sample: *s, text: format!("{label} {}", text_of(s.value)), low_end: true, primary: true });
        }
        return out;
    }
    if let Some(s) = max {
        out.push(PinSpec { sample: *s, text: format!("MAX {}", text_of(s.value)), low_end: false, primary: true });
    }
    if let Some(lo) = min {
        let distinct = max.is_none_or(|hi| {
            let span = hi.value - lo.value;
            let size = hi.value.abs().max(lo.value.abs());
            hi.vertex != lo.vertex && span > 1e-3 * size && span > f32::EPSILON
        });
        if distinct {
            out.push(PinSpec { sample: *lo, text: format!("MIN {}", text_of(lo.value)), low_end: true, primary: max.is_none() });
        }
    }
    out
}

/// Paint `overlay`'s min/max pins ([`extreme_pin_plan`]), keeping the pills apart on screen; each
/// is edged in its end of `palette`, the subtle one smaller and muted.
pub fn paint_extreme_pins(painter: &Painter, overlay: &OverlayMesh, palette: ScalarPalette, project: &ProjectFn<'_>) {
    let t = Tokens::get();
    let (low_col, high_col) = (solidcraft_theme::srgb(palette_rgb(palette, 0.0)), solidcraft_theme::srgb(palette_rgb(palette, 1.0)));
    let clip = painter.clip_rect();
    let mut placed: Vec<Rect> = Vec::new();
    for pin in extreme_pin_plan(overlay) {
        let Some(p) = project(pin.sample.pos_mm).filter(|p| clip.contains(*p)) else { continue };
        let accent = if pin.low_end { low_col } else { high_col };
        let mut offset = if pin.primary { vec2(22.0, -26.0) } else { vec2(-20.0, 24.0) };
        let (mut rect, mut galley) = callout_rect(painter, p, offset, &pin.text);
        let mut tries = 0;
        while placed.iter().any(|r| rect.expand(2.0).intersects(*r)) && tries < 6 {
            offset.y += rect.height() + 4.0;
            (rect, galley) = callout_rect(painter, p, offset, &pin.text);
            tries += 1;
        }
        if pin.primary {
            paint_callout(painter, p, offset, rect, galley, accent);
        } else {
            // The subtle tag: a thin muted leader, a small dot and a pill in dim text.
            painter.line_segment([p, p + offset], Stroke::new(1.0, accent.gamma_multiply(0.7)));
            painter.circle_filled(p, 3.0, accent);
            painter.rect_filled(rect, f32::from(t.radius_sm), t.overlay.gamma_multiply(0.85));
            painter.rect_stroke(rect, f32::from(t.radius_sm), Stroke::new(1.0, accent.gamma_multiply(0.6)), egui::StrokeKind::Inside);
            let dim = painter.layout_no_wrap(pin.text.clone(), FontId::proportional(t.font_small), t.text_dim);
            drop(galley);
            painter.galley(rect.min + vec2(t.space_6, t.space_3), dim, t.text_dim);
        }
        placed.push(rect);
    }
}

/// What the viewport colour bar shows.
#[derive(Clone, Copy, Debug)]
pub struct LegendSpec<'a> {
    pub overlay: &'a OverlayMesh,
    pub scale: &'a ResolvedScale,
    pub palette: ScalarPalette,
    /// The shader's band count (0: smooth).
    pub bands: u32,
    /// Keep the qualification visible even with the panel closed.
    pub diagnostic: bool,
}

/// Width of the viewport colour bar's card.
pub const LEGEND_WIDTH: f32 = 116.0;
/// Height of the viewport colour bar's card.
pub const LEGEND_HEIGHT: f32 = 198.0;
/// Gap between the card and the viewport edges.
const LEGEND_GAP: f32 = 16.0;
/// Room left under the card for the viewport's bottom toolbar.
const LEGEND_BOTTOM: f32 = 52.0;
/// Colour steps of the bar.
const LEGEND_STEPS: usize = 32;

/// The colour bar card's rectangle in the bottom-left of `viewport`, staying clear of `panel_left`
/// (the open panel's left edge); `None` when the viewport is too small for it.
#[must_use]
pub fn legend_rect(viewport: Rect, panel_left: Option<f32>) -> Option<Rect> {
    let right_edge = panel_left.map_or(viewport.right(), |x| x.min(viewport.right()));
    let left = viewport.left() + LEGEND_GAP;
    let bottom = viewport.bottom() - LEGEND_BOTTOM;
    let rect = Rect::from_min_max(Pos2::new(left, bottom - LEGEND_HEIGHT), Pos2::new(left + LEGEND_WIDTH, bottom));
    let fits = rect.right() <= right_edge - LEGEND_GAP && rect.top() >= viewport.top() + LEGEND_GAP;
    (fits && rect.is_finite()).then_some(rect)
}

/// The five tick values of the bar, top (the scale's high end) to bottom.
#[must_use]
pub fn legend_ticks(scale: &ResolvedScale) -> [f32; 5] {
    [1.0, 0.75, 0.5, 0.25, 0.0].map(|f| scale.low + f * (scale.high - scale.low))
}

/// Draw the viewport colour bar: a translucent card at the bottom right of the canvas with the
/// quantity, its unit, the palette as drawn on the part (top is the scale's high end), the
/// over-scale and iso-clip swatches, five ticks and the scale's status tags. Returns the card's
/// rectangle, or `None` when the viewport is too small.
pub fn draw_viewport_legend(painter: &Painter, viewport: Rect, panel_left: Option<f32>, spec: &LegendSpec<'_>) -> Option<Rect> {
    let card = legend_rect(viewport, panel_left)?;
    let t = Tokens::get();
    let painter = painter.with_clip_rect(card.intersect(painter.clip_rect()));
    painter.rect_filled(card, f32::from(t.radius_sm), t.overlay.gamma_multiply(0.9));
    painter.rect_stroke(card, f32::from(t.radius_sm), Stroke::new(1.0, t.border), egui::StrokeKind::Inside);

    let pad = 8.0;
    let small = FontId::proportional(t.font_small);
    let mut y = card.top() + pad;
    let title = painter.layout_no_wrap(spec.overlay.quantity_label().to_owned(), small.clone(), t.text);
    let title_h = title.size().y;
    painter.galley(Pos2::new(card.left() + pad, y), title, t.text);
    y += title_h;
    let unit = spec.overlay.unit();
    let unit_text = if unit.is_empty() && spec.overlay.quantity == ResultQuantity::SafetyFactor { "yield / σvm" } else { unit };
    let unit_g = painter.layout_no_wrap(unit_text.to_owned(), small.clone(), t.text_dim);
    let unit_h = unit_g.size().y.max(12.0);
    painter.galley(Pos2::new(card.left() + pad, y), unit_g, t.text_dim);
    y += unit_h + 4.0;

    if spec.diagnostic {
        let note = solidcraft_ui_text_macros::tr!("ui.fx_fea.diagnostic");
        let text = painter.layout_no_wrap(note.to_owned(), small.clone(), t.warning);
        y += text.size().y;
        painter.galley(Pos2::new(card.left() + pad, y - text.size().y), text, t.warning);
    }
    let swatch_h = 8.0;
    let tags = spec.scale.tags();
    let tag_h = if tags.is_empty() { 0.0 } else { 14.0 };
    let bar_w = 14.0;
    let bar_left = card.right() - pad - bar_w;
    let bar_top = y + swatch_h + 3.0;
    let bar_bottom = card.bottom() - pad - tag_h - swatch_h - 3.0;
    if bar_bottom - bar_top < 40.0 {
        return Some(card);
    }
    let step = (bar_bottom - bar_top) / LEGEND_STEPS as f32;
    for i in 0..LEGEND_STEPS {
        let tv = 1.0 - (i as f32 + 0.5) / LEGEND_STEPS as f32;
        let r = Rect::from_min_size(Pos2::new(bar_left, bar_top + step * i as f32), vec2(bar_w, step + 0.5));
        painter.rect_filled(r, 0.0, solidcraft_theme::srgb(banded_rgb(spec.palette, tv, spec.bands)));
    }
    let bar = Rect::from_min_max(Pos2::new(bar_left, bar_top), Pos2::new(bar_left + bar_w, bar_bottom));
    painter.rect_stroke(bar, 0.0, Stroke::new(1.0, t.border), egui::StrokeKind::Outside);

    // The safety factor fails at its low end, so its highlight sits under the bar.
    let sf = spec.palette == ScalarPalette::SafetyFactor;
    let above = Rect::from_min_size(Pos2::new(bar_left, bar_top - swatch_h - 3.0), vec2(bar_w, swatch_h));
    let below = Rect::from_min_size(Pos2::new(bar_left, bar_bottom + 3.0), vec2(bar_w, swatch_h));
    let (over_at, clip_at) = if sf { (below, above) } else { (above, below) };
    if spec.scale.over_highlight {
        painter.rect_filled(over_at, 0.0, solidcraft_theme::srgb(OVER_HIGHLIGHT_RGB));
    }
    if spec.scale.iso_clip {
        painter.rect_filled(clip_at, 0.0, solidcraft_theme::srgb(ISO_CLIP_RGB));
    }

    for (k, v) in legend_ticks(spec.scale).iter().enumerate() {
        let ty = bar_top + (bar_bottom - bar_top) * k as f32 * 0.25;
        painter.line_segment([Pos2::new(bar_left - 3.0, ty), Pos2::new(bar_left, ty)], Stroke::new(1.0, t.text_dim));
        painter.text(Pos2::new(bar_left - 6.0, ty), egui::Align2::RIGHT_CENTER, fmt_value(*v), small.clone(), t.text);
    }

    if !tags.is_empty() {
        let text = tags.join(" · ");
        painter.text(Pos2::new(card.left() + pad, card.bottom() - pad), egui::Align2::LEFT_BOTTOM, text, small, t.warning);
    }
    Some(card)
}

/// Paint the probe crosshair and its value pill.
pub fn paint_probe(painter: &Painter, overlay: &OverlayMesh, hit: &ProbeHit, project: &ProjectFn<'_>) {
    let t = Tokens::get();
    let Some(pos) = overlay.positions_mm.get(hit.vertex as usize).copied().and_then(project) else { return };
    if !painter.clip_rect().contains(pos) {
        return;
    }
    let accent = t.accent;
    let arm = 9.0;
    for d in [vec2(arm, 0.0), vec2(0.0, arm)] {
        painter.line_segment([pos - d, pos + d], Stroke::new(3.0, t.overlay));
        painter.line_segment([pos - d, pos + d], Stroke::new(1.5, accent));
    }
    painter.circle_stroke(pos, 5.5, Stroke::new(1.5, accent));
    let offset = vec2(24.0, 22.0);
    let label = format!("PROBE {}", fmt_quantity(hit.quantity, overlay.frame.is_mode, hit.value));
    let (rect, galley) = callout_rect(painter, pos, offset, &label);
    paint_callout(painter, pos, offset, rect, galley, accent);
}

/// Samples a path plot takes along the line from point A to point B (both ends included).
pub const PATH_SAMPLE_COUNT: usize = 32;

/// One sample of the path plot: how far along A → B it is, the plotted value there (display
/// units) and the surface node it was read at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathSample {
    /// Distance from A along the straight line A → B (display mm).
    pub dist_mm: f32,
    pub value: f32,
    /// Deformed position of the node read (display mm).
    pub pos_mm: [f32; 3],
    /// The surface node read.
    pub vertex: u32,
}

/// The plotted value at every overlay node: the conservative pick of the triangle corners that
/// meet there (minimum for safety/life fields, maximum for stress/displacement), or `NaN` at a
/// node with no triangles or any withheld (`NaN`) incident corner.
#[must_use]
pub fn vertex_values(overlay: &OverlayMesh) -> Vec<f32> {
    let mut out = vec![f32::NAN; overlay.positions_mm.len()];
    let mut missing = vec![false; overlay.positions_mm.len()];
    let pick = if critical_at_min(overlay.quantity) { f32::min } else { f32::max };
    for (tri, vals) in overlay.tri_indices.iter().zip(&overlay.tri_values) {
        for (&i, &v) in tri.iter().zip(vals) {
            let idx = i as usize;
            if v.is_finite() {
                if let Some(slot) = out.get_mut(idx) {
                    *slot = pick(*slot, v);
                }
            } else if let Some(flag) = missing.get_mut(idx) {
                *flag = true;
            }
        }
    }
    for (slot, is_missing) in out.iter_mut().zip(missing) {
        if is_missing {
            *slot = f32::NAN;
        }
    }
    out
}

/// The overlay node nearest `q` (squared distance; prefers `preferred` path endpoints on a tie,
/// withholds ambiguous non-endpoint coincident seam nodes when one is `NaN`, else lowest index).
fn nearest_node(points: &[[f32; 3]], values: &[f32], q: [f32; 3], preferred: [u32; 2]) -> Option<u32> {
    let mut best: Option<(u32, f32)> = None;
    for (i, p) in points.iter().enumerate() {
        let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
        let d2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        if !d2.is_finite() {
            continue;
        }
        let idx = u32::try_from(i).ok()?;
        let better = match best {
            None => true,
            Some((_, b)) if d2 < b => true,
            Some((bi, b)) if d2 == b => {
                if preferred.contains(&idx) && !preferred.contains(&bi) {
                    true
                } else if preferred.contains(&bi) {
                    false
                } else {
                    let coincident = points.get(bi as usize).is_some_and(|bp| bp == p);
                    let cur_nan = values.get(i).is_some_and(|v| !v.is_finite());
                    let best_finite = values.get(bi as usize).is_some_and(|v| v.is_finite());
                    coincident && cur_nan && best_finite
                }
            }
            _ => false,
        };
        if better {
            best = Some((idx, d2));
        }
    }
    best.map(|(i, _)| i)
}

/// [`PATH_SAMPLE_COUNT`] evenly spaced samples of the plotted field along the straight line from
/// node `a` to node `b` of `overlay`: each reads the node nearest its point on the line (the ends
/// read `a` and `b` themselves), at distance `s · |B − A|`. Empty when the field is not in the
/// results or a node is out of range; samples at a node without a value are left out.
#[must_use]
pub fn sample_path(overlay: &OverlayMesh, a: u32, b: u32) -> Vec<PathSample> {
    let (Some(&pa), Some(&pb)) = (overlay.positions_mm.get(a as usize), overlay.positions_mm.get(b as usize)) else { return Vec::new() };
    if !overlay.field_available {
        return Vec::new();
    }
    let values = vertex_values(overlay);
    let len_mm = magnitude3([pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]]);
    let last = PATH_SAMPLE_COUNT - 1;
    (0..PATH_SAMPLE_COUNT)
        .filter_map(|i| {
            let s = i as f32 / last as f32;
            let vertex = match i {
                0 => a,
                _ if i == last => b,
                _ => nearest_node(&overlay.positions_mm, &values, lerp3(pa, pb, s), [a, b])?,
            };
            let value = values.get(vertex as usize).copied().filter(|v| v.is_finite())?;
            let pos_mm = *overlay.positions_mm.get(vertex as usize)?;
            Some(PathSample { dist_mm: s * len_mm, value, pos_mm, vertex })
        })
        .collect()
}

/// Paint the path line from A to B with its end dots and `A` / `B` tags (on top of the model,
/// so it always reads); only A while B is still to be picked.
pub fn paint_path(painter: &Painter, overlay: &OverlayMesh, a: Option<u32>, b: Option<u32>, project: &ProjectFn<'_>) {
    let t = Tokens::get();
    let at = |v: Option<u32>| v.and_then(|v| overlay.positions_mm.get(v as usize).copied()).and_then(project);
    let (pa, pb) = (at(a), at(b));
    let accent = t.accent;
    if let (Some(pa), Some(pb)) = (pa, pb) {
        painter.line_segment([pa, pb], Stroke::new(4.0, t.overlay));
        painter.line_segment([pa, pb], Stroke::new(2.0, accent));
    }
    let clip = painter.clip_rect();
    for (pos, text, offset) in [(pa, "A", vec2(-16.0, -20.0)), (pb, "B", vec2(16.0, -20.0))] {
        let Some(pos) = pos.filter(|p| clip.contains(*p)) else { continue };
        let (rect, galley) = callout_rect(painter, pos, offset, text);
        paint_callout(painter, pos, offset, rect, galley, accent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_viewport_legend_sits_left_of_the_panel_above_the_toolbar() {
        let viewport = Rect::from_min_max(pos2(0.0, 0.0), pos2(1200.0, 800.0));
        let open = legend_rect(viewport, Some(880.0)).unwrap();
        assert_eq!((open.left(), open.bottom()), (16.0, 748.0));
        assert_eq!((open.width(), open.height()), (LEGEND_WIDTH, LEGEND_HEIGHT));
        let closed = legend_rect(viewport, None).unwrap();
        assert_eq!(closed.left(), 16.0);
        assert!(legend_rect(viewport, Some(100.0)).is_none(), "blocked by panel");
        assert!(legend_rect(Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0)), None).is_none(), "too small");
        let scale = ResolvedScale { low: 0.0, high: 200.0, over_highlight: true, iso_clip: false, mode: crate::overlay::ScaleMode::YieldCap };
        assert_eq!(legend_ticks(&scale), [200.0, 150.0, 100.0, 50.0, 0.0]);

        // It paints into a frame without panicking and reports where it is.
        let st = armed_state(&solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("P")), "study-1", "Bar");
        let overlay = st.cached_overlay.clone().unwrap();
        let ctx = egui::Context::default();
        let mut got = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let spec = LegendSpec { overlay: &overlay, scale: &scale, palette: ScalarPalette::Turbo, bands: 0, diagnostic: false };
            got = draw_viewport_legend(ui.painter(), viewport, Some(880.0), &spec);
        });
        out.textures_delta.clear();
        assert_eq!(got, Some(open));
    }
    use crate::overlay::build_overlay;
    use crate::tests_support::{armed_state, sample_completed_solve};
    use egui::pos2;

    #[test]
    fn minmax_pins_headline_the_critical_end_with_a_subtle_other_end() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("P"));
        let mut st = armed_state(&session, "study-1", "Bar");
        // Stress: MAX is the headline, MIN a subtle tag.
        st.set_quantity(ResultQuantity::VonMisesAvgMpa);
        let ov = st.cached_overlay.clone().unwrap();
        let vm = (*ov).clone();
        let plan = extreme_pin_plan(&ov);
        let max = ov.max_sample.unwrap();
        assert_eq!(plan.first().map(|p| (p.primary, p.low_end, p.sample.vertex)), Some((true, false, max.vertex)));
        assert_eq!(plan[0].text, format!("MAX {}", fmt_quantity(ResultQuantity::VonMisesAvgMpa, false, max.value)));
        assert!(plan[0].text.starts_with("MAX ") && plan[0].text.ends_with("MPa"), "{}", plan[0].text);
        if let Some(min) = plan.get(1) {
            assert!(!min.primary && min.low_end && min.text.starts_with("MIN "));
        }
        assert!(plan.len() <= 2);

        // A safety factor pins only its minimum, as `MIN SF`.
        st.yield_pa = Some(250e6);
        st.set_quantity(ResultQuantity::SafetyFactor);
        let ov = st.cached_overlay.clone().unwrap();
        if ov.field_available {
            let plan = extreme_pin_plan(&ov);
            assert_eq!(plan.len(), 1);
            assert!(plan[0].primary && plan[0].low_end && plan[0].text.starts_with("MIN SF "), "{}", plan[0].text);
            assert_eq!(plan[0].sample.vertex, ov.min_sample.unwrap().vertex);
        }

        // Same place or the same value: no subtle tag; no field: no pins.
        let mut flat = vm.clone();
        flat.min_sample = flat.max_sample;
        assert_eq!(extreme_pin_plan(&flat).len(), 1);
        flat.field_available = false;
        assert!(extreme_pin_plan(&flat).is_empty());
        let mut nan = vm.clone();
        if let Some(s) = nan.max_sample.as_mut() {
            s.value = f32::NAN;
        }
        let nan_plan = extreme_pin_plan(&nan);
        assert!(nan_plan.iter().all(|p| p.text.starts_with("MIN ") && p.primary), "a NaN maximum is never pinned: {nan_plan:?}");
        assert!(critical_at_min(ResultQuantity::FatigueSf) && critical_at_min(ResultQuantity::FatigueLogLife));
        assert!(!critical_at_min(ResultQuantity::Velocity) && !critical_at_min(ResultQuantity::TemperatureC));

        // Painting never panics, with pins on and off screen.
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ov = st.cached_overlay.clone().unwrap();
            paint_extreme_pins(ui.painter(), &ov, ScalarPalette::Turbo, &|p: [f32; 3]| Some(pos2(100.0 + p[0], 100.0 + p[1])));
            paint_extreme_pins(ui.painter(), &flat, ScalarPalette::Turbo, &|_| None);
        });
        out.textures_delta.clear();
    }

    fn ortho(p: [f32; 3]) -> Option<Pos2> {
        Some(pos2(p[0] * 2.0 + 50.0, 400.0 - p[1] * 2.0))
    }

    #[test]
    fn probe_at_projected_max_returns_exact_legend_max() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Part"));
        for q in [ResultQuantity::VonMisesAvgMpa, ResultQuantity::VonMisesUnavgMpa, ResultQuantity::DisplacementMagMm] {
            let mut st = armed_state(&session, "study-1", "Bar");
            st.quantity = q;
            st.rebuild_overlay();
            let ov = st.cached_overlay.clone().unwrap();
            let max_pos = ov.max_pos_mm().unwrap();
            let hit = probe_at_screen_pos(&st, ortho(max_pos).unwrap(), &ortho).unwrap();
            assert_eq!(hit.value, ov.field_max, "{q:?}: probing the MAX pin must read the legend maximum exactly");
            assert_eq!(hit.vertex, ov.max_sample.unwrap().vertex);
            let min_pos = ov.min_pos_mm().unwrap();
            if ortho(min_pos) != ortho(max_pos) {
                let hit = probe_at_screen_pos(&st, ortho(min_pos).unwrap(), &ortho).unwrap();
                assert_eq!(hit.value, ov.field_min, "{q:?}: probing the MIN pin reads the legend minimum");
            }
        }
    }

    #[test]
    fn probe_reads_every_field_and_safety_factor() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        st.yield_pa = Some(250e6);
        let ov = st.cached_overlay.clone().unwrap();
        // Vertex 1 at (100 mm, 0) is the loaded end.
        let p = ov.positions_mm[1];
        let hit = probe_at_screen_pos(&st, ortho(p).unwrap() + vec2(3.0, -2.0), &ortho).unwrap();
        assert_eq!(hit.vertex, 1);
        let r = &hit.readout;
        let vm = r.von_mises_avg_mpa.unwrap();
        assert!(vm > 0.0);
        assert!(r.von_mises_unavg_mpa.is_some() && r.principal_max_mpa.is_some() && r.principal_min_mpa.is_some());
        let d = r.disp_mm.unwrap();
        assert!((d[0] - 5e-3).abs() < 1e-7);
        assert!((r.disp_mag_mm.unwrap() - 5e-3).abs() < 1e-7);
        assert!((r.safety_factor.unwrap() - 250.0 / vm).abs() < 1e-3);

        // Far away from every node: no hit.
        assert!(probe_at_screen_pos(&st, pos2(-500.0, -500.0), &ortho).is_none());
        // Nothing projects: no hit, no panic.
        assert!(probe_at_screen_pos(&st, pos2(50.0, 400.0), &|_| None).is_none());
    }

    #[test]
    fn path_sampling_handles_missing_fields_bad_nodes_and_hidden_nodes() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        let ov = st.cached_overlay.clone().unwrap();
        assert!(sample_path(&ov, 0, 99).is_empty(), "a node out of range samples nothing");
        let s = sample_path(&ov, 2, 3);
        assert_eq!(s.len(), PATH_SAMPLE_COUNT);
        assert_eq!((s[0].pos_mm, s[31].pos_mm), (ov.positions_mm[2], ov.positions_mm[3]));
        let mut missing = (*ov).clone();
        missing.field_available = false;
        assert!(sample_path(&missing, 0, 1).is_empty(), "no field, no plot");
        let v = vertex_values(&ov);
        assert_eq!(v.len(), ov.positions_mm.len());
        assert!(v.iter().all(|x| x.is_finite()));

        // A node the section plane cuts away cannot be probed or picked.
        let far = ov.positions_mm[1];
        assert_eq!(probe_at_screen_pos(&st, ortho(far).unwrap(), &ortho).map(|h| h.vertex), Some(1));
        st.section = crate::overlay::SectionCut { axis: crate::overlay::SectionAxis::X, fraction: 0.5, flip: false };
        assert_ne!(probe_at_screen_pos(&st, ortho(far).unwrap(), &ortho).map(|h| h.vertex), Some(1));

        // The path paints without panicking, with only A, both ends, or ends that do not project.
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_path(ui.painter(), &ov, Some(0), None, &ortho);
            paint_path(ui.painter(), &ov, Some(0), Some(1), &ortho);
            paint_path(ui.painter(), &ov, Some(0), Some(1), &|_| None);
            paint_path(ui.painter(), &ov, Some(77), Some(78), &ortho);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn value_formatting_is_compact() {
        assert_eq!(fmt_value(115.27), "115.3");
        assert_eq!(fmt_value(0.0123), "0.012");
        assert_eq!(fmt_value(0.0), "0");
        assert_eq!(fmt_value(f32::NAN), "—");
        assert_eq!(fmt_value(2.5), "2.50");
        let sf = sample_completed_solve("s", "B").surface_field.unwrap();
        let ov = build_overlay(vec!["B".into()], &sf, ResultQuantity::VonMisesAvgMpa, 0.0, None);
        assert!(ov.field_available);
    }

    #[test]
    fn thermal_values_format_with_their_units() {
        assert_eq!(fmt_temperature(42.0), "42.0 °C");
        assert_eq!(fmt_temperature(-40.04), "-40.0 °C");
        assert_eq!(fmt_temperature(f32::NAN), "—");
        assert_eq!(fmt_heat_flux(40_000.0), "40.0 kW/m²");
        assert_eq!(fmt_heat_flux(-40_000.0), "-40.0 kW/m²");
        assert_eq!(fmt_heat_flux(2.5e6), "2.5 MW/m²");
        assert_eq!(fmt_heat_flux(512.0), "512.0 W/m²");
        assert_eq!(fmt_heat_flux(f32::INFINITY), "—");
        assert_eq!(fmt_quantity(ResultQuantity::TemperatureC, false, 42.0), "42.0 °C");
        assert_eq!(fmt_quantity(ResultQuantity::HeatFluxWm2, false, 4e4), "40.0 kW/m²");
        assert_eq!(fmt_quantity(ResultQuantity::VonMisesAvgMpa, false, 115.27), "115.3 MPa");
        assert_eq!(fmt_quantity(ResultQuantity::DisplacementMagMm, true, 1.0), "1.00", "a mode shape has no unit");
        assert_eq!(fmt_quantity(ResultQuantity::DisplacementMagMm, false, f32::NAN), "—");
    }

    #[test]
    fn probe_and_pins_read_temperature_and_heat_flux() {
        use crate::tests_support::armed_thermal_state;
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Part"));

        // Pure thermal: the probe reads °C and W/m², and has no stress or safety factor.
        let mut st = armed_thermal_state(&session, "heat", "Bar", false);
        st.yield_pa = Some(250e6);
        let ov = st.cached_overlay.clone().unwrap();
        let max_pos = ov.max_pos_mm().unwrap();
        let hit = probe_at_screen_pos(&st, ortho(max_pos).unwrap(), &ortho).unwrap();
        assert_eq!((hit.quantity, hit.value), (ResultQuantity::TemperatureC, 90.0));
        assert_eq!(fmt_quantity(hit.quantity, ov.frame.is_mode, hit.value), "90.0 °C");
        assert_eq!(fmt_quantity(ov.quantity, ov.frame.is_mode, ov.field_min), "20.0 °C", "the MIN pin's text");
        let r = &hit.readout;
        assert_eq!((r.temperature_c, r.heat_flux_w_m2), (Some(90.0), Some(4e4)));
        assert!(r.von_mises_avg_mpa.is_none() && r.safety_factor.is_none() && r.disp_mm.is_none());

        // Heat flux pins read in kW/m².
        st.quantity = ResultQuantity::HeatFluxWm2;
        st.rebuild_overlay();
        let ov = st.cached_overlay.clone().unwrap();
        assert_eq!(fmt_quantity(ov.quantity, ov.frame.is_mode, ov.field_max), "40.0 kW/m²");
        let hit = probe_vertex(&st, 1, None).unwrap();
        assert_eq!(hit.value, 4e4);

        // Thermal stress: stress, displacement and the safety factor beside the temperatures.
        let mut st = armed_thermal_state(&session, "ts", "Bar", true);
        st.yield_pa = Some(250e6);
        let r = probe_vertex(&st, 1, None).unwrap().readout;
        assert!(r.von_mises_avg_mpa.is_some() && r.safety_factor.is_some() && r.disp_mm.is_some());
        assert_eq!((r.temperature_c, r.heat_flux_w_m2), (Some(90.0), Some(4e4)));
    }

    #[test]
    fn fatigue_life_reads_as_a_power_of_ten_with_its_cycles() {
        assert_eq!(fmt_log_life(6.0), "10^6.0 (1.0e6 cyc)");
        assert_eq!(fmt_log_life(4.25), "10^4.3 (2.0e4 cyc)");
        assert_eq!(fmt_log_life(5.04), "10^5.0 (1.0e5 cyc)");
        assert_eq!(fmt_log_life(3.7), "10^3.7 (5.0e3 cyc)");
        assert_eq!(fmt_log_life(-2.0), "10^0.0 (1.0e0 cyc)");
        // Not "infinite": the value alone does not say whether the material has an endurance limit.
        assert_eq!(fmt_log_life(8.99), "≥10⁹ cyc");
        assert_eq!(fmt_log_life(9.0), "≥10⁹ cyc");
        assert_eq!(fmt_log_life(f32::NAN), "—");
        assert_eq!(fmt_quantity(ResultQuantity::FatigueLogLife, false, 6.0), "10^6.0 (1.0e6 cyc)");
        assert_eq!(fmt_quantity(ResultQuantity::FatigueDamage, false, 0.5), "0.500");
        assert_eq!(fmt_quantity(ResultQuantity::FatigueSf, false, 2.0), "2.00");
    }

    #[test]
    fn mixed_material_probe_resolves_each_side_of_joint_and_withholds_unknown_or_ambiguous_nodes() {
        use fx_fea_types::{FIELD_VON_MISES_AVG, FieldLocation, NamedScalarField, SurfaceFrame};

        // Two-bar joint: SteelBar (verts 0..4, tris 0..2, face 0) and AlBar (verts 4..8, tris 2..4,
        // face 1), plus a shared-seam vertex 8 touched by both SteelBar (tri 4) and AlBar (tri 5).
        let positions_m = vec![
            [0.0, 0.0, 0.0],
            [0.05, 0.0, 0.0],
            [0.0, 0.01, 0.0],
            [0.05, 0.01, 0.0],
            [0.05, 0.0, 0.0],
            [0.10, 0.0, 0.0],
            [0.05, 0.01, 0.0],
            [0.10, 0.01, 0.0],
            [0.05, 0.005, 0.0],
        ];
        let tri_indices = vec![[0, 1, 2], [1, 3, 2], [4, 5, 6], [5, 7, 6], [1, 8, 3], [8, 5, 7]];
        let tri_face = vec![0, 0, 1, 1, 0, 1];
        let face_names = vec!["SteelBar::F1:+z".to_owned(), "AlBar::F2:+z".to_owned()];
        let vm = NamedScalarField {
            name: FIELD_VON_MISES_AVG.into(),
            unit: "Pa".into(),
            location: FieldLocation::Node,
            min_val: 100e6,
            max_val: 100e6,
            values: vec![100e6; positions_m.len()],
        };
        let sf = WireSurfaceField {
            positions_m,
            tri_indices,
            tri_face,
            face_names,
            element_edges: Vec::new(),
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vec![[0.0; 3]; 9],
                max_displacement_m: 0.0,
                fields: vec![vm],
                value: None,
                sample_index: None,
            }],
        };

        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Joint"));
        let mut st = armed_state(&session, "joint", "SteelBar");
        if let Some(res) = st.last_result.as_mut().map(std::sync::Arc::make_mut) {
            res.bodies = vec!["SteelBar".into(), "AlBar".into()];
            res.surface_field = Some(sf);
        }
        // Even if st.yield_pa holds a study-level steel yield, multi-body probing must resolve per
        // owning solved face from body_yields.
        st.yield_pa = Some(250e6);
        st.body_yields = BodyYields { by_body: vec![("SteelBar".into(), 250.0), ("AlBar".into(), 50.0)], fallback_mpa: None };
        st.quantity = ResultQuantity::VonMisesAvgMpa;
        st.rebuild_overlay();

        let steel = probe_vertex(&st, 0, None).unwrap();
        assert_eq!(steel.readout.body.as_deref(), Some("SteelBar"));
        assert!((steel.readout.safety_factor.unwrap() - 2.5).abs() < 1e-4, "SteelBar: 250 / 100 = 2.5");

        let al = probe_vertex(&st, 4, None).unwrap();
        assert_eq!(al.readout.body.as_deref(), Some("AlBar"));
        assert!((al.readout.safety_factor.unwrap() - 0.5).abs() < 1e-4, "AlBar: 50 / 100 = 0.5");

        // Shared seam vertex 8 touches both SteelBar and AlBar: unhinted probe withholds; hinted
        // corner resolves the hinted triangle's body.
        let seam = probe_vertex(&st, 8, None).unwrap();
        assert_eq!(seam.readout.body, None);
        assert_eq!(seam.readout.safety_factor, None, "ambiguous multi-body vertex must withhold safety factor");
        let seam_al = probe_vertex(&st, 8, Some((5, 0))).unwrap();
        assert_eq!(seam_al.readout.body.as_deref(), Some("AlBar"));
        assert!((seam_al.readout.safety_factor.unwrap() - 0.5).abs() < 1e-4);

        // In SafetyFactor view, probing the ambiguous vertex withholds both readout and hit.value.
        st.set_quantity(ResultQuantity::SafetyFactor);
        let seam_sf = probe_vertex(&st, 8, None).unwrap();
        assert!(seam_sf.value.is_nan() && seam_sf.readout.safety_factor.is_none());
        let al_sf = probe_vertex(&st, 4, None).unwrap();
        assert!((al_sf.value - 0.5).abs() < 1e-4 && (al_sf.readout.safety_factor.unwrap() - 0.5).abs() < 1e-4);

        // Second body with no yield strength (0.0): SteelBar stays valid, AlBar is withheld on
        // both readout and plotted safety factor, and path sampling omits unknown-yield nodes.
        st.body_yields = BodyYields { by_body: vec![("SteelBar".into(), 250.0), ("AlBar".into(), 0.0)], fallback_mpa: None };
        st.rebuild_overlay();
        let steel_partial = probe_vertex(&st, 0, None).unwrap();
        assert!((steel_partial.value - 2.5).abs() < 1e-4 && (steel_partial.readout.safety_factor.unwrap() - 2.5).abs() < 1e-4);
        let missing_sf = probe_vertex(&st, 4, None).unwrap();
        assert_eq!(missing_sf.readout.body.as_deref(), Some("AlBar"));
        assert!(missing_sf.value.is_nan(), "missing-yield body must not fabricate SF_CAP: {}", missing_sf.value);
        assert_eq!(missing_sf.readout.safety_factor, None);
        let ov = st.cached_overlay.as_ref().unwrap();
        let vv = vertex_values(ov);
        assert!(vv[0].is_finite() && vv[4].is_nan() && vv[8].is_nan(), "vertex_values withholds unknown and seam-adjacent nodes");
        assert!(sample_path(ov, 4, 5).is_empty(), "path across unknown-yield body yields no fabricated samples");

        // Multi-body result with empty body_yields must never fall back to st.yield_pa.
        st.body_yields = BodyYields::default();
        st.set_quantity(ResultQuantity::VonMisesAvgMpa);
        assert_eq!(probe_vertex(&st, 0, None).unwrap().readout.safety_factor, None);
    }

    #[test]
    fn fatigue_safety_factor_pin_labels_design_life_distinct_from_static_sf() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Part"));
        let mut st = armed_state(&session, "study-1", "Bar");
        if let Some(res) = st.last_result.as_mut().map(std::sync::Arc::make_mut)
            && let Some(sf) = res.surface_field.as_mut()
            && let Some(frame) = sf.frames.first_mut()
        {
            frame.fields.push(fx_fea_types::NamedScalarField {
                name: fx_fea_types::FIELD_FATIGUE_SF.to_owned(),
                unit: String::new(),
                location: fx_fea_types::FieldLocation::Node,
                min_val: 1.25,
                max_val: 4.0,
                values: vec![1.25, 2.5, 3.0, 4.0],
            });
        }
        st.set_quantity(ResultQuantity::FatigueSf);
        let ov = st.cached_overlay.as_ref().unwrap();
        let plan = extreme_pin_plan(ov);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].text, "MIN DESIGN SF 1.25");
        assert!(plan[0].low_end && plan[0].primary);
    }
}
