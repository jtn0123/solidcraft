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
    BodyYields, FieldSample, FrameSel, INFINITE_LOG_LIFE, ISO_CLIP_RGB, OVER_HIGHLIGHT_RGB, OverlayMesh, ResolvedScale, ResultQuantity, SectionCut,
    banded_rgb, corner_value, frame_displacements, lerp3, magnitude3, palette_rgb, section_plane,
};

/// Pick radius of the probe, in screen points.
pub const PROBE_RADIUS_PX: f32 = 20.0;
const PRIMARY_PIN_RADIUS: f32 = 4.0;
const SECONDARY_PIN_RADIUS: f32 = 3.0;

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
    /// The selected corner of a per-corner field, or an explicit caller-supplied corner.
    pub corner: Option<(u32, u8)>,
    /// A marker selects a corner only for its own field. A manually specified corner
    /// (`None` here) identifies the actual face for every quantity.
    marker_quantity: Option<ResultQuantity>,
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

/// An old pin can refer to a different vertex after the mesh changes.
fn corner_matches(tris: &[[u32; 3]], v: u32, (ti, c): (u32, u8)) -> bool {
    tris.get(ti as usize).and_then(|t| t.get(usize::from(c))) == Some(&v)
}

/// Read the picked corner or the critical incident value. Contact pressure belongs to a
/// particular side of a contact pair, so a node alone can only report a unanimous pressure.
fn value_at(sf: &WireSurfaceField, frame: FrameSel, quantity: ResultQuantity, corners: &[(usize, usize)], hint: Option<(u32, u8)>) -> Option<f32> {
    let tri_of = |ti: usize| sf.tri_indices.get(ti).copied();
    if let Some((ti, c)) = hint {
        return corner_value(sf, frame, quantity, ti as usize, tri_of(ti as usize)?, usize::from(c));
    }
    let mut values = corners.iter().map(|&(ti, c)| corner_value(sf, frame, quantity, ti, tri_of(ti)?, c));
    if quantity == ResultQuantity::ContactPressure {
        let first = values.next()??;
        return values.all(|p| p == Some(first)).then_some(first);
    }
    values.flatten().reduce(if critical_at_min(quantity) { f32::min } else { f32::max })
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
    readout_for_pick(sf, frame, v, hint, None, yields)
}

fn readout_for_pick(
    sf: &WireSurfaceField,
    frame: FrameSel,
    v: u32,
    hint: Option<(u32, u8)>,
    marker_quantity: Option<ResultQuantity>,
    yields: &BodyYields,
) -> ProbeReadout {
    let corners = incident_corners(&sf.tri_indices, v);
    let hint = hint.filter(|&h| corner_matches(&sf.tri_indices, v, h));
    let hint_for = |q| hint.filter(|_| marker_quantity.is_none_or(|picked| picked == q));
    let at = |q: ResultQuantity| value_at(sf, frame, q, &corners, hint_for(q));
    let von_mises_avg_mpa = at(ResultQuantity::VonMisesAvgMpa);
    let k = ResultQuantity::DisplacementXMm.scale_for(frame.is_mode);
    let disp_mm = frame_displacements(sf, frame.idx).get(v as usize).map(|u| [u[0] * k, u[1] * k, u[2] * k]);
    let yield_mpa = probe_yield_mpa(sf, v, hint_for(ResultQuantity::SafetyFactor), yields);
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

/// Probe a vertex or an explicitly selected corner, which also identifies a contact side.
#[must_use]
pub fn probe_vertex(st: &State, vertex: u32, corner: Option<(u32, u8)>) -> Option<ProbeHit> {
    probe_for_pick(st, vertex, corner, None)
}

/// A new frame, material or plot does not change which field's marker was originally picked.
pub(crate) fn refresh_probe(st: &mut State) {
    st.probe = st.probe.as_ref().and_then(|p| probe_for_pick(st, p.vertex, p.corner, p.marker_quantity));
}

fn probe_for_pick(st: &State, vertex: u32, corner: Option<(u32, u8)>, marker_quantity: Option<ResultQuantity>) -> Option<ProbeHit> {
    let overlay = st.cached_overlay.as_ref()?;
    let sf = st.last_result.as_ref()?.surface_field.as_ref()?;
    sf.frame(overlay.frame.idx)?;
    if vertex as usize >= overlay.positions_mm.len() {
        return None;
    }
    let corner = corner.filter(|&h| corner_matches(&overlay.tri_indices, vertex, h) && corner_matches(&sf.tri_indices, vertex, h));
    let yields = effective_probe_yields(st);
    let mut readout = readout_for_pick(sf, overlay.frame, vertex, corner, marker_quantity, &yields);
    if !st.allows_strength_fields() {
        readout.safety_factor = None;
        readout.fatigue_log_life = None;
        readout.fatigue_damage = None;
        readout.fatigue_sf = None;
    }
    let selected = corner.filter(|_| marker_quantity.is_none_or(|picked| picked == overlay.quantity));
    let exact = selected.and_then(|(t, c)| overlay.tri_values.get(t as usize).and_then(|v| v.get(usize::from(c))).copied());
    let value = if !overlay.field_available {
        // A bare shape's triangle buffers contain zeroes solely for drawing.
        f32::NAN
    } else if overlay.quantity == ResultQuantity::ContactPressure {
        readout.contact_pressure_mpa.unwrap_or(f32::NAN)
    } else if overlay.quantity == ResultQuantity::SafetyFactor && probe_yield_mpa(sf, vertex, selected, &yields).is_none() {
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
                    .unwrap_or(f32::NAN)
            }
        }
    };
    Some(ProbeHit { vertex, corner, marker_quantity, quantity: overlay.quantity, value, readout })
}

/// Picks and callouts share the same cut on the deformed mesh. Cutting a pin away hides
/// its label without moving the global extreme or discarding the standing selection.
pub(crate) fn section_projection<'a>(
    overlay: &'a OverlayMesh,
    cut: SectionCut,
    project: &'a ProjectFn<'a>,
) -> impl Fn([f32; 3]) -> Option<Pos2> + 'a {
    let plane = section_plane(overlay, cut);
    move |p| if plane.is_none_or(|pl| pl.keeps(p)) { project(p) } else { None }
}

/// Probe the nearest overlay node within [`PROBE_RADIUS_PX`] of `screen_pos`. Clicking the
/// dot of a visible extreme pin selects its exact corner. Just being near that node cannot
/// distinguish which incident face the user meant. In a contact result equally near
/// projected nodes cannot establish a side of the contact without an explicit pin.
/// The viewport supplies a projection returning `None` outside its clip and behind cards.
#[must_use]
pub fn probe_at_screen_pos(st: &State, screen_pos: Pos2, project: &ProjectFn<'_>) -> Option<ProbeHit> {
    let overlay = st.cached_overlay.as_ref()?;
    let r2 = PROBE_RADIUS_PX * PROBE_RADIUS_PX;
    let project = section_projection(overlay, st.section, project);
    let mut best: Option<(u32, f32)> = None;
    let mut tied = false;
    for (i, p) in overlay.positions_mm.iter().enumerate() {
        let Some(q) = project(*p) else { continue };
        let d2 = (q - screen_pos).length_sq();
        if d2 <= r2 && best.is_none_or(|(_, b)| d2 < b) {
            best = Some((i as u32, d2));
            tied = false;
        } else if best.is_some_and(|(_, b)| d2 == b) {
            tied = true;
        }
    }
    let mut snap: Option<(FieldSample, f32)> = None;
    let mut tied_pins = false;
    if st.show_minmax_pins {
        for pin in extreme_pin_plan(overlay) {
            let s = pin.sample;
            let radius = if pin.primary { PRIMARY_PIN_RADIUS } else { SECONDARY_PIN_RADIUS };
            if let Some(q) = project(s.pos_mm) {
                let d2 = (q - screen_pos).length_sq();
                if d2 <= radius * radius && snap.is_none_or(|(_, b)| d2 < b) {
                    snap = Some((s, d2));
                    tied_pins = false;
                } else if d2 <= radius * radius && snap.is_some_and(|(_, b)| d2 == b) {
                    tied_pins = true;
                }
            }
        }
    }
    // Every plotted quantity includes pressure in its probe readout. A picked node
    // also follows frame changes. Avoid choosing the opposing body by storage order.
    let contact = (tied || tied_pins)
        && (overlay.quantity == ResultQuantity::ContactPressure
            || st
                .last_result
                .as_ref()
                .and_then(|result| result.surface_field.as_ref())
                .is_some_and(|field| field.frames.iter().any(|f| f.fields.iter().any(|v| v.name == fx_fea_types::FIELD_CONTACT_PRESSURE))));
    if tied_pins && contact {
        snap = None;
    }
    let at_pin = |s: FieldSample| {
        // The overlay records the first incident triangle even for a nodal extreme. Only an
        // actual corner field (or the per-face material used for safety) identifies a side.
        let q = overlay.quantity;
        let per_corner = q == ResultQuantity::SafetyFactor
            || st
                .last_result
                .as_ref()?
                .surface_field
                .as_ref()?
                .field(overlay.frame.idx, q.field_name())
                .is_some_and(|f| f.location == fx_fea_types::FieldLocation::TriangleCorner);
        probe_for_pick(st, s.vertex, per_corner.then_some((s.tri, s.corner)), Some(q))
    };
    match (snap, best) {
        (Some((s, sd)), Some((_, bd))) if sd <= bd + 0.25 => at_pin(s),
        (Some((s, _)), None) => at_pin(s),
        (_, Some(_)) if tied && contact => None,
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
    painter.circle_filled(anchor, PRIMARY_PIN_RADIUS, accent);
    painter.circle_stroke(anchor, PRIMARY_PIN_RADIUS, Stroke::new(1.0, t.overlay));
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
            painter.circle_filled(p, SECONDARY_PIN_RADIUS, accent);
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

/// Draw the viewport colour bar: a translucent card at the bottom left of the canvas with the
/// quantity, its unit, the palette as drawn on the part (top is the scale's high end), the
/// over-scale and iso-clip swatches, five ticks and the scale's status tags. Returns the card's
/// rectangle, or `None` when the viewport is too small.
pub fn draw_viewport_legend(painter: &Painter, viewport: Rect, panel_left: Option<f32>, spec: &LegendSpec<'_>) -> Option<Rect> {
    let card = legend_rect(viewport, panel_left)?;
    paint_legend_at(painter, card, spec);
    Some(card)
}

/// Paint the same rectangle that shields the model during hit testing.
pub(crate) fn paint_legend_at(painter: &Painter, card: Rect, spec: &LegendSpec<'_>) {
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
        let note = "Diagnostic";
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
        return;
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

/// The plotted value at every overlay node. Pick the minimum for safety/life fields and maximum
/// for stress/displacement. Withhold nodes with missing corners or conflicting contact pressures.
#[must_use]
pub fn vertex_values(overlay: &OverlayMesh) -> Vec<f32> {
    let mut out = vec![f32::NAN; overlay.positions_mm.len()];
    if !overlay.field_available {
        return out;
    }
    let mut missing = vec![false; overlay.positions_mm.len()];
    let pick = if critical_at_min(overlay.quantity) { f32::min } else { f32::max };
    let pressure = overlay.quantity == ResultQuantity::ContactPressure;
    for (ti, tri) in overlay.tri_indices.iter().enumerate() {
        let vals = overlay.tri_values.get(ti).unwrap_or(&[f32::NAN; 3]);
        for (&i, &v) in tri.iter().zip(vals) {
            let idx = i as usize;
            let (Some(slot), Some(flag)) = (out.get_mut(idx), missing.get_mut(idx)) else { continue };
            if !v.is_finite() || (pressure && slot.is_finite() && *slot != v) {
                *flag = true;
            } else {
                *slot = pick(*slot, v);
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

/// A path stores only vertex IDs, even when an endpoint was picked on a pin. Both ends must
/// therefore identify the same single face. Only a secondary face can have positive corner
/// pressure, but open nodes on that face still contribute their actual zero readings.
fn pressure_path_nodes(overlay: &OverlayMesh, a: u32, b: u32) -> Option<(Vec<f32>, Vec<usize>)> {
    let faces = &overlay.pressure_tri_face;
    if faces.len() != overlay.tri_indices.len() || faces.len() != overlay.tri_values.len() {
        return None;
    }
    let mut owner = None;
    for (tri, &face) in overlay.tri_indices.iter().zip(faces) {
        if tri.contains(&a) || tri.contains(&b) {
            if owner.is_some_and(|id| id != face) {
                return None;
            }
            owner = Some(face);
        }
    }
    let owner = owner?;
    let mut values = vec![f32::NAN; overlay.positions_mm.len()];
    let mut nodes = Vec::new();
    let mut loaded = false;
    for ((tri, pressures), &face) in overlay.tri_indices.iter().zip(&overlay.tri_values).zip(faces) {
        if face != owner {
            continue;
        }
        for (&vertex, &pressure) in tri.iter().zip(pressures) {
            let i = vertex as usize;
            let slot = values.get_mut(i)?;
            if !pressure.is_finite() || pressure < 0.0 || (slot.is_finite() && *slot != pressure) {
                return None;
            }
            if slot.is_nan() {
                nodes.push(i);
                *slot = pressure;
                loaded |= pressure > 0.0;
            }
        }
    }
    if !loaded || !values.get(a as usize)?.is_finite() || !values.get(b as usize)?.is_finite() {
        return None;
    }
    // Keep the usual lowest-index tie break, independent of triangle order.
    nodes.sort_unstable();
    Some((values, nodes))
}

/// Nearest eligible overlay node. A spatial sample cannot distinguish coincident nodes with
/// conflicting pressure even on the selected face.
fn nearest_node(overlay: &OverlayMesh, values: &[f32], q: [f32; 3], preferred: [u32; 2], candidates: impl Iterator<Item = usize>) -> Option<u32> {
    let points = &overlay.positions_mm;
    let mut best: Option<(u32, f32)> = None;
    let mut conflict = false;
    for i in candidates {
        let p = points.get(i)?;
        let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
        let d2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        if !d2.is_finite() {
            continue;
        }
        let idx = u32::try_from(i).ok()?;
        let better = match best {
            None => true,
            Some((_, b)) if d2 < b => {
                conflict = false;
                true
            }
            Some((bi, b)) if d2 == b => {
                let coincident = points.get(bi as usize) == Some(p);
                if overlay.quantity == ResultQuantity::ContactPressure && coincident && values.get(i) != values.get(bi as usize) {
                    conflict = true;
                }
                if preferred.contains(&idx) && !preferred.contains(&bi) {
                    true
                } else if preferred.contains(&bi) {
                    false
                } else {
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
    best.filter(|_| !conflict).map(|(i, _)| i)
}

/// [`PATH_SAMPLE_COUNT`] evenly spaced samples of the plotted field along the straight line from
/// node `a` to node `b` of `overlay`: each reads the node nearest its point on the line (the ends
/// read `a` and `b` themselves), at distance `s · |B − A|`. Empty when the field is not in the
/// results or a node is out of range. Contact pressure samples only the identified secondary
/// face and requires a complete path. Other quantities omit missing samples.
#[must_use]
pub fn sample_path(overlay: &OverlayMesh, a: u32, b: u32) -> Vec<PathSample> {
    let (Some(&pa), Some(&pb)) = (overlay.positions_mm.get(a as usize), overlay.positions_mm.get(b as usize)) else { return Vec::new() };
    if !overlay.field_available {
        return Vec::new();
    }
    let (values, face_nodes) = if overlay.quantity == ResultQuantity::ContactPressure {
        let Some((values, nodes)) = pressure_path_nodes(overlay, a, b) else { return Vec::new() };
        (values, Some(nodes))
    } else {
        (vertex_values(overlay), None)
    };
    let len_mm = magnitude3([pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]]);
    let last = PATH_SAMPLE_COUNT - 1;
    let samples = (0..PATH_SAMPLE_COUNT).map(|i| {
        let s = i as f32 / last as f32;
        let vertex = match i {
            0 => a,
            _ if i == last => b,
            _ => {
                let q = lerp3(pa, pb, s);
                match &face_nodes {
                    Some(nodes) => nearest_node(overlay, &values, q, [a, b], nodes.iter().copied())?,
                    None => nearest_node(overlay, &values, q, [a, b], 0..overlay.positions_mm.len())?,
                }
            }
        };
        let value = values.get(vertex as usize).copied().filter(|v| v.is_finite())?;
        let pos_mm = *overlay.positions_mm.get(vertex as usize)?;
        Some(PathSample { dist_mm: s * len_mm, value, pos_mm, vertex })
    });
    if overlay.quantity == ResultQuantity::ContactPressure {
        samples.collect::<Option<Vec<_>>>().unwrap_or_default()
    } else {
        samples.flatten().collect()
    }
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
    fn contact_pressure_tracks_the_picked_face_across_increments_and_rejects_stale_corners() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Joint"));
        let mut st = crate::tests_support::armed_nonlinear_state(&session, "joint", "Bar");
        // A legacy nodal result has one pressure on both sides of the shared edge.
        let sf = std::sync::Arc::make_mut(st.last_result.as_mut().unwrap()).surface_field.as_mut().unwrap();
        let field = sf.frames.last_mut().unwrap().fields.iter_mut().find(|f| f.name == fx_fea_types::FIELD_CONTACT_PRESSURE).unwrap();
        field.location = fx_fea_types::FieldLocation::Node;
        field.values = vec![0.0, 0.0, 30e6, 20e6];
        st.set_quantity(ResultQuantity::ContactPressure);
        let legacy = probe_vertex(&st, 2, None).unwrap();
        assert_eq!((legacy.value, legacy.readout.contact_pressure_mpa), (30.0, Some(30.0)));
        assert!(sample_path(st.cached_overlay.as_ref().unwrap(), 1, 2).is_empty(), "nodal maxima cannot establish a secondary face");

        // Vertex 1 belongs to corners (0, 1) and (1, 0). The first triangle is free in the
        // final frame and belongs to a different, lightly loaded pair in an earlier frame.
        let sf = std::sync::Arc::make_mut(st.last_result.as_mut().unwrap()).surface_field.as_mut().unwrap();
        for (frame, low, high) in [(1, 4e6, 22.5e6), (2, 0.0, 30e6)] {
            let p = sf.frames[frame].fields.iter_mut().find(|f| f.name == fx_fea_types::FIELD_CONTACT_PRESSURE).unwrap();
            p.location = fx_fea_types::FieldLocation::TriangleCorner;
            p.values = vec![low, low, low, high, 0.0, low];
        }
        st.rebuild_overlay();
        let free = probe_vertex(&st, 1, Some((0, 1))).unwrap();
        assert_eq!((free.value, free.readout.contact_pressure_mpa), (0.0, Some(0.0)));
        let peak = probe_vertex(&st, 1, Some((1, 0))).unwrap();
        assert_eq!((peak.value, peak.readout.contact_pressure_mpa), (30.0, Some(30.0)));
        for hint in [None, Some((1, 1)), Some((0, 3)), Some((99, 0))] {
            let hit = probe_vertex(&st, 1, hint).unwrap();
            assert!(hit.value.is_nan() && hit.readout.contact_pressure_mpa.is_none() && hit.corner.is_none());
            assert_eq!(fmt_quantity(hit.quantity, false, hit.value), "—");
        }
        let ov = st.cached_overlay.as_ref().unwrap();
        let at = ortho(ov.positions_mm[1]).unwrap();
        let pinned = probe_at_screen_pos(&st, at, &ortho).unwrap();
        assert_eq!((pinned.vertex, pinned.corner, pinned.quantity, pinned.value), (peak.vertex, peak.corner, peak.quantity, peak.value));
        assert_eq!(pinned.readout, peak.readout);
        assert!(probe_at_screen_pos(&st, at + vec2(-8.0, 0.0), &ortho).unwrap().value.is_nan());
        st.show_minmax_pins = false;
        assert!(probe_at_screen_pos(&st, at, &ortho).unwrap().value.is_nan(), "an invisible pin cannot select a side");
        st.probe = Some(free);
        st.set_active_increment(1);
        assert_eq!(st.probe.as_ref().unwrap().value, 4.0);
        assert_eq!(probe_vertex(&st, 1, Some((1, 0))).unwrap().value, 22.5);
        assert!(probe_vertex(&st, 1, None).unwrap().value.is_nan());
        assert_eq!(probe_vertex(&st, 2, None).unwrap().value, 4.0, "matching corners still give a pressure");
        st.set_quantity(ResultQuantity::VonMisesAvgMpa);
        let stress = probe_vertex(&st, 1, None).unwrap();
        assert_eq!((stress.value, stress.readout.contact_pressure_mpa), (180.0, None));
        assert_eq!(st.probe.as_ref().unwrap().readout.contact_pressure_mpa, Some(4.0));
    }

    #[test]
    fn contact_pressure_from_stress_markers_is_independent_of_triangle_order_and_refreshes() {
        use fx_fea_types::{FIELD_CONTACT_PRESSURE, FIELD_VON_MISES_UNAVG, FieldLocation, NamedScalarField};

        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Joint"));
        let click = |st: &State| {
            let at = ortho(st.cached_overlay.as_ref().unwrap().positions_mm[1]).unwrap();
            probe_at_screen_pos(st, at, &ortho).unwrap()
        };
        for reverse in [false, true] {
            for agree in [false, true] {
                let mut st = crate::tests_support::armed_nonlinear_state(&session, "joint", "Bar");
                let sf = std::sync::Arc::make_mut(st.last_result.as_mut().unwrap()).surface_field.as_mut().unwrap();
                if reverse {
                    sf.tri_indices.reverse();
                    sf.tri_face.reverse();
                }
                // At vertex 1 the nodal stress MAX, unaveraged stress MIN and pressure MAX
                // coincide. The stress MIN is on the first physical face and pressure MAX
                // on the second. A nodal MAX gets whichever corner was enumerated first.
                for (frame, high) in sf.frames.iter_mut().zip([8e6, 16e6, 32e6]) {
                    let p = frame.fields.iter_mut().find(|f| f.name == FIELD_CONTACT_PRESSURE).unwrap();
                    p.location = FieldLocation::TriangleCorner;
                    p.values = vec![0.0, if agree { high } else { 0.0 }, 0.0, high, 0.0, 0.0];
                    p.max_val = high;
                    frame.fields.push(NamedScalarField {
                        name: FIELD_VON_MISES_UNAVG.into(),
                        unit: "Pa".into(),
                        location: FieldLocation::TriangleCorner,
                        min_val: 3e6,
                        max_val: 20e6,
                        values: vec![5e6, 3e6, 6e6, 18e6, 20e6, 6e6],
                    });
                    if reverse {
                        for field in frame.fields.iter_mut().filter(|f| f.location == FieldLocation::TriangleCorner) {
                            field.values.rotate_left(3);
                        }
                    }
                }
                st.quantity = ResultQuantity::VonMisesAvgMpa;
                st.rebuild_overlay();
                let avg = click(&st);
                assert_eq!((avg.vertex, avg.value), (1, 240.0));
                assert_eq!(avg.readout.von_mises_unavg_mpa, Some(18.0), "a nodal marker does not choose an element");
                assert_eq!(avg.readout.contact_pressure_mpa, agree.then_some(32.0));
                st.probe = Some(avg);
                st.refresh_yields(&session);
                assert_eq!(st.probe.as_ref().unwrap().readout.contact_pressure_mpa, agree.then_some(32.0));
                st.set_active_increment(1);
                assert_eq!(st.probe.as_ref().unwrap().readout.contact_pressure_mpa, agree.then_some(16.0));
                st.set_quantity(ResultQuantity::ContactPressure);
                st.rebuild_overlay();
                let pressure = st.probe.as_ref().unwrap();
                assert_eq!(pressure.readout.contact_pressure_mpa, agree.then_some(16.0));
                assert!(if agree { pressure.value == 16.0 } else { pressure.value.is_nan() });

                st.set_quantity(ResultQuantity::VonMisesUnavgMpa);
                assert_eq!(st.probe.as_ref().unwrap().value, 18.0, "switching plots must not adopt the average marker's corner");
                let min = click(&st);
                assert_eq!((min.value, min.readout.von_mises_unavg_mpa), (3.0, Some(3.0)));
                assert_eq!(min.readout.contact_pressure_mpa, agree.then_some(16.0));
                st.probe = Some(min);
                let mut next = st.last_result.as_deref().unwrap().clone();
                next.staleness.solve_hash = "changed-load".into();
                // Now the pressure MAX falls on the lower-stress corner. The probe must
                // still choose the higher element stress unless the stress MIN was picked.
                for frame in &mut next.surface_field.as_mut().unwrap().frames {
                    let p = frame.fields.iter_mut().find(|f| f.name == FIELD_CONTACT_PRESSURE).unwrap();
                    let (left, right) = if reverse { (4, 0) } else { (1, 3) };
                    p.values.swap(left, right);
                }
                st.adopt_display_defaults(&next, true);
                st.last_result = Some(std::sync::Arc::new(next));
                st.rebuild_overlay();
                let refreshed = st.probe.as_ref().unwrap();
                assert_eq!((refreshed.value, refreshed.readout.contact_pressure_mpa), (3.0, agree.then_some(32.0)));

                // A genuine pressure marker keeps its side even while stress is plotted.
                st.set_quantity(ResultQuantity::ContactPressure);
                assert_eq!(st.probe.as_ref().unwrap().readout.von_mises_unavg_mpa, Some(3.0));
                let peak = click(&st);
                assert_eq!((peak.value, peak.readout.contact_pressure_mpa), (32.0, Some(32.0)));
                assert_eq!(peak.readout.von_mises_unavg_mpa, Some(18.0));
                st.probe = Some(peak);
                st.set_quantity(ResultQuantity::VonMisesUnavgMpa);
                assert_eq!(st.probe.as_ref().unwrap().value, 18.0);
                st.set_quantity(ResultQuantity::VonMisesAvgMpa);
                st.set_active_increment(0);
                assert_eq!(st.probe.as_ref().unwrap().readout.contact_pressure_mpa, Some(8.0));
                st.set_quantity(ResultQuantity::ContactPressure);
                assert_eq!(st.probe.as_ref().unwrap().value, 8.0);
            }
        }
    }

    fn viewport_callouts(st: &mut State, session: &solidcraft_engine::Session) -> Vec<String> {
        viewport_click(st, session, Rect::EVERYTHING, Rect::EVERYTHING, &ortho, None)
    }

    fn viewport_click(
        st: &mut State,
        session: &solidcraft_engine::Session,
        viewport: Rect,
        clip: Rect,
        project: &ProjectFn<'_>,
        click: Option<Pos2>,
    ) -> Vec<String> {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0));
        let ctx = egui::Context::default();
        let mut events = Vec::new();
        if let Some(pos) = click {
            let button =
                |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            events.extend([egui::Event::PointerMoved(pos), button(true), button(false)]);
        }
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(clip));
            let _ = crate::show(st, session, ui, screen.intersect(viewport), project, false);
        });
        fn collect(shape: &egui::Shape, labels: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) if matches!(t.galley.text().split_whitespace().next(), Some("MAX" | "MIN" | "PROBE" | "A" | "B")) => {
                    labels.push(t.galley.text().to_owned());
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, labels)),
                _ => {}
            }
        }
        let mut labels = Vec::new();
        for clipped in &out.shapes {
            collect(&clipped.shape, &mut labels);
        }
        out.textures_delta.clear();
        labels
    }

    #[test]
    fn probe_and_path_cannot_snap_to_clipped_pins_or_nodes() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Plate"));
        let edge = Rect::from_min_max(pos2(0.0, 100.0), pos2(1024.0, 768.0));
        // The upper row projects to y=99, including the pressure MAX (vertex 2).
        // Only the lower row at y=113.82 (vertices 0 and 1) remains visible.
        let project = |p: [f32; 3]| Some(pos2(520.0 + p[0], 113.82 - 1.482 * p[1]));
        let a = pos2(520.0, 101.0);
        let b = pos2(620.0, 101.0);
        for (viewport, clip) in [(edge, Rect::EVERYTHING), (Rect::EVERYTHING, edge)] {
            let mut st = crate::tests_support::armed_nonlinear_state(&session, "joint", "Bar");
            st.open = false;
            st.deform_scale = 0.0;
            st.set_quantity(ResultQuantity::ContactPressure);
            st.set_probe_mode(true);
            let click = |st: &mut State, at| viewport_click(st, &session, viewport, clip, &project, Some(at));
            let painted = click(&mut st, a);
            assert!(!painted.iter().any(|s| s.starts_with("MAX ")), "{painted:?}");
            let hit = st.probe.as_ref().unwrap();
            assert_eq!((hit.vertex, hit.value), (0, 0.0), "hidden MAX in {viewport:?} clipped to {clip:?}");
            assert!(painted.iter().any(|s| s.starts_with("PROBE 0 ")), "{painted:?}");
            st.set_path_mode(true);
            click(&mut st, a);
            assert_eq!(st.path_start, Some(0));
            let labels = click(&mut st, b);
            assert_eq!(st.path_end, Some(1), "the hidden non-marker node must be excluded too");
            assert!(["A", "B"].iter().all(|name| labels.iter().any(|s| s == name)), "{labels:?}");
            st.set_probe_mode(true);
            st.probe = None;
            let outside = pos2(520.0, 99.0);
            click(&mut st, outside);
            assert!(st.probe.is_none(), "clicks outside the clip cannot pick a nearby visible point");
            let full = viewport_click(&mut st, &session, Rect::EVERYTHING, Rect::EVERYTHING, &project, Some(a));
            assert!(full.iter().any(|s| s.starts_with("MAX ")), "{full:?}");
            let hit = st.probe.unwrap();
            assert_eq!((hit.vertex, hit.value), (2, 30.0));
        }
    }

    #[test]
    fn probe_and_path_cannot_snap_under_the_current_legend() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Plate"));
        let mut st = crate::tests_support::armed_nonlinear_state(&session, "joint", "Bar");
        st.open = false;
        st.deform_scale = 0.0;
        st.set_quantity(ResultQuantity::ContactPressure);
        st.set_probe_mode(true);
        // The legend ends at y=716. The nearer row at y=710 includes both the
        // 30 MPa MAX and an ordinary 20 MPa node. Only the zero row is exposed.
        let full = Rect::EVERYTHING;
        let shorter = Rect::from_min_max(Pos2::ZERO, pos2(1024.0, 754.0));
        let project = |p: [f32; 3]| Some(pos2(24.0 + p[0], 730.0 - 2.0 * p[1]));
        let frame = |st: &mut State, viewport, click| viewport_click(st, &session, viewport, full, &project, click);
        let a = pos2(24.0, 717.0);
        let b = pos2(124.0, 717.0);
        let labels = frame(&mut st, full, Some(b));
        assert_eq!(st.legend_rect.unwrap().bottom(), 716.0);
        let hit = st.probe.as_ref().unwrap();
        assert_eq!((hit.vertex, hit.value), (1, 0.0));
        assert!(labels.iter().any(|s| s.starts_with("MIN ")), "{labels:?}");
        assert!(!labels.iter().any(|s| s.starts_with("MAX ")), "{labels:?}");
        st.set_path_mode(true);
        frame(&mut st, full, Some(a));
        frame(&mut st, full, Some(b));
        assert_eq!((st.path_start, st.path_end), (Some(0), Some(1)));

        // Moving the legend above the row must make the former covered area
        // pickable immediately, including the marker's exact corner.
        let max = pos2(24.0, 710.0);
        st.set_probe_mode(true);
        frame(&mut st, shorter, Some(max));
        let hit = st.probe.as_ref().unwrap();
        assert_eq!((hit.vertex, hit.value), (2, 30.0));
        st.set_path_mode(true);
        frame(&mut st, shorter, Some(max));
        frame(&mut st, shorter, Some(pos2(124.0, 710.0)));
        assert_eq!((st.path_start, st.path_end), (Some(2), Some(3)));
        // On the first frame back, a click through the legend must neither
        // restart the path nor fall through to a nearby exposed node.
        let covered = frame(&mut st, full, Some(max));
        assert_eq!((st.path_start, st.path_end), (Some(2), Some(3)));
        assert!(!covered.iter().any(|s| s == "A" || s == "B" || s.starts_with("PROBE ") || s.starts_with("MAX ")), "{covered:?}");
        let restored = frame(&mut st, shorter, None);
        for tag in ["A", "B", "PROBE 30", "MAX 30"] {
            assert!(restored.iter().any(|s| s.starts_with(tag)), "{tag} in {restored:?}");
        }

        // Put each actual pin dot two points from the click, just under the edge.
        st.set_probe_mode(true);
        for (top, slope, hidden, expected) in [(730.0, -1.5, "MAX ", 0), (715.0, 1.5, "MIN ", 2)] {
            let near = |p: [f32; 3]| Some(pos2(24.0 + p[0], top + slope * p[1]));
            st.probe = None;
            let labels = viewport_click(&mut st, &session, full, full, &near, Some(a));
            assert_eq!(st.probe.as_ref().unwrap().vertex, expected, "hidden {hidden}");
            assert!(!labels.iter().any(|s| s.starts_with(hidden)), "{labels:?}");
        }
    }

    #[test]
    fn probe_and_path_use_the_current_simulation_card_on_open_resize_and_close() {
        let mut session = solidcraft_engine_app::session();
        session.execute("solid.box", &serde_json::json!({"length": 100, "width": 10, "height": 10, "body_name": "Bar"})).unwrap();
        session.execute("sim.study.create", &serde_json::json!({"id": "joint", "name": "Joint", "body": "Bar"})).unwrap();
        let mut st = crate::tests_support::armed_nonlinear_state(&session, "joint", "Bar");
        st.solver_status = Some(crate::solver_status::SolverStatus::Ready { worker_path: "/w/fea-worker".into(), worker_version: "0.3.0".into() });
        st.deform_scale = 0.0;
        st.set_quantity(ResultQuantity::ContactPressure);
        st.set_probe_mode(true);
        let narrow = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 768.0));
        let left = crate::panel::card_left(narrow);
        let project = |p: [f32; 3]| Some(pos2(left - 14.0 + 1.5 * p[1], 64.0 + p[0]));
        let frame = |st: &mut State, viewport, click| viewport_click(st, &session, viewport, Rect::EVERYTHING, &project, Some(click));
        let a = pos2(left - 1.0, 64.0);
        let b = pos2(left - 1.0, 164.0);
        let inside = pos2(left + 1.0, 64.0);
        // Opening the panel immediately shields the MAX dot two points away.
        let labels = frame(&mut st, narrow, a);
        let card = st.panel_rect.unwrap();
        assert!(card.contains(inside) && !card.contains(a), "{card:?}");
        assert!(!labels.iter().any(|s| s.starts_with("MAX 30")), "{labels:?}");
        assert_eq!(st.probe.as_ref().unwrap().vertex, 0);
        st.set_path_mode(true);
        frame(&mut st, narrow, a);
        frame(&mut st, narrow, b);
        assert_eq!((st.path_start, st.path_end), (Some(0), Some(1)));
        st.set_probe_mode(true);
        st.probe = None;
        frame(&mut st, narrow, inside);
        assert!(st.probe.is_none(), "a click on the card cannot pick the nearby MIN");
        frame(&mut st, Rect::EVERYTHING, inside);
        assert_eq!(st.probe.as_ref().unwrap().vertex, 2, "the card moved to the right");
        frame(&mut st, narrow, b);
        assert_eq!(st.probe.as_ref().unwrap().vertex, 1, "the card moved back over node 3");
        st.open = false;
        let labels = frame(&mut st, narrow, inside);
        assert!(st.panel_rect.is_none());
        assert_eq!(st.probe.as_ref().unwrap().vertex, 2);
        assert!(labels.iter().any(|s| s.starts_with("MAX 30")), "{labels:?}");
    }

    #[test]
    fn probe_and_extreme_pins_follow_the_same_deformed_section_as_picks() {
        use crate::overlay::{SectionAxis, SectionCut};
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Plate"));
        let mut st = crate::tests_support::armed_nonlinear_state(&session, "joint", "Bar");
        st.open = false;
        let sf = std::sync::Arc::make_mut(st.last_result.as_mut().unwrap()).surface_field.as_mut().unwrap();
        sf.frames.last_mut().unwrap().displacements_m[2][1] = -0.009;
        st.deform_scale = 0.0;
        st.set_quantity(ResultQuantity::ContactPressure);
        let peak = |st: &State| ortho(st.cached_overlay.as_ref().unwrap().positions_mm[2]).unwrap();
        st.probe = probe_at_screen_pos(&st, peak(&st), &ortho);
        assert_eq!(st.probe.as_ref().unwrap().vertex, 2);
        st.pick_path_point(2);
        st.pick_path_point(0);
        let visible = |st: &mut State| {
            let labels = viewport_callouts(st, &session);
            let mut names: Vec<_> = labels.iter().filter_map(|label| label.split_whitespace().next()).map(str::to_owned).collect();
            names.sort_unstable();
            names
        };
        let all = ["A", "B", "MAX", "MIN", "PROBE"];
        assert_eq!(visible(&mut st), all);
        let cut = SectionCut { axis: SectionAxis::Y, fraction: 0.3, flip: false };
        st.set_section(cut);
        assert_ne!(probe_at_screen_pos(&st, peak(&st), &ortho).map(|p| p.vertex), Some(2));
        assert_eq!(visible(&mut st), ["B", "MIN"]);
        st.set_section(SectionCut { flip: true, ..cut });
        assert_eq!(visible(&mut st), ["A", "MAX", "PROBE"]);
        st.set_section(cut);
        // Deformed MAX moves from y=10 to y=1 mm, onto the retained side of the y=3 mm cut.
        st.deform_scale = 1.0;
        st.rebuild_overlay();
        assert_eq!(probe_at_screen_pos(&st, peak(&st), &ortho).unwrap().vertex, 2);
        assert_eq!(visible(&mut st), all);
        st.set_active_increment(0);
        assert_eq!(visible(&mut st), ["B", "MIN"]);
        st.set_section(SectionCut::default());
        assert_eq!(visible(&mut st), all);
    }

    #[test]
    fn probe_never_paints_missing_increment_stress_as_zero_or_reuses_the_last_value() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Plate"));
        let mut st = crate::tests_support::armed_nonlinear_state(&session, "joint", "Bar");
        st.open = false;
        // Put MAX on vertex 3 so a separate MIN marker is shown on vertex 1.
        let stress = fx_fea_types::NamedScalarField {
            name: fx_fea_types::FIELD_VON_MISES_UNAVG.into(),
            unit: "Pa".into(),
            location: fx_fea_types::FieldLocation::TriangleCorner,
            min_val: 3e6,
            max_val: 20e6,
            values: vec![5e6, 3e6, 6e6, 18e6, 20e6, 6e6],
        };
        let sf = std::sync::Arc::make_mut(st.last_result.as_mut().unwrap()).surface_field.as_mut().unwrap();
        sf.frames.last_mut().unwrap().fields.push(stress);
        st.set_quantity(ResultQuantity::VonMisesUnavgMpa);
        let at = ortho(st.cached_overlay.as_ref().unwrap().positions_mm[1]).unwrap();
        st.probe = probe_at_screen_pos(&st, at, &ortho);
        assert_eq!(st.probe.as_ref().unwrap().value, 3.0);
        for idx in [0, 1] {
            st.set_active_increment(idx);
            assert!(!st.cached_overlay.as_ref().unwrap().field_available);
            let hit = st.probe.as_ref().unwrap();
            assert!(hit.value.is_nan() && hit.readout.von_mises_unavg_mpa.is_none());
            assert!(probe_vertex(&st, 1, None).unwrap().value.is_nan());
            assert_eq!(viewport_callouts(&mut st, &session), ["PROBE —"]);
        }
        st.set_quantity(ResultQuantity::VonMisesAvgMpa);
        assert_eq!(st.probe.as_ref().unwrap().value, 180.0);
        st.set_quantity(ResultQuantity::VonMisesUnavgMpa);
        assert!(st.probe.as_ref().unwrap().value.is_nan());
        st.set_active_increment(2);
        assert_eq!(st.probe.as_ref().unwrap().value, 3.0);
    }

    #[test]
    fn contact_pressure_paths_never_join_across_ambiguous_samples() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Joint"));
        let mut st = armed_state(&session, "joint", "Bar");
        st.set_quantity(ResultQuantity::VonMisesUnavgMpa);
        let mut ov = st.cached_overlay.as_deref().unwrap().clone();
        assert_eq!(probe_vertex(&st, 1, None).unwrap().value, 13.0, "unaveraged stress keeps its conservative peak");
        assert_eq!(vertex_values(&ov)[1], 13.0);
        ov.quantity = ResultQuantity::ContactPressure;
        ov.pressure_tri_face = vec![0, 0];
        ov.positions_mm = vec![[0.0, 0.0, 0.0], [50.0, 0.0, 0.0], [50.0, 20.0, 0.0], [100.0, 0.0, 0.0]];
        ov.tri_values = vec![[0.0; 3], [30.0, 20.0, 0.0]];
        let v = vertex_values(&ov);
        assert!(v[1].is_nan());
        assert_eq!((v[0], v[2], v[3]), (0.0, 0.0, 20.0));
        assert!(sample_path(&ov, 0, 1).is_empty(), "ambiguous endpoint");
        assert!(sample_path(&ov, 0, 3).is_empty(), "the interior crosses vertex 1");
        ov.tri_values[1][0] = 0.0;
        assert_eq!(sample_path(&ov, 0, 3).len(), PATH_SAMPLE_COUNT);
        // Separate nodes at the same point also need a side to choose between two pressures.
        ov.positions_mm[2] = ov.positions_mm[1];
        ov.tri_values[0][2] = 8.0;
        ov.tri_values[1][2] = 8.0;
        assert!(sample_path(&ov, 0, 3).is_empty());
    }

    /// The pad's underside has three nodes on the A→B line. The opposing plate has five,
    /// including one under each pad node. A free side shares the pad's middle node.
    fn pad_on_plate(gap: f32) -> WireSurfaceField {
        let mut sf = crate::tests_support::sample_nonlinear_field();
        sf.positions_m = vec![
            [0.0, 0.0, 0.0],
            [0.005, 0.0, 0.0],
            [0.010, 0.0, 0.0],
            [0.005, 0.004, 0.0],
            [0.005, 0.0, 0.003],
            [0.0, 0.0, -gap],
            [0.0025, 0.0, -gap],
            [0.005, 0.0, -gap],
            [0.0075, 0.0, -gap],
            [0.010, 0.0, -gap],
            [0.005, 0.004, -gap],
            [0.0075, 0.0, 0.003],
        ];
        sf.tri_indices = vec![[0, 1, 3], [1, 2, 3], [1, 4, 11], [5, 10, 6], [6, 10, 7], [7, 10, 8], [8, 10, 9]];
        sf.tri_face = vec![0, 0, 1, 2, 2, 2, 2];
        sf.face_names = vec!["Pad::Seat".into(), "Pad::Side".into(), "Plate::Seat".into()];
        sf.element_edges.clear();
        sf.frames.truncate(1);
        let frame = &mut sf.frames[0];
        frame.displacements_m = vec![[0.0; 3]; sf.positions_m.len()];
        frame.fields.retain(|f| f.name == fx_fea_types::FIELD_CONTACT_PRESSURE);
        let pressure = &mut frame.fields[0];
        pressure.location = fx_fea_types::FieldLocation::TriangleCorner;
        pressure.values = vec![8e6, 10e6, 6e6, 10e6, 12e6, 6e6];
        pressure.values.resize(3 * sf.tri_indices.len(), 0.0);
        pressure.max_val = 12e6;
        sf
    }

    fn pressure_overlay(sf: &WireSurfaceField) -> OverlayMesh {
        build_overlay(vec!["Pad".into(), "Plate".into()], sf, ResultQuantity::ContactPressure, 0.0, None)
    }

    #[test]
    fn contact_pressure_click_needs_a_visible_pin_to_break_a_projected_tie() {
        let session = solidcraft_engine::Session::new(solidcraft_engine::doc::Document::new("Joint"));
        let mut st = crate::tests_support::armed_nonlinear_state(&session, "joint", "Pad");
        let result = std::sync::Arc::make_mut(st.last_result.as_mut().unwrap());
        result.surface_field = Some(pad_on_plate(0.0));
        result.bodies = vec!["Pad".into(), "Plate".into()];
        st.set_quantity(ResultQuantity::ContactPressure);
        let at = ortho(st.cached_overlay.as_ref().unwrap().positions_mm[2]).unwrap();
        st.show_minmax_pins = false;
        assert!(probe_at_screen_pos(&st, at, &ortho).is_none(), "touching nodes cannot be chosen by array order");
        st.show_minmax_pins = true;
        let hit = probe_at_screen_pos(&st, at, &ortho).unwrap();
        assert_eq!((hit.vertex, hit.corner, hit.value), (2, Some((1, 1)), 12.0));
        assert!(probe_at_screen_pos(&st, at, &|_| Some(at)).is_none(), "overlapping MIN and MAX dots do not identify a corner");

        // The default stress probe also reports pressure. These two vertices have
        // distinct depths but project to the same pixel on the contact plane.
        let mut sf = pad_on_plate(0.00001);
        let mut stress = sf.frames[0].fields[0].clone();
        stress.name = fx_fea_types::FIELD_VON_MISES_AVG.into();
        stress.location = fx_fea_types::FieldLocation::Node;
        stress.values = vec![4e6; sf.positions_m.len()];
        stress.values[2] = 12e6;
        stress.values[9] = 1e6;
        stress.min_val = 1e6;
        sf.frames[0].fields.push(stress);
        std::sync::Arc::make_mut(st.last_result.as_mut().unwrap()).surface_field = Some(sf);
        st.set_quantity(ResultQuantity::VonMisesAvgMpa);
        assert_eq!(probe_vertex(&st, 2, None).unwrap().readout.contact_pressure_mpa, Some(12.0));
        assert_eq!(probe_vertex(&st, 9, None).unwrap().readout.contact_pressure_mpa, Some(0.0));
        st.show_minmax_pins = false;
        assert!(probe_at_screen_pos(&st, at, &ortho).is_none(), "the stress probe must not guess the contact side");
        st.show_minmax_pins = true;
        assert!(probe_at_screen_pos(&st, at, &ortho).is_none(), "two superimposed stress markers cannot identify a side");
        let separate = |p: [f32; 3]| Some(pos2(p[0] * 2.0 + 50.0, 400.0 - p[2] * 2000.0));
        let hit = probe_at_screen_pos(&st, at, &separate).unwrap();
        assert_eq!((hit.vertex, hit.value, hit.readout.contact_pressure_mpa), (2, 12.0, Some(12.0)));
    }

    #[test]
    fn contact_pressure_paths_stay_on_the_named_face_over_a_denser_or_touching_plate() {
        for gap in [0.00001, 0.0] {
            let mut sf = pad_on_plate(gap);
            let ov = pressure_overlay(&sf);
            assert!(vertex_values(&ov)[1].is_nan(), "the side and seat disagree at the middle node");
            let samples = sample_path(&ov, 0, 2);
            assert_eq!(samples.len(), PATH_SAMPLE_COUNT);
            assert!(samples.iter().all(|s| [8.0, 10.0, 12.0].get(s.vertex as usize) == Some(&s.value)));
            assert_eq!(samples.iter().map(|s| s.value).sum::<f32>() / PATH_SAMPLE_COUNT as f32, 10.0);
            assert!(sample_path(&ov, 1, 2).is_empty(), "a boundary endpoint does not identify a side");
            assert!(sample_path(&ov, 5, 9).is_empty(), "the main face's zeros cannot establish secondary ownership");

            // Another loaded face opposite the pad must neither lend its values to the pad nor
            // allow a path to cross between bodies. Zero pressure inside the pad is a real sample.
            let p = &mut sf.frames[0].fields[0].values;
            p[9..].fill(18e6);
            p[1] = 0.0;
            p[3] = 0.0;
            let ov = pressure_overlay(&sf);
            assert!(sample_path(&ov, 0, 9).is_empty());
            let samples = sample_path(&ov, 0, 2);
            assert_eq!(samples.len(), PATH_SAMPLE_COUNT);
            assert!(samples.iter().any(|s| s.vertex == 1 && s.value == 0.0));
            assert!(samples.iter().all(|s| s.vertex <= 2));
            let plate = sample_path(&ov, 5, 9);
            assert_eq!(plate.len(), PATH_SAMPLE_COUNT);
            assert!(plate.iter().all(|s| s.vertex >= 5 && s.value == 18.0));
        }
    }

    #[test]
    fn contact_pressure_paths_require_complete_corner_data_and_unambiguous_face_tags() {
        let unavailable = |sf: &WireSurfaceField| assert!(sample_path(&pressure_overlay(sf), 0, 2).is_empty());
        let mut sf = pad_on_plate(0.0);
        sf.frames[0].fields[0].values[1] = f32::NAN;
        unavailable(&sf);
        sf.frames[0].fields[0].values.clear();
        unavailable(&sf);
        let mut sf = pad_on_plate(0.0);
        sf.frames[0].fields[0].location = fx_fea_types::FieldLocation::Node;
        sf.frames[0].fields[0].values = vec![10e6; sf.positions_m.len()];
        unavailable(&sf);
        for name in ["", "Seat", "Missing::Seat", "Pad::Side"] {
            let mut sf = pad_on_plate(0.0);
            sf.face_names[0] = name.to_owned();
            unavailable(&sf);
        }
        let mut sf = pad_on_plate(0.0);
        sf.tri_face[0] = 99;
        unavailable(&sf);
        sf.tri_face.clear();
        unavailable(&sf);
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
