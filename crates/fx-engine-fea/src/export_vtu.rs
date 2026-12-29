//! ParaView `.vtu` export (VTK XML `UnstructuredGrid`, ASCII), written in plain Rust.
//!
//! The surface export writes the exterior result surface ([`WireSurfaceField`]) as linear
//! triangles (`VTK_TRIANGLE = 5`) with every nodal field, the displacement vector, the
//! unaveraged von Mises stress per triangle and the CAD face index. The volumetric export asks
//! `fea-worker` for its full volume mesh ([`fx_fea_types::WireJob::export_volume_vtu`]), keeps it
//! in the result's cache entry and copies it out.
//!
//! A modal or linear buckling (multi-frame) result writes every mode's normalized dimensionless
//! shape as `Mode_N_Shape` (vector) and `Mode_N_Mag` (scalar) point data without physical
//! displacement units (`Displacement` / `disp_*_m`), matching the volumetric `.vtu`; a single
//! static frame's output is unchanged.
//!
//! A thermal result writes its temperature as `Temperature_C` and its heat-flux magnitude as
//! `HeatFlux_W_m2` (plus the `HeatFlux_Vector_W_m2` vector when the worker sent its components).
//!
//! A nonlinear static result (Phase 4A) writes its final state (the last frame: every converged
//! load increment's frame before it is history, not a mode) with the equivalent plastic strain as
//! `PlasticStrain_PEEQ`. Each frame writes contact pressure as the triangle mean `ContactPressure_Pa`
//! and three cell scalars `ContactPressureCorner0_Pa` through `ContactPressureCorner2_Pa` in connectivity
//! order. Older results with nodal pressure keep `ContactPressure_Pa` as point data.
//!
//! A transient thermal result (Phase 4C) writes its final time (the last frame) with
//! `Temperature_C` and `HeatFlux_W_m2`; a harmonic result writes the frame of its resonance peak
//! (displacement amplitude); a drop test writes its peak-stress frame; a random vibration (PSD)
//! result writes its 3σ peak frame by default (or the UI-selected 1σ / 3σ frame); a topology
//! optimization writes its final layout. None of these takes its frames for mode shapes, and
//! every exported surface `.vtu` carries the exported frame's label and index explicitly.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use cad_values::Vec3;
use fx_fea_types::{
    FIELD_CONTACT_PRESSURE, FIELD_DENSITY, FIELD_DISP_MAG, FIELD_DISP_X, FIELD_DISP_Y, FIELD_DISP_Z, FIELD_FATIGUE_DAMAGE, FIELD_FATIGUE_LOG_LIFE,
    FIELD_FATIGUE_SF, FIELD_HEAT_FLUX_MAG, FIELD_HEAT_FLUX_X, FIELD_HEAT_FLUX_Y, FIELD_HEAT_FLUX_Z, FIELD_PLASTIC_STRAIN, FIELD_PRESSURE,
    FIELD_PRINCIPAL_MAX, FIELD_PRINCIPAL_MIN, FIELD_TEMPERATURE, FIELD_VELOCITY_MAG, FIELD_VELOCITY_X, FIELD_VELOCITY_Y, FIELD_VELOCITY_Z,
    FIELD_VON_MISES_AVG, FIELD_VON_MISES_UNAVG, FeaStudy, FieldLocation, PSD_FRAME_3SIGMA, SurfaceFrame, WireDropSummary, WireResultSummary,
    WireSurfaceField, WireVolumeField,
};
use solidcraft_engine::kernel::form_maths;
use solidcraft_exchange::Tolerance;

use crate::worker::{CancelHandle, ProgressSlot, SolveFailure};

/// VTK cell type of a linear triangle.
pub const VTK_TRIANGLE: u8 = 5;
/// VTK cell type of a linear tetrahedron.
pub const VTK_TETRA: u8 = 10;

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

/// Canonical VTU `DataArray` specification shared across surface and volume `.vtu` exports (E3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanonicalVtuField {
    /// Wire scalar field key (`fx_fea_types::FIELD_*`).
    pub wire_name: &'static str,
    /// Canonical VTU `DataArray` `Name` attribute.
    pub vtu_name: &'static str,
    /// SI unit string (`""` for dimensionless quantities).
    pub unit: &'static str,
    /// Component count (`1` for scalar, `3` for 3D vector).
    pub components: usize,
}

/// Point-data vector name of nodal displacement (m, 3 components).
pub const VTU_DISPLACEMENT: &str = "Displacement";
/// Point-data vector name of a single-frame dimensionless mode shape (3 components).
pub const VTU_MODE_SHAPE: &str = "ModeShape";
/// Point-data scalar name of a single-frame dimensionless mode-shape magnitude (1 component).
pub const VTU_MODE_MAG: &str = "ModeShape_Mag";
/// Point-data scalar name of nodal-averaged von Mises stress (Pa, 1 component).
pub const VTU_VON_MISES_AVG: &str = "von_mises_avg_pa";
/// Cell-data scalar name of per-triangle peak unaveraged von Mises stress (Pa, 1 component).
pub const VTU_VON_MISES_UNAVG_CELL: &str = "von_mises_unavg_cell_pa";
/// Point-data scalar name of maximum principal stress (Pa, 1 component).
pub const VTU_PRINCIPAL_MAX: &str = "principal_max_pa";
/// Point-data scalar name of minimum principal stress (Pa, 1 component).
pub const VTU_PRINCIPAL_MIN: &str = "principal_min_pa";
/// Point-data scalar name of displacement magnitude (m, 1 component).
pub const VTU_DISP_MAG: &str = "disp_mag_m";
/// Point-data name of the temperature field (°C, 1 component).
pub const VTU_TEMPERATURE: &str = "Temperature_C";
/// Point-data name of the heat-flux magnitude (W/m², 1-component scalar).
pub const VTU_HEAT_FLUX: &str = "HeatFlux_W_m2";
/// Point-data name of the heat-flux vector (W/m², 3-component vector).
pub const VTU_HEAT_FLUX_VECTOR: &str = "HeatFlux_Vector_W_m2";
/// Point-data name of the equivalent plastic strain (dimensionless, 1 component).
pub const VTU_PLASTIC_STRAIN: &str = "PlasticStrain_PEEQ";
/// Contact pressure in Pa, averaged over each triangle for face-specific data or nodal for legacy results.
pub const VTU_CONTACT_PRESSURE: &str = "ContactPressure_Pa";
/// Contact pressure at each local triangle corner in the order of the VTK connectivity.
pub const VTU_CONTACT_PRESSURE_CORNERS: [&str; 3] = ["ContactPressureCorner0_Pa", "ContactPressureCorner1_Pa", "ContactPressureCorner2_Pa"];
/// Point-data scalar name of `log10(N)` fatigue life (1 component).
pub const VTU_FATIGUE_LOG_LIFE: &str = "fatigue_log_life_log10_n_";
/// Point-data scalar name of Miner fatigue damage (dimensionless, 1 component).
pub const VTU_FATIGUE_DAMAGE: &str = "fatigue_damage";
/// Point-data scalar name of design-life fatigue safety factor (dimensionless, 1 component).
pub const VTU_FATIGUE_SF: &str = "fatigue_sf";
/// Point-data scalar name of SIMP topology density (dimensionless, 1 component).
pub const VTU_DENSITY: &str = "density";

/// Shared canonical mapping from wire scalar field keys to VTU array names, units, and component
/// counts (E3). Both surface `.vtu` and volume `.vtu` (`volume_field_vtu_string` and worker
/// `mesh.vtu`) align on these exact names and component counts:
/// - Fatigue: `fatigue_log_life_log10_n_` (1-comp), `fatigue_damage` (1-comp), `fatigue_sf` (1-comp)
/// - Thermal: `Temperature_C` (1-comp), `HeatFlux_W_m2` (1-comp scalar), `HeatFlux_Vector_W_m2` (3-comp vector)
/// - Drop test / structural: `Displacement` (3-comp vector), `von_mises_avg_pa` (1-comp), `disp_mag_m` (1-comp)
pub const CANONICAL_VTU_FIELDS: &[CanonicalVtuField] = &[
    CanonicalVtuField { wire_name: FIELD_VON_MISES_AVG, vtu_name: VTU_VON_MISES_AVG, unit: "Pa", components: 1 },
    CanonicalVtuField { wire_name: FIELD_PRINCIPAL_MAX, vtu_name: VTU_PRINCIPAL_MAX, unit: "Pa", components: 1 },
    CanonicalVtuField { wire_name: FIELD_PRINCIPAL_MIN, vtu_name: VTU_PRINCIPAL_MIN, unit: "Pa", components: 1 },
    CanonicalVtuField { wire_name: FIELD_DISP_MAG, vtu_name: VTU_DISP_MAG, unit: "m", components: 1 },
    CanonicalVtuField { wire_name: FIELD_DISP_X, vtu_name: "disp_x_m", unit: "m", components: 1 },
    CanonicalVtuField { wire_name: FIELD_DISP_Y, vtu_name: "disp_y_m", unit: "m", components: 1 },
    CanonicalVtuField { wire_name: FIELD_DISP_Z, vtu_name: "disp_z_m", unit: "m", components: 1 },
    CanonicalVtuField { wire_name: FIELD_TEMPERATURE, vtu_name: VTU_TEMPERATURE, unit: "C", components: 1 },
    CanonicalVtuField { wire_name: FIELD_HEAT_FLUX_MAG, vtu_name: VTU_HEAT_FLUX, unit: "W/m^2", components: 1 },
    CanonicalVtuField { wire_name: FIELD_HEAT_FLUX_X, vtu_name: "heat_flux_x_w_m_2", unit: "W/m^2", components: 1 },
    CanonicalVtuField { wire_name: FIELD_HEAT_FLUX_Y, vtu_name: "heat_flux_y_w_m_2", unit: "W/m^2", components: 1 },
    CanonicalVtuField { wire_name: FIELD_HEAT_FLUX_Z, vtu_name: "heat_flux_z_w_m_2", unit: "W/m^2", components: 1 },
    CanonicalVtuField { wire_name: FIELD_PLASTIC_STRAIN, vtu_name: VTU_PLASTIC_STRAIN, unit: "", components: 1 },
    CanonicalVtuField { wire_name: FIELD_CONTACT_PRESSURE, vtu_name: VTU_CONTACT_PRESSURE, unit: "Pa", components: 1 },
    CanonicalVtuField { wire_name: FIELD_FATIGUE_LOG_LIFE, vtu_name: VTU_FATIGUE_LOG_LIFE, unit: "log10(N)", components: 1 },
    CanonicalVtuField { wire_name: FIELD_FATIGUE_DAMAGE, vtu_name: VTU_FATIGUE_DAMAGE, unit: "", components: 1 },
    CanonicalVtuField { wire_name: FIELD_FATIGUE_SF, vtu_name: VTU_FATIGUE_SF, unit: "", components: 1 },
    CanonicalVtuField { wire_name: FIELD_DENSITY, vtu_name: VTU_DENSITY, unit: "", components: 1 },
    CanonicalVtuField { wire_name: FIELD_VELOCITY_MAG, vtu_name: "velocity_mag_m_s", unit: "m/s", components: 1 },
    CanonicalVtuField { wire_name: FIELD_VELOCITY_X, vtu_name: "velocity_x_m_s", unit: "m/s", components: 1 },
    CanonicalVtuField { wire_name: FIELD_VELOCITY_Y, vtu_name: "velocity_y_m_s", unit: "m/s", components: 1 },
    CanonicalVtuField { wire_name: FIELD_VELOCITY_Z, vtu_name: "velocity_z_m_s", unit: "m/s", components: 1 },
    CanonicalVtuField { wire_name: FIELD_PRESSURE, vtu_name: "pressure_pa", unit: "Pa", components: 1 },
];

/// Look up the canonical VTU metadata for a wire scalar field key.
#[must_use]
pub fn canonical_vtu_field(wire_name: &str) -> Option<CanonicalVtuField> {
    CANONICAL_VTU_FIELDS.iter().copied().find(|entry| entry.wire_name == wire_name)
}

fn is_disp_scalar_field(name: &str) -> bool {
    matches!(name, FIELD_DISP_MAG | FIELD_DISP_X | FIELD_DISP_Y | FIELD_DISP_Z)
}

fn is_dimensionless_unit(unit: &str) -> bool {
    let u = unit.trim();
    u.is_empty() || u == "1" || u.eq_ignore_ascii_case("dimensionless") || u.eq_ignore_ascii_case("normalized")
}

fn normalize_unit_for_compare(unit: &str) -> String {
    let trimmed = unit.trim();
    if is_dimensionless_unit(trimmed) {
        return String::new();
    }
    match trimmed {
        "°C" | "degC" | "C" | "c" => "c".to_owned(),
        "W/m²" | "W/m^2" | "w/m^2" => "w/m^2".to_owned(),
        other => other.to_ascii_lowercase(),
    }
}

fn units_compatible(field_unit: &str, canonical_unit: &str) -> bool {
    normalize_unit_for_compare(field_unit) == normalize_unit_for_compare(canonical_unit)
}

/// The point-data name of a field: canonical fields use [`CANONICAL_VTU_FIELDS`] when the field's
/// unit agrees with the canonical unit so surface and volume exports stay aligned without stamping
/// physical unit suffixes (such as `_m`) onto dimensionless mode-shape fields.
fn field_array_name(name: &str, unit: &str) -> String {
    if let Some(canonical) = canonical_vtu_field(name)
        && units_compatible(unit, canonical.unit)
    {
        return canonical.vtu_name.to_owned();
    }
    if is_dimensionless_unit(unit) {
        return array_name(name);
    }
    let unit = array_name(unit).to_ascii_lowercase();
    if unit.is_empty() || unit == "field" || unit == "1" { array_name(name) } else { array_name(&format!("{name}_{unit}")) }
}

/// Text safe inside an XML comment (no `--`, no control characters).
fn comment_text(raw: &str) -> String {
    raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().replace("--", "- -")
}

/// Byte-counting wrapper over any `std::io::Write` with periodic cancellation checks, used to
/// stream surface `.vtu` XML directly to disk without buffering expanded ASCII text in RAM (G1).
struct VtuStreamWriter<'a, W: std::io::Write + ?Sized> {
    inner: &'a mut W,
    bytes: usize,
    cancel: Option<&'a CancelHandle>,
    ticks: usize,
}

impl<'a, W: std::io::Write + ?Sized> VtuStreamWriter<'a, W> {
    fn new(inner: &'a mut W, cancel: Option<&'a CancelHandle>) -> Self {
        Self { inner, bytes: 0, cancel, ticks: 0 }
    }

    fn check_cancel(&self) -> Result<(), String> {
        if self.cancel.is_some_and(CancelHandle::is_cancelled) { Err(crate::exports::EXPORT_CANCELLED.to_owned()) } else { Ok(()) }
    }

    fn maybe_check_cancel(&mut self) -> Result<(), String> {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks & 0xfff == 0 {
            self.check_cancel()?;
        }
        Ok(())
    }

    fn map_io_err(&self, err: std::io::Error) -> String {
        if self.cancel.is_some_and(CancelHandle::is_cancelled) { crate::exports::EXPORT_CANCELLED.to_owned() } else { err.to_string() }
    }

    fn push_str(&mut self, s: &str) -> Result<(), String> {
        self.inner.write_all(s.as_bytes()).map_err(|e| self.map_io_err(e))?;
        self.bytes = self.bytes.saturating_add(s.len());
        Ok(())
    }

    fn write_fmt_args(&mut self, args: std::fmt::Arguments<'_>) -> Result<(), String> {
        struct Count<'b, W: std::io::Write + ?Sized> {
            inner: &'b mut W,
            written: usize,
        }
        impl<W: std::io::Write + ?Sized> std::io::Write for Count<'_, W> {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                let n = self.inner.write(buf)?;
                self.written = self.written.saturating_add(n);
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.inner.flush()
            }
        }
        let mut count = Count { inner: self.inner, written: 0 };
        let res = count.write_fmt(args);
        self.bytes = self.bytes.saturating_add(count.written);
        res.map_err(|e| self.map_io_err(e))
    }

    fn push_f32(&mut self, v: f32) -> Result<(), String> {
        self.maybe_check_cancel()?;
        let v = if v.is_finite() { v } else { 0.0 };
        self.write_fmt_args(format_args!("{v} "))
    }

    fn open_array(&mut self, ty: &str, name: &str, components: usize) -> Result<(), String> {
        self.check_cancel()?;
        self.write_fmt_args(format_args!("        <DataArray type=\"{ty}\" Name=\"{name}\""))?;
        if components > 1 {
            self.write_fmt_args(format_args!(" NumberOfComponents=\"{components}\""))?;
        }
        self.push_str(" format=\"ascii\">\n          ")
    }

    fn close_array(&mut self) -> Result<(), String> {
        self.push_str("\n        </DataArray>\n")
    }

    fn open_field_array(&mut self, ty: &str, name: &str, tuples: usize) -> Result<(), String> {
        self.check_cancel()?;
        self.write_fmt_args(format_args!("      <DataArray type=\"{ty}\" Name=\"{name}\" NumberOfTuples=\"{tuples}\" format=\"ascii\">\n        "))
    }

    fn close_field_array(&mut self) -> Result<(), String> {
        self.push_str("\n      </DataArray>\n")
    }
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

struct ModeExportEntry<'a> {
    frame_idx: usize,
    frame: &'a SurfaceFrame,
    shape_name: String,
    mag_name: String,
}

/// Collect the mode frames to write along with unique `Mode_N_Shape` / `Mode_N_Mag` names.
fn collect_mode_exports(field: &WireSurfaceField) -> Vec<ModeExportEntry<'_>> {
    let mut used = Vec::new();
    let mut entries = Vec::new();
    for (frame_idx, frame) in field.frames.iter().enumerate() {
        let Some(mode) = frame_mode_number(field, frame_idx) else {
            continue;
        };
        let mut shape_name = format!("Mode_{mode}_Shape");
        let mut mag_name = format!("Mode_{mode}_Mag");
        if used.contains(&shape_name) {
            // Two frames claimed the same mode number: keep both, distinctly named.
            shape_name = format!("Mode_{mode}_{}_Shape", used.len());
            mag_name = format!("Mode_{mode}_{}_Mag", used.len());
        }
        used.push(shape_name.clone());
        entries.push(ModeExportEntry { frame_idx, frame, shape_name, mag_name });
    }
    entries
}

/// Whether `shown` is a peak-normalized dimensionless mode shape (modal or linear buckling) rather
/// than a physical displacement state in metres.
fn is_normalized_mode_frame(field: &WireSurfaceField, shown: usize, write_modes: bool) -> bool {
    let Some(frame) = field.frame(shown) else {
        return false;
    };
    if labelled_mode_number(frame.label.trim()).is_some() {
        return true;
    }
    if write_modes && frame_mode_number(field, shown).is_some() {
        return true;
    }
    let nv = field.positions_m.len();
    let node_fields: Vec<_> = frame.fields.iter().filter(|x| x.location == FieldLocation::Node && x.values.len() == nv).collect();
    let has_non_disp = node_fields.iter().any(|f| !is_disp_scalar_field(&f.name));
    let has_disp = node_fields.iter().any(|f| is_disp_scalar_field(&f.name));
    !has_non_disp && has_disp && node_fields.iter().filter(|f| is_disp_scalar_field(&f.name)).all(|f| is_dimensionless_unit(&f.unit))
}

/// Stream one normalized mode's shape vector and magnitude as point data.
fn write_shape_and_mag_to<W: std::io::Write + ?Sized>(
    out: &mut VtuStreamWriter<'_, W>,
    frame: &SurfaceFrame,
    shape_name: &str,
    mag_name: &str,
    nv: usize,
) -> Result<(), String> {
    out.open_array("Float32", shape_name, 3)?;
    for i in 0..nv {
        let u = frame.displacements_m.get(i).copied().unwrap_or([0.0; 3]);
        for c in u {
            out.push_f32(c)?;
        }
    }
    out.close_array()?;
    out.open_array("Float32", mag_name, 1)?;
    match frame.fields.iter().find(|f| f.name == FIELD_DISP_MAG && f.location == FieldLocation::Node && f.values.len() == nv) {
        Some(f) => {
            for &v in &f.values {
                out.push_f32(v)?;
            }
        }
        None => {
            for i in 0..nv {
                out.push_f32(displacement_length(frame.displacements_m.get(i).copied().unwrap_or([0.0; 3])))?;
            }
        }
    }
    out.close_array()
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
    /// Frame 0 as the primary arrays, plus every mode shape of a modal or linear buckling field.
    Modes,
    /// Frame `idx` as the primary arrays, plus every mode shape of a modal or linear buckling
    /// field (a UI-selected mode export).
    Mode(usize),
    /// This one frame only (never writes `Mode_*` arrays).
    Single(usize),
}

/// Whether `summary` carries a multi-frame physical or statistical series (nonlinear load
/// increments, transient times, harmonic frequencies, topology iterations, drop-test times, or
/// random-vibration 1σ/3σ responses) rather than mode shapes or a single static state.
#[must_use]
pub fn is_frame_series_summary(summary: &WireResultSummary) -> bool {
    summary.nonlinear.is_some()
        || summary.transient_thermal.is_some()
        || summary.harmonic.is_some()
        || summary.topology.is_some()
        || summary.drop_test.is_some()
        || summary.psd.is_some()
}

/// Whether `summary` is a mode-shape solve (modal or linear buckling): its frames are eigenmodes,
/// never a time/load/frequency series or statistical response. Random vibration (PSD) solves also
/// populate `summary.modal` with the superposed natural frequencies, so they are excluded here.
#[must_use]
pub fn is_mode_summary(summary: &WireResultSummary) -> bool {
    !is_frame_series_summary(summary) && summary.cfd.is_none() && (summary.modal.is_some() || summary.buckling.is_some())
}

/// The default surface frame index for `summary` and `field`, shared by the UI and exports:
/// - harmonic: resonance peak ([`harmonic_peak_frame`])
/// - drop test: peak stress frame ([`drop_peak_frame`])
/// - random vibration (PSD): 3σ peak ([`PSD_FRAME_3SIGMA`], clamped)
/// - nonlinear static, transient thermal, topology optimization: final frame (last)
/// - static, thermal, CFD, modal, buckling: frame 0
#[must_use]
pub fn default_frame_index(summary: &WireResultSummary, field: &WireSurfaceField) -> usize {
    let last = field.frames.len().saturating_sub(1);
    if let Some(h) = &summary.harmonic {
        return harmonic_peak_frame(h, field).unwrap_or(0).min(last);
    }
    if let Some(d) = &summary.drop_test {
        return drop_peak_frame(d, field).min(last);
    }
    if summary.psd.is_some() {
        return PSD_FRAME_3SIGMA.min(last);
    }
    if summary.nonlinear.is_some() || summary.transient_thermal.is_some() || summary.topology.is_some() {
        return last;
    }
    0
}

/// The command-default frame(s) a result's surface `.vtu` export writes:
/// - modal or linear buckling: [`VtuFrame::Modes`]
/// - every other study: [`VtuFrame::Single`] of [`default_frame_index`], never mislabelling
///   frames as modes.
#[must_use]
pub fn export_frame(summary: &WireResultSummary, field: &WireSurfaceField) -> VtuFrame {
    if is_mode_summary(summary) {
        return VtuFrame::Modes;
    }
    VtuFrame::Single(default_frame_index(summary, field))
}

/// The frame(s) a surface `.vtu` export writes for a UI-selected frame index `selected`:
/// - modal or linear buckling: [`VtuFrame::Modes`] when `selected` resolves to frame 0, else
///   [`VtuFrame::Mode`] with the clamped index as the primary displacement array while still
///   writing every mode shape.
/// - every other study: [`VtuFrame::Single`] of `selected` clamped to `field.frames`, never
///   mislabelling frames as modes.
#[must_use]
pub fn selected_export_frame(summary: &WireResultSummary, field: &WireSurfaceField, selected: usize) -> VtuFrame {
    let idx = selected.min(field.frames.len().saturating_sub(1));
    if is_mode_summary(summary) {
        return if idx == 0 { VtuFrame::Modes } else { VtuFrame::Mode(idx) };
    }
    VtuFrame::Single(idx)
}

/// The surface frame of a drop test's largest stress: the frame with the largest finite von Mises
/// value when the frames carry that field, else the history's peak point (matched by time label
/// when thinned), else the last frame.
#[must_use]
pub fn drop_peak_frame(drop: &WireDropSummary, field: &WireSurfaceField) -> usize {
    let last = field.frames.len().saturating_sub(1);
    let peak = (0..field.frames.len())
        .filter_map(|k| field.field(k, FIELD_VON_MISES_AVG).map(|f| (k, f.max_val)))
        .filter(|(_, v)| v.is_finite())
        .max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((k, _)) = peak {
        return k;
    }
    if let Some(k) = drop_volume_frame(drop, field) {
        return k.min(last);
    }
    if let Some(hist_idx) = drop.peak_stress_index() {
        if let Some(target_t) = drop.history.get(hist_idx).map(|p| p.time_s).filter(|t| t.is_finite())
            && let Some(matched) = nearest_time_frame(field, target_t)
        {
            return matched;
        }
        return hist_idx.min(last);
    }
    last
}

/// Whether surface frame `k` is physically consistent with whole-mesh history sample `point`
/// (exterior surface stress and displacement cannot exceed the whole-mesh maxima for that step,
/// allowing for `f32` surface storage rounding).
fn frame_matches_history_point(field: &WireSurfaceField, k: usize, point: &fx_fea_types::WireDropHistoryPoint) -> bool {
    if let Some(vm) = field.field(k, FIELD_VON_MISES_AVG)
        && (!vm.max_val.is_finite() || !point.max_von_mises_pa.is_finite() || f64::from(vm.max_val) > point.max_von_mises_pa * (1.0 + 1e-4) + 1e-3)
    {
        return false;
    }
    if let Some(frame) = field.frame(k)
        && frame.max_displacement_m.is_finite()
        && point.max_displacement_m.is_finite()
        && f64::from(frame.max_displacement_m) > point.max_displacement_m * (1.0 + 1e-4) + 1e-7
    {
        return false;
    }
    true
}

/// The surface frame index that a drop test's stored volume field (peak-stress interior) belongs
/// to, or `None` when no stored surface frame unambiguously matches the real stored peak.
///
/// The worker saves `volume_field` at the whole-mesh peak-stress frame (`drop.peak_von_mises_pa`
/// and the unique peak entry in `drop.history`). A section-cut cap is only valid on that exact
/// stored time step: never on rebound / final frames, thinned-out peaks, tied peaks or
/// inconsistent labels.
#[must_use]
pub fn drop_volume_frame(drop: &WireDropSummary, field: &WireSurfaceField) -> Option<usize> {
    let n_frames = field.frames.len();
    if n_frames == 0 || drop.history.is_empty() || !drop.peak_von_mises_pa.is_finite() || !drop.history.iter().all(|p| p.max_von_mises_pa.is_finite())
    {
        return None;
    }
    let (peak_hist_idx, hist_max) = drop
        .history
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.max_von_mises_pa.total_cmp(&b.max_von_mises_pa))
        .map(|(i, p)| (i, p.max_von_mises_pa))?;
    // The real peak must actually be recorded in history.
    if (hist_max - drop.peak_von_mises_pa).abs() > 1e-5 * drop.peak_von_mises_pa.abs().max(1.0) {
        return None;
    }
    // Tied peak stresses across distinct time steps leave the stored volume state ambiguous.
    let tie_tol = 1e-6 * hist_max.abs().max(1.0);
    let tie_count = drop.history.iter().filter(|p| (hist_max - p.max_von_mises_pa).abs() <= tie_tol).count();
    if tie_count != 1 {
        return None;
    }
    let peak_point = drop.history.get(peak_hist_idx)?;
    if !peak_point.time_s.is_finite() {
        return None;
    }

    let parsed: Vec<Option<(f64, f64)>> = field.frames.iter().map(frame_time_with_tol).collect();
    let matched_k = if parsed.iter().all(Option::is_some) {
        let times: Vec<(f64, f64)> = parsed.into_iter().flatten().collect();
        if n_frames == drop.history.len() {
            // Unthinned 1-to-1 output: every surface frame aligns chronologically with its history
            // sample in time label and physical bounds, preserving exact matches even when two
            // adjacent explicit steps >= 1 ms round to the same millisecond label.
            let chronological = drop.history.iter().all(|p| p.time_s.is_finite()) && drop.history.windows(2).all(|w| w[0].time_s <= w[1].time_s);
            let aligned = chronological
                && times
                    .iter()
                    .zip(&drop.history)
                    .enumerate()
                    .all(|(k, ((t, tol), p))| (*t - p.time_s).abs() <= *tol && frame_matches_history_point(field, k, p));
            if !aligned {
                return None;
            }
            peak_hist_idx
        } else {
            if n_frames > drop.history.len() {
                return None;
            }
            let mut matches = times.iter().enumerate().filter(|(_, (t, tol))| (*t - peak_point.time_s).abs() <= *tol).map(|(k, _)| k);
            let first = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            let (matched_t, matched_tol) = *times.get(first)?;
            // When thinned, reject if another history sample also rounds into the same label bucket.
            let bucket_hits = drop.history.iter().filter(|p| p.time_s.is_finite() && (p.time_s - matched_t).abs() <= matched_tol).count();
            if bucket_hits != 1 {
                return None;
            }
            first
        }
    } else if n_frames == 1 && drop.history.len() == 1 {
        0
    } else {
        return None;
    };

    // Physical consistency: the exterior surface at the matched frame cannot exceed the whole-mesh
    // peak stress or displacement recorded for that same state.
    if !frame_matches_history_point(field, matched_k, peak_point) {
        return None;
    }
    if let Some(vm) = field.field(matched_k, FIELD_VON_MISES_AVG)
        && (!vm.max_val.is_finite() || f64::from(vm.max_val) > drop.peak_von_mises_pa * (1.0 + 1e-4) + 1e-3)
    {
        return None;
    }
    Some(matched_k)
}

/// The surface frame index that a result's stored `volume_field` belongs to, when a filled
/// section cut can be drawn without combining two different states (`None` for mode shapes,
/// harmonic responses, random-vibration statistics, empty fields, or an ambiguous drop-test
/// peak).
#[must_use]
pub fn volume_field_frame(summary: &WireResultSummary, field: &WireSurfaceField) -> Option<usize> {
    let last = field.frames.len().checked_sub(1)?;
    if is_mode_summary(summary) || summary.harmonic.is_some() || summary.psd.is_some() {
        return None;
    }
    if let Some(drop) = &summary.drop_test {
        return drop_volume_frame(drop, field);
    }
    if summary.nonlinear.is_some() || summary.transient_thermal.is_some() || summary.topology.is_some() {
        return Some(last);
    }
    Some(0)
}

/// The last-digit step of a decimal or scientific-notation number string (`"250.00"` -> `0.01`,
/// `"1.500"` -> `0.001`, `"2.5e-4"` -> `1e-5`).
fn number_decimal_step(num_str: &str) -> f64 {
    let (mantissa, exp) = match num_str.find(['e', 'E']) {
        Some(at) => (num_str.get(..at).unwrap_or(num_str), num_str.get(at + 1..).and_then(|e| e.parse::<i32>().ok()).unwrap_or(0)),
        None => (num_str, 0),
    };
    let decimals = mantissa.split_once('.').map_or(0i32, |(_, frac)| i32::try_from(frac.len()).unwrap_or(12));
    let p = exp.saturating_sub(decimals).clamp(-18, 18);
    let mut scale = 1.0_f64;
    for _ in 0..p.unsigned_abs() {
        scale *= 10.0;
    }
    if p < 0 { 1.0 / scale } else { scale }
}

/// Parse a time frame label (`"t=250.00 µs"`, `"t=1.500 ms"`, `"t = 0.0015 s"`) into
/// `(seconds, tolerance_s)`, where `tolerance_s` covers label rounding precision.
fn frame_time_seconds_with_tol(label: &str) -> Option<(f64, f64)> {
    let raw = label.trim();
    let after_eq = match raw.split_once('=') {
        Some((lhs, rhs)) => {
            if !lhs.trim().eq_ignore_ascii_case("t") {
                return None;
            }
            rhs.trim()
        }
        None => raw,
    };
    let mut parts = after_eq.split_whitespace();
    let first = parts.next()?;
    let (num_str, unit) = match parts.next() {
        Some(u) => {
            if parts.next().is_some() {
                return None;
            }
            (first, u)
        }
        None => {
            let split = first.find(|c: char| !(c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E')))?;
            (first.get(..split)?, first.get(split..)?)
        }
    };
    let value = num_str.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let scale = match unit {
        "h" => 3600.0,
        "min" => 60.0,
        "s" | "sec" => 1.0,
        "ms" => 1e-3,
        "µs" | "μs" | "us" => 1e-6,
        "ns" => 1e-9,
        _ => return None,
    };
    let seconds = value * scale;
    if !seconds.is_finite() {
        return None;
    }
    let step = number_decimal_step(num_str) * scale;
    // Exact decimal rounding error is at most half a last-digit step; keep epsilon tight so
    // adjacent rounded labels (e.g. `1.125 ms` vs `1.126 ms`) never overlap across the midpoint.
    let tol = 0.5 * step * (1.0 + 1e-9) + 1e-12 * seconds.abs();
    Some((seconds, tol))
}

/// A time frame's time in seconds and how far it may lie from the solver's time it shows: the
/// exact [`SurfaceFrame::value`] (`FXSF` v3) with only a floating-point allowance, else its
/// label ([`frame_time_seconds_with_tol`], an `FXSF` v2 result) with the label's rounding.
fn frame_time_with_tol(frame: &SurfaceFrame) -> Option<(f64, f64)> {
    match frame.value.filter(|v| v.is_finite()) {
        Some(t) => Some((t, 1e-9 * t.abs() + 1e-15)),
        None => frame_time_seconds_with_tol(&frame.label),
    }
}

/// The frame whose time ([`frame_time_with_tol`]) is nearest `target_s`.
fn nearest_time_frame(field: &WireSurfaceField, target_s: f64) -> Option<usize> {
    if !target_s.is_finite() {
        return None;
    }
    field
        .frames
        .iter()
        .enumerate()
        .filter_map(|(k, f)| frame_time_with_tol(f).map(|(t, _)| (k, (t - target_s).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k)
}

/// The time (s) or frequency (Hz) a transient or harmonic frame's label names: `t = 12.00 s`
/// gives 12, `204.0 Hz` gives 204 (`None`: no finite number).
#[must_use]
pub fn frame_label_value(label: &str) -> Option<f64> {
    let value = label.split_once('=').map_or(label, |(_, v)| v);
    value.split_whitespace().next()?.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Whether `label` is a time label (`t=…`, `t = …`): the form [`frame_time_seconds_with_tol`] reads.
fn is_time_label(label: &str) -> bool {
    label.split_once('=').is_some_and(|(lhs, _)| lhs.trim().eq_ignore_ascii_case("t"))
}

/// The ParaView timestep a frame label names, for a `.pvd` collection. A time label is converted
/// to seconds whatever its unit, so a series whose labels switch from µs to ms (a drop test
/// crossing 1 ms) keeps one unit. A time label that does not parse (`t = 3 fortnights`) has no
/// timestep. Any other label keeps its number as [`frame_label_value`] reads it: a load factor
/// (`λ = 0.50`), a frequency (`204.0 Hz`). `None`: no number to take.
#[must_use]
pub fn frame_timestep_value(label: &str) -> Option<f64> {
    if is_time_label(label) {
        let (seconds, _) = frame_time_seconds_with_tol(label)?;
        // Scaling µs or ms by 1e-6 or 1e-3 leaves binary noise (263.16 µs is 0.00026316000000000004
        // otherwise). Labels carry at most nanosecond digits, so twelve significant digits lose nothing.
        return format!("{seconds:.12e}").parse::<f64>().ok().filter(|v| v.is_finite());
    }
    frame_label_value(label)
}

/// The exact position of `frame` in its series, in SI units: its [`SurfaceFrame::value`] (`FXSF`
/// v3: seconds of a time frame, hertz of a sweep frequency or a mode, a load factor, an
/// iteration), else (an `FXSF` v2 result, whose frames carry only text) what its label names as
/// [`frame_timestep_value`] reads it. `None`: a single-state frame, or a label without a number.
#[must_use]
pub fn frame_series_value(frame: &SurfaceFrame) -> Option<f64> {
    frame.value.filter(|v| v.is_finite()).or_else(|| frame_timestep_value(&frame.label))
}

/// The frame whose series value ([`frame_series_value`]) is nearest `target` (frames without one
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
        .filter_map(|(k, f)| frame_series_value(f).map(|v| (k, (v - target).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k)
}

/// The surface frame showing sample `index` of the study's full series
/// ([`SurfaceFrame::sample_index`], `FXSF` v3), when one does.
#[must_use]
pub fn frame_of_sample(field: &WireSurfaceField, index: usize) -> Option<usize> {
    let index = u32::try_from(index).ok()?;
    field.frames.iter().position(|f| f.sample_index == Some(index))
}

/// The surface frame of a harmonic result's resonance peak. The worker thins the sweep to at
/// most 32 frames (always keeping the peak), so the frame is the one showing the peak's sweep
/// point ([`frame_of_sample`]), else the one nearest the peak frequency ([`frame_series_value`]:
/// the exact frequency, or the label's rounded one from an older result); frames without either
/// fall back to the largest deflection.
#[must_use]
pub fn harmonic_peak_frame(summary: &fx_fea_types::WireHarmonicSummary, field: &WireSurfaceField) -> Option<usize> {
    if let Some(k) = summary.peak_index().and_then(|i| frame_of_sample(field, i)) {
        return Some(k);
    }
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

/// Stream the frame(s) `which` names of `field` as VTK XML `UnstructuredGrid` directly into
/// `writer`, returning the exact byte count written without buffering the full ASCII VTU in memory.
///
/// # Errors
/// The field's arrays disagree in length, `cancel` stopped the write, or writing to `writer`
/// failed.
pub fn write_surface_vtu_frame_to<W: std::io::Write + ?Sized>(
    field: &WireSurfaceField,
    which: VtuFrame,
    writer: &mut W,
    cancel: Option<&CancelHandle>,
) -> Result<usize, String> {
    let (shown, write_modes) = match which {
        VtuFrame::Modes => (0, true),
        VtuFrame::Mode(idx) => (idx.min(field.frames.len().saturating_sub(1)), true),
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
    let frame_label = frame.map(|f| {
        let trimmed = f.label.trim();
        if trimmed.is_empty() { format!("Frame {}", shown + 1) } else { trimmed.to_owned() }
    });
    let node_fields: Vec<_> =
        frame.map(|f| f.fields.iter().filter(|x| x.location == FieldLocation::Node && x.values.len() == nv).collect()).unwrap_or_default();
    let has_vm = node_fields.iter().any(|f| f.name == FIELD_VON_MISES_AVG);
    let has_temperature = node_fields.iter().any(|f| f.name == FIELD_TEMPERATURE);
    let has_density = node_fields.iter().any(|f| f.name == FIELD_DENSITY);
    let flux_components: Vec<_> = [FIELD_HEAT_FLUX_X, FIELD_HEAT_FLUX_Y, FIELD_HEAT_FLUX_Z]
        .iter()
        .filter_map(|name| node_fields.iter().find(|f| f.name == *name).copied())
        .collect();
    let unavg = field.field(shown, FIELD_VON_MISES_UNAVG).filter(|f| f.location == FieldLocation::TriangleCorner);
    let corner_pressure =
        frame.and_then(|frame| frame.fields.iter().find(|f| f.name == FIELD_CONTACT_PRESSURE && f.location == FieldLocation::TriangleCorner));
    if let Some(p) = corner_pressure
        && p.location.value_count(nv, nt) != Some(p.values.len())
    {
        return Err(format!("surface contact pressure has {} corner values for {nt} triangles, expected three per triangle", p.values.len()));
    }

    let is_mode_frame = is_normalized_mode_frame(field, shown, write_modes);
    let mode_entries = if write_modes { collect_mode_exports(field) } else { Vec::new() };

    let mut out = VtuStreamWriter::new(writer, cancel);
    out.check_cancel()?;
    out.push_str("<?xml version=\"1.0\"?>\n")?;
    if is_mode_frame {
        out.push_str("<!-- SolidCraft FEA exterior result surface. Coordinates in metres; mode shapes are dimensionless (peak-normalized).")?;
    } else {
        out.push_str("<!-- SolidCraft FEA exterior result surface. Units: metres, pascals, degrees Celsius, W/m^2.")?;
    }
    if let Some(label) = &frame_label {
        out.write_fmt_args(format_args!(" Frame: {} (index {} of {}).", comment_text(label), shown, field.frames.len()))?;
    }
    out.push_str(" cad_face_id indexes these CAD faces:\n")?;
    for (i, name) in field.face_names.iter().enumerate() {
        out.write_fmt_args(format_args!("     {i}: {}\n", comment_text(name)))?;
    }
    out.push_str("-->\n")?;
    out.push_str("<VTKFile type=\"UnstructuredGrid\" version=\"0.1\" byte_order=\"LittleEndian\">\n  <UnstructuredGrid>\n")?;
    if frame.is_some() {
        out.push_str("    <FieldData>\n")?;
        out.open_field_array("Int32", "frame_index", 1)?;
        out.write_fmt_args(format_args!("{}", i32::try_from(shown).unwrap_or(-1)))?;
        out.close_field_array()?;
        out.open_field_array("Int32", "frame_count", 1)?;
        out.write_fmt_args(format_args!("{}", i32::try_from(field.frames.len()).unwrap_or(-1)))?;
        out.close_field_array()?;
        out.push_str("    </FieldData>\n")?;
    }
    out.write_fmt_args(format_args!("    <Piece NumberOfPoints=\"{nv}\" NumberOfCells=\"{nt}\">\n"))?;

    if is_mode_frame {
        if write_modes && let Some(active) = mode_entries.iter().find(|e| e.frame_idx == shown).or_else(|| mode_entries.first()) {
            // Normalized modal/buckling export: emit dimensionless `Mode_N_Shape` and `Mode_N_Mag`
            // arrays only (matching the volumetric `.vtu`) with no false physical displacement
            // arrays or `_m` unit suffixes (E3).
            out.write_fmt_args(format_args!("      <PointData Vectors=\"{}\" Scalars=\"{}\">\n", active.shape_name, active.mag_name))?;
            for entry in &mode_entries {
                write_shape_and_mag_to(&mut out, entry.frame, &entry.shape_name, &entry.mag_name, nv)?;
            }
        } else {
            // Single-frame mode export (e.g. `.pvd` series): emit dimensionless `ModeShape` and
            // `ModeShape_Mag` without `Displacement`, `_m`, or multi-mode `Mode_*` arrays.
            out.write_fmt_args(format_args!("      <PointData Vectors=\"{VTU_MODE_SHAPE}\" Scalars=\"{VTU_MODE_MAG}\">\n"))?;
            if let Some(f) = frame {
                write_shape_and_mag_to(&mut out, f, VTU_MODE_SHAPE, VTU_MODE_MAG, nv)?;
            }
        }
        for f in node_fields.iter().filter(|f| !is_disp_scalar_field(&f.name)) {
            let arr_name = field_array_name(&f.name, &f.unit);
            out.open_array("Float32", &arr_name, 1)?;
            for &v in &f.values {
                out.push_f32(v)?;
            }
            out.close_array()?;
        }
        out.push_str("      </PointData>\n")?;
    } else {
        // Point data: physical displacement vector and every nodal scalar.
        out.write_fmt_args(format_args!("      <PointData Vectors=\"{VTU_DISPLACEMENT}\""))?;
        if has_vm {
            out.write_fmt_args(format_args!(" Scalars=\"{VTU_VON_MISES_AVG}\""))?;
        } else if has_temperature {
            out.write_fmt_args(format_args!(" Scalars=\"{VTU_TEMPERATURE}\""))?;
        } else if has_density {
            out.write_fmt_args(format_args!(" Scalars=\"{VTU_DENSITY}\""))?;
        }
        out.push_str(">\n")?;
        out.open_array("Float32", VTU_DISPLACEMENT, 3)?;
        let disp = frame.map_or(&[][..], |f| f.displacements_m.as_slice());
        for i in 0..nv {
            let u = disp.get(i).copied().unwrap_or([0.0; 3]);
            for c in u {
                out.push_f32(c)?;
            }
        }
        out.close_array()?;
        for f in &node_fields {
            let arr_name = field_array_name(&f.name, &f.unit);
            out.open_array("Float32", &arr_name, 1)?;
            for &v in &f.values {
                out.push_f32(v)?;
            }
            out.close_array()?;
        }
        if let [qx, qy, qz] = flux_components.as_slice() {
            out.open_array("Float32", VTU_HEAT_FLUX_VECTOR, 3)?;
            for i in 0..nv {
                for c in [qx, qy, qz] {
                    out.push_f32(c.values.get(i).copied().unwrap_or(0.0))?;
                }
            }
            out.close_array()?;
        }
        for entry in &mode_entries {
            write_shape_and_mag_to(&mut out, entry.frame, &entry.shape_name, &entry.mag_name, nv)?;
        }
        out.push_str("      </PointData>\n")?;
    }

    // Cell data stays local to each triangle, including along edges shared by contact and free faces.
    out.push_str("      <CellData Scalars=\"cad_face_id\">\n")?;
    if let Some(un) = unavg {
        out.open_array("Float32", VTU_VON_MISES_UNAVG_CELL, 1)?;
        for (tri, corners) in field.tri_indices.iter().enumerate() {
            let peak = un.corner_values(tri, *corners).map_or(0.0, |c| c.iter().copied().fold(f32::NEG_INFINITY, f32::max));
            out.push_f32(peak)?;
        }
        out.close_array()?;
    }
    if let Some(p) = corner_pressure {
        let name = field_array_name(&p.name, &p.unit);
        out.open_array("Float32", &name, 1)?;
        for corners in p.values.as_chunks::<3>().0 {
            // A linear triangle's area mean is the mean of its corners. Match push_f32's handling
            // of nonfinite values and sum in f64 so even three large finite values cannot overflow.
            let total: f64 = corners.iter().map(|&v| if v.is_finite() { f64::from(v) } else { 0.0 }).sum();
            out.push_f32((total / 3.0) as f32)?;
        }
        out.close_array()?;
        for (i, canonical) in VTU_CONTACT_PRESSURE_CORNERS.into_iter().enumerate() {
            let corner_name = if name == VTU_CONTACT_PRESSURE {
                canonical.to_owned()
            } else {
                field_array_name(&format!("{FIELD_CONTACT_PRESSURE}_corner_{i}"), &p.unit)
            };
            out.open_array("Float32", &corner_name, 1)?;
            for &v in p.values.iter().skip(i).step_by(3) {
                out.push_f32(v)?;
            }
            out.close_array()?;
        }
    }
    out.open_array("Int32", "cad_face_id", 1)?;
    for f in &field.tri_face {
        out.maybe_check_cancel()?;
        out.write_fmt_args(format_args!("{} ", i32::try_from(*f).unwrap_or(-1)))?;
    }
    out.close_array()?;
    out.push_str("      </CellData>\n")?;

    out.push_str("      <Points>\n")?;
    out.open_array("Float32", "Points", 3)?;
    for p in &field.positions_m {
        for &c in p {
            out.push_f32(c)?;
        }
    }
    out.close_array()?;
    out.push_str("      </Points>\n      <Cells>\n")?;
    out.open_array("Int64", "connectivity", 1)?;
    for t in &field.tri_indices {
        out.maybe_check_cancel()?;
        out.write_fmt_args(format_args!("{} {} {} ", t[0], t[1], t[2]))?;
    }
    out.close_array()?;
    out.open_array("Int64", "offsets", 1)?;
    for i in 1..=nt {
        out.maybe_check_cancel()?;
        out.write_fmt_args(format_args!("{} ", i.saturating_mul(3)))?;
    }
    out.close_array()?;
    out.open_array("UInt8", "types", 1)?;
    for _ in 0..nt {
        out.maybe_check_cancel()?;
        out.write_fmt_args(format_args!("{VTK_TRIANGLE} "))?;
    }
    out.close_array()?;
    out.push_str("      </Cells>\n    </Piece>\n  </UnstructuredGrid>\n</VTKFile>\n")?;
    Ok(out.bytes)
}

/// [`surface_vtu_string`] writing the frame(s) `which` names.
///
/// # Errors
/// The field's arrays disagree in length.
pub fn surface_vtu_string_frame(field: &WireSurfaceField, which: VtuFrame) -> Result<String, String> {
    let nv = field.positions_m.len();
    let nt = field.tri_indices.len();
    let mut buf = Vec::with_capacity(64 + nv.saturating_mul(80) + nt.saturating_mul(40));
    write_surface_vtu_frame_to(field, which, &mut buf, None)?;
    String::from_utf8(buf).map_err(|e| format!("surface VTU output is not valid UTF-8: {e}"))
}

#[cfg(test)]
fn write_file(path: &Path, bytes: &[u8]) -> Result<usize, String> {
    crate::exports::publish(None, Some(path), "", "", "", bytes)?;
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
    let frame = if nonlinear { VtuFrame::Single(field.frames.len().saturating_sub(1)) } else { VtuFrame::Modes };
    write_surface_vtu_frame(field, frame, path)
}

/// Write the frame(s) `which` names of `field` directly to `path` by streaming to a staged file
/// (see [`write_surface_vtu_frame_to`]).
///
/// # Errors
/// The field's arrays disagree in length, or the file could not be written.
pub fn write_surface_vtu_frame(field: &WireSurfaceField, which: VtuFrame, path: &Path) -> Result<usize, String> {
    let (_, bytes) = crate::exports::publish_streamed_with_cancel(None, Some(path), "", "", "vtu", None, |w| {
        write_surface_vtu_frame_to(field, which, w, None).map(|_| ())
    })?;
    Ok(bytes)
}

/// Stream-publish every frame of `field` (one `.vtu` per frame plus its `.pvd` collection)
/// directly to disk one frame at a time without holding all expanded frame strings in RAM (G1),
/// checking `cancel` on every frame and synchronizing commit (E2).
///
/// # Errors
/// The field's arrays disagree in length, cancelled before commit, or a file could not be written.
pub fn publish_surface_vtu_series(
    field: &WireSurfaceField,
    cache_dir: Option<&str>,
    explicit: Option<&Path>,
    study_id: &str,
    solve_hash: &str,
    cancel: Option<&CancelHandle>,
) -> Result<crate::exports::PublishedSeries, String> {
    let timesteps = series_timesteps(field);
    crate::exports::publish_series_streamed(cache_dir, explicit, study_id, solve_hash, field.frames.len(), &timesteps, cancel, |k, w| {
        write_surface_vtu_frame_to(field, VtuFrame::Single(k), w, cancel).map(|_| ())
    })
}

/// Whether `study` idealizes thin walls as shells. The worker then runs its shell backend, which
/// writes no volume mesh. Mirrors the job the study sends: a multi-body study carries its shells
/// per body, a single body carries its study-level one.
#[must_use]
pub fn is_shell_study(study: &FeaStudy) -> bool {
    (!study.is_multibody() && study.shell.is_some()) || study.bodies.iter().any(|b| b.shell.is_some())
}

/// Point-data unit of a volume field, matching [`CANONICAL_VTU_FIELDS`] so volume `.vtu` arrays
/// keep the exact same names and units as surface `.vtu` exports (E3).
fn volume_unit(name: &str) -> &'static str {
    canonical_vtu_field(name).map_or("", |entry| entry.unit)
}

/// Text safe inside a double-quoted XML attribute.
fn xml_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// The volume field as VTK XML `UnstructuredGrid` text (a `.vtu` for ParaView): linear
/// tetrahedra ([`VTK_TETRA`]), the displacement vector (only when any node moves), every nodal
/// scalar as a `Float32` point array named as the surface writer names that field, and each
/// `<base>_x`, `<base>_y`, `<base>_z` trio also as one three-component vector named `<base>`
/// (heat flux: [`VTU_HEAT_FLUX_VECTOR`], as on the surface). Non-finite values are written as 0.
///
/// # Errors
/// The arrays disagree with the node count, a tetrahedron indexes past the nodes, or two arrays
/// would share a name.
pub fn volume_field_vtu_string(field: &WireVolumeField) -> Result<String, String> {
    let nn = field.positions_m.len();
    let nt = field.tet_corners.len();
    if field.displacements_m.len() != nn {
        return Err(format!("volume field has {} displacements for {nn} nodes", field.displacements_m.len()));
    }
    if field.tet_corners.iter().flatten().any(|&i| i as usize >= nn) {
        return Err("volume field tetrahedron index out of bounds".into());
    }
    if let Some(f) = field.fields.iter().find(|f| f.values.len() != nn) {
        return Err(format!("volume field '{}' has {} values for {nn} nodes", f.name, f.values.len()));
    }
    let moves = field.displacements_m.iter().any(|u| u.iter().any(|c| *c != 0.0));
    let scalars: Vec<(String, &[f32])> =
        field.fields.iter().map(|f| (field_array_name(&f.name, volume_unit(&f.name)), f.values.as_slice())).collect();
    let mut vectors: Vec<(String, [&[f32]; 3])> = Vec::new();
    for x in &field.fields {
        let Some(base) = x.name.strip_suffix("_x").filter(|b| !b.is_empty()) else { continue };
        if let (Some(y), Some(z)) = (field.field(&format!("{base}_y")), field.field(&format!("{base}_z"))) {
            let name = if x.name == FIELD_HEAT_FLUX_X { VTU_HEAT_FLUX_VECTOR.to_owned() } else { array_name(base) };
            vectors.push((name, [x.values.as_slice(), y.values.as_slice(), z.values.as_slice()]));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    let names =
        moves.then(|| "Displacement".to_owned()).into_iter().chain(scalars.iter().map(|s| s.0.clone())).chain(vectors.iter().map(|v| v.0.clone()));
    for name in names {
        if !seen.insert(name.clone()) {
            return Err(format!("volume field arrays would both be named `{name}`"));
        }
    }

    let mut out = String::with_capacity(160 + nn * 16 + nt * 24 + scalars.len() * nn * 12);
    out.push_str("<?xml version=\"1.0\"?>\n");
    out.push_str("<!-- SolidCraft FEA volume result: linear tetrahedra. Units: metres, pascals, degrees Celsius, W/m^2, m/s. -->\n");
    out.push_str("<VTKFile type=\"UnstructuredGrid\" version=\"0.1\" byte_order=\"LittleEndian\">\n  <UnstructuredGrid>\n");
    let _ = writeln!(out, "    <Piece NumberOfPoints=\"{nn}\" NumberOfCells=\"{nt}\">");
    out.push_str("      <PointData");
    let vector_attr = if moves { Some("Displacement") } else { vectors.first().map(|v| v.0.as_str()) };
    if let Some(name) = vector_attr {
        let _ = write!(out, " Vectors=\"{}\"", xml_attr(name));
    }
    if let Some((name, _)) = scalars.first() {
        let _ = write!(out, " Scalars=\"{}\"", xml_attr(name));
    }
    out.push_str(">\n");
    if moves {
        open_array(&mut out, "Float32", "Displacement", 3);
        for u in &field.displacements_m {
            u.iter().for_each(|c| push_f32(&mut out, *c));
        }
        close_array(&mut out);
    }
    for (name, values) in &scalars {
        open_array(&mut out, "Float32", name, 1);
        values.iter().for_each(|v| push_f32(&mut out, *v));
        close_array(&mut out);
    }
    for (name, comps) in &vectors {
        open_array(&mut out, "Float32", name, 3);
        for i in 0..nn {
            for c in comps {
                push_f32(&mut out, c.get(i).copied().unwrap_or(0.0));
            }
        }
        close_array(&mut out);
    }
    out.push_str("      </PointData>\n      <Points>\n");
    open_array(&mut out, "Float32", "Points", 3);
    for p in &field.positions_m {
        p.iter().for_each(|c| push_f32(&mut out, *c));
    }
    close_array(&mut out);
    out.push_str("      </Points>\n      <Cells>\n");
    open_array(&mut out, "Int64", "connectivity", 1);
    for t in &field.tet_corners {
        for c in t {
            let _ = write!(out, "{c} ");
        }
    }
    close_array(&mut out);
    open_array(&mut out, "Int64", "offsets", 1);
    for i in 1..=nt {
        let _ = write!(out, "{} ", i.saturating_mul(4));
    }
    close_array(&mut out);
    open_array(&mut out, "UInt8", "types", 1);
    for _ in 0..nt {
        let _ = write!(out, "{VTK_TETRA} ");
    }
    close_array(&mut out);
    out.push_str("      </Cells>\n    </Piece>\n  </UnstructuredGrid>\n</VTKFile>\n");
    Ok(out)
}

/// The ParaView timestep of each frame of `field`: its physical value ([`frame_series_value`]:
/// the frame's exact value, else what an older result's label names; seconds for a time, a load
/// factor, a frequency in Hz) when every frame has one and they strictly increase, else the frame
/// index (0-based). A topology series (`iter 4` … `final`), the PSD statistics and an older
/// result's mode shapes have no value on every frame, so they use the index.
#[must_use]
pub fn series_timesteps(field: &WireSurfaceField) -> Vec<f64> {
    let physical: Option<Vec<f64>> = field.frames.iter().map(frame_series_value).collect();
    match physical {
        Some(values) if values.windows(2).all(|w| w[0] < w[1]) => values,
        _ => (0..field.frames.len()).map(|k| k as f64).collect(),
    }
}

/// A ParaView `.pvd` collection that lists `files[i]` at timestep `timesteps[i]`.
///
/// # Errors
/// The file and timestep counts differ.
pub fn pvd_collection_string(files: &[String], timesteps: &[f64]) -> Result<String, String> {
    if files.len() != timesteps.len() {
        return Err(format!("{} frame files for {} timesteps", files.len(), timesteps.len()));
    }
    let mut out = String::with_capacity(160 + files.len() * 96);
    out.push_str("<?xml version=\"1.0\"?>\n");
    out.push_str("<!-- SolidCraft FEA frame series: open the .pvd in ParaView; each DataSet is one surface .vtu frame. -->\n");
    out.push_str("<VTKFile type=\"Collection\" version=\"0.1\" byte_order=\"LittleEndian\">\n  <Collection>\n");
    for (file, t) in files.iter().zip(timesteps) {
        let _ = writeln!(out, "    <DataSet timestep=\"{t}\" group=\"\" part=\"0\" file=\"{}\"/>", xml_attr(file));
    }
    out.push_str("  </Collection>\n</VTKFile>\n");
    Ok(out)
}

/// The note a CFD volume export carries when it writes the coarse cached volume field instead of
/// the full reporting grid. External flow is sampled onto a uniform grid for export.
pub const CFD_COARSE_VOLUME_NOTE: &str = "Coarse grid from the cached section-cut field, sampled onto a small tetrahedral grid. \
Solve the study again with bypass_cache: true to export the full reporting grid in mesh.vtu. \
A grid too large for a volume .vtu stays coarse.";

/// The volume `.vtu` of a prepared study: a verified cached `mesh.vtu` first; else, for CFD, the
/// full mesh of one solve, or the coarse cached volume field with [`CFD_COARSE_VOLUME_NOTE`]; for a
/// solid, a one-time re-solve that asks the worker for its full volume mesh.
fn export_volume_vtu(
    prepared: &crate::PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    out_path: Option<&Path>,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<VtuExport, SolveFailure> {
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err(SolveFailure::cancelled());
    }
    let solve_hash = prepared.staleness(study).solve_hash;
    let volume = match crate::worker::load_cached_volume_vtu(&solve_hash, cache_dir) {
        Ok(Some(bytes)) => {
            let done = crate::solve_prepared(prepared, study, worker_bin, cache_dir, false, false, cancel, progress)?;
            VolumeVtu { bytes, note: None, warnings: done.summary.warnings }
        }
        // A damaged cached mesh is solved afresh, which rewrites the entry.
        loaded if study.analysis.is_cfd() => cfd_volume_vtu(prepared, study, worker_bin, cache_dir, loaded.is_err(), cancel, progress)?,
        _ => solid_volume_vtu(prepared, study, worker_bin, cache_dir, cancel, progress)?,
    };
    let path = crate::exports::publish_with_cancel(cache_dir, out_path, &study.id, &solve_hash, "vtu", &volume.bytes, cancel)
        .map_err(SolveFailure::plain)?;
    let note = volume.note.map(str::to_owned);
    Ok(VtuExport { path, bytes: volume.bytes.len(), volumetric: true, solve_hash, note, warnings: volume.warnings })
}

/// A volume `.vtu` to write, and what comes with it.
struct VolumeVtu {
    bytes: Vec<u8>,
    note: Option<&'static str>,
    /// The warnings of the result it shows.
    warnings: Vec<String>,
}

/// A CFD result's volume `.vtu`, from the full mesh the solve wrote (a fresh solve, or the cache
/// when it holds `mesh.vtu`). Without one (a result cached before the worker wrote meshes, or a
/// grid the worker skipped as too large) it is the cached coarse volume field written as
/// tetrahedra, with [`CFD_COARSE_VOLUME_NOTE`]. `repair` solves afresh (rewriting the cache) so a
/// damaged mesh is replaced.
fn cfd_volume_vtu(
    prepared: &crate::PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    repair: bool,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<VolumeVtu, SolveFailure> {
    let (done, fresh) = crate::solve_prepared_volume_vtu(prepared, study, worker_bin, cache_dir, repair, cancel, progress)?;
    let warnings = done.summary.warnings;
    if let Some(bytes) = fresh {
        return Ok(VolumeVtu { bytes, note: None, warnings });
    }
    let field = match done.volume_field {
        Some(field) => field,
        None => {
            // An entry without its volume field (an older worker, or a damaged file): solve afresh
            // once so the worker writes it again.
            let (again, fresh) = crate::solve_prepared_volume_vtu(prepared, study, worker_bin, cache_dir, true, cancel, progress)?;
            if let Some(bytes) = fresh {
                return Ok(VolumeVtu { bytes, note: None, warnings });
            }
            again.volume_field.ok_or_else(|| {
                SolveFailure::plain("fea-worker wrote no volume field (`results/volume_field.bin`) for this CFD result; rebuild fea-worker")
            })?
        }
    };
    let bytes = volume_field_vtu_string(&field).map(String::into_bytes).map_err(SolveFailure::plain)?;
    Ok(VolumeVtu { bytes, note: Some(CFD_COARSE_VOLUME_NOTE), warnings })
}

/// A solid result's volume `.vtu` when no verified `mesh.vtu` is cached: one solve that asks the
/// worker for its full volume mesh, which the cache keeps for the next export.
fn solid_volume_vtu(
    prepared: &crate::PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<VolumeVtu, SolveFailure> {
    const NO_MESH: &str = "fea-worker wrote no volume mesh (`results/mesh.vtu`); rebuild fea-worker with volume .vtu export";
    let (done, fresh_bytes) = crate::solve_prepared_volume_vtu(prepared, study, worker_bin, cache_dir, true, cancel, progress)?;
    if done.summary.volume_vtu_file.is_none() {
        return Err(SolveFailure::plain(NO_MESH));
    }
    let bytes = fresh_bytes.ok_or_else(|| SolveFailure::plain(NO_MESH))?;
    Ok(VolumeVtu { bytes, note: None, warnings: done.summary.warnings })
}

/// What an all-frames export wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtuSeriesExport {
    /// The `.pvd` collection; the frame files sit beside it.
    pub path: PathBuf,
    /// How many frame files the collection lists.
    pub frames: usize,
    /// Bytes written: every frame file plus the collection.
    pub bytes: usize,
    pub solve_hash: String,
    /// The warnings of the exported result.
    pub warnings: Vec<String>,
}

/// [`export_study_vtu`] for every frame of a surface result: solve `study` (from cache when it
/// can), then write one `.vtu` per frame and the ParaView `.pvd` collection that lists them (see
/// [`crate::exports::publish_series`] for where they go). A volume export keeps one frame and is
/// not part of this.
///
/// # Errors
/// The solve failed, the result has no surface field, or a file could not be written.
pub fn export_study_vtu_series(
    doc_json: &str,
    study: &FeaStudy,
    tolerance: Tolerance,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    out_path: Option<&Path>,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<VtuSeriesExport, SolveFailure> {
    let prepared = crate::prepare_study(doc_json, study, tolerance, worker_bin, cancel)?;
    export_prepared_vtu_series(&prepared, study, worker_bin, cache_dir, out_path, cancel, progress)
}

/// [`export_study_vtu_series`] for a study already read from the design.
pub(crate) fn export_prepared_vtu_series(
    prepared: &crate::PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    out_path: Option<&Path>,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<VtuSeriesExport, SolveFailure> {
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err(SolveFailure::cancelled());
    }
    let done = crate::solve_prepared(prepared, study, worker_bin, cache_dir, false, false, cancel, progress)?;
    let field = done.surface_field.as_ref().ok_or_else(|| SolveFailure::plain("these results carry no surface field to export"))?;
    let solve_hash = done.staleness.solve_hash.clone();
    let published = publish_surface_vtu_series(field, cache_dir, out_path, &study.id, &solve_hash, cancel).map_err(SolveFailure::plain)?;
    Ok(VtuSeriesExport { path: published.pvd, frames: published.frames, bytes: published.bytes, solve_hash, warnings: done.summary.warnings })
}

/// What an export wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtuExport {
    pub path: PathBuf,
    pub bytes: usize,
    pub volumetric: bool,
    pub solve_hash: String,
    /// What the file is not, when that matters: a CFD volume written from the coarse cached field.
    pub note: Option<String>,
    /// The warnings of the exported result.
    pub warnings: Vec<String>,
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
    if volumetric && is_shell_study(study) {
        return Err(SolveFailure::plain("A shell study has no volume mesh; export the surface .vtu instead"));
    }
    let prepared = crate::prepare_study(doc_json, study, tolerance, worker_bin, cancel)?;
    export_prepared_vtu(&prepared, study, worker_bin, cache_dir, out_path, volumetric, cancel, progress)
}

/// [`export_study_vtu`] for a study already read from the design (a shell study already refused
/// for a volume export).
#[allow(clippy::too_many_arguments)]
pub(crate) fn export_prepared_vtu(
    prepared: &crate::PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    out_path: Option<&Path>,
    volumetric: bool,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<VtuExport, SolveFailure> {
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err(SolveFailure::cancelled());
    }
    if volumetric {
        return export_volume_vtu(prepared, study, worker_bin, cache_dir, out_path, cancel, progress);
    }
    let done = crate::solve_prepared(prepared, study, worker_bin, cache_dir, false, false, cancel, progress)?;
    let field = done.surface_field.as_ref().ok_or_else(|| SolveFailure::plain("these results carry no surface field to export"))?;
    let which = export_frame(&done.summary, field);
    let (path, bytes) =
        crate::exports::publish_streamed_with_cancel(cache_dir, out_path, &study.id, &done.staleness.solve_hash, "vtu", cancel, |w| {
            write_surface_vtu_frame_to(field, which, w, cancel).map(|_| ())
        })
        .map_err(SolveFailure::plain)?;
    Ok(VtuExport { path, bytes, volumetric: false, solve_hash: done.staleness.solve_hash, note: None, warnings: done.summary.warnings })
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
                value: None,
                sample_index: None,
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
            value: None,
            sample_index: None,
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
            value: None,
            sample_index: None,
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

    /// A volume field: four nodes, two tetrahedra, CFD velocity components with their magnitude,
    /// pressure, a heat-flux trio with its magnitude and temperature. `displaced` adds a motion
    /// (one NaN component, written as 0).
    fn volume_field(displaced: bool) -> WireVolumeField {
        let scalar = |name: &str, values: Vec<f32>| fx_fea_types::WireVolumeScalar { name: name.into(), values };
        WireVolumeField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0], [0.0, 0.0, 0.1]],
            displacements_m: if displaced { vec![[0.0; 3], [1e-5, 0.0, 0.0], [0.0, 2e-5, 0.0], [0.0, 0.0, f32::NAN]] } else { vec![[0.0; 3]; 4] },
            tet_corners: vec![[0, 1, 2, 3], [1, 2, 3, 0]],
            fields: vec![
                scalar(FIELD_VELOCITY_X, vec![1.0, 2.0, f32::NAN, 4.0]),
                scalar(FIELD_VELOCITY_Y, vec![0.5, 0.0, 0.25, 0.0]),
                scalar(FIELD_VELOCITY_Z, vec![0.0, 0.0, 0.0, 1.0]),
                scalar(FIELD_VELOCITY_MAG, vec![1.1, 2.0, 0.25, 4.1]),
                scalar(FIELD_PRESSURE, vec![-3.0, 0.0, 1e3, 2.5]),
                scalar(FIELD_TEMPERATURE, vec![20.0, 21.5, 22.0, 30.0]),
                scalar(FIELD_HEAT_FLUX_X, vec![1.0, 0.0, 0.0, 0.0]),
                scalar(FIELD_HEAT_FLUX_Y, vec![0.0, 1.0, 0.0, 0.0]),
                scalar(FIELD_HEAT_FLUX_Z, vec![0.0, 0.0, 1.0, 0.0]),
                scalar(FIELD_HEAT_FLUX_MAG, vec![1.0, 1.0, 1.0, 0.0]),
            ],
        }
    }

    #[test]
    fn volume_vtu_is_well_formed_tetra_grid_with_every_field_and_vector() {
        let xml = volume_field_vtu_string(&volume_field(true)).unwrap();
        assert!(xml.starts_with("<?xml version=\"1.0\"?>"));
        assert!(xml.contains("<VTKFile type=\"UnstructuredGrid\" version=\"0.1\" byte_order=\"LittleEndian\">"));
        assert!(xml.contains("<Piece NumberOfPoints=\"4\" NumberOfCells=\"2\">"), "{xml}");
        assert!(xml.contains("<PointData Vectors=\"Displacement\" Scalars=\"velocity_x_m_s\">"), "{xml}");
        // Linear tetrahedra: corner connectivity, end offsets and VTK_TETRA cell types.
        assert_eq!(array(&xml, "connectivity"), ["0", "1", "2", "3", "1", "2", "3", "0"]);
        assert_eq!(array(&xml, "offsets"), ["4", "8"]);
        assert_eq!(array(&xml, "types"), ["10", "10"]);
        assert_eq!(array(&xml, "Points").len(), 12);
        // The displacement is 3 values per node; its NaN is written as 0.
        let disp = array(&xml, "Displacement");
        assert_eq!(disp.len(), 12);
        assert!((disp[3].parse::<f32>().unwrap() - 1e-5).abs() < 1e-9);
        assert_eq!(disp[11], "0");
        // Every scalar keeps the surface writer's name: unit suffix, or the fixed thermal names.
        assert_eq!(array(&xml, "velocity_mag_m_s")[0], "1.1");
        assert_eq!(array(&xml, "velocity_x_m_s")[2], "0", "non-finite is written as 0");
        assert_eq!(array(&xml, "pressure_pa")[2], "1000");
        assert_eq!(array(&xml, "Temperature_C")[3], "30");
        assert_eq!(array(&xml, "HeatFlux_W_m2")[0], "1");
        assert_eq!(array(&xml, "heat_flux_x_w_m_2")[0], "1");
        // Each complete axis trio is also one three-component vector, interleaved per node.
        assert!(xml.contains("Name=\"velocity\" NumberOfComponents=\"3\""), "{xml}");
        assert_eq!(array(&xml, "velocity"), ["1", "0.5", "0", "2", "0", "0", "0", "0.25", "0", "4", "0", "1"]);
        assert_eq!(array(&xml, "HeatFlux_Vector_W_m2"), ["1", "0", "0", "0", "1", "0", "0", "0", "1", "0", "0", "0"]);
        // Tags balance, and the header comment holds no `--` beyond its own delimiters.
        for tag in ["VTKFile", "UnstructuredGrid", "Piece", "PointData", "Points", "Cells"] {
            assert_eq!(xml.matches(&format!("<{tag}")).count(), xml.matches(&format!("</{tag}>")).count(), "{tag}");
        }
        assert_eq!(xml.matches("<DataArray").count(), xml.matches("</DataArray>").count());
        assert_eq!(xml.matches("--").count(), 2, "only the comment's own delimiters: {xml}");
    }

    #[test]
    fn volume_vtu_omits_a_zero_displacement_and_writes_an_empty_volume() {
        let xml = volume_field_vtu_string(&volume_field(false)).unwrap();
        assert!(!xml.contains("Name=\"Displacement\""), "{xml}");
        assert!(xml.contains("<PointData Vectors=\"velocity\" Scalars=\"velocity_x_m_s\">"), "the vector attribute names the velocity trio: {xml}");
        let empty = volume_field_vtu_string(&WireVolumeField::default()).unwrap();
        assert!(empty.contains("<Piece NumberOfPoints=\"0\" NumberOfCells=\"0\">"), "{empty}");
        assert!(!empty.contains("Scalars="));
        assert_eq!(empty.matches("<DataArray").count(), empty.matches("</DataArray>").count());
    }

    #[test]
    fn volume_vtu_pairs_only_complete_axis_trios_and_refuses_inconsistent_fields() {
        // Two axes make no vector.
        let mut partial = volume_field(false);
        partial.fields.retain(|f| f.name != FIELD_VELOCITY_Z);
        let xml = volume_field_vtu_string(&partial).unwrap();
        assert!(!xml.contains("Name=\"velocity\" NumberOfComponents"), "{xml}");

        let mut bad = volume_field(false);
        bad.displacements_m.pop();
        assert!(volume_field_vtu_string(&bad).is_err(), "displacements must match the nodes");
        let mut bad = volume_field(false);
        bad.tet_corners[0] = [0, 1, 2, 9];
        assert!(volume_field_vtu_string(&bad).is_err(), "a tetrahedron past the nodes is refused");
        let mut bad = volume_field(false);
        bad.fields[0].values.pop();
        assert!(volume_field_vtu_string(&bad).is_err(), "a short field is refused");
        let mut bad = volume_field(false);
        let twin = bad.fields[0].clone();
        bad.fields.push(twin);
        let err = volume_field_vtu_string(&bad).unwrap_err();
        assert!(err.contains("both be named `velocity_x_m_s`"), "{err}");
        // A scalar named `velocity` and the velocity trio would both be the array `velocity`.
        let mut clash = volume_field(false);
        clash.fields.push(fx_fea_types::WireVolumeScalar { name: "velocity".into(), values: vec![0.0; 4] });
        let err = volume_field_vtu_string(&clash).unwrap_err();
        assert!(err.contains("both be named `velocity`"), "{err}");
    }

    #[test]
    fn frame_series_timesteps_are_physical_when_increasing_else_frame_indices() {
        let frame = |label: &str| SurfaceFrame {
            label: label.into(),
            displacements_m: Vec::new(),
            max_displacement_m: 0.0,
            fields: Vec::new(),
            value: None,
            sample_index: None,
        };
        let mut sf = field();
        sf.frames = vec![frame("t = 0.5 s"), frame("t = 1.0 s"), frame("t = 1.5 s")];
        assert_eq!(series_timesteps(&sf), [0.5, 1.0, 1.5]);
        // A repeated time, a static frame or a mode label has no series: the frame index.
        sf.frames[1].label = "t = 0.5 s".into();
        assert_eq!(series_timesteps(&sf), [0.0, 1.0, 2.0]);
        sf.frames = vec![frame("Static")];
        assert_eq!(series_timesteps(&sf), [0.0]);
        sf.frames = vec![frame("Mode 1"), frame("Mode 2")];
        assert_eq!(series_timesteps(&sf), [0.0, 1.0]);
        // A series frame is written as its own single frame: it names itself and carries no mode arrays.
        let text = surface_vtu_string_frame(&sf, VtuFrame::Single(1)).unwrap();
        assert!(text.contains("Frame: Mode 2 (index 1 of 2).") && !text.contains("Mode_"), "{text}");
        assert_eq!(array(&text, "frame_index"), ["1"]);
    }

    #[test]
    fn frame_values_not_rounded_labels_pick_peaks_and_timesteps() {
        // A sweep from 100.01 to 100.04 Hz: every label rounds to `100.0 Hz`.
        let frame = |hz: f64, a: f32, sample: u32| SurfaceFrame {
            label: "100.0 Hz".into(),
            displacements_m: Vec::new(),
            max_displacement_m: a,
            fields: Vec::new(),
            value: Some(hz),
            sample_index: Some(sample),
        };
        let mut sf = field();
        sf.frames = vec![frame(100.01, 1e-5, 0), frame(100.02, 2e-5, 1), frame(100.03, 9e-5, 2), frame(100.04, 3e-5, 3)];
        let point = |f: f64, a: f64| fx_fea_types::WireHarmonicPoint { frequency_hz: f, max_amplitude_m: a, phase_deg: -90.0 };
        let h = fx_fea_types::WireHarmonicSummary {
            start_hz: 100.01,
            stop_hz: 100.04,
            damping_ratio: 0.02,
            peak_frequency_hz: 100.03,
            peak_amplitude_m: 9e-5,
            sweep: vec![point(100.01, 1e-5), point(100.02, 2e-5), point(100.03, 9e-5), point(100.04, 3e-5)],
        };
        assert_eq!(harmonic_peak_frame(&h, &sf), Some(2), "the peak's sweep point, not the first `100.0 Hz` label");
        // Without sample indices the exact values still find it.
        let mut no_index = sf.clone();
        for f in &mut no_index.frames {
            f.sample_index = None;
        }
        assert_eq!(harmonic_peak_frame(&h, &no_index), Some(2));
        assert_eq!(series_timesteps(&sf), [100.01, 100.02, 100.03, 100.04], "a strictly rising series despite equal labels");
        // An older (v2) result's equal labels give no series: the frame index.
        let mut older = no_index;
        for f in &mut older.frames {
            f.value = None;
        }
        assert_eq!(series_timesteps(&older), [0.0, 1.0, 2.0, 3.0]);

        // A short transient (dt 0.5 ms) whose labels all read `t = 0.00 s`.
        let time = |t: f64| SurfaceFrame { label: "t = 0.00 s".into(), value: Some(t), ..frame(0.0, 0.0, 0) };
        sf.frames = vec![time(0.0), time(0.0005), time(0.001)];
        assert_eq!(series_timesteps(&sf), [0.0, 0.0005, 0.001]);
        assert_eq!(nearest_labelled_frame(&sf, 0.0006), Some(1));
        assert_eq!(frame_of_sample(&sf, 0), Some(0));
        assert_eq!(frame_of_sample(&sf, 7), None);
    }

    #[test]
    fn pvd_collection_lists_every_frame_in_order_with_escaped_names() {
        let files = vec!["run&1_0000.vtu".to_owned(), "run&1_0001.vtu".to_owned()];
        let xml = pvd_collection_string(&files, &[0.0, 0.25]).unwrap();
        assert!(xml.starts_with("<?xml version=\"1.0\"?>\n"));
        assert!(xml.contains("<VTKFile type=\"Collection\" version=\"0.1\" byte_order=\"LittleEndian\">\n  <Collection>\n"), "{xml}");
        assert_eq!(xml.matches("<DataSet ").count(), 2);
        assert!(xml.contains("<DataSet timestep=\"0\" group=\"\" part=\"0\" file=\"run&amp;1_0000.vtu\"/>"), "{xml}");
        assert!(xml.contains("<DataSet timestep=\"0.25\" group=\"\" part=\"0\" file=\"run&amp;1_0001.vtu\"/>"), "{xml}");
        assert!(xml.trim_end().ends_with("</VTKFile>"));
        assert!(pvd_collection_string(&files, &[0.0]).is_err(), "one timestep per file");
    }

    #[test]
    fn drop_test_timesteps_are_seconds_across_the_one_millisecond_label_boundary() {
        // The drop test's own labels (fea-worker `time_label`): µs below 1 ms, ms from 1 ms on.
        let frame = |label: &str| SurfaceFrame {
            label: label.into(),
            displacements_m: Vec::new(),
            max_displacement_m: 0.0,
            fields: Vec::new(),
            value: None,
            sample_index: None,
        };
        let mut sf = field();
        sf.frames = vec![frame("t=263.16 µs"), frame("t=789.47 µs"), frame("t=1.053 ms"), frame("t=2.500 ms")];
        let steps = series_timesteps(&sf);
        assert_eq!(steps, [0.00026316, 0.00078947, 0.001053, 0.0025], "one unit, seconds, no index fallback");
        // The collection writes the same seconds, in plain decimal notation.
        let names: Vec<String> = (0..steps.len()).map(|k| format!("drop_{k:04}.vtu")).collect();
        let xml = pvd_collection_string(&names, &steps).unwrap();
        assert!(xml.contains("timestep=\"0.00026316\"") && xml.contains("timestep=\"0.001053\"") && xml.contains("timestep=\"0.0025\""), "{xml}");

        // Zero, fractional ms, the `s` form, and the longer units read as seconds.
        assert_eq!(frame_timestep_value("t=0.00 µs"), Some(0.0));
        assert_eq!(frame_timestep_value("t=1.500 ms"), Some(0.0015));
        assert_eq!(frame_timestep_value("t = 0.0015 s"), Some(0.0015));
        assert_eq!(frame_timestep_value("t = 2 min"), Some(120.0));
        assert_eq!(frame_timestep_value("t = 1 h"), Some(3600.0));
        // A time label with a unit nobody wrote has no timestep (it is not read as a bare number).
        assert_eq!(frame_timestep_value("t = 3 fortnights"), None);

        // A run whose labels do not increase after the unit change falls back to the frame index.
        sf.frames = vec![frame("t=900.00 µs"), frame("t=1.053 ms"), frame("t=800.00 µs")];
        assert_eq!(series_timesteps(&sf), [0.0, 1.0, 2.0]);
    }

    #[test]
    fn non_time_frame_labels_keep_their_value_in_a_collection() {
        // Load factor, frequency: the number as written. Iterations, modes and PSD statistics: no
        // value, so the frame index.
        assert_eq!(frame_timestep_value("λ = 0.50"), Some(0.5));
        assert_eq!(frame_timestep_value("204.0 Hz"), Some(204.0));
        assert_eq!(frame_timestep_value("iter 4"), None);
        assert_eq!(frame_timestep_value("final"), None);
        assert_eq!(frame_timestep_value("Mode 2 (48.20 Hz)"), None);
        assert_eq!(frame_timestep_value("1σ RMS"), None);
        let frame = |label: &str| SurfaceFrame {
            label: label.into(),
            displacements_m: Vec::new(),
            max_displacement_m: 0.0,
            fields: Vec::new(),
            value: None,
            sample_index: None,
        };
        let mut sf = field();
        sf.frames = vec![frame("λ = 0.25"), frame("λ = 0.50"), frame("λ = 1.00")];
        assert_eq!(series_timesteps(&sf), [0.25, 0.5, 1.0]);
        sf.frames = vec![frame("iter 0"), frame("iter 3"), frame("final")];
        assert_eq!(series_timesteps(&sf), [0.0, 1.0, 2.0]);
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
            sf.frames[0] = SurfaceFrame {
                label: "Thermal".into(),
                displacements_m: vec![[0.0; 3]; 4],
                max_displacement_m: 0.0,
                fields,
                value: None,
                sample_index: None,
            };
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
            value: None,
            sample_index: None,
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
        assert!(!xml.split_once("</PointData>").unwrap().1.contains("ContactPressure"), "legacy nodal pressure stays in PointData");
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

    #[test]
    fn surface_vtu_keeps_contact_pressure_on_its_face_at_every_increment() {
        let mut sf = nonlinear_field();
        let increments = [0.25, 0.5, 1.0];
        for (frame, scale) in sf.frames.iter_mut().zip(increments) {
            let pressure = frame.fields.iter_mut().find(|f| f.name == FIELD_CONTACT_PRESSURE).unwrap();
            pressure.location = FieldLocation::TriangleCorner;
            pressure.unit = " pA ".into();
            // Triangles [0, 1, 2] and [1, 3, 2] share two vertices. Only the second is loaded.
            pressure.values = vec![0.0, 0.0, 0.0, scale * 3e6, scale * 6e6, scale * 12e6];
            pressure.max_val = scale * 12e6;
        }
        let sf = WireSurfaceField::from_bytes(&sf.to_bytes().unwrap()).unwrap();
        for (k, scale) in increments.into_iter().enumerate() {
            let xml = surface_vtu_string_frame(&sf, VtuFrame::Single(k)).unwrap();
            let (points, cells) = xml.split_once("</PointData>").unwrap();
            assert!(!points.contains("ContactPressure") && !points.contains("ModeShape"));
            let cells = cells.split_once("</CellData>").unwrap().0;
            for (name, expected) in [
                ("ContactPressure_Pa", 7e6),
                ("ContactPressureCorner0_Pa", 3e6),
                ("ContactPressureCorner1_Pa", 6e6),
                ("ContactPressureCorner2_Pa", 12e6),
            ] {
                let values: Vec<f32> = array(cells, name).iter().map(|v| v.parse().unwrap()).collect();
                assert_eq!(values, [0.0, scale * expected], "{name} at increment {k}");
            }
            assert_eq!(array(cells, "cad_face_id"), ["0", "1"]);
            assert_eq!(array(&xml, "connectivity"), ["0", "1", "2", "1", "3", "2"]);
            if k == sf.frames.len() - 1 {
                assert_eq!(xml, surface_vtu_string_with(&sf, true).unwrap());
                assert_eq!(array(cells, VTU_VON_MISES_UNAVG_CELL), ["13000000", "11000000"]);
            }
        }
    }

    #[test]
    fn surface_vtu_contact_pressure_normalizes_invalid_corners_before_averaging() {
        let mut sf = field();
        sf.frames[0].fields.push(NamedScalarField {
            name: FIELD_CONTACT_PRESSURE.into(),
            unit: "Pa".into(),
            location: FieldLocation::TriangleCorner,
            values: vec![f32::NAN, f32::INFINITY, 9.0, f32::MAX, f32::MAX, f32::MAX],
            min_val: 0.0,
            max_val: f32::MAX,
        });
        let xml = surface_vtu_string(&sf).unwrap();
        for (name, expected) in [(VTU_CONTACT_PRESSURE, 3.0), (VTU_CONTACT_PRESSURE_CORNERS[0], 0.0), (VTU_CONTACT_PRESSURE_CORNERS[2], 9.0)] {
            let values: Vec<f32> = array(&xml, name).iter().map(|v| v.parse().unwrap()).collect();
            assert_eq!(values, [expected, f32::MAX]);
        }
        // An incompatible unit must never be stamped Pa.
        sf.frames[0].fields.last_mut().unwrap().unit = "MPa".into();
        let xml = surface_vtu_string(&sf).unwrap();
        assert!(!xml.contains("ContactPressure"));
        assert_eq!(array(&xml, "contact_pressure_mpa")[0], "3");
        assert_eq!(array(&xml, "contact_pressure_corner_2_mpa")[0], "9");

        for n in [5, 7] {
            sf.frames[0].fields.last_mut().unwrap().values.resize(n, 0.0);
            let mut buf = Vec::new();
            let err = write_surface_vtu_frame_to(&sf, VtuFrame::Single(0), &mut buf, None).unwrap_err();
            assert!(err.contains("three per triangle") && buf.is_empty(), "{err}");
        }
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
            value: None,
            sample_index: None,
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
            value: None,
            sample_index: None,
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
        assert_eq!(export_frame(&sum, &sf), VtuFrame::Single(0), "a plain static summary never mislabels extra frames as modes");
        sum.transient_thermal = Some(fx_fea_types::WireTransientThermalSummary {
            end_time_s: 60.0,
            dt_s: 1.0,
            initial_temp_c: 20.0,
            step_count: 60,
            min_temperature_c: 20.0,
            max_temperature_c: 140.0,
            history: Vec::new(),
            actual_dt_s: None,
            overall_min_temperature_c: None,
            overall_max_temperature_c: None,
        });
        assert_eq!(export_frame(&sum, &sf), VtuFrame::Single(2));
        let xml = surface_vtu_string_frame(&sf, export_frame(&sum, &sf)).unwrap();
        assert!(xml.contains("Scalars=\"Temperature_C\""), "{xml}");
        assert!(xml.contains("Frame: t = 60 s (index 2 of 3)."), "{xml}");
        assert_eq!(array(&xml, "frame_index"), ["2"]);
        assert_eq!(array(&xml, "frame_count"), ["3"]);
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
        assert!(xml.contains("Frame: 250.0 Hz (index 1 of 3)."), "{xml}");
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

    fn node_scalar(name: &str, unit: &str, values: Vec<f32>) -> NamedScalarField {
        NamedScalarField {
            name: name.into(),
            unit: unit.into(),
            location: FieldLocation::Node,
            min_val: values.iter().copied().fold(f32::INFINITY, f32::min),
            max_val: values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            values,
        }
    }

    #[test]
    fn psd_vtu_defaults_to_3sigma_respects_selection_and_never_mislabels_modes() {
        let mut sf = field();
        let make = |label: &str, k: f32| SurfaceFrame {
            label: label.into(),
            displacements_m: vec![[0.0; 3], [0.0, 8.34e-5 * k, 0.0], [0.0; 3], [0.0, 4.0e-5 * k, 0.0]],
            max_displacement_m: 8.34e-5 * k,
            fields: vec![
                node_scalar(FIELD_VON_MISES_AVG, "Pa", vec![1e6 * k, 7.641e6 * k, 3e6 * k, 5e6 * k]),
                node_scalar(FIELD_DISP_MAG, "m", vec![0.0, 8.34e-5 * k, 0.0, 4.0e-5 * k]),
            ],
            value: None,
            sample_index: None,
        };
        sf.frames = vec![make("1σ RMS", 1.0), make("3σ Peak", 3.0)];

        // Real worker PSD summaries also carry `modal: Some(...)` for the superposed modes.
        let mut sum = summary_json();
        sum.modal = Some(fx_fea_types::WireModalSummary {
            total_mass_kg: 0.157,
            total_mass_axis_kg: [0.157; 3],
            center_of_mass_m: [0.1, 0.005, 0.005],
            modes: Vec::new(),
            cumulative_mass_ratio: [0.9; 3],
            rigid_body_mode_count: 0,
            frequency_requires_review: Some(false),
        });
        sum.psd = Some(fx_fea_types::WirePsdSummary {
            direction: [0.0, 1.0, 0.0],
            modes_used: 10,
            input_rms_g: 3.13,
            max_disp_1sigma_m: 8.34e-5,
            max_disp_3sigma_m: 2.502e-4,
            max_von_mises_1sigma_pa: 7.641e6,
            max_von_mises_3sigma_pa: 22.923e6,
            modal_frequencies_hz: vec![204.2],
            modal_rms: vec![1.6e-5],
        });

        assert!(is_frame_series_summary(&sum) && !is_mode_summary(&sum), "PSD with modal metadata is not a mode solve");
        assert_eq!(default_frame_index(&sum, &sf), PSD_FRAME_3SIGMA);
        assert_eq!(export_frame(&sum, &sf), VtuFrame::Single(PSD_FRAME_3SIGMA));
        assert_eq!(volume_field_frame(&sum, &sf), None);

        // Command default exports 3σ stress with explicit frame metadata and no Mode_ arrays.
        let xml_3 = surface_vtu_string_frame(&sf, export_frame(&sum, &sf)).unwrap();
        assert!(xml_3.contains("Frame: 3σ Peak (index 1 of 2)."), "{xml_3}");
        assert_eq!(array(&xml_3, "frame_index"), ["1"]);
        assert_eq!(array(&xml_3, "frame_count"), ["2"]);
        assert_eq!(array(&xml_3, "von_mises_avg_pa")[1], "22923000");
        assert!((array(&xml_3, "Displacement")[4].parse::<f64>().unwrap() - 2.502e-4).abs() < 1e-7);
        assert!(!xml_3.contains("Mode_"), "PSD frames must never be labelled as modes");
        assert_eq!(xml_3.matches("<FieldData>").count(), 1);
        assert_eq!(xml_3.matches("</FieldData>").count(), 1);

        // UI selection override exports 1σ RMS when selected, and clamps out-of-range selections.
        let sel_1 = selected_export_frame(&sum, &sf, fx_fea_types::PSD_FRAME_1SIGMA);
        assert_eq!(sel_1, VtuFrame::Single(0));
        let xml_1 = surface_vtu_string_frame(&sf, sel_1).unwrap();
        assert!(xml_1.contains("Frame: 1σ RMS (index 0 of 2)."), "{xml_1}");
        assert_eq!(array(&xml_1, "frame_index"), ["0"]);
        assert_eq!(array(&xml_1, "von_mises_avg_pa")[1], "7641000");
        assert!((array(&xml_1, "Displacement")[4].parse::<f64>().unwrap() - 8.34e-5).abs() < 1e-7);
        assert!(!xml_1.contains("Mode_"));
        assert_eq!(selected_export_frame(&sum, &sf, 99), VtuFrame::Single(1));
    }

    #[test]
    fn drop_and_topology_vtu_export_peak_and_final_frames_with_explicit_labels() {
        // Drop test: early impact peak at frame 1, followed by rebound at frames 2 and 3.
        let mut drop_sf = field();
        let drop_frame = |label: &str, mpa: f32, dz: f32| SurfaceFrame {
            label: label.into(),
            displacements_m: vec![[0.0, 0.0, dz]; 4],
            max_displacement_m: dz.abs(),
            fields: vec![
                node_scalar(FIELD_VON_MISES_AVG, "Pa", vec![mpa * 0.2e6, mpa * 1e6, mpa * 0.5e6, mpa * 0.4e6]),
                node_scalar(FIELD_DISP_MAG, "m", vec![dz.abs(); 4]),
            ],
            value: None,
            sample_index: None,
        };
        drop_sf.frames = vec![
            drop_frame("t=0.00 µs", 0.0, 0.0),
            drop_frame("t=250.00 µs", 120.0, -2e-4),
            drop_frame("t=750.00 µs", 55.0, -1e-4),
            drop_frame("t=1.500 ms", 15.0, 3e-4),
        ];
        let pt = |time_s: f64, mpa: f64, disp: f64| fx_fea_types::WireDropHistoryPoint {
            time_s,
            max_displacement_m: disp,
            max_von_mises_pa: mpa * 1e6,
            kinetic_energy_j: 0.1,
            internal_energy_j: 0.1,
            contact_force_n: 0.0,
        };
        let mut drop_sum = summary_json();
        drop_sum.drop_test = Some(WireDropSummary {
            impact_velocity_m_s: 4.43,
            duration_s: 1.5e-3,
            increments: 400,
            min_dt_s: 2e-6,
            peak_von_mises_pa: 120e6,
            peak_displacement_m: 3e-4,
            peak_contact_force_n: 5000.0,
            peak_deceleration_g: 800.0,
            energy_balance_rel: 0.01,
            history: vec![pt(0.0, 0.0, 0.0), pt(2.5e-4, 120.0, 2e-4), pt(7.5e-4, 55.0, 1e-4), pt(1.5e-3, 15.0, 3e-4)],
            launch_speed_m_s: Some(4.43),
            observed_impact_speed_m_s: Some(4.43),
            floor_contact_detected: true,
        });
        assert_eq!(default_frame_index(&drop_sum, &drop_sf), 1);
        assert_eq!(export_frame(&drop_sum, &drop_sf), VtuFrame::Single(1));
        assert_eq!(volume_field_frame(&drop_sum, &drop_sf), Some(1));
        let xml_peak = surface_vtu_string_frame(&drop_sf, export_frame(&drop_sum, &drop_sf)).unwrap();
        assert!(xml_peak.contains("Frame: t=250.00 µs (index 1 of 4)."), "{xml_peak}");
        assert_eq!(array(&xml_peak, "frame_index"), ["1"]);
        assert_eq!(array(&xml_peak, "von_mises_avg_pa")[1], "120000000");
        assert!(!xml_peak.contains("Mode_"), "drop-test frames are not modes");
        let xml_rebound = surface_vtu_string_frame(&drop_sf, selected_export_frame(&drop_sum, &drop_sf, 3)).unwrap();
        assert!(xml_rebound.contains("Frame: t=1.500 ms (index 3 of 4)."), "{xml_rebound}");
        assert_eq!(array(&xml_rebound, "von_mises_avg_pa")[1], "15000000");
        assert!(!xml_rebound.contains("Mode_"));

        // Topology: command default writes the final layout (last frame), selected override writes an earlier iteration.
        let mut topo_sf = field();
        let topo_frame = |label: &str, rho: Vec<f32>, with_vm: bool| {
            let mut fields = vec![node_scalar(FIELD_DENSITY, "", rho)];
            if with_vm {
                fields.push(node_scalar(FIELD_VON_MISES_AVG, "Pa", vec![8e6, 14e6, 9e6, 11e6]));
            }
            SurfaceFrame { label: label.into(), displacements_m: vec![[0.0; 3]; 4], max_displacement_m: 0.0, fields, value: None, sample_index: None }
        };
        topo_sf.frames = vec![
            topo_frame("iter 0", vec![0.4; 4], false),
            topo_frame("iter 1", vec![0.7, 0.2, 0.6, 0.3], false),
            topo_frame("final", vec![1.0, 0.01, 0.95, 0.05], true),
        ];
        let mut topo_sum = summary_json();
        topo_sum.topology = Some(fx_fea_types::WireTopologySummary {
            volume_fraction_target: 0.4,
            volume_fraction_achieved: 0.402,
            penalty: 3.0,
            filter_radius_m: 0.002,
            compliance_initial_j: 2e-3,
            compliance_final_j: 0.8e-3,
            iterations: 10,
            converged: true,
            compliance_history_j: vec![2e-3, 1.1e-3, 0.8e-3],
            grey_measure: Some(0.05),
            projection_beta: Some(32.0),
            compliance_solid_j: None,
            final_shape: None,
        });
        assert_eq!(default_frame_index(&topo_sum, &topo_sf), 2);
        assert_eq!(export_frame(&topo_sum, &topo_sf), VtuFrame::Single(2));
        assert_eq!(volume_field_frame(&topo_sum, &topo_sf), Some(2));
        let xml_final = surface_vtu_string_frame(&topo_sf, export_frame(&topo_sum, &topo_sf)).unwrap();
        assert!(xml_final.contains("Frame: final (index 2 of 3)."), "{xml_final}");
        assert_eq!(array(&xml_final, "density"), ["1", "0.01", "0.95", "0.05"]);
        assert_eq!(array(&xml_final, "von_mises_avg_pa")[1], "14000000");
        assert!(!xml_final.contains("Mode_"), "topology iterations are not modes");
        let xml_iter1 = surface_vtu_string_frame(&topo_sf, selected_export_frame(&topo_sum, &topo_sf, 1)).unwrap();
        assert!(xml_iter1.contains("Frame: iter 1 (index 1 of 3)."), "{xml_iter1}");
        assert!(xml_iter1.contains("Scalars=\"density\""), "{xml_iter1}");
        assert_eq!(array(&xml_iter1, "density"), ["0.7", "0.2", "0.6", "0.3"]);
        assert!(!xml_iter1.contains("Mode_"));
    }

    #[test]
    fn drop_volume_frame_matches_only_an_unambiguous_stored_peak() {
        let pt = |time_s: f64, mpa: f64, disp: f64| fx_fea_types::WireDropHistoryPoint {
            time_s,
            max_displacement_m: disp,
            max_von_mises_pa: mpa * 1e6,
            kinetic_energy_j: 0.1,
            internal_energy_j: 0.1,
            contact_force_n: 0.0,
        };
        let frame = |label: &str, mpa: f32, dz: f32| SurfaceFrame {
            label: label.into(),
            displacements_m: vec![[0.0, 0.0, dz]; 4],
            max_displacement_m: dz.abs(),
            fields: vec![node_scalar(FIELD_VON_MISES_AVG, "Pa", vec![0.0, mpa * 1e6, 0.0, 0.0])],
            value: None,
            sample_index: None,
        };
        let base_drop = WireDropSummary {
            impact_velocity_m_s: 4.43,
            duration_s: 1.5e-3,
            increments: 400,
            min_dt_s: 2e-6,
            peak_von_mises_pa: 120e6,
            peak_displacement_m: 3e-4,
            peak_contact_force_n: 5000.0,
            peak_deceleration_g: 800.0,
            energy_balance_rel: 0.01,
            history: vec![pt(0.0, 0.0, 0.0), pt(1.0e-4, 40.0, 1e-4), pt(2.5e-4, 120.0, 2e-4), pt(7.5e-4, 55.0, 1.5e-4), pt(1.5e-3, 15.0, 3e-4)],
            launch_speed_m_s: Some(4.43),
            observed_impact_speed_m_s: Some(4.43),
            floor_contact_detected: true,
        };
        // Thinned surface field that retained the real peak at index 1.
        let mut thinned_with_peak = field();
        thinned_with_peak.frames = vec![frame("t=0.00 µs", 0.0, 0.0), frame("t=250.00 µs", 115.0, -2e-4), frame("t=1.500 ms", 15.0, 3e-4)];
        assert_eq!(drop_volume_frame(&base_drop, &thinned_with_peak), Some(1));

        // Thinned surface field that dropped the peak frame: must withhold.
        let mut thinned_missing_peak = field();
        thinned_missing_peak.frames = vec![
            frame("t=0.00 µs", 0.0, 0.0),
            frame("t=100.00 µs", 40.0, -1e-4),
            frame("t=750.00 µs", 55.0, -1.5e-4),
            frame("t=1.500 ms", 15.0, 3e-4),
        ];
        assert_eq!(drop_volume_frame(&base_drop, &thinned_missing_peak), None);

        // Tied peak stresses in history: ambiguous, must withhold.
        let mut tied = base_drop.clone();
        tied.history[3].max_von_mises_pa = 120e6;
        assert_eq!(drop_volume_frame(&tied, &thinned_with_peak), None);

        // History peak lower than reported peak_von_mises_pa (peak not stored in history): withhold.
        let mut unrecorded = base_drop.clone();
        unrecorded.peak_von_mises_pa = 150e6;
        assert_eq!(drop_volume_frame(&unrecorded, &thinned_with_peak), None);

        // Empty history: withhold.
        let mut empty_hist = base_drop.clone();
        empty_hist.history.clear();
        assert_eq!(drop_volume_frame(&empty_hist, &thinned_with_peak), None);

        // Neighboring history point aliasing into the same rounded time label when thinned: withhold.
        let mut aliased = base_drop.clone();
        aliased.history.insert(3, pt(2.50002e-4, 80.0, 1.9e-4));
        assert_eq!(drop_volume_frame(&aliased, &thinned_with_peak), None);

        // Missing time labels on multi-frame drop result: withhold.
        let mut unlabelled = thinned_with_peak.clone();
        unlabelled.frames[1].label = "step 1".into();
        assert_eq!(drop_volume_frame(&base_drop, &unlabelled), None);

        // Surface stress exceeding peak_von_mises_pa at matched frame: inconsistent, withhold.
        let mut inconsistent = thinned_with_peak;
        inconsistent.frames[1] = frame("t=250.00 µs", 140.0, -2e-4);
        assert_eq!(drop_volume_frame(&base_drop, &inconsistent), None);

        // Adjacent ms labels near the 0.5 µs rounding midpoint (`1.125078 ms` -> `t=1.125 ms`,
        // `1.125534 ms` -> `t=1.126 ms`): tight rounding tolerance prevents false bucket overlap
        // in both unthinned and thinned outputs.
        let adjacent_ms_drop = WireDropSummary {
            duration_s: 1.5e-3,
            peak_von_mises_pa: 98.11e6,
            peak_displacement_m: 2.257e-3,
            history: vec![
                pt(0.0, 0.0, 0.0),
                pt(7.502e-4, 0.001, 1.503e-3),
                pt(1.125078149e-3, 93.64, 2.2562e-3),
                pt(1.125534252e-3, 98.11, 2.2570e-3),
                pt(1.5e-3, 28.24, 1.753e-3),
            ],
            ..base_drop.clone()
        };
        let mut adjacent_ms_sf = field();
        adjacent_ms_sf.frames = vec![
            frame("t=0.00 µs", 0.0, 0.0),
            frame("t=750.20 µs", 0.001, -1.503e-3),
            frame("t=1.125 ms", 93.64, -2.2562e-3),
            frame("t=1.126 ms", 98.11, -2.2570e-3),
            frame("t=1.500 ms", 28.24, -1.753e-3),
        ];
        assert_eq!(drop_volume_frame(&adjacent_ms_drop, &adjacent_ms_sf), Some(3));
        let mut thinned_adjacent_ms = adjacent_ms_sf;
        thinned_adjacent_ms.frames.remove(1);
        assert_eq!(drop_volume_frame(&adjacent_ms_drop, &thinned_adjacent_ms), Some(2));

        // Unthinned 1-to-1 worker output where two adjacent explicit steps >= 1 ms genuinely round
        // to the same `t=1.125 ms` label: exact chronological alignment resolves the true peak,
        // while swapping those two frames is rejected by physical consistency.
        let same_ms_drop = WireDropSummary {
            duration_s: 1.5e-3,
            peak_von_mises_pa: 98.11e6,
            peak_displacement_m: 2.256e-3,
            history: vec![pt(0.0, 0.0, 0.0), pt(1.124539725e-3, 98.11, 2.2550e-3), pt(1.125065047e-3, 93.34, 2.2556e-3), pt(1.5e-3, 28.12, 1.750e-3)],
            ..base_drop.clone()
        };
        let mut same_ms_sf = field();
        same_ms_sf.frames = vec![
            frame("t=0.00 µs", 0.0, 0.0),
            frame("t=1.125 ms", 98.11, -2.2550e-3),
            frame("t=1.125 ms", 93.34, -2.2556e-3),
            frame("t=1.500 ms", 28.12, -1.750e-3),
        ];
        assert_eq!(drop_volume_frame(&same_ms_drop, &same_ms_sf), Some(1));
        let mut swapped = same_ms_sf.clone();
        swapped.frames.swap(1, 2);
        assert_eq!(drop_volume_frame(&same_ms_drop, &swapped), None);

        // Interior-only peak (surface stress lower than whole-mesh peak): still matches cleanly.
        let mut interior_peak_sf = same_ms_sf;
        interior_peak_sf.frames[1] = frame("t=1.125 ms", 72.0, -2.2550e-3);
        assert_eq!(drop_volume_frame(&same_ms_drop, &interior_peak_sf), Some(1));

        // More frames than history points or non-finite history stress: withhold.
        let mut extra_frames = interior_peak_sf.clone();
        extra_frames.frames.push(frame("t=2.000 ms", 5.0, -1.0e-3));
        assert_eq!(drop_volume_frame(&same_ms_drop, &extra_frames), None);
        let mut nan_hist = same_ms_drop;
        nan_hist.history[2].max_von_mises_pa = f64::NAN;
        assert_eq!(drop_volume_frame(&nan_hist, &interior_peak_sf), None);
    }

    #[test]
    fn modal_selected_export_frame_uses_selected_primary_and_keeps_all_modes() {
        let mut sf = field();
        sf.frames = vec![
            SurfaceFrame {
                label: "Mode 1".into(),
                displacements_m: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0; 3], [0.5, 0.0, 0.0]],
                max_displacement_m: 1.0,
                fields: Vec::new(),
                value: None,
                sample_index: None,
            },
            SurfaceFrame {
                label: "Mode 2 -- bend".into(),
                displacements_m: vec![[0.0; 3], [0.0, 1.0, 0.0], [0.0; 3], [0.0, 0.5, 0.0]],
                max_displacement_m: 1.0,
                fields: Vec::new(),
                value: None,
                sample_index: None,
            },
        ];
        let mut sum = summary_json();
        sum.modal = Some(fx_fea_types::WireModalSummary {
            total_mass_kg: 1.0,
            total_mass_axis_kg: [1.0; 3],
            center_of_mass_m: [0.0; 3],
            modes: Vec::new(),
            cumulative_mass_ratio: [1.0; 3],
            rigid_body_mode_count: 0,
            frequency_requires_review: Some(false),
        });
        assert!(is_mode_summary(&sum) && !is_frame_series_summary(&sum));
        assert_eq!(export_frame(&sum, &sf), VtuFrame::Modes);
        assert_eq!(selected_export_frame(&sum, &sf, 0), VtuFrame::Modes);
        assert_eq!(selected_export_frame(&sum, &sf, 1), VtuFrame::Mode(1));
        assert_eq!(selected_export_frame(&sum, &sf, 9), VtuFrame::Mode(1));
        assert_eq!(volume_field_frame(&sum, &sf), None);

        let xml = surface_vtu_string_frame(&sf, selected_export_frame(&sum, &sf, 1)).unwrap();
        assert!(
            xml.contains("<PointData Vectors=\"Mode_2_Shape\" Scalars=\"Mode_2_Mag\">"),
            "selected mode is the active dimensionless vector/scalar: {xml}"
        );
        assert!(
            !xml.contains("Name=\"Displacement\"")
                && !xml.contains("disp_mag_m")
                && !xml.contains("disp_x_m")
                && !xml.contains("disp_y_m")
                && !xml.contains("disp_z_m"),
            "normalized mode export must not emit physical displacement arrays: {xml}"
        );
        assert_eq!(array(&xml, "Mode_1_Shape")[3..6], ["1", "0", "0"]);
        assert_eq!(array(&xml, "Mode_2_Shape")[3..6], ["0", "1", "0"]);
        assert_eq!(array(&xml, "frame_index"), ["1"]);
        assert_eq!(array(&xml, "frame_count"), ["2"]);
        assert!(xml.contains("Frame: Mode 2 - - bend (index 1 of 2)."), "sanitized comment: {xml}");
        assert_eq!(xml.matches("--").count(), 2, "comment delimiters remain balanced");
    }

    /// E3: modal and buckling surface `.vtu` exports emit dimensionless normalized mode arrays
    /// (`Mode_N_Shape` / `Mode_N_Mag`, or `ModeShape` / `ModeShape_Mag` for single-frame series)
    /// without false physical `Displacement` or `_m` unit suffixes, while static/harmonic controls
    /// preserve physical metre arrays.
    #[test]
    fn e3_normalized_modal_and_buckling_vtu_omit_false_physical_displacement_units() {
        // Canonical field naming must respect field units so dimensionless `disp_*` never gains `_m`.
        assert_eq!(field_array_name(FIELD_DISP_MAG, ""), "disp_mag");
        assert_eq!(field_array_name(FIELD_DISP_X, ""), "disp_x");
        assert_eq!(field_array_name(FIELD_DISP_Y, "dimensionless"), "disp_y");
        assert_eq!(field_array_name(FIELD_DISP_Z, "1"), "disp_z");
        assert_eq!(field_array_name(FIELD_DISP_MAG, "m"), "disp_mag_m");
        assert_eq!(field_array_name(FIELD_DISP_X, "m"), "disp_x_m");
        assert_eq!(field_array_name(FIELD_TEMPERATURE, "°C"), VTU_TEMPERATURE);
        assert_eq!(field_array_name(FIELD_HEAT_FLUX_MAG, "W/m²"), VTU_HEAT_FLUX);

        let make_worker_mode_frame = |label: &str, disp: Vec<[f32; 3]>| -> SurfaceFrame {
            let mag: Vec<f32> = disp.iter().map(|u| displacement_length(*u)).collect();
            let comp = |axis: usize| -> Vec<f32> { disp.iter().map(|u| u[axis]).collect() };
            SurfaceFrame {
                label: label.into(),
                max_displacement_m: 1.0,
                fields: vec![
                    node_scalar(FIELD_DISP_MAG, "", mag),
                    node_scalar(FIELD_DISP_X, "", comp(0)),
                    node_scalar(FIELD_DISP_Y, "", comp(1)),
                    node_scalar(FIELD_DISP_Z, "", comp(2)),
                ],
                displacements_m: disp,
                value: None,
                sample_index: None,
            }
        };

        // 1. Modal surface VTU: matches volumetric `Mode_1_Shape` / `Mode_1_Mag` naming with zero
        // physical displacement arrays or `_m` suffixes.
        let mut modal = field();
        modal.frames = vec![
            make_worker_mode_frame("Mode 1", vec![[0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.5, 0.0], [0.0; 3]]),
            make_worker_mode_frame("Mode 2", vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 0.5], [0.0; 3]]),
        ];
        let modal_xml = surface_vtu_string(&modal).unwrap();
        assert!(modal_xml.contains("<PointData Vectors=\"Mode_1_Shape\" Scalars=\"Mode_1_Mag\">"), "{modal_xml}");
        assert!(modal_xml.contains("mode shapes are dimensionless (peak-normalized)"), "{modal_xml}");
        assert_eq!(array(&modal_xml, "Mode_1_Shape")[3..6], ["0", "1", "0"]);
        assert_eq!(array(&modal_xml, "Mode_1_Mag")[1], "1");
        assert_eq!(array(&modal_xml, "Mode_2_Shape")[3..6], ["1", "0", "0"]);
        for forbidden in ["Name=\"Displacement\"", "disp_mag_m", "disp_x_m", "disp_y_m", "disp_z_m"] {
            assert!(!modal_xml.contains(forbidden), "modal VTU must not contain `{forbidden}`: {modal_xml}");
        }

        // 2. Buckling surface VTU: same dimensionless mode naming, no false physical units.
        let mut buckle = field();
        buckle.frames = vec![
            make_worker_mode_frame("Buckling Mode 1 (λ = 2.45)", vec![[0.0; 3], [0.0, 0.0, 1.0], [0.0; 3], [0.0; 3]]),
            make_worker_mode_frame("Buckling Mode 2 (λ = 9.80)", vec![[0.0; 3], [0.0, 1.0, 0.0], [0.0; 3], [0.0; 3]]),
        ];
        let buckle_xml = surface_vtu_string(&buckle).unwrap();
        assert!(buckle_xml.contains("<PointData Vectors=\"Mode_1_Shape\" Scalars=\"Mode_1_Mag\">"), "{buckle_xml}");
        assert_eq!(array(&buckle_xml, "Mode_1_Shape")[3..6], ["0", "0", "1"]);
        assert_eq!(array(&buckle_xml, "Mode_2_Shape")[3..6], ["0", "1", "0"]);
        for forbidden in ["Name=\"Displacement\"", "disp_mag_m", "disp_x_m", "disp_y_m", "disp_z_m"] {
            assert!(!buckle_xml.contains(forbidden), "buckling VTU must not contain `{forbidden}`: {buckle_xml}");
        }

        // 3. Single-frame mode export (e.g. `all_frames` `.pvd` series): uses dimensionless
        // `ModeShape` / `ModeShape_Mag` with no `Displacement`, no `_m`, and no `Mode_`.
        let single_modal_xml = surface_vtu_string_frame(&modal, VtuFrame::Single(1)).unwrap();
        assert!(single_modal_xml.contains(&format!("<PointData Vectors=\"{VTU_MODE_SHAPE}\" Scalars=\"{VTU_MODE_MAG}\">")), "{single_modal_xml}");
        assert_eq!(array(&single_modal_xml, VTU_MODE_SHAPE)[3..6], ["1", "0", "0"]);
        assert_eq!(array(&single_modal_xml, VTU_MODE_MAG)[1], "1");
        for forbidden in ["Name=\"Displacement\"", "disp_mag_m", "disp_x_m", "disp_y_m", "disp_z_m", "Mode_"] {
            assert!(!single_modal_xml.contains(forbidden), "single-frame modal VTU must not contain `{forbidden}`: {single_modal_xml}");
        }

        // 4. Physical displacement controls (static & harmonic) retain `Displacement` and `disp_*_m`.
        let static_xml = surface_vtu_string(&field()).unwrap();
        assert!(static_xml.contains("<PointData Vectors=\"Displacement\" Scalars=\"von_mises_avg_pa\">"), "{static_xml}");
        assert_eq!(array(&static_xml, "Displacement").len(), 12);
        assert_eq!(array(&static_xml, "disp_mag_m").len(), 4);

        let mut harm = harmonic_field();
        harm.frames[1].fields =
            vec![node_scalar(FIELD_DISP_MAG, "m", vec![0.0, 4e-4, 0.0, 2e-4]), node_scalar(FIELD_DISP_Z, "m", vec![0.0, 4e-4, 0.0, 2e-4])];
        let harm_xml = surface_vtu_string_frame(&harm, VtuFrame::Single(1)).unwrap();
        assert!(harm_xml.contains("<PointData Vectors=\"Displacement\">"), "{harm_xml}");
        assert_eq!(array(&harm_xml, "disp_mag_m")[1], "0.0004");
        assert_eq!(array(&harm_xml, "disp_z_m")[1], "0.0004");
    }

    /// E3: canonical field names, units, and component counts stay aligned across surface VTU and
    /// volume VTU for fatigue, thermal, and drop-test exports, backed by [`CANONICAL_VTU_FIELDS`].
    #[test]
    fn canonical_vtu_fields_align_surface_and_volume_exports_for_fatigue_thermal_and_drop() {
        // The shared canonical table has unique wire keys and unique VTU names.
        let mut wire_keys = std::collections::BTreeSet::new();
        let mut vtu_names = std::collections::BTreeSet::new();
        for entry in CANONICAL_VTU_FIELDS {
            assert!(wire_keys.insert(entry.wire_name), "duplicate wire_name {}", entry.wire_name);
            assert!(vtu_names.insert(entry.vtu_name), "duplicate vtu_name {}", entry.vtu_name);
            assert_eq!(entry.components, 1, "scalar canonical entry {}", entry.vtu_name);
        }

        // 1. Fatigue: surface and volume VTU both expose `fatigue_log_life_log10_n_`,
        // `fatigue_damage`, and `fatigue_sf` as 1-component scalars alongside `von_mises_avg_pa`.
        let mut fat_sf = field();
        fat_sf.frames[0].fields.extend([
            node_scalar(FIELD_FATIGUE_LOG_LIFE, "log10(N)", vec![5.0, 4.96, 6.0, 9.0]),
            node_scalar(FIELD_FATIGUE_DAMAGE, "", vec![1.0, 10.86, 0.1, 0.0]),
            node_scalar(FIELD_FATIGUE_SF, "", vec![1.2, 0.76, 2.0, 5.0]),
        ]);
        let fat_vf = WireVolumeField {
            positions_m: vec![[0.0; 3], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0], [0.0, 0.0, 0.1]],
            displacements_m: vec![[0.0; 3], [1e-4, 0.0, 0.0], [0.0; 3], [1e-4, 0.0, 0.0]],
            tet_corners: vec![[0, 1, 2, 3]],
            fields: vec![
                fx_fea_types::WireVolumeScalar { name: FIELD_VON_MISES_AVG.into(), values: vec![8e6, 260e6, 9e6, 10e6] },
                fx_fea_types::WireVolumeScalar { name: FIELD_FATIGUE_LOG_LIFE.into(), values: vec![5.0, 4.96, 6.0, 9.0] },
                fx_fea_types::WireVolumeScalar { name: FIELD_FATIGUE_DAMAGE.into(), values: vec![1.0, 10.86, 0.1, 0.0] },
                fx_fea_types::WireVolumeScalar { name: FIELD_FATIGUE_SF.into(), values: vec![1.2, 0.76, 2.0, 5.0] },
            ],
        };
        let fat_surface_xml = surface_vtu_string(&fat_sf).unwrap();
        let fat_volume_xml = volume_field_vtu_string(&fat_vf).unwrap();
        for name in [VTU_VON_MISES_AVG, VTU_FATIGUE_LOG_LIFE, VTU_FATIGUE_DAMAGE, VTU_FATIGUE_SF] {
            let tag = format!("Name=\"{name}\" format=\"ascii\">");
            assert!(fat_surface_xml.contains(&tag), "surface missing 1-comp scalar {name}: {fat_surface_xml}");
            assert!(fat_volume_xml.contains(&tag), "volume missing 1-comp scalar {name}: {fat_volume_xml}");
        }
        assert_eq!(VTU_FATIGUE_LOG_LIFE, "fatigue_log_life_log10_n_");
        assert_eq!(VTU_FATIGUE_DAMAGE, "fatigue_damage");
        assert_eq!(VTU_FATIGUE_SF, "fatigue_sf");

        // 2. Thermal: `Temperature_C` and `HeatFlux_W_m2` are 1-component scalars;
        // `HeatFlux_Vector_W_m2` is the 3-component vector on both surface and volume.
        let therm_surface_xml = surface_vtu_string(&thermal_field(true, false)).unwrap();
        let therm_volume_xml = volume_field_vtu_string(&volume_field(false)).unwrap();
        for xml in [&therm_surface_xml, &therm_volume_xml] {
            assert!(xml.contains("Name=\"Temperature_C\" format=\"ascii\">"), "{xml}");
            assert!(xml.contains("Name=\"HeatFlux_W_m2\" format=\"ascii\">"), "HeatFlux_W_m2 must be 1-comp scalar: {xml}");
            assert!(xml.contains("Name=\"HeatFlux_Vector_W_m2\" NumberOfComponents=\"3\" format=\"ascii\">"), "{xml}");
        }

        // 3. Drop test: `Displacement` (3-comp vector), `von_mises_avg_pa` (1-comp), `disp_mag_m` (1-comp).
        let drop_vf = WireVolumeField {
            positions_m: vec![[0.0; 3], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0], [0.0, 0.0, 0.1]],
            displacements_m: vec![[0.0, 0.0, -1e-4]; 4],
            tet_corners: vec![[0, 1, 2, 3]],
            fields: vec![
                fx_fea_types::WireVolumeScalar { name: FIELD_VON_MISES_AVG.into(), values: vec![1e7, 2e7, 3e7, 4e7] },
                fx_fea_types::WireVolumeScalar { name: FIELD_DISP_MAG.into(), values: vec![1e-4; 4] },
            ],
        };
        let drop_surface_xml = surface_vtu_string(&field()).unwrap();
        let drop_volume_xml = volume_field_vtu_string(&drop_vf).unwrap();
        for xml in [&drop_surface_xml, &drop_volume_xml] {
            assert!(xml.contains("Name=\"Displacement\" NumberOfComponents=\"3\" format=\"ascii\">"), "{xml}");
            assert!(xml.contains("Name=\"von_mises_avg_pa\" format=\"ascii\">"), "{xml}");
            assert!(xml.contains("Name=\"disp_mag_m\" format=\"ascii\">"), "{xml}");
        }
    }

    /// G1 + E2: streaming 1-frame and 32-frame animation exports via `publish_surface_vtu_series`
    /// write byte-for-byte identical `.vtu` and `.pvd` files to the reference frame builder, roll
    /// back cleanly on cancellation with zero leftover temp files, and stream directly to disk.
    #[test]
    fn streaming_1_and_32_frame_animation_exports_match_reference_and_cancel_cleanly() {
        let make_series = |count: usize| -> WireSurfaceField {
            let mut sf = field();
            sf.frames = (0..count)
                .map(|k| {
                    let t = k as f64 * 0.001;
                    let s = (k + 1) as f32;
                    SurfaceFrame {
                        label: format!("t = {t:.3} s"),
                        displacements_m: vec![[0.0; 3], [1e-5 * s, 0.0, 0.0], [0.0; 3], [8e-6 * s, 0.0, 0.0]],
                        max_displacement_m: 1e-5 * s,
                        fields: vec![
                            node_scalar(FIELD_VON_MISES_AVG, "Pa", vec![1e6 * s, 2e6 * s, 1.5e6 * s, 1.2e6 * s]),
                            node_scalar(FIELD_DISP_MAG, "m", vec![0.0, 1e-5 * s, 0.0, 8e-6 * s]),
                        ],
                        value: Some(t),
                        sample_index: Some(k as u32),
                    }
                })
                .collect();
            sf
        };

        let dir = std::env::temp_dir().join(format!("fx-vtu-g1-series-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        for count in [1usize, 32usize] {
            let sf = make_series(count);
            let pvd = dir.join(format!("anim_{count}.pvd"));
            let published = publish_surface_vtu_series(&sf, None, Some(&pvd), "anim", "deadbeef", None).unwrap();
            assert_eq!(published.pvd, pvd);
            assert_eq!(published.frames, count);

            let names: Vec<String> = (0..count).map(|k| format!("anim_{count}_{k:04}.vtu")).collect();
            let expected_pvd = pvd_collection_string(&names, &series_timesteps(&sf)).unwrap();
            assert_eq!(std::fs::read_to_string(&pvd).unwrap(), expected_pvd);

            let mut total_bytes = expected_pvd.len();
            for (k, name) in names.iter().enumerate() {
                let on_disk = std::fs::read_to_string(dir.join(name)).unwrap();
                let reference = surface_vtu_string_frame(&sf, VtuFrame::Single(k)).unwrap();
                assert_eq!(on_disk, reference, "streamed frame {k} of {count} must match reference byte-for-byte");
                total_bytes += on_disk.len();
            }
            assert_eq!(published.bytes, total_bytes);
        }

        // Pre-cancelled 32-frame export writes nothing, keeps existing 32-frame series untouched,
        // and leaves zero staging/temp files behind.
        let existing_pvd = dir.join("anim_32.pvd");
        let existing_pvd_bytes = std::fs::read(&existing_pvd).unwrap();
        let existing_frame0_bytes = std::fs::read(dir.join("anim_32_0000.vtu")).unwrap();
        let cancelled = CancelHandle::new();
        assert!(cancelled.try_cancel());
        let sf32 = make_series(32);
        let err = publish_surface_vtu_series(&sf32, None, Some(&existing_pvd), "anim", "cafebabe", Some(&cancelled))
            .expect_err("cancelled animation export must abort");
        assert_eq!(err, crate::exports::EXPORT_CANCELLED);
        assert_eq!(std::fs::read(&existing_pvd).unwrap(), existing_pvd_bytes);
        assert_eq!(std::fs::read(dir.join("anim_32_0000.vtu")).unwrap(), existing_frame0_bytes);
        let leftover: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.') || n.ends_with(".tmp"))
            .collect();
        assert!(leftover.is_empty(), "zero leftover temp files after cancel: {leftover:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
