//! ParaView `.vtu` export (VTK XML `UnstructuredGrid`, ASCII), written in plain Rust.
//!
//! The surface export writes the exterior result surface ([`WireSurfaceField`]) as linear
//! triangles (`VTK_TRIANGLE = 5`) with every nodal field, the displacement vector, the
//! unaveraged von Mises stress per triangle and the CAD face index. The volumetric export asks
//! `fea-worker` for its full volume mesh ([`fx_fea_types::WireJob::export_volume_vtu`]), keeps it
//! in the result's cache entry and copies it out.
//!
//! A modal or linear buckling (multi-frame) result also writes every mode's shape as
//! `Mode_N_Shape` (vector) and `Mode_N_Mag` (scalar) point data; a single static frame's output
//! is unchanged.
//!
//! A thermal result writes its temperature as `Temperature_C` and its heat-flux magnitude as
//! `HeatFlux_W_m2` (plus the `HeatFlux_Vector_W_m2` vector when the worker sent its components).
//!
//! A nonlinear static result (Phase 4A) writes its final state (the last frame: every converged
//! load increment's frame before it is history, not a mode) with the equivalent plastic strain as
//! `PlasticStrain_PEEQ` and the contact pressure as `ContactPressure_Pa`.
//!
//! A transient thermal result (Phase 4C) writes its final time (the last frame) with
//! `Temperature_C` and `HeatFlux_W_m2`; a harmonic result writes the frame of its resonance peak
//! (displacement amplitude). Neither takes its frames for mode shapes.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use cad_values::Vec3;
use fx_fea_types::{
    FIELD_CONTACT_PRESSURE, FIELD_DISP_MAG, FIELD_HEAT_FLUX_MAG, FIELD_HEAT_FLUX_X, FIELD_HEAT_FLUX_Y, FIELD_HEAT_FLUX_Z, FIELD_PLASTIC_STRAIN,
    FIELD_TEMPERATURE, FIELD_VON_MISES_AVG, FIELD_VON_MISES_UNAVG, FeaStudy, FieldLocation, SurfaceFrame, WireResultSummary, WireSurfaceField,
};
use solidcraft_engine::kernel::form_maths;
use solidcraft_exchange::Tolerance;

use crate::worker::{CancelHandle, ProgressSlot, SolveFailure};

/// VTK cell type of a linear triangle.
pub const VTK_TRIANGLE: u8 = 5;

/// Longest file stem [`sanitize_file_stem`] keeps.
const MAX_STEM: usize = 64;

/// A file stem safe on every platform: ASCII letters, digits, `-` and `_` kept, anything else
/// `_`, at most 64 characters, never empty.
#[must_use]
pub fn sanitize_file_stem(raw: &str) -> String {
    let stem: String = raw.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(MAX_STEM).collect();
    if stem.chars().all(|c| c == '_') { "study".to_owned() } else { stem }
}

/// `<cache_root>/exports/<sanitized study id>.<ext>`.
///
/// # Errors
/// No cache folder (the browser build).
pub fn default_export_path(cache_dir: Option<&str>, study_id: &str, ext: &str) -> Result<PathBuf, String> {
    let root = crate::worker::resolve_cache_root(cache_dir)?;
    let ext = sanitize_file_stem(ext);
    Ok(root.join("exports").join(format!("{}.{ext}", sanitize_file_stem(study_id))))
}

/// An XML-safe data array name: letters, digits and `_`.
fn array_name(raw: &str) -> String {
    let name: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if name.is_empty() { "field".to_owned() } else { name }
}

/// Point-data name of the temperature field (°C).
pub const VTU_TEMPERATURE: &str = "Temperature_C";
/// Point-data name of the heat-flux magnitude (W/m²).
pub const VTU_HEAT_FLUX: &str = "HeatFlux_W_m2";
/// Point-data name of the heat-flux vector (W/m²).
pub const VTU_HEAT_FLUX_VECTOR: &str = "HeatFlux_Vector_W_m2";
/// Point-data name of the equivalent plastic strain (dimensionless).
pub const VTU_PLASTIC_STRAIN: &str = "PlasticStrain_PEEQ";
/// Point-data name of the contact pressure (Pa).
pub const VTU_CONTACT_PRESSURE: &str = "ContactPressure_Pa";

/// The point-data name of a field: `von_mises_avg` in `Pa` is `von_mises_avg_pa`; the thermal
/// fields have fixed names ([`VTU_TEMPERATURE`], [`VTU_HEAT_FLUX`]).
fn field_array_name(name: &str, unit: &str) -> String {
    match name {
        FIELD_TEMPERATURE => return VTU_TEMPERATURE.to_owned(),
        FIELD_HEAT_FLUX_MAG => return VTU_HEAT_FLUX.to_owned(),
        FIELD_PLASTIC_STRAIN => return VTU_PLASTIC_STRAIN.to_owned(),
        FIELD_CONTACT_PRESSURE => return VTU_CONTACT_PRESSURE.to_owned(),
        _ => {}
    }
    let unit = array_name(unit).to_ascii_lowercase();
    if unit.is_empty() || unit == "field" || unit == "1" { array_name(name) } else { array_name(&format!("{name}_{unit}")) }
}

/// Text safe inside an XML comment (no `--`, no control characters).
fn comment_text(raw: &str) -> String {
    raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().replace("--", "- -")
}

fn push_f32(out: &mut String, v: f32) {
    let v = if v.is_finite() { v } else { 0.0 };
    let _ = write!(out, "{v} ");
}

fn open_array(out: &mut String, ty: &str, name: &str, components: usize) {
    let _ = write!(out, "        <DataArray type=\"{ty}\" Name=\"{name}\"");
    if components > 1 {
        let _ = write!(out, " NumberOfComponents=\"{components}\"");
    }
    out.push_str(" format=\"ascii\">\n          ");
}

fn close_array(out: &mut String) {
    out.push_str("\n        </DataArray>\n");
}

/// The mode number of frame `idx` when it is a mode shape: the `N` of a `Mode N` in its label
/// (`Mode 2`, `Buckling Mode 2 (λ = 3.1)`), else (in a multi-frame field) `idx + 1`; `None` for
/// a static frame.
#[must_use]
pub fn frame_mode_number(field: &WireSurfaceField, idx: usize) -> Option<usize> {
    let frame = field.frame(idx)?;
    let label = frame.label.trim();
    if let Some(n) = labelled_mode_number(label) {
        return Some(n);
    }
    (field.frames.len() > 1 && !label.eq_ignore_ascii_case("static")).then_some(idx + 1)
}

/// The number right after the first `Mode` (any case) in `label`.
fn labelled_mode_number(label: &str) -> Option<usize> {
    let lower = label.to_ascii_lowercase();
    let at = lower.find("mode")?;
    let rest = lower.get(at + 4..)?.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<usize>().ok()
}

/// A displacement's length, through solidcore's maths (a zero vector has length 0).
fn displacement_length(u: [f32; 3]) -> f32 {
    let v = Vec3::new(f64::from(u[0]), f64::from(u[1]), f64::from(u[2]));
    form_maths::selection_unit(v).map_or(0.0, |dir| form_maths::component_along(v, dir) as f32)
}

/// One mode's shape vector and magnitude as point data.
fn write_mode_arrays(out: &mut String, frame: &SurfaceFrame, mode: usize, nv: usize, used: &mut Vec<String>) {
    let mut shape = format!("Mode_{mode}_Shape");
    let mut mag = format!("Mode_{mode}_Mag");
    if used.contains(&shape) {
        // Two frames claimed the same mode number: keep both, distinctly named.
        shape = format!("Mode_{mode}_{}_Shape", used.len());
        mag = format!("Mode_{mode}_{}_Mag", used.len());
    }
    used.push(shape.clone());
    open_array(out, "Float32", &shape, 3);
    for i in 0..nv {
        let u = frame.displacements_m.get(i).copied().unwrap_or([0.0; 3]);
        u.iter().for_each(|c| push_f32(out, *c));
    }
    close_array(out);
    open_array(out, "Float32", &mag, 1);
    match frame.fields.iter().find(|f| f.name == FIELD_DISP_MAG && f.location == FieldLocation::Node && f.values.len() == nv) {
        Some(f) => f.values.iter().for_each(|v| push_f32(out, *v)),
        None => (0..nv).for_each(|i| push_f32(out, displacement_length(frame.displacements_m.get(i).copied().unwrap_or([0.0; 3])))),
    }
    close_array(out);
}

/// The surface field as VTK XML `UnstructuredGrid` text.
///
/// # Errors
/// The field's arrays disagree in length.
pub fn surface_vtu_string(field: &WireSurfaceField) -> Result<String, String> {
    surface_vtu_string_with(field, false)
}

/// [`surface_vtu_string`] of a nonlinear static result when `nonlinear`: its final state (the
/// last frame) is written, and no frame is taken for a mode shape.
///
/// # Errors
/// The field's arrays disagree in length.
pub fn surface_vtu_string_with(field: &WireSurfaceField, nonlinear: bool) -> Result<String, String> {
    let frame = if nonlinear { VtuFrame::Single(field.frames.len().saturating_sub(1)) } else { VtuFrame::Modes };
    surface_vtu_string_frame(field, frame)
}

/// Which frame(s) of a surface field a `.vtu` export writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VtuFrame {
    /// The first frame, plus every frame of a multi-frame (modal or buckling) field as a mode
    /// shape: the static, modal and buckling export.
    Modes,
    /// This one frame only (a nonlinear final state, a transient final time or a harmonic peak).
    Single(usize),
}

/// The frame a result's surface `.vtu` export writes: a nonlinear static or transient thermal
/// result's last frame, a harmonic result's resonance peak frame, else the static / mode-shape
/// export ([`VtuFrame::Modes`]).
#[must_use]
pub fn export_frame(summary: &WireResultSummary, field: &WireSurfaceField) -> VtuFrame {
    let last = field.frames.len().saturating_sub(1);
    if let Some(h) = &summary.harmonic {
        return VtuFrame::Single(harmonic_peak_frame(h, field).unwrap_or(0).min(last));
    }
    if summary.nonlinear.is_some() || summary.transient_thermal.is_some() {
        return VtuFrame::Single(last);
    }
    VtuFrame::Modes
}

/// The time (s) or frequency (Hz) a transient or harmonic frame's label names: `t = 12.00 s`
/// gives 12, `204.0 Hz` gives 204 (`None`: no finite number).
#[must_use]
pub fn frame_label_value(label: &str) -> Option<f64> {
    let value = label.split_once('=').map_or(label, |(_, v)| v);
    value.split_whitespace().next()?.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The frame whose label value ([`frame_label_value`]) is nearest `target` (frames without one
/// are skipped; `None`: no frame has one, or `target` is not finite).
#[must_use]
pub fn nearest_labelled_frame(field: &WireSurfaceField, target: f64) -> Option<usize> {
    if !target.is_finite() {
        return None;
    }
    field
        .frames
        .iter()
        .enumerate()
        .filter_map(|(k, f)| frame_label_value(&f.label).map(|v| (k, (v - target).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k)
}

/// The surface frame of a harmonic result's resonance peak. The worker thins the sweep to at
/// most 32 frames (always keeping the peak), so the frame is matched by the frequency in its
/// label; frames without one fall back to the largest deflection.
#[must_use]
pub fn harmonic_peak_frame(summary: &fx_fea_types::WireHarmonicSummary, field: &WireSurfaceField) -> Option<usize> {
    let peak_hz = if summary.peak_frequency_hz.is_finite() {
        summary.peak_frequency_hz
    } else {
        summary.peak_index().and_then(|i| summary.sweep.get(i)).map_or(f64::NAN, |p| p.frequency_hz)
    };
    nearest_labelled_frame(field, peak_hz).or_else(|| {
        let size = |m: f32| if m.is_finite() { m } else { f32::NEG_INFINITY };
        field.frames.iter().enumerate().max_by(|a, b| size(a.1.max_displacement_m).total_cmp(&size(b.1.max_displacement_m))).map(|(k, _)| k)
    })
}

/// [`surface_vtu_string`] writing the frame(s) `which` names.
///
/// # Errors
/// The field's arrays disagree in length.
pub fn surface_vtu_string_frame(field: &WireSurfaceField, which: VtuFrame) -> Result<String, String> {
    let (shown, write_modes) = match which {
        VtuFrame::Modes => (0, true),
        VtuFrame::Single(idx) => (idx, false),
    };
    let nv = field.positions_m.len();
    let nt = field.tri_indices.len();
    if field.tri_face.len() != nt {
        return Err(format!("surface field has {} face tags for {nt} triangles", field.tri_face.len()));
    }
    if field.tri_indices.iter().flatten().any(|&i| i as usize >= nv) {
        return Err("surface field triangle index out of bounds".into());
    }
    let frame = field.frame(shown);
    let node_fields: Vec<_> =
        frame.map(|f| f.fields.iter().filter(|x| x.location == FieldLocation::Node && x.values.len() == nv).collect()).unwrap_or_default();
    let has_vm = node_fields.iter().any(|f| f.name == FIELD_VON_MISES_AVG);
    let has_temperature = node_fields.iter().any(|f| f.name == FIELD_TEMPERATURE);
    let flux_components: Vec<_> = [FIELD_HEAT_FLUX_X, FIELD_HEAT_FLUX_Y, FIELD_HEAT_FLUX_Z]
        .iter()
        .filter_map(|name| node_fields.iter().find(|f| f.name == *name).copied())
        .collect();
    let unavg = field.field(shown, FIELD_VON_MISES_UNAVG).filter(|f| f.location == FieldLocation::TriangleCorner);

    let mut out = String::with_capacity(64 + nv * 80 + nt * 40);
    out.push_str("<?xml version=\"1.0\"?>\n");
    out.push_str(
        "<!-- SolidCraft FEA exterior result surface. Units: metres, pascals, degrees Celsius, W/m^2. cad_face_id indexes these CAD faces:\n",
    );
    for (i, name) in field.face_names.iter().enumerate() {
        let _ = writeln!(out, "     {i}: {}", comment_text(name));
    }
    out.push_str("-->\n");
    out.push_str("<VTKFile type=\"UnstructuredGrid\" version=\"0.1\" byte_order=\"LittleEndian\">\n  <UnstructuredGrid>\n");
    let _ = writeln!(out, "    <Piece NumberOfPoints=\"{nv}\" NumberOfCells=\"{nt}\">");

    // Point data: displacement vector and every nodal scalar.
    out.push_str("      <PointData Vectors=\"Displacement\"");
    if has_vm {
        out.push_str(" Scalars=\"von_mises_avg_pa\"");
    } else if has_temperature {
        let _ = write!(out, " Scalars=\"{VTU_TEMPERATURE}\"");
    }
    out.push_str(">\n");
    open_array(&mut out, "Float32", "Displacement", 3);
    let disp = frame.map_or(&[][..], |f| f.displacements_m.as_slice());
    for i in 0..nv {
        let u = disp.get(i).copied().unwrap_or([0.0; 3]);
        u.iter().for_each(|c| push_f32(&mut out, *c));
    }
    close_array(&mut out);
    for f in &node_fields {
        open_array(&mut out, "Float32", &field_array_name(&f.name, &f.unit), 1);
        f.values.iter().for_each(|v| push_f32(&mut out, *v));
        close_array(&mut out);
    }
    if let [qx, qy, qz] = flux_components.as_slice() {
        open_array(&mut out, "Float32", VTU_HEAT_FLUX_VECTOR, 3);
        for i in 0..nv {
            for c in [qx, qy, qz] {
                push_f32(&mut out, c.values.get(i).copied().unwrap_or(0.0));
            }
        }
        close_array(&mut out);
    }
    let mut used = Vec::new();
    for (idx, frame) in field.frames.iter().enumerate().filter(|_| write_modes) {
        if let Some(mode) = frame_mode_number(field, idx) {
            write_mode_arrays(&mut out, frame, mode, nv, &mut used);
        }
    }
    out.push_str("      </PointData>\n");

    // Cell data: unaveraged von Mises (each triangle's largest corner) and CAD face index.
    out.push_str("      <CellData Scalars=\"cad_face_id\">\n");
    if let Some(un) = unavg {
        open_array(&mut out, "Float32", "von_mises_unavg_cell_pa", 1);
        for (tri, corners) in field.tri_indices.iter().enumerate() {
            let peak = un.corner_values(tri, *corners).map_or(0.0, |c| c.iter().copied().fold(f32::NEG_INFINITY, f32::max));
            push_f32(&mut out, peak);
        }
        close_array(&mut out);
    }
    open_array(&mut out, "Int32", "cad_face_id", 1);
    for f in &field.tri_face {
        let _ = write!(out, "{} ", i32::try_from(*f).unwrap_or(-1));
    }
    close_array(&mut out);
    out.push_str("      </CellData>\n");

    out.push_str("      <Points>\n");
    open_array(&mut out, "Float32", "Points", 3);
    for p in &field.positions_m {
        p.iter().for_each(|c| push_f32(&mut out, *c));
    }
    close_array(&mut out);
    out.push_str("      </Points>\n      <Cells>\n");
    open_array(&mut out, "Int64", "connectivity", 1);
    for t in &field.tri_indices {
        let _ = write!(out, "{} {} {} ", t[0], t[1], t[2]);
    }
    close_array(&mut out);
    open_array(&mut out, "Int64", "offsets", 1);
    for i in 1..=nt {
        let _ = write!(out, "{} ", i.saturating_mul(3));
    }
    close_array(&mut out);
    open_array(&mut out, "UInt8", "types", 1);
    for _ in 0..nt {
        let _ = write!(out, "{VTK_TRIANGLE} ");
    }
    close_array(&mut out);
    out.push_str("      </Cells>\n    </Piece>\n  </UnstructuredGrid>\n</VTKFile>\n");
    Ok(out)
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<usize, String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("create folder `{}`: {e}", parent.display()))?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("write `{}`: {e}", path.display()))?;
    Ok(bytes.len())
}

/// Write the surface field to `path` as a `.vtu`; returns the bytes written.
///
/// # Errors
/// The field is inconsistent or the file could not be written.
pub fn write_surface_vtu(field: &WireSurfaceField, path: &Path) -> Result<usize, String> {
    write_surface_vtu_with(field, false, path)
}

/// [`write_surface_vtu`] of a nonlinear static result when `nonlinear` (see
/// [`surface_vtu_string_with`]).
///
/// # Errors
/// The field is inconsistent or the file could not be written.
pub fn write_surface_vtu_with(field: &WireSurfaceField, nonlinear: bool, path: &Path) -> Result<usize, String> {
    let text = surface_vtu_string_with(field, nonlinear)?;
    write_file(path, text.as_bytes())
}

/// Write the frame(s) `which` names of `field` to `path` (see [`surface_vtu_string_frame`]).
///
/// # Errors
/// The field's arrays disagree in length, or the file could not be written.
pub fn write_surface_vtu_frame(field: &WireSurfaceField, which: VtuFrame, path: &Path) -> Result<usize, String> {
    let text = surface_vtu_string_frame(field, which)?;
    write_file(path, text.as_bytes())
}

/// What an export wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtuExport {
    pub path: PathBuf,
    pub bytes: usize,
    pub volumetric: bool,
    pub solve_hash: String,
}

/// Solve `study` (from cache when it can) and export its results as a `.vtu` to `out_path`
/// (default [`default_export_path`]): the exterior surface, or with `volumetric` the worker's
/// whole volume mesh.
///
/// # Errors
/// The solve failed, the worker wrote no volume mesh, or the file could not be written.
#[allow(clippy::too_many_arguments)]
pub fn export_study_vtu(
    doc_json: &str,
    study: &FeaStudy,
    tolerance: Tolerance,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    out_path: Option<&Path>,
    volumetric: bool,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<VtuExport, SolveFailure> {
    let path = match out_path {
        Some(p) => p.to_path_buf(),
        None => default_export_path(cache_dir, &study.id, "vtu").map_err(SolveFailure::plain)?,
    };
    let prepared = crate::prepare_study(doc_json, study, tolerance, worker_bin, cancel)?;
    if volumetric {
        let solve_hash = prepared.staleness(study).solve_hash;
        let cached = crate::worker::cached_volume_vtu(&solve_hash, cache_dir);
        let src = match cached {
            Some(src) => src,
            None => {
                let done = crate::solve_prepared(&prepared, study, worker_bin, cache_dir, true, true, cancel, progress)?;
                crate::worker::cached_volume_vtu(&done.staleness.solve_hash, cache_dir).ok_or_else(|| {
                    SolveFailure::plain("fea-worker wrote no volume mesh (`results/mesh.vtu`); rebuild fea-worker with volume .vtu export")
                })?
            }
        };
        let bytes = std::fs::read(&src).map_err(|e| SolveFailure::plain(format!("read `{}`: {e}", src.display())))?;
        let written = write_file(&path, &bytes).map_err(SolveFailure::plain)?;
        return Ok(VtuExport { path, bytes: written, volumetric: true, solve_hash });
    }
    let done = crate::solve_prepared(&prepared, study, worker_bin, cache_dir, false, false, cancel, progress)?;
    let field = done.surface_field.as_ref().ok_or_else(|| SolveFailure::plain("these results carry no surface field to export"))?;
    let text = surface_vtu_string_frame(field, export_frame(&done.summary, field)).map_err(SolveFailure::plain)?;
    let bytes = write_file(&path, text.as_bytes()).map_err(SolveFailure::plain)?;
    Ok(VtuExport { path, bytes, volumetric: false, solve_hash: done.staleness.solve_hash })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fx_fea_types::{NamedScalarField, SurfaceFrame};

    fn field() -> WireSurfaceField {
        let node = |name: &str, unit: &str, values: Vec<f32>| NamedScalarField {
            name: name.into(),
            unit: unit.into(),
            location: FieldLocation::Node,
            min_val: values.iter().copied().fold(f32::INFINITY, f32::min),
            max_val: values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            values,
        };
        WireSurfaceField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0], [0.1, 0.01, 0.0]],
            tri_indices: vec![[0, 1, 2], [1, 3, 2]],
            tri_face: vec![0, 1],
            face_names: vec!["F1:base".into(), "F1:end--x".into()],
            element_edges: Vec::new(),
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vec![[0.0; 3], [5e-6, 0.0, 0.0], [0.0; 3], [4e-6, 0.0, 0.0]],
                max_displacement_m: 5e-6,
                fields: vec![
                    node(FIELD_VON_MISES_AVG, "Pa", vec![8e6, 12e6, 9e6, f32::NAN]),
                    node(fx_fea_types::FIELD_DISP_MAG, "m", vec![0.0, 5e-6, 0.0, 4e-6]),
                    NamedScalarField {
                        name: FIELD_VON_MISES_UNAVG.into(),
                        unit: "Pa".into(),
                        location: FieldLocation::TriangleCorner,
                        min_val: 7e6,
                        max_val: 13e6,
                        values: vec![7e6, 13e6, 9e6, 11e6, 10e6, 8.5e6],
                    },
                ],
            }],
        }
    }

    /// The text between `<tag ...Name="name"...>` and its `</DataArray>`, split on whitespace.
    fn array<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
        let at = xml.find(&format!("Name=\"{name}\"")).unwrap_or_else(|| panic!("no array {name}"));
        let body_start = at + xml[at..].find('>').unwrap() + 1;
        let body_end = body_start + xml[body_start..].find("</DataArray>").unwrap();
        xml[body_start..body_end].split_whitespace().collect()
    }

    #[test]
    fn surface_vtu_is_well_formed_vtk_xml_with_every_field() {
        let xml = surface_vtu_string(&field()).unwrap();
        assert!(xml.starts_with("<?xml version=\"1.0\"?>"));
        assert!(xml.contains("<VTKFile type=\"UnstructuredGrid\""));
        assert!(xml.contains("<Piece NumberOfPoints=\"4\" NumberOfCells=\"2\">"));
        assert!(xml.contains("<PointData Vectors=\"Displacement\" Scalars=\"von_mises_avg_pa\">"));
        assert_eq!(array(&xml, "Displacement").len(), 12);
        assert_eq!(array(&xml, "von_mises_avg_pa"), ["8000000", "12000000", "9000000", "0"], "non-finite values are written as 0");
        assert_eq!(array(&xml, "disp_mag_m").len(), 4);
        assert_eq!(array(&xml, "von_mises_unavg_cell_pa"), ["13000000", "11000000"]);
        assert_eq!(array(&xml, "cad_face_id"), ["0", "1"]);
        assert_eq!(array(&xml, "Points").len(), 12);
        assert_eq!(array(&xml, "connectivity"), ["0", "1", "2", "1", "3", "2"]);
        assert_eq!(array(&xml, "offsets"), ["3", "6"]);
        assert_eq!(array(&xml, "types"), ["5", "5"]);
        // Tags balance, and face names cannot end the header comment early.
        for tag in ["VTKFile", "UnstructuredGrid", "Piece", "PointData", "CellData", "Points", "Cells"] {
            assert_eq!(xml.matches(&format!("<{tag}")).count(), xml.matches(&format!("</{tag}>")).count(), "{tag}");
        }
        assert_eq!(xml.matches("<DataArray").count(), xml.matches("</DataArray>").count());
        assert_eq!(xml.matches("--").count(), 2, "only the comment's own delimiters: {xml}");
        assert!(xml.contains("1: F1:end- -x"));
    }

    #[test]
    fn surface_vtu_refuses_inconsistent_fields_and_writes_files() {
        let mut bad = field();
        bad.tri_face.pop();
        assert!(surface_vtu_string(&bad).is_err());
        let mut bad = field();
        bad.tri_indices[0] = [0, 1, 9];
        assert!(surface_vtu_string(&bad).is_err());
        // No frames: geometry only, no Scalars attribute pointing at a missing array.
        let mut bare = field();
        bare.frames.clear();
        let xml = surface_vtu_string(&bare).unwrap();
        assert!(!xml.contains("Scalars=\"von_mises_avg_pa\"") && !xml.contains("von_mises_unavg_cell_pa"));

        let dir = std::env::temp_dir().join(format!("fx-fea-vtu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("out.vtu");
        let n = write_surface_vtu(&field(), &path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len() as usize, n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_static_frame_writes_no_mode_arrays() {
        let xml = surface_vtu_string(&field()).unwrap();
        assert!(!xml.contains("Mode_"), "static output is unchanged");
        assert_eq!(frame_mode_number(&field(), 0), None);
    }

    #[test]
    fn modal_vtu_writes_every_mode_shape_and_magnitude() {
        let mode = |n: usize, disp: Vec<[f32; 3]>, with_mag: bool| SurfaceFrame {
            label: format!("Mode {n}"),
            max_displacement_m: 1.0,
            fields: if with_mag {
                vec![NamedScalarField {
                    name: fx_fea_types::FIELD_DISP_MAG.into(),
                    unit: "m".into(),
                    location: FieldLocation::Node,
                    min_val: 0.0,
                    max_val: 1.0,
                    values: vec![0.0, 1.0, 0.5, 0.25],
                }]
            } else {
                Vec::new()
            },
            displacements_m: disp,
        };
        let mut modal = field();
        modal.frames = vec![
            mode(1, vec![[0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.5, 0.0], [0.0, 0.25, 0.0]], true),
            mode(2, vec![[0.0; 3], [0.6, 0.8, 0.0], [0.0, 0.0, -1.0], [0.0; 3]], false),
        ];
        let xml = surface_vtu_string(&modal).unwrap();
        assert_eq!(array(&xml, "Mode_1_Shape").len(), 12);
        assert_eq!(array(&xml, "Mode_1_Mag"), ["0", "1", "0.5", "0.25"]);
        assert_eq!(array(&xml, "Mode_2_Shape")[3..6], ["0.6", "0.8", "0"]);
        let mag2: Vec<f32> = array(&xml, "Mode_2_Mag").iter().map(|v| v.parse().unwrap()).collect();
        assert_eq!(mag2.len(), 4);
        assert!((mag2[1] - 1.0).abs() < 1e-5 && (mag2[2] - 1.0).abs() < 1e-5 && mag2[0] == 0.0, "{mag2:?}");
        assert!(xml.contains("NumberOfComponents=\"3\" format=\"ascii\">") && xml.contains("Name=\"Mode_2_Shape\" NumberOfComponents=\"3\""));
        assert_eq!(xml.matches("<DataArray").count(), xml.matches("</DataArray>").count());
        // Unlabelled extra frames count from 1; a "Static" frame is never a mode.
        let mut mixed = field();
        mixed.frames.push(mode(1, vec![[0.0; 3]; 4], true));
        assert_eq!(frame_mode_number(&mixed, 0), None);
        assert_eq!(frame_mode_number(&mixed, 1), Some(1));
        mixed.frames[1].label = "Shape".into();
        assert_eq!(frame_mode_number(&mixed, 1), Some(2));
    }

    #[test]
    fn buckling_vtu_writes_every_mode_shape_like_modal() {
        let mode = |label: &str, disp: Vec<[f32; 3]>| SurfaceFrame {
            label: label.into(),
            max_displacement_m: 1.0,
            fields: vec![NamedScalarField {
                name: fx_fea_types::FIELD_DISP_MAG.into(),
                unit: "m".into(),
                location: FieldLocation::Node,
                min_val: 0.0,
                max_val: 1.0,
                values: vec![0.0, 1.0, 0.5, 0.0],
            }],
            displacements_m: disp,
        };
        let mut buckle = field();
        buckle.frames = vec![
            mode("Buckling Mode 1 (λ = 3.25)", vec![[0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.5, 0.0], [0.0; 3]]),
            mode("Buckling Mode 2 (λ = 12.5)", vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0; 3], [0.0; 3]]),
            mode("Mode 3", vec![[0.0, 0.0, 1.0]; 4]),
        ];
        assert_eq!((1..=3).map(|i| frame_mode_number(&buckle, i - 1)).collect::<Vec<_>>(), [Some(1), Some(2), Some(3)]);
        let xml = surface_vtu_string(&buckle).unwrap();
        for k in 1..=3 {
            assert_eq!(array(&xml, &format!("Mode_{k}_Shape")).len(), 12, "mode {k} shape");
            assert_eq!(array(&xml, &format!("Mode_{k}_Mag")).len(), 4, "mode {k} magnitude");
        }
        assert_eq!(array(&xml, "Mode_2_Shape")[3..6], ["1", "0", "0"]);
        assert_eq!(xml.matches("<DataArray").count(), xml.matches("</DataArray>").count());
        // A single labelled buckling mode is still a mode; zero frames (tension only) export geometry alone.
        let mut one = buckle.clone();
        one.frames.truncate(1);
        assert_eq!(frame_mode_number(&one, 0), Some(1));
        assert!(surface_vtu_string(&one).unwrap().contains("Mode_1_Shape"));
        let mut none = buckle;
        none.frames.clear();
        let xml = surface_vtu_string(&none).unwrap();
        assert!(!xml.contains("Mode_"));
        assert_eq!(labelled_mode_number("Static"), None);
        assert_eq!(labelled_mode_number("mode"), None);
        assert_eq!(labelled_mode_number("MODE 7x"), Some(7));
    }

    #[test]
    fn export_paths_are_sanitized_under_the_cache_exports_folder() {
        assert_eq!(sanitize_file_stem("axial-bar_2"), "axial-bar_2");
        assert_eq!(sanitize_file_stem("../../etc/passwd"), ".._.._etc_passwd".replace('.', "_"));
        assert_eq!(sanitize_file_stem("  "), "study");
        assert_eq!(sanitize_file_stem("///"), "study");
        assert_eq!(sanitize_file_stem(&"x".repeat(200)).len(), MAX_STEM);
        let dir = std::env::temp_dir().join("fx-fea-export-root");
        let p = default_export_path(Some(dir.to_str().unwrap()), "my study/1", "vtu").unwrap();
        assert_eq!(p, dir.join("exports").join("my_study_1.vtu"));
        assert_eq!(field_array_name("von_mises_avg", "Pa"), "von_mises_avg_pa");
        assert_eq!(field_array_name("ratio", ""), "ratio");
        assert_eq!(array_name("a<b\"c"), "a_b_c");
    }

    fn thermal_field(with_components: bool, with_stress: bool) -> WireSurfaceField {
        let node = |name: &str, unit: &str, values: Vec<f32>| NamedScalarField {
            name: name.into(),
            unit: unit.into(),
            location: FieldLocation::Node,
            min_val: values.iter().copied().fold(f32::INFINITY, f32::min),
            max_val: values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            values,
        };
        let mut sf = field();
        let mut fields =
            vec![node(FIELD_TEMPERATURE, "°C", vec![20.0, 42.5, 60.0, 100.0]), node(FIELD_HEAT_FLUX_MAG, "W/m²", vec![1e3, 4e4, 2e4, 0.0])];
        if with_components {
            fields.push(node(FIELD_HEAT_FLUX_X, "W/m²", vec![1e3, 4e4, 0.0, 0.0]));
            fields.push(node(FIELD_HEAT_FLUX_Y, "W/m²", vec![0.0, 0.0, 2e4, 0.0]));
            fields.push(node(FIELD_HEAT_FLUX_Z, "W/m²", vec![0.0, 0.0, 0.0, 0.0]));
        }
        if with_stress {
            sf.frames[0].label = "Thermal Stress".into();
            sf.frames[0].fields.extend(fields);
        } else {
            sf.frames[0] = SurfaceFrame { label: "Thermal".into(), displacements_m: vec![[0.0; 3]; 4], max_displacement_m: 0.0, fields };
        }
        sf
    }

    #[test]
    fn thermal_vtu_writes_temperature_and_heat_flux_point_data() {
        let xml = surface_vtu_string(&thermal_field(false, false)).unwrap();
        assert!(xml.contains("<PointData Vectors=\"Displacement\" Scalars=\"Temperature_C\">"), "{xml}");
        assert_eq!(array(&xml, VTU_TEMPERATURE), ["20", "42.5", "60", "100"]);
        assert_eq!(array(&xml, VTU_HEAT_FLUX), ["1000", "40000", "20000", "0"]);
        assert!(!xml.contains(VTU_HEAT_FLUX_VECTOR), "no vector without its components");
        assert!(!xml.contains("von_mises") && !xml.contains("Mode_"));
        assert!(!xml.contains("Name=\"temperature"), "the temperature is written once, under its fixed name");

        let xml = surface_vtu_string(&thermal_field(true, false)).unwrap();
        assert_eq!(array(&xml, VTU_HEAT_FLUX_VECTOR), ["1000", "0", "0", "40000", "0", "0", "0", "20000", "0", "0", "0", "0"]);
        assert_eq!(xml.matches("<DataArray").count(), xml.matches("</DataArray>").count());

        // Thermal stress: von Mises stays the active scalar, the temperature rides along.
        let xml = surface_vtu_string(&thermal_field(false, true)).unwrap();
        assert!(xml.contains("Scalars=\"von_mises_avg_pa\""));
        assert_eq!(array(&xml, VTU_TEMPERATURE).len(), 4);
        assert_eq!(array(&xml, VTU_HEAT_FLUX).len(), 4);
        assert_eq!(array(&xml, "Displacement").len(), 12);
        assert_eq!(field_array_name(FIELD_TEMPERATURE, "°C"), VTU_TEMPERATURE);
        assert_eq!(field_array_name(FIELD_HEAT_FLUX_MAG, "W/m²"), VTU_HEAT_FLUX);
    }

    /// A nonlinear result: two thinned increments (`λ = …`, displacement and contact pressure
    /// only), then the final state with every field, plastic strain included.
    fn nonlinear_field() -> WireSurfaceField {
        let node = |name: &str, unit: &str, values: Vec<f32>| NamedScalarField {
            name: name.into(),
            unit: unit.into(),
            location: FieldLocation::Node,
            min_val: values.iter().copied().fold(f32::INFINITY, f32::min),
            max_val: values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            values,
        };
        let mut sf = field();
        let mut last = sf.frames.remove(0);
        last.label = "λ = 1.00".into();
        last.displacements_m = vec![[0.0; 3], [9e-4, 0.0, 0.0], [0.0; 3], [8e-4, 0.0, 0.0]];
        last.fields.push(node(FIELD_PLASTIC_STRAIN, "", vec![0.0, 0.012, 0.0, 0.004]));
        last.fields.push(node(FIELD_CONTACT_PRESSURE, "Pa", vec![0.0, 0.0, 3e7, 2e7]));
        let increment = |lf: f32| SurfaceFrame {
            label: format!("λ = {lf:.2}"),
            displacements_m: vec![[0.0, 0.0, 0.0], [lf * 9e-4, 0.0, 0.0], [0.0; 3], [lf * 8e-4, 0.0, 0.0]],
            max_displacement_m: lf * 9e-4,
            fields: vec![node(FIELD_CONTACT_PRESSURE, "Pa", vec![0.0, 0.0, lf * 3e7, lf * 2e7])],
        };
        sf.frames = vec![increment(0.25), increment(0.5), last];
        sf
    }

    #[test]
    fn nonlinear_surface_vtu_writes_the_final_state_with_plastic_strain_and_contact_pressure() {
        let sf = nonlinear_field();
        let xml = surface_vtu_string_with(&sf, true).unwrap();
        assert_eq!(array(&xml, VTU_PLASTIC_STRAIN), ["0", "0.012", "0", "0.004"]);
        assert_eq!(array(&xml, VTU_CONTACT_PRESSURE), ["0", "0", "30000000", "20000000"]);
        assert_eq!(array(&xml, "Displacement")[3], "0.0009", "the final increment's displacement is written");
        assert!(xml.contains("Scalars=\"von_mises_avg_pa\""));
        assert_eq!(array(&xml, "von_mises_unavg_cell_pa"), ["13000000", "11000000"]);
        assert!(!xml.contains("Mode_"), "load increments are not mode shapes");
        assert_eq!(field_array_name(FIELD_PLASTIC_STRAIN, ""), VTU_PLASTIC_STRAIN);
        assert_eq!(field_array_name(FIELD_CONTACT_PRESSURE, "Pa"), VTU_CONTACT_PRESSURE);
        // Read as an ordinary field, the first frame is written (and the old behaviour holds).
        assert_eq!(surface_vtu_string(&field()).unwrap(), surface_vtu_string_with(&field(), false).unwrap());
        // An empty nonlinear field still writes a well-formed file.
        let mut empty = sf.clone();
        empty.frames.clear();
        let xml = surface_vtu_string_with(&empty, true).unwrap();
        assert!(xml.trim_end().ends_with("</VTKFile>"));
        let dir = std::env::temp_dir().join(format!("fx-vtu-nonlinear-{}", std::process::id()));
        let path = dir.join("nl.vtu");
        let n = write_surface_vtu_with(&sf, true, &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().len(), n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A transient thermal result: one frame per stored time (`t = …`), the last the final time.
    fn transient_field() -> WireSurfaceField {
        let node = |name: &str, unit: &str, values: Vec<f32>| NamedScalarField {
            name: name.into(),
            unit: unit.into(),
            location: FieldLocation::Node,
            min_val: values.iter().copied().fold(f32::INFINITY, f32::min),
            max_val: values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            values,
        };
        let mut sf = field();
        let frame = |t: f32| SurfaceFrame {
            label: format!("t = {t} s"),
            displacements_m: vec![[0.0; 3]; 4],
            max_displacement_m: 0.0,
            fields: vec![
                node(FIELD_TEMPERATURE, "°C", vec![20.0, 20.0 + t, 20.0 + 2.0 * t, 20.0]),
                node(FIELD_HEAT_FLUX_MAG, "W/m²", vec![0.0, 10.0 * t, 5.0 * t, 0.0]),
            ],
        };
        sf.frames = vec![frame(0.0), frame(30.0), frame(60.0)];
        sf
    }

    /// A harmonic result: one amplitude frame per sweep frequency (`f = …`).
    fn harmonic_field() -> WireSurfaceField {
        let mut sf = field();
        let frame = |f: f32, a: f32| SurfaceFrame {
            label: format!("{f:.1} Hz"),
            displacements_m: vec![[0.0; 3], [0.0, 0.0, a], [0.0; 3], [0.0, 0.0, a * 0.5]],
            max_displacement_m: a,
            fields: Vec::new(),
        };
        sf.frames = vec![frame(10.0, 1e-5), frame(250.0, 4e-4), frame(500.0, 2e-6)];
        sf
    }

    fn summary_json() -> fx_fea_types::WireResultSummary {
        serde_json::from_value(serde_json::json!({"protocol_version":2,"job_id":"j","study_id":"s","node_count":4,"element_count":1,
            "dof_count":12,"equation_count":12,"factor_entries":1,"mesh_volume_m3":1e-6,"cad_volume_error_rel":null,
            "min_scaled_jacobian":0.5,"straightened_edges":0,"unsnapped_vertices":0,"max_displacement_m":1e-6,
            "max_von_mises_pa":1.0,"min_safety_factor":null,"applied_force_n":[0.0,0.0,0.0],"reaction_force_n":[0.0,0.0,0.0],
            "equilibrium_error_rel":0.0,"strain_energy_j":0.0,"mesh_elapsed_ms":1,"solve_elapsed_ms":1,"warnings":[]}))
        .unwrap()
    }

    #[test]
    fn transient_vtu_writes_the_final_time_with_temperature_and_heat_flux() {
        let sf = transient_field();
        let mut sum = summary_json();
        assert_eq!(export_frame(&sum, &sf), VtuFrame::Modes, "a plain result keeps the static / mode export");
        sum.transient_thermal = Some(fx_fea_types::WireTransientThermalSummary {
            end_time_s: 60.0,
            dt_s: 1.0,
            initial_temp_c: 20.0,
            step_count: 60,
            min_temperature_c: 20.0,
            max_temperature_c: 140.0,
            history: Vec::new(),
        });
        assert_eq!(export_frame(&sum, &sf), VtuFrame::Single(2));
        let xml = surface_vtu_string_frame(&sf, export_frame(&sum, &sf)).unwrap();
        assert!(xml.contains("Scalars=\"Temperature_C\""), "{xml}");
        assert_eq!(array(&xml, VTU_TEMPERATURE), ["20", "80", "140", "20"], "the final time is written");
        assert_eq!(array(&xml, VTU_HEAT_FLUX), ["0", "600", "300", "0"]);
        assert!(!xml.contains("Mode_"), "time frames are not mode shapes");
        // An empty transient field still writes a well-formed file.
        let mut empty = sf;
        empty.frames.clear();
        let xml = surface_vtu_string_frame(&empty, export_frame(&sum, &empty)).unwrap();
        assert!(xml.trim_end().ends_with("</VTKFile>"));
    }

    #[test]
    fn harmonic_vtu_writes_the_resonance_peak_frame() {
        let sf = harmonic_field();
        let mut sum = summary_json();
        let point = |f: f64, a: f64| fx_fea_types::WireHarmonicPoint { frequency_hz: f, max_amplitude_m: a, phase_deg: -90.0 };
        let mut h = fx_fea_types::WireHarmonicSummary {
            start_hz: 10.0,
            stop_hz: 500.0,
            damping_ratio: 0.02,
            peak_frequency_hz: 250.0,
            peak_amplitude_m: 4e-4,
            // The worker thins the sweep's frames: sweep point 3 is surface frame 1.
            sweep: vec![point(10.0, 1e-5), point(100.0, 3e-5), point(200.0, 9e-5), point(250.0, 4e-4), point(500.0, 2e-6)],
        };
        sum.harmonic = Some(h.clone());
        assert_eq!(export_frame(&sum, &sf), VtuFrame::Single(1), "matched by the frequency in the frame label");
        assert_eq!(frame_label_value("204.0 Hz"), Some(204.0));
        assert_eq!(frame_label_value("t = 12.00 s"), Some(12.0));
        assert_eq!(frame_label_value("t = NaN s"), None);
        assert_eq!(frame_label_value(""), None);
        // Unlabelled frames fall back to the largest deflection; a non-finite peak to the sweep's.
        let mut unlabelled = sf.clone();
        for f in &mut unlabelled.frames {
            f.label.clear();
        }
        assert_eq!(harmonic_peak_frame(&h, &unlabelled), Some(1));
        let mut nan_peak = h.clone();
        nan_peak.peak_frequency_hz = f64::NAN;
        assert_eq!(harmonic_peak_frame(&nan_peak, &sf), Some(1));
        let xml = surface_vtu_string_frame(&sf, export_frame(&sum, &sf)).unwrap();
        assert_eq!(array(&xml, "Displacement")[3..6], ["0", "0", "0.0004"], "the peak frame's amplitude");
        assert!(!xml.contains("Mode_"), "frequency frames are not mode shapes");
        // A peak past the last frame is clamped, never out of bounds.
        h.sweep.push(point(600.0, 9e-4));
        h.peak_frequency_hz = 600.0;
        sum.harmonic = Some(h);
        assert_eq!(export_frame(&sum, &sf), VtuFrame::Single(2));
        assert!(surface_vtu_string_frame(&sf, VtuFrame::Single(99)).unwrap().trim_end().ends_with("</VTKFile>"));
        let dir = std::env::temp_dir().join(format!("fx-vtu-harmonic-{}", std::process::id()));
        let path = dir.join("h.vtu");
        let text = surface_vtu_string_frame(&sf, export_frame(&sum, &sf)).unwrap();
        assert_eq!(write_file(&path, text.as_bytes()).unwrap(), text.len());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
