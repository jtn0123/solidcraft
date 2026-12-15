//! SolidCraft FEA simulation command family (`sim.*`).
//!
//! Study definitions are persisted in undoable reverse-DNS `document.metadata["com.jtn0123.fea"]`
//! (evaluating zero geometry on edit), while meshing and solving run out-of-process via `fea-worker`
//! fed from a `solidcraft-exchange` snapshot converted once to canonical SI units.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod schema;
pub mod worker;

use std::collections::BTreeMap;

use fx_fea_exchange::{ExchangeAdaptError, adapt_snapshot_body};
use fx_fea_types::{
    FEA_METADATA_KEY, FeaDocumentData, FeaStudy, MAX_BC_OR_LOADS, MAX_FACES_PER_ITEM, MAX_METADATA_BYTES, MAX_STUDIES, PROTOCOL_VERSION,
    WireConstraint, WireError, WireErrorCode, WireJob, WireLimits, WireLoad, WireMaterial, WireMeshSettings, compute_staleness_keys,
};
use serde_json::Value;
use solidcraft_doc::metadata::Owner;
use solidcraft_engine::cmd::CommandSpec;
use solidcraft_engine::params::bad;
use solidcraft_engine::schema::{TypedContract, output_schema_for};
use solidcraft_engine::{EngineError, Result, Session};
use solidcraft_exchange::{BodyName, Options, Tolerance};

use crate::schema::{
    SimPanelParams, SimPanelResult, SimPingParams, SimPingResult, SimSolveParams, SimSolveResult, SimStudyCreateParams, SimStudyCreateResult,
    SimStudyDeleteParams, SimStudyDeleteResult, SimStudyListParams, SimStudyListResult, SimStudyUpdateParams, SimStudyUpdateResult,
};
use crate::worker::{CancelHandle, CheckOutcome, CompletedSolve, ProgressSlot, SolveFailure};

const PANEL_CMD: &str = "sim.panel";
const PING_CMD: &str = "sim.ping";
const LIST_CMD: &str = "sim.study.list";
const CREATE_CMD: &str = "sim.study.create";
const UPDATE_CMD: &str = "sim.study.update";
const DELETE_CMD: &str = "sim.study.delete";
const SOLVE_CMD: &str = "sim.solve";

const PANEL_CONTRACT: TypedContract<SimPanelParams> = TypedContract::new();
const PING_CONTRACT: TypedContract<SimPingParams> = TypedContract::new();
const LIST_CONTRACT: TypedContract<SimStudyListParams> = TypedContract::new();
const CREATE_CONTRACT: TypedContract<SimStudyCreateParams> = TypedContract::new();
const UPDATE_CONTRACT: TypedContract<SimStudyUpdateParams> = TypedContract::new();
const DELETE_CONTRACT: TypedContract<SimStudyDeleteParams> = TypedContract::new();
const SOLVE_CONTRACT: TypedContract<SimSolveParams> = TypedContract::new();

const MAX_NAME_LEN: usize = 128;
const MAX_TETS_LIMIT: usize = 5_000_000;
const MAX_THREADS_LIMIT: usize = 256;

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
        .params("id?, name, body, material, mesh?, constraints?, loads?, limits? -> study, study_count, metadata_bytes"),
    CommandSpec::new(UPDATE_CMD, "Update Simulation Study", solidcraft_engine::checked!("sim.study.update", run_study_update))
        .icon("settings")
        .doc_only()
        .contract(&UPDATE_CONTRACT)
        .output(output_schema_for::<SimStudyUpdateResult>)
        .params("id, name?, body?, material?, mesh?, constraints?, loads?, limits? -> study, metadata_bytes"),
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

fn validate_study(cmd: &str, study: &FeaStudy) -> Result<()> {
    validate_non_empty_text(cmd, "id", &study.id)?;
    validate_non_empty_text(cmd, "name", &study.name)?;
    validate_non_empty_text(cmd, "body", &study.body)?;
    validate_material(cmd, &study.material)?;
    validate_mesh(cmd, &study.mesh)?;
    validate_constraints(cmd, &study.constraints)?;
    validate_loads(cmd, &study.loads)?;
    validate_limits(cmd, &study.limits)?;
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

    let study = FeaStudy {
        id,
        name: params.name.trim().to_owned(),
        body: params.body.trim().to_owned(),
        material: params.material,
        mesh: params.mesh.unwrap_or_default(),
        constraints: params.constraints,
        loads: params.loads,
        limits: params.limits.unwrap_or_default(),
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
        match c {
            WireConstraint::Fixed { name, face_names } | WireConstraint::Displacement { name, face_names, .. } => {
                for f in face_names {
                    check(name, f);
                }
            }
        }
    }
    for load in &study.loads {
        match load {
            WireLoad::ForceOnFaces { name, face_names, .. } | WireLoad::Pressure { name, face_names, .. } => {
                for f in face_names {
                    check(name, f);
                }
            }
            WireLoad::Gravity { .. } => {}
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

/// Lightweight off-thread check verifying body existence, persistent face bindings, and sidecar cache hits.
#[must_use]
pub fn check_study_status(
    doc_json: &str,
    study: &FeaStudy,
    tolerance: Tolerance,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
) -> CheckOutcome {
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
    let staleness = compute_staleness_keys(&adapted.geometry_hash, study, &fingerprint);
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
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err(SolveFailure::cancelled());
    }
    let opts = Options::default().with_mass(true).with_bodies(vec![BodyName(study.body.clone())]).with_tolerance(tolerance);
    let snapshot =
        solidcraft_exchange::snapshot(doc_json.as_bytes(), &opts).map_err(|e| SolveFailure::plain(format!("exchange snapshot failed: {e}")))?;
    let adapted =
        adapt_snapshot_body(&snapshot, Some(&study.body)).map_err(|e| SolveFailure::plain(format!("exchange adaptation failed: {e}")))?;

    let face_inferred: BTreeMap<&str, bool> = adapted.geometry.faces.iter().map(|f| (f.persistent_name.as_str(), f.inferred)).collect();
    let inferred_face_warnings = check_face_bindings(study, &face_inferred)?;

    #[cfg(not(target_arch = "wasm32"))]
    let solver_fingerprint = {
        let (_bin, info) = worker::require_worker_info(worker_bin)?;
        info.cache_fingerprint()
    };
    #[cfg(target_arch = "wasm32")]
    let solver_fingerprint = String::new();

    let staleness = compute_staleness_keys(&adapted.geometry_hash, study, &solver_fingerprint);
    let job = WireJob {
        protocol_version: PROTOCOL_VERSION,
        job_id: staleness.solve_hash.clone(),
        study_id: study.id.clone(),
        geometry: adapted.geometry,
        material: study.material.clone(),
        mesh: study.mesh.clone(),
        constraints: study.constraints.clone(),
        loads: study.loads.clone(),
        limits: study.limits.clone(),
    };

    let (summary, surface_field, cached) =
        worker::execute_job(&job, &staleness.solve_hash, worker_bin, cache_dir, bypass_cache, cancel, progress)?;

    Ok(CompletedSolve { study_id: study.id.clone(), body: adapted.body_name, cached, staleness, inferred_face_warnings, summary, surface_field })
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
        Tolerance::default()
    };

    let doc_json = s.doc.to_json();
    let completed = run_study_pipeline(
        &doc_json,
        &study,
        tolerance,
        params.worker_bin.as_deref(),
        params.cache_dir.as_deref(),
        params.bypass_cache,
        None,
        None,
    )
    .map_err(|fail| {
        if fail.wire_error.as_deref().is_some_and(|e| e.code == WireErrorCode::UnknownFace) || fail.message.contains("never auto-repaired") {
            bad(SOLVE_CMD, fail.to_string())
        } else {
            EngineError::Other(fail.to_string())
        }
    })?;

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
