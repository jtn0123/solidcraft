//! 3D support & load glyphs and bound-face highlights for the active FEA study.
//!
//! Built once per `(session, doc_revision, study, hovered item)` from the live body's display
//! mesh (display only: nothing here decides anything about the model) and drawn as on-top lines
//! plus translucent glass triangles, before and after solving.

use fx_fea_types::{FeaStudy, WireConstraint, WireLoad};
use solidcraft_engine::doc::ModelState;
use solidcraft_theme::Tokens;
use solidcraft_viewport_gpu::view::GpuScene;

/// Representative glyph anchors per bound face.
const SAMPLES_PER_FACE: usize = 4;

/// What a glyph stands for (sets its theme colour).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphKind {
    Support,
    Force,
    Pressure,
    Gravity,
}

/// One glyph line segment (display millimetres).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphLine {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub kind: GlyphKind,
    pub hovered: bool,
}

/// One translucent highlight triangle over a bound face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphTri {
    pub p: [[f32; 3]; 3],
    pub n: [[f32; 3]; 3],
    pub kind: GlyphKind,
    pub hovered: bool,
}

/// Which panel row the pointer is over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hovered {
    pub bc: Option<usize>,
    pub load: Option<usize>,
}

/// Cache identity for [`SetupGlyphs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphKey {
    pub session_uid: u64,
    pub doc_revision: u64,
    pub study_id: String,
    pub hovered: Hovered,
}

/// Prepared glyph geometry for one study.
#[derive(Clone, Debug, Default)]
pub struct SetupGlyphs {
    pub lines: Vec<GlyphLine>,
    pub highlights: Vec<GlyphTri>,
    /// Bound face names that the body does not have (drawn nowhere).
    pub missing_faces: Vec<String>,
}

impl SetupGlyphs {
    #[must_use]
    pub fn count(&self, kind: GlyphKind) -> (usize, usize) {
        (self.lines.iter().filter(|l| l.kind == kind).count(), self.highlights.iter().filter(|t| t.kind == kind).count())
    }
}

/// A body's display triangulation, as plain arrays.
pub struct BodyMesh<'a> {
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub tris: &'a [[u32; 3]],
    pub tri_face: &'a [u32],
    pub face_names: &'a [String],
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn length3(a: [f32; 3]) -> f32 {
    let sq = dot3(a, a);
    if sq.is_finite() && sq > 0.0 { sq.sqrt() } else { 0.0 }
}

fn unit3(a: [f32; 3]) -> Option<[f32; 3]> {
    let len = length3(a);
    (len > 1e-20).then(|| scale(a, 1.0 / len))
}

/// Two unit vectors perpendicular to unit `d` and to each other.
fn basis(d: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let helper = if d[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let u = unit3(cross3(d, helper)).unwrap_or([0.0, 1.0, 0.0]);
    (u, cross3(d, u))
}

/// A face's glyph anchor: point and outward unit normal.
#[derive(Clone, Copy, Debug)]
struct Anchor {
    p: [f32; 3],
    n: [f32; 3],
}

/// Up to [`SAMPLES_PER_FACE`] well-spread anchors over the triangles `tris` of one face: the
/// triangle nearest the face's area centroid first, then farthest-point picks.
fn face_anchors(mesh: &BodyMesh<'_>, tris: &[usize]) -> Vec<Anchor> {
    let mut cands: Vec<(Anchor, f32)> = Vec::with_capacity(tris.len());
    for &ti in tris {
        let Some(t) = mesh.tris.get(ti) else { continue };
        let (Some(&a), Some(&b), Some(&c)) = (mesh.positions.get(t[0] as usize), mesh.positions.get(t[1] as usize), mesh.positions.get(t[2] as usize))
        else {
            continue;
        };
        let geo = cross3(sub(b, a), sub(c, a));
        let area = 0.5 * length3(geo);
        let centroid = scale(add(add(a, b), c), 1.0 / 3.0);
        let mut nsum = [0.0f32; 3];
        for &i in t {
            if let Some(&n) = mesh.normals.get(i as usize) {
                nsum = add(nsum, n);
            }
        }
        let Some(n) = unit3(nsum).or_else(|| unit3(geo)) else { continue };
        cands.push((Anchor { p: centroid, n }, area));
    }
    if cands.is_empty() {
        return Vec::new();
    }
    let total: f32 = cands.iter().map(|(_, w)| *w).sum();
    let center = if total > 0.0 {
        cands.iter().fold([0.0f32; 3], |acc, (a, w)| add(acc, scale(a.p, *w / total)))
    } else {
        cands.iter().fold([0.0f32; 3], |acc, (a, _)| add(acc, scale(a.p, 1.0 / cands.len() as f32)))
    };
    let dist2 = |p: [f32; 3], q: [f32; 3]| {
        let d = sub(p, q);
        dot3(d, d)
    };
    let mut chosen: Vec<usize> = Vec::with_capacity(SAMPLES_PER_FACE);
    let first = cands
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| dist2(a.0.p, center).total_cmp(&dist2(b.0.p, center)))
        .map_or(0, |(i, _)| i);
    chosen.push(first);
    while chosen.len() < SAMPLES_PER_FACE.min(cands.len()) {
        let next = cands
            .iter()
            .enumerate()
            .filter(|(i, _)| !chosen.contains(i))
            .map(|(i, c)| (i, chosen.iter().filter_map(|&k| cands.get(k)).map(|k| dist2(c.0.p, k.0.p)).fold(f32::INFINITY, f32::min)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        match next {
            Some((i, d)) if d > 0.0 => chosen.push(i),
            _ => break,
        }
    }
    chosen.into_iter().filter_map(|i| cands.get(i).map(|c| c.0)).collect()
}

/// Line segments of an arrow from `tail` to `tip`, with a 4-fin head.
fn arrow(tail: [f32; 3], tip: [f32; 3], head_len: f32, head_half: f32, kind: GlyphKind, hovered: bool, out: &mut Vec<GlyphLine>) {
    let Some(d) = unit3(sub(tip, tail)) else { return };
    out.push(GlyphLine { a: tail, b: tip, kind, hovered });
    let (u, v) = basis(d);
    let back = sub(tip, scale(d, head_len));
    for fin in [u, scale(u, -1.0), v, scale(v, -1.0)] {
        out.push(GlyphLine { a: tip, b: add(back, scale(fin, head_half)), kind, hovered });
    }
}

/// A clamp pyramid standing on the face at `a`: apex on the surface, base ring and ground hatch outside.
fn clamp_pyramid(a: Anchor, h: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::Support;
    let (u, v) = basis(a.n);
    let apex = add(a.p, scale(a.n, 0.04 * h));
    let base = add(a.p, scale(a.n, h));
    let r = 0.55 * h;
    // cos/sin of 0°, 120°, 240°.
    let dirs = [(1.0f32, 0.0f32), (-0.5, 0.866_025_4), (-0.5, -0.866_025_4)];
    let corners = dirs.map(|(c, s)| add(base, add(scale(u, r * c), scale(v, r * s))));
    for (i, &c) in corners.iter().enumerate() {
        out.push(GlyphLine { a: apex, b: c, kind, hovered });
        let next = corners[(i + 1) % corners.len()];
        out.push(GlyphLine { a: c, b: next, kind, hovered });
        out.push(GlyphLine { a: c, b: add(c, scale(a.n, 0.3 * h)), kind, hovered });
    }
}

/// Build glyphs and highlights for `study` over a body's display mesh.
#[must_use]
pub fn build_setup_glyphs(mesh: &BodyMesh<'_>, study: &FeaStudy, hovered: Hovered) -> SetupGlyphs {
    let mut out = SetupGlyphs::default();
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in mesh.positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let diag = length3(sub(hi, lo));
    if !(diag.is_finite() && diag > 0.0) {
        return out;
    }
    let h = 0.04 * diag;
    let lift = 0.002 * diag;

    // Triangles of each face, by face index.
    let mut by_face: Vec<Vec<usize>> = vec![Vec::new(); mesh.face_names.len()];
    for (ti, &f) in mesh.tri_face.iter().enumerate() {
        if let Some(list) = by_face.get_mut(f as usize) {
            list.push(ti);
        }
    }
    let face_index = |name: &str| mesh.face_names.iter().position(|n| n == name);

    let faces_for = |names: &[String], kind: GlyphKind, hovered: bool, out: &mut SetupGlyphs| -> Vec<Anchor> {
        let mut anchors = Vec::new();
        for name in names {
            let Some(tris) = face_index(name).and_then(|f| by_face.get(f)) else {
                if !out.missing_faces.contains(name) {
                    out.missing_faces.push(name.clone());
                }
                continue;
            };
            for &ti in tris {
                let Some(t) = mesh.tris.get(ti) else { continue };
                let corner = |i: u32| -> Option<([f32; 3], [f32; 3])> {
                    let p = *mesh.positions.get(i as usize)?;
                    let n = mesh.normals.get(i as usize).copied().and_then(unit3).unwrap_or([0.0, 0.0, 1.0]);
                    Some((add(p, scale(n, lift)), n))
                };
                if let (Some(a), Some(b), Some(c)) = (corner(t[0]), corner(t[1]), corner(t[2])) {
                    out.highlights.push(GlyphTri { p: [a.0, b.0, c.0], n: [a.1, b.1, c.1], kind, hovered });
                }
            }
            anchors.extend(face_anchors(mesh, tris));
        }
        anchors
    };

    for (i, c) in study.constraints.iter().enumerate() {
        let hov = hovered.bc == Some(i);
        let names = match c {
            WireConstraint::Fixed { face_names, .. } | WireConstraint::Displacement { face_names, .. } => face_names,
        };
        for a in faces_for(names, GlyphKind::Support, hov, &mut out) {
            clamp_pyramid(a, h, hov, &mut out.lines);
        }
    }

    for (i, load) in study.loads.iter().enumerate() {
        let hov = hovered.load == Some(i);
        match load {
            WireLoad::ForceOnFaces { face_names, force_n, .. } => {
                let f = [force_n[0] as f32, force_n[1] as f32, force_n[2] as f32];
                let anchors = faces_for(face_names, GlyphKind::Force, hov, &mut out);
                let Some(d) = unit3(f) else { continue };
                let len = 1.6 * h;
                for a in anchors {
                    // Pulling: start on the face; pushing: end on the face. The shaft stays outside.
                    let (tail, tip) = if dot3(d, a.n) >= 0.0 { (a.p, add(a.p, scale(d, len))) } else { (sub(a.p, scale(d, len)), a.p) };
                    arrow(tail, tip, 0.35 * h, 0.15 * h, GlyphKind::Force, hov, &mut out.lines);
                }
            }
            WireLoad::Pressure { face_names, pressure_pa, .. } => {
                let anchors = faces_for(face_names, GlyphKind::Pressure, hov, &mut out);
                if !(pressure_pa.is_finite() && *pressure_pa != 0.0) {
                    continue;
                }
                let len = 1.2 * h;
                for a in anchors {
                    let outside = add(a.p, scale(a.n, len));
                    // Positive pressure pushes inward (against the outward normal).
                    let (tail, tip) = if *pressure_pa > 0.0 { (outside, a.p) } else { (a.p, outside) };
                    arrow(tail, tip, 0.3 * h, 0.13 * h, GlyphKind::Pressure, hov, &mut out.lines);
                }
            }
            WireLoad::Gravity { acceleration_m_s2, .. } => {
                let g = [acceleration_m_s2[0] as f32, acceleration_m_s2[1] as f32, acceleration_m_s2[2] as f32];
                let Some(d) = unit3(g) else { continue };
                let tail = [hi[0] + 0.08 * diag, 0.5 * (lo[1] + hi[1]), hi[2]];
                let tip = add(tail, scale(d, 0.25 * diag));
                arrow(tail, tip, 0.06 * diag, 0.025 * diag, GlyphKind::Gravity, hov, &mut out.lines);
                // A small diamond marks the mass at the tail.
                let (u, v) = basis(d);
                let r = 0.02 * diag;
                let ring = [add(tail, scale(u, r)), add(tail, scale(v, r)), sub(tail, scale(u, r)), sub(tail, scale(v, r))];
                for (k, &p) in ring.iter().enumerate() {
                    out.lines.push(GlyphLine { a: p, b: ring[(k + 1) % ring.len()], kind: GlyphKind::Gravity, hovered: hov });
                }
            }
        }
    }
    out
}

/// Build glyphs for `study` from the live world state, when its body exists.
#[must_use]
pub fn build_from_world(world: &ModelState, study: &FeaStudy, hovered: Hovered) -> Option<SetupGlyphs> {
    let mb = world.body(&study.body)?;
    let mesh = mb.mesh();
    let positions: Vec<[f32; 3]> = mesh.positions.iter().map(|p| p.to_f32()).collect();
    let normals: Vec<[f32; 3]> = mesh.normals.iter().map(|n| n.to_f32()).collect();
    let names = solidcraft_engine::doc::naming::face_names(mb);
    let body = BodyMesh { positions: &positions, normals: &normals, tris: mesh.triangle_indices(), tri_face: &mesh.tri_face, face_names: &names };
    Some(build_setup_glyphs(&body, study, hovered))
}

fn kind_color(tk: &Tokens, kind: GlyphKind) -> egui::Color32 {
    match kind {
        GlyphKind::Support => tk.form_success,
        GlyphKind::Force => tk.warning,
        GlyphKind::Pressure => tk.error,
        GlyphKind::Gravity => tk.accent,
    }
}

fn with_alpha(c: egui::Color32, alpha: f32) -> [u8; 4] {
    let mut rgba = c.to_srgba_unmultiplied();
    rgba[3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    rgba
}

/// Draw the glyph lines on top of the model; face highlights only when `highlights` (or the
/// row is hovered), so they never veil the result bands.
pub fn draw_setup_glyphs(g: &SetupGlyphs, sc: &mut GpuScene, highlights: bool) {
    let tk = Tokens::get();
    let kinds = [GlyphKind::Support, GlyphKind::Force, GlyphKind::Pressure, GlyphKind::Gravity];
    let line_cols = kinds.map(|k| sc.color(with_alpha(kind_color(&tk, k), 1.0)));
    let glass_cols = kinds.map(|k| sc.color(with_alpha(kind_color(&tk, k), 0.28)));
    let glass_hot = kinds.map(|k| sc.color(with_alpha(kind_color(&tk, k), 0.6)));
    let slot = |k: GlyphKind| kinds.iter().position(|x| *x == k).unwrap_or(0);
    for t in &g.highlights {
        if !(highlights || t.hovered) {
            continue;
        }
        let i = slot(t.kind);
        let col = if t.hovered { glass_hot[i] } else { glass_cols[i] };
        for c in 0..3 {
            sc.glass_tri(t.p[c], t.n[c], col);
        }
    }
    for l in &g.lines {
        let width = if l.hovered { 2.6 } else { 1.7 };
        sc.line(l.a, l.b, line_cols[slot(l.kind)], width, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fx_fea_types::{WireLimits, WireMaterial, WireMeshSettings};

    /// A 100 x 10 x 10 mm box, two triangles per face, faces named F0..F5 (-x, +x, -y, +y, -z, +z).
    fn box_mesh() -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<u32>, Vec<String>) {
        let (sx, sy, sz) = (100.0f32, 10.0f32, 10.0f32);
        let mut pos = Vec::new();
        let mut nrm = Vec::new();
        let mut tris = Vec::new();
        let mut tf = Vec::new();
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            ([-1.0, 0.0, 0.0], [[0.0, 0.0, 0.0], [0.0, 0.0, sz], [0.0, sy, sz], [0.0, sy, 0.0]]),
            ([1.0, 0.0, 0.0], [[sx, 0.0, 0.0], [sx, sy, 0.0], [sx, sy, sz], [sx, 0.0, sz]]),
            ([0.0, -1.0, 0.0], [[0.0, 0.0, 0.0], [sx, 0.0, 0.0], [sx, 0.0, sz], [0.0, 0.0, sz]]),
            ([0.0, 1.0, 0.0], [[0.0, sy, 0.0], [0.0, sy, sz], [sx, sy, sz], [sx, sy, 0.0]]),
            ([0.0, 0.0, -1.0], [[0.0, 0.0, 0.0], [0.0, sy, 0.0], [sx, sy, 0.0], [sx, 0.0, 0.0]]),
            ([0.0, 0.0, 1.0], [[0.0, 0.0, sz], [sx, 0.0, sz], [sx, sy, sz], [0.0, sy, sz]]),
        ];
        for (f, (n, quad)) in faces.iter().enumerate() {
            let base = pos.len() as u32;
            for q in quad {
                pos.push(*q);
                nrm.push(*n);
            }
            tris.push([base, base + 1, base + 2]);
            tris.push([base, base + 2, base + 3]);
            tf.push(f as u32);
            tf.push(f as u32);
        }
        (pos, nrm, tris, tf, (0..6).map(|i| format!("F{i}")).collect())
    }

    fn study(constraints: Vec<WireConstraint>, loads: Vec<WireLoad>) -> FeaStudy {
        FeaStudy {
            id: "s".into(),
            name: "S".into(),
            body: "Body1".into(),
            material: WireMaterial { name: "Steel".into(), young_pa: 200e9, poisson: 0.3, density_kg_m3: None, yield_pa: None },
            mesh: WireMeshSettings::default(),
            constraints,
            loads,
            limits: WireLimits::default(),
        }
    }

    #[test]
    fn setup_glyphs_build_supports_loads_and_highlights() {
        let (pos, nrm, tris, tf, names) = box_mesh();
        let mesh = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let s = study(
            vec![WireConstraint::Fixed { name: "Clamp".into(), face_names: vec!["F0".into()] }],
            vec![
                WireLoad::ForceOnFaces { name: "Pull".into(), face_names: vec!["F1".into()], force_n: [1000.0, 0.0, 0.0] },
                WireLoad::Pressure { name: "P".into(), face_names: vec!["F5".into()], pressure_pa: 1e6 },
                WireLoad::Gravity { name: "G".into(), acceleration_m_s2: [0.0, 0.0, -9.81] },
                WireLoad::ForceOnFaces { name: "Ghost".into(), face_names: vec!["F99".into()], force_n: [0.0, 1.0, 0.0] },
            ],
        );
        let g = build_setup_glyphs(&mesh, &s, Hovered::default());

        // Fixed: 2 anchors on a 2-triangle face, 9 lines per pyramid, 2 highlight triangles.
        assert_eq!(g.count(GlyphKind::Support), (18, 2));
        // Force: 2 arrows of 5 lines each (shaft + 4 fins), 2 highlight triangles.
        assert_eq!(g.count(GlyphKind::Force), (10, 2));
        // Pressure: 2 arrows, 2 highlight triangles.
        assert_eq!(g.count(GlyphKind::Pressure), (10, 2));
        // Gravity: 1 arrow + 4 diamond lines, no highlight.
        assert_eq!(g.count(GlyphKind::Gravity), (9, 0));
        assert_eq!(g.missing_faces, vec!["F99".to_owned()]);

        // The pulling force starts on the +x face (x = 100) and points further +x.
        let shaft = g.lines.iter().find(|l| l.kind == GlyphKind::Force).unwrap();
        assert!((shaft.a[0] - 100.0).abs() < 1e-4 && shaft.b[0] > shaft.a[0]);
        // Positive pressure on +z points down onto the face (tip on the face, tail above).
        let p = g.lines.iter().find(|l| l.kind == GlyphKind::Pressure).unwrap();
        assert!((p.b[2] - 10.0).abs() < 1e-4 && p.a[2] > p.b[2]);
        // Gravity points down (-z) beside the box.
        let gr = g.lines.iter().find(|l| l.kind == GlyphKind::Gravity).unwrap();
        assert!(gr.b[2] < gr.a[2] && gr.a[0] > 100.0);
        // Highlights sit just outside their face.
        let h = g.highlights.iter().find(|t| t.kind == GlyphKind::Support).unwrap();
        assert!(h.p.iter().all(|p| p[0] < 0.0));

        // Hovering the load row marks only its glyphs hot.
        let hot = build_setup_glyphs(&mesh, &s, Hovered { bc: None, load: Some(0) });
        assert!(hot.lines.iter().filter(|l| l.kind == GlyphKind::Force).all(|l| l.hovered));
        assert!(hot.lines.iter().filter(|l| l.kind == GlyphKind::Support).all(|l| !l.hovered));

        // Draw: lines go on top, highlights into glass (only when asked or hovered).
        let mut sc = GpuScene::default();
        draw_setup_glyphs(&g, &mut sc, true);
        let line = solidcraft_viewport_gpu::view::LINE_SIZE;
        assert_eq!(sc.overlay.len() / line, g.lines.len());
        assert_eq!(sc.glass.len() / solidcraft_viewport_gpu::view::TRI_SIZE, 3 * g.highlights.len());
        let mut sc = GpuScene::default();
        draw_setup_glyphs(&hot, &mut sc, false);
        assert_eq!(sc.glass.len() / solidcraft_viewport_gpu::view::TRI_SIZE, 3 * 2);
    }

    #[test]
    fn setup_glyphs_survive_hostile_input() {
        let s = study(
            vec![WireConstraint::Displacement { name: "D".into(), face_names: vec!["F0".into()], values_m: [Some(0.0), None, None] }],
            vec![
                WireLoad::ForceOnFaces { name: "Zero".into(), face_names: vec!["F1".into()], force_n: [0.0; 3] },
                WireLoad::Pressure { name: "NaN".into(), face_names: vec!["F1".into()], pressure_pa: f64::NAN },
                WireLoad::Gravity { name: "None".into(), acceleration_m_s2: [0.0; 3] },
            ],
        );
        // Empty mesh: nothing, no panic.
        let empty = BodyMesh { positions: &[], normals: &[], tris: &[], tri_face: &[], face_names: &[] };
        let g = build_setup_glyphs(&empty, &s, Hovered::default());
        assert!(g.lines.is_empty() && g.highlights.is_empty());
        // Out-of-range indices and zero vectors are skipped.
        let pos = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let nrm = vec![[0.0; 3]; 3];
        let tris = vec![[0, 1, 2], [0, 1, 99]];
        let tf = vec![0, 7];
        let names = vec!["F0".to_owned(), "F1".to_owned()];
        let mesh = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let g = build_setup_glyphs(&mesh, &s, Hovered::default());
        assert_eq!(g.count(GlyphKind::Support).1, 1);
        assert_eq!(g.count(GlyphKind::Force).0, 0);
        assert_eq!(g.count(GlyphKind::Gravity).0, 0);
    }
}
