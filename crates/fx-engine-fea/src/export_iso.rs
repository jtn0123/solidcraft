//! Binary STL export of a topology optimization's sculpted solid (`sim.export.stl`).
//!
//! The solid is the region `ρ >= t` of the solved nodal density ([`FIELD_DENSITY`]) on the
//! volume mesh ([`WireVolumeField`], `FXVF` v1), with `ρ` linear inside each tetrahedron. Its
//! closed boundary is made of two parts:
//!
//! - **the isosurface** `ρ = t` inside the mesh (marching tetrahedra): every tetrahedron whose
//!   corners straddle `t` gives one triangle (one corner on one side) or two (two and two), with
//!   corners on the crossed edges, oriented from the solid toward the void;
//! - **the clipped boundary**: every exterior face of the mesh (a face of one tetrahedron only)
//!   clipped to `ρ >= t`, oriented away from its tetrahedron.
//!
//! A crisp-edged result ([`FIELD_DENSITY_FILTERED`] present) is exported from the smooth
//! filtered density `ρ̃` instead: its projected density is `ρ = H_β(ρ̃)`, a steep step at
//! `ρ̃ = η`, so the solid `ρ >= t` is the region `ρ̃ >= H_β⁻¹(t)` with `β` at its final value
//! ([`TOPOLOGY_PROJECTION_BETA_MAX`]). Iso-surfacing the linear `ρ̃` there gives a smooth surface
//! that barely moves with `t` (every `t` in [`STL_THRESHOLD_RANGE`] maps within about `0.03` of
//! `η`), where the projected nodal density, near 0 or 1 at almost every node, would give a
//! staircase whose volume jumps with `t`.
//!
//! Every edge crossing is computed from the edge's two node indices in one fixed order, so the
//! tetrahedra and faces sharing an edge agree on its crossing point bit for bit and the two parts
//! join into one watertight, consistently oriented surface. Triangles that collapse onto a point
//! or an edge where `ρ == t` exactly at a node are left out, which keeps it closed.
//!
//! The pure functions ([`extract_isosurface_triangles`], [`write_binary_stl`]) build for every
//! target; [`export_topology_stl_to_path`] writes a file and exists on native targets only.

use std::collections::BTreeMap;

use cad_geom::det;

use fx_fea_types::{
    FIELD_DENSITY, FIELD_DENSITY_FILTERED, TOPOLOGY_PROJECTION_BETA_MAX, TOPOLOGY_PROJECTION_ETA, WireTopologySummary, WireVolumeField,
};

/// Default solid threshold `t`: a node is solid when `ρ >= 0.5`. The solver cuts the final shape it
/// checks at the same density ([`fx_fea_types::WireTopologyShape`]).
pub const DEFAULT_STL_THRESHOLD: f32 = 0.5;

/// Why nothing shows that the shape of an STL of `topology` cut at `threshold` holds its load, if so:
/// the final shape was never solved as a part, or it was at another threshold. `warnings` are the
/// result's own, which may say the first already.
#[must_use]
pub fn unchecked_shape_warning(topology: &WireTopologySummary, threshold: f32, warnings: &[String]) -> Option<String> {
    if topology.final_shape.is_none() {
        let said = warnings.iter().any(|w| w.starts_with("The final shape could not be checked"));
        return (!said).then(|| "The final shape was not solved as a part, so nothing shows that this one holds the load".to_owned());
    }
    ((threshold - DEFAULT_STL_THRESHOLD).abs() > 1e-4).then(|| {
        format!(
            "The final shape was checked at a density threshold of {DEFAULT_STL_THRESHOLD:.2}, and this file is cut at {threshold:.2}: nothing shows \
             that this shape holds the load"
        )
    })
}
/// Smallest and largest threshold the export accepts.
pub const STL_THRESHOLD_RANGE: (f32, f32) = (0.05, 0.95);
/// Metres to millimetres: SolidCraft's STL files are in millimetres.
pub const STL_SCALE_MM: f64 = 1000.0;
/// Most triangles one STL file may hold (about 1 GB on disk).
pub const MAX_STL_TRIANGLES: usize = 20_000_000;
/// Bytes of the fixed binary STL header.
pub const STL_HEADER_BYTES: usize = 80;
/// Bytes of one binary STL triangle record (normal, three corners, attribute count).
pub const STL_TRIANGLE_BYTES: usize = 50;

/// One output triangle: three corners, counter-clockwise seen from outside the solid.
pub type StlTriangle = [[f32; 3]; 3];

/// The `(position, density)` of mesh node `i` in output units.
type Node = ([f64; 3], f64);

/// The point where `ρ = t` on the edge between nodes `a` and `b`, computed from the edge's lower
/// node index to its higher one so every user of the edge gets the same bits.
fn crossing(nodes: &[Node], a: u32, b: u32, t: f64) -> [f32; 3] {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let (Some(&(p, rp)), Some(&(q, rq))) = (nodes.get(lo as usize), nodes.get(hi as usize)) else {
        return [0.0; 3];
    };
    let span = rq - rp;
    let s = if span == 0.0 { 0.5 } else { (t - rp) / span };
    if s <= 0.0 {
        return to_f32(p);
    }
    if s >= 1.0 {
        return to_f32(q);
    }
    to_f32([p[0] + s * (q[0] - p[0]), p[1] + s * (q[1] - p[1]), p[2] + s * (q[2] - p[2])])
}

/// The output position of node `i`.
fn node_point(nodes: &[Node], i: u32) -> [f32; 3] {
    nodes.get(i as usize).map_or([0.0; 3], |&(p, _)| to_f32(p))
}

// STL stores single-precision coordinates.
fn to_f32(p: [f64; 3]) -> [f32; 3] {
    [p[0] as f32, p[1] as f32, p[2] as f32]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn widen(p: [f32; 3]) -> [f64; 3] {
    [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]
}

/// Push `tri` unless two of its corners coincide (a sliver where `ρ == t` at a node).
fn push_tri(out: &mut Vec<StlTriangle>, tri: StlTriangle) {
    let [a, b, c] = tri;
    if a != b && b != c && c != a {
        out.push(tri);
    }
}

/// Push the polygon `poly` (counter-clockwise seen from outside) as a fan of triangles.
fn push_fan(out: &mut Vec<StlTriangle>, poly: &[[f32; 3]]) {
    if let Some((&first, rest)) = poly.split_first() {
        for pair in rest.windows(2) {
            if let [b, c] = pair {
                push_tri(out, [first, *b, *c]);
            }
        }
    }
}

/// The mean position of the nodes `ids`.
fn centroid(nodes: &[Node], ids: &[u32]) -> [f64; 3] {
    let mut sum = [0.0; 3];
    for &i in ids {
        if let Some(&(p, _)) = nodes.get(i as usize) {
            sum = [sum[0] + p[0], sum[1] + p[1], sum[2] + p[2]];
        }
    }
    let n = ids.len().max(1) as f64;
    [sum[0] / n, sum[1] / n, sum[2] / n]
}

/// The isosurface piece of one tetrahedron whose corners straddle `t`. Its normal points from
/// the solid corners toward the void ones (`ρ` is linear in the tetrahedron, so the piece is
/// planar and normal to `∇ρ`, and `void − solid` centroids always has a negative `∇ρ` component).
fn isosurface_piece(nodes: &[Node], tet: [u32; 4], solid: &[bool; 4], t: f64, out: &mut Vec<StlTriangle>) {
    let inside: Vec<u32> = tet.iter().zip(solid).filter(|(_, s)| **s).map(|(i, _)| *i).collect();
    let outside: Vec<u32> = tet.iter().zip(solid).filter(|(_, s)| !**s).map(|(i, _)| *i).collect();
    let toward_void = sub(centroid(nodes, &outside), centroid(nodes, &inside));
    let poly: Vec<[f32; 3]> = match (inside.as_slice(), outside.as_slice()) {
        ([a], [b, c, d]) | ([b, c, d], [a]) => vec![crossing(nodes, *a, *b, t), crossing(nodes, *a, *c, t), crossing(nodes, *a, *d, t)],
        // Two and two: the crossings on the four mixed edges, in cyclic order around the quad.
        ([i0, i1], [o0, o1]) => {
            vec![crossing(nodes, *i0, *o0, t), crossing(nodes, *i0, *o1, t), crossing(nodes, *i1, *o1, t), crossing(nodes, *i1, *o0, t)]
        }
        _ => return,
    };
    let w: Vec<[f64; 3]> = poly.iter().map(|&p| widen(p)).collect();
    let normal = match w.as_slice() {
        [a, b, c] => cross3(sub(*b, *a), sub(*c, *a)),
        [a, b, c, d] => cross3(sub(*c, *a), sub(*d, *b)),
        _ => return,
    };
    let mut poly = poly;
    if dot3(normal, toward_void) < 0.0 {
        poly.reverse();
    }
    push_fan(out, &poly);
}

/// The part of the exterior face `face` (counter-clockwise seen from outside the mesh) where
/// `ρ >= t`, clipped with one Sutherland–Hodgman pass so its orientation is kept.
fn clipped_face(nodes: &[Node], face: [u32; 3], t: f64, out: &mut Vec<StlTriangle>) {
    let is_solid = |i: u32| nodes.get(i as usize).is_some_and(|&(_, r)| r >= t);
    if !face.iter().any(|&i| is_solid(i)) {
        return;
    }
    let mut poly: Vec<[f32; 3]> = Vec::with_capacity(4);
    for k in 0..3 {
        let a = face[k];
        let b = face[(k + 1) % 3];
        if is_solid(a) {
            poly.push(node_point(nodes, a));
        }
        if is_solid(a) != is_solid(b) {
            poly.push(crossing(nodes, a, b, t));
        }
    }
    push_fan(out, &poly);
}

/// Validate the inputs and gather each node's scaled position and density (a non-finite
/// density counts as void).
fn gather_nodes(vol: &WireVolumeField, field_name: &str, threshold: f32, scale: f64) -> Result<Vec<Node>, String> {
    let (lo, hi) = STL_THRESHOLD_RANGE;
    if !threshold.is_finite() || !(lo..=hi).contains(&threshold) {
        return Err(format!("the STL threshold must be finite and in [{lo}, {hi}] (got {threshold})"));
    }
    if !scale.is_finite() || scale <= 0.0 {
        return Err("the STL scale must be finite and > 0".into());
    }
    if vol.tet_corners.is_empty() || vol.positions_m.is_empty() {
        return Err("the volume mesh is empty: there is nothing to export".into());
    }
    let field = vol
        .field(field_name)
        .ok_or_else(|| format!("the results carry no `{field_name}` field: STL export needs a solved topology optimization study"))?;
    if field.values.len() != vol.positions_m.len() {
        return Err(format!("the `{field_name}` field has {} values for {} nodes", field.values.len(), vol.positions_m.len()));
    }
    let n = vol.positions_m.len();
    if vol.tet_corners.iter().flatten().any(|&i| i as usize >= n) {
        return Err("a volume mesh tetrahedron names a node that does not exist".into());
    }
    let mut nodes = Vec::with_capacity(n);
    for (p, &r) in vol.positions_m.iter().zip(&field.values) {
        if !p.iter().all(|c| c.is_finite()) {
            return Err("the volume mesh has a non-finite node position".into());
        }
        let point = [f64::from(p[0]) * scale, f64::from(p[1]) * scale, f64::from(p[2]) * scale];
        if !point.iter().all(|c| c.is_finite()) {
            return Err("the volume mesh does not fit the STL scale".into());
        }
        nodes.push((point, if r.is_finite() { f64::from(r) } else { f64::NEG_INFINITY }));
    }
    Ok(nodes)
}

/// The closed, outward-oriented boundary of the region `ρ >= threshold` of the nodal scalar
/// `field_name` on `vol`, as triangles with coordinates multiplied by `scale` (use
/// [`STL_SCALE_MM`] for millimetres).
///
/// # Errors
/// A threshold outside [`STL_THRESHOLD_RANGE`], a non-positive scale, an empty mesh, a missing or
/// mis-sized field, an out-of-range tetrahedron corner, a non-finite position, no solid region at
/// the threshold, or more than [`MAX_STL_TRIANGLES`] triangles.
pub fn extract_isosurface_triangles(vol: &WireVolumeField, field_name: &str, threshold: f32, scale: f64) -> Result<Vec<StlTriangle>, String> {
    surface_at(vol, field_name, threshold, f64::from(threshold), scale)
}

/// The filtered density `ρ̃` whose projection `H_β(ρ̃)` (`β` = `beta`,
/// `η` = [`TOPOLOGY_PROJECTION_ETA`]) equals `threshold`: the inverse of the smoothed Heaviside
/// `H_β(ρ̃) = (tanh βη + tanh β(ρ̃ − η)) / (tanh βη + tanh β(1 − η))`.
///
/// Falls back to [`TOPOLOGY_PROJECTION_BETA_MAX`] only when `beta` is non-finite or `<= 0`.
#[must_use]
pub fn filtered_level_for_beta(threshold: f32, beta: f64) -> f64 {
    let beta = if beta.is_finite() && beta > 0.0 { beta } else { TOPOLOGY_PROJECTION_BETA_MAX };
    if beta < 1e-6 {
        return f64::from(threshold);
    }
    let eta = TOPOLOGY_PROJECTION_ETA;
    let (lo, hi) = (det::tanh(beta * eta), det::tanh(beta * (1.0 - eta)));
    let denom = lo + hi;
    if !denom.is_finite() || denom <= 0.0 {
        return f64::from(threshold);
    }
    let y = (f64::from(threshold) * denom - lo).clamp(-1.0 + 1e-12, 1.0 - 1e-12);
    eta + det::atanh(y) / beta
}

/// The filtered density `ρ̃` whose projection `H_β(ρ̃)` at full sharpness
/// (`β` = [`TOPOLOGY_PROJECTION_BETA_MAX`], `η` = [`TOPOLOGY_PROJECTION_ETA`]) equals `threshold`.
#[must_use]
pub fn filtered_level(threshold: f32) -> f64 {
    filtered_level_for_beta(threshold, TOPOLOGY_PROJECTION_BETA_MAX)
}

/// [`extract_isosurface_triangles`] of `field_name` at `level`, with `threshold` the solid
/// threshold the caller asked for (checked and named in messages).
fn surface_at(vol: &WireVolumeField, field_name: &str, threshold: f32, level: f64, scale: f64) -> Result<Vec<StlTriangle>, String> {
    let nodes = gather_nodes(vol, field_name, threshold, scale)?;
    let t = level;
    let mut out: Vec<StlTriangle> = Vec::new();
    // Sorted corner triple -> (tetrahedra sharing the face, the face oriented away from the
    // first one's fourth corner).
    let mut faces: BTreeMap<[u32; 3], (usize, [u32; 3])> = BTreeMap::new();
    for &tet in &vol.tet_corners {
        let solid = tet.map(|i| nodes.get(i as usize).is_some_and(|&(_, r)| r >= t));
        let n_solid = solid.iter().filter(|s| **s).count();
        if (1..=3).contains(&n_solid) {
            isosurface_piece(&nodes, tet, &solid, t, &mut out);
        }
        for opposite in 0..4 {
            let mut face = [0u32; 3];
            let mut k = 0;
            for (j, &i) in tet.iter().enumerate() {
                if j != opposite
                    && let Some(slot) = face.get_mut(k)
                {
                    *slot = i;
                    k += 1;
                }
            }
            let [a, b, c] = face.map(|i| nodes.get(i as usize).map_or([0.0; 3], |n| n.0));
            let apex = nodes.get(tet[opposite] as usize).map_or([0.0; 3], |n| n.0);
            if dot3(cross3(sub(b, a), sub(c, a)), sub(apex, a)) > 0.0 {
                face.swap(1, 2);
            }
            let mut key = face;
            key.sort_unstable();
            faces.entry(key).and_modify(|e| e.0 += 1).or_insert((1, face));
        }
        if out.len() > MAX_STL_TRIANGLES {
            return Err(format!("the solid needs more than {MAX_STL_TRIANGLES} STL triangles"));
        }
    }
    for (count, face) in faces.values() {
        if *count == 1 {
            clipped_face(&nodes, *face, t, &mut out);
        }
    }
    if out.len() > MAX_STL_TRIANGLES {
        return Err(format!("the solid needs more than {MAX_STL_TRIANGLES} STL triangles"));
    }
    if out.is_empty() {
        return Err(format!("no part of the mesh is solid at ρ >= {threshold}: lower the threshold"));
    }
    Ok(out)
}

/// The unit normal of `tri` (zero for a degenerate one).
// STL stores single-precision normals.
fn facet_normal(tri: &StlTriangle) -> [f32; 3] {
    let [a, b, c] = tri.map(widen);
    let n = cross3(sub(b, a), sub(c, a));
    let len = dot3(n, n).sqrt();
    if len > 0.0 && len.is_finite() { [(n[0] / len) as f32, (n[1] / len) as f32, (n[2] / len) as f32] } else { [0.0; 3] }
}

/// The 80-byte header: printable ASCII from `header` (anything else a space), zero padded, never
/// starting with `solid` (which readers take for an ASCII STL).
fn stl_header(header: &str) -> [u8; STL_HEADER_BYTES] {
    let mut text: Vec<u8> = header.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c as u8 } else { b' ' }).collect();
    if text.len() >= 5 && text.get(..5).is_some_and(|p| p.eq_ignore_ascii_case(b"solid")) {
        text.splice(0..0, *b"STL ");
    }
    let mut out = [0u8; STL_HEADER_BYTES];
    for (slot, byte) in out.iter_mut().zip(text) {
        *slot = byte;
    }
    out
}

/// A little-endian binary STL: the 80-byte `header`, the `u32` triangle count, then per
/// triangle its unit normal, three corners and a zero attribute count (50 bytes each).
///
/// # Errors
/// No triangles, more than [`MAX_STL_TRIANGLES`], or a non-finite coordinate.
pub fn write_binary_stl(tris: &[StlTriangle], header: &str) -> Result<Vec<u8>, String> {
    if tris.is_empty() {
        return Err("an STL file needs at least one triangle".into());
    }
    if tris.len() > MAX_STL_TRIANGLES {
        return Err(format!("an STL file may hold at most {MAX_STL_TRIANGLES} triangles"));
    }
    let count = u32::try_from(tris.len()).map_err(|_| "too many triangles for an STL file".to_owned())?;
    if tris.iter().flatten().flatten().any(|c| !c.is_finite()) {
        return Err("an STL triangle has a non-finite coordinate".into());
    }
    let mut out = Vec::with_capacity(STL_HEADER_BYTES + 4 + tris.len() * STL_TRIANGLE_BYTES);
    out.extend_from_slice(&stl_header(header));
    out.extend_from_slice(&count.to_le_bytes());
    for tri in tris {
        for v in std::iter::once(facet_normal(tri)).chain(tri.iter().copied()) {
            for c in v {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    Ok(out)
}

/// What [`export_topology_stl_to_path`] wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct StlExport {
    pub path: std::path::PathBuf,
    pub triangle_count: usize,
    pub threshold: f32,
    pub bytes: usize,
}

/// The STL bytes of the solid `ρ >= threshold` of a topology result, in millimetres, and its
/// triangle count, inverting a crisp-edged result's Heaviside projection using the solved
/// `projection_beta` (falling back to [`TOPOLOGY_PROJECTION_BETA_MAX`] only when `None` / legacy
/// or invalid). An older or grey-edged result without [`FIELD_DENSITY_FILTERED`] is cut from
/// [`FIELD_DENSITY`].
///
/// # Errors
/// As [`extract_isosurface_triangles`] and [`write_binary_stl`].
pub fn topology_stl_bytes_with_beta(
    vol: &WireVolumeField,
    threshold: f32,
    label: &str,
    projection_beta: Option<f64>,
) -> Result<(Vec<u8>, usize), String> {
    let tris = if vol.field(FIELD_DENSITY_FILTERED).is_some() {
        let beta = projection_beta.filter(|b| b.is_finite() && *b > 0.0).unwrap_or(TOPOLOGY_PROJECTION_BETA_MAX);
        surface_at(vol, FIELD_DENSITY_FILTERED, threshold, filtered_level_for_beta(threshold, beta), STL_SCALE_MM)?
    } else {
        extract_isosurface_triangles(vol, FIELD_DENSITY, threshold, STL_SCALE_MM)?
    };
    let header = format!("FEA topology {label} rho>={threshold:.2} mm");
    let bytes = write_binary_stl(&tris, &header)?;
    Ok((bytes, tris.len()))
}

/// The STL bytes of the solid `ρ >= threshold` of a topology result, in millimetres, and its
/// triangle count. Assumes full sharpness ([`TOPOLOGY_PROJECTION_BETA_MAX`]) when `projection_beta`
/// is not supplied; prefer [`topology_stl_bytes_with_beta`] when the solve summary is available.
///
/// # Errors
/// As [`extract_isosurface_triangles`] and [`write_binary_stl`].
pub fn topology_stl_bytes(vol: &WireVolumeField, threshold: f32, label: &str) -> Result<(Vec<u8>, usize), String> {
    topology_stl_bytes_with_beta(vol, threshold, label, None)
}

/// Write the solid `ρ >= threshold` of a topology result to `path` as a binary STL in
/// millimetres (creating its folder), using the solved `projection_beta` when provided.
///
/// # Errors
/// As [`topology_stl_bytes_with_beta`], or the file could not be written.
#[cfg(not(target_arch = "wasm32"))]
pub fn export_topology_stl_to_path_with_beta(
    vol: &WireVolumeField,
    threshold: f32,
    label: &str,
    projection_beta: Option<f64>,
    path: &std::path::Path,
) -> Result<StlExport, String> {
    let (bytes, triangle_count) = topology_stl_bytes_with_beta(vol, threshold, label, projection_beta)?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("create folder `{}`: {e}", parent.display()))?;
    }
    std::fs::write(path, &bytes).map_err(|e| format!("write `{}`: {e}", path.display()))?;
    Ok(StlExport { path: path.to_path_buf(), triangle_count, threshold, bytes: bytes.len() })
}

/// Write the solid `ρ >= threshold` of a topology result to `path` as a binary STL in
/// millimetres (creating its folder). Prefer [`export_topology_stl_to_path_with_beta`] when the
/// solve summary's `projection_beta` is known.
///
/// # Errors
/// As [`topology_stl_bytes`], or the file could not be written.
#[cfg(not(target_arch = "wasm32"))]
pub fn export_topology_stl_to_path(vol: &WireVolumeField, threshold: f32, label: &str, path: &std::path::Path) -> Result<StlExport, String> {
    export_topology_stl_to_path_with_beta(vol, threshold, label, None, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fx_fea_types::WireVolumeScalar;
    use std::collections::HashMap;

    /// A volume field over `positions` and `tets` with density `rho(p)` at each node.
    fn volume(positions: Vec<[f32; 3]>, tets: Vec<[u32; 4]>, rho: impl Fn([f32; 3]) -> f32) -> WireVolumeField {
        let values = positions.iter().map(|&p| rho(p)).collect();
        WireVolumeField {
            displacements_m: vec![[0.0; 3]; positions.len()],
            positions_m: positions,
            tet_corners: tets,
            fields: vec![WireVolumeScalar { name: FIELD_DENSITY.into(), values }],
        }
    }

    #[test]
    fn a_shape_nobody_solved_is_flagged_once() {
        let summary = |shape: serde_json::Value| -> WireTopologySummary {
            serde_json::from_value(serde_json::json!({
                "volume_fraction_target": 0.4, "volume_fraction_achieved": 0.4, "penalty": 3.0, "filter_radius_m": 0.002,
                "compliance_initial_j": 1.0, "compliance_final_j": 0.5, "iterations": 9, "converged": true, "final_shape": shape
            }))
            .unwrap()
        };
        let solved = summary(serde_json::json!({"compliance_j": 0.5, "max_displacement_m": 1e-4, "volume_fraction": 0.4}));
        assert_eq!(unchecked_shape_warning(&solved, DEFAULT_STL_THRESHOLD, &[]), None);
        let other = unchecked_shape_warning(&solved, 0.3, &[]).unwrap();
        assert!(other.contains("threshold of 0.50") && other.contains("cut at 0.30"), "{other}");
        let unsolved = summary(serde_json::Value::Null);
        assert!(unchecked_shape_warning(&unsolved, 0.5, &[]).is_some_and(|w| w.contains("not solved as a part")));
        let said = ["The final shape could not be checked: it is in two pieces".to_owned()];
        assert_eq!(unchecked_shape_warning(&unsolved, 0.5, &said), None, "the solver said so already");
    }

    /// The unit cube cut into five tetrahedra: node `i` is corner `(i & 1, i >> 1 & 1, i >> 2 & 1)`.
    fn five_tet_cube(rho: impl Fn([f32; 3]) -> f32) -> WireVolumeField {
        let positions = (0..8u32).map(|i| [(i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2 & 1) as f32]).collect();
        volume(positions, vec![[1, 2, 4, 7], [0, 1, 2, 4], [3, 1, 2, 7], [5, 1, 4, 7], [6, 2, 4, 7]], rho)
    }

    /// An `n × n × n` grid of unit-`h` cubes, each cut into the six Kuhn tetrahedra along its
    /// main diagonal (a conforming mesh).
    fn kuhn_grid(n: u32, h: f32, rho: impl Fn([f32; 3]) -> f32) -> WireVolumeField {
        let m = n + 1;
        let id = |x: u32, y: u32, z: u32| x + m * (y + m * z);
        let mut positions = Vec::new();
        for z in 0..m {
            for y in 0..m {
                for x in 0..m {
                    positions.push([x as f32 * h, y as f32 * h, z as f32 * h]);
                }
            }
        }
        let perms = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        let mut tets = Vec::new();
        for z in 0..n {
            for y in 0..n {
                for x in 0..n {
                    for perm in perms {
                        let mut c = [x, y, z];
                        let mut tet = [id(x, y, z), 0, 0, 0];
                        for (k, axis) in perm.into_iter().enumerate() {
                            c[axis] += 1;
                            tet[k + 1] = id(c[0], c[1], c[2]);
                        }
                        tets.push(tet);
                    }
                }
            }
        }
        volume(positions, tets, rho)
    }

    fn key(p: [f32; 3]) -> [u32; 3] {
        p.map(f32::to_bits)
    }

    /// Every directed edge is matched by exactly as many reversed ones: a closed surface with
    /// consistently oriented triangles.
    fn assert_watertight(tris: &[StlTriangle]) {
        let mut edges: HashMap<([u32; 3], [u32; 3]), i64> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
                *edges.entry((a, b)).or_default() += 1;
                *edges.entry((b, a)).or_default() -= 1;
            }
        }
        let open: Vec<_> = edges.iter().filter(|(_, n)| **n != 0).collect();
        assert!(open.is_empty(), "{} unmatched directed edges, e.g. {:?}", open.len(), open.first());
    }

    /// The enclosed volume by the divergence theorem (positive for outward normals).
    fn enclosed_volume(tris: &[StlTriangle]) -> f64 {
        tris.iter().map(|t| dot3(widen(t[0]), cross3(widen(t[1]), widen(t[2]))) / 6.0).sum()
    }

    #[test]
    fn linear_gradient_cube_gives_the_exact_closed_half_cube() {
        let vol = five_tet_cube(|p| p[0]);
        let tris = extract_isosurface_triangles(&vol, FIELD_DENSITY, 0.5, 1.0).unwrap();
        // 6 isosurface triangles (four 1/3 or 3/1 tetrahedra and one 2/2), the whole x = 1 face
        // (2) and three per side face (one 1-solid and one 2-solid corner triangle each).
        assert_eq!(tris.len(), 6 + 2 + 4 * 3);
        assert_watertight(&tris);
        let v = enclosed_volume(&tris);
        assert!((v - 0.5).abs() < 1e-6, "volume {v}");
        // Outward normals: the cut face points to −x (toward the void), the x = 1 face to +x.
        for t in &tris {
            let n = facet_normal(t);
            if t.iter().all(|p| p[0] == 0.5) {
                assert!(n[0] < -0.99, "cut face normal {n:?}");
            }
            if t.iter().all(|p| p[0] == 1.0) {
                assert!(n[0] > 0.99, "end face normal {n:?}");
            }
            assert!(t.iter().all(|p| p[0] >= 0.5), "every corner is in the solid half: {t:?}");
        }
        let stl = write_binary_stl(&tris, "test").unwrap();
        assert_eq!(stl.len(), 84 + 50 * tris.len());
        assert_eq!(u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize, tris.len());
    }

    #[test]
    fn scale_turns_metres_into_millimetres() {
        let vol = five_tet_cube(|p| p[0]);
        let tris = extract_isosurface_triangles(&vol, FIELD_DENSITY, 0.5, STL_SCALE_MM).unwrap();
        let v = enclosed_volume(&tris);
        assert!((v - 0.5e9).abs() < 1.0, "volume {v} mm^3");
        let (bytes, n) = topology_stl_bytes(&vol, 0.5, "cube").unwrap();
        assert_eq!((bytes.len(), n), (84 + 50 * tris.len(), tris.len()));
    }

    #[test]
    fn fully_solid_mesh_is_its_own_boundary() {
        let vol = five_tet_cube(|_| 1.0);
        let tris = extract_isosurface_triangles(&vol, FIELD_DENSITY, 0.5, 1.0).unwrap();
        assert_eq!(tris.len(), 12);
        assert_watertight(&tris);
        assert!((enclosed_volume(&tris) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn sphere_in_a_grid_is_closed_with_about_the_right_volume() {
        let (n, h) = (12, 1.0 / 12.0);
        let rho = |p: [f32; 3]| {
            let d = [p[0] - 0.5, p[1] - 0.5, p[2] - 0.5];
            1.0 - (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() / 0.8
        };
        let vol = kuhn_grid(n, h, rho);
        // ρ >= 0.5 is the ball of radius 0.4 about the centre.
        let tris = extract_isosurface_triangles(&vol, FIELD_DENSITY, 0.5, 1.0).unwrap();
        assert_watertight(&tris);
        let exact = 4.0 / 3.0 * std::f64::consts::PI * 0.4 * 0.4 * 0.4;
        let v = enclosed_volume(&tris);
        assert!((v - exact).abs() / exact < 0.05, "volume {v} vs {exact}");
    }

    #[test]
    fn crisp_results_export_from_the_filtered_density_whatever_the_threshold() {
        // A crisp-edged result: a ball of radius 0.3 whose filtered density ρ̃ ramps from 1 to 0
        // over three cells (as a density filter leaves it), and the projected nodal density
        // H_β(ρ̃) the worker writes beside it, nearly 0 or 1 at every node.
        let (n, h) = (16, 1.0 / 16.0);
        let filtered = move |p: [f32; 3]| {
            let d = [p[0] - 0.5, p[1] - 0.5, p[2] - 0.5];
            let r = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            (0.5 + (0.3 - r) / (3.0 * h)).clamp(0.0, 1.0)
        };
        let (beta, eta) = (TOPOLOGY_PROJECTION_BETA_MAX, TOPOLOGY_PROJECTION_ETA);
        let project = |x: f64| (det::tanh(beta * eta) + det::tanh(beta * (x - eta))) / (det::tanh(beta * eta) + det::tanh(beta * (1.0 - eta)));
        let mut vol = kuhn_grid(n, h, |p| project(f64::from(filtered(p))) as f32);
        let projected = vol.fields.clone();
        vol.fields.push(WireVolumeScalar { name: FIELD_DENSITY_FILTERED.into(), values: kuhn_grid(n, h, filtered).fields[0].values.clone() });
        for t in [0.05_f32, 0.3, 0.5, 0.7, 0.95] {
            let level = filtered_level(t);
            assert!((project(level) - f64::from(t)).abs() < 1e-9, "H_β(H_β⁻¹({t})) = {}", project(level));
            assert!((level - 0.5).abs() < 0.03, "every threshold maps close to η: {t} -> {level}");
        }
        let exact = 4.0 / 3.0 * std::f64::consts::PI * 0.3 * 0.3 * 0.3;
        let cut = |vol: &WireVolumeField, t: f32| {
            let (bytes, count) = topology_stl_bytes(vol, t, "ball").unwrap();
            assert_eq!(bytes.len(), 84 + 50 * count);
            let tris = if vol.field(FIELD_DENSITY_FILTERED).is_some() {
                surface_at(vol, FIELD_DENSITY_FILTERED, t, filtered_level(t), 1.0).unwrap()
            } else {
                extract_isosurface_triangles(vol, FIELD_DENSITY, t, 1.0).unwrap()
            };
            assert_eq!(tris.len(), count, "the export cuts the field this test measures");
            assert_watertight(&tris);
            (enclosed_volume(&tris), count)
        };
        let crisp: Vec<_> = [0.3, 0.5, 0.7].map(|t| cut(&vol, t)).into();
        let spread = |v: &[(f64, usize)]| {
            let (lo, hi) = v.iter().fold((f64::INFINITY, 0.0_f64), |(lo, hi), (x, _)| (lo.min(*x), hi.max(*x)));
            (hi - lo) / hi
        };
        // From t = 0.3 to 0.7 the level moves 2·atanh(0.4)/β = 0.0132 in ρ̃, which falls 1 per
        // 3h = 0.1875 of radius: the radius moves 0.0025 and the volume 3 · 0.0025 / 0.3 = 2.5%.
        assert!(spread(&crisp) < 0.03, "crisp volumes move with the threshold: {crisp:?}");
        assert!(crisp.iter().all(|(v, _)| (v - exact).abs() / exact < 0.05), "crisp volumes {crisp:?} vs {exact}");
        let (fewest, most) = crisp.iter().fold((usize::MAX, 0), |(lo, hi), (_, c)| (lo.min(*c), hi.max(*c)));
        assert!((most - fewest) as f64 <= 0.05 * most as f64, "crisp triangle counts {crisp:?}");
        // Cutting the projected density directly (as before) gives a volume that jumps with t.
        vol.fields = projected;
        let stepped: Vec<_> = [0.3, 0.5, 0.7].map(|t| cut(&vol, t)).into();
        assert!(spread(&stepped) > 5.0 * spread(&crisp), "stepped {stepped:?} vs crisp {crisp:?}");
    }

    #[test]
    fn rough_field_touching_the_boundary_stays_closed_and_oriented() {
        // A deterministic pseudo-random density, with exact hits on the threshold, over a grid
        // whose boundary the solid reaches.
        let vol = kuhn_grid(5, 0.2, |p| {
            let h = ((p[0] * 37.0 + p[1] * 91.0 + p[2] * 53.0) * 7.31).fract().abs();
            if h > 0.45 && h < 0.5 { 0.5 } else { h }
        });
        let tris = extract_isosurface_triangles(&vol, FIELD_DENSITY, 0.5, 1.0).unwrap();
        assert_watertight(&tris);
        assert!(enclosed_volume(&tris) > 0.0);
        assert!(tris.iter().all(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2]));
    }

    #[test]
    fn hostile_inputs_are_refused_cleanly() {
        let vol = five_tet_cube(|p| p[0]);
        for t in [0.0, 0.04, 0.96, 1.0, f32::NAN, f32::INFINITY, -0.5] {
            assert!(extract_isosurface_triangles(&vol, FIELD_DENSITY, t, 1.0).is_err(), "threshold {t}");
        }
        for s in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(extract_isosurface_triangles(&vol, FIELD_DENSITY, 0.5, s).is_err(), "scale {s}");
        }
        let missing = extract_isosurface_triangles(&vol, "von_mises_avg", 0.5, 1.0).unwrap_err();
        assert!(missing.contains("topology"), "{missing}");

        let empty = WireVolumeField { positions_m: Vec::new(), displacements_m: Vec::new(), tet_corners: Vec::new(), fields: Vec::new() };
        assert!(extract_isosurface_triangles(&empty, FIELD_DENSITY, 0.5, 1.0).unwrap_err().contains("empty"));

        let mut short = vol.clone();
        short.fields[0].values.pop();
        assert!(extract_isosurface_triangles(&short, FIELD_DENSITY, 0.5, 1.0).is_err());
        let mut bad_index = vol.clone();
        bad_index.tet_corners.push([0, 1, 2, 99]);
        assert!(extract_isosurface_triangles(&bad_index, FIELD_DENSITY, 0.5, 1.0).is_err());
        let mut bad_pos = vol.clone();
        bad_pos.positions_m[3] = [f32::NAN, 0.0, 0.0];
        assert!(extract_isosurface_triangles(&bad_pos, FIELD_DENSITY, 0.5, 1.0).is_err());

        let void = five_tet_cube(|_| 0.0);
        assert!(extract_isosurface_triangles(&void, FIELD_DENSITY, 0.5, 1.0).unwrap_err().contains("lower the threshold"));
        // A non-finite density counts as void rather than failing.
        let nan = five_tet_cube(|p| if p[0] == 0.0 { f32::NAN } else { 1.0 });
        assert_watertight(&extract_isosurface_triangles(&nan, FIELD_DENSITY, 0.5, 1.0).unwrap());

        assert!(write_binary_stl(&[], "x").is_err());
        assert!(write_binary_stl(&[[[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]], "x").is_err());
    }

    #[test]
    fn binary_stl_layout_is_little_endian_with_a_safe_header() {
        let tri = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let stl = write_binary_stl(&[tri], "solid name\u{1}é").unwrap();
        assert_eq!(stl.len(), 84 + 50);
        assert!(!stl.starts_with(b"solid"), "a binary STL must not look like an ASCII one");
        assert!(stl.starts_with(b"STL solid name  "));
        assert_eq!(&stl[80..84], &1u32.to_le_bytes());
        let f = |at: usize| f32::from_le_bytes(stl[at..at + 4].try_into().unwrap());
        assert_eq!([f(84), f(88), f(92)], [0.0, 0.0, 1.0], "normal");
        assert_eq!([f(108), f(112), f(116)], [1.0, 0.0, 0.0], "second corner");
        assert_eq!([f(120), f(124), f(128)], [0.0, 1.0, 0.0], "third corner");
        assert_eq!(&stl[132..134], &[0, 0], "attribute count");
        let long = write_binary_stl(&[tri], &"x".repeat(500)).unwrap();
        assert_eq!(long.len(), 134);
    }

    #[test]
    fn topology_stl_matches_solved_projection_beta_and_rejects_above_max_density() {
        // B4 reproduction: a short 1-iteration crisp run finished at beta = 1.0 with max filtered
        // density ~0.5073 (max projected density ~0.5079 < 0.70). Exporting at threshold 0.70 must
        // refuse cleanly (0 solid volume / error), never fabricate false triangles from beta = 64.
        let eta = TOPOLOGY_PROJECTION_ETA;
        let project =
            |beta: f64, x: f64| (det::tanh(beta * eta) + det::tanh(beta * (x - eta))) / (det::tanh(beta * eta) + det::tanh(beta * (1.0 - eta)));

        assert!((filtered_level_for_beta(0.7, 1.0) - 0.6869964108670013).abs() < 1e-6);
        assert!((filtered_level_for_beta(0.8, 1.0) - 0.7847225980214214).abs() < 1e-6);
        assert!((project(1.0, filtered_level_for_beta(0.7, 1.0)) - f64::from(0.7_f32)).abs() < 1e-12);
        assert!((project(1.0, filtered_level_for_beta(0.8, 1.0)) - f64::from(0.8_f32)).abs() < 1e-12);
        assert!((filtered_level_for_beta(0.5, 1.0) - 0.5).abs() < 1e-12);
        assert!((filtered_level_for_beta(0.7, 1e-9) - f64::from(0.7_f32)).abs() < 1e-12);
        assert!((filtered_level_for_beta(0.7, f64::NAN) - filtered_level(0.7)).abs() < 1e-12);
        assert!((filtered_level_for_beta(0.7, -2.0) - filtered_level(0.7)).abs() < 1e-12);

        let low_filtered = |p: [f32; 3]| 0.3073_f32 + 0.20_f32 * p[0]; // range [0.3073, 0.5073]
        let mut short_vol = kuhn_grid(6, 1.0 / 6.0, |p| project(1.0, f64::from(low_filtered(p))) as f32);
        short_vol
            .fields
            .push(WireVolumeScalar { name: FIELD_DENSITY_FILTERED.into(), values: kuhn_grid(6, 1.0 / 6.0, low_filtered).fields[0].values.clone() });
        let max_rho = short_vol.field(FIELD_DENSITY).unwrap().values.iter().copied().fold(0.0_f32, f32::max);
        assert!((f64::from(max_rho) - 0.5079).abs() < 1e-3, "max projected density {max_rho}");
        let err = topology_stl_bytes_with_beta(&short_vol, 0.7, "cant-b1", Some(1.0)).unwrap_err();
        assert!(err.contains("no part of the mesh is solid at ρ >= 0.7"), "{err}");

        // Compare thresholds 0.2 / 0.5 / 0.8 on a linear ramp in filtered density [0, 1] at
        // beta = 1.0, beta = 4.0 and beta = 64.0: every beta satisfies H_beta(level) == threshold,
        // volumes strictly decrease with threshold, and short runs (beta = 1 / 4) move much further
        // across thresholds than a fully sharpened beta = 64 run.
        let mut ramp = kuhn_grid(10, 0.1, |p| p[0]);
        ramp.fields.push(WireVolumeScalar { name: FIELD_DENSITY_FILTERED.into(), values: ramp.fields[0].values.clone() });
        let mut spans = Vec::new();
        for beta in [1.0_f64, 4.0, TOPOLOGY_PROJECTION_BETA_MAX] {
            let mut vols = Vec::new();
            for t in [0.2_f32, 0.5, 0.8] {
                let level = filtered_level_for_beta(t, beta);
                assert!((project(beta, level) - f64::from(t)).abs() < 1e-9, "beta={beta}, t={t}");
                let (bytes, count) = topology_stl_bytes_with_beta(&ramp, t, "ramp", Some(beta)).unwrap();
                assert_eq!(bytes.len(), 84 + 50 * count);
                let tris = surface_at(&ramp, FIELD_DENSITY_FILTERED, t, level, 1.0).unwrap();
                assert_eq!(tris.len(), count);
                assert_watertight(&tris);
                let v = enclosed_volume(&tris);
                // On a unit cube with rho_tilde(x) = x, solid region x >= level has exact volume 1 - level.
                assert!((v - (1.0 - level)).abs() < 1e-5, "beta={beta} t={t}: volume {v} vs {}", 1.0 - level);
                vols.push(v);
            }
            assert!(vols[0] > vols[1] && vols[1] > vols[2], "distinct strictly decreasing cuts for beta={beta}: {vols:?}");
            spans.push(vols[0] - vols[2]);
        }
        assert!(spans[0] > spans[1] && spans[1] > spans[2], "shorter runs have wider threshold spans: {spans:?}");
        assert!(spans[0] > 0.50 && spans[1] > 0.25 && spans[2] < 0.05, "unexpected spans: {spans:?}");

        // Legacy fallback (None) matches TOPOLOGY_PROJECTION_BETA_MAX.
        assert_eq!(
            topology_stl_bytes_with_beta(&ramp, 0.7, "ramp", None).unwrap(),
            topology_stl_bytes_with_beta(&ramp, 0.7, "ramp", Some(TOPOLOGY_PROJECTION_BETA_MAX)).unwrap()
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn export_writes_the_file_it_reports() {
        let dir = std::env::temp_dir().join(format!("fx-stl-{}", std::process::id()));
        let path = dir.join("nested").join("topo.stl");
        let vol = five_tet_cube(|p| p[0]);
        let done = export_topology_stl_to_path(&vol, 0.5, "cube", &path).unwrap();
        assert_eq!(done.triangle_count, 20);
        assert_eq!(done.bytes, 84 + 50 * 20);
        assert_eq!(std::fs::read(&path).unwrap().len(), done.bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
