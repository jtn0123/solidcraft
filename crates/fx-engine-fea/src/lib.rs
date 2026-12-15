//! SolidCraft FEA simulation command family (`sim.*`).
//!
//! Study definitions are persisted in undoable reverse-DNS `document.metadata["com.jtn0123.fea"]`
//! (evaluating zero geometry on edit), while meshing and solving run out-of-process via `fea-worker`
//! fed from a `solidcraft-exchange` snapshot converted once to canonical SI units.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod cad_material;
pub mod converge;
pub mod export_vtu;
pub mod report_html;
pub mod schema;
pub mod worker;

use std::collections::BTreeMap;

use fx_fea_exchange::{ExchangeAdaptError, adapt_snapshot_body};
use fx_fea_types::{
    FEA_METADATA_KEY, FeaDocumentData, FeaStudy, MAX_BC_OR_LOADS, MAX_FACES_PER_ITEM, MAX_METADATA_BYTES, MAX_STUDIES, PROTOCOL_VERSION,
    StalenessKeys, WireAnalysisType, WireConstraint, WireError, WireErrorCode, WireJob, WireLimits, WireLoad, WireMaterial, WireMeshSettings,
    WireWorkerInfo, compute_staleness_keys_with_material,
};
use serde_json::Value;
use solidcraft_doc::metadata::Owner;
use solidcraft_engine::cmd::CommandSpec;
use solidcraft_engine::params::bad;
use solidcraft_engine::schema::{TypedContract, output_schema_for};
use solidcraft_engine::{EngineError, Result, Session};
use solidcraft_exchange::{BodyName, Options, Tolerance};

use crate::schema::{
    SimConvergeParams, SimConvergeResult, SimExportVtuParams, SimExportVtuResult, SimPanelParams, SimPanelResult, SimPingParams, SimPingResult,
    SimReportHtmlParams, SimReportHtmlResult, SimSolveParams, SimSolveResult, SimStudyCreateParams, SimStudyCreateResult, SimStudyDeleteParams,
    SimStudyDeleteResult, SimStudyListParams, SimStudyListResult, SimStudyUpdateParams, SimStudyUpdateResult,
};
use crate::worker::{CancelHandle, CheckOutcome, CompletedSolve, ProgressSlot, SolveFailure};

const PANEL_CMD: &str = "sim.panel";
const PING_CMD: &str = "sim.ping";
const LIST_CMD: &str = "sim.study.list";
const CREATE_CMD: &str = "sim.study.create";
const UPDATE_CMD: &str = "sim.study.update";
const DELETE_CMD: &str = "sim.study.delete";
const SOLVE_CMD: &str = "sim.solve";
const CONVERGE_CMD: &str = "sim.converge";
const EXPORT_VTU_CMD: &str = "sim.export.vtu";
const REPORT_HTML_CMD: &str = "sim.report.html";

/// SolidCraft's version (the workspace's), as reports record it.
pub const SOLIDCRAFT_VERSION: &str = env!("CARGO_PKG_VERSION");

const PANEL_CONTRACT: TypedContract<SimPanelParams> = TypedContract::new();
const PING_CONTRACT: TypedContract<SimPingParams> = TypedContract::new();
const LIST_CONTRACT: TypedContract<SimStudyListParams> = TypedContract::new();
const CREATE_CONTRACT: TypedContract<SimStudyCreateParams> = TypedContract::new();
const UPDATE_CONTRACT: TypedContract<SimStudyUpdateParams> = TypedContract::new();
const DELETE_CONTRACT: TypedContract<SimStudyDeleteParams> = TypedContract::new();
const SOLVE_CONTRACT: TypedContract<SimSolveParams> = TypedContract::new();
const CONVERGE_CONTRACT: TypedContract<SimConvergeParams> = TypedContract::new();
const EXPORT_VTU_CONTRACT: TypedContract<SimExportVtuParams> = TypedContract::new();
const REPORT_HTML_CONTRACT: TypedContract<SimReportHtmlParams> = TypedContract::new();
/// Longest file path a command accepts.
const MAX_PATH_LEN: usize = 4096;

const MAX_NAME_LEN: usize = 128;
const MAX_TETS_LIMIT: usize = 5_000_000;
const MAX_THREADS_LIMIT: usize = 256;
const MAX_THICKNESS_LAYERS: f64 = 32.0;
/// Largest coordinate (m) a remote point, bearing origin or spin centre may name.
const MAX_COORD_M: f64 = 1e6;
/// Largest force (N) or moment (N·m) component.
const MAX_FORCE: f64 = 1e12;
/// Largest spin rate (rad/s).
const MAX_ANGULAR_VELOCITY: f64 = 1e6;
/// Most modes a modal study may extract.
pub const MAX_MODAL_MODES: u32 = 64;
/// Message `sim.converge` returns for a modal study.
pub const CONVERGE_MODAL_REFUSAL: &str = "3-level stress convergence applies to static studies; modal studies compute natural frequencies";
/// Most modes a linear buckling study may extract.
pub const MAX_BUCKLE_MODES: u32 = 64;
/// Largest magnitude a buckling `shift` may name.
const MAX_BUCKLE_SHIFT: f64 = 1e12;
/// Message `sim.converge` returns for a linear buckling study.
pub const CONVERGE_BUCKLE_REFUSAL: &str = "3-level stress convergence applies to static studies; linear buckling computes load factors";
/// Message a linear buckling solve returns when the study has no loads.
pub const BUCKLE_NEEDS_LOADS: &str = "linear buckling needs at least one load: buckling load factors scale the applied (preload) loads";

/// The `sim.converge` refusal for a non-static study, if any.
#[must_use]
pub fn converge_refusal(analysis: &WireAnalysisType) -> Option<&'static str> {
    match analysis {
        WireAnalysisType::Static => None,
        WireAnalysisType::Modal { .. } => Some(CONVERGE_MODAL_REFUSAL),
        WireAnalysisType::Buckle { .. } => Some(CONVERGE_BUCKLE_REFUSAL),
    }
}

/// Commands exported to `solidcraft-engine` under family key `"fea"`.
pub static COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(PANEL_CMD, "Simulation Panel", solidcraft_engine::checked!("sim.panel", run_panel))
        .icon("settings")
        .read_only()
        .noundo()
        .doc_only()
        .any_part()
        .contract(&PANEL_CONTRACT)
        .output(output_schema_for::<SimPanelResult>)
        .params("visible? (true|false; omit to toggle) -> visible?"),
    CommandSpec::new(PING_CMD, "Simulation Ping", solidcraft_engine::checked!("sim.ping", run_ping))
        .icon("settings")
        .read_only()
        .noundo()
        .doc_only()
        .any_part()
        .contract(&PING_CONTRACT)
        .output(output_schema_for::<SimPingResult>)
        .params("worker_bin? -> status, protocol_version, worker_available, worker_path?, worker_info?, cache_dir?"),
    CommandSpec::new(LIST_CMD, "List Simulation Studies", solidcraft_engine::checked!("sim.study.list", run_study_list))
        .icon("settings")
        .read_only()
        .noundo()
        .doc_only()
        .any_part()
        .contract(&LIST_CONTRACT)
        .output(output_schema_for::<SimStudyListResult>)
        .params("-> version, studies, metadata_bytes"),
    CommandSpec::new(CREATE_CMD, "Create Simulation Study", solidcraft_engine::checked!("sim.study.create", run_study_create))
        .icon("settings")
        .doc_only()
        .contract(&CREATE_CONTRACT)
        .output(output_schema_for::<SimStudyCreateResult>)
        .params("id?, name, body, material? (omitted: follow the body's CAD material), use_cad_material?, mesh?, constraints?, loads?, limits?, analysis? ({kind: static} | {kind: modal, modes?, min_hz?, max_hz?} | {kind: buckle, modes?, shift?}) -> study, study_count, metadata_bytes"),
    CommandSpec::new(UPDATE_CMD, "Update Simulation Study", solidcraft_engine::checked!("sim.study.update", run_study_update))
        .icon("settings")
        .doc_only()
        .contract(&UPDATE_CONTRACT)
        .output(output_schema_for::<SimStudyUpdateResult>)
        .params("id, name?, body?, material?, use_cad_material?, mesh?, constraints?, loads?, limits?, analysis? -> study, metadata_bytes"),
    CommandSpec::new(DELETE_CMD, "Delete Simulation Study", solidcraft_engine::checked!("sim.study.delete", run_study_delete))
        .icon("delete")
        .doc_only()
        .contract(&DELETE_CONTRACT)
        .output(output_schema_for::<SimStudyDeleteResult>)
        .params("id -> deleted, remaining"),
    CommandSpec::new(SOLVE_CMD, "Run Simulation Study", solidcraft_engine::checked!("sim.solve", run_study_solve))
        .icon("settings")
        .read_only()
        .noundo()
        .contract(&SOLVE_CONTRACT)
        .output(output_schema_for::<SimSolveResult>)
        .params("study_id, worker_bin?, cache_dir?, bypass_cache?, tolerance_relative?, tolerance_absolute_mm?, max_threads? -> study_id, body, cached, staleness, inferred_face_warnings, summary"),
    CommandSpec::new(CONVERGE_CMD, "Mesh Convergence Study", solidcraft_engine::checked!("sim.converge", run_study_converge))
        .icon("settings")
        .read_only()
        .noundo()
        .contract(&CONVERGE_CONTRACT)
        .output(output_schema_for::<SimConvergeResult>)
        .params("study_id, face_name?, probe_point_m? ([x, y, z] m), worker_bin?, cache_dir? -> study_id, body, report, fine_summary, staleness"),
    CommandSpec::new(EXPORT_VTU_CMD, "Export Simulation VTU", solidcraft_engine::checked!("sim.export.vtu", run_export_vtu))
        .icon("settings")
        .read_only()
        .noundo()
        .contract(&EXPORT_VTU_CONTRACT)
        .output(output_schema_for::<SimExportVtuResult>)
        .params("study_id, out_path? (default <cache>/exports/<study>.vtu), volumetric?, worker_bin?, cache_dir? -> path, bytes, volumetric, solve_hash"),
    CommandSpec::new(REPORT_HTML_CMD, "Simulation HTML Report", solidcraft_engine::checked!("sim.report.html", run_report_html))
        .icon("settings")
        .read_only()
        .noundo()
        .contract(&REPORT_HTML_CONTRACT)
        .output(output_schema_for::<SimReportHtmlResult>)
        .params("study_id, out_path? (default <cache>/exports/<study>.html), include_convergence?, screenshot_path? (PNG), worker_bin?, cache_dir? -> path, bytes, solve_hash, safety_factor_withheld"),
];

fn reply(cmd: &str, value: impl serde::Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| EngineError::Internal(cmd.to_owned(), e.to_string()))
}

fn parse_params<T: serde::de::DeserializeOwned>(cmd: &str, p: &Value) -> Result<T> {
    let val = if p.is_null() { Value::Object(serde_json::Map::new()) } else { p.clone() };
    serde_json::from_value(val).map_err(|e| bad(cmd, e.to_string()))
}

fn read_workspace_data(cmd: &str, s: &Session) -> Result<(FeaDocumentData, usize)> {
    match s.doc.metadata.get(FEA_METADATA_KEY) {
        None => Ok((FeaDocumentData::default(), 0)),
        Some(raw) => {
            let bytes = serde_json::to_vec(raw).map_err(|e| EngineError::Internal(cmd.to_owned(), e.to_string()))?;
            let data: FeaDocumentData =
                serde_json::from_value(raw.clone()).map_err(|e| bad(cmd, format!("stored `{FEA_METADATA_KEY}` metadata is malformed: {e}")))?;
            Ok((data, bytes.len()))
        }
    }
}

fn write_workspace_data(cmd: &str, s: &mut Session, data: &FeaDocumentData) -> Result<usize> {
    if data.studies.is_empty() {
        let mut next = s.doc.metadata.clone();
        if next.remove(FEA_METADATA_KEY) {
            s.doc_mut().metadata = next;
        }
        return Ok(0);
    }
    let val = serde_json::to_value(data).map_err(|e| EngineError::Internal(cmd.to_owned(), e.to_string()))?;
    let bytes = serde_json::to_vec(&val).map_err(|e| EngineError::Internal(cmd.to_owned(), e.to_string()))?;
    if bytes.len() > MAX_METADATA_BYTES {
        return Err(bad(cmd, format!("study metadata exceeds {MAX_METADATA_BYTES} bytes ({} bytes)", bytes.len())));
    }
    let mut next = s.doc.metadata.clone();
    next.set(Owner::Design, FEA_METADATA_KEY, val).map_err(|e| bad(cmd, e.to_string()))?;
    if next != s.doc.metadata {
        s.doc_mut().metadata = next;
    }
    Ok(bytes.len())
}

fn validate_non_empty_text(cmd: &str, field: &str, text: &str) -> Result<()> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN || trimmed.chars().any(char::is_control) {
        return Err(bad(cmd, format!("`{field}` must be 1..={MAX_NAME_LEN} non-control characters")));
    }
    Ok(())
}

fn validate_material(cmd: &str, mat: &WireMaterial) -> Result<()> {
    validate_non_empty_text(cmd, "material.name", &mat.name)?;
    if !mat.young_pa.is_finite() || mat.young_pa <= 0.0 || mat.young_pa > 1e15 {
        return Err(bad(cmd, "`material.young_pa` must be finite and in (0, 1e15] Pa"));
    }
    if !mat.poisson.is_finite() || mat.poisson <= -1.0 || mat.poisson >= 0.5 {
        return Err(bad(cmd, "`material.poisson` must be finite and in (-1, 0.5)"));
    }
    if let Some(d) = mat.density_kg_m3
        && (!d.is_finite() || d <= 0.0 || d > 1e6)
    {
        return Err(bad(cmd, "`material.density_kg_m3` must be finite and in (0, 1e6] kg/m^3"));
    }
    if let Some(y) = mat.yield_pa
        && (!y.is_finite() || y <= 0.0 || y > 1e14)
    {
        return Err(bad(cmd, "`material.yield_pa` must be finite and in (0, 1e14] Pa"));
    }
    Ok(())
}

fn validate_mesh(cmd: &str, mesh: &WireMeshSettings) -> Result<()> {
    if let Some(h) = mesh.target_size_m
        && (!h.is_finite() || h <= 0.0 || h > 1e3)
    {
        return Err(bad(cmd, "`mesh.target_size_m` must be finite and in (0, 1000] m"));
    }
    if mesh.max_tets == 0 || mesh.max_tets > MAX_TETS_LIMIT {
        return Err(bad(cmd, format!("`mesh.max_tets` must be in 1..={MAX_TETS_LIMIT}")));
    }
    if let Some(layers) = mesh.layers_through_thickness
        && (!layers.is_finite() || !(0.0..=MAX_THICKNESS_LAYERS).contains(&layers))
    {
        return Err(bad(cmd, format!("`mesh.layers_through_thickness` must be finite and in 0..={MAX_THICKNESS_LAYERS}")));
    }
    if mesh.local_sizes.len() > MAX_BC_OR_LOADS {
        return Err(bad(cmd, format!("at most {MAX_BC_OR_LOADS} local mesh sizes are allowed")));
    }
    for local in &mesh.local_sizes {
        validate_non_empty_text(cmd, "mesh.local_sizes.name", &local.name)?;
        validate_face_list(cmd, "mesh.local_sizes.face_names", &local.face_names)?;
        let h = local.target_size_m;
        if !h.is_finite() || h <= 0.0 || h > 1e3 {
            return Err(bad(cmd, "`mesh.local_sizes.target_size_m` must be finite and in (0, 1000] m"));
        }
    }
    Ok(())
}

fn validate_face_list(cmd: &str, field: &str, faces: &[String]) -> Result<()> {
    if faces.is_empty() || faces.len() > MAX_FACES_PER_ITEM {
        return Err(bad(cmd, format!("`{field}` must list 1..={MAX_FACES_PER_ITEM} face names")));
    }
    for f in faces {
        validate_non_empty_text(cmd, field, f)?;
    }
    Ok(())
}

fn finite_within(v: &[f64; 3], limit: f64) -> bool {
    v.iter().all(|c| c.is_finite() && c.abs() <= limit)
}

fn non_zero(v: &[f64; 3]) -> bool {
    v.iter().any(|c| *c != 0.0)
}

/// A direction: finite, bounded and not zero.
fn validate_direction(cmd: &str, field: &str, v: &[f64; 3]) -> Result<()> {
    if !finite_within(v, 1e12) || !non_zero(v) {
        return Err(bad(cmd, format!("`{field}` must be a finite, non-zero vector")));
    }
    Ok(())
}

fn validate_point(cmd: &str, field: &str, v: &[f64; 3]) -> Result<()> {
    if !finite_within(v, MAX_COORD_M) {
        return Err(bad(cmd, format!("`{field}` must be finite and within +/-{MAX_COORD_M} m")));
    }
    Ok(())
}

fn validate_constraints(cmd: &str, constraints: &[WireConstraint]) -> Result<()> {
    if constraints.len() > MAX_BC_OR_LOADS {
        return Err(bad(cmd, format!("at most {MAX_BC_OR_LOADS} constraints are allowed")));
    }
    for c in constraints {
        match c {
            WireConstraint::Fixed { name, face_names } => {
                validate_non_empty_text(cmd, "constraint.name", name)?;
                validate_face_list(cmd, "constraint.face_names", face_names)?;
            }
            WireConstraint::Displacement { name, face_names, values_m } => {
                validate_non_empty_text(cmd, "constraint.name", name)?;
                validate_face_list(cmd, "constraint.face_names", face_names)?;
                if values_m.iter().all(Option::is_none) {
                    return Err(bad(cmd, "displacement constraint must prescribe at least one axis"));
                }
                for val in values_m.iter().flatten() {
                    if !val.is_finite() || val.abs() > 1e3 {
                        return Err(bad(cmd, "displacement constraint values must be finite and within +/-1000 m"));
                    }
                }
            }
            WireConstraint::Frictionless { name, face_names } => {
                validate_non_empty_text(cmd, "constraint.name", name)?;
                validate_face_list(cmd, "constraint.face_names", face_names)?;
            }
            WireConstraint::Symmetry { name, face_names, normal } => {
                validate_non_empty_text(cmd, "constraint.name", name)?;
                validate_face_list(cmd, "constraint.face_names", face_names)?;
                if let Some(n) = normal {
                    validate_direction(cmd, "symmetry.normal", n)?;
                }
            }
            WireConstraint::Cylindrical { name, face_names, origin_m, axis, radial_m, axial_m, tangential_m } => {
                validate_non_empty_text(cmd, "constraint.name", name)?;
                validate_face_list(cmd, "constraint.face_names", face_names)?;
                if let Some(o) = origin_m {
                    validate_point(cmd, "cylindrical.origin_m", o)?;
                }
                if let Some(a) = axis {
                    validate_direction(cmd, "cylindrical.axis", a)?;
                }
                let dofs = [radial_m, axial_m, tangential_m];
                if dofs.iter().all(|d| d.is_none()) {
                    return Err(bad(cmd, "cylindrical support must hold at least one of radial, axial or tangential"));
                }
                if dofs.iter().filter_map(|d| **d).any(|v| !v.is_finite() || v.abs() > 1e3) {
                    return Err(bad(cmd, "cylindrical support values must be finite and within +/-1000 m"));
                }
            }
        }
    }
    Ok(())
}

fn validate_loads(cmd: &str, loads: &[WireLoad]) -> Result<()> {
    if loads.len() > MAX_BC_OR_LOADS {
        return Err(bad(cmd, format!("at most {MAX_BC_OR_LOADS} loads are allowed")));
    }
    for load in loads {
        match load {
            WireLoad::ForceOnFaces { name, face_names, force_n } => {
                validate_non_empty_text(cmd, "load.name", name)?;
                validate_face_list(cmd, "load.face_names", face_names)?;
                if !force_n.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
                    return Err(bad(cmd, "force load components must be finite and within +/-1e12 N"));
                }
            }
            WireLoad::Pressure { name, face_names, pressure_pa } => {
                validate_non_empty_text(cmd, "load.name", name)?;
                validate_face_list(cmd, "load.face_names", face_names)?;
                if !pressure_pa.is_finite() || pressure_pa.abs() > 1e14 {
                    return Err(bad(cmd, "pressure load must be finite and within +/-1e14 Pa"));
                }
            }
            WireLoad::Gravity { name, acceleration_m_s2 } => {
                validate_non_empty_text(cmd, "load.name", name)?;
                if !acceleration_m_s2.iter().all(|v| v.is_finite() && v.abs() <= 1e6) {
                    return Err(bad(cmd, "gravity acceleration must be finite and within +/-1e6 m/s^2"));
                }
            }
            WireLoad::RemoteLoad { name, face_names, point_m, force_n, moment_n_m } => {
                validate_non_empty_text(cmd, "load.name", name)?;
                validate_face_list(cmd, "load.face_names", face_names)?;
                if let Some(p) = point_m {
                    validate_point(cmd, "remote_load.point_m", p)?;
                }
                if !finite_within(force_n, MAX_FORCE) || !finite_within(moment_n_m, MAX_FORCE) {
                    return Err(bad(cmd, "remote load force and moment components must be finite and within +/-1e12"));
                }
                if !non_zero(force_n) && !non_zero(moment_n_m) {
                    return Err(bad(cmd, "remote load needs a non-zero force or moment"));
                }
            }
            WireLoad::BearingLoad { name, face_names, origin_m, axis, force_n } => {
                validate_non_empty_text(cmd, "load.name", name)?;
                validate_face_list(cmd, "load.face_names", face_names)?;
                if let Some(o) = origin_m {
                    validate_point(cmd, "bearing_load.origin_m", o)?;
                }
                if let Some(a) = axis {
                    validate_direction(cmd, "bearing_load.axis", a)?;
                }
                if !finite_within(force_n, MAX_FORCE) || !non_zero(force_n) {
                    return Err(bad(cmd, "bearing load force must be finite, non-zero and within +/-1e12 N"));
                }
            }
            WireLoad::Centrifugal { name, angular_velocity_rad_s, point_m, axis } => {
                validate_non_empty_text(cmd, "load.name", name)?;
                let w = *angular_velocity_rad_s;
                if !w.is_finite() || w == 0.0 || w.abs() > MAX_ANGULAR_VELOCITY {
                    return Err(bad(cmd, "centrifugal angular velocity must be finite, non-zero and within +/-1e6 rad/s"));
                }
                validate_point(cmd, "centrifugal.point_m", point_m)?;
                validate_direction(cmd, "centrifugal.axis", axis)?;
            }
        }
    }
    Ok(())
}

fn validate_limits(cmd: &str, limits: &WireLimits) -> Result<()> {
    if let Some(t) = limits.max_threads
        && (t == 0 || t > MAX_THREADS_LIMIT)
    {
        return Err(bad(cmd, format!("`limits.max_threads` must be in 1..={MAX_THREADS_LIMIT}")));
    }
    if let Some(dofs) = limits.max_dofs
        && dofs == 0
    {
        return Err(bad(cmd, "`limits.max_dofs` must be > 0"));
    }
    if let Some(entries) = limits.max_factor_entries
        && entries == 0
    {
        return Err(bad(cmd, "`limits.max_factor_entries` must be > 0"));
    }
    Ok(())
}

fn validate_analysis(cmd: &str, analysis: &WireAnalysisType) -> Result<()> {
    let (modes, min_hz, max_hz) = match analysis {
        WireAnalysisType::Static => return Ok(()),
        WireAnalysisType::Buckle { modes, shift } => return validate_buckle(cmd, *modes, *shift),
        WireAnalysisType::Modal { modes, min_hz, max_hz } => (modes, min_hz, max_hz),
    };
    if !(1..=MAX_MODAL_MODES).contains(modes) {
        return Err(bad(cmd, format!("`analysis.modes` must be in 1..={MAX_MODAL_MODES}")));
    }
    if let Some(lo) = min_hz
        && (!lo.is_finite() || *lo < 0.0)
    {
        return Err(bad(cmd, "`analysis.min_hz` must be finite and >= 0 Hz"));
    }
    if let Some(hi) = max_hz
        && (!hi.is_finite() || *hi <= 0.0)
    {
        return Err(bad(cmd, "`analysis.max_hz` must be finite and > 0 Hz"));
    }
    if let (Some(lo), Some(hi)) = (min_hz, max_hz)
        && lo >= hi
    {
        return Err(bad(cmd, "`analysis.min_hz` must be below `analysis.max_hz`"));
    }
    Ok(())
}

/// Linear buckling settings. Loads may still be empty here (a new study picks its load faces
/// later); [`check_analysis_ready`] refuses an unloaded buckling solve.
fn validate_buckle(cmd: &str, modes: u32, shift: Option<f64>) -> Result<()> {
    if !(1..=MAX_BUCKLE_MODES).contains(&modes) {
        return Err(bad(cmd, format!("`analysis.modes` must be in 1..={MAX_BUCKLE_MODES}")));
    }
    if let Some(shift) = shift
        && (!shift.is_finite() || shift.abs() > MAX_BUCKLE_SHIFT)
    {
        return Err(bad(cmd, "`analysis.shift` must be a finite load factor"));
    }
    Ok(())
}

fn validate_study(cmd: &str, study: &FeaStudy) -> Result<()> {
    validate_non_empty_text(cmd, "id", &study.id)?;
    validate_non_empty_text(cmd, "name", &study.name)?;
    validate_non_empty_text(cmd, "body", &study.body)?;
    validate_material(cmd, &study.material)?;
    validate_mesh(cmd, &study.mesh)?;
    validate_constraints(cmd, &study.constraints)?;
    validate_loads(cmd, &study.loads)?;
    validate_limits(cmd, &study.limits)?;
    validate_analysis(cmd, &study.analysis)?;
    Ok(())
}

fn slugify_id(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() { "study".to_owned() } else { trimmed.to_owned() }
}

fn run_panel(_s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimPanelParams = parse_params(PANEL_CMD, p)?;
    reply(PANEL_CMD, SimPanelResult { visible: params.visible, param_warnings: Vec::new() })
}

fn run_ping(_s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimPingParams = parse_params(PING_CMD, p)?;
    let probe = worker::probe_runtime(params.worker_bin.as_deref());
    reply(
        PING_CMD,
        SimPingResult {
            status: "ok".to_owned(),
            protocol_version: PROTOCOL_VERSION,
            worker_available: probe.worker_available,
            worker_path: probe.worker_path,
            worker_info: probe.worker_info,
            cache_dir: probe.cache_dir,
            param_warnings: Vec::new(),
        },
    )
}

fn run_study_list(s: &mut Session, p: &Value) -> Result<Value> {
    let _params: SimStudyListParams = parse_params(LIST_CMD, p)?;
    let (data, metadata_bytes) = read_workspace_data(LIST_CMD, s)?;
    reply(LIST_CMD, SimStudyListResult { version: data.version, studies: data.studies, metadata_bytes, param_warnings: Vec::new() })
}

fn run_study_create(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimStudyCreateParams = parse_params(CREATE_CMD, p)?;
    let (mut data, _) = read_workspace_data(CREATE_CMD, s)?;
    if data.studies.len() >= MAX_STUDIES {
        return Err(bad(CREATE_CMD, format!("at most {MAX_STUDIES} studies may be stored in one design")));
    }

    let id = match params.id {
        Some(explicit) => explicit.trim().to_owned(),
        None => {
            let base = slugify_id(&params.name);
            if !data.studies.iter().any(|st| st.id == base) {
                base
            } else {
                let mut suffix = 2_usize;
                loop {
                    let cand = format!("{base}-{suffix}");
                    if !data.studies.iter().any(|st| st.id == cand) {
                        break cand;
                    }
                    suffix += 1;
                }
            }
        }
    };

    if data.studies.iter().any(|st| st.id == id) {
        return Err(bad(CREATE_CMD, format!("study `{id}` already exists")));
    }

    // No material given: follow the body's CAD material, with structural steel as the fallback.
    let (material, use_cad_material) = match params.material {
        Some(m) => (m, params.use_cad_material.unwrap_or(false)),
        None => (cad_material::fallback_material(), params.use_cad_material.unwrap_or(true)),
    };
    let study = FeaStudy {
        id,
        name: params.name.trim().to_owned(),
        body: params.body.trim().to_owned(),
        material,
        mesh: params.mesh.unwrap_or_default(),
        constraints: params.constraints,
        loads: params.loads,
        limits: params.limits.unwrap_or_default(),
        use_cad_material,
        analysis: params.analysis.unwrap_or_default(),
    };
    validate_study(CREATE_CMD, &study)?;

    data.studies.push(study.clone());
    let metadata_bytes = write_workspace_data(CREATE_CMD, s, &data)?;
    reply(CREATE_CMD, SimStudyCreateResult { study, study_count: data.studies.len(), metadata_bytes, param_warnings: Vec::new() })
}

fn run_study_update(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimStudyUpdateParams = parse_params(UPDATE_CMD, p)?;
    validate_non_empty_text(UPDATE_CMD, "id", &params.id)?;
    let (mut data, _) = read_workspace_data(UPDATE_CMD, s)?;
    let idx = data.studies.iter().position(|st| st.id == params.id).ok_or_else(|| bad(UPDATE_CMD, format!("no study `{}`", params.id)))?;

    let mut updated =
        data.studies.get(idx).cloned().ok_or_else(|| EngineError::Internal(UPDATE_CMD.to_owned(), "study index out of range".into()))?;
    if let Some(name) = params.name {
        updated.name = name.trim().to_owned();
    }
    if let Some(body) = params.body {
        updated.body = body.trim().to_owned();
    }
    if let Some(material) = params.material {
        updated.material = material;
    }
    if let Some(use_cad) = params.use_cad_material {
        updated.use_cad_material = use_cad;
    }
    if let Some(mesh) = params.mesh {
        updated.mesh = mesh;
    }
    if let Some(constraints) = params.constraints {
        updated.constraints = constraints;
    }
    if let Some(loads) = params.loads {
        updated.loads = loads;
    }
    if let Some(limits) = params.limits {
        updated.limits = limits;
    }
    if let Some(analysis) = params.analysis {
        updated.analysis = analysis;
    }
    validate_study(UPDATE_CMD, &updated)?;

    if let Some(slot) = data.studies.get_mut(idx) {
        *slot = updated.clone();
    }
    let metadata_bytes = write_workspace_data(UPDATE_CMD, s, &data)?;
    reply(UPDATE_CMD, SimStudyUpdateResult { study: updated, metadata_bytes, param_warnings: Vec::new() })
}

fn run_study_delete(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimStudyDeleteParams = parse_params(DELETE_CMD, p)?;
    validate_non_empty_text(DELETE_CMD, "id", &params.id)?;
    let (mut data, _) = read_workspace_data(DELETE_CMD, s)?;
    let before = data.studies.len();
    data.studies.retain(|st| st.id != params.id);
    if data.studies.len() == before {
        return Err(bad(DELETE_CMD, format!("no study `{}`", params.id)));
    }
    let _ = write_workspace_data(DELETE_CMD, s, &data)?;
    reply(DELETE_CMD, SimStudyDeleteResult { deleted: params.id, remaining: data.studies.len(), param_warnings: Vec::new() })
}

/// A constraint's name and the faces it binds.
#[must_use]
pub fn constraint_faces(c: &WireConstraint) -> (&str, &[String]) {
    match c {
        WireConstraint::Fixed { name, face_names }
        | WireConstraint::Displacement { name, face_names, .. }
        | WireConstraint::Frictionless { name, face_names }
        | WireConstraint::Symmetry { name, face_names, .. }
        | WireConstraint::Cylindrical { name, face_names, .. } => (name, face_names),
    }
}

/// A load's name and the faces it binds (`None` for body loads: gravity, centrifugal).
#[must_use]
pub fn load_faces(load: &WireLoad) -> Option<(&str, &[String])> {
    match load {
        WireLoad::ForceOnFaces { name, face_names, .. }
        | WireLoad::Pressure { name, face_names, .. }
        | WireLoad::RemoteLoad { name, face_names, .. }
        | WireLoad::BearingLoad { name, face_names, .. } => Some((name, face_names)),
        WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. } => None,
    }
}

/// The material `study` solves with, given the CAD body's (`cad`): a CAD material that would not
/// validate falls back to the study's own.
fn resolve_material(study: &FeaStudy, cad: Option<WireMaterial>) -> WireMaterial {
    solved_material(study, cad).0
}

fn inspect_face_bindings(study: &FeaStudy, face_inferred: &BTreeMap<&str, bool>) -> (Vec<(String, String)>, Vec<String>) {
    let mut missing: Vec<(String, String)> = Vec::new();
    let mut inferred_warnings = Vec::new();
    let mut check = |owner: &str, face_name: &str| match face_inferred.get(face_name) {
        Some(&is_inferred) => {
            if is_inferred {
                inferred_warnings.push(format!("{owner}: bound to inferred face `{face_name}` (topology may shift after CAD edits)"));
            }
        }
        None => {
            if !missing.iter().any(|(_, f)| f == face_name) {
                missing.push((owner.to_owned(), face_name.to_owned()));
            }
        }
    };

    for c in &study.constraints {
        let (name, face_names) = constraint_faces(c);
        for f in face_names {
            check(name, f);
        }
    }
    for load in &study.loads {
        if let Some((name, face_names)) = load_faces(load) {
            for f in face_names {
                check(name, f);
            }
        }
    }
    for local in &study.mesh.local_sizes {
        for f in &local.face_names {
            check(&local.name, f);
        }
    }
    (missing, inferred_warnings)
}

fn check_face_bindings(study: &FeaStudy, face_inferred: &BTreeMap<&str, bool>) -> std::result::Result<Vec<String>, SolveFailure> {
    let (missing, inferred_warnings) = inspect_face_bindings(study, face_inferred);
    if let Some((owner, face_name)) = missing.first() {
        let message = format!("{owner}: referenced face `{face_name}` does not exist on body `{}` (never auto-repaired by proximity)", study.body);
        return Err(SolveFailure::from_wire(WireError {
            protocol_version: PROTOCOL_VERSION,
            code: WireErrorCode::UnknownFace,
            message,
            owner: Some(owner.clone()),
            hint: Some("Re-bind this support or load to an existing face on the updated body".into()),
            free_motions: Vec::new(),
        }));
    }
    Ok(inferred_warnings)
}

/// Read stored FEA studies from a document's `com.jtn0123.fea` metadata (defaults to empty if absent or invalid).
#[must_use]
pub fn load_studies(doc: &solidcraft_doc::Document) -> FeaDocumentData {
    doc.metadata.get(FEA_METADATA_KEY).and_then(|raw| serde_json::from_value(raw.clone()).ok()).unwrap_or_default()
}

/// Default `solidcraft-exchange` chord tolerance for FEA boundary inputs.
///
/// Stock exchange defaults to `Relative(2e-4)` (3MF display quality), which emits 16k+ tiny rim
/// facets on simple cylinders and forces unnecessary over-refinement in tetrahedral CDT. Because
/// `fea-worker` projects curved Tet10 nodes directly onto exact analytic surfaces, `Relative(2e-3)`
/// yields clean curved facets with <0.1% geometric/Lamé error and ~10x fewer DOFs.
#[must_use]
pub fn default_exchange_tolerance() -> Tolerance {
    Tolerance::Relative(2e-3)
}

/// Lightweight off-thread check verifying body existence, persistent face bindings, and sidecar cache hits.
#[must_use]
pub fn check_study_status(doc_json: &str, study: &FeaStudy, tolerance: Tolerance, worker_bin: Option<&str>, cache_dir: Option<&str>) -> CheckOutcome {
    let opts = Options::default().with_mass(true).with_bodies(vec![BodyName(study.body.clone())]).with_tolerance(tolerance);
    let snapshot = match solidcraft_exchange::snapshot(doc_json.as_bytes(), &opts) {
        Ok(s) => s,
        Err(e) => return CheckOutcome::Error(format!("exchange snapshot failed: {e}")),
    };
    let adapted = match adapt_snapshot_body(&snapshot, Some(&study.body)) {
        Ok(a) => a,
        Err(ExchangeAdaptError::BodyNotFound(_)) => return CheckOutcome::BrokenBody,
        Err(e) => return CheckOutcome::Error(format!("exchange adaptation failed: {e}")),
    };

    let face_inferred: BTreeMap<&str, bool> = adapted.geometry.faces.iter().map(|f| (f.persistent_name.as_str(), f.inferred)).collect();
    let (missing, inferred_face_warnings) = inspect_face_bindings(study, &face_inferred);
    if !missing.is_empty() {
        let missing_faces = missing.into_iter().map(|(owner, face)| format!("{owner}: {face}")).collect();
        return CheckOutcome::BrokenBc { missing_faces };
    }

    let fingerprint = worker::probe_worker_fingerprint(worker_bin).unwrap_or_default();
    let material = resolve_material(study, cad_material::snapshot_cad_material(&snapshot, &adapted));
    let staleness = compute_staleness_keys_with_material(&adapted.geometry_hash, study, &material, &fingerprint);
    if let Some((summary, surface_field)) = worker::load_cached_result(&staleness.solve_hash, cache_dir) {
        return CheckOutcome::CacheHit(Box::new(CompletedSolve {
            study_id: study.id.clone(),
            body: adapted.body_name,
            cached: true,
            staleness,
            inferred_face_warnings,
            summary,
            surface_field,
        }));
    }
    CheckOutcome::Stale { keys: staleness }
}

/// A study's geometry, face bindings, worker identity and solved-with material, read once from
/// the design so several solves (a convergence study's mesh levels) can share it.
pub(crate) struct PreparedStudy {
    pub(crate) adapted: fx_fea_exchange::AdaptedBody,
    pub(crate) inferred_face_warnings: Vec<String>,
    pub(crate) solver_fingerprint: String,
    pub(crate) material: WireMaterial,
    /// `material` is the body's CAD material (else the study's own).
    pub(crate) material_from_cad: bool,
    /// The worker's identity (`None` where no worker runs: the browser).
    pub(crate) worker_info: Option<WireWorkerInfo>,
    /// The kernel's size of the body (its bounding-box diagonal) in metres.
    pub(crate) body_size_m: f64,
}

pub(crate) fn prepare_study(
    doc_json: &str,
    study: &FeaStudy,
    tolerance: Tolerance,
    worker_bin: Option<&str>,
    cancel: Option<&CancelHandle>,
) -> std::result::Result<PreparedStudy, SolveFailure> {
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err(SolveFailure::cancelled());
    }
    let opts = Options::default().with_mass(true).with_bodies(vec![BodyName(study.body.clone())]).with_tolerance(tolerance);
    let snapshot =
        solidcraft_exchange::snapshot(doc_json.as_bytes(), &opts).map_err(|e| SolveFailure::plain(format!("exchange snapshot failed: {e}")))?;
    let adapted = adapt_snapshot_body(&snapshot, Some(&study.body)).map_err(|e| SolveFailure::plain(format!("exchange adaptation failed: {e}")))?;
    let body_size_m = snapshot.bodies.iter().find(|b| b.name.as_str() == study.body).map_or(0.0, |b| b.size.0 * fx_fea_types::MM_TO_M);

    let face_inferred: BTreeMap<&str, bool> = adapted.geometry.faces.iter().map(|f| (f.persistent_name.as_str(), f.inferred)).collect();
    let inferred_face_warnings = check_face_bindings(study, &face_inferred)?;
    let (material, material_from_cad) = solved_material(study, cad_material::snapshot_cad_material(&snapshot, &adapted));
    check_analysis_ready(study, &material)?;

    #[cfg(not(target_arch = "wasm32"))]
    let worker_info = Some(worker::require_worker_info(worker_bin)?.1);
    #[cfg(target_arch = "wasm32")]
    let worker_info: Option<WireWorkerInfo> = {
        let _ = worker_bin;
        None
    };
    let solver_fingerprint = worker_info.as_ref().map(WireWorkerInfo::cache_fingerprint).unwrap_or_default();
    Ok(PreparedStudy { adapted, inferred_face_warnings, solver_fingerprint, material, material_from_cad, worker_info, body_size_m })
}

impl PreparedStudy {
    /// The staleness keys `study` (perhaps a convergence level of it) solves under.
    pub(crate) fn staleness(&self, study: &FeaStudy) -> StalenessKeys {
        compute_staleness_keys_with_material(&self.adapted.geometry_hash, study, &self.material, &self.solver_fingerprint)
    }
}

/// The material `study` solves with given the CAD body's (`cad`), and whether it is that CAD
/// material (else the study's own override).
#[must_use]
pub fn solved_material(study: &FeaStudy, cad: Option<WireMaterial>) -> (WireMaterial, bool) {
    let cad = cad.filter(|m| validate_material("", m).is_ok());
    let from_cad = study.use_cad_material && cad.is_some();
    (cad_material::effective_material(study, cad.as_ref()), from_cad)
}

/// An invalid-input solve failure (the caller's to fix).
pub(crate) fn invalid_input(message: impl Into<String>, owner: Option<&str>, hint: &str) -> SolveFailure {
    SolveFailure::from_wire(WireError {
        protocol_version: PROTOCOL_VERSION,
        code: WireErrorCode::InvalidInput,
        message: message.into(),
        owner: owner.map(str::to_owned),
        hint: Some(hint.to_owned()),
        free_motions: Vec::new(),
    })
}

/// Analysis-specific preconditions checked before any worker runs. A modal study needs a mass
/// density but neither loads nor supports (0 supports gives a free-free study with rigid-body
/// modes); a linear buckling study needs at least one load (its preload) and a density only when
/// a gravity or centrifugal load needs mass; a static study keeps the worker's own checks.
pub fn check_analysis_ready(study: &FeaStudy, material: &WireMaterial) -> std::result::Result<(), SolveFailure> {
    if study.analysis.is_buckle() {
        if study.loads.is_empty() {
            return Err(invalid_input(BUCKLE_NEEDS_LOADS, Some(&study.name), "Add a force, pressure or other load to the study, then solve again"));
        }
        let body_load = study.loads.iter().any(|l| matches!(l, WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. }));
        if body_load && !material.density_kg_m3.is_some_and(|d| d.is_finite() && d > 0.0) {
            return Err(invalid_input(
                format!("a gravity or centrifugal load needs a positive mass density, and material `{}` has none", material.name),
                Some(&study.name),
                "Set `material.density_kg_m3` (kg/m^3) on the study or assign a CAD material with a density",
            ));
        }
        return Ok(());
    }
    if study.analysis.is_modal() && !material.density_kg_m3.is_some_and(|d| d.is_finite() && d > 0.0) {
        return Err(invalid_input(
            format!("modal analysis needs a positive mass density, and material `{}` has none", material.name),
            Some(&study.name),
            "Set `material.density_kg_m3` (kg/m^3) on the study or assign a CAD material with a density",
        ));
    }
    Ok(())
}

/// Solve `study` on already prepared geometry (its mesh settings may differ from the stored
/// study's: a convergence level).
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_prepared(
    prepared: &PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    bypass_cache: bool,
    export_volume_vtu: bool,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> std::result::Result<CompletedSolve, SolveFailure> {
    let staleness = prepared.staleness(study);
    let job = WireJob {
        protocol_version: PROTOCOL_VERSION,
        job_id: staleness.solve_hash.clone(),
        study_id: study.id.clone(),
        geometry: prepared.adapted.geometry.clone(),
        material: prepared.material.clone(),
        mesh: study.mesh.clone(),
        constraints: study.constraints.clone(),
        loads: study.loads.clone(),
        limits: study.limits.clone(),
        export_volume_vtu,
        analysis: study.analysis.clone(),
    };

    let (summary, surface_field, cached) = worker::execute_job(&job, &staleness.solve_hash, worker_bin, cache_dir, bypass_cache, cancel, progress)?;

    Ok(CompletedSolve {
        study_id: study.id.clone(),
        body: prepared.adapted.body_name.clone(),
        cached,
        staleness,
        inferred_face_warnings: prepared.inferred_face_warnings.clone(),
        summary,
        surface_field,
    })
}

/// Core study pipeline (safe to call off the window thread via [`worker::FeaSolveJob`]).
#[allow(clippy::too_many_arguments)]
pub fn run_study_pipeline(
    doc_json: &str,
    study: &FeaStudy,
    tolerance: Tolerance,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    bypass_cache: bool,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> std::result::Result<CompletedSolve, SolveFailure> {
    let prepared = prepare_study(doc_json, study, tolerance, worker_bin, cancel)?;
    solve_prepared(&prepared, study, worker_bin, cache_dir, bypass_cache, false, cancel, progress)
}

fn run_study_solve(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimSolveParams = parse_params(SOLVE_CMD, p)?;
    validate_non_empty_text(SOLVE_CMD, "study_id", &params.study_id)?;
    if params.tolerance_relative.is_some() && params.tolerance_absolute_mm.is_some() {
        return Err(bad(SOLVE_CMD, "specify at most one of `tolerance_relative` or `tolerance_absolute_mm`"));
    }
    if let Some(t) = params.max_threads
        && (t == 0 || t > MAX_THREADS_LIMIT)
    {
        return Err(bad(SOLVE_CMD, format!("`max_threads` must be in 1..={MAX_THREADS_LIMIT}")));
    }

    let (data, _) = read_workspace_data(SOLVE_CMD, s)?;
    let mut study =
        data.studies.into_iter().find(|st| st.id == params.study_id).ok_or_else(|| bad(SOLVE_CMD, format!("no study `{}`", params.study_id)))?;
    validate_study(SOLVE_CMD, &study)?;

    if let Some(t) = params.max_threads {
        study.limits.max_threads = Some(t);
    }

    let tolerance = if let Some(rel) = params.tolerance_relative {
        Tolerance::Relative(rel)
    } else if let Some(abs_mm) = params.tolerance_absolute_mm {
        Tolerance::Absolute(abs_mm)
    } else {
        default_exchange_tolerance()
    };

    let doc_json = s.doc.to_json();
    let completed =
        run_study_pipeline(&doc_json, &study, tolerance, params.worker_bin.as_deref(), params.cache_dir.as_deref(), params.bypass_cache, None, None)
            .map_err(|fail| solve_error(SOLVE_CMD, &fail))?;

    reply(
        SOLVE_CMD,
        SimSolveResult {
            study_id: completed.study_id,
            body: completed.body,
            cached: completed.cached,
            staleness: completed.staleness,
            inferred_face_warnings: completed.inferred_face_warnings,
            summary: completed.summary,
            param_warnings: Vec::new(),
        },
    )
}

/// A failed solve as a command error: a broken face binding or invalid input is the caller's to fix.
fn solve_error(cmd: &str, fail: &SolveFailure) -> EngineError {
    if fail.wire_error.as_deref().is_some_and(|e| matches!(e.code, WireErrorCode::UnknownFace | WireErrorCode::InvalidInput))
        || fail.message.contains("never auto-repaired")
    {
        bad(cmd, fail.to_string())
    } else {
        EngineError::Other(fail.to_string())
    }
}

/// A file path parameter: non-empty, at most [`MAX_PATH_LEN`] bytes, no control characters.
fn validate_path_text(cmd: &str, field: &str, path: &str) -> Result<()> {
    if path.trim().is_empty() {
        return Err(bad(cmd, format!("`{field}` must not be empty")));
    }
    if path.len() > MAX_PATH_LEN {
        return Err(bad(cmd, format!("`{field}` is longer than {MAX_PATH_LEN} bytes")));
    }
    if path.chars().any(char::is_control) {
        return Err(bad(cmd, format!("`{field}` must not contain control characters")));
    }
    Ok(())
}

/// The stored study `study_id`, validated.
fn stored_study(cmd: &str, s: &Session, study_id: &str) -> Result<FeaStudy> {
    validate_non_empty_text(cmd, "study_id", study_id)?;
    let (data, _) = read_workspace_data(cmd, s)?;
    let study = data.studies.into_iter().find(|st| st.id == study_id).ok_or_else(|| bad(cmd, format!("no study `{study_id}`")))?;
    validate_study(cmd, &study)?;
    Ok(study)
}

/// The output path: the given one, else `<cache>/exports/<study>.<ext>`.
fn output_path(cmd: &str, out_path: Option<&str>, cache_dir: Option<&str>, study_id: &str, ext: &str) -> Result<std::path::PathBuf> {
    match out_path {
        Some(p) => Ok(std::path::PathBuf::from(p)),
        None => export_vtu::default_export_path(cache_dir, study_id, ext).map_err(|e| EngineError::Other(format!("{cmd}: {e}"))),
    }
}

fn run_study_converge(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimConvergeParams = parse_params(CONVERGE_CMD, p)?;
    if let Some(face) = &params.face_name {
        validate_non_empty_text(CONVERGE_CMD, "face_name", face)?;
    }
    if let Some(point) = &params.probe_point_m {
        validate_point(CONVERGE_CMD, "probe_point_m", point)?;
    }
    let study = stored_study(CONVERGE_CMD, s, &params.study_id)?;
    if let Some(refusal) = converge_refusal(&study.analysis) {
        return Err(bad(CONVERGE_CMD, refusal));
    }
    let doc_json = s.doc.to_json();
    let (report, fine) = converge::run_convergence_study(
        &doc_json,
        &study,
        default_exchange_tolerance(),
        params.worker_bin.as_deref(),
        params.cache_dir.as_deref(),
        params.face_name.as_deref().map(str::trim),
        params.probe_point_m,
        None,
        None,
    )
    .map_err(|fail| solve_error(CONVERGE_CMD, &fail))?;
    reply(
        CONVERGE_CMD,
        SimConvergeResult {
            study_id: fine.study_id,
            body: fine.body,
            report,
            fine_summary: fine.summary,
            staleness: fine.staleness,
            param_warnings: Vec::new(),
        },
    )
}

fn run_export_vtu(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimExportVtuParams = parse_params(EXPORT_VTU_CMD, p)?;
    if let Some(out) = &params.out_path {
        validate_path_text(EXPORT_VTU_CMD, "out_path", out)?;
    }
    let study = stored_study(EXPORT_VTU_CMD, s, &params.study_id)?;
    let cache_dir = params.cache_dir.as_deref();
    let path = output_path(EXPORT_VTU_CMD, params.out_path.as_deref(), cache_dir, &study.id, "vtu")?;
    let doc_json = s.doc.to_json();
    let export = export_vtu::export_study_vtu(
        &doc_json,
        &study,
        default_exchange_tolerance(),
        params.worker_bin.as_deref(),
        cache_dir,
        Some(&path),
        params.volumetric,
        None,
        None,
    )
    .map_err(|fail| solve_error(EXPORT_VTU_CMD, &fail))?;
    reply(
        EXPORT_VTU_CMD,
        SimExportVtuResult {
            path: export.path.to_string_lossy().into_owned(),
            bytes: export.bytes,
            volumetric: export.volumetric,
            solve_hash: export.solve_hash,
            param_warnings: Vec::new(),
        },
    )
}

/// Read a PNG screenshot to embed: at most [`report_html::MAX_SCREENSHOT_BYTES`], PNG signature.
fn read_screenshot(cmd: &str, path: &str) -> Result<Vec<u8>> {
    let len = std::fs::metadata(path).map_err(|e| bad(cmd, format!("`screenshot_path` `{path}`: {e}")))?.len();
    if usize::try_from(len).map_or(true, |n| n > report_html::MAX_SCREENSHOT_BYTES) {
        return Err(bad(cmd, format!("`screenshot_path` is larger than {} bytes", report_html::MAX_SCREENSHOT_BYTES)));
    }
    let bytes = std::fs::read(path).map_err(|e| bad(cmd, format!("`screenshot_path` `{path}`: {e}")))?;
    if !bytes.starts_with(&report_html::PNG_MAGIC) || bytes.len() > report_html::MAX_SCREENSHOT_BYTES {
        return Err(bad(cmd, "`screenshot_path` is not a PNG image"));
    }
    Ok(bytes)
}

fn run_report_html(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimReportHtmlParams = parse_params(REPORT_HTML_CMD, p)?;
    if let Some(out) = &params.out_path {
        validate_path_text(REPORT_HTML_CMD, "out_path", out)?;
    }
    if let Some(shot) = &params.screenshot_path {
        validate_path_text(REPORT_HTML_CMD, "screenshot_path", shot)?;
    }
    let study = stored_study(REPORT_HTML_CMD, s, &params.study_id)?;
    if params.include_convergence
        && let Some(refusal) = converge_refusal(&study.analysis)
    {
        return Err(bad(REPORT_HTML_CMD, format!("`include_convergence`: {refusal}")));
    }
    let screenshot = params.screenshot_path.as_deref().map(|path| read_screenshot(REPORT_HTML_CMD, path)).transpose()?;
    let (worker_bin, cache_dir) = (params.worker_bin.as_deref(), params.cache_dir.as_deref());
    let path = output_path(REPORT_HTML_CMD, params.out_path.as_deref(), cache_dir, &study.id, "html")?;

    let doc_json = s.doc.to_json();
    let failed = |fail: SolveFailure| solve_error(REPORT_HTML_CMD, &fail);
    let prepared = prepare_study(&doc_json, &study, default_exchange_tolerance(), worker_bin, None).map_err(failed)?;
    let (completed, convergence) = if params.include_convergence {
        let (report, fine) = converge::converge_prepared(&prepared, &study, worker_bin, cache_dir, None, None, None, None).map_err(failed)?;
        (fine, Some(report))
    } else {
        (solve_prepared(&prepared, &study, worker_bin, cache_dir, false, false, None, None).map_err(failed)?, None)
    };
    let input = report_html::HtmlReportInput {
        solidcraft_version: SOLIDCRAFT_VERSION,
        worker_info: prepared.worker_info.as_ref(),
        study: &study,
        material: &prepared.material,
        material_from_cad: prepared.material_from_cad,
        completed: &completed,
        convergence: convergence.as_ref(),
        screenshot_png: screenshot.as_deref(),
    };
    let safety_factor_withheld = report_html::safety_factor_withheld(&input);
    let bytes = report_html::write_html_report(&input, &path).map_err(|e| EngineError::Other(format!("{REPORT_HTML_CMD}: {e}")))?;
    reply(
        REPORT_HTML_CMD,
        SimReportHtmlResult {
            path: path.to_string_lossy().into_owned(),
            bytes,
            solve_hash: completed.staleness.solve_hash,
            safety_factor_withheld,
            param_warnings: Vec::new(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use solidcraft_engine::schema::ParamCheck;

    fn bar_session() -> Session {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"})).unwrap();
        s
    }

    fn studies(s: &Session) -> Vec<FeaStudy> {
        load_studies(&s.doc).studies
    }

    fn temp_cache(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!("fx-engine-fea-unit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    const BASE_BC: &str = r#"[{"kind":"fixed","name":"Clamp","face_names":["F1:-x"]}]"#;

    #[test]
    fn create_without_material_follows_cad_and_explicit_material_keeps_override() {
        let mut s = bar_session();
        let created = s.execute("sim.study.create", &json!({"name": "Follow CAD", "body": "Bar"})).unwrap();
        assert_eq!(created["study"]["use_cad_material"], true);
        assert_eq!(created["study"]["material"]["young_pa"], 200e9);

        s.execute("sim.study.create", &json!({"name": "Override", "body": "Bar", "material": {"name": "Soft", "young_pa": 1e9, "poisson": 0.3}}))
            .unwrap();
        s.execute(
            "sim.study.create",
            &json!({"name": "Both", "body": "Bar", "use_cad_material": true, "material": {"name": "Soft", "young_pa": 1e9, "poisson": 0.3}}),
        )
        .unwrap();
        let all = studies(&s);
        assert_eq!(all.iter().map(|st| st.use_cad_material).collect::<Vec<_>>(), [true, false, true]);

        // Update toggles the flag only.
        s.execute("sim.study.update", &json!({"id": "override", "use_cad_material": true})).unwrap();
        let st = studies(&s).into_iter().find(|st| st.id == "override").unwrap();
        assert!(st.use_cad_material);
        assert_eq!(st.material.young_pa, 1e9);
    }

    #[test]
    fn cad_material_for_body_reads_builtin_and_card_materials() {
        let mut s = bar_session();
        assert_eq!(cad_material::cad_material_info(&s.doc, "Bar"), cad_material::CadMaterialInfo::default());
        assert!(cad_material::cad_material_for_body(&s, "Bar").is_none());

        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        let alu = cad_material::cad_material_for_body(&s, "Bar").unwrap();
        assert_eq!(alu.name, "Aluminum");
        assert_eq!(alu.young_pa, 68.9e9);
        assert!((alu.density_kg_m3.unwrap() - 2700.0).abs() < 1e-6);

        let card = json!({"schema_version":1,"designation":"Synthetic","family":"other",
            "sources":[{"id":"test","title":"Original synthetic fixture","kind":"illustrative"}],
            "properties":[{"source_id":"test","data":{"kind":"elasticity","model":{"symmetry":"isotropic","young_modulus_pa":12e9,"poisson_ratio":0.25}}}]});
        s.execute("material.create", &json!({"name": "Fixture", "density_g_cm3": 1.5, "physical_card": card})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Fixture"})).unwrap();
        let fixture = cad_material::cad_material_for_body(&s, "Bar").unwrap();
        assert_eq!((fixture.name.as_str(), fixture.young_pa, fixture.poisson), ("Fixture", 12e9, 0.25));
        assert!((fixture.density_kg_m3.unwrap() - 1500.0).abs() < 1e-6);

        // A design material with no elastic data is named but has nothing to solve with.
        s.execute("material.create", &json!({"name": "Mystery", "density_g_cm3": 2.0})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Mystery"})).unwrap();
        let info = cad_material::cad_material_info(&s.doc, "Bar");
        assert_eq!(info.assigned.as_deref(), Some("Mystery"));
        assert!(info.material.is_none());
        assert!(cad_material::cad_material_info(&s.doc, "NoSuchBody").assigned.is_none());
    }

    #[test]
    fn effective_material_follows_cad_only_when_asked_and_rehashes_on_reassignment() {
        let mut s = bar_session();
        s.execute(
            "sim.study.create",
            &json!({"id": "cad", "name": "Cad", "body": "Bar", "constraints": serde_json::from_str::<Value>(BASE_BC).unwrap()}),
        )
        .unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "own", "name": "Own", "body": "Bar", "material": cad_material::fallback_material(),
                    "constraints": serde_json::from_str::<Value>(BASE_BC).unwrap()}),
        )
        .unwrap();
        let cad_study = studies(&s).into_iter().find(|st| st.id == "cad").unwrap();
        let own_study = studies(&s).into_iter().find(|st| st.id == "own").unwrap();
        let alu = cad_material::builtin_elastic_material("aluminum", Some(2700.0)).unwrap();
        assert_eq!(cad_material::effective_material(&cad_study, Some(&alu)), alu);
        assert_eq!(cad_material::effective_material(&own_study, Some(&alu)), own_study.material);
        assert_eq!(cad_material::effective_material(&cad_study, None), cad_study.material);

        let cache = temp_cache("cad-material");
        let keys = |s: &Session, st: &FeaStudy| match check_study_status(&s.doc.to_json(), st, Tolerance::default(), None, Some(&cache)) {
            CheckOutcome::Stale { keys } => keys,
            other => panic!("expected a stale check, got {other:?}"),
        };
        let cad_before = keys(&s, &cad_study);
        let own_before = keys(&s, &own_study);
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        let cad_after = keys(&s, &cad_study);
        let own_after = keys(&s, &own_study);
        assert_eq!(cad_before.mesh_hash, cad_after.mesh_hash);
        assert_ne!(cad_before.stiffness_hash, cad_after.stiffness_hash, "reassigning the CAD material re-solves a study that follows it");
        assert_ne!(cad_before.solve_hash, cad_after.solve_hash);
        assert_eq!(own_before, own_after, "an override study ignores the CAD material");
        // Unassigned, the CAD study solves with its fallback: same keys as the override study.
        assert_eq!(cad_before.stiffness_hash, own_before.stiffness_hash);
    }

    #[test]
    fn phase_2c_setup_validates_and_refuses_hostile_input() {
        let mut s = bar_session();
        let good = json!({
            "id": "full", "name": "Full", "body": "Bar",
            "mesh": {"max_tets": 1000, "layers_through_thickness": 2.0,
                     "local_sizes": [{"name": "Fine", "face_names": ["F1:+x"], "target_size_m": 0.001}]},
            "constraints": [
                {"kind": "frictionless", "name": "Slide", "face_names": ["F1:-y"]},
                {"kind": "symmetry", "name": "Sym", "face_names": ["F1:-z"]},
                {"kind": "symmetry", "name": "SymN", "face_names": ["F1:-z"], "normal": [0, 0, 1]},
                {"kind": "cylindrical", "name": "Pin", "face_names": ["F1:-x"], "radial_m": 0.0, "tangential_m": 0.0}
            ],
            "loads": [
                {"kind": "remote_load", "name": "Lever", "face_names": ["F1:+x"], "point_m": [0.2, 0, 0], "moment_n_m": [0, 0, 5]},
                {"kind": "bearing_load", "name": "Bore", "face_names": ["F1:+y"], "force_n": [0, -100, 0]},
                {"kind": "centrifugal", "name": "Spin", "angular_velocity_rad_s": 100.0, "point_m": [0, 0, 0], "axis": [0, 0, 1]}
            ]
        });
        s.execute("sim.study.create", &good).unwrap();
        let st = studies(&s).into_iter().next().unwrap();
        assert_eq!(st.constraints.len(), 4);
        assert_eq!(st.loads.len(), 3);
        assert_eq!(st.mesh.local_sizes.len(), 1);

        // Every bound face is checked (local sizes included); missing ones are reported by owner.
        let face_inferred: BTreeMap<&str, bool> = [("F1:-y", false), ("F1:-z", false), ("F1:-x", true), ("F1:+x", false)].into_iter().collect();
        let (missing, inferred) = inspect_face_bindings(&st, &face_inferred);
        assert_eq!(missing, vec![("Bore".to_owned(), "F1:+y".to_owned())]);
        assert_eq!(inferred.len(), 1, "{inferred:?}");

        let hostile_updates = [
            json!({"constraints": [{"kind": "frictionless", "name": "X", "face_names": []}]}),
            json!({"constraints": [{"kind": "frictionless", "name": " ", "face_names": ["F1:-y"]}]}),
            json!({"constraints": [{"kind": "symmetry", "name": "S", "face_names": ["F1:-z"], "normal": [0, 0, 0]}]}),
            json!({"constraints": [{"kind": "symmetry", "name": "S", "face_names": ["F1:-z"], "normal": [1e300, 1e300, 0]}]}),
            json!({"constraints": [{"kind": "cylindrical", "name": "C", "face_names": ["F1:-x"]}]}),
            json!({"constraints": [{"kind": "cylindrical", "name": "C", "face_names": ["F1:-x"], "radial_m": 1e9}]}),
            json!({"constraints": [{"kind": "cylindrical", "name": "C", "face_names": ["F1:-x"], "radial_m": 0.0, "axis": [0, 0, 0]}]}),
            json!({"constraints": [{"kind": "cylindrical", "name": "C", "face_names": ["F1:-x"], "radial_m": 0.0, "origin_m": [1e9, 0, 0]}]}),
            json!({"loads": [{"kind": "remote_load", "name": "R", "face_names": ["F1:+x"]}]}),
            json!({"loads": [{"kind": "remote_load", "name": "R", "face_names": ["F1:+x"], "force_n": [1e13, 0, 0]}]}),
            json!({"loads": [{"kind": "remote_load", "name": "R", "face_names": ["F1:+x"], "force_n": [1, 0, 0], "point_m": [0, 1e7, 0]}]}),
            json!({"loads": [{"kind": "remote_load", "name": "R", "face_names": [], "force_n": [1, 0, 0]}]}),
            json!({"loads": [{"kind": "bearing_load", "name": "B", "face_names": ["F1:+y"], "force_n": [0, 0, 0]}]}),
            json!({"loads": [{"kind": "bearing_load", "name": "B", "face_names": ["F1:+y"], "force_n": [0, 1, 0], "axis": [0, 0, 0]}]}),
            json!({"loads": [{"kind": "centrifugal", "name": "W", "angular_velocity_rad_s": 0.0, "point_m": [0, 0, 0], "axis": [0, 0, 1]}]}),
            json!({"loads": [{"kind": "centrifugal", "name": "W", "angular_velocity_rad_s": 1e7, "point_m": [0, 0, 0], "axis": [0, 0, 1]}]}),
            json!({"loads": [{"kind": "centrifugal", "name": "W", "angular_velocity_rad_s": 10.0, "point_m": [0, 0, 0], "axis": [0, 0, 0]}]}),
            json!({"loads": [{"kind": "centrifugal", "name": "W", "angular_velocity_rad_s": 10.0, "axis": [0, 0, 1]}]}),
            json!({"mesh": {"layers_through_thickness": -1.0}}),
            json!({"mesh": {"layers_through_thickness": 1e9}}),
            json!({"mesh": {"local_sizes": [{"name": "L", "face_names": ["F1:+x"], "target_size_m": 0.0}]}}),
            json!({"mesh": {"local_sizes": [{"name": "L", "face_names": ["F1:+x"], "target_size_m": -0.001}]}}),
            json!({"mesh": {"local_sizes": [{"name": "L", "face_names": [], "target_size_m": 0.001}]}}),
            json!({"use_cad_material": "yes"}),
        ];
        for patch in hostile_updates {
            let mut params = patch.clone();
            params["id"] = json!("full");
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {patch}");
        }
        assert_eq!(studies(&s).into_iter().next().unwrap(), st, "refused updates leave the study unchanged");
    }

    const NO_WORKER: &str = "/nonexistent/fx-fea-unit/fea-worker";

    #[test]
    fn modal_studies_create_update_switch_and_refuse_hostile_settings() {
        let mut s = bar_session();
        let created = s
            .execute("sim.study.create", &json!({"id": "modes", "name": "Modes", "body": "Bar", "analysis": {"kind": "modal", "modes": 8}}))
            .unwrap();
        assert_eq!(created["study"]["analysis"], json!({"kind": "modal", "modes": 8}));
        let st = studies(&s).into_iter().next().unwrap();
        assert_eq!(st.analysis, WireAnalysisType::Modal { modes: 8, min_hz: None, max_hz: None });
        assert!(st.constraints.is_empty() && st.loads.is_empty(), "a modal study needs neither supports nor loads");

        // Static studies stay as before: no `analysis` key stored.
        s.execute("sim.study.create", &json!({"id": "stat", "name": "Stat", "body": "Bar"})).unwrap();
        let listed = s.execute("sim.study.list", &json!({})).unwrap();
        assert!(listed["studies"][1].get("analysis").is_none(), "{listed}");

        s.execute("sim.study.update", &json!({"id": "modes", "analysis": {"kind": "modal", "modes": 12, "min_hz": 10.0, "max_hz": 900.0}})).unwrap();
        let st = studies(&s).into_iter().find(|st| st.id == "modes").unwrap();
        assert_eq!(st.analysis, WireAnalysisType::Modal { modes: 12, min_hz: Some(10.0), max_hz: Some(900.0) });
        s.execute("sim.study.update", &json!({"id": "stat", "analysis": {"kind": "modal"}})).unwrap();
        let st = studies(&s).into_iter().find(|st| st.id == "stat").unwrap();
        assert_eq!(st.analysis, WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None }, "modes default to 6");
        s.execute("sim.study.update", &json!({"id": "stat", "analysis": {"kind": "static"}})).unwrap();
        assert!(studies(&s).into_iter().find(|st| st.id == "stat").unwrap().analysis.is_static());

        let before = studies(&s);
        for analysis in [
            json!({"kind": "modal", "modes": 0}),
            json!({"kind": "modal", "modes": 65}),
            json!({"kind": "modal", "modes": -1}),
            json!({"kind": "modal", "min_hz": -1.0}),
            json!({"kind": "modal", "max_hz": 0.0}),
            json!({"kind": "modal", "max_hz": -5.0}),
            json!({"kind": "modal", "min_hz": 100.0, "max_hz": 100.0}),
            json!({"kind": "modal", "min_hz": 200.0, "max_hz": 100.0}),
            json!({"kind": "modal", "min_hz": "fast"}),
            json!({"kind": "buckling"}),
            json!("modal"),
        ] {
            assert!(s.execute("sim.study.update", &json!({"id": "modes", "analysis": analysis})).is_err(), "accepted hostile {analysis}");
            assert!(
                s.execute("sim.study.create", &json!({"name": "H", "body": "Bar", "analysis": analysis})).is_err(),
                "created with hostile {analysis}"
            );
        }
        assert_eq!(studies(&s), before, "refused updates leave the studies unchanged");
        assert!(s.execute("sim.study.update", &json!({"id": "modes", "analysis": {"kind": "modal", "modes": 64}})).is_ok());
    }

    #[test]
    fn modal_solve_needs_density_but_no_supports_or_loads() {
        let mut s = bar_session();
        let no_density = json!({"name": "Plastic", "young_pa": 2e9, "poisson": 0.35});
        s.execute("sim.study.create", &json!({"id": "dry", "name": "Dry", "body": "Bar", "material": no_density, "analysis": {"kind": "modal"}}))
            .unwrap();
        let err = s.execute("sim.solve", &json!({"study_id": "dry", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("density"), "{err}");
        let st = studies(&s).into_iter().next().unwrap();
        let fail = check_analysis_ready(&st, &st.material).unwrap_err();
        assert_eq!(fail.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::InvalidInput));
        // The same material is fine for a static study (density is only needed for mass).
        let mut stat = st.clone();
        stat.analysis = WireAnalysisType::Static;
        assert!(check_analysis_ready(&stat, &stat.material).is_ok());

        // With a density, 0 supports and 0 loads pass every check before the worker runs.
        s.execute("sim.study.create", &json!({"id": "free", "name": "Free", "body": "Bar", "analysis": {"kind": "modal"}})).unwrap();
        let free = studies(&s).into_iter().find(|st| st.id == "free").unwrap();
        assert!(free.constraints.is_empty() && free.loads.is_empty());
        assert!(check_analysis_ready(&free, &free.material).is_ok());
        let err = s.execute("sim.solve", &json!({"study_id": "free", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(!err.contains("density") && !err.contains("support") && !err.contains("load"), "only the missing worker remains: {err}");

        // Supports a modal study does have are still checked against the body.
        s.execute("sim.study.update", &json!({"id": "free", "constraints": [{"kind": "fixed", "name": "Ghost", "face_names": ["F9:nowhere"]}]}))
            .unwrap();
        let err = s.execute("sim.solve", &json!({"study_id": "free", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("F9:nowhere"), "{err}");
    }

    #[test]
    fn convergence_refuses_modal_studies() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "m", "name": "M", "body": "Bar", "analysis": {"kind": "modal"}})).unwrap();
        let err = s.execute("sim.converge", &json!({"study_id": "m", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(CONVERGE_MODAL_REFUSAL), "{err}");
        let err =
            s.execute("sim.report.html", &json!({"study_id": "m", "include_convergence": true, "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(CONVERGE_MODAL_REFUSAL), "{err}");
    }

    #[test]
    fn buckling_studies_create_without_loads_update_and_refuse_hostile_settings() {
        let mut s = bar_session();
        let created = s.execute("sim.study.create", &json!({"id": "bk", "name": "Buckle", "body": "Bar", "analysis": {"kind": "buckle"}})).unwrap();
        assert_eq!(created["study"]["analysis"], json!({"kind": "buckle", "modes": 4}), "modes default to 4, no shift stored");
        let st = studies(&s).into_iter().next().unwrap();
        assert_eq!(st.analysis, WireAnalysisType::Buckle { modes: 4, shift: None });
        assert!(st.loads.is_empty(), "a new buckling study may be created before its loads are picked");

        s.execute("sim.study.update", &json!({"id": "bk", "analysis": {"kind": "buckle", "modes": 10, "shift": 1.5}})).unwrap();
        let st = studies(&s).into_iter().next().unwrap();
        assert_eq!(st.analysis, WireAnalysisType::Buckle { modes: 10, shift: Some(1.5) });
        // Switch static <-> buckling <-> modal.
        s.execute("sim.study.update", &json!({"id": "bk", "analysis": {"kind": "static"}})).unwrap();
        assert!(studies(&s)[0].analysis.is_static());
        s.execute("sim.study.update", &json!({"id": "bk", "analysis": {"kind": "modal"}})).unwrap();
        assert!(studies(&s)[0].analysis.is_modal());
        s.execute("sim.study.update", &json!({"id": "bk", "analysis": {"kind": "buckle", "modes": 64, "shift": -2.0}})).unwrap();
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::Buckle { modes: 64, shift: Some(-2.0) });

        let before = studies(&s);
        for analysis in [
            json!({"kind": "buckle", "modes": 0}),
            json!({"kind": "buckle", "modes": 65}),
            json!({"kind": "buckle", "modes": -3}),
            json!({"kind": "buckle", "modes": 1.5}),
            json!({"kind": "buckle", "shift": 1e300}),
            json!({"kind": "buckle", "shift": "high"}),
            json!({"kind": "buckle", "shift": [1.0]}),
            json!({"kind": "buckling"}),
        ] {
            assert!(s.execute("sim.study.update", &json!({"id": "bk", "analysis": analysis})).is_err(), "accepted hostile {analysis}");
            assert!(
                s.execute("sim.study.create", &json!({"name": "H", "body": "Bar", "analysis": analysis})).is_err(),
                "created with hostile {analysis}"
            );
        }
        assert_eq!(studies(&s), before, "refused updates leave the studies unchanged");
    }

    #[test]
    fn buckling_solve_needs_loads_and_density_only_for_body_loads() {
        let mut s = bar_session();
        let no_density = json!({"name": "Plastic", "young_pa": 2e9, "poisson": 0.35});
        s.execute(
            "sim.study.create",
            &json!({"id": "bk", "name": "Column", "body": "Bar", "material": no_density, "analysis": {"kind": "buckle"},
            "constraints": [{"kind": "fixed", "name": "Base", "face_names": ["F1:-x"]}]}),
        )
        .unwrap();
        let err = s.execute("sim.solve", &json!({"study_id": "bk", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(BUCKLE_NEEDS_LOADS), "{err}");
        let st = studies(&s).into_iter().next().unwrap();
        let fail = check_analysis_ready(&st, &st.material).unwrap_err();
        assert_eq!(fail.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::InvalidInput));

        // A surface load passes without a density: only the missing worker remains.
        s.execute(
            "sim.study.update",
            &json!({"id": "bk", "loads": [{"kind": "force_on_faces", "name": "Press", "face_names": ["F1:+x"], "force_n": [-1000.0, 0.0, 0.0]}]}),
        )
        .unwrap();
        let st = studies(&s).into_iter().next().unwrap();
        assert!(check_analysis_ready(&st, &st.material).is_ok(), "no density needed without gravity or spin");
        let err = s.execute("sim.solve", &json!({"study_id": "bk", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(!err.contains("density") && !err.contains(BUCKLE_NEEDS_LOADS), "only the missing worker remains: {err}");

        // Gravity or spin needs a density.
        for body_load in [
            json!({"kind": "gravity", "name": "G", "acceleration_m_s2": [0.0, 0.0, -9.81]}),
            json!({"kind": "centrifugal", "name": "Spin", "angular_velocity_rad_s": 100.0, "point_m": [0, 0, 0], "axis": [0, 0, 1]}),
        ] {
            s.execute("sim.study.update", &json!({"id": "bk", "loads": [body_load]})).unwrap();
            let st = studies(&s).into_iter().next().unwrap();
            let fail = check_analysis_ready(&st, &st.material).unwrap_err();
            assert!(fail.message.contains("density"), "{}", fail.message);
            let mut dense = st.clone();
            dense.material.density_kg_m3 = Some(1200.0);
            assert!(check_analysis_ready(&dense, &dense.material).is_ok());
        }
    }

    #[test]
    fn convergence_and_convergence_reports_refuse_buckling_studies() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "b", "name": "B", "body": "Bar", "analysis": {"kind": "buckle"}})).unwrap();
        let err = s.execute("sim.converge", &json!({"study_id": "b", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(CONVERGE_BUCKLE_REFUSAL), "{err}");
        let err =
            s.execute("sim.report.html", &json!({"study_id": "b", "include_convergence": true, "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(CONVERGE_BUCKLE_REFUSAL), "{err}");
        assert_eq!(converge_refusal(&WireAnalysisType::Static), None);
        assert_eq!(converge_refusal(&WireAnalysisType::Buckle { modes: 4, shift: None }), Some(CONVERGE_BUCKLE_REFUSAL));
        assert_eq!(converge_refusal(&WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None }), Some(CONVERGE_MODAL_REFUSAL));
    }
}
