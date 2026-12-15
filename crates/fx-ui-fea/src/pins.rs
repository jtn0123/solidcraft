//! Screen-space `MAX` / `MIN` callout pins and the nearest-node click probe.
//!
//! Everything here works from a projection callback (`[f32; 3]` display millimetres to a screen
//! position), so the host keeps the one camera path and these helpers stay testable.

use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2, vec2};
use fx_fea_types::WireSurfaceField;
use solidcraft_theme::Tokens;

use crate::State;
use crate::overlay::{FieldSample, FrameSel, OverlayMesh, ResultQuantity, band_colors, corner_value, frame_displacements};

/// Pick radius of the probe, in screen points.
pub const PROBE_RADIUS_PX: f32 = 20.0;

/// World (display mm) to screen projection supplied by the host viewport.
pub type ProjectFn<'a> = dyn Fn([f32; 3]) -> Option<Pos2> + 'a;

/// Every field value at one probed surface node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProbeReadout {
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

/// The full readout at vertex `v` of frame 0 of a static surface field.
#[must_use]
pub fn readout_at(sf: &WireSurfaceField, v: u32, hint: Option<(u32, u8)>, yield_pa: Option<f64>) -> ProbeReadout {
    readout_in_frame(sf, FrameSel::STATIC, v, hint, yield_pa)
}

/// The full readout at vertex `v` of `frame` (a mode shape reads its normalised displacements).
#[must_use]
pub fn readout_in_frame(sf: &WireSurfaceField, frame: FrameSel, v: u32, hint: Option<(u32, u8)>, yield_pa: Option<f64>) -> ProbeReadout {
    let corners = incident_corners(&sf.tri_indices, v);
    let at = |q: ResultQuantity| value_at(sf, frame, q, &corners, hint);
    let von_mises_avg_mpa = at(ResultQuantity::VonMisesAvgMpa);
    let k = ResultQuantity::DisplacementXMm.scale_for(frame.is_mode);
    let disp_mm = frame_displacements(sf, frame.idx).get(v as usize).map(|u| [u[0] * k, u[1] * k, u[2] * k]);
    let safety_factor = match (yield_pa, von_mises_avg_mpa) {
        (Some(y), Some(vm)) if y.is_finite() && y > 0.0 && vm > 0.0 => {
            let sf = (y * 1e-6) as f32 / vm;
            sf.is_finite().then_some(sf)
        }
        _ => None,
    };
    ProbeReadout {
        von_mises_avg_mpa,
        von_mises_unavg_mpa: at(ResultQuantity::VonMisesUnavgMpa),
        principal_max_mpa: at(ResultQuantity::PrincipalMaxMpa),
        principal_min_mpa: at(ResultQuantity::PrincipalMinMpa),
        disp_mm,
        disp_mag_mm: at(ResultQuantity::DisplacementMagMm),
        safety_factor,
        temperature_c: at(ResultQuantity::TemperatureC),
        heat_flux_w_m2: at(ResultQuantity::HeatFluxWm2),
    }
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
    let exact = corner.and_then(|(t, c)| overlay.tri_values.get(t as usize).and_then(|v| v.get(usize::from(c))).copied());
    let value = match exact {
        Some(v) => v,
        None => {
            let corners = incident_corners(&overlay.tri_indices, vertex);
            corners.iter().filter_map(|&(ti, c)| overlay.tri_values.get(ti).and_then(|v| v.get(c)).copied()).reduce(f32::max).unwrap_or(0.0)
        }
    };
    Some(ProbeHit { vertex, corner, quantity: overlay.quantity, value, readout: readout_in_frame(sf, overlay.frame, vertex, corner, st.yield_pa) })
}

/// Probe the nearest overlay node within [`PROBE_RADIUS_PX`] of `screen_pos`. A `MAX` / `MIN`
/// pin at (or nearer than) the nearest node wins, so clicking the `MAX` pin reads the exact
/// legend maximum.
#[must_use]
pub fn probe_at_screen_pos(st: &State, screen_pos: Pos2, project: &ProjectFn<'_>) -> Option<ProbeHit> {
    let overlay = st.cached_overlay.as_ref()?;
    let r2 = PROBE_RADIUS_PX * PROBE_RADIUS_PX;
    let mut best: Option<(u32, f32)> = None;
    for (i, p) in overlay.positions_mm.iter().enumerate() {
        let Some(q) = project(*p) else { continue };
        let d2 = (q - screen_pos).length_sq();
        if d2 <= r2 && best.is_none_or(|(_, b)| d2 < b) {
            best = Some((i as u32, d2));
        }
    }
    let pin_d2 = |s: &FieldSample| project(s.pos_mm).map(|q| (q - screen_pos).length_sq()).filter(|d2| *d2 <= r2);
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

/// A value of `quantity` (display units) with its unit, for pins and readouts; `mode_shape`
/// drops the size of a normalised mode shape.
#[must_use]
pub fn fmt_quantity(quantity: ResultQuantity, mode_shape: bool, v: f32) -> String {
    match quantity {
        ResultQuantity::TemperatureC => fmt_temperature(v),
        ResultQuantity::HeatFluxWm2 => fmt_heat_flux(v),
        _ if !v.is_finite() => "—".to_owned(),
        _ => format!("{} {}", fmt_value(v), quantity.unit_for(mode_shape)).trim_end().to_owned(),
    }
}

fn to_color32(rgba: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3])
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

/// Paint the `MAX` / `MIN` callouts for `overlay`, keeping the two pills apart on screen.
pub fn paint_extreme_pins(painter: &Painter, overlay: &OverlayMesh, project: &ProjectFn<'_>) {
    let tk = Tokens::get();
    let bands = band_colors(&tk);
    let text_of = |v: f32| fmt_quantity(overlay.quantity, overlay.frame.is_mode, v);
    let clip = painter.clip_rect();
    let place = |s: &FieldSample| project(s.pos_mm).filter(|p| clip.contains(*p));
    let max = overlay.max_sample.as_ref().and_then(|s| place(s).map(|p| (p, s.value)));
    let min = overlay.min_sample.as_ref().and_then(|s| place(s).map(|p| (p, s.value)));
    let mut max_rect: Option<Rect> = None;
    if let Some((p, v)) = max {
        let offset = vec2(22.0, -26.0);
        let (rect, galley) = callout_rect(painter, p, offset, &format!("MAX {}", text_of(v)));
        paint_callout(painter, p, offset, rect, galley, to_color32(bands[bands.len() - 1]));
        max_rect = Some(rect);
    }
    if let Some((p, v)) = min {
        let text = format!("MIN {}", text_of(v));
        let mut offset = vec2(-22.0, 26.0);
        let (mut rect, mut galley) = callout_rect(painter, p, offset, &text);
        if let Some(mr) = max_rect {
            let mut tries = 0;
            while rect.expand(2.0).intersects(mr) && tries < 6 {
                offset.y += rect.height() + 4.0;
                (rect, galley) = callout_rect(painter, p, offset, &text);
                tries += 1;
            }
        }
        paint_callout(painter, p, offset, rect, galley, to_color32(bands[0]));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::build_overlay;
    use crate::tests_support::{armed_state, sample_completed_solve};
    use egui::pos2;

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
}
