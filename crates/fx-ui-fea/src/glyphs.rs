//! 3D support & load glyphs and bound-face highlights for the active FEA study.
//!
//! Built once per `(session, doc_revision, study, hovered item)` from the live body's display
//! mesh (display only: nothing here decides anything about the model; axes and radii estimated
//! here only place a picture) and drawn as on-top lines plus translucent glass triangles, before
//! and after solving.
//!
//! A multi-body study draws every participating body's glyphs (each face reference on its own
//! body) and its bonded ties: the main faces in the accent colour, the secondary faces in the
//! success colour, joined by a link between the two patches.
//!
//! A nonlinear study's contact pairs (Phase 4A) draw their main faces in the warning colour and
//! their secondary faces in the accent colour, each with an arrow pressing into the face along
//! its normal (the two arrows oppose each other across the interface) and a gap tick of two
//! parallel bars between the patches.
//!
//! Thermal studies (Phase 3D) add a thermometer for a prescribed temperature, a wavy arrow for a
//! heat flux, drifting air waves for convection and a small sun for volumetric heat generation.
//!
//! A CFD result (Phase 5A) draws its streamlines as 3D polylines, each segment coloured by the
//! local airflow speed on a slow-to-fast ramp of theme colours.

use fx_fea_types::{FeaStudy, WireConstraint, WireFaceRef, WireLoad};
use solidcraft_engine::doc::ModelState;
use solidcraft_theme::Tokens;
use solidcraft_viewport_gpu::view::GpuScene;

/// Representative glyph anchors per bound face.
const SAMPLES_PER_FACE: usize = 4;
/// Arrows in a bearing load's fan, per bound face.
const BEARING_ARROWS: usize = 7;
/// Segments of a full glyph circle.
const RING_SEGMENTS: usize = 24;
const FRAC_1_SQRT_2: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Most triangles sampled when estimating a cylindrical face's axis and radius.
const AXIS_SAMPLES: usize = 64;

/// What a glyph stands for (sets its theme colour).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphKind {
    Support,
    Frictionless,
    Symmetry,
    Cylindrical,
    Force,
    Pressure,
    Gravity,
    Remote,
    Bearing,
    Centrifugal,
    /// A bonded tie's main faces.
    TieMain,
    /// A bonded tie's secondary faces.
    TieSecondary,
    /// A contact pair's main faces.
    ContactMain,
    /// A contact pair's secondary faces.
    ContactSecondary,
    /// A prescribed temperature (thermal studies).
    Temperature,
    /// A heat flux into (or out of) faces.
    HeatFlux,
    /// Convection to an ambient fluid.
    Convection,
    /// Volumetric heat generation.
    HeatGeneration,
    /// A drop test's rigid floor (a grid under the part).
    Floor,
    /// A contact pair's interface marker (a diamond and a chevron at each side's centroid).
    ContactInterface,
}

impl GlyphKind {
    /// Every kind, in palette order.
    pub const ALL: &[GlyphKind] = &[
        GlyphKind::Support,
        GlyphKind::Frictionless,
        GlyphKind::Symmetry,
        GlyphKind::Cylindrical,
        GlyphKind::Force,
        GlyphKind::Pressure,
        GlyphKind::Gravity,
        GlyphKind::Remote,
        GlyphKind::Bearing,
        GlyphKind::Centrifugal,
        GlyphKind::TieMain,
        GlyphKind::TieSecondary,
        GlyphKind::ContactMain,
        GlyphKind::ContactSecondary,
        GlyphKind::Temperature,
        GlyphKind::HeatFlux,
        GlyphKind::Convection,
        GlyphKind::HeatGeneration,
        GlyphKind::Floor,
        GlyphKind::ContactInterface,
    ];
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
    /// The hovered confirmed tie row.
    pub tie: Option<usize>,
    /// The hovered contact-pair row.
    pub contact: Option<usize>,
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
#[derive(Clone, Copy)]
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
    spread_anchors(mesh, tris, SAMPLES_PER_FACE)
}

/// Up to `samples` well-spread anchors over the triangles `tris` (see [`face_anchors`]).
fn spread_anchors(mesh: &BodyMesh<'_>, tris: &[usize], samples: usize) -> Vec<Anchor> {
    let mut cands: Vec<(Anchor, f32)> = Vec::with_capacity(tris.len());
    for &ti in tris {
        let Some(t) = mesh.tris.get(ti) else { continue };
        let (Some(&a), Some(&b), Some(&c)) =
            (mesh.positions.get(t[0] as usize), mesh.positions.get(t[1] as usize), mesh.positions.get(t[2] as usize))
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
    let mut chosen: Vec<usize> = Vec::with_capacity(samples);
    let first = cands.iter().enumerate().min_by(|(_, a), (_, b)| dist2(a.0.p, center).total_cmp(&dist2(b.0.p, center))).map_or(0, |(i, _)| i);
    chosen.push(first);
    while chosen.len() < samples.min(cands.len()) {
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

/// The unit circle in [`RING_SEGMENTS`] steps of 15° (a quarter turn per row), as exact constants: glyph arcs need no
/// platform trigonometry, so they draw the same on every machine.
const UNIT_CIRCLE: &[[f32; 2]] = &[
    [1.0, 0.0],
    [0.965_925_8, 0.258_819_04],
    [0.866_025_4, 0.5],
    [FRAC_1_SQRT_2, FRAC_1_SQRT_2],
    [0.5, 0.866_025_4],
    [0.258_819_04, 0.965_925_8],
    [0.0, 1.0],
    [-0.258_819_04, 0.965_925_8],
    [-0.5, 0.866_025_4],
    [-FRAC_1_SQRT_2, FRAC_1_SQRT_2],
    [-0.866_025_4, 0.5],
    [-0.965_925_8, 0.258_819_04],
    [-1.0, 0.0],
    [-0.965_925_8, -0.258_819_04],
    [-0.866_025_4, -0.5],
    [-FRAC_1_SQRT_2, -FRAC_1_SQRT_2],
    [-0.5, -0.866_025_4],
    [-0.258_819_04, -0.965_925_8],
    [0.0, -1.0],
    [0.258_819_04, -0.965_925_8],
    [0.5, -0.866_025_4],
    [FRAC_1_SQRT_2, -FRAC_1_SQRT_2],
    [0.866_025_4, -0.5],
    [0.965_925_8, -0.258_819_04],
];

/// `[cos, sin]` of `step` 15° steps.
fn unit_circle(step: i32) -> [f32; 2] {
    UNIT_CIRCLE.get(step.rem_euclid(RING_SEGMENTS as i32) as usize).copied().unwrap_or([1.0, 0.0])
}

/// The point `step` 15° steps round the circle of `radius` about `center` spanned by unit `u`, `v`.
fn circle_point(center: [f32; 3], u: [f32; 3], v: [f32; 3], radius: f32, step: i32) -> [f32; 3] {
    let [c, s] = unit_circle(step);
    add(center, add(scale(u, radius * c), scale(v, radius * s)))
}

/// An arc of `steps` 15° steps (negative turns the other way) about unit `axis` through
/// `center`, starting along `u`; with `head`, an arrowhead at its end shows the turning sense
/// (right-handed about `axis` for positive steps).
#[allow(clippy::too_many_arguments)]
fn arc(center: [f32; 3], axis: [f32; 3], radius: f32, steps: i32, head: bool, kind: GlyphKind, hovered: bool, out: &mut Vec<GlyphLine>) {
    let turns = steps.clamp(-(RING_SEGMENTS as i32), RING_SEGMENTS as i32);
    if !(radius.is_finite() && radius > 0.0) || turns == 0 {
        return;
    }
    let (u, v) = basis(axis);
    let sign = turns.signum();
    let mut prev = circle_point(center, u, v, radius, 0);
    for k in 1..=turns.abs() {
        let next = circle_point(center, u, v, radius, sign * k);
        out.push(GlyphLine { a: prev, b: next, kind, hovered });
        prev = next;
    }
    if head {
        // Tangent at the end: d/dθ of the circle, signed by the turning sense.
        let [c, s] = unit_circle(turns);
        let Some(t) = unit3(scale(add(scale(u, -s), scale(v, c)), sign as f32)) else { return };
        let back = sub(prev, scale(t, 0.35 * radius));
        let Some(radial) = unit3(sub(prev, center)) else { return };
        for fin in [radial, scale(radial, -1.0)] {
            out.push(GlyphLine { a: prev, b: add(back, scale(fin, 0.18 * radius)), kind, hovered });
        }
    }
}

/// A closed circle (see [`arc`]).
fn ring(center: [f32; 3], axis: [f32; 3], radius: f32, kind: GlyphKind, hovered: bool, out: &mut Vec<GlyphLine>) {
    arc(center, axis, radius, RING_SEGMENTS as i32, false, kind, hovered, out);
}

/// A roller support at `a`: a small roller wheel resting on the face and two short bars above it,
/// across the face: the face may slide in its own plane but not leave it.
fn roller(a: Anchor, h: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::Frictionless;
    let (u, v) = basis(a.n);
    let r = 0.2 * h;
    // The wheel stands on the face, its axle along `v`.
    ring(add(a.p, scale(a.n, r)), v, r, kind, hovered, out);
    for lift in [2.0 * r + 0.08 * h, 2.0 * r + 0.24 * h] {
        let mid = add(a.p, scale(a.n, lift));
        out.push(GlyphLine { a: sub(mid, scale(u, 0.45 * h)), b: add(mid, scale(u, 0.45 * h)), kind, hovered });
    }
}

/// A mirror-plane mark at `a`: a dashed square in the face plane, crossed corner to corner.
fn mirror_mark(a: Anchor, h: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::Symmetry;
    let (u, v) = basis(a.n);
    let c = add(a.p, scale(a.n, 0.03 * h));
    let half = 0.55 * h;
    let corner = |su: f32, sv: f32| add(c, add(scale(u, su * half), scale(v, sv * half)));
    let corners = [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)];
    for (i, &p) in corners.iter().enumerate() {
        let q = corners[(i + 1) % corners.len()];
        // Two dashes per side, leaving gaps at the corners and the middle.
        let at = |t: f32| add(p, scale(sub(q, p), t));
        out.push(GlyphLine { a: at(0.08), b: at(0.42), kind, hovered });
        out.push(GlyphLine { a: at(0.58), b: at(0.92), kind, hovered });
    }
    out.push(GlyphLine { a: corners[0], b: corners[2], kind, hovered });
    out.push(GlyphLine { a: corners[1], b: corners[3], kind, hovered });
}

/// A thermometer standing on the face at `a`: a bulb resting on the face, a two-rail stem along
/// the normal, its cap and three scale ticks.
fn thermometer(a: Anchor, h: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::Temperature;
    let (u, v) = basis(a.n);
    let r = 0.2 * h;
    let bulb = add(a.p, scale(a.n, r));
    ring(bulb, v, r, kind, hovered, out);
    let half = 0.07 * h;
    let (base, top) = (add(a.p, scale(a.n, 2.0 * r)), add(a.p, scale(a.n, 1.5 * h)));
    for side in [half, -half] {
        out.push(GlyphLine { a: add(base, scale(u, side)), b: add(top, scale(u, side)), kind, hovered });
    }
    out.push(GlyphLine { a: add(top, scale(u, half)), b: add(top, scale(u, -half)), kind, hovered });
    for t in [0.45f32, 0.7, 0.95] {
        let at = add(base, scale(sub(top, base), t));
        out.push(GlyphLine { a: add(at, scale(u, half)), b: add(at, scale(u, half + 0.12 * h)), kind, hovered });
    }
}

/// A zig-zag polyline from `from` along unit `dir` for `len`, swinging `amp` along unit `side`
/// in `waves` full waves; returns its end.
#[allow(clippy::too_many_arguments)]
fn zigzag(
    from: [f32; 3],
    dir: [f32; 3],
    side: [f32; 3],
    len: f32,
    amp: f32,
    waves: usize,
    kind: GlyphKind,
    hovered: bool,
    out: &mut Vec<GlyphLine>,
) -> [f32; 3] {
    let steps = 2 * waves.max(1);
    let mut prev = from;
    for k in 1..=steps {
        let t = k as f32 / steps as f32;
        let swing = if k == steps {
            0.0
        } else if k % 2 == 1 {
            amp
        } else {
            -amp
        };
        let next = add(add(from, scale(dir, len * t)), scale(side, swing));
        out.push(GlyphLine { a: prev, b: next, kind, hovered });
        prev = next;
    }
    prev
}

/// A heat-flux arrow at `a`: a wavy shaft ending in an arrowhead on the face for heat flowing in
/// (positive flux), or leaving the face for heat flowing out.
fn heat_flux_mark(a: Anchor, h: f32, inward: bool, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::HeatFlux;
    let (u, _) = basis(a.n);
    let len = 1.5 * h;
    let head = 0.3 * h;
    let outside = add(a.p, scale(a.n, len));
    if inward {
        let shaft_end = zigzag(outside, scale(a.n, -1.0), u, len - head, 0.1 * h, 2, kind, hovered, out);
        arrow(shaft_end, a.p, head, 0.13 * h, kind, hovered, out);
    } else {
        let shaft_end = zigzag(a.p, a.n, u, len - head, 0.1 * h, 2, kind, hovered, out);
        arrow(shaft_end, outside, head, 0.13 * h, kind, hovered, out);
    }
}

/// Convection at `a`: two air waves drifting across the face above it, the upper one ending in
/// an arrowhead, and a short stub joining them to the face.
fn convection_mark(a: Anchor, h: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::Convection;
    let (u, _) = basis(a.n);
    let len = 1.3 * h;
    for (lift, tip) in [(0.45f32, false), (0.85, true)] {
        let start = add(add(a.p, scale(a.n, lift * h)), scale(u, -0.5 * len));
        let end = zigzag(start, u, a.n, len, 0.08 * h, 3, kind, hovered, out);
        if tip {
            for fin in [a.n, scale(a.n, -1.0)] {
                out.push(GlyphLine { a: end, b: add(sub(end, scale(u, 0.22 * h)), scale(fin, 0.1 * h)), kind, hovered });
            }
        }
    }
    out.push(GlyphLine { a: a.p, b: add(a.p, scale(a.n, 0.3 * h)), kind, hovered });
}

/// Volumetric heat generation: a small sun (a ring and eight rays) beside the body's box at
/// `center`, facing `axis`.
fn sun_mark(center: [f32; 3], axis: [f32; 3], r: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::HeatGeneration;
    ring(center, axis, r, kind, hovered, out);
    let (u, v) = basis(axis);
    for step in (0..RING_SEGMENTS as i32).step_by(3) {
        out.push(GlyphLine { a: circle_point(center, u, v, 1.35 * r, step), b: circle_point(center, u, v, 1.9 * r, step), kind, hovered });
    }
}

/// Triangles of the faces `names`, with the names the body lacks.
fn face_tris<'n>(names: &'n [String], mesh: &BodyMesh<'_>, by_face: &[Vec<usize>]) -> (Vec<usize>, Vec<&'n String>) {
    let mut tris = Vec::new();
    let mut missing = Vec::new();
    for name in names {
        match mesh.face_names.iter().position(|n| n == name).and_then(|f| by_face.get(f)) {
            Some(list) => tris.extend_from_slice(list),
            None => missing.push(name),
        }
    }
    (tris, missing)
}

/// A patch of bound triangles, reduced for placing a glyph: area centroid, sampled triangle
/// centroids with their unit normals, and the patch's vertex positions.
struct Patch {
    centroid: [f32; 3],
    samples: Vec<([f32; 3], [f32; 3])>,
    points: Vec<[f32; 3]>,
}

fn patch(mesh: &BodyMesh<'_>, tris: &[usize]) -> Option<Patch> {
    let mut sum = [0.0f32; 3];
    let mut weight = 0.0f32;
    let mut samples = Vec::new();
    let mut points = Vec::new();
    let stride = (tris.len() / AXIS_SAMPLES).max(1);
    for (k, &ti) in tris.iter().enumerate() {
        let Some(t) = mesh.tris.get(ti) else { continue };
        let (Some(&a), Some(&b), Some(&c)) =
            (mesh.positions.get(t[0] as usize), mesh.positions.get(t[1] as usize), mesh.positions.get(t[2] as usize))
        else {
            continue;
        };
        let geo = cross3(sub(b, a), sub(c, a));
        let area = 0.5 * length3(geo);
        let centroid = scale(add(add(a, b), c), 1.0 / 3.0);
        if area.is_finite() {
            sum = add(sum, scale(centroid, area));
            weight += area;
        }
        points.extend([a, b, c]);
        if k % stride == 0 {
            let mut nsum = [0.0f32; 3];
            for &i in t {
                if let Some(&n) = mesh.normals.get(i as usize) {
                    nsum = add(nsum, n);
                }
            }
            if let Some(n) = unit3(nsum).or_else(|| unit3(geo)) {
                samples.push((centroid, n));
            }
        }
    }
    if points.is_empty() {
        return None;
    }
    let centroid = if weight > 0.0 && weight.is_finite() {
        scale(sum, 1.0 / weight)
    } else {
        scale(points.iter().fold([0.0f32; 3], |acc, p| add(acc, *p)), 1.0 / points.len() as f32)
    };
    Some(Patch { centroid, samples, points })
}

impl Patch {
    /// The patch's mean unit normal.
    fn mean_normal(&self) -> Option<[f32; 3]> {
        unit3(self.samples.iter().fold([0.0f32; 3], |acc, (_, n)| add(acc, *n)))
    }

    /// The axis of a cylinder-like patch: across its two most different normals (`given` wins);
    /// a flat patch falls back to its normal.
    fn axis(&self, given: Option<[f64; 3]>) -> Option<[f32; 3]> {
        if let Some(a) = given.map(to_f32).and_then(unit3) {
            return Some(a);
        }
        let mut best = ([0.0f32; 3], 0.0f32);
        for (i, (_, ni)) in self.samples.iter().enumerate() {
            for (_, nj) in self.samples.iter().skip(i + 1) {
                let c = cross3(*ni, *nj);
                let len = length3(c);
                if len > best.1 {
                    best = (c, len);
                }
            }
        }
        if best.1 > 0.05 { unit3(best.0) } else { self.mean_normal() }
    }

    /// Mean distance of the patch's points from the line through `center` along unit `axis`, and
    /// the half-length of the patch along it.
    fn radius_and_half_length(&self, center: [f32; 3], axis: [f32; 3]) -> (f32, f32) {
        let mut r_sum = 0.0f32;
        let mut half = 0.0f32;
        for p in &self.points {
            let d = sub(*p, center);
            let along = dot3(d, axis);
            r_sum += length3(sub(d, scale(axis, along)));
            half = half.max(along.abs());
        }
        (r_sum / self.points.len().max(1) as f32, half)
    }
}

fn to_f32(v: [f64; 3]) -> [f32; 3] {
    [v[0] as f32, v[1] as f32, v[2] as f32]
}

/// Metres on the wire to display millimetres.
fn m_to_mm(v: [f64; 3]) -> [f32; 3] {
    to_f32([v[0] * 1000.0, v[1] * 1000.0, v[2] * 1000.0])
}

/// A cylindrical support: the axis line through the bound faces, a ring at each end and radial
/// ticks around the middle.
fn cylinder_marks(p: &Patch, origin: Option<[f32; 3]>, axis: [f32; 3], h: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::Cylindrical;
    let center = origin.unwrap_or(p.centroid);
    let (r, half) = p.radius_and_half_length(center, axis);
    let r = if r > 1e-6 { r } else { 0.6 * h };
    let reach = half + 0.6 * h;
    out.push(GlyphLine { a: sub(center, scale(axis, reach)), b: add(center, scale(axis, reach)), kind, hovered });
    for end in [-half, half] {
        ring(add(center, scale(axis, end)), axis, 1.08 * r, kind, hovered, out);
    }
    let (u, v) = basis(axis);
    for dir in [u, v, scale(u, -1.0), scale(v, -1.0)] {
        out.push(GlyphLine { a: add(center, scale(dir, 1.08 * r)), b: add(center, scale(dir, 1.08 * r + 0.5 * h)), kind, hovered });
    }
}

/// A remote load: a marker at the remote point, leader lines to the loaded faces, the force arrow
/// and a curved moment arrow about the moment vector.
#[allow(clippy::too_many_arguments)]
fn remote_marks(point: [f32; 3], leaders: &[[f32; 3]], force: [f32; 3], moment: [f32; 3], h: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let kind = GlyphKind::Remote;
    let m = 0.25 * h;
    for axis in [[m, 0.0, 0.0], [0.0, m, 0.0], [0.0, 0.0, m]] {
        out.push(GlyphLine { a: sub(point, axis), b: add(point, axis), kind, hovered });
    }
    for &target in leaders {
        if length3(sub(target, point)) > 1e-6 {
            out.push(GlyphLine { a: point, b: target, kind, hovered });
        }
    }
    if let Some(d) = unit3(force) {
        arrow(point, add(point, scale(d, 1.8 * h)), 0.35 * h, 0.15 * h, kind, hovered, out);
    }
    if let Some(axis) = unit3(moment) {
        // The moment vector as a short double-headed stem, and a 270° arc turning about it.
        arrow(point, add(point, scale(axis, 1.2 * h)), 0.25 * h, 0.1 * h, kind, hovered, out);
        arc(add(point, scale(axis, 0.6 * h)), axis, 0.7 * h, 18, true, kind, hovered, out);
    }
}

/// Build glyphs and highlights for `study` over a body's display mesh: the supports and loads
/// its analysis uses (structural, thermal or both).
#[must_use]
pub fn build_setup_glyphs(mesh: &BodyMesh<'_>, study: &FeaStudy, hovered: Hovered) -> SetupGlyphs {
    let mut out = build_body_glyphs(mesh, study, hovered);
    if let Some((n, offset_mm)) = drop_floor(study) {
        out.lines.extend(drop_floor_grid(mesh.positions, n, offset_mm));
    }
    out
}

/// A drop test's floor: its outward unit normal and the part's clearance above it (display
/// millimetres); `None` for another study kind or an unusable normal.
fn drop_floor(study: &FeaStudy) -> Option<([f32; 3], f32)> {
    let fx_fea_types::WireAnalysisType::DropTest { floor_normal, floor_offset_m, .. } = study.analysis else { return None };
    let n = unit3(floor_normal.map(|c| c as f32)).filter(|n| finite3(*n))?;
    let offset = (floor_offset_m * 1000.0) as f32;
    Some((n, if offset.is_finite() { offset.max(0.0) } else { 0.0 }))
}

/// Lines across the floor grid each way: five cells by five.
pub const FLOOR_GRID_LINES: usize = 6;
/// The floor grid's width as a multiple of the part's widest extent across the floor.
pub const FLOOR_GRID_SPAN: f32 = 2.5;

/// A drop test's rigid floor as a [`FLOOR_GRID_LINES`]-line grid each way under `positions`
/// (display millimetres): in the plane with outward unit normal `n` at the part's lowest point
/// along `n` less `offset_mm`, centred under the part and [`FLOOR_GRID_SPAN`] times its widest
/// extent across. Empty with no finite position.
#[must_use]
pub fn drop_floor_grid(positions: &[[f32; 3]], n: [f32; 3], offset_mm: f32) -> Vec<GlyphLine> {
    let (u, v) = basis(n);
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in positions.iter().filter(|p| finite3(**p)) {
        let proj = [dot3(*p, u), dot3(*p, v), dot3(*p, n)];
        for k in 0..3 {
            lo[k] = lo[k].min(proj[k]);
            hi[k] = hi[k].max(proj[k]);
        }
    }
    if !(finite3(lo) && finite3(hi)) {
        return Vec::new();
    }
    let width = (hi[0] - lo[0]).max(hi[1] - lo[1]);
    let half = 0.5 * FLOOR_GRID_SPAN * if width > 0.0 { width } else { 1.0 };
    let level = lo[2] - offset_mm;
    let centre = add(add(scale(u, 0.5 * (lo[0] + hi[0])), scale(v, 0.5 * (lo[1] + hi[1]))), scale(n, level));
    let at = |a: f32, b: f32| add(centre, add(scale(u, a), scale(v, b)));
    let steps = FLOOR_GRID_LINES.saturating_sub(1).max(1) as f32;
    let mut out = Vec::with_capacity(2 * FLOOR_GRID_LINES);
    for i in 0..FLOOR_GRID_LINES {
        let t = -half + 2.0 * half * i as f32 / steps;
        out.push(GlyphLine { a: at(t, -half), b: at(t, half), kind: GlyphKind::Floor, hovered: false });
        out.push(GlyphLine { a: at(-half, t), b: at(half, t), kind: GlyphKind::Floor, hovered: false });
    }
    out.retain(|l| finite3(l.a) && finite3(l.b));
    out
}

/// A contact interface marker at a contact side's centroid: a diamond in the face's plane and a
/// chevron pointing into the face along its outward normal `normal`, `size` across.
fn contact_interface_marker(centroid: [f32; 3], normal: [f32; 3], size: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let (u, v) = basis(normal);
    let kind = GlyphKind::ContactInterface;
    let lift = add(centroid, scale(normal, 0.25 * size));
    let corners = [scale(u, size), scale(v, size), scale(u, -size), scale(v, -size)].map(|d| add(lift, d));
    for k in 0..4 {
        out.push(GlyphLine { a: corners[k], b: corners[(k + 1) % 4], kind, hovered });
    }
    // The chevron: two strokes meeting at the tip just off the face.
    let tip = add(centroid, scale(normal, 0.4 * size));
    let back = add(centroid, scale(normal, 1.4 * size));
    for side in [scale(u, 0.6 * size), scale(u, -0.6 * size)] {
        out.push(GlyphLine { a: add(back, side), b: tip, kind, hovered });
    }
}

/// [`build_setup_glyphs`] without the drop test floor (a multi-body study draws it once, under
/// every body).
fn build_body_glyphs(mesh: &BodyMesh<'_>, study: &FeaStudy, hovered: Hovered) -> SetupGlyphs {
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
    let mid = scale(add(lo, hi), 0.5);

    // Triangles of each face, by face index.
    let mut by_face: Vec<Vec<usize>> = vec![Vec::new(); mesh.face_names.len()];
    for (ti, &f) in mesh.tri_face.iter().enumerate() {
        if let Some(list) = by_face.get_mut(f as usize) {
            list.push(ti);
        }
    }

    // Highlights the faces `names` and returns their triangles (missing names are noted).
    let highlight = |names: &[String], kind: GlyphKind, hovered: bool, out: &mut SetupGlyphs| -> Vec<usize> {
        let (tris, missing) = face_tris(names, mesh, &by_face);
        for name in missing {
            if !out.missing_faces.contains(name) {
                out.missing_faces.push(name.clone());
            }
        }
        for &ti in &tris {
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
        tris
    };
    // Highlights the faces and returns well-spread anchors on each.
    let faces_for = |names: &[String], kind: GlyphKind, hovered: bool, out: &mut SetupGlyphs| -> Vec<Anchor> {
        let mut anchors = Vec::new();
        for name in names {
            let tris = highlight(std::slice::from_ref(name), kind, hovered, out);
            anchors.extend(face_anchors(mesh, &tris));
        }
        anchors
    };

    // Items the analysis does not use (supports of a pure thermal study, thermal items of a
    // structural one) are kept in the study but not drawn.
    let (structural, thermal) = (study.analysis.uses_structural(), study.analysis.uses_thermal());
    let used = |is_thermal: bool| if is_thermal { thermal } else { structural };
    for (i, c) in study.constraints.iter().enumerate().filter(|(_, c)| used(c.is_thermal())) {
        let hov = hovered.bc == Some(i);
        match c {
            WireConstraint::Fixed { face_names, .. } | WireConstraint::Displacement { face_names, .. } => {
                for a in faces_for(face_names, GlyphKind::Support, hov, &mut out) {
                    clamp_pyramid(a, h, hov, &mut out.lines);
                }
            }
            WireConstraint::Frictionless { face_names, .. } => {
                for a in faces_for(face_names, GlyphKind::Frictionless, hov, &mut out) {
                    roller(a, h, hov, &mut out.lines);
                }
            }
            WireConstraint::Symmetry { face_names, normal, .. } => {
                let given = normal.map(to_f32).and_then(unit3);
                for mut a in faces_for(face_names, GlyphKind::Symmetry, hov, &mut out) {
                    if let Some(n) = given {
                        a.n = if dot3(n, a.n) < 0.0 { scale(n, -1.0) } else { n };
                    }
                    mirror_mark(a, h, hov, &mut out.lines);
                }
            }
            WireConstraint::Cylindrical { face_names, origin_m, axis, .. } => {
                let tris = highlight(face_names, GlyphKind::Cylindrical, hov, &mut out);
                if let Some(p) = patch(mesh, &tris)
                    && let Some(ax) = p.axis(*axis)
                {
                    cylinder_marks(&p, origin_m.map(m_to_mm).filter(|o| finite3(*o)), ax, h, hov, &mut out.lines);
                }
            }
            WireConstraint::Temperature { face_names, temperature_c, .. } => {
                let anchors = faces_for(face_names, GlyphKind::Temperature, hov, &mut out);
                if !temperature_c.is_finite() {
                    continue;
                }
                for a in anchors {
                    thermometer(a, h, hov, &mut out.lines);
                }
            }
        }
    }

    for (i, load) in study.loads.iter().enumerate().filter(|(_, l)| used(l.is_thermal())) {
        let hov = hovered.load == Some(i);
        match load {
            WireLoad::ForceOnFaces { face_names, force_n, .. } => {
                let anchors = faces_for(face_names, GlyphKind::Force, hov, &mut out);
                let Some(d) = unit3(to_f32(*force_n)) else { continue };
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
                let Some(d) = unit3(to_f32(*acceleration_m_s2)) else { continue };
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
            WireLoad::RemoteLoad { face_names, point_m, force_n, moment_n_m, .. } => {
                let mut leaders = Vec::new();
                let mut all_tris = Vec::new();
                for name in face_names {
                    let tris = highlight(std::slice::from_ref(name), GlyphKind::Remote, hov, &mut out);
                    if let Some(p) = patch(mesh, &tris) {
                        leaders.push(p.centroid);
                    }
                    all_tris.extend(tris);
                }
                let point = match point_m {
                    Some(p) => Some(m_to_mm(*p)),
                    None => patch(mesh, &all_tris).map(|p| p.centroid),
                };
                if let Some(point) = point.filter(|p| finite3(*p)) {
                    remote_marks(point, &leaders, to_f32(*force_n), to_f32(*moment_n_m), h, hov, &mut out.lines);
                }
            }
            WireLoad::BearingLoad { face_names, origin_m, axis, force_n, .. } => {
                let tris = highlight(face_names, GlyphKind::Bearing, hov, &mut out);
                let Some(d) = unit3(to_f32(*force_n)) else { continue };
                let Some(p) = patch(mesh, &tris) else { continue };
                let Some(ax) = p.axis(*axis) else { continue };
                let center = origin_m.map(m_to_mm).filter(|o| finite3(*o)).unwrap_or(p.centroid);
                // The loaded half: triangles whose radial direction faces along the load.
                let loaded: Vec<usize> = tris
                    .iter()
                    .copied()
                    .filter(|&ti| {
                        let Some(t) = mesh.tris.get(ti) else { return false };
                        let pts: Vec<[f32; 3]> = t.iter().filter_map(|&i| mesh.positions.get(i as usize).copied()).collect();
                        if pts.len() != 3 {
                            return false;
                        }
                        let c = scale(add(add(pts[0], pts[1]), pts[2]), 1.0 / 3.0);
                        let rel = sub(c, center);
                        dot3(sub(rel, scale(ax, dot3(rel, ax))), d) > 0.0
                    })
                    .collect();
                // A flat or odd face has no loaded half: spread the arrows over all of it.
                let loaded = if loaded.is_empty() { tris } else { loaded };
                let len = 1.3 * h;
                for a in spread_anchors(mesh, &loaded, BEARING_ARROWS) {
                    // Longest where the load bears straight on the wall, as a cosine fan.
                    let rel = sub(a.p, center);
                    let radial = unit3(sub(rel, scale(ax, dot3(rel, ax)))).unwrap_or(d);
                    let w = dot3(radial, d).clamp(0.0, 1.0);
                    let l = len * (0.35 + 0.65 * w);
                    arrow(sub(a.p, scale(d, l)), a.p, 0.3 * h, 0.12 * h, GlyphKind::Bearing, hov, &mut out.lines);
                }
            }
            WireLoad::Centrifugal { angular_velocity_rad_s, point_m, axis, .. } => {
                let Some(ax) = unit3(to_f32(*axis)) else { continue };
                if !(angular_velocity_rad_s.is_finite() && *angular_velocity_rad_s != 0.0) {
                    continue;
                }
                let pivot = m_to_mm(*point_m);
                if !finite3(pivot) {
                    continue;
                }
                // The axis through the pivot, past the body's box on both sides.
                let rel = sub(mid, pivot);
                let along = dot3(rel, ax);
                let reach = 0.5 * diag + 0.15 * diag;
                let foot = add(pivot, scale(ax, along));
                let tail = sub(foot, scale(ax, reach));
                let tip = add(foot, scale(ax, reach));
                arrow(tail, tip, 0.05 * diag, 0.02 * diag, GlyphKind::Centrifugal, hov, &mut out.lines);
                // The spin arc beside the box, turning the way the body spins.
                let steps = if *angular_velocity_rad_s > 0.0 { 19 } else { -19 };
                arc(sub(tip, scale(ax, 0.1 * diag)), ax, 0.1 * diag, steps, true, GlyphKind::Centrifugal, hov, &mut out.lines);
            }
            WireLoad::HeatFlux { face_names, flux_w_m2, .. } => {
                let anchors = faces_for(face_names, GlyphKind::HeatFlux, hov, &mut out);
                if !(flux_w_m2.is_finite() && *flux_w_m2 != 0.0) {
                    continue;
                }
                for a in anchors {
                    heat_flux_mark(a, h, *flux_w_m2 > 0.0, hov, &mut out.lines);
                }
            }
            WireLoad::Convection { face_names, film_w_m2_k, ambient_temp_c, .. } => {
                let anchors = faces_for(face_names, GlyphKind::Convection, hov, &mut out);
                if !(film_w_m2_k.is_finite() && *film_w_m2_k > 0.0 && ambient_temp_c.is_finite()) {
                    continue;
                }
                for a in anchors {
                    convection_mark(a, h, hov, &mut out.lines);
                }
            }
            WireLoad::HeatGeneration { power_w_m3, .. } => {
                if !(power_w_m3.is_finite() && *power_w_m3 != 0.0) {
                    continue;
                }
                // Beside the box on the -x side (gravity's arrow stands on the +x side).
                let center = [lo[0] - 0.1 * diag, 0.5 * (lo[1] + hi[1]), hi[2]];
                sun_mark(center, [0.0, 0.0, 1.0], 0.035 * diag, hov, &mut out.lines);
            }
        }
    }
    // Hostile parameters must never reach the GPU as NaN or infinite vertices.
    out.lines.retain(|l| finite3(l.a) && finite3(l.b));
    out.highlights.retain(|t| t.p.iter().all(|p| finite3(*p)));
    out
}

fn finite3(p: [f32; 3]) -> bool {
    p.iter().all(|c| c.is_finite())
}

/// `study` as seen from its body `body`: every face-bound item keeps only its faces on that body
/// (as plain names), body loads (gravity, spin) draw once, on the first body, and heat
/// generation draws on the body it names (on every body when it names none). Item order is kept
/// so hover indices still match.
#[must_use]
pub fn study_on_body(study: &FeaStudy, body: u32) -> FeaStudy {
    let mut out = study.clone();
    let on_body = |refs: Vec<WireFaceRef>| -> Vec<String> { refs.into_iter().filter(|r| r.body == body).map(|r| r.face).collect() };
    for c in &mut out.constraints {
        let faces = on_body(c.resolved_face_refs());
        let (names, refs) = c.faces_mut();
        *names = faces;
        refs.clear();
    }
    for load in &mut out.loads {
        let faces = on_body(load.resolved_face_refs());
        if let WireLoad::HeatGeneration { body: named, power_w_m3, .. } = load {
            if named.is_some_and(|b| b != body) {
                *power_w_m3 = 0.0;
            }
            continue;
        }
        match load.faces_mut() {
            Some((names, refs)) => {
                *names = faces;
                refs.clear();
            }
            None if body > 0 => match load {
                // A zero vector or rate draws nothing (the item keeps its index).
                WireLoad::Gravity { acceleration_m_s2, .. } => *acceleration_m_s2 = [0.0; 3],
                WireLoad::Centrifugal { angular_velocity_rad_s, .. } => *angular_velocity_rad_s = 0.0,
                _ => {}
            },
            None => {}
        }
    }
    out.ties.clear();
    out.contacts.clear();
    out.bodies.clear();
    out
}

/// One face pair drawn across bodies: a bonded tie or a contact pair.
struct PairItem<'s> {
    main: &'s [WireFaceRef],
    secondary: &'s [WireFaceRef],
    /// Glyph kinds of the main and secondary sides.
    kinds: (GlyphKind, GlyphKind),
    hovered: bool,
    contact: bool,
}

/// Where one drawn side of a pair item sits: its patch centroid and mean outward normal.
struct SideMark {
    item: usize,
    main: bool,
    centroid: [f32; 3],
    normal: Option<[f32; 3]>,
}

/// The bonded ties, then the contact pairs, of `study` as pair items (in that order).
fn pair_items(study: &FeaStudy, hovered: Hovered) -> Vec<PairItem<'_>> {
    let ties = study.ties.iter().enumerate().map(|(i, t)| PairItem {
        main: &t.main,
        secondary: &t.secondary,
        kinds: (GlyphKind::TieMain, GlyphKind::TieSecondary),
        hovered: hovered.tie == Some(i),
        contact: false,
    });
    let contacts = study.contacts.iter().enumerate().map(|(i, c)| PairItem {
        main: &c.main,
        secondary: &c.secondary,
        kinds: (GlyphKind::ContactMain, GlyphKind::ContactSecondary),
        hovered: hovered.contact == Some(i),
        contact: true,
    });
    ties.chain(contacts).collect()
}

/// Highlight the sides on `body` of every pair item and mark each: a small cross for a tie side,
/// an arrow pressing into the face for a contact side. Returns each drawn side's mark.
fn pair_side_glyphs(mesh: &BodyMesh<'_>, items: &[PairItem<'_>], body: u32, out: &mut SetupGlyphs) -> Vec<SideMark> {
    let mut marks = Vec::new();
    let diag = mesh_diagonal(mesh);
    if !(diag.is_finite() && diag > 0.0) {
        return marks;
    }
    let lift = 0.003 * diag;
    let mut by_face: Vec<Vec<usize>> = vec![Vec::new(); mesh.face_names.len()];
    for (ti, &f) in mesh.tri_face.iter().enumerate() {
        if let Some(list) = by_face.get_mut(f as usize) {
            list.push(ti);
        }
    }
    for (i, item) in items.iter().enumerate() {
        let hov = item.hovered;
        for (side, kind, main) in [(item.main, item.kinds.0, true), (item.secondary, item.kinds.1, false)] {
            let names: Vec<String> = side.iter().filter(|r| r.body == body).map(|r| r.face.clone()).collect();
            if names.is_empty() {
                continue;
            }
            let (tris, missing) = face_tris(&names, mesh, &by_face);
            for name in missing {
                if !out.missing_faces.contains(name) {
                    out.missing_faces.push(name.clone());
                }
            }
            for &ti in &tris {
                let Some(t) = mesh.tris.get(ti) else { continue };
                let corner = |i: u32| -> Option<([f32; 3], [f32; 3])> {
                    let p = *mesh.positions.get(i as usize)?;
                    let n = mesh.normals.get(i as usize).copied().and_then(unit3).unwrap_or([0.0, 0.0, 1.0]);
                    Some((add(p, scale(n, lift)), n))
                };
                if let (Some(a), Some(b), Some(c)) = (corner(t[0]), corner(t[1]), corner(t[2])) {
                    out.highlights.push(GlyphTri { p: [a.0, b.0, c.0], n: [a.1, b.1, c.1], kind, hovered: hov });
                }
            }
            let Some(p) = patch(mesh, &tris) else { continue };
            let normal = p.mean_normal();
            if item.contact {
                // An arrow pressing into the face along its normal: the two sides' arrows oppose.
                let n = normal.unwrap_or([0.0, 0.0, 1.0]);
                let len = 0.08 * diag;
                arrow(add(p.centroid, scale(n, len)), p.centroid, 0.3 * len, 0.15 * len, kind, hov, &mut out.lines);
                contact_interface_marker(p.centroid, n, 0.025 * diag, hov, &mut out.lines);
            } else {
                // A small cross marks each side's patch so a tie reads even without highlights.
                let r = 0.03 * diag;
                let (u, v) = normal.map_or(([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), basis);
                for d in [u, v] {
                    out.lines.push(GlyphLine { a: sub(p.centroid, scale(d, r)), b: add(p.centroid, scale(d, r)), kind, hovered: hov });
                }
            }
            marks.push(SideMark { item: i, main, centroid: p.centroid, normal });
        }
    }
    marks
}

/// A contact pair's gap tick between its main patch at `a` and secondary patch at `b`: two
/// parallel bars across the gap, one per side's colour. `fallback` orients it when the patches
/// meet (the main face's normal).
fn gap_tick(a: [f32; 3], b: [f32; 3], fallback: Option<[f32; 3]>, size: f32, hovered: bool, out: &mut Vec<GlyphLine>) {
    let Some(d) = unit3(sub(b, a)).or_else(|| fallback.and_then(unit3)) else { return };
    let (u, _) = basis(d);
    let mid = scale(add(a, b), 0.5);
    let half_gap = 0.25 * size;
    for (offset, kind) in [(-half_gap, GlyphKind::ContactMain), (half_gap, GlyphKind::ContactSecondary)] {
        let c = add(mid, scale(d, offset));
        out.push(GlyphLine { a: sub(c, scale(u, size)), b: add(c, scale(u, size)), kind, hovered });
    }
}

/// The diagonal of a mesh's bounding box.
fn mesh_diagonal(mesh: &BodyMesh<'_>) -> f32 {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in mesh.positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    length3(sub(hi, lo))
}

/// Glyphs of `study` over the bodies `meshes` (in study body order): each body's own items and
/// tie and contact sides, then a link between every tie's main and secondary patches and a gap
/// tick between every contact pair's.
#[must_use]
pub fn build_multibody_glyphs(meshes: &[Option<BodyMesh<'_>>], study: &FeaStudy, hovered: Hovered) -> SetupGlyphs {
    let mut out = SetupGlyphs::default();
    let items = pair_items(study, hovered);
    let mut marks = Vec::new();
    let mut size = 0.0f32;
    for (b, mesh) in meshes.iter().enumerate() {
        let (Some(mesh), Ok(body)) = (mesh, u32::try_from(b)) else { continue };
        let g = build_body_glyphs(mesh, &study_on_body(study, body), hovered);
        out.lines.extend(g.lines);
        out.highlights.extend(g.highlights);
        for name in g.missing_faces {
            if !out.missing_faces.contains(&name) {
                out.missing_faces.push(name);
            }
        }
        let diag = mesh_diagonal(mesh);
        if diag.is_finite() {
            size = size.max(0.03 * diag);
        }
        marks.extend(pair_side_glyphs(mesh, &items, body, &mut out));
    }
    for (i, item) in items.iter().enumerate() {
        let main = marks.iter().find(|m| m.item == i && m.main);
        let secondary = marks.iter().find(|m| m.item == i && !m.main);
        let (Some(a), Some(b)) = (main, secondary) else { continue };
        if item.contact {
            gap_tick(a.centroid, b.centroid, a.normal, size, item.hovered, &mut out.lines);
        } else {
            let mid = scale(add(a.centroid, b.centroid), 0.5);
            out.lines.push(GlyphLine { a: a.centroid, b: mid, kind: item.kinds.0, hovered: item.hovered });
            out.lines.push(GlyphLine { a: mid, b: b.centroid, kind: item.kinds.1, hovered: item.hovered });
        }
    }
    if let Some((n, offset_mm)) = drop_floor(study) {
        let all: Vec<[f32; 3]> = meshes.iter().flatten().flat_map(|m| m.positions.iter().copied()).collect();
        out.lines.extend(drop_floor_grid(&all, n, offset_mm));
    }
    out.lines.retain(|l| finite3(l.a) && finite3(l.b));
    out.highlights.retain(|t| t.p.iter().all(|p| finite3(*p)));
    out
}

/// A world body's display mesh as plain arrays (owned).
struct OwnedMesh {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    tris: Vec<[u32; 3]>,
    tri_face: Vec<u32>,
    names: std::sync::Arc<Vec<String>>,
}

impl OwnedMesh {
    fn of(world: &ModelState, name: &str) -> Option<Self> {
        let mb = world.body(name)?;
        let mesh = mb.mesh();
        Some(Self {
            positions: mesh.positions.iter().map(|p| p.to_f32()).collect(),
            normals: mesh.normals.iter().map(|n| n.to_f32()).collect(),
            tris: mesh.triangle_indices().to_vec(),
            tri_face: mesh.tri_face.clone(),
            names: solidcraft_engine::doc::naming::face_names(mb),
        })
    }

    fn view(&self) -> BodyMesh<'_> {
        BodyMesh { positions: &self.positions, normals: &self.normals, tris: &self.tris, tri_face: &self.tri_face, face_names: &self.names }
    }
}

/// Build glyphs for `study` from the live world state. `body_names` are the world names of the
/// study's bodies in order (`None` for a body that no longer resolves); a single-body study given
/// none uses its own `body`. `None` when no body exists.
#[must_use]
pub fn build_from_world(world: &ModelState, body_names: &[Option<String>], study: &FeaStudy, hovered: Hovered) -> Option<SetupGlyphs> {
    if !study.is_multibody() {
        let name = match body_names.first() {
            Some(name) => name.as_deref()?,
            None => study.body.as_str(),
        };
        let mesh = OwnedMesh::of(world, name)?;
        return Some(build_setup_glyphs(&mesh.view(), study, hovered));
    }
    let owned: Vec<Option<OwnedMesh>> = body_names.iter().map(|n| n.as_deref().and_then(|n| OwnedMesh::of(world, n))).collect();
    if owned.iter().all(Option::is_none) {
        return None;
    }
    let views: Vec<Option<BodyMesh<'_>>> = owned.iter().map(|m| m.as_ref().map(OwnedMesh::view)).collect();
    Some(build_multibody_glyphs(&views, study, hovered))
}

fn kind_color(tk: &Tokens, kind: GlyphKind) -> egui::Color32 {
    match kind {
        GlyphKind::Support => tk.form_success,
        GlyphKind::Frictionless => tk.sheet_ink,
        GlyphKind::Symmetry => tk.surface_accent,
        GlyphKind::Cylindrical => tk.mesh_accent,
        GlyphKind::Force => tk.warning,
        GlyphKind::Pressure => tk.error,
        GlyphKind::Gravity => tk.accent,
        GlyphKind::Remote => tk.form_accent,
        GlyphKind::Bearing => tk.render_accent,
        GlyphKind::Centrifugal => tk.sketch_accent,
        GlyphKind::TieMain => tk.accent,
        GlyphKind::TieSecondary => tk.form_success,
        GlyphKind::ContactMain => tk.warning,
        GlyphKind::ContactSecondary => tk.accent,
        // Warm hues for heat in, a cool one for the air carrying it away.
        GlyphKind::Temperature => tk.axis_x,
        GlyphKind::HeatFlux => tk.figure_axis_x,
        GlyphKind::Convection => tk.figure_accent,
        GlyphKind::HeatGeneration => tk.bend_down,
        GlyphKind::Floor => tk.grid_major,
        GlyphKind::ContactInterface => tk.joint_axis,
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
    let kinds = GlyphKind::ALL;
    let mut colours = |alpha: f32| -> Vec<_> { kinds.iter().map(|k| sc.color(with_alpha(kind_color(&tk, *k), alpha))).collect() };
    let (line_cols, glass_cols, glass_hot) = (colours(1.0), colours(0.28), colours(0.6));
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
        // The floor sits behind the part (the body hides it), thinner than the setup glyphs.
        let floor = l.kind == GlyphKind::Floor;
        let width = if floor {
            1.2
        } else if l.hovered {
            2.6
        } else {
            1.7
        };
        sc.line(l.a, l.b, line_cols[slot(l.kind)], width, !floor);
    }
}

/// Most result arrows drawn over the contour.
pub const MAX_RESULT_ARROWS: usize = 120;
/// Vectors shorter than this fraction of the peak are not drawn.
const VECTOR_FLOOR: f32 = 0.05;

/// One result arrow in display millimetres: heat flux (`heat`) or displacement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResultArrow {
    pub tail: [f32; 3],
    pub tip: [f32; 3],
    pub heat: bool,
}

/// Per-vertex heat-flux vectors (W/m²) of frame 0, averaged over the corners that carry them.
fn heat_flux_vectors(field: &fx_fea_types::WireSurfaceField) -> Option<Vec<[f32; 3]>> {
    use fx_fea_types::{FIELD_HEAT_FLUX_X, FIELD_HEAT_FLUX_Y, FIELD_HEAT_FLUX_Z};
    let comps = [field.field(0, FIELD_HEAT_FLUX_X)?, field.field(0, FIELD_HEAT_FLUX_Y)?, field.field(0, FIELD_HEAT_FLUX_Z)?];
    let nv = field.positions_m.len();
    let mut sum = vec![[0.0f32; 3]; nv];
    let mut count = vec![0u32; nv];
    for (ti, tri) in field.tri_indices.iter().enumerate() {
        let (Some(x), Some(y), Some(z)) = (comps[0].corner_values(ti, *tri), comps[1].corner_values(ti, *tri), comps[2].corner_values(ti, *tri))
        else {
            continue;
        };
        for c in 0..3 {
            let v = [x[c], y[c], z[c]];
            if let (Some(s), Some(n)) = (sum.get_mut(tri[c] as usize), count.get_mut(tri[c] as usize))
                && finite3(v)
            {
                *s = add(*s, v);
                *n += 1;
            }
        }
    }
    Some(sum.into_iter().zip(count).map(|(s, n)| if n > 0 { scale(s, 1.0 / n as f32) } else { [0.0; 3] }).collect())
}

/// The arrows the overlay's quantity shows: heat flux (frame 0) for a thermal quantity, else the
/// drawn frame's displacements (signed like the deformation drawn). At most
/// [`MAX_RESULT_ARROWS`], spread by stride over the vertices at least 5% of the peak, each
/// 3–6% of the model span by its size, standing outside the surface.
#[must_use]
pub fn sample_result_vectors(field: &fx_fea_types::WireSurfaceField, overlay: &crate::overlay::OverlayMesh) -> Vec<ResultArrow> {
    let heat = overlay.quantity.is_thermal();
    let vectors: Vec<[f32; 3]> = if heat {
        match heat_flux_vectors(field) {
            Some(v) => v,
            None => return Vec::new(),
        }
    } else {
        let sign = if overlay.deform_scale < 0.0 { -1.0 } else { 1.0 };
        crate::overlay::frame_displacements(field, overlay.frame.idx).iter().map(|u| scale(*u, sign)).collect()
    };
    let Some(span) = crate::overlay::bounding_span(&overlay.positions_mm) else { return Vec::new() };
    let mags: Vec<f32> = vectors.iter().map(|v| length3(*v)).collect();
    let peak = mags.iter().copied().fold(0.0f32, f32::max);
    if !(peak.is_finite() && peak > 0.0) {
        return Vec::new();
    }
    let candidates: Vec<usize> = mags
        .iter()
        .enumerate()
        .filter(|(i, m)| **m >= VECTOR_FLOOR * peak && overlay.positions_mm.get(*i).is_some_and(|p| finite3(*p)))
        .map(|(i, _)| i)
        .collect();
    let stride = candidates.len().div_ceil(MAX_RESULT_ARROWS).max(1);
    let lift = 0.004 * span;
    let mut out = Vec::with_capacity(candidates.len().min(MAX_RESULT_ARROWS));
    for &i in candidates.iter().step_by(stride).take(MAX_RESULT_ARROWS) {
        let (Some(&v), Some(&m), Some(&p)) = (vectors.get(i), mags.get(i), overlay.positions_mm.get(i)) else { continue };
        let Some(d) = unit3(v) else { continue };
        let n = overlay.normals.get(i).copied().and_then(unit3).unwrap_or([0.0, 0.0, 0.0]);
        let len = span * (0.03 + 0.03 * (m / peak).clamp(0.0, 1.0));
        let base = add(p, scale(n, lift));
        // An arrow pointing into the part ends at its surface instead of starting there.
        let (tail, tip) = if dot3(d, n) < 0.0 { (sub(base, scale(d, len)), base) } else { (base, add(base, scale(d, len))) };
        out.push(ResultArrow { tail, tip, heat });
    }
    out
}

/// Draw the overlay's heat-flux or displacement arrows (warning or accent colour) into `sc`.
pub fn draw_result_vectors(sc: &mut GpuScene, field: &fx_fea_types::WireSurfaceField, overlay: &crate::overlay::OverlayMesh, tk: Tokens) {
    let arrows = sample_result_vectors(field, overlay);
    if arrows.is_empty() {
        return;
    }
    let heat_col = sc.color(tk.warning.to_srgba_unmultiplied());
    let disp_col = sc.color(tk.accent.to_srgba_unmultiplied());
    for a in &arrows {
        let col = if a.heat { heat_col } else { disp_col };
        sc.line(a.tail, a.tip, col, 2.2, false);
        let shaft = sub(a.tip, a.tail);
        let Some(d) = unit3(shaft) else { continue };
        let len = length3(shaft);
        let (u, v) = basis(d);
        let back = sub(a.tip, scale(d, 0.3 * len));
        for side in [u, v, scale(u, -1.0), scale(v, -1.0)] {
            sc.line(a.tip, add(back, scale(side, 0.12 * len)), col, 2.2, false);
        }
    }
}

/// Most streamlines drawn (the worker's are spread over the inlet, so a stride keeps the spread).
pub const MAX_DRAWN_STREAMLINES: usize = 300;
/// Most points drawn along one streamline (a longer one is thinned by stride, keeping its end).
pub const MAX_STREAMLINE_POINTS: usize = 400;
/// Colour steps on the streamline speed ramp.
pub const STREAMLINE_SPEED_STEPS: usize = 5;

/// One streamline segment in display millimetres, with its speed step (`0` slowest, up to
/// [`STREAMLINE_SPEED_STEPS`]` - 1` fastest).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamSegment {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub step: usize,
}

/// The point indices of a streamline of `n` points to draw: every one up to
/// [`MAX_STREAMLINE_POINTS`], else an even stride that always keeps the last point.
fn streamline_indices(n: usize) -> Vec<usize> {
    if n <= MAX_STREAMLINE_POINTS {
        return (0..n).collect();
    }
    let stride = n.div_ceil(MAX_STREAMLINE_POINTS - 1).max(1);
    let mut idx: Vec<usize> = (0..n).step_by(stride).collect();
    if idx.last().is_some_and(|&l| l + 1 < n) {
        idx.push(n - 1);
    }
    idx
}

/// The segments of a CFD result's `streamlines` (metres on the wire) in display millimetres, each
/// coloured by the mean speed of its two ends against the fastest speed on any streamline. At
/// most [`MAX_DRAWN_STREAMLINES`] streamlines, spread by stride; a non-finite point breaks its
/// streamline there, and a missing or non-finite speed reads as the slowest step.
#[must_use]
pub fn streamline_segments(streamlines: &[fx_fea_types::WireStreamline]) -> Vec<StreamSegment> {
    streamline_runs(streamlines).into_iter().flatten().collect()
}

/// [`streamline_segments`] kept as unbroken runs (one per streamline piece), downstream order.
fn streamline_runs(streamlines: &[fx_fea_types::WireStreamline]) -> Vec<Vec<StreamSegment>> {
    let peak = streamlines.iter().flat_map(|s| s.speed_m_s.iter().copied()).filter(|v| v.is_finite()).fold(0.0f64, f64::max);
    let step_of = |v: f64| -> usize {
        if !(peak > 0.0 && v.is_finite()) {
            return 0;
        }
        let frac = (v / peak).clamp(0.0, 1.0);
        ((frac * (STREAMLINE_SPEED_STEPS - 1) as f64).round() as usize).min(STREAMLINE_SPEED_STEPS - 1)
    };
    let stride = streamlines.len().div_ceil(MAX_DRAWN_STREAMLINES).max(1);
    let mut out = Vec::new();
    for line in streamlines.iter().step_by(stride).take(MAX_DRAWN_STREAMLINES) {
        let idx = streamline_indices(line.points_m.len());
        let mut prev: Option<([f32; 3], f64)> = None;
        let mut run = Vec::new();
        for &i in &idx {
            let Some(&p) = line.points_m.get(i) else { continue };
            let mm = m_to_mm(p);
            if !finite3(mm) {
                prev = None;
                if !run.is_empty() {
                    out.push(std::mem::take(&mut run));
                }
                continue;
            }
            let speed = line.speed_m_s.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
            if let Some((a, sa)) = prev {
                run.push(StreamSegment { a, b: mm, step: step_of(0.5 * (sa + speed)) });
            }
            prev = Some((mm, speed));
        }
        if !run.is_empty() {
            out.push(run);
        }
    }
    out
}

/// Streamline segments between two arrowheads.
pub const STREAMLINE_ARROW_EVERY: usize = 8;
/// Arrowhead size as a share of the streamlines' widest extent.
const STREAMLINE_ARROW_SIZE: f32 = 0.012;

/// `v` divided by its largest component's magnitude (the L-infinity norm), so its largest
/// component is ±1; `None` for a zero or non-finite vector.
fn linf_unit(v: [f32; 3]) -> Option<[f32; 3]> {
    let m = v[0].abs().max(v[1].abs()).max(v[2].abs());
    (m.is_finite() && m > 1e-20).then(|| scale(v, 1.0 / m))
}

/// The two strokes of each streamline arrowhead: a chevron every [`STREAMLINE_ARROW_EVERY`]
/// segments along each run, pointing downstream, shifted along the run by `phase` (in `[0, 1)`,
/// one full spacing per cycle) so Play makes them glide with the flow. Each stroke keeps its
/// segment's speed step. Directions are scaled by their largest component (no square roots).
#[must_use]
pub fn streamline_arrowheads(streamlines: &[fx_fea_types::WireStreamline], phase: f64) -> Vec<StreamSegment> {
    let runs = streamline_runs(streamlines);
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for seg in runs.iter().flatten() {
        for p in [seg.a, seg.b] {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    let extent = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(hi[2] - lo[2]);
    if !(extent.is_finite() && extent > 0.0) {
        return Vec::new();
    }
    let size = STREAMLINE_ARROW_SIZE * extent;
    let phase = if phase.is_finite() { phase.rem_euclid(1.0) as f32 } else { 0.0 };
    let every = STREAMLINE_ARROW_EVERY as f32;
    let mut out = Vec::new();
    for run in &runs {
        let mut at = phase * every;
        while let Some(seg) = run.get(at as usize) {
            let frac = at.fract();
            at += every;
            let Some(d) = linf_unit(sub(seg.b, seg.a)) else { continue };
            // A side direction across the flow: the cross with the axis it leans on least.
            let k = (0..3).min_by(|&i, &j| d[i].abs().total_cmp(&d[j].abs())).unwrap_or(0);
            let mut axis = [0.0f32; 3];
            axis[k] = 1.0;
            let Some(side) = linf_unit(cross3(d, axis)) else { continue };
            let tip = add(seg.a, scale(sub(seg.b, seg.a), frac));
            let back = sub(tip, scale(d, size));
            for wing in [scale(side, 0.6 * size), scale(side, -0.6 * size)] {
                out.push(StreamSegment { a: add(back, wing), b: tip, step: seg.step });
            }
        }
    }
    out.retain(|s| finite3(s.a) && finite3(s.b));
    out
}

/// The streamline speed ramp, slowest first, from theme colours (cool to hot).
fn streamline_ramp(tk: &Tokens) -> [egui::Color32; STREAMLINE_SPEED_STEPS] {
    [tk.figure_accent, tk.accent, tk.form_success, tk.warning, tk.error]
}

/// Draw a CFD result's streamlines into `sc` as depth-tested 3D polylines coloured by speed,
/// with downstream arrowheads at `phase` ([`streamline_arrowheads`]).
pub fn draw_streamlines(sc: &mut GpuScene, streamlines: &[fx_fea_types::WireStreamline], tk: Tokens, phase: f64) {
    let segments = streamline_segments(streamlines);
    if segments.is_empty() {
        return;
    }
    let cols: Vec<_> = streamline_ramp(&tk).iter().map(|c| sc.color(c.to_srgba_unmultiplied())).collect();
    for seg in &segments {
        let Some(&col) = cols.get(seg.step).or_else(|| cols.first()) else { continue };
        sc.line(seg.a, seg.b, col, 1.6, false);
    }
    for head in &streamline_arrowheads(streamlines, phase) {
        let Some(&col) = cols.get(head.step).or_else(|| cols.first()) else { continue };
        sc.line(head.a, head.b, col, 1.8, false);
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
            fatigue: None,
            fatigue_materials: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "s".into(),
            name: "S".into(),
            body: "Body1".into(),
            material: WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: None,
                yield_pa: None,
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: WireMeshSettings::default(),
            constraints,
            loads,
            limits: WireLimits::default(),
            use_cad_material: false,
            analysis: fx_fea_types::WireAnalysisType::Static,
        }
    }

    #[test]
    fn bonded_tie_glyphs_draw_on_both_bodies_and_brighten_on_hover() {
        use fx_fea_types::{FeaBodyKey, FeaStudyBody, WireFaceRef, WireTie};
        let (pos, nrm, tris, tf, names) = box_mesh();
        // The second body sits on top of the first (its -z face on the first's +z face).
        let pos_b: Vec<[f32; 3]> = pos.iter().map(|p| [p[0], p[1], p[2] + 10.0]).collect();
        let a = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let b = BodyMesh { positions: &pos_b, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let body = |path: u64| FeaStudyBody {
            shell: None,
            key: FeaBodyKey { definition: "Block".into(), occurrence_path: vec![path] },
            label: format!("Block {path}"),
            use_cad_material: false,
            material: None,
            mesh: None,
        };
        let r = |body: u32, face: &str| WireFaceRef { body, face: face.into() };
        let mut s = study(
            vec![WireConstraint::Fixed { name: "Base".into(), face_names: vec!["F4".into()], face_refs: vec![r(0, "F4")] }],
            vec![WireLoad::Pressure { name: "Top".into(), face_names: vec!["F5".into()], face_refs: vec![r(1, "F5")], pressure_pa: 1e6 }],
        );
        s.bodies = vec![body(2), body(4)];
        s.ties = vec![WireTie { name: "Tie 1".into(), main: vec![r(0, "F5")], secondary: vec![r(1, "F4")], position_tolerance_m: None }];
        assert!(s.is_multibody());

        let g = build_multibody_glyphs(&[Some(a), Some(b)], &s, Hovered::default());
        // Each side: 2 highlight triangles and a 2-line cross; plus one half-link line per side.
        assert_eq!(g.count(GlyphKind::TieMain), (3, 2));
        assert_eq!(g.count(GlyphKind::TieSecondary), (3, 2));
        assert!(g.missing_faces.is_empty());
        // The support is on body 0 (z = 0) and the pressure on body 1's top (z = 20).
        assert!(g.highlights.iter().filter(|t| t.kind == GlyphKind::Support).all(|t| t.p.iter().all(|p| p[2] < 0.0)));
        assert!(g.lines.iter().filter(|l| l.kind == GlyphKind::Pressure).all(|l| l.b[2] > 19.9));
        // Both tie sides sit on the shared face (z = 10).
        assert!(
            g.highlights
                .iter()
                .filter(|t| matches!(t.kind, GlyphKind::TieMain | GlyphKind::TieSecondary))
                .all(|t| t.p.iter().all(|p| (p[2] - 10.0).abs() < 0.5))
        );
        assert!(g.lines.iter().all(|l| !l.hovered));

        // Hovering the tie row marks only the tie hot, and it draws brighter.
        let hot = build_multibody_glyphs(&[Some(a), Some(b)], &s, Hovered { bc: None, load: None, tie: Some(0), contact: None });
        assert!(hot.lines.iter().filter(|l| matches!(l.kind, GlyphKind::TieMain | GlyphKind::TieSecondary)).all(|l| l.hovered));
        assert!(hot.lines.iter().filter(|l| l.kind == GlyphKind::Support).all(|l| !l.hovered));
        let (mut cold_sc, mut hot_sc) = (GpuScene::default(), GpuScene::default());
        draw_setup_glyphs(&g, &mut cold_sc, false);
        draw_setup_glyphs(&hot, &mut hot_sc, false);
        let tri = solidcraft_viewport_gpu::view::TRI_SIZE;
        assert_eq!(cold_sc.glass.len() / tri, 0, "unhovered ties show no highlight unless asked");
        assert_eq!(hot_sc.glass.len() / tri, 3 * 4, "a hovered tie lights both of its faces");

        // A missing body draws nothing for its side; a tie face the body lacks is reported.
        let g = build_multibody_glyphs(&[Some(a), None], &s, Hovered::default());
        assert_eq!(g.count(GlyphKind::TieSecondary), (0, 0));
        assert_eq!(g.count(GlyphKind::TieMain), (2, 2), "no link without the other side");
        s.ties[0].main = vec![r(0, "F99")];
        let g = build_multibody_glyphs(&[Some(a), Some(b)], &s, Hovered::default());
        assert_eq!(g.missing_faces, vec!["F99".to_owned()]);
    }

    #[test]
    fn contact_glyphs_press_opposing_arrows_into_both_faces_with_a_gap_tick() {
        use fx_fea_types::{FeaBodyKey, FeaStudyBody, WireContact, WireFaceRef};
        let (pos, nrm, tris, tf, names) = box_mesh();
        // The second body sits on top of the first (its -z face on the first's +z face).
        let pos_b: Vec<[f32; 3]> = pos.iter().map(|p| [p[0], p[1], p[2] + 10.0]).collect();
        let a = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let b = BodyMesh { positions: &pos_b, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let body = |path: u64| FeaStudyBody {
            shell: None,
            key: FeaBodyKey { definition: "Block".into(), occurrence_path: vec![path] },
            label: format!("Block {path}"),
            use_cad_material: false,
            material: None,
            mesh: None,
        };
        let r = |body: u32, face: &str| WireFaceRef { body, face: face.into() };
        let mut s = study(Vec::new(), Vec::new());
        s.bodies = vec![body(2), body(4)];
        s.analysis = fx_fea_types::WireAnalysisType::nonlinear_default();
        s.contacts =
            vec![WireContact { name: "Contact 1".into(), main: vec![r(0, "F5")], secondary: vec![r(1, "F4")], friction: 0.0, penalty_scale: None }];
        assert!(study_on_body(&s, 0).contacts.is_empty(), "contacts draw once, across bodies");

        let g = build_multibody_glyphs(&[Some(a), Some(b)], &s, Hovered::default());
        // Each side: 2 highlight triangles, a 5-line arrow (shaft and 4 fins) and one gap-tick bar.
        assert_eq!(g.count(GlyphKind::ContactMain), (6, 2));
        assert_eq!(g.count(GlyphKind::ContactSecondary), (6, 2));
        assert_eq!(g.count(GlyphKind::TieMain), (0, 0));
        assert!(g.missing_faces.is_empty());
        // The arrows press into the shared face (z = 10) from either side.
        let on_face = |z: f32| (z - 10.0).abs() < 0.5;
        assert!(g.lines.iter().any(|l| l.kind == GlyphKind::ContactMain && l.a[2] > 10.5 && on_face(l.b[2])), "main presses down");
        assert!(g.lines.iter().any(|l| l.kind == GlyphKind::ContactSecondary && l.a[2] < 9.5 && on_face(l.b[2])), "secondary presses up");
        assert!(
            g.highlights
                .iter()
                .filter(|t| matches!(t.kind, GlyphKind::ContactMain | GlyphKind::ContactSecondary))
                .all(|t| t.p.iter().all(|p| on_face(p[2])))
        );
        // The gap tick: across a closed gap the bars straddle the shared face along its normal,
        // the main side's below and the secondary side's above.
        let flat = |k: GlyphKind| g.lines.iter().filter(|l| l.kind == k && (l.a[2] - l.b[2]).abs() < 1e-4).map(|l| l.a[2]).collect::<Vec<_>>();
        assert!(flat(GlyphKind::ContactMain).iter().any(|z| *z < 10.0 && *z > 9.0), "{:?}", flat(GlyphKind::ContactMain));
        assert!(flat(GlyphKind::ContactSecondary).iter().any(|z| *z > 10.0 && *z < 11.0), "{:?}", flat(GlyphKind::ContactSecondary));
        assert!(g.lines.iter().all(|l| !l.hovered));

        // Hovering the contact row marks only the contact hot; hovering a tie row does not.
        let hot = build_multibody_glyphs(&[Some(a), Some(b)], &s, Hovered { contact: Some(0), ..Hovered::default() });
        assert!(hot.lines.iter().all(|l| l.hovered) && hot.highlights.iter().all(|t| t.hovered));
        let tie_hot = build_multibody_glyphs(&[Some(a), Some(b)], &s, Hovered { tie: Some(0), ..Hovered::default() });
        assert!(tie_hot.lines.iter().all(|l| !l.hovered));
        let mut sc = GpuScene::default();
        draw_setup_glyphs(&hot, &mut sc, false);
        assert_eq!(sc.glass.len() / solidcraft_viewport_gpu::view::TRI_SIZE, 3 * 4, "a hovered contact lights both of its faces");

        // Colours: warning for the main side, accent for the secondary.
        let tk = Tokens::get();
        assert_eq!((kind_color(&tk, GlyphKind::ContactMain), kind_color(&tk, GlyphKind::ContactSecondary)), (tk.warning, tk.accent));

        // The interface markers: a diamond (4 lines) and a chevron (2) at each side's centroid,
        // in their own theme colour, standing just off the shared face.
        let g = build_multibody_glyphs(&[Some(a), Some(b)], &s, Hovered::default());
        assert_eq!(g.count(GlyphKind::ContactInterface), (2 * 6, 0));
        assert_eq!(kind_color(&tk, GlyphKind::ContactInterface), tk.joint_axis);
        let marks: Vec<&GlyphLine> = g.lines.iter().filter(|l| l.kind == GlyphKind::ContactInterface).collect();
        assert!(marks.iter().all(|l| (l.a[2] - 10.0).abs() < 4.0 && (l.b[2] - 10.0).abs() < 4.0), "at the interface");
        assert!(marks.iter().all(|l| (l.a[0] - 50.0).abs() < 5.0 && (l.a[1] - 5.0).abs() < 5.0), "at the face centroid");
        // A missing body draws one side and no tick; a missing face is reported.
        let g = build_multibody_glyphs(&[Some(a), None], &s, Hovered::default());
        assert_eq!((g.count(GlyphKind::ContactMain), g.count(GlyphKind::ContactSecondary)), ((5, 2), (0, 0)));
        s.contacts[0].secondary = vec![r(1, "F77")];
        let g = build_multibody_glyphs(&[Some(a), Some(b)], &s, Hovered::default());
        assert_eq!(g.missing_faces, vec!["F77".to_owned()]);
        // Gap tick orientation never fails: coincident centroids with no normal still draw nothing bad.
        let mut out = Vec::new();
        gap_tick([0.0; 3], [0.0; 3], None, 1.0, false, &mut out);
        assert!(out.is_empty());
        gap_tick([0.0; 3], [0.0, 0.0, 2.0], None, 1.0, false, &mut out);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|l| finite3(l.a) && finite3(l.b)));
    }

    #[test]
    fn setup_glyphs_build_supports_loads_and_highlights() {
        let (pos, nrm, tris, tf, names) = box_mesh();
        let mesh = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let s = study(
            vec![WireConstraint::Fixed { face_refs: Vec::new(), name: "Clamp".into(), face_names: vec!["F0".into()] }],
            vec![
                WireLoad::ForceOnFaces { face_refs: Vec::new(), name: "Pull".into(), face_names: vec!["F1".into()], force_n: [1000.0, 0.0, 0.0] },
                WireLoad::Pressure { face_refs: Vec::new(), name: "P".into(), face_names: vec!["F5".into()], pressure_pa: 1e6 },
                WireLoad::Gravity { name: "G".into(), acceleration_m_s2: [0.0, 0.0, -9.81] },
                WireLoad::ForceOnFaces { face_refs: Vec::new(), name: "Ghost".into(), face_names: vec!["F99".into()], force_n: [0.0, 1.0, 0.0] },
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
        let hot = build_setup_glyphs(&mesh, &s, Hovered { bc: None, load: Some(0), tie: None, contact: None });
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
            vec![WireConstraint::Displacement {
                face_refs: Vec::new(),
                name: "D".into(),
                face_names: vec!["F0".into()],
                values_m: [Some(0.0), None, None],
            }],
            vec![
                WireLoad::ForceOnFaces { face_refs: Vec::new(), name: "Zero".into(), face_names: vec!["F1".into()], force_n: [0.0; 3] },
                WireLoad::Pressure { face_refs: Vec::new(), name: "NaN".into(), face_names: vec!["F1".into()], pressure_pa: f64::NAN },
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

    /// Every Phase 2C support and load kind, bound to box faces.
    fn phase_2c_study(hostile: bool) -> FeaStudy {
        let bad = if hostile { f64::NAN } else { 1.0 };
        let faces = |f: &str| vec![f.to_owned()];
        study(
            vec![
                WireConstraint::Frictionless { face_refs: Vec::new(), name: "Slide".into(), face_names: faces("F4") },
                WireConstraint::Symmetry {
                    face_refs: Vec::new(),
                    name: "Mirror".into(),
                    face_names: faces("F2"),
                    normal: hostile.then_some([0.0; 3]),
                },
                WireConstraint::Cylindrical {
                    face_refs: Vec::new(),
                    name: "Pin".into(),
                    face_names: faces("F0"),
                    origin_m: hostile.then_some([f64::INFINITY; 3]),
                    axis: Some([bad, 0.0, 0.0]),
                    radial_m: Some(0.0),
                    axial_m: None,
                    tangential_m: Some(0.0),
                },
            ],
            vec![
                WireLoad::RemoteLoad {
                    face_refs: Vec::new(),
                    name: "Torque".into(),
                    face_names: faces("F1"),
                    point_m: Some([0.15, 0.005, 0.005 * bad]),
                    force_n: [0.0, -100.0 * bad, 0.0],
                    moment_n_m: [10.0 * bad, 0.0, 0.0],
                },
                WireLoad::BearingLoad {
                    face_refs: Vec::new(),
                    name: "Bore".into(),
                    face_names: faces("F3"),
                    origin_m: None,
                    axis: None,
                    force_n: [0.0, 500.0 * bad, 0.0],
                },
                WireLoad::Centrifugal {
                    name: "Spin".into(),
                    angular_velocity_rad_s: 100.0 * bad,
                    point_m: [0.0; 3],
                    axis: if hostile { [0.0; 3] } else { [1.0, 0.0, 0.0] },
                },
            ],
        )
    }

    #[test]
    fn phase_2c_glyphs_draw_every_new_kind_in_its_own_colour() {
        let (pos, nrm, tris, tf, names) = box_mesh();
        let mesh = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let g = build_setup_glyphs(&mesh, &phase_2c_study(false), Hovered::default());
        for kind in [GlyphKind::Frictionless, GlyphKind::Symmetry, GlyphKind::Cylindrical, GlyphKind::Remote, GlyphKind::Bearing] {
            let (lines, highlights) = g.count(kind);
            assert!(lines > 0, "{kind:?} drew no lines");
            assert_eq!(highlights, 2, "{kind:?} should highlight its 2-triangle face");
        }
        // Centrifugal acts on the whole body: an axis and a spin arc, no face highlight.
        let (lines, highlights) = g.count(GlyphKind::Centrifugal);
        assert!(lines > 2 && highlights == 0);
        assert!(g.missing_faces.is_empty());
        // Every line is finite.
        assert!(g.lines.iter().all(|l| l.a.iter().chain(l.b.iter()).all(|v| v.is_finite())));
        // Every support and load kind has its own colour.
        let tk = Tokens::get();
        let setup: Vec<GlyphKind> = GlyphKind::ALL
            .iter()
            .copied()
            .filter(|k| !matches!(k, GlyphKind::TieMain | GlyphKind::TieSecondary | GlyphKind::ContactMain | GlyphKind::ContactSecondary))
            .collect();
        let colours: Vec<_> = setup.iter().map(|k| kind_color(&tk, *k)).collect();
        for (i, c) in colours.iter().enumerate() {
            assert!(!colours[i + 1..].contains(c), "{:?} shares a colour", setup[i]);
        }
        // Bonded ties use the accent (main) and success (secondary) tokens, told apart from
        // gravity and supports by their shape (a cross per side and a link), and from each other.
        assert_eq!(kind_color(&tk, GlyphKind::TieMain), tk.accent);
        assert_eq!(kind_color(&tk, GlyphKind::TieSecondary), tk.form_success);
        assert_ne!(tk.accent, tk.form_success);
        // Hovering the bearing row marks only its glyphs hot.
        let hot = build_setup_glyphs(&mesh, &phase_2c_study(false), Hovered { bc: None, load: Some(1), tie: None, contact: None });
        assert!(hot.lines.iter().filter(|l| l.kind == GlyphKind::Bearing).all(|l| l.hovered));
        assert!(hot.lines.iter().filter(|l| l.kind == GlyphKind::Remote).all(|l| !l.hovered));
    }

    #[test]
    fn phase_2c_glyphs_survive_hostile_input() {
        let (pos, nrm, tris, tf, names) = box_mesh();
        let mesh = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let g = build_setup_glyphs(&mesh, &phase_2c_study(true), Hovered::default());
        // NaN or zero vectors are skipped rather than drawn; whatever is drawn is finite.
        assert!(g.lines.iter().all(|l| l.a.iter().chain(l.b.iter()).all(|v| v.is_finite())));
        assert_eq!(g.count(GlyphKind::Centrifugal).0, 0);
        // Empty mesh: nothing, no panic.
        let empty = BodyMesh { positions: &[], normals: &[], tris: &[], tri_face: &[], face_names: &[] };
        let g = build_setup_glyphs(&empty, &phase_2c_study(false), Hovered::default());
        assert!(g.highlights.is_empty());
        assert!(g.lines.iter().all(|l| l.a.iter().chain(l.b.iter()).all(|v| v.is_finite())));
    }

    #[test]
    fn unit_circle_table_is_round_and_evenly_stepped() {
        for (k, [c, s]) in UNIT_CIRCLE.iter().enumerate() {
            assert!((c * c + s * s - 1.0).abs() < 1e-6, "step {k} is off the unit circle");
            let [nc, ns] = UNIT_CIRCLE[(k + 1) % RING_SEGMENTS];
            // Neighbours are 15° apart and turn counter-clockwise.
            assert!((c * nc + s * ns - UNIT_CIRCLE[1][0]).abs() < 1e-6, "step {k}");
            assert!(c * ns - s * nc > 0.0, "step {k}");
        }
        assert_eq!(UNIT_CIRCLE.len(), RING_SEGMENTS);
        assert_eq!(unit_circle(-18), [0.0, 1.0]);
        assert_eq!(UNIT_CIRCLE[6], [0.0, 1.0]);
        assert_eq!(UNIT_CIRCLE[12], [-1.0, 0.0]);
    }

    fn thermal_study(hostile: bool) -> FeaStudy {
        let faces = |f: &str| vec![f.to_owned()];
        let v = |x: f64| if hostile { f64::NAN } else { x };
        let mut st = study(
            vec![WireConstraint::Temperature { face_refs: Vec::new(), name: "Hot".into(), face_names: faces("F0"), temperature_c: v(100.0) }],
            vec![
                WireLoad::HeatFlux { face_refs: Vec::new(), name: "In".into(), face_names: faces("F5"), flux_w_m2: v(1000.0) },
                WireLoad::HeatFlux { face_refs: Vec::new(), name: "Out".into(), face_names: faces("F4"), flux_w_m2: v(-500.0) },
                WireLoad::Convection {
                    face_refs: Vec::new(),
                    name: "Air".into(),
                    face_names: faces("F1"),
                    film_w_m2_k: v(25.0),
                    ambient_temp_c: 20.0,
                },
                WireLoad::HeatGeneration { name: "Coil".into(), body: None, power_w_m3: v(5e5) },
            ],
        );
        st.analysis = fx_fea_types::WireAnalysisType::Thermal;
        st
    }

    #[test]
    fn thermal_glyphs_draw_each_kind_in_its_own_theme_colour() {
        let (pos, nrm, tris, tf, names) = box_mesh();
        let mesh = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let g = build_setup_glyphs(&mesh, &thermal_study(false), Hovered::default());
        let (lines, highlights) = g.count(GlyphKind::Temperature);
        assert!(lines >= RING_SEGMENTS + 6 && highlights == 2, "thermometer: {lines} lines, {highlights} highlights");
        let (lines, highlights) = g.count(GlyphKind::HeatFlux);
        assert!(lines > 10 && highlights == 4, "two heat-flux faces: {lines} lines, {highlights} highlights");
        let (lines, highlights) = g.count(GlyphKind::Convection);
        assert!(lines > 10 && highlights == 2);
        let (lines, highlights) = g.count(GlyphKind::HeatGeneration);
        assert_eq!((lines, highlights), (RING_SEGMENTS + 8, 0), "a body load: a sun, no face highlight");
        assert!(g.missing_faces.is_empty());
        assert!(g.lines.iter().all(|l| finite3(l.a) && finite3(l.b)));

        // Heat flowing in ends on the face (+z top face F5); heat flowing out starts on it (F4, -z).
        let flux: Vec<&GlyphLine> = g.lines.iter().filter(|l| l.kind == GlyphKind::HeatFlux).collect();
        assert!(flux.iter().any(|l| (l.b[2] - 10.0).abs() < 1e-3 && l.a[2] > 10.0), "inward arrow tip on the top face");
        assert!(flux.iter().any(|l| l.b[2] < -1.0), "outward arrow leaves the bottom face");

        // Thermal kinds have their own colours, distinct from every support and load.
        let tk = Tokens::get();
        let setup: Vec<GlyphKind> = GlyphKind::ALL
            .iter()
            .copied()
            .filter(|k| !matches!(k, GlyphKind::TieMain | GlyphKind::TieSecondary | GlyphKind::ContactMain | GlyphKind::ContactSecondary))
            .collect();
        let colours: Vec<_> = setup.iter().map(|k| kind_color(&tk, *k)).collect();
        for (i, c) in colours.iter().enumerate() {
            assert!(!colours[i + 1..].contains(c), "{:?} shares a colour", setup[i]);
        }
        // Hovering the convection row marks only its glyphs hot.
        let hot = build_setup_glyphs(&mesh, &thermal_study(false), Hovered { bc: None, load: Some(2), tie: None, contact: None });
        assert!(hot.lines.iter().filter(|l| l.kind == GlyphKind::Convection).all(|l| l.hovered));
        assert!(hot.lines.iter().filter(|l| l.kind == GlyphKind::Temperature).all(|l| !l.hovered));

        // Only the items the analysis uses are drawn: a structural study skips thermal items, a
        // pure thermal one skips supports; a thermal stress study draws both.
        let mut st = thermal_study(false);
        st.constraints.push(WireConstraint::Fixed { face_refs: Vec::new(), name: "Fix".into(), face_names: vec!["F2".into()] });
        let drawn = |st: &FeaStudy, kind: GlyphKind| build_setup_glyphs(&mesh, st, Hovered::default()).count(kind).0;
        assert!(drawn(&st, GlyphKind::Temperature) > 0 && drawn(&st, GlyphKind::Support) == 0);
        st.analysis = fx_fea_types::WireAnalysisType::Static;
        assert!(drawn(&st, GlyphKind::Temperature) == 0 && drawn(&st, GlyphKind::HeatFlux) == 0 && drawn(&st, GlyphKind::Support) > 0);
        st.analysis = fx_fea_types::WireAnalysisType::ThermalStress { reference_temp_c: 20.0 };
        assert!(drawn(&st, GlyphKind::Temperature) > 0 && drawn(&st, GlyphKind::Support) > 0);
    }

    #[test]
    fn thermal_glyphs_survive_hostile_input_and_follow_their_body() {
        let (pos, nrm, tris, tf, names) = box_mesh();
        let mesh = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let g = build_setup_glyphs(&mesh, &thermal_study(true), Hovered::default());
        assert!(g.lines.iter().all(|l| finite3(l.a) && finite3(l.b)));
        for kind in [GlyphKind::Temperature, GlyphKind::HeatFlux, GlyphKind::Convection, GlyphKind::HeatGeneration] {
            assert_eq!(g.count(kind).0, 0, "{kind:?} drew a glyph from NaN values");
        }
        // The faces are still highlighted so the user sees what the bad item binds.
        assert_eq!(g.count(GlyphKind::Temperature).1, 2);

        // Heat generation on body 1 draws on body 1 only; with no body, on every body.
        let mut st = thermal_study(false);
        st.loads = vec![WireLoad::HeatGeneration { name: "G".into(), body: Some(1), power_w_m3: 1e4 }];
        let on0 = build_setup_glyphs(&mesh, &study_on_body(&st, 0), Hovered::default());
        let on1 = build_setup_glyphs(&mesh, &study_on_body(&st, 1), Hovered::default());
        assert_eq!(on0.count(GlyphKind::HeatGeneration).0, 0);
        assert!(on1.count(GlyphKind::HeatGeneration).0 > 0);
        st.loads = vec![WireLoad::HeatGeneration { name: "G".into(), body: None, power_w_m3: 1e4 }];
        assert!(build_setup_glyphs(&mesh, &study_on_body(&st, 2), Hovered::default()).count(GlyphKind::HeatGeneration).0 > 0);
    }

    /// A `n` x `n` grid over 100 x 100 mm (+z normals) whose vertex `i` carries `vec(i)` as its
    /// heat flux (W/m²) and as its displacement (m).
    fn vector_grid(n: usize, vec: impl Fn(usize) -> [f32; 3]) -> fx_fea_types::WireSurfaceField {
        use fx_fea_types::{FIELD_HEAT_FLUX_X, FIELD_HEAT_FLUX_Y, FIELD_HEAT_FLUX_Z, FieldLocation, NamedScalarField, SurfaceFrame};
        let mut positions_m = Vec::new();
        for j in 0..n {
            for i in 0..n {
                positions_m.push([i as f32 * 0.1 / (n - 1) as f32, j as f32 * 0.1 / (n - 1) as f32, 0.0]);
            }
        }
        let mut tri_indices = Vec::new();
        for j in 0..n - 1 {
            for i in 0..n - 1 {
                let a = (j * n + i) as u32;
                let (b, c, d) = (a + 1, a + n as u32, a + n as u32 + 1);
                tri_indices.push([a, b, d]);
                tri_indices.push([a, d, c]);
            }
        }
        let vecs: Vec<[f32; 3]> = (0..n * n).map(&vec).collect();
        let comp = |name: &str, k: usize| NamedScalarField {
            name: name.into(),
            unit: "W/m^2".into(),
            location: FieldLocation::Node,
            min_val: 0.0,
            max_val: 1.0,
            values: vecs.iter().map(|v| v[k]).collect(),
        };
        let tri_face = vec![0; tri_indices.len()];
        fx_fea_types::WireSurfaceField {
            positions_m,
            tri_indices,
            tri_face,
            face_names: vec!["F1".into()],
            element_edges: Vec::new(),
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vecs.clone(),
                max_displacement_m: 1e-3,
                fields: vec![comp(FIELD_HEAT_FLUX_X, 0), comp(FIELD_HEAT_FLUX_Y, 1), comp(FIELD_HEAT_FLUX_Z, 2)],
                value: None,
                sample_index: None,
            }],
        }
    }

    #[test]
    fn result_vectors_sample_at_most_120_arrows_and_skip_near_zero_ones() {
        use crate::overlay::{ResultQuantity, build_overlay};
        // 30 x 30 = 900 vertices: the left third flows +x strongly, the rest barely moves.
        let field = vector_grid(30, |i| if i % 30 < 10 { [1.0e4, 0.0, 0.0] } else { [1.0, 0.0, 0.0] });
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::TemperatureC, 0.0, None);
        let heat = sample_result_vectors(&field, &ov);
        assert!(!heat.is_empty() && heat.len() <= MAX_RESULT_ARROWS, "{} arrows", heat.len());
        assert!(heat.iter().all(|a| a.heat));
        // Only the strong third (x <= 31 mm) is drawn; each arrow points along +x, 3–6% of the span.
        assert!(heat.iter().all(|a| a.tail[0] <= 31.1), "near-zero vectors are skipped");
        for a in &heat {
            let d = sub(a.tip, a.tail);
            assert!(d[0] > 0.0 && d[1].abs() < 1e-3 && d[2].abs() < 1e-3);
            assert!((2.9..=6.1).contains(&length3(d)), "arrow length {}", length3(d));
        }

        // Every vertex strong: still capped at 120, spread over the whole part.
        let field = vector_grid(30, |i| [0.0, 0.0, 1e-3 * (1.0 + (i % 7) as f32)]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::DisplacementMagMm, 10.0, None);
        let disp = sample_result_vectors(&field, &ov);
        assert!(disp.len() <= MAX_RESULT_ARROWS && disp.len() >= MAX_RESULT_ARROWS / 2, "{} arrows", disp.len());
        assert!(disp.iter().all(|a| !a.heat && a.tip[2] > a.tail[2]), "displacement arrows point along +z");
        let ys: Vec<f32> = disp.iter().map(|a| a.tail[1]).collect();
        assert!(ys.iter().copied().fold(f32::INFINITY, f32::min) < 10.0 && ys.iter().copied().fold(0.0, f32::max) > 80.0);

        // A heat-flux arrow pointing into the part ends at its surface.
        let field = vector_grid(4, |_| [0.0, 0.0, -5.0e3]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::HeatFluxWm2, 0.0, None);
        assert!(sample_result_vectors(&field, &ov).iter().all(|a| a.tail[2] > a.tip[2] && a.tip[2] >= 0.0));

        // No heat-flux components, or no motion at all: no arrows; drawing them is harmless.
        let mut bare = vector_grid(4, |_| [1.0, 0.0, 0.0]);
        bare.frames[0].fields.clear();
        let ov = build_overlay(vec!["B".into()], &bare, ResultQuantity::TemperatureC, 0.0, None);
        assert!(sample_result_vectors(&bare, &ov).is_empty());
        let still = vector_grid(4, |_| [0.0; 3]);
        let ov = build_overlay(vec!["B".into()], &still, ResultQuantity::DisplacementMagMm, 0.0, None);
        assert!(sample_result_vectors(&still, &ov).is_empty());
        let field = vector_grid(6, |_| [1.0, 0.0, 0.0]);
        let ov = build_overlay(vec!["B".into()], &field, ResultQuantity::TemperatureC, 0.0, None);
        let mut sc = GpuScene::default();
        draw_result_vectors(&mut sc, &field, &ov, Tokens::get());
        assert_eq!(sc.lines.len() / solidcraft_viewport_gpu::view::LINE_SIZE, 36 * 5, "a shaft and four fins per arrow");
    }

    #[test]
    fn a_drop_test_draws_its_rigid_floor_grid_under_the_part() {
        let (pos, nrm, tris, tf, names) = box_mesh();
        let mesh = BodyMesh { positions: &pos, normals: &nrm, tris: &tris, tri_face: &tf, face_names: &names };
        let mut s = study(Vec::new(), Vec::new());
        assert_eq!(build_setup_glyphs(&mesh, &s, Hovered::default()).count(GlyphKind::Floor), (0, 0), "no floor outside a drop test");
        s.analysis = fx_fea_types::WireAnalysisType::drop_test_default();
        let fx_fea_types::WireAnalysisType::DropTest { floor_offset_m, .. } = s.analysis else { panic!("drop") };
        let g = build_setup_glyphs(&mesh, &s, Hovered::default());
        assert_eq!(g.count(GlyphKind::Floor), (2 * FLOOR_GRID_LINES, 0));
        // +Z floor: flat at the part's lowest z (0) less the clearance, centred under the part,
        // 2.5 x its widest extent (100 mm) across.
        let level = -(floor_offset_m * 1000.0) as f32;
        let floor: Vec<&GlyphLine> = g.lines.iter().filter(|l| l.kind == GlyphKind::Floor).collect();
        assert!(floor.iter().all(|l| (l.a[2] - level).abs() < 1e-3 && (l.b[2] - level).abs() < 1e-3), "flat under the part");
        let xs: Vec<f32> = floor.iter().flat_map(|l| [l.a[0], l.b[0]]).collect();
        let (x0, x1) = (xs.iter().copied().fold(f32::INFINITY, f32::min), xs.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        assert!(((x1 - x0) - FLOOR_GRID_SPAN * 100.0).abs() < 1e-2 && ((x0 + x1) * 0.5 - 50.0).abs() < 1e-2, "{x0}..{x1}");
        // A tilted floor (-X normal) sits past the part's +x end.
        if let fx_fea_types::WireAnalysisType::DropTest { floor_normal, .. } = &mut s.analysis {
            *floor_normal = [-1.0, 0.0, 0.0];
        }
        let g = build_setup_glyphs(&mesh, &s, Hovered::default());
        assert!(g.lines.iter().filter(|l| l.kind == GlyphKind::Floor).all(|l| l.a[0] > 100.0 && l.b[0] > 100.0));
        // Hostile normals draw no floor; the floor draws behind the part, thinner.
        if let fx_fea_types::WireAnalysisType::DropTest { floor_normal, .. } = &mut s.analysis {
            *floor_normal = [f64::NAN, 0.0, 0.0];
        }
        assert_eq!(build_setup_glyphs(&mesh, &s, Hovered::default()).count(GlyphKind::Floor), (0, 0));
        assert!(drop_floor_grid(&[], [0.0, 0.0, 1.0], 0.0).is_empty());
        assert!(drop_floor_grid(&[[f32::NAN; 3]], [0.0, 0.0, 1.0], 0.0).is_empty());
        let tk = Tokens::get();
        assert_eq!(kind_color(&tk, GlyphKind::Floor), tk.grid_major);
        let mut sc = GpuScene::default();
        draw_setup_glyphs(&g, &mut sc, false);
        assert_eq!(sc.lines.len() / solidcraft_viewport_gpu::view::LINE_SIZE, g.lines.len());
    }

    #[test]
    fn streamline_arrowheads_point_downstream_every_eight_segments_and_glide_with_phase() {
        use fx_fea_types::WireStreamline;
        // One straight 20-segment streamline along +X, 1 mm apart.
        let pts: Vec<[f64; 3]> = (0..=20).map(|i| [f64::from(i) * 0.001, 0.0, 0.0]).collect();
        let lines = vec![WireStreamline { speed_m_s: vec![1.0; pts.len()], points_m: pts }];
        let heads = streamline_arrowheads(&lines, 0.0);
        // Segments 0, 8 and 16: three chevrons of two strokes.
        assert_eq!(heads.len(), 3 * 2);
        for pair in heads.chunks(2) {
            let tip = pair[0].b;
            assert_eq!(pair[1].b, tip);
            for stroke in pair {
                assert!(stroke.a[0] < tip[0], "the wings trail upstream: {stroke:?}");
            }
            // The wings open across the flow, symmetric about it.
            assert!((pair[0].a[1] + pair[1].a[1]).abs() < 1e-4 && (pair[0].a[2] + pair[1].a[2]).abs() < 1e-4);
            assert!((pair[0].a[1] - pair[1].a[1]).abs() + (pair[0].a[2] - pair[1].a[2]).abs() > 0.0);
        }
        let tips: Vec<f32> = heads.chunks(2).map(|p| p[0].b[0]).collect();
        assert_eq!(tips, [0.0, 8.0, 16.0]);
        // Half a cycle later every arrow has moved four segments downstream.
        let tips: Vec<f32> = streamline_arrowheads(&lines, 0.5).chunks(2).map(|p| p[0].b[0]).collect();
        assert_eq!(tips, [4.0, 12.0]);
        let glide = |phase: f64| streamline_arrowheads(&lines, phase).first().map(|h| h.b[0]);
        assert!(glide(0.1).unwrap() > glide(0.0).unwrap() && glide(0.99).unwrap() > glide(0.5).unwrap());
        assert_eq!(glide(1.0), glide(0.0), "a full cycle is one spacing: it wraps");
        assert_eq!(glide(f64::NAN), glide(0.0));
        // Diagonal flow: still downstream, no square root needed.
        let diag = vec![WireStreamline { points_m: vec![[0.0; 3], [0.001, 0.001, 0.001]], speed_m_s: vec![1.0, 1.0] }];
        let heads = streamline_arrowheads(&diag, 0.1);
        assert_eq!(heads.len(), 2);
        assert!(heads.iter().all(|h| (0..3).all(|k| h.a[k] < h.b[k] + 1e-6) && h.a.iter().all(|c| c.is_finite())));
        assert!(linf_unit([0.0; 3]).is_none() && linf_unit([f32::NAN, 0.0, 0.0]).is_none());
        assert_eq!(linf_unit([2.0, -4.0, 1.0]), Some([0.5, -1.0, 0.25]));
        assert!(streamline_arrowheads(&[], 0.3).is_empty());
    }

    #[test]
    fn streamlines_become_millimetre_segments_coloured_by_speed_and_are_capped() {
        use fx_fea_types::WireStreamline;
        let line = |points_m: Vec<[f64; 3]>, speed_m_s: Vec<f64>| WireStreamline { points_m, speed_m_s };
        let lines = vec![
            line(vec![[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.02, 0.005, 0.0]], vec![0.0, 2.0, 4.0]),
            line(vec![[0.0, 0.01, 0.0], [0.01, 0.01, 0.0]], vec![4.0, 4.0]),
        ];
        let segs = streamline_segments(&lines);
        assert_eq!(segs.len(), 3);
        assert_eq!((segs[0].a, segs[0].b), ([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]), "metres to millimetres");
        assert_eq!(segs[1].b, [20.0, 5.0, 0.0]);
        // Mean speeds 1, 3 and 4 of a 4 m/s peak: steps 1, 3 and the fastest.
        assert_eq!(segs.iter().map(|s| s.step).collect::<Vec<_>>(), [1, 3, STREAMLINE_SPEED_STEPS - 1]);

        // Hostile input: a NaN point breaks the line there, missing or NaN speeds read slowest,
        // a single point or an empty line draws nothing.
        let hostile = vec![
            line(vec![[0.0; 3], [f64::NAN, 0.0, 0.0], [0.01, 0.0, 0.0], [0.02, 0.0, 0.0]], vec![f64::NAN]),
            line(vec![[0.0; 3]], vec![1.0]),
            line(Vec::new(), Vec::new()),
            line(vec![[f64::INFINITY, 0.0, 0.0], [1e300, 0.0, 0.0]], vec![1.0, 1.0]),
        ];
        let segs = streamline_segments(&hostile);
        assert_eq!(segs.len(), 1, "{segs:?}");
        assert_eq!((segs[0].a, segs[0].b, segs[0].step), ([10.0, 0.0, 0.0], [20.0, 0.0, 0.0], 0));
        assert!(streamline_segments(&[]).is_empty());

        // Caps: at most 300 streamlines and 400 points each (the last point kept).
        let long: Vec<[f64; 3]> = (0..1001).map(|i| [f64::from(i) * 1e-3, 0.0, 0.0]).collect();
        let segs = streamline_segments(&[line(long, vec![1.0; 1001])]);
        assert!(segs.len() < MAX_STREAMLINE_POINTS, "{} segments", segs.len());
        assert_eq!(segs.last().map(|s| s.b), Some([1000.0, 0.0, 0.0]));
        assert_eq!(streamline_indices(3), [0, 1, 2]);
        let many: Vec<WireStreamline> =
            (0..1000).map(|k| line(vec![[0.0, f64::from(k) * 1e-3, 0.0], [0.01, f64::from(k) * 1e-3, 0.0]], vec![1.0, 1.0])).collect();
        let segs = streamline_segments(&many);
        assert!(segs.len() <= MAX_DRAWN_STREAMLINES && segs.len() >= MAX_DRAWN_STREAMLINES / 2, "{} streamlines", segs.len());
        assert!(segs.iter().any(|s| s.a[1] > 900.0), "spread over all of them by stride");

        // Drawing: one line per segment, depth-tested; none for no streamlines.
        let mut sc = GpuScene::default();
        draw_streamlines(&mut sc, &lines, Tokens::get(), 0.0);
        // Three segments plus one two-stroke arrowhead at the start of each run.
        assert_eq!(sc.lines.len() / solidcraft_viewport_gpu::view::LINE_SIZE, 3 + 2 * 2);
        let mut sc = GpuScene::default();
        draw_streamlines(&mut sc, &[], Tokens::get(), 0.0);
        assert!(sc.lines.is_empty());
    }
}
