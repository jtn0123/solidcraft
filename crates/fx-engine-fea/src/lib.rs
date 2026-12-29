//! SolidCraft FEA simulation command family (`sim.*`).
//!
//! Study definitions are persisted in undoable reverse-DNS `document.metadata["com.jtn0123.fea"]`
//! (evaluating zero geometry on edit), while meshing and solving run out-of-process via `fea-worker`
//! fed from a `solidcraft-exchange` snapshot converted once to canonical SI units.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod assembly;
pub mod cad_material;
pub mod converge;
pub mod export_iso;
pub mod export_vtu;
pub mod exports;
pub mod fatigue_cycle;
pub mod fatigue_data;
pub mod jobs;
pub mod material_needs;
pub mod optimize;
pub mod report_html;
pub mod schema;
pub mod solve_tolerances;
pub mod sweep;
pub mod worker;

/// The specific heat bounds the engine accepts, for the panel's editor.
pub use fx_fea_exchange::{MAX_SPECIFIC_HEAT_J_KG_K, usable_specific_heat};

use std::collections::BTreeMap;

use fx_fea_exchange::{ExchangeAdaptError, adapt_snapshot_body};
use fx_fea_types::{
    FEA_METADATA_KEY, FeaDocumentData, FeaStudy, FeaStudyBody, MAX_BC_OR_LOADS, MAX_FACES_PER_ITEM, MAX_METADATA_BYTES, MAX_STUDIES,
    PROTOCOL_VERSION, SafetyAssessment, SafetyStatus, StalenessKeys, WireAnalysisType, WireArcLength, WireBody, WireConstraint, WireContact,
    WireDropVelocityMode, WireError, WireErrorCode, WireFaceRef, WireFatigueConfig, WireFatigueScatter, WireJob, WireLimits, WireLoad, WireMaterial,
    WireMeshSettings, WireShellSection, WireSuggestTiesRequest, WireTie, WireTieSuggestion, WireWorkerInfo,
    compute_multibody_staleness_keys_with_volumes,
};
use serde_json::Value;
use solidcraft_doc::metadata::Owner;
use solidcraft_engine::cmd::CommandSpec;
use solidcraft_engine::params::bad;
use solidcraft_engine::schema::{TypedContract, output_schema_for};
use solidcraft_engine::{EngineError, Result, Session};
use solidcraft_exchange::{BodyName, Options, Tolerance};

use crate::schema::{
    EffectiveGeometryTolerance, SimCancelParams, SimCancelResult, SimConvergeParams, SimConvergeResult, SimExportStlParams, SimExportStlResult,
    SimExportVtuParams, SimExportVtuResult, SimJobStarted, SimJobState, SimOptimizeParams, SimOptimizeResult, SimOrJob, SimPanelParams,
    SimPanelResult, SimPingParams, SimPingResult, SimReportHtmlParams, SimReportHtmlResult, SimSolveParams, SimSolveResult, SimStatusParams,
    SimStatusResult, SimStudyCreateParams, SimStudyCreateResult, SimStudyDeleteParams, SimStudyDeleteResult, SimStudyListParams, SimStudyListResult,
    SimStudyUpdateParams, SimStudyUpdateResult, SimSweepParams, SimSweepResult, SimTiesSuggestParams, SimTiesSuggestResult,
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
const EXPORT_STL_CMD: &str = "sim.export.stl";
const EXPORT_VTU_CMD: &str = "sim.export.vtu";
const REPORT_HTML_CMD: &str = "sim.report.html";
const SUGGEST_TIES_CMD: &str = "sim.ties.suggest";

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
const EXPORT_STL_CONTRACT: TypedContract<SimExportStlParams> = TypedContract::new();
const EXPORT_VTU_CONTRACT: TypedContract<SimExportVtuParams> = TypedContract::new();
const REPORT_HTML_CONTRACT: TypedContract<SimReportHtmlParams> = TypedContract::new();
const SUGGEST_TIES_CONTRACT: TypedContract<SimTiesSuggestParams> = TypedContract::new();
const SWEEP_CONTRACT: TypedContract<SimSweepParams> = TypedContract::new();
const OPTIMIZE_CONTRACT: TypedContract<SimOptimizeParams> = TypedContract::new();
const STATUS_CONTRACT: TypedContract<SimStatusParams> = TypedContract::new();
const CANCEL_CONTRACT: TypedContract<SimCancelParams> = TypedContract::new();
/// Longest file path a command accepts.
const MAX_PATH_LEN: usize = 4096;

const MAX_NAME_LEN: usize = 128;
/// Most bodies one multi-body study may name.
pub const MAX_STUDY_BODIES: usize = 64;
/// Deepest occurrence path a study body key may hold.
const MAX_OCCURRENCE_DEPTH: usize = 64;
/// Largest tie position tolerance (m).
const MAX_TIE_TOLERANCE_M: f64 = 1.0;
/// Smallest and largest `sim.ties.suggest` search tolerance (mm).
const SUGGEST_TOLERANCE_MM: (f64, f64) = (1e-6, 100.0);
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

/// Message `sim.converge` returns for a nonlinear static study.
pub const CONVERGE_NONLINEAR_REFUSAL: &str =
    "3-level mesh convergence applies to linear static studies; check a nonlinear study's mesh with a linear Static study first";
/// Smallest and largest friction coefficient a contact pair may name.
const CONTACT_FRICTION_RANGE: (f64, f64) = (0.0, 2.0);
/// Smallest and largest contact penalty scale.
const CONTACT_PENALTY_SCALE_RANGE: (f64, f64) = (1e-4, 1e4);
/// Most load increments a nonlinear static study may take.
pub const MAX_NONLINEAR_INCREMENTS: u32 = 500;
/// Message a contact pair on anything but a multi-body nonlinear static study returns.
pub const CONTACTS_NEED_NONLINEAR: &str = "contact pairs need a multi-body Nonlinear Static study (`analysis.kind = nonlinear_static`)";

/// Smallest and largest fatigue load ratio `R = σmin / σmax`.
pub const FATIGUE_LOAD_RATIO_RANGE: (f64, f64) = (-2.0, 0.99);
/// Fewest cycles the S–N knee (endurance limit) may sit at (exclusive).
pub const MIN_ENDURANCE_CYCLES: f64 = 1e3;
/// Most points a measured S–N curve can hold.
pub const MAX_SN_POINTS: usize = 1000;
/// Largest standard deviation of log10(life) a design curve takes (100 times the life).
pub const MAX_LOG_LIFE_SD: f64 = 2.0;
/// Smallest and largest share of parts, in percent, that must reach the design life.
pub const SURVIVAL_PERCENT_RANGE: (f64, f64) = (50.0, 99.99);
/// Fewest failed specimens a scatter is taken from.
pub const MIN_SCATTER_TESTS: u32 = 5;
/// The worker's assumed curve starts at this share of `ultimate_pa` (at 10³ cycles).
const ASSUMED_CURVE_START: f64 = 0.9;
/// Message a fatigue evaluation on a study without a static stress result returns.
pub const FATIGUE_NEEDS_STRESS: &str = "fatigue (S–N) needs a stress result: use a Static, Thermal Stress or Nonlinear Static study";
/// Largest thin-wall shell thickness (m).
pub const MAX_SHELL_THICKNESS_M: f64 = 10.0;
/// Smallest and largest shell mid-surface offset (a share of the thickness).
pub const SHELL_OFFSET_RANGE: (f64, f64) = (-0.5, 0.5);

/// Message `sim.converge` returns for a pure thermal study.
pub const CONVERGE_THERMAL_REFUSAL: &str = "mesh convergence checks static stress; run a Static or Thermal Stress study instead";
/// Lowest temperature a study may name (°C): absolute zero.
pub const MIN_TEMPERATURE_C: f64 = -273.15;
/// Highest temperature a study may name (°C).
pub const MAX_TEMPERATURE_C: f64 = 10_000.0;
/// Largest heat-flux magnitude (W/m²).
const MAX_HEAT_FLUX_W_M2: f64 = 1e12;
/// Largest convection film coefficient (W/(m²·K)).
const MAX_FILM_W_M2_K: f64 = 1e9;
/// Largest volumetric heat generation magnitude (W/m³).
const MAX_HEAT_GENERATION_W_M3: f64 = 1e15;
/// Message a thermal solve returns when nothing fixes the temperature level.
pub const THERMAL_NEEDS_SINK: &str =
    "a steady thermal study needs at least one Temperature condition or Convection load: otherwise the temperature level is undetermined";

/// Message `sim.converge` returns for a transient thermal study.
pub const CONVERGE_TRANSIENT_REFUSAL: &str =
    "mesh convergence checks static stress; a transient thermal study computes temperatures over time (check its mesh with a Static study)";
/// Message `sim.converge` returns for a harmonic (frequency response) study.
pub const CONVERGE_HARMONIC_REFUSAL: &str =
    "3-level stress convergence applies to static studies; a harmonic study computes a frequency response (check its mesh with a Static study)";
/// Longest time span a transient thermal study may simulate (s).
pub const MAX_TRANSIENT_END_TIME_S: f64 = 1e9;
/// Most time steps a transient thermal study may take.
pub const MAX_TRANSIENT_STEPS: f64 = 1000.0;
/// Smallest and largest θ of the transient thermal time integration.
pub const THETA_RANGE: (f64, f64) = (0.5, 1.0);
/// Highest frequency a harmonic sweep may name (Hz).
pub const MAX_HARMONIC_HZ: f64 = 1e8;
/// Most frequencies a harmonic sweep may take.
pub const MAX_HARMONIC_POINTS: u32 = 200;
/// Message a harmonic solve returns when the study has no mechanical load.
pub const HARMONIC_NEEDS_LOADS: &str =
    "a harmonic study needs at least one mechanical load: the frequency response is the response to the applied loads";

/// Message `sim.converge` returns for a topology optimization study.
pub const CONVERGE_TOPOLOGY_REFUSAL: &str =
    "3-level stress convergence applies to static studies; a topology optimization redistributes material (check its mesh with a Static study first)";
/// Smallest (exclusive) and largest kept volume fraction of a topology optimization.
pub const TOPOLOGY_VOLUME_FRACTION_RANGE: (f64, f64) = (0.05, 0.95);
/// Smallest and largest SIMP penalization exponent.
pub const TOPOLOGY_PENALTY_RANGE: (f64, f64) = (1.0, 5.0);
/// Most optimality-criteria iterations a topology optimization may run.
pub const MAX_TOPOLOGY_ITERATIONS: u32 = 100;
/// Largest explicit sensitivity filter radius (m).
pub const MAX_TOPOLOGY_FILTER_RADIUS_M: f64 = 10.0;
/// Message a topology optimization on a multi-body or shell study returns.
pub const TOPOLOGY_NEEDS_SINGLE_SOLID: &str =
    "topology optimization needs a single-body solid study: remove the extra bodies and the shell idealization, or use a Static study";
/// Message a topology optimization solve returns when the study has no mechanical load.
pub const TOPOLOGY_NEEDS_LOADS: &str =
    "topology optimization needs at least one mechanical load: the layout is made stiffest against the applied loads";
/// Message a topology optimization solve returns when the study has no support.
pub const TOPOLOGY_NEEDS_SUPPORTS: &str = "topology optimization needs at least one support: fixed, displacement (held at zero) or symmetry";

/// Why a topology optimization result has no safety factor ([`safety_assessment`]).
pub const TOPOLOGY_HAS_NO_SAFETY_FACTOR: &str = "A topology optimization gives a layout, not a checked part, so it has no safety factor. Model the final shape in CAD and solve it as a Static study.";

/// Drop convergence compares whole-body peaks over the simulated event.
pub const CONVERGE_DROP_TARGET_REFUSAL: &str = "Drop convergence tracks each body's peak stress. Omit face_name and probe_point_m.";
/// Message `sim.converge` returns for a random vibration (PSD) study.
pub const CONVERGE_PSD_REFUSAL: &str =
    "3-level stress convergence applies to static studies; a random vibration study computes RMS responses (check its mesh with a Static study)";
/// Smallest and largest friction coefficient of the drop test floor.
pub const DROP_FRICTION_RANGE: (f64, f64) = (0.0, 2.0);
/// Largest drop height and floor clearance of a drop test (m), matching the worker.
pub const MAX_DROP_HEIGHT_M: f64 = 1_000.0;
/// Longest simulated time of a drop test (s), matching the worker.
pub const MAX_DROP_DURATION_S: f64 = 1.0;
/// Fewest and most stored frames of a drop test.
pub const DROP_FRAMES_RANGE: (u32, u32) = (2, 60);
/// Smallest (exclusive) and largest fraction of the critical time step of a drop test.
pub const DROP_DT_SCALE_RANGE: (f64, f64) = (0.1, 1.0);
/// Message a drop test on a shell-idealized study returns.
pub const DROP_NEEDS_SOLID: &str = "a drop test needs solid bodies: remove the shell idealization, or use a Static study";
/// Fewest and most breakpoints of a random vibration PSD table.
pub const PSD_POINTS_RANGE: (usize, usize) = (2, 200);
/// Most modes a random vibration study may superpose.
pub const MAX_PSD_MODES: u32 = 60;
/// Message a random vibration solve returns when the study has no support.
pub const PSD_NEEDS_SUPPORTS: &str = "a random vibration study needs at least one support: the base excitation drives the part through its supports";
/// Largest load factor an arc-length (Riks) continuation may stop at.
pub const MAX_ARC_LOAD_FACTOR: f64 = 100.0;
/// Message a nonlinear study combining arc-length control with a bolt preload sequence returns.
pub const ARC_LENGTH_WITH_PRELOAD: &str =
    "arc-length (Riks) control traces one proportional load: turn off the bolt preload sequence or use load control";

/// Message `sim.converge` returns for a CFD airflow / conjugate heat transfer study.
pub const CONVERGE_CFD_REFUSAL: &str =
    "3-level stress convergence applies to static studies; a CFD study computes airflow on its own grid (refine its cell size instead)";
/// Fastest inlet speed a CFD study may name (m/s): the solver is incompressible.
pub const MAX_CFD_INLET_VELOCITY_M_S: f64 = 200.0;
/// Largest outlet gauge pressure magnitude of a CFD study (Pa).
pub const MAX_CFD_OUTLET_PRESSURE_PA: f64 = 1e7;
/// Fewest and most pseudo-time steps of a CFD study.
pub const CFD_STEPS_RANGE: (u32, u32) = (50, 50_000);
/// Highest inlet temperature of a conjugate heat transfer study (°C).
pub const MAX_CFD_INLET_TEMP_C: f64 = 5000.0;
/// Message a CFD study on a shell-idealized study returns.
pub const CFD_NEEDS_SOLID: &str = "a CFD study needs a solid body for the fluid to flow around: remove the shell idealization";

/// Unsupported analyses for `sim.converge`. Drop tests refine time as well as the mesh.
#[must_use]
pub fn converge_refusal(analysis: &WireAnalysisType) -> Option<&'static str> {
    match analysis {
        WireAnalysisType::Static | WireAnalysisType::ThermalStress { .. } | WireAnalysisType::DropTest { .. } => None,
        WireAnalysisType::Modal { .. } => Some(CONVERGE_MODAL_REFUSAL),
        WireAnalysisType::Buckle { .. } => Some(CONVERGE_BUCKLE_REFUSAL),
        WireAnalysisType::Thermal => Some(CONVERGE_THERMAL_REFUSAL),
        WireAnalysisType::NonlinearStatic { .. } => Some(CONVERGE_NONLINEAR_REFUSAL),
        WireAnalysisType::TransientThermal { .. } => Some(CONVERGE_TRANSIENT_REFUSAL),
        WireAnalysisType::Harmonic { .. } => Some(CONVERGE_HARMONIC_REFUSAL),
        WireAnalysisType::TopologyOpt { .. } => Some(CONVERGE_TOPOLOGY_REFUSAL),
        WireAnalysisType::RandomVibration { .. } => Some(CONVERGE_PSD_REFUSAL),
        WireAnalysisType::CfdFlow { .. } => Some(CONVERGE_CFD_REFUSAL),
    }
}

/// Whether `t` is a finite temperature in `[-273.15, 10000]` °C.
fn valid_temperature_c(t: f64) -> bool {
    t.is_finite() && (MIN_TEMPERATURE_C..=MAX_TEMPERATURE_C).contains(&t)
}

/// Commands exported to `solidcraft-engine` under family key `"fea"`.
pub static COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(PANEL_CMD, "Simulation Panel", solidcraft_engine::checked!("sim.panel", run_panel))
        .icon("iso_analysis")
        .read_only()
        .noundo()
        .doc_only()
        .any_part()
        .contract(&PANEL_CONTRACT)
        .output(output_schema_for::<SimPanelResult>)
        .params("visible? (true|false; omit to toggle) -> visible?"),
    CommandSpec::new(PING_CMD, "Simulation Ping", solidcraft_engine::checked!("sim.ping", run_ping))
        .icon("drawing_check")
        .read_only()
        .noundo()
        .doc_only()
        .any_part()
        .contract(&PING_CONTRACT)
        .output(output_schema_for::<SimPingResult>)
        .params("worker_bin? -> status, protocol_version, worker_available, worker_path?, worker_info?, worker_unavailable_reason?, cache_dir?"),
    CommandSpec::new(LIST_CMD, "List Simulation Studies", solidcraft_engine::checked!("sim.study.list", run_study_list))
        .icon("list")
        .read_only()
        .noundo()
        .doc_only()
        .any_part()
        .contract(&LIST_CONTRACT)
        .output(output_schema_for::<SimStudyListResult>)
        .params("-> version, studies, metadata_bytes"),
    CommandSpec::new(CREATE_CMD, "Create Simulation Study", solidcraft_engine::checked!("sim.study.create", run_study_create))
        .icon("new")
        .doc_only()
        .contract(&CREATE_CONTRACT)
        .output(output_schema_for::<SimStudyCreateResult>)
        .params("id?, name, body, material? (omitted: follow the body's CAD material), use_cad_material?, mesh?, constraints?, loads?, limits?, analysis? ({kind: static} | {kind: modal, modes?, min_hz?, max_hz?} | {kind: buckle, modes?, shift?} | {kind: thermal} | {kind: thermal_stress, reference_temp_c?} | {kind: nonlinear_static, nonlinear_geometry?, initial_increment?, max_increments?, line_search?} | {kind: transient_thermal, end_time_s, dt_s, initial_temp_c?, theta?} | {kind: harmonic, start_hz, stop_hz, points?, damping_ratio?, log_spacing?} | {kind: topology_opt, volume_fraction?, penalty?, filter_radius_m?, max_iterations?, preserve_bc_regions?, symmetry_plane?, crisp_edges?, min_member_thickness_m?}), bodies?, ties?, contacts?, fatigue? ({ultimate_pa, endurance_pa, load_ratio?, endurance_cycles?, design_cycles?, mean_stress? (none | goodman | gerber | soderberg | smith_watson_topper, defaults to smith_watson_topper for library 6061-T6 and goodman otherwise), sn_curve? ([{cycles, amplitude_pa}], measured at R = -1), scatter? ({log_life_sd, survival_percent, tests? (failed specimens behind the curve; least safe without)}: design curve below the median one, needs a measured sn_curve for the share to hold), notch_material? (steel | aluminium_heat_treated | aluminium_strain_hardened: adds a life estimate for small notches), surface? (polished | ground | machined | hot_rolled | forged: lowers endurance_pa by Marin's factor; polished where it allows for the surface already; omitted: the usual one of the metal, reported; null: not lowered, with a warning), constant? ({loads?, supports? (ones that move their face), temperature?}: what keeps its value while the rest rises and falls, by name; {}: nothing does)}), shell? ({thickness_m, offset?, face_names?}) -> study, study_count, metadata_bytes"),
    CommandSpec::new(UPDATE_CMD, "Update Simulation Study", solidcraft_engine::checked!("sim.study.update", run_study_update))
        .icon("edit")
        .doc_only()
        .contract(&UPDATE_CONTRACT)
        .output(output_schema_for::<SimStudyUpdateResult>)
        .params("id, name?, body?, material?, use_cad_material?, mesh?, constraints?, loads?, limits?, analysis?, bodies?, ties?, contacts?, fatigue? (as for sim.study.create, in full; omitted surface and mean_stress keep their previous values), clear_fatigue?, shell?, clear_shell? -> study, metadata_bytes"),
    CommandSpec::new(DELETE_CMD, "Delete Simulation Study", solidcraft_engine::checked!("sim.study.delete", run_study_delete))
        .icon("delete")
        .doc_only()
        .contract(&DELETE_CONTRACT)
        .output(output_schema_for::<SimStudyDeleteResult>)
        .params("id -> deleted, remaining"),
    CommandSpec::new(SOLVE_CMD, "Run Simulation Study", solidcraft_engine::checked!("sim.solve", run_study_solve))
        .icon("play")
        .read_only()
        .noundo()
        .contract(&SOLVE_CONTRACT)
        .output(output_schema_for::<SimOrJob<SimSolveResult>>)
        .params("study_id, worker_bin?, cache_dir?, bypass_cache?, tolerance_relative?, tolerance_absolute_mm?, max_threads?, wait? (default false in the desktop app: returns {job_id, status: running} at once; poll sim.status) -> study_id, body, bodies?, cached, staleness, inferred_face_warnings, summary, safety_assessment"),
    CommandSpec::new(CONVERGE_CMD, "Mesh Convergence Study", solidcraft_engine::checked!("sim.converge", run_study_converge))
        .icon("graph")
        .read_only()
        .noundo()
        .contract(&CONVERGE_CONTRACT)
        .output(output_schema_for::<SimOrJob<SimConvergeResult>>)
        .params("study_id, face_name?, probe_point_m? ([x, y, z] m, static studies only), worker_bin?, cache_dir?, wait? (as sim.solve) -> study_id, body, bodies?, cached, inferred_face_warnings, report, fine_summary, staleness, safety_assessment (cached describes the Fine result. Drops use 3 time step scales on each of 3 meshes, with no face or probe target)"),
    CommandSpec::new(EXPORT_VTU_CMD, "Export Simulation VTU", solidcraft_engine::checked!("sim.export.vtu", run_export_vtu))
        .icon("mesh_export")
        .read_only()
        .noundo()
        .contract(&EXPORT_VTU_CONTRACT)
        .output(output_schema_for::<SimOrJob<SimExportVtuResult>>)
        .params("study_id, out_path? (default <cache>/exports/<study>.vtu; with all_frames a .pvd name, default <study>.pvd), volumetric? (volume mesh; not for a shell study), all_frames? (one .vtu per frame plus a .pvd; surface only), worker_bin?, cache_dir?, tolerance_relative? | tolerance_absolute_mm? (default: the study's last solve's), solve_hash? (refused unless the study still keys it), wait? (as sim.solve) -> path, bytes, volumetric, solve_hash, frames?, note? (a coarse CFD volume), fresh_solve?"),
    CommandSpec::new(EXPORT_STL_CMD, "Export Topology STL", solidcraft_engine::checked!("sim.export.stl", run_export_stl))
        .icon("mesh_body")
        .read_only()
        .noundo()
        .contract(&EXPORT_STL_CONTRACT)
        .output(output_schema_for::<SimOrJob<SimExportStlResult>>)
        .params("study_id (a topology_opt study), out_path? (default <cache>/exports/<study>.stl), threshold? (density kept, default 0.5, 0.05..=0.95), worker_bin?, cache_dir?, tolerance_relative? | tolerance_absolute_mm?, solve_hash?, wait? (as sim.export.vtu) -> path, triangle_count, threshold, bytes, solve_hash, fresh_solve? (a closed binary STL in mm of the solid where density >= threshold)"),
    CommandSpec::new(REPORT_HTML_CMD, "Simulation HTML Report", solidcraft_engine::checked!("sim.report.html", run_report_html))
        .icon("drawing_parts_list")
        .read_only()
        .noundo()
        .contract(&REPORT_HTML_CONTRACT)
        .output(output_schema_for::<SimOrJob<SimReportHtmlResult>>)
        .params("study_id, out_path? (default <cache>/exports/<study>.html), include_convergence? (not with solve_hash), screenshot_path? (PNG), worker_bin?, cache_dir?, tolerance_relative? | tolerance_absolute_mm?, solve_hash?, wait? (as sim.export.vtu) -> path, bytes, solve_hash, base_solve_hash?, fine_solve_hash?, safety_factor_withheld, safety_assessment, fresh_solve?, geometry_tolerance?"),
    CommandSpec::new(SUGGEST_TIES_CMD, "Suggest Bonded Ties", solidcraft_engine::checked!("sim.ties.suggest", run_suggest_ties))
        .icon("contact_sets")
        .read_only()
        .noundo()
        .contract(&SUGGEST_TIES_CONTRACT)
        .output(output_schema_for::<SimTiesSuggestResult>)
        .params("study_id, tolerance_mm? (default 0.1), worker_bin? -> study_id, suggestions (never changes the study)"),
    CommandSpec::new(sweep::SWEEP_CMD, "Parametric Design Sweep", solidcraft_engine::checked!("sim.sweep", sweep::run_sweep))
        .icon("params")
        .read_only()
        .noundo()
        .contract(&SWEEP_CONTRACT)
        .output(output_schema_for::<SimOrJob<SimSweepResult>>)
        .params("study_id, parameter (a numeric user parameter), values? ([number] in the parameter's unit, 2 to 25) | min, max, steps (2 to 25 evenly spaced values), worker_bin?, cache_dir?, wait? (as sim.solve) -> report {study_id, parameter, unit, original_expression, provisional_feasibility, points: [{value, expression, safety_assessment?, provisional_feasibility, mass_kg?, max_displacement_m?, max_von_mises_pa?, min_safety_factor?, first_freq_hz?, critical_blf?, max_temperature_c? (a transient's over all saved times), final_temperature_c? (a transient's at the end time), solve_hash?, error?}]} (each value is solved in a copy of the design. Drop margins are diagnostic only)"),
    CommandSpec::new(optimize::OPTIMIZE_CMD, "Design Optimizer", solidcraft_engine::checked!("sim.optimize", optimize::run_optimize))
        .icon("draft_analysis")
        .read_only()
        .noundo()
        .contract(&OPTIMIZE_CONTRACT)
        .output(output_schema_for::<SimOrJob<SimOptimizeResult>>)
        .params("study_id, variables ([{name (a numeric user parameter), min, max, initial?}], 1 to 4), objective? (minimize_mass | minimize_displacement | minimize_stress | maximize_first_frequency), constraints? ({min_safety_factor?, max_displacement_m?, max_von_mises_pa?, min_first_freq_hz?}), max_evaluations? (2 to 60, default 24), worker_bin?, cache_dir?, wait? (as sim.solve) -> report {study_id, study_name, variables, units, objective, constraints, provisional_feasibility, evaluations: [{iteration, values, expressions, safety_assessment?, provisional_feasibility, mass_kg?, max_displacement_m?, max_von_mises_pa?, min_safety_factor?, first_freq_hz?, objective_value?, feasible, penalty, error?, cached}], best_index?, converged, initial_objective?, best_objective?} (each design is solved in a copy. Drop studies are unsupported. Verify provisional designs before applying changes)"),
    CommandSpec::new(jobs::STATUS_CMD, "Simulation Job Status", solidcraft_engine::checked!("sim.status", run_status))
        .icon("inspect")
        .read_only()
        .noundo()
        .doc_only()
        .any_part()
        .contract(&STATUS_CONTRACT)
        .output(output_schema_for::<SimStatusResult>)
        .params("job_id? (omitted: the latest job) -> job_id, command, study_id, status (running | done | failed | cancelled), elapsed_ms, progress? ({stage, message, fraction?}), result? (the command's reply once done), error? (once failed); never waits"),
    CommandSpec::new(jobs::CANCEL_CMD, "Cancel Simulation Job", solidcraft_engine::checked!("sim.cancel", run_cancel))
        .icon("close")
        .read_only()
        .noundo()
        .doc_only()
        .any_part()
        .contract(&CANCEL_CONTRACT)
        .output(output_schema_for::<SimCancelResult>)
        .params("job_id? (omitted: the latest job) -> job_id, status, cancelled (whether this stopped a running job)"),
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
            data.validate_version().map_err(|msg| bad(cmd, msg))?;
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

/// Keep [`assembly::SINGLE_BODY_KEYS_METADATA_KEY`] in step with `data`: bindings of studies that
/// are gone or multi-body are dropped, and `changed` (when given) is bound to the placement its
/// `body` names now when `rebind` is set or it has no binding yet. A body name that matches no live
/// body leaves the study unbound (it then binds by name, as an older study does). A `to_key`
/// binds `changed` to that placement directly (a multi-body study made single-body again keeps
/// its first body's placement, whatever its name).
fn sync_single_body_bindings(
    cmd: &str,
    s: &mut Session,
    data: &FeaDocumentData,
    changed: Option<(&FeaStudy, bool)>,
    to_key: Option<fx_fea_types::FeaBodyKey>,
) -> Result<()> {
    let before = assembly::SingleBodyBindings::from_metadata(&s.doc.metadata);
    let mut next = before.clone();
    next.studies.retain(|id, _| data.studies.iter().any(|st| st.id == *id && !st.is_multibody()));
    if let Some((study, rebind)) = changed
        && !study.is_multibody()
        && (rebind || to_key.is_some() || next.key_for(study).is_none())
    {
        let key = match to_key {
            Some(key) => Some(key),
            None => assembly::key_for_world_name(&s.doc, &s.model.state(), &study.body),
        };
        match key {
            Some(key) => {
                next.studies.insert(study.id.clone(), assembly::SingleBodyBinding { body: study.body.clone(), key });
            }
            None => {
                next.studies.remove(&study.id);
            }
        }
    }
    let raw_present = s.doc.metadata.get(assembly::SINGLE_BODY_KEYS_METADATA_KEY).is_some();
    if next == before && (raw_present || next.studies.is_empty()) {
        return Ok(());
    }
    let mut metadata = s.doc.metadata.clone();
    if next.studies.is_empty() {
        metadata.remove(assembly::SINGLE_BODY_KEYS_METADATA_KEY);
    } else {
        let val = serde_json::to_value(&next).map_err(|e| EngineError::Internal(cmd.to_owned(), e.to_string()))?;
        metadata.set(Owner::Design, assembly::SINGLE_BODY_KEYS_METADATA_KEY, val).map_err(|e| bad(cmd, e.to_string()))?;
    }
    if metadata != s.doc.metadata {
        s.doc_mut().metadata = metadata;
    }
    Ok(())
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
    if let Some(k) = mat.conductivity_w_m_k
        && (!k.is_finite() || k <= 0.0 || k > fx_fea_exchange::MAX_CONDUCTIVITY_W_M_K)
    {
        return Err(bad(cmd, "`material.conductivity_w_m_k` must be finite and in (0, 1e6] W/(m*K)"));
    }
    if let Some(a) = mat.thermal_expansion_1_k
        && (!a.is_finite() || a.abs() > fx_fea_exchange::MAX_THERMAL_EXPANSION_1_K)
    {
        return Err(bad(cmd, "`material.thermal_expansion_1_k` must be finite and in [-1e-2, 1e-2] 1/K"));
    }
    if let Some(t) = mat.reference_temp_c
        && !valid_temperature_c(t)
    {
        return Err(bad(cmd, "`material.reference_temp_c` must be finite and in [-273.15, 10000] degC"));
    }
    if let Some(h) = mat.hardening_modulus_pa {
        if !h.is_finite() || h < 0.0 || h >= mat.young_pa {
            return Err(bad(cmd, "`material.hardening_modulus_pa` must be finite, >= 0 and below `material.young_pa`"));
        }
        if mat.yield_pa.is_none() {
            return Err(bad(cmd, "`material.hardening_modulus_pa` needs `material.yield_pa` (plasticity starts at the yield strength)"));
        }
    }
    if let Some(cp) = mat.specific_heat_j_kg_k
        && (!cp.is_finite() || cp <= 0.0 || cp > fx_fea_exchange::MAX_SPECIFIC_HEAT_J_KG_K)
    {
        return Err(bad(cmd, "`material.specific_heat_j_kg_k` must be finite and in (0, 1e6] J/(kg*K)"));
    }
    Ok(())
}

fn validate_mesh(cmd: &str, mesh: &WireMeshSettings, n_bodies: usize) -> Result<()> {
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
        validate_faces(cmd, "mesh.local_sizes.face_names", &local.face_names, &local.face_refs, n_bodies)?;
        let h = local.target_size_m;
        if !h.is_finite() || h <= 0.0 || h > 1e3 {
            return Err(bad(cmd, "`mesh.local_sizes.target_size_m` must be finite and in (0, 1000] m"));
        }
    }
    Ok(())
}

/// A bound item's faces: 1..=[`MAX_FACES_PER_ITEM`] names or body-qualified references (the
/// references win when both are given), each a valid name on one of the study's `n_bodies`.
fn validate_faces(cmd: &str, field: &str, names: &[String], refs: &[WireFaceRef], n_bodies: usize) -> Result<()> {
    if names.len() > MAX_FACES_PER_ITEM || refs.len() > MAX_FACES_PER_ITEM || (names.is_empty() && refs.is_empty()) {
        return Err(bad(cmd, format!("`{field}` must list 1..={MAX_FACES_PER_ITEM} face names")));
    }
    for f in names {
        validate_non_empty_text(cmd, field, f)?;
    }
    validate_face_refs(cmd, field, refs, n_bodies)
}

/// Body-qualified face references: each body index names one of the study's `n_bodies`.
fn validate_face_refs(cmd: &str, field: &str, refs: &[WireFaceRef], n_bodies: usize) -> Result<()> {
    if refs.len() > MAX_FACES_PER_ITEM {
        return Err(bad(cmd, format!("`{field}` must list at most {MAX_FACES_PER_ITEM} faces")));
    }
    for r in refs {
        validate_non_empty_text(cmd, field, &r.face)?;
        if usize::try_from(r.body).map_or(true, |b| b >= n_bodies) {
            return Err(bad(cmd, format!("`{field}`: face `{}` names body #{} but the study has {n_bodies} body(ies)", r.face, r.body)));
        }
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

fn validate_constraints(cmd: &str, constraints: &[WireConstraint], n_bodies: usize) -> Result<()> {
    if constraints.len() > MAX_BC_OR_LOADS {
        return Err(bad(cmd, format!("at most {MAX_BC_OR_LOADS} constraints are allowed")));
    }
    for c in constraints {
        validate_non_empty_text(cmd, "constraint.name", c.name())?;
        validate_faces(cmd, "constraint.face_names", c.face_names(), c.face_refs(), n_bodies)?;
        match c {
            WireConstraint::Fixed { .. } | WireConstraint::Frictionless { .. } => {}
            WireConstraint::Displacement { values_m, .. } => {
                if values_m.iter().all(Option::is_none) {
                    return Err(bad(cmd, "displacement constraint must prescribe at least one axis"));
                }
                for val in values_m.iter().flatten() {
                    if !val.is_finite() || val.abs() > 1e3 {
                        return Err(bad(cmd, "displacement constraint values must be finite and within +/-1000 m"));
                    }
                }
            }
            WireConstraint::Symmetry { normal, .. } => {
                if let Some(n) = normal {
                    validate_direction(cmd, "symmetry.normal", n)?;
                }
            }
            WireConstraint::Cylindrical { origin_m, axis, radial_m, axial_m, tangential_m, .. } => {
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
            WireConstraint::Temperature { temperature_c, .. } => {
                if !valid_temperature_c(*temperature_c) {
                    return Err(bad(cmd, "temperature condition must be finite and in [-273.15, 10000] degC"));
                }
            }
        }
    }
    Ok(())
}

fn validate_loads(cmd: &str, loads: &[WireLoad], n_bodies: usize) -> Result<()> {
    if loads.len() > MAX_BC_OR_LOADS {
        return Err(bad(cmd, format!("at most {MAX_BC_OR_LOADS} loads are allowed")));
    }
    for load in loads {
        validate_non_empty_text(cmd, "load.name", load.name())?;
        if load_faces(load).is_some() {
            validate_faces(cmd, "load.face_names", load.face_names(), load.face_refs(), n_bodies)?;
            reject_repeated_load_faces(cmd, load)?;
        }
        match load {
            WireLoad::ForceOnFaces { force_n, .. } => {
                if !force_n.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
                    return Err(bad(cmd, "force load components must be finite and within +/-1e12 N"));
                }
            }
            WireLoad::Pressure { pressure_pa, .. } => {
                if !pressure_pa.is_finite() || pressure_pa.abs() > 1e14 {
                    return Err(bad(cmd, "pressure load must be finite and within +/-1e14 Pa"));
                }
            }
            WireLoad::Gravity { acceleration_m_s2, .. } => {
                if !acceleration_m_s2.iter().all(|v| v.is_finite() && v.abs() <= 1e6) {
                    return Err(bad(cmd, "gravity acceleration must be finite and within +/-1e6 m/s^2"));
                }
            }
            WireLoad::RemoteLoad { point_m, force_n, moment_n_m, .. } => {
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
            WireLoad::BearingLoad { origin_m, axis, force_n, .. } => {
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
            WireLoad::Centrifugal { angular_velocity_rad_s, point_m, axis, .. } => {
                let w = *angular_velocity_rad_s;
                if !w.is_finite() || w == 0.0 || w.abs() > MAX_ANGULAR_VELOCITY {
                    return Err(bad(cmd, "centrifugal angular velocity must be finite, non-zero and within +/-1e6 rad/s"));
                }
                validate_point(cmd, "centrifugal.point_m", point_m)?;
                validate_direction(cmd, "centrifugal.axis", axis)?;
            }
            WireLoad::HeatFlux { flux_w_m2, .. } => {
                let q = *flux_w_m2;
                if !q.is_finite() || q == 0.0 || q.abs() > MAX_HEAT_FLUX_W_M2 {
                    return Err(bad(cmd, "heat flux must be finite, non-zero and within +/-1e12 W/m^2"));
                }
            }
            WireLoad::Convection { film_w_m2_k, ambient_temp_c, .. } => {
                let h = *film_w_m2_k;
                if !h.is_finite() || h <= 0.0 || h > MAX_FILM_W_M2_K {
                    return Err(bad(cmd, "convection film coefficient must be finite and in (0, 1e9] W/(m^2*K)"));
                }
                if !valid_temperature_c(*ambient_temp_c) {
                    return Err(bad(cmd, "convection ambient temperature must be finite and in [-273.15, 10000] degC"));
                }
            }
            WireLoad::HeatGeneration { body, power_w_m3, .. } => {
                if let Some(b) = body
                    && usize::try_from(*b).map_or(true, |b| b >= n_bodies)
                {
                    return Err(bad(cmd, format!("heat generation names body #{b} but the study has {n_bodies} body(ies)")));
                }
                let w = *power_w_m3;
                if !w.is_finite() || w == 0.0 || w.abs() > MAX_HEAT_GENERATION_W_M3 {
                    return Err(bad(cmd, "heat generation must be finite, non-zero and within +/-1e15 W/m^3"));
                }
            }
        }
    }
    Ok(())
}

/// One load may name a face once: the worker applies a load to each face it lists, so a face
/// listed twice would silently get a different share of the load than the user meant. The faces are compared as the worker resolves them (`face_refs` when given,
/// otherwise `face_names` on the first body). Separate loads may share a face.
fn reject_repeated_load_faces(cmd: &str, load: &WireLoad) -> Result<()> {
    let by_ref = !load.face_refs().is_empty();
    let mut seen = std::collections::BTreeSet::new();
    for face in load.resolved_face_refs() {
        if seen.contains(&face) {
            let which = if by_ref { format!("face `{}` of body #{}", face.face, face.body) } else { format!("face `{}`", face.face) };
            return Err(bad(
                cmd,
                format!(
                    "load `{}` lists {which} more than once; a load applies to each face it lists, so list every face once (to load a face twice, add a second load)",
                    load.name()
                ),
            ));
        }
        seen.insert(face);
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
        WireAnalysisType::Static | WireAnalysisType::Thermal => return Ok(()),
        WireAnalysisType::ThermalStress { reference_temp_c } => {
            if !valid_temperature_c(*reference_temp_c) {
                return Err(bad(cmd, "`analysis.reference_temp_c` must be finite and in [-273.15, 10000] degC"));
            }
            return Ok(());
        }
        WireAnalysisType::Buckle { modes, shift } => return validate_buckle(cmd, *modes, *shift),
        WireAnalysisType::NonlinearStatic { initial_increment, max_increments, arc_length, preload_loads, .. } => {
            validate_nonlinear(cmd, *initial_increment, *max_increments)?;
            return validate_arc_length(cmd, arc_length.as_ref(), preload_loads);
        }
        WireAnalysisType::DropTest {
            drop_height_m,
            initial_velocity_m_s,
            velocity_mode,
            floor_normal,
            floor_offset_m,
            floor_friction,
            duration_s,
            frames,
            dt_scale,
            ..
        } => {
            let drop = DropSettings {
                drop_height_m: *drop_height_m,
                initial_velocity_m_s: *initial_velocity_m_s,
                velocity_mode: WireDropVelocityMode::resolve(*velocity_mode, *initial_velocity_m_s),
                floor_normal: *floor_normal,
                floor_offset_m: *floor_offset_m,
                floor_friction: *floor_friction,
                duration_s: *duration_s,
                frames: *frames,
                dt_scale: *dt_scale,
            };
            return validate_drop_test(cmd, &drop);
        }
        WireAnalysisType::RandomVibration { direction, damping_ratio, psd_table, max_modes, .. } => {
            return validate_random_vibration(cmd, direction, *damping_ratio, psd_table, *max_modes);
        }
        WireAnalysisType::CfdFlow {
            inlet_velocity_m_s,
            outlet_pressure_pa,
            fluid_density_kg_m3,
            fluid_viscosity_pa_s,
            fluid_conductivity_w_m_k,
            fluid_specific_heat_j_kg_k,
            cell_size_m,
            max_steps,
            thermal_coupling,
            inlet_temp_c,
            solid_heat_power_w,
            ..
        } => {
            let cfd = CfdSettings {
                inlet_velocity_m_s: *inlet_velocity_m_s,
                outlet_pressure_pa: *outlet_pressure_pa,
                fluid_density_kg_m3: *fluid_density_kg_m3,
                fluid_viscosity_pa_s: *fluid_viscosity_pa_s,
                fluid_conductivity_w_m_k: *fluid_conductivity_w_m_k,
                fluid_specific_heat_j_kg_k: *fluid_specific_heat_j_kg_k,
                cell_size_m: *cell_size_m,
                max_steps: *max_steps,
                thermal_coupling: *thermal_coupling,
                inlet_temp_c: *inlet_temp_c,
                solid_heat_power_w: *solid_heat_power_w,
            };
            return validate_cfd(cmd, &cfd);
        }
        WireAnalysisType::TransientThermal { end_time_s, dt_s, initial_temp_c, theta } => {
            return validate_transient(cmd, *end_time_s, *dt_s, *initial_temp_c, *theta);
        }
        WireAnalysisType::Harmonic { start_hz, stop_hz, points, damping_ratio, .. } => {
            return validate_harmonic(cmd, *start_hz, *stop_hz, *points, *damping_ratio);
        }
        // `preserve_bc_regions`, `symmetry_plane` and `crisp_edges` take every value their types allow.
        WireAnalysisType::TopologyOpt { volume_fraction, penalty, filter_radius_m, max_iterations, min_member_thickness_m, .. } => {
            return validate_topology(cmd, *volume_fraction, *penalty, *filter_radius_m, *max_iterations, *min_member_thickness_m);
        }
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

/// Nonlinear static settings: a first increment in `(0, 1]` and `1..=`[`MAX_NONLINEAR_INCREMENTS`]
/// increments.
fn validate_nonlinear(cmd: &str, initial_increment: f64, max_increments: u32) -> Result<()> {
    if !initial_increment.is_finite() || initial_increment <= 0.0 || initial_increment > 1.0 {
        return Err(bad(cmd, "`analysis.initial_increment` must be finite and in (0, 1]"));
    }
    if !(1..=MAX_NONLINEAR_INCREMENTS).contains(&max_increments) {
        return Err(bad(cmd, format!("`analysis.max_increments` must be in 1..={MAX_NONLINEAR_INCREMENTS}")));
    }
    Ok(())
}

/// Arc-length (Riks) settings: a stop load factor in `(0, 100]`, never with a bolt preload
/// sequence (whose names are checked against the study's loads in [`validate_study`]).
fn validate_arc_length(cmd: &str, arc_length: Option<&WireArcLength>, preload_loads: &[String]) -> Result<()> {
    let Some(arc) = arc_length else {
        return Ok(());
    };
    if !arc.max_load_factor.is_finite() || arc.max_load_factor <= 0.0 || arc.max_load_factor > MAX_ARC_LOAD_FACTOR {
        return Err(bad(cmd, format!("`analysis.arc_length.max_load_factor` must be finite and in (0, {MAX_ARC_LOAD_FACTOR}]")));
    }
    if !preload_loads.is_empty() {
        return Err(bad(cmd, ARC_LENGTH_WITH_PRELOAD));
    }
    Ok(())
}

/// The numeric settings of a drop test, gathered for [`validate_drop_test`].
struct DropSettings {
    drop_height_m: f64,
    initial_velocity_m_s: [f64; 3],
    /// Resolved ([`WireDropVelocityMode::resolve`]): no mode and a non-zero velocity replaces.
    velocity_mode: WireDropVelocityMode,
    floor_normal: [f64; 3],
    floor_offset_m: f64,
    floor_friction: f64,
    duration_s: f64,
    frames: u32,
    dt_scale: f64,
}

/// Drop test settings: a finite height in `[0, 1000]` m (or a non-zero initial velocity when it is
/// 0; and always a non-zero initial velocity when `velocity_mode == ReplaceDropHeight`), a finite
/// non-zero floor normal, a clearance in `[0, 1000]` m, friction in `[0, 2]`, a duration in
/// `(0, 1]` s, `2..=60` frames and a time-step fraction in `(0.1, 1]`. Bounds match the paired
/// worker. The density is checked against the solved material in [`check_analysis_ready`]; a drop
/// test needs no supports or loads (the part falls freely onto the floor).
fn validate_drop_test(cmd: &str, d: &DropSettings) -> Result<()> {
    if !d.drop_height_m.is_finite() || !(0.0..=MAX_DROP_HEIGHT_M).contains(&d.drop_height_m) {
        return Err(bad(cmd, format!("`analysis.drop_height_m` must be finite and in [0, {MAX_DROP_HEIGHT_M}] m")));
    }
    if d.initial_velocity_m_s.iter().any(|v| !v.is_finite()) {
        return Err(bad(cmd, "`analysis.initial_velocity_m_s` must be finite (m/s)"));
    }
    match d.velocity_mode {
        WireDropVelocityMode::AddToDropHeight => {
            if d.drop_height_m == 0.0 && d.initial_velocity_m_s.iter().all(|v| *v == 0.0) {
                return Err(bad(cmd, "a drop test needs a drop height above 0 m or a non-zero `analysis.initial_velocity_m_s`"));
            }
        }
        WireDropVelocityMode::ReplaceDropHeight => {
            if d.initial_velocity_m_s.iter().all(|v| *v == 0.0) {
                return Err(bad(cmd, "a drop test with `velocity_mode = replace_drop_height` needs a non-zero `analysis.initial_velocity_m_s`"));
            }
        }
    }
    validate_direction(cmd, "analysis.floor_normal", &d.floor_normal)?;
    if !d.floor_offset_m.is_finite() || !(0.0..=MAX_DROP_HEIGHT_M).contains(&d.floor_offset_m) {
        return Err(bad(cmd, format!("`analysis.floor_offset_m` must be finite and in [0, {MAX_DROP_HEIGHT_M}] m")));
    }
    let (lo, hi) = DROP_FRICTION_RANGE;
    if !d.floor_friction.is_finite() || !(lo..=hi).contains(&d.floor_friction) {
        return Err(bad(cmd, format!("`analysis.floor_friction` must be finite and in [{lo}, {hi}]")));
    }
    if !d.duration_s.is_finite() || d.duration_s <= 0.0 || d.duration_s > MAX_DROP_DURATION_S {
        return Err(bad(cmd, format!("`analysis.duration_s` must be finite and in (0, {MAX_DROP_DURATION_S}] s")));
    }
    let (lo, hi) = DROP_FRAMES_RANGE;
    if !(lo..=hi).contains(&d.frames) {
        return Err(bad(cmd, format!("`analysis.frames` must be in {lo}..={hi}")));
    }
    let (lo, hi) = DROP_DT_SCALE_RANGE;
    if !d.dt_scale.is_finite() || d.dt_scale <= lo || d.dt_scale > hi {
        return Err(bad(cmd, format!("`analysis.dt_scale` must be finite and in ({lo}, {hi}]")));
    }
    Ok(())
}

/// Random vibration settings: a finite non-zero direction, a damping ratio in `(0, 1)`, a PSD
/// table of `2..=200` breakpoints with strictly ascending finite frequencies `>= 0` and finite
/// levels `>= 0` (at least one above 0), and `1..=60` modes. The density and supports are
/// checked in [`check_analysis_ready`]; the study needs no mechanical loads (the base PSD is the
/// excitation).
fn validate_random_vibration(cmd: &str, direction: &[f64; 3], damping_ratio: f64, psd_table: &[[f64; 2]], max_modes: u32) -> Result<()> {
    validate_direction(cmd, "analysis.direction", direction)?;
    if !damping_ratio.is_finite() || damping_ratio <= 0.0 || damping_ratio >= 1.0 {
        return Err(bad(cmd, "`analysis.damping_ratio` must be finite and in (0, 1)"));
    }
    let (lo, hi) = PSD_POINTS_RANGE;
    if !(lo..=hi).contains(&psd_table.len()) {
        return Err(bad(cmd, format!("`analysis.psd_table` must have {lo}..={hi} breakpoints `[frequency_hz, g^2/Hz]`")));
    }
    for (i, [f, level]) in psd_table.iter().enumerate() {
        if !f.is_finite() || *f < 0.0 {
            return Err(bad(cmd, format!("`analysis.psd_table[{i}]` frequency must be finite and >= 0 Hz")));
        }
        if !level.is_finite() || *level < 0.0 {
            return Err(bad(cmd, format!("`analysis.psd_table[{i}]` level must be finite and >= 0 g^2/Hz")));
        }
        if let Some(prev) = i.checked_sub(1).and_then(|j| psd_table.get(j))
            && *f <= prev[0]
        {
            return Err(bad(cmd, format!("`analysis.psd_table` frequencies must strictly ascend (breakpoint {i})")));
        }
    }
    if !psd_table.iter().any(|[_, level]| *level > 0.0) {
        return Err(bad(cmd, "`analysis.psd_table` needs at least one level above 0 g^2/Hz"));
    }
    if !(1..=MAX_PSD_MODES).contains(&max_modes) {
        return Err(bad(cmd, format!("`analysis.max_modes` must be in 1..={MAX_PSD_MODES}")));
    }
    Ok(())
}

/// The numeric settings of a CFD study, gathered for [`validate_cfd`].
struct CfdSettings {
    inlet_velocity_m_s: f64,
    outlet_pressure_pa: f64,
    fluid_density_kg_m3: f64,
    fluid_viscosity_pa_s: f64,
    fluid_conductivity_w_m_k: f64,
    fluid_specific_heat_j_kg_k: f64,
    cell_size_m: f64,
    max_steps: u32,
    thermal_coupling: bool,
    inlet_temp_c: f64,
    solid_heat_power_w: f64,
}

/// CFD settings: a finite inlet speed in `(0, 200]` m/s, a finite outlet gauge pressure in
/// `[-1e7, 1e7]` Pa, a positive finite fluid density and viscosity, a finite cell size `>= 0`
/// (`0` picks one automatically) and `50..=50000` steps. With thermal coupling the fluid's
/// conductivity and specific heat must be positive and finite, the inlet temperature in
/// `[-273.15, 5000]` °C and the solid heat power finite and `>= 0` W. A CFD study needs no
/// supports or loads: the flow domain and the heat power are its boundary conditions.
fn validate_cfd(cmd: &str, c: &CfdSettings) -> Result<()> {
    if !c.inlet_velocity_m_s.is_finite() || c.inlet_velocity_m_s <= 0.0 || c.inlet_velocity_m_s > MAX_CFD_INLET_VELOCITY_M_S {
        return Err(bad(cmd, format!("`analysis.inlet_velocity_m_s` must be finite and in (0, {MAX_CFD_INLET_VELOCITY_M_S}] m/s")));
    }
    if !c.outlet_pressure_pa.is_finite() || c.outlet_pressure_pa.abs() > MAX_CFD_OUTLET_PRESSURE_PA {
        return Err(bad(
            cmd,
            format!("`analysis.outlet_pressure_pa` must be finite and in [-{MAX_CFD_OUTLET_PRESSURE_PA}, {MAX_CFD_OUTLET_PRESSURE_PA}] Pa"),
        ));
    }
    if !c.fluid_density_kg_m3.is_finite() || c.fluid_density_kg_m3 <= 0.0 {
        return Err(bad(cmd, "`analysis.fluid_density_kg_m3` must be finite and > 0 kg/m^3"));
    }
    if !c.fluid_viscosity_pa_s.is_finite() || c.fluid_viscosity_pa_s <= 0.0 {
        return Err(bad(cmd, "`analysis.fluid_viscosity_pa_s` must be finite and > 0 Pa*s"));
    }
    if !c.cell_size_m.is_finite() || c.cell_size_m < 0.0 {
        return Err(bad(cmd, "`analysis.cell_size_m` must be finite and >= 0 m (0 picks one automatically)"));
    }
    let (lo, hi) = CFD_STEPS_RANGE;
    if !(lo..=hi).contains(&c.max_steps) {
        return Err(bad(cmd, format!("`analysis.max_steps` must be in {lo}..={hi}")));
    }
    if !c.thermal_coupling {
        return Ok(());
    }
    if !c.fluid_conductivity_w_m_k.is_finite() || c.fluid_conductivity_w_m_k <= 0.0 {
        return Err(bad(cmd, "`analysis.fluid_conductivity_w_m_k` must be finite and > 0 W/(m*K) with thermal coupling"));
    }
    if !c.fluid_specific_heat_j_kg_k.is_finite() || c.fluid_specific_heat_j_kg_k <= 0.0 {
        return Err(bad(cmd, "`analysis.fluid_specific_heat_j_kg_k` must be finite and > 0 J/(kg*K) with thermal coupling"));
    }
    if !c.inlet_temp_c.is_finite() || !(MIN_TEMPERATURE_C..=MAX_CFD_INLET_TEMP_C).contains(&c.inlet_temp_c) {
        return Err(bad(cmd, format!("`analysis.inlet_temp_c` must be finite and in [{MIN_TEMPERATURE_C}, {MAX_CFD_INLET_TEMP_C}] degC")));
    }
    if !c.solid_heat_power_w.is_finite() || c.solid_heat_power_w < 0.0 {
        return Err(bad(cmd, "`analysis.solid_heat_power_w` must be finite and >= 0 W"));
    }
    Ok(())
}

/// The hint a CFD study with inlet or outlet faces in external mode gets.
pub const CFD_PORTS_NEED_INTERNAL: &str = "`analysis.inlet_faces` and `analysis.outlet_faces` pick the openings of internal flow; an external \
     (wind tunnel) study takes its inlet and outlet from the flow axis: set `analysis.mode` to `internal` or clear the faces";

/// The inlet and outlet openings of a CFD study (`analysis`, on a study of `n_bodies`): internal
/// flow only; each port's list at most [`MAX_FACES_PER_ITEM`] non-empty names, or body-qualified
/// references (which replace that port's names) each on one of the study's bodies, with none
/// repeated; and no opening both an inlet and an outlet. The same face name on two bodies is two
/// openings, so references compare body and face.
fn validate_cfd_ports(cmd: &str, analysis: &WireAnalysisType, n_bodies: usize) -> Result<()> {
    let WireAnalysisType::CfdFlow { mode, inlet_faces, outlet_faces, inlet_face_refs, outlet_face_refs, .. } = analysis else {
        return Ok(());
    };
    if inlet_faces.is_empty() && outlet_faces.is_empty() && inlet_face_refs.is_empty() && outlet_face_refs.is_empty() {
        return Ok(());
    }
    if *mode == fx_fea_types::WireFlowMode::External {
        return Err(bad(cmd, CFD_PORTS_NEED_INTERNAL));
    }
    for (field, faces, refs_field, refs) in [
        ("analysis.inlet_faces", inlet_faces, "analysis.inlet_face_refs", inlet_face_refs),
        ("analysis.outlet_faces", outlet_faces, "analysis.outlet_face_refs", outlet_face_refs),
    ] {
        if faces.len() > MAX_FACES_PER_ITEM {
            return Err(bad(cmd, format!("`{field}` may list at most {MAX_FACES_PER_ITEM} faces")));
        }
        for name in faces {
            validate_non_empty_text(cmd, field, name)?;
        }
        validate_face_refs(cmd, refs_field, refs, n_bodies)?;
        if let Some(twice) = refs.iter().enumerate().find_map(|(i, r)| refs.iter().take(i).any(|o| o == r).then_some(r)) {
            return Err(bad(cmd, format!("`{refs_field}` lists face `{}` on body #{} twice", twice.face, twice.body)));
        }
        // Names only count for a port without references (the worker resolves them on body 0).
        if refs.is_empty()
            && let Some(name) = faces.iter().enumerate().find_map(|(i, n)| faces.iter().take(i).any(|o| o == n).then_some(n))
        {
            return Err(bad(cmd, format!("`{field}` lists `{name}` twice")));
        }
    }
    // Each port's openings as the worker resolves them: references, else names on body 0.
    let resolved = |faces: &[String], refs: &[WireFaceRef]| -> Vec<WireFaceRef> {
        if refs.is_empty() { faces.iter().map(|f| WireFaceRef { body: 0, face: f.clone() }).collect() } else { refs.to_vec() }
    };
    let outlets = resolved(outlet_faces, outlet_face_refs);
    if let Some(both) = resolved(inlet_faces, inlet_face_refs).into_iter().find(|f| outlets.contains(f)) {
        let on = if n_bodies > 1 { format!(" on body #{}", both.body) } else { String::new() };
        return Err(bad(cmd, format!("face `{}`{on} is both an inlet and an outlet: a face can only be one of them", both.face)));
    }
    Ok(())
}

/// Drop the bolt preload names of a nonlinear static study that no longer name one of its loads.
pub(crate) fn prune_preload_loads(study: &mut FeaStudy) {
    let names: Vec<String> = study.loads.iter().map(|l| l.name().to_owned()).collect();
    if let WireAnalysisType::NonlinearStatic { preload_loads, .. } = &mut study.analysis {
        preload_loads.retain(|n| names.iter().any(|m| m == n));
    }
}

/// Validate the bolt preload selection of a nonlinear static study: every selected preload name
/// must uniquely match **exactly one** load in `study.loads`, and that load must be mechanical.
/// Rejects missing names, duplicate names in `preload_loads`, duplicate load names in
/// `study.loads` (including mechanical + thermal sharing one name in either row order), and
/// thermal loads.
///
/// # Errors
/// Returns a message naming the invalid, thermal, or ambiguous preload selection.
pub fn validate_preload_load_names(study: &FeaStudy) -> std::result::Result<(), String> {
    let WireAnalysisType::NonlinearStatic { preload_loads, .. } = &study.analysis else {
        return Ok(());
    };
    if preload_loads.len() > MAX_BC_OR_LOADS {
        return Err(format!("`analysis.preload_loads` may list at most {MAX_BC_OR_LOADS} loads"));
    }
    for (i, name) in preload_loads.iter().enumerate() {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN || trimmed.chars().any(char::is_control) {
            return Err(format!("`analysis.preload_loads` must be 1..={MAX_NAME_LEN} non-control characters"));
        }
        if preload_loads.iter().take(i).any(|other| other == name) {
            return Err(format!("`analysis.preload_loads` lists `{name}` twice"));
        }
        let exact_matches: Vec<&WireLoad> = study.loads.iter().filter(|l| l.name() == name).collect();
        if exact_matches.is_empty() {
            return Err(format!("`analysis.preload_loads` names `{name}`, which is not a load of the study"));
        }
        let trimmed_matches: Vec<&WireLoad> = study.loads.iter().filter(|l| l.name().trim() == trimmed).collect();
        if trimmed_matches.len() > 1 {
            return Err(format!(
                "`analysis.preload_loads` names `{name}`, which matches {} loads in the study: \
                 each preloaded load must uniquely identify one mechanical load (rename duplicate loads first)",
                trimmed_matches.len()
            ));
        }
        if let Some(load) = exact_matches.first()
            && load.is_thermal()
        {
            return Err(format!(
                "`analysis.preload_loads` names `{name}`, which is a thermal load: \
                 only mechanical loads can be selected as bolt preloads in a nonlinear static study"
            ));
        }
    }
    Ok(())
}

/// Every bolt preload name of a nonlinear static study must uniquely identify one mechanical load.
fn validate_preload_loads(cmd: &str, study: &FeaStudy) -> Result<()> {
    validate_preload_load_names(study).map_err(|msg| bad(cmd, msg))
}

/// Transient thermal settings: an end time in `(0, 1e9]` s, a time step in `(0, end_time]` with
/// at most [`MAX_TRANSIENT_STEPS`] steps, a valid initial temperature and θ in `[0.5, 1]`.
fn validate_transient(cmd: &str, end_time_s: f64, dt_s: f64, initial_temp_c: f64, theta: f64) -> Result<()> {
    if !end_time_s.is_finite() || end_time_s <= 0.0 || end_time_s > MAX_TRANSIENT_END_TIME_S {
        return Err(bad(cmd, "`analysis.end_time_s` must be finite and in (0, 1e9] s"));
    }
    if !dt_s.is_finite() || dt_s <= 0.0 || dt_s > end_time_s {
        return Err(bad(cmd, "`analysis.dt_s` must be finite and in (0, `analysis.end_time_s`] s"));
    }
    if end_time_s / dt_s > MAX_TRANSIENT_STEPS {
        return Err(bad(cmd, format!("`analysis.end_time_s / analysis.dt_s` must be at most {MAX_TRANSIENT_STEPS} time steps")));
    }
    if !valid_temperature_c(initial_temp_c) {
        return Err(bad(cmd, "`analysis.initial_temp_c` must be finite and in [-273.15, 10000] degC"));
    }
    if !theta.is_finite() || !(THETA_RANGE.0..=THETA_RANGE.1).contains(&theta) {
        return Err(bad(cmd, "`analysis.theta` must be finite and in [0.5, 1] (0.5 Crank-Nicolson, 1 backward Euler)"));
    }
    Ok(())
}

/// Harmonic sweep settings: `0 < start_hz <= stop_hz <= 1e8`, `1..=`[`MAX_HARMONIC_POINTS`]
/// points (exactly one for a single frequency, at least two for a range) and a damping ratio in
/// `[0, 1]`. Loads may still be empty here; [`check_analysis_ready`] refuses an unloaded solve.
fn validate_harmonic(cmd: &str, start_hz: f64, stop_hz: f64, points: u32, damping_ratio: f64) -> Result<()> {
    if !start_hz.is_finite() || start_hz <= 0.0 || start_hz > MAX_HARMONIC_HZ {
        return Err(bad(cmd, "`analysis.start_hz` must be finite and in (0, 1e8] Hz"));
    }
    if !stop_hz.is_finite() || stop_hz < start_hz || stop_hz > MAX_HARMONIC_HZ {
        return Err(bad(cmd, "`analysis.stop_hz` must be finite and in [`analysis.start_hz`, 1e8] Hz"));
    }
    if !(1..=MAX_HARMONIC_POINTS).contains(&points) {
        return Err(bad(cmd, format!("`analysis.points` must be in 1..={MAX_HARMONIC_POINTS}")));
    }
    if start_hz == stop_hz && points != 1 {
        return Err(bad(cmd, "`analysis.points` must be 1 when `analysis.start_hz` equals `analysis.stop_hz`"));
    }
    if start_hz < stop_hz && points < 2 {
        return Err(bad(cmd, "`analysis.points` must be at least 2 for a frequency range"));
    }
    if !damping_ratio.is_finite() || !(0.0..=1.0).contains(&damping_ratio) {
        return Err(bad(cmd, "`analysis.damping_ratio` must be finite and in [0, 1]"));
    }
    Ok(())
}

/// Topology optimization settings: a kept volume fraction in `(0.05, 0.95]`, a penalty in
/// `[1, 5]`, a filter radius in `[0, 10]` m (`0` picks one from the mesh) and
/// `1..=`[`MAX_TOPOLOGY_ITERATIONS`] iterations and a minimum member thickness in `[0, 10]` m
/// (`0` sets none). Loads and supports may still be empty here; [`check_analysis_ready`]
/// refuses an unloaded or unsupported solve, and the worker refuses a minimum thickness as
/// large as the part it is given.
fn validate_topology(
    cmd: &str,
    volume_fraction: f64,
    penalty: f64,
    filter_radius_m: f64,
    max_iterations: u32,
    min_member_thickness_m: f64,
) -> Result<()> {
    let (lo, hi) = TOPOLOGY_VOLUME_FRACTION_RANGE;
    if !volume_fraction.is_finite() || volume_fraction <= lo || volume_fraction > hi {
        return Err(bad(cmd, format!("`analysis.volume_fraction` must be finite and in ({lo}, {hi}]")));
    }
    let (lo, hi) = TOPOLOGY_PENALTY_RANGE;
    if !penalty.is_finite() || !(lo..=hi).contains(&penalty) {
        return Err(bad(cmd, format!("`analysis.penalty` must be finite and in [{lo}, {hi}]")));
    }
    if !filter_radius_m.is_finite() || !(0.0..=MAX_TOPOLOGY_FILTER_RADIUS_M).contains(&filter_radius_m) {
        return Err(bad(
            cmd,
            format!("`analysis.filter_radius_m` must be finite and in [0, {MAX_TOPOLOGY_FILTER_RADIUS_M}] m (0 picks one from the mesh)"),
        ));
    }
    if !(1..=MAX_TOPOLOGY_ITERATIONS).contains(&max_iterations) {
        return Err(bad(cmd, format!("`analysis.max_iterations` must be in 1..={MAX_TOPOLOGY_ITERATIONS}")));
    }
    if !min_member_thickness_m.is_finite() || !(0.0..=MAX_TOPOLOGY_FILTER_RADIUS_M).contains(&min_member_thickness_m) {
        return Err(bad(
            cmd,
            format!("`analysis.min_member_thickness_m` must be finite and in [0, {MAX_TOPOLOGY_FILTER_RADIUS_M}] m (0 sets no minimum thickness)"),
        ));
    }
    Ok(())
}

/// Match the worker's active mechanical loads. A drop with no gravity load uses the
/// worker's default gravity toward the floor, so an explicit zero cannot turn it off.
fn zero_gravity_error(study: &FeaStudy) -> Option<(&str, String)> {
    if !study.analysis.uses_structural() || study.analysis.is_modal() || study.analysis.is_random_vibration() {
        return None;
    }
    study.loads.iter().find_map(|load| match load {
        WireLoad::Gravity { name, acceleration_m_s2 } if !non_zero(acceleration_m_s2) => {
            Some((name.as_str(), format!("gravity load `{name}` needs at least one non-zero acceleration component to define its direction")))
        }
        _ => None,
    })
}

fn validate_study(cmd: &str, study: &FeaStudy) -> Result<()> {
    validate_study_fields(cmd, study)?;
    if let Some((_, message)) = zero_gravity_error(study) {
        return Err(bad(cmd, message));
    }
    Ok(())
}

fn validate_study_fields(cmd: &str, study: &FeaStudy) -> Result<()> {
    validate_non_empty_text(cmd, "id", &study.id)?;
    validate_non_empty_text(cmd, "name", &study.name)?;
    validate_non_empty_text(cmd, "body", &study.body)?;
    validate_material(cmd, &study.material)?;
    let n_bodies = study.bodies.len().max(1);
    validate_mesh(cmd, &study.mesh, n_bodies)?;
    validate_constraints(cmd, &study.constraints, n_bodies)?;
    validate_loads(cmd, &study.loads, n_bodies)?;
    validate_limits(cmd, &study.limits)?;
    validate_analysis(cmd, &study.analysis)?;
    validate_cfd_ports(cmd, &study.analysis, n_bodies)?;
    validate_study_bodies(cmd, &study.bodies)?;
    validate_ties(cmd, &study.ties, study.bodies.len())?;
    validate_contacts(cmd, &study.contacts, study.bodies.len(), &study.analysis)?;
    if study.analysis.is_topology() && (study.is_multibody() || study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some())) {
        return Err(bad(cmd, TOPOLOGY_NEEDS_SINGLE_SOLID));
    }
    if study.analysis.is_drop_test() && (study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some())) {
        return Err(bad(cmd, DROP_NEEDS_SOLID));
    }
    if study.analysis.is_cfd() && (study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some())) {
        return Err(bad(cmd, CFD_NEEDS_SOLID));
    }
    validate_preload_loads(cmd, study)?;
    if let Some(fatigue) = &study.fatigue {
        validate_fatigue(cmd, fatigue, &study.analysis)?;
        if let Some(problem) = fatigue_cycle::constant_problem(study) {
            return Err(bad(cmd, problem));
        }
    }
    if let Some(shell) = &study.shell {
        if study.is_multibody() {
            return Err(bad(cmd, "`shell` idealizes a single-body study: set `bodies[i].shell` on a multi-body study"));
        }
        validate_shell(cmd, "shell", shell)?;
    }
    Ok(())
}

/// Whether `analysis` ends in a static stress result a fatigue (S–N) evaluation can read.
#[must_use]
pub fn supports_fatigue(analysis: &WireAnalysisType) -> bool {
    analysis.is_static() || analysis.is_thermal_stress() || analysis.is_nonlinear()
}

/// What is wrong with a fatigue (S–N) evaluation, if anything: `R` in `[-2, 0.99]`,
/// `0 < Se <= Sut`, the S–N knee past 10³ cycles and a positive design life, all finite, a
/// measured curve that falls from point to point between `Sut` and `Se`, and a scatter in range.
#[must_use]
pub fn fatigue_problem(fatigue: &WireFatigueConfig) -> Option<String> {
    let (lo, hi) = FATIGUE_LOAD_RATIO_RANGE;
    if !fatigue.load_ratio.is_finite() || !(lo..=hi).contains(&fatigue.load_ratio) {
        return Some(format!(
            "`fatigue.load_ratio` must be finite and in [{lo}, {hi}]. For a ratio outside it, solve the end of the cycle with the larger load \
             and give 1/R"
        ));
    }
    if !fatigue.ultimate_pa.is_finite() || fatigue.ultimate_pa <= 0.0 {
        return Some("`fatigue.ultimate_pa` must be a finite positive stress (Pa)".into());
    }
    if !fatigue.endurance_pa.is_finite() || fatigue.endurance_pa <= 0.0 || fatigue.endurance_pa > fatigue.ultimate_pa {
        return Some("`fatigue.endurance_pa` must be finite, positive and at most `fatigue.ultimate_pa`".into());
    }
    if !fatigue.endurance_cycles.is_finite() || fatigue.endurance_cycles <= MIN_ENDURANCE_CYCLES {
        return Some(format!("`fatigue.endurance_cycles` must be finite and above {MIN_ENDURANCE_CYCLES}"));
    }
    if !fatigue.design_cycles.is_finite() || fatigue.design_cycles <= 0.0 {
        return Some("`fatigue.design_cycles` must be finite and positive".into());
    }
    let curve = &fatigue.sn_curve;
    if let Some(scatter) = &fatigue.scatter
        && let Some(problem) = scatter_problem(scatter)
    {
        return Some(problem);
    }
    let (Some(first), Some(last)) = (curve.first(), curve.last()) else {
        // Without a falling curve no stress reduction stands for a shorter life.
        return (fatigue.scatter.is_some() && fatigue.endurance_pa >= ASSUMED_CURVE_START * fatigue.ultimate_pa)
            .then(|| "`fatigue.scatter` needs a measured curve, or an `endurance_pa` below 0.9 of `ultimate_pa`".into());
    };
    if !(2..=MAX_SN_POINTS).contains(&curve.len()) {
        return Some(format!("`fatigue.sn_curve` needs 2 to {MAX_SN_POINTS} points"));
    }
    if curve.iter().any(|p| !(p.cycles.is_finite() && p.cycles >= 1.0 && p.amplitude_pa.is_finite() && p.amplitude_pa > 0.0)) {
        return Some("each `fatigue.sn_curve` point needs at least one cycle and a positive amplitude (Pa)".into());
    }
    if !curve.is_sorted_by(|a, b| a.cycles < b.cycles && a.amplitude_pa > b.amplitude_pa) {
        return Some("`fatigue.sn_curve` must go up in cycles and down in amplitude".into());
    }
    if first.amplitude_pa > fatigue.ultimate_pa || last.amplitude_pa < fatigue.endurance_pa {
        return Some("`fatigue.sn_curve` amplitudes must lie between `fatigue.endurance_pa` and `fatigue.ultimate_pa`".into());
    }
    None
}

/// What is wrong with the scatter of a fatigue evaluation, if anything.
fn scatter_problem(scatter: &WireFatigueScatter) -> Option<String> {
    let (lo, hi) = SURVIVAL_PERCENT_RANGE;
    if !(scatter.log_life_sd.is_finite() && scatter.log_life_sd > 0.0 && scatter.log_life_sd <= MAX_LOG_LIFE_SD) {
        return Some(format!("`fatigue.scatter.log_life_sd` must be above 0 and at most {MAX_LOG_LIFE_SD}"));
    }
    if !(lo..=hi).contains(&scatter.survival_percent) {
        return Some(format!("`fatigue.scatter.survival_percent` must be in [{lo}, {hi}]"));
    }
    if scatter.tests.is_some_and(|n| n < MIN_SCATTER_TESTS) {
        return Some(format!("`fatigue.scatter.tests` must be at least {MIN_SCATTER_TESTS}"));
    }
    None
}

/// Refuses bad fatigue settings ([`fatigue_problem`]) and studies without a stress result.
fn validate_fatigue(cmd: &str, fatigue: &WireFatigueConfig, analysis: &WireAnalysisType) -> Result<()> {
    if !supports_fatigue(analysis) {
        return Err(bad(cmd, FATIGUE_NEEDS_STRESS));
    }
    fatigue_problem(fatigue).map_or(Ok(()), |problem| Err(bad(cmd, problem)))
}

/// A thin-wall shell section: thickness in `(0, 10]` m, offset in `[-0.5, 0.5]`, at most
/// [`MAX_FACES_PER_ITEM`] distinct, non-empty face names (each must exist on its body: checked
/// with the other face bindings when the study is solved).
fn validate_shell(cmd: &str, field: &str, shell: &WireShellSection) -> Result<()> {
    if !shell.thickness_m.is_finite() || shell.thickness_m <= 0.0 || shell.thickness_m > MAX_SHELL_THICKNESS_M {
        return Err(bad(cmd, format!("`{field}.thickness_m` must be finite and in (0, {MAX_SHELL_THICKNESS_M}] m")));
    }
    let (lo, hi) = SHELL_OFFSET_RANGE;
    if !shell.offset.is_finite() || !(lo..=hi).contains(&shell.offset) {
        return Err(bad(cmd, format!("`{field}.offset` must be finite and in [{lo}, {hi}]")));
    }
    if shell.face_names.len() > MAX_FACES_PER_ITEM {
        return Err(bad(cmd, format!("`{field}.face_names` may list at most {MAX_FACES_PER_ITEM} faces")));
    }
    for (i, name) in shell.face_names.iter().enumerate() {
        validate_non_empty_text(cmd, &format!("{field}.face_names"), name)?;
        if shell.face_names.iter().take(i).any(|other| other == name) {
            return Err(bad(cmd, format!("`{field}.face_names` lists `{name}` twice")));
        }
    }
    Ok(())
}

/// Unilateral contact pairs: unique names, faces of two different bodies, a friction coefficient
/// in `[0, 2]` and an optional penalty scale in `[1e-4, 1e4]`, on a multi-body nonlinear static
/// study only.
fn validate_contacts(cmd: &str, contacts: &[WireContact], n_bodies: usize, analysis: &WireAnalysisType) -> Result<()> {
    if contacts.is_empty() {
        return Ok(());
    }
    if n_bodies < 2 || !analysis.is_nonlinear() {
        return Err(bad(cmd, CONTACTS_NEED_NONLINEAR));
    }
    if contacts.len() > MAX_BC_OR_LOADS {
        return Err(bad(cmd, format!("at most {MAX_BC_OR_LOADS} contact pairs are allowed")));
    }
    for (i, contact) in contacts.iter().enumerate() {
        validate_non_empty_text(cmd, "contacts.name", &contact.name)?;
        if contacts.iter().take(i).any(|other| other.name.trim() == contact.name.trim()) {
            return Err(bad(cmd, format!("contact pair `{}` is listed twice", contact.name.trim())));
        }
        if contact.main.is_empty() || contact.secondary.is_empty() {
            return Err(bad(cmd, format!("contact pair `{}` needs at least one main and one secondary face", contact.name)));
        }
        validate_face_refs(cmd, "contacts.main", &contact.main, n_bodies)?;
        validate_face_refs(cmd, "contacts.secondary", &contact.secondary, n_bodies)?;
        if contact.main.iter().any(|m| contact.secondary.iter().any(|s| s.body == m.body)) {
            return Err(bad(cmd, format!("contact pair `{}` must join faces of two different bodies", contact.name)));
        }
        let (lo, hi) = CONTACT_FRICTION_RANGE;
        if !contact.friction.is_finite() || !(lo..=hi).contains(&contact.friction) {
            return Err(bad(cmd, format!("`contacts.friction` must be finite and in [{lo}, {hi}]")));
        }
        if let Some(scale) = contact.penalty_scale {
            let (lo, hi) = CONTACT_PENALTY_SCALE_RANGE;
            if !scale.is_finite() || !(lo..=hi).contains(&scale) {
                return Err(bad(cmd, format!("`contacts.penalty_scale` must be finite and in [{lo}, {hi}]")));
            }
        }
    }
    Ok(())
}

/// A multi-body study's bodies: at most [`MAX_STUDY_BODIES`], distinct keys, valid overrides.
fn validate_study_bodies(cmd: &str, bodies: &[FeaStudyBody]) -> Result<()> {
    if bodies.len() > MAX_STUDY_BODIES {
        return Err(bad(cmd, format!("at most {MAX_STUDY_BODIES} bodies may take part in one study")));
    }
    for (i, body) in bodies.iter().enumerate() {
        validate_non_empty_text(cmd, "bodies.key.definition", &body.key.definition)?;
        if body.key.occurrence_path.len() > MAX_OCCURRENCE_DEPTH {
            return Err(bad(cmd, format!("`bodies.key.occurrence_path` may be at most {MAX_OCCURRENCE_DEPTH} levels deep")));
        }
        if !body.label.is_empty() {
            validate_non_empty_text(cmd, "bodies.label", &body.label)?;
        }
        if let Some(m) = &body.material {
            validate_material(cmd, m)?;
        }
        if let Some(mesh) = &body.mesh {
            if !mesh.local_sizes.is_empty() {
                return Err(bad(cmd, "`bodies.mesh.local_sizes` is not supported: refine faces with the study's `mesh.local_sizes` and `face_refs`"));
            }
            validate_mesh(cmd, mesh, 1)?;
        }
        if let Some(shell) = &body.shell {
            validate_shell(cmd, "bodies.shell", shell)?;
        }
        if bodies.iter().take(i).any(|other| other.key == body.key) {
            return Err(bad(cmd, format!("body `{}` is listed twice", body.key.definition)));
        }
    }
    Ok(())
}

/// Bonded ties: each joins faces of different bodies of the study (both sides on one body each).
fn validate_ties(cmd: &str, ties: &[WireTie], n_bodies: usize) -> Result<()> {
    if ties.is_empty() {
        return Ok(());
    }
    if n_bodies < 2 {
        return Err(bad(cmd, "ties need a study with at least two `bodies`"));
    }
    if ties.len() > MAX_BC_OR_LOADS {
        return Err(bad(cmd, format!("at most {MAX_BC_OR_LOADS} ties are allowed")));
    }
    for tie in ties {
        validate_non_empty_text(cmd, "ties.name", &tie.name)?;
        if tie.main.is_empty() || tie.secondary.is_empty() {
            return Err(bad(cmd, format!("tie `{}` needs at least one main and one secondary face", tie.name)));
        }
        validate_face_refs(cmd, "ties.main", &tie.main, n_bodies)?;
        validate_face_refs(cmd, "ties.secondary", &tie.secondary, n_bodies)?;
        if tie.main.iter().any(|m| tie.secondary.iter().any(|s| s.body == m.body)) {
            return Err(bad(cmd, format!("tie `{}` must join faces of two different bodies", tie.name)));
        }
        if let Some(tol) = tie.position_tolerance_m
            && (!tol.is_finite() || tol <= 0.0 || tol > MAX_TIE_TOLERANCE_M)
        {
            return Err(bad(cmd, format!("`ties.position_tolerance_m` must be finite and in (0, {MAX_TIE_TOLERANCE_M}] m")));
        }
    }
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
    let worker_unavailable_reason = probe.unavailable_reason();
    reply(
        PING_CMD,
        SimPingResult {
            status: "ok".to_owned(),
            protocol_version: PROTOCOL_VERSION,
            worker_available: probe.worker_available,
            worker_path: probe.worker_path,
            worker_info: probe.worker_info,
            worker_unavailable_reason,
            cache_dir: probe.cache_dir,
            param_warnings: Vec::new(),
        },
    )
}

fn run_study_list(s: &mut Session, p: &Value) -> Result<Value> {
    let _params: SimStudyListParams = parse_params(LIST_CMD, p)?;
    let (mut data, metadata_bytes) = read_workspace_data(LIST_CMD, s)?;
    // Show what each study runs with; the stored studies keep their form until they are next
    // edited (listing never changes the document).
    let param_warnings = data.studies.iter_mut().filter_map(|st| st.analysis.resolve_drop_velocity_mode(&st.id)).collect();
    reply(LIST_CMD, SimStudyListResult { version: data.version, studies: data.studies, metadata_bytes, param_warnings })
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
    let bodies: Vec<FeaStudyBody> = params.bodies.unwrap_or_default().into_iter().map(|b| b.into_study_body(use_cad_material)).collect();
    let body = match params.body {
        Some(b) => b.trim().to_owned(),
        None => {
            bodies.first().map(|b| if b.label.trim().is_empty() { b.key.definition.clone() } else { b.label.trim().to_owned() }).unwrap_or_default()
        }
    };
    if body.is_empty() {
        return Err(bad(CREATE_CMD, "`body` is required (or `bodies` for a multi-body study)"));
    }
    let mut study = FeaStudy {
        fatigue: params.fatigue,
        fatigue_materials: None,
        shell: params.shell,
        id,
        name: params.name.trim().to_owned(),
        body,
        material,
        mesh: params.mesh.unwrap_or_default(),
        constraints: params.constraints,
        loads: params.loads,
        limits: params.limits.unwrap_or_default(),
        use_cad_material,
        analysis: params.analysis.unwrap_or_default(),
        bodies,
        ties: params.ties.unwrap_or_default(),
        contacts: params.contacts.unwrap_or_default(),
    };
    // The stored study says how its drop velocity runs (none given: the older rule, reported).
    let mut param_warnings: Vec<String> = study.analysis.resolve_drop_velocity_mode(&study.id).into_iter().collect();
    if study.fatigue.is_some() {
        let materials = solve_materials(s, &study);
        param_warnings.extend(settle_fatigue(p, None, &mut study, &materials));
        bind_fatigue_materials(&materials, None, &mut study, false)?;
    }
    validate_study(CREATE_CMD, &study)?;

    data.studies.push(study.clone());
    let metadata_bytes = write_workspace_data(CREATE_CMD, s, &data)?;
    sync_single_body_bindings(CREATE_CMD, s, &data, Some((&study, true)), None)?;
    reply(CREATE_CMD, SimStudyCreateResult { study, study_count: data.studies.len(), metadata_bytes, param_warnings })
}

/// Locate which entry of multi-body `study` a named collapse (`bodies: []` with `body: requested`)
/// refers to: matches live placement key first, falling back to an unambiguous stored body label
/// only when no live body answers to `requested`. Rejects unrelated or ambiguous body names so a
/// collapse never silently pairs one copy's placement with another copy's material, shell or loads.
fn resolve_collapse_body_index(cmd: &str, study: &FeaStudy, live: &[assembly::LiveBodyEntry], requested: &str) -> Result<usize> {
    validate_non_empty_text(cmd, "body", requested)?;
    if let Some(entry) = live.iter().find(|e| e.world_name == requested) {
        if let Some(idx) = study.bodies.iter().position(|b| b.key == entry.key) {
            return Ok(idx);
        }
        return Err(bad(
            cmd,
            format!(
                "cannot collapse multi-body study `{}` onto `{requested}`: that body is not in the study's `bodies` list \
                 (collapse onto one of the study's bodies first, or update `body` in a separate step)",
                study.id
            ),
        ));
    }
    let matches: Vec<usize> = (0..study.bodies.len()).filter(|&i| assembly::study_body_label(study, i) == requested).collect();
    match matches.as_slice() {
        [idx] => Ok(*idx),
        [] => {
            Err(bad(cmd, format!("cannot collapse multi-body study `{}` onto `{requested}`: no body in the study matches `{requested}`", study.id)))
        }
        _ => Err(bad(
            cmd,
            format!("cannot collapse multi-body study `{}` onto `{requested}`: multiple bodies in the study share that label", study.id),
        )),
    }
}

fn run_study_update(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimStudyUpdateParams = parse_params(UPDATE_CMD, p)?;
    validate_non_empty_text(UPDATE_CMD, "id", &params.id)?;
    let (mut data, _) = read_workspace_data(UPDATE_CMD, s)?;
    let idx = data.studies.iter().position(|st| st.id == params.id).ok_or_else(|| bad(UPDATE_CMD, format!("no study `{}`", params.id)))?;

    let mut updated =
        data.studies.get(idx).cloned().ok_or_else(|| EngineError::Internal(UPDATE_CMD.to_owned(), "study index out of range".into()))?;
    if params.fatigue.is_some() && params.clear_fatigue.unwrap_or(false) {
        return Err(bad(UPDATE_CMD, "give either `fatigue` or `clear_fatigue`, not both"));
    }
    if params.shell.is_some() && params.clear_shell.unwrap_or(false) {
        return Err(bad(UPDATE_CMD, "give either `shell` or `clear_shell`, not both"));
    }
    let was_multibody = updated.is_multibody();
    let live_bodies = assembly::list_live_bodies(&s.doc, &s.model.state());
    let pre_single_body_key = assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&updated).cloned();
    // New bodies first: what is bound to a body follows it by key, and what was only on a body
    // that is gone goes too (as the panel's body removal does). Items the update gives itself
    // replace the remapped ones below, so only the others are reported.
    let mut param_warnings = Vec::new();
    // A multi-body study made single-body again (an empty `bodies`) stays bound by key to its
    // retained placement: body 0 when `body` is omitted, or the requested study body when `body`
    // is given (contradictory/unrelated names are refused before mapping any settings).
    let mut collapse_key = None;
    let collapsed_from_multibody = was_multibody && params.bodies.as_ref().is_some_and(Vec::is_empty);
    if let Some(body_inputs) = params.bodies {
        let effective_study_use_cad = params.use_cad_material.unwrap_or(updated.use_cad_material);
        let resolved_bodies: Vec<FeaStudyBody> = body_inputs
            .into_iter()
            .map(|input| {
                let inherited = if params.use_cad_material.is_some() {
                    effective_study_use_cad
                } else {
                    updated
                        .bodies
                        .iter()
                        .find(|existing| existing.key == input.key)
                        .map_or(effective_study_use_cad, |existing| existing.use_cad_material)
                };
                input.into_study_body(inherited)
            })
            .collect();
        let mut collapse_index = None;
        let mut single_key = None;
        if collapsed_from_multibody {
            let retain_idx = match params.body.as_deref() {
                Some(requested) => resolve_collapse_body_index(UPDATE_CMD, &updated, &live_bodies, requested.trim())?,
                None => 0,
            };
            collapse_index = Some(retain_idx);
            collapse_key = updated.bodies.get(retain_idx).map(|b| b.key.clone());
        } else if !was_multibody && !resolved_bodies.is_empty() {
            single_key = pre_single_body_key.clone().or_else(|| live_bodies.iter().find(|e| e.world_name == updated.body).map(|e| e.key.clone()));
            if params.clear_shell.unwrap_or(false) {
                updated.shell = None;
            }
        }
        let removal = assembly::with_bodies_report_for(&updated, resolved_bodies, single_key.as_ref(), collapse_index);
        let given = |what: &str| match what.split(' ').next().unwrap_or_default() {
            "support" | "temperature" => params.constraints.is_some(),
            "load" | "heat" => params.loads.is_some(),
            "refinement" => params.mesh.is_some(),
            "tie" => params.ties.is_some(),
            "contact" => params.contacts.is_some(),
            "shell" => params.shell.is_some() || params.clear_shell.unwrap_or(false),
            _ => params.analysis.is_some(),
        };
        let dropped: Vec<&String> = removal.dropped.iter().filter(|d| !given(d)).collect();
        if !dropped.is_empty() {
            let list: Vec<&str> = dropped.iter().map(|d| d.as_str()).collect();
            param_warnings.push(format!("the bodies that left the study took what was only on them: {}", list.join(", ")));
        }
        if params.loads.is_none() {
            for trimmed in &removal.trimmed_loads {
                param_warnings.push(trimmed.warning());
            }
        }
        for trimmed in &removal.trimmed_items {
            let warning = trimmed.warning();
            if !given(&warning) {
                param_warnings.push(warning);
            }
        }
        updated = removal.study;
        if let Some(key) = &collapse_key
            && let Some(name) = assembly::resolve_in(&live_bodies, key)
        {
            updated.body = name;
        }
    }
    if let Some(name) = params.name {
        updated.name = name.trim().to_owned();
    }
    // A single-body study moves to the placement its `body` names when the update explicitly picks
    // a body: a different name, its own name again once its placement is gone (the refusal's hint),
    // or a live body that now carries that name under a different placement key. Writing back a
    // stale name that matches no live body keeps the existing binding; sending `bodies: []` on a
    // study that is already single-body preserves its placement binding (never silently rebinding
    // a deleted placement by name), while collapsing a multi-body study binds to `collapse_key`.
    let rebind = collapsed_from_multibody
        || (!updated.is_multibody()
            && params.body.as_deref().is_some_and(|body| {
                let requested = body.trim();
                let live_key = live_bodies.iter().find(|e| e.world_name == requested).map(|e| &e.key);
                requested != updated.body
                    || pre_single_body_key.as_ref().is_some_and(|k| assembly::resolve_in(&live_bodies, k).is_none())
                    || live_key.is_some_and(|k| pre_single_body_key.as_ref() != Some(k))
            }));
    if !collapsed_from_multibody && let Some(body) = params.body {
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
    let loads_changed = params.loads.is_some();
    let analysis_changed = params.analysis.is_some();
    if let Some(loads) = params.loads {
        updated.loads = loads;
    }
    if let Some(limits) = params.limits {
        updated.limits = limits;
    }
    if let Some(analysis) = params.analysis {
        updated.analysis = analysis;
    } else if loads_changed {
        // Removing or renaming a load drops it from the bolt preload sequence (an update naming
        // the analysis says what it wants and is checked as given).
        prune_preload_loads(&mut updated);
    }
    if let Some(ties) = params.ties {
        updated.ties = ties;
    }
    if let Some(contacts) = params.contacts {
        updated.contacts = contacts;
    }
    let confirm = params.confirm_fatigue_materials.unwrap_or(false);
    // The placement metadata still describes the previous selection. A different live
    // copy can have inherited its world name. Resolve an explicit change exactly as
    // sync_single_body_bindings will, for both the initial defaults and the approval.
    let materials = if params.fatigue.is_none() && !confirm {
        Vec::new()
    } else if rebind && !updated.is_multibody() {
        let world = match collapse_key.as_ref() {
            Some(key) => assembly::resolve_in(&live_bodies, key),
            None => Some(updated.body.clone()),
        };
        let cad = world.filter(|_| updated.use_cad_material).and_then(|name| cad_material::cad_material_for_body(s, &name));
        vec![(updated.body.clone(), solved_material(&updated, cad).0)]
    } else {
        solve_materials(s, &updated)
    };
    if let Some(fatigue) = params.fatigue {
        updated.fatigue = Some(fatigue);
        param_warnings.extend(settle_fatigue(p, data.studies.get(idx), &mut updated, &materials));
    } else if params.clear_fatigue.unwrap_or(false) {
        updated.fatigue = None;
    } else if let Some(before) = data.studies.get(idx) {
        let old_key = pre_single_body_key.as_ref();
        let new_key = if rebind { collapse_key.as_ref() } else { old_key };
        param_warnings.extend(fatigue_cycle::follow_constant(before, &mut updated, [old_key, new_key], &live_bodies));
    }
    bind_fatigue_materials(&materials, data.studies.get(idx), &mut updated, confirm)?;
    if let Some(shell) = params.shell {
        updated.shell = Some(shell);
    } else if params.clear_shell.unwrap_or(false) {
        updated.shell = None;
    }
    // An edited study stores how its drop velocity runs (none given, here or in a study saved
    // before the setting existed: the older rule, reported).
    param_warnings.extend(updated.analysis.resolve_drop_velocity_mode(&updated.id));
    // Older studies could store a zero gravity vector. Allow unrelated edits while
    // requiring a valid vector whenever a command sets loads or activates gravity.
    if loads_changed || analysis_changed {
        validate_study(UPDATE_CMD, &updated)?;
    } else {
        validate_study_fields(UPDATE_CMD, &updated)?;
    }

    if let Some(slot) = data.studies.get_mut(idx) {
        *slot = updated.clone();
    }
    let metadata_bytes = write_workspace_data(UPDATE_CMD, s, &data)?;
    sync_single_body_bindings(UPDATE_CMD, s, &data, Some((&updated, rebind)), collapse_key)?;
    reply(UPDATE_CMD, SimStudyUpdateResult { study: updated, metadata_bytes, param_warnings })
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
    sync_single_body_bindings(DELETE_CMD, s, &data, None, None)?;
    reply(DELETE_CMD, SimStudyDeleteResult { deleted: params.id, remaining: data.studies.len(), param_warnings: Vec::new() })
}

/// A constraint's name and the faces it binds.
#[must_use]
pub fn constraint_faces(c: &WireConstraint) -> (&str, &[String]) {
    match c {
        WireConstraint::Fixed { name, face_names, .. }
        | WireConstraint::Displacement { name, face_names, .. }
        | WireConstraint::Frictionless { name, face_names, .. }
        | WireConstraint::Symmetry { name, face_names, .. }
        | WireConstraint::Cylindrical { name, face_names, .. }
        | WireConstraint::Temperature { name, face_names, .. } => (name, face_names),
    }
}

/// A load's name and the faces it binds (`None` for body loads: gravity, centrifugal, heat
/// generation).
#[must_use]
pub fn load_faces(load: &WireLoad) -> Option<(&str, &[String])> {
    match load {
        WireLoad::ForceOnFaces { name, face_names, .. }
        | WireLoad::Pressure { name, face_names, .. }
        | WireLoad::RemoteLoad { name, face_names, .. }
        | WireLoad::BearingLoad { name, face_names, .. }
        | WireLoad::HeatFlux { name, face_names, .. }
        | WireLoad::Convection { name, face_names, .. } => Some((name, face_names)),
        WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. } | WireLoad::HeatGeneration { .. } => None,
    }
}

/// A face a study item binds that the body no longer has: `(owner, body index, face name)`.
type MissingFace = (String, usize, String);

/// Every face binding of `study` (constraints, loads, local mesh sizes, ties and contact pairs), each with its
/// owner's name, as `(owner, face ref)`.
fn study_face_bindings(study: &FeaStudy) -> Vec<(String, WireFaceRef)> {
    let mut out = Vec::new();
    for c in &study.constraints {
        out.extend(c.resolved_face_refs().into_iter().map(|r| (c.name().to_owned(), r)));
    }
    for load in &study.loads {
        out.extend(load.resolved_face_refs().into_iter().map(|r| (load.name().to_owned(), r)));
    }
    for local in &study.mesh.local_sizes {
        out.extend(local.resolved_face_refs().into_iter().map(|r| (local.name.clone(), r)));
    }
    for tie in &study.ties {
        out.extend(tie.main.iter().chain(tie.secondary.iter()).map(|r| (tie.name.clone(), r.clone())));
    }
    for contact in &study.contacts {
        out.extend(contact.main.iter().chain(contact.secondary.iter()).map(|r| (contact.name.clone(), r.clone())));
    }
    // Airflow openings: references, else names on the first body (as the worker resolves them).
    if let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, inlet_face_refs, outlet_face_refs, .. } = &study.analysis {
        for (owner, faces, refs) in [("CFD inlet", inlet_faces, inlet_face_refs), ("CFD outlet", outlet_faces, outlet_face_refs)] {
            if refs.is_empty() {
                out.extend(faces.iter().map(|face| (owner.to_owned(), WireFaceRef { body: 0, face: face.clone() })));
            } else {
                out.extend(refs.iter().map(|r| (owner.to_owned(), r.clone())));
            }
        }
    }
    // Shell faces: the study's own name the single body, each body's its own.
    let shells = study
        .shell
        .iter()
        .map(|s| (0u32, s))
        .chain(study.bodies.iter().enumerate().filter_map(|(i, b)| Some((u32::try_from(i).ok()?, b.shell.as_ref()?))));
    for (body, shell) in shells {
        out.extend(shell.face_names.iter().map(|face| ("Thin-Wall Shell".to_owned(), WireFaceRef { body, face: face.clone() })));
    }
    out
}

/// Check every face binding against each body's faces (`faces[i]`: persistent name → inferred).
/// Returns the missing faces (first owner of each) and inferred-face warnings. `labels` names the
/// bodies in warnings when there are several.
fn inspect_body_bindings(study: &FeaStudy, faces: &[BTreeMap<&str, bool>], labels: &[String]) -> (Vec<MissingFace>, Vec<String>) {
    let mut missing: Vec<MissingFace> = Vec::new();
    let mut inferred_warnings = Vec::new();
    let body_index = |r: &WireFaceRef| usize::try_from(r.body).unwrap_or(usize::MAX);
    for (owner, face_ref) in study_face_bindings(study) {
        let body = body_index(&face_ref);
        match faces.get(body).and_then(|m| m.get(face_ref.face.as_str())) {
            Some(&is_inferred) => {
                if is_inferred {
                    let on_body = match labels.get(body) {
                        Some(label) if faces.len() > 1 => format!(" on body `{label}`"),
                        _ => String::new(),
                    };
                    inferred_warnings
                        .push(format!("{owner}: bound to inferred face `{}`{on_body} (topology may shift after CAD edits)", face_ref.face));
                }
            }
            None => {
                if !missing.iter().any(|(_, b, f)| *b == body && *f == face_ref.face) {
                    missing.push((owner, body, face_ref.face));
                }
            }
        }
    }
    (missing, inferred_warnings)
}

/// [`inspect_body_bindings`] for one body: missing `(owner, face)` pairs and warnings.
#[cfg(test)]
fn inspect_face_bindings(study: &FeaStudy, face_inferred: &BTreeMap<&str, bool>) -> (Vec<(String, String)>, Vec<String>) {
    let (missing, warnings) = inspect_body_bindings(study, std::slice::from_ref(face_inferred), &[]);
    (missing.into_iter().map(|(owner, _, face)| (owner, face)).collect(), warnings)
}

/// The label a body of a prepared study is shown with in messages.
fn body_label(bodies: &[PreparedBody], index: usize) -> String {
    bodies.get(index).map_or_else(|| format!("body #{index}"), |b| b.label.clone())
}

fn check_body_bindings(study: &FeaStudy, bodies: &[PreparedBody]) -> std::result::Result<Vec<String>, SolveFailure> {
    let faces: Vec<BTreeMap<&str, bool>> = bodies.iter().map(PreparedBody::face_map).collect();
    let labels: Vec<String> = bodies.iter().map(|b| b.label.clone()).collect();
    let (missing, inferred_warnings) = inspect_body_bindings(study, &faces, &labels);
    if let Some((owner, body, face_name)) = missing.first() {
        let label = body_label(bodies, if study.is_multibody() { *body } else { 0 });
        let message = format!("{owner}: referenced face `{face_name}` does not exist on body `{label}` (never auto-repaired by proximity)");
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

/// Read and validate stored FEA studies from a document's `com.jtn0123.fea` metadata.
///
/// Returns an empty [`FeaDocumentData`] when the metadata key is absent, and an error on
/// malformed JSON or an unsupported schema version.
///
/// # Errors
/// Returns an error message when the stored metadata is malformed JSON or has an unsupported
/// schema version.
pub fn try_load_studies(doc: &solidcraft_doc::Document) -> std::result::Result<FeaDocumentData, String> {
    let Some(raw) = doc.metadata.get(FEA_METADATA_KEY) else {
        return Ok(FeaDocumentData::default());
    };
    let data: FeaDocumentData = serde_json::from_value(raw.clone()).map_err(|e| format!("stored `{FEA_METADATA_KEY}` metadata is malformed: {e}"))?;
    data.validate_version()?;
    Ok(data)
}

/// Read stored FEA studies from a document's `com.jtn0123.fea` metadata (defaults to empty if absent or invalid).
#[must_use]
pub fn load_studies(doc: &solidcraft_doc::Document) -> FeaDocumentData {
    try_load_studies(doc).unwrap_or_default()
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

/// One body of a prepared study: its geometry, its solved-with material and its size.
pub(crate) struct PreparedBody {
    pub(crate) adapted: fx_fea_exchange::AdaptedBody,
    pub(crate) material: WireMaterial,
    /// `material` is the body's CAD material (else the study's or the body's own override).
    pub(crate) material_from_cad: bool,
    /// The body follows its CAD material but has none with elastic data, so `material` is the
    /// study's fallback (structural steel unless the study names one): the results say so.
    pub(crate) material_fallback: bool,
    /// The kernel's size of the body (its bounding-box diagonal) in metres.
    pub(crate) size_m: f64,
    /// The name of the material the design assigns the body, if any.
    pub(crate) assigned_material: Option<String>,
    /// The note that `material` is another one than the design's, on a study that does not follow it.
    pub(crate) other_material: Option<String>,
    /// The body's label in messages (its world name for a single-body study).
    pub(crate) label: String,
    /// The body's mesh override (multi-body studies only).
    pub(crate) mesh: Option<WireMeshSettings>,
    /// The body's thin-wall shell idealization (multi-body studies only).
    pub(crate) shell: Option<WireShellSection>,
    /// Assumptions made while converting the CAD material to scalar worker inputs.
    pub(crate) directional_warnings: Vec<String>,
}

impl PreparedBody {
    fn face_map(&self) -> BTreeMap<&str, bool> {
        self.adapted.geometry.faces.iter().map(|f| (f.persistent_name.as_str(), f.inferred)).collect()
    }

    fn wire_body(&self) -> WireBody {
        self.wire_body_with_mesh(self.mesh.clone())
    }

    fn wire_body_with_mesh(&self, mesh: Option<WireMeshSettings>) -> WireBody {
        WireBody {
            shell: self.shell.clone(),
            id: self.adapted.body_name.clone(),
            geometry: self.adapted.geometry.clone(),
            material: self.material.clone(),
            mesh,
        }
    }
}

/// Why a study's bodies could not be read from the design.
enum BodyLoadFailure {
    /// A body (or a multi-body study's body key) is gone from the design.
    Missing(String),
    /// The placement a single-body study is bound to is gone (another copy may have its name).
    PlacementGone(String),
    /// The design could not be read or meshed for analysis.
    Error(String),
}

/// The material a multi-body study's `body` solves with given its CAD material (`cad`), and
/// whether it is that CAD material.
#[must_use]
pub fn body_solved_material(study: &FeaStudy, body: &FeaStudyBody, cad: Option<WireMaterial>) -> (WireMaterial, bool) {
    if body.use_cad_material
        && let Some(cad) = cad.filter(|m| validate_material("", m).is_ok())
    {
        return (cad, true);
    }
    (body.material.clone().unwrap_or_else(|| study.material.clone()), false)
}

/// The current world name of every body `study` analyses, in order (one for a single-body study).
fn study_world_names(doc_json: &str, study: &FeaStudy) -> std::result::Result<Vec<String>, BodyLoadFailure> {
    if !study.is_multibody() {
        // A study bound to a placement solves that placement or nothing: never a copy that took
        // its name after it was deleted.
        return match assembly::resolve_single_body_from_json(doc_json, study).map_err(BodyLoadFailure::Error)? {
            Ok(name) => Ok(vec![name]),
            Err(missing) => Err(BodyLoadFailure::PlacementGone(format!(
                "{}: the study is bound to that placement and will not solve another copy of the part in its place",
                missing.describe()
            ))),
        };
    }
    let live = assembly::list_live_bodies_from_json(doc_json).map_err(BodyLoadFailure::Error)?;
    assembly::resolve_study_bodies(&live, study).map_err(|missing| {
        let names: Vec<String> = missing.iter().map(assembly::MissingBody::describe).collect();
        BodyLoadFailure::Missing(names.join("; "))
    })
}

/// Read every body `study` analyses from one exchange snapshot of the design.
fn load_study_bodies(doc_json: &str, study: &FeaStudy, tolerance: Tolerance) -> std::result::Result<Vec<PreparedBody>, BodyLoadFailure> {
    let world_names = study_world_names(doc_json, study)?;
    let opts = Options::default().with_mass(true).with_bodies(world_names.iter().cloned().map(BodyName).collect()).with_tolerance(tolerance);
    let snapshot =
        solidcraft_exchange::snapshot(doc_json.as_bytes(), &opts).map_err(|e| BodyLoadFailure::Error(format!("exchange snapshot failed: {e}")))?;
    let mut bodies = Vec::with_capacity(world_names.len());
    for (index, name) in world_names.iter().enumerate() {
        let adapted = match adapt_snapshot_body(&snapshot, Some(name)) {
            Ok(a) => a,
            Err(ExchangeAdaptError::BodyNotFound(_)) => {
                return Err(BodyLoadFailure::Missing(format!("exchange adaptation failed: body `{name}` not found")));
            }
            Err(e) => return Err(BodyLoadFailure::Error(format!("exchange adaptation failed: {e}"))),
        };
        let cad = cad_material::snapshot_cad_material(&snapshot, &adapted);
        let follows_cad = study.bodies.get(index).map_or(study.use_cad_material, |b| b.use_cad_material);
        let (material, material_from_cad, label, mesh, shell) = match study.bodies.get(index) {
            Some(body) => {
                let (m, from_cad) = body_solved_material(study, body, cad.material.clone());
                (m, from_cad, name.clone(), body.mesh.clone(), body.shell.clone())
            }
            None => {
                let (m, from_cad) = solved_material(study, cad.material.clone());
                (m, from_cad, name.clone(), None, None)
            }
        };
        let directional_warnings = if material_from_cad {
            let thermal = cad_material::snapshot_directional_thermal(&snapshot, &adapted);
            cad_material::directional_thermal_warnings(&label, &material.name, &study.analysis, &thermal)
        } else {
            Vec::new()
        };
        let size_m = snapshot.bodies.iter().find(|b| b.name.as_str() == name).map_or(0.0, |b| b.size.0 * fx_fea_types::MM_TO_M);
        let material_fallback = follows_cad && !material_from_cad;
        let other_material = if follows_cad { None } else { cad_material::other_material_note(study, &label, &cad, &material) };
        bodies.push(PreparedBody {
            adapted,
            material,
            material_from_cad,
            material_fallback,
            assigned_material: cad.assigned,
            other_material,
            size_m,
            label,
            mesh,
            shell,
            directional_warnings,
        });
    }
    Ok(bodies)
}

/// One path for sidecar lookups and solves, including refinement levels and pinned exports. Read the volume
/// from the same geometry the worker receives, keeping each reference beside its body even if totals agree.
fn bodies_staleness<'a>(bodies: impl IntoIterator<Item = &'a PreparedBody>, study: &FeaStudy, solver_fingerprint: &str) -> StalenessKeys {
    let (mut hashes, mut materials, mut volumes) = (Vec::new(), Vec::new(), Vec::new());
    for body in bodies {
        hashes.push(body.adapted.geometry_hash.clone());
        materials.push(body.material.clone());
        volumes.push(body.adapted.geometry.cad_volume_m3);
    }
    compute_multibody_staleness_keys_with_volumes(&hashes, &materials, &volumes, study, solver_fingerprint)
}

/// Presentation shared by the panel and reports. A probe is a convergence target,
/// never the source of the whole-model factor. Only the actual solve supplies it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HeadlineSafetyFactor {
    None,
    Value(f64),
    Withheld,
}

fn valid_safety_factor(sf: Option<f64>) -> Option<f64> {
    sf.filter(|v| v.is_finite() && *v > 0.0)
}

/// True when a body carries stress (or non-finite stress) without a valid finite positive
/// safety factor. An unstressed body (`max_von_mises_pa == 0.0`) is not missing strength coverage.
fn body_missing_safety_factor(body: &fx_fea_types::WireBodySummary) -> bool {
    let stressed = !body.max_von_mises_pa.is_finite() || body.max_von_mises_pa > 0.0;
    stressed && valid_safety_factor(body.min_safety_factor).is_none()
}

/// Stressed assembly bodies in `summary` that lack a valid finite positive safety factor.
#[must_use]
pub fn missing_strength_bodies(summary: &fx_fea_types::WireResultSummary) -> Vec<&str> {
    summary.body_summaries.iter().filter(|body| body_missing_safety_factor(body)).map(|body| body.id.as_str()).collect()
}

/// Interpret the whole-model margin without changing the raw worker evidence.
/// A settled impact calculation still lacks physical validation.
#[must_use]
pub fn safety_assessment(summary: &fx_fea_types::WireResultSummary, convergence: Option<&fx_fea_types::ConvergenceReport>) -> SafetyAssessment {
    use fx_fea_types::ConvergenceVerdict;

    let factor = converge::complete_fine_safety_factor(summary);
    let assess = |status, reason: &str| SafetyAssessment {
        status,
        reason: reason.to_owned(),
        diagnostic_safety_factor: match status {
            SafetyStatus::Converged | SafetyStatus::NoContact | SafetyStatus::Unavailable => None,
            _ => factor,
        },
    };
    // The optimizer scales the stresses by the material density: they rate no real part.
    if summary.topology.is_some() {
        return assess(SafetyStatus::Unavailable, TOPOLOGY_HAS_NO_SAFETY_FACTOR);
    }
    if let Some(drop) = &summary.drop_test {
        if !drop.floor_contact_detected {
            return assess(SafetyStatus::NoContact, "No floor contact occurred during the simulated interval. There is no impact margin.");
        }
        if !drop.peak_contact_force_n.is_finite() || drop.peak_contact_force_n <= 0.0 {
            return assess(SafetyStatus::Unavailable, "The reported contact lacks a positive peak floor force.");
        }
    }
    if let Some(report) = convergence
        && (report.verdict == ConvergenceVerdict::ProbablySingular
            || (summary.drop_test.is_none()
                && converge::growing_meshes(&report.levels)
                && converge::global_singularity(&report.levels, report.disp_change_rel)))
    {
        return assess(SafetyStatus::Singular, &report.explanation);
    }
    if factor.is_none() {
        return assess(
            SafetyStatus::Unavailable,
            "No complete safety factor is available. A stress result and yield strength for every stressed body are required.",
        );
    }
    if summary.drop_test.is_some() {
        if let Some(report) = convergence {
            if report.verdict != ConvergenceVerdict::Converged
                || !report.impact.as_ref().is_some_and(|evidence| evidence.time_converged && evidence.mesh_converged && !evidence.threshold_ambiguous)
            {
                return assess(SafetyStatus::Unresolved, &report.explanation);
            }
            return assess(
                SafetyStatus::Diagnostic,
                "Impact peaks met numerical refinement checks. The impact margin remains diagnostic pending physical validation.",
            );
        }
        return assess(SafetyStatus::Diagnostic, "Impact stress depends on mesh and time step. A single drop provides a diagnostic estimate only.");
    }
    if summary.stress_requires_review {
        return assess(
            SafetyStatus::Unresolved,
            "Check the geometry, contact or large movement warnings before relying on the peak stress. Mesh refinement alone cannot verify these assumptions.",
        );
    }
    let Some(report) = convergence else {
        return assess(SafetyStatus::Diagnostic, "Single-solve estimate. Mesh convergence has not been verified.");
    };
    if report.safety_factor_withheld || report.verdict != ConvergenceVerdict::Converged {
        return assess(SafetyStatus::Unresolved, &report.explanation);
    }
    if converge::comparison_requires_review(&report.levels) {
        return assess(SafetyStatus::Unresolved, "Check the Medium and Fine mesh warnings before using the whole-model safety factor.");
    }
    if report.impact.is_some()
        || !(0.0..=converge::CONVERGED_DISP_REL).contains(&report.disp_change_rel)
        || !(0.0..=converge::CONVERGED_STRESS_REL).contains(&report.stress_change_rel)
        || valid_safety_factor(report.safety_factor).is_none()
        || !converge::growing_meshes(&report.levels)
        || converge::global_stress_change(&report.levels) > converge::CONVERGED_STRESS_REL
    {
        return assess(
            SafetyStatus::Unresolved,
            "A whole-model margin requires increasing element counts, settled displacement and converged global stress.",
        );
    }
    assess(SafetyStatus::Converged, "Displacement and stress met the mesh refinement limits. The factor uses the whole-model Fine minimum.")
}

/// Check study-specific evidence such as the requested arc-length load before assessing the result.
#[must_use]
pub fn study_safety_assessment(
    study: &FeaStudy,
    summary: &fx_fea_types::WireResultSummary,
    convergence: Option<&fx_fea_types::ConvergenceReport>,
) -> SafetyAssessment {
    if study.analysis.is_drop_test() && summary.drop_test.is_none() {
        return SafetyAssessment {
            status: SafetyStatus::Unavailable,
            reason: "The drop result is missing the floor contact and impact summary.".into(),
            diagnostic_safety_factor: None,
        };
    }
    if let Some(reason) = sweep::load_factor_mismatch(study, summary) {
        return SafetyAssessment { status: SafetyStatus::Unavailable, reason, diagnostic_safety_factor: None };
    }
    safety_assessment(summary, convergence)
}

#[must_use]
pub fn headline_safety_factor(
    summary: &fx_fea_types::WireResultSummary,
    convergence: Option<&fx_fea_types::ConvergenceReport>,
) -> HeadlineSafetyFactor {
    let assessment = safety_assessment(summary, convergence);
    match assessment.status {
        SafetyStatus::Converged => converge::complete_fine_safety_factor(summary).map_or(HeadlineSafetyFactor::Withheld, HeadlineSafetyFactor::Value),
        SafetyStatus::Diagnostic if summary.drop_test.is_none() => {
            assessment.diagnostic_safety_factor.map_or(HeadlineSafetyFactor::None, HeadlineSafetyFactor::Value)
        }
        SafetyStatus::Unavailable if convergence.is_none() && summary.drop_test.is_none() => HeadlineSafetyFactor::None,
        _ => HeadlineSafetyFactor::Withheld,
    }
}

fn push_missing_strength_warning(warnings: &mut Vec<String>, body_id: &str) {
    let already_noted = warnings.iter().any(|w| {
        let lower = w.to_ascii_lowercase();
        w.contains(body_id) && (lower.contains("yield") || lower.contains("safety factor"))
    });
    if !already_noted {
        warnings.push(format!("Safety factor unavailable. Check yield strength for stressed body '{body_id}'."));
    }
}

/// Qualify a newly decoded worker summary against the current study. The sidecar stores the worker's
/// original evidence so that two studies sharing a solve do not inherit each other's material warnings.
fn require_complete_strength<'a>(summary: &mut fx_fea_types::WireResultSummary, study: &FeaStudy, bodies: impl Iterator<Item = &'a PreparedBody>) {
    let bodies: Vec<_> = bodies.collect();
    let body_specs: Vec<_> = bodies.iter().map(|b| (b.adapted.body_name.as_str(), b.label.as_str(), b.material.yield_pa)).collect();
    normalize_safety_summary(summary, &study.analysis, &body_specs);
    if study.analysis.is_static() && sweep::has_shell_idealization(study) && summary.displacement_requires_review.is_none() {
        // Older workers did not check every shell wall for thickness, missing loads
        // and geometric amplification. Mesh agreement cannot establish those checks.
        summary.stress_requires_review = true;
        summary.displacement_requires_review = Some(true);
        add_warnings(
            &mut summary.warnings,
            vec!["Shell stress and displacement need review. Solve again with the current worker to check the wall geometry and deformation.".into()],
        );
    }
    if study.analysis.is_modal() && summary.modal.as_ref().is_some_and(|m| m.frequency_requires_review.is_none()) {
        add_warnings(
            &mut summary.warnings,
            vec!["Frequency reliability is unknown. Solve again with the current worker before using frequencies to select a design.".into()],
        );
    }
    add_material_remarks(summary, study, &bodies);
    if let Some(notice) = fatigue_review_warning(summary, study.fatigue.as_ref()) {
        add_warnings(&mut summary.warnings, vec![notice.to_owned()]);
    }
    qualify_fatigue_warning(summary.fatigue.as_ref(), &mut summary.warnings);
    if let Some(reason) = sweep::load_factor_mismatch(study, summary) {
        summary.min_safety_factor = None;
        for body in &mut summary.body_summaries {
            body.min_safety_factor = None;
        }
        add_warnings(&mut summary.warnings, vec![reason]);
    }
}

// Older workers have no cycle block in which to retain this qualification. Carry the same notice through
// command replies and reports without claiming to know a peak stress at the unmeasured endpoint.
const LEGACY_FATIGUE_MATERIAL_REVIEW: &str =
    "Fatigue verdict withheld. Check the material and fatigue strengths, then solve again to verify both ends of the cycle.";

/// Why the fatigue life needs review even when stress converges. A material warning does not invalidate
/// the independent static margin.
#[must_use]
pub fn fatigue_review_warning(summary: &fx_fea_types::WireResultSummary, config: Option<&WireFatigueConfig>) -> Option<&'static str> {
    let result = summary.fatigue.as_ref()?;
    if result.cycle.is_none() && summary.warnings.iter().any(|text| text == LEGACY_FATIGUE_MATERIAL_REVIEW) {
        return Some(LEGACY_FATIGUE_MATERIAL_REVIEW);
    }
    fatigue_cycle_warning(result, config).or(summary
        .stress_requires_review
        .then_some("Fatigue verdict withheld. Check the geometry, contact or large movement warnings before relying on the stress used for fatigue."))
}

/// A converged static endpoint cannot establish the margin at the other end of the cycle. Older workers checked
/// only that first endpoint. The other can be higher with a steady load or a larger reversed load.
fn fatigue_cycle_warning(f: &fx_fea_types::WireFatigueSummary, config: Option<&WireFatigueConfig>) -> Option<&'static str> {
    match f.cycle {
        Some(c) if c.reaches_ultimate => {
            Some("Fatigue verdict withheld. Stress reaches ultimate strength during the cycle. The life estimate is diagnostic only.")
        }
        Some(c) if c.exceeds_yield => {
            Some("Fatigue verdict withheld. Stress exceeds yield during the cycle. The elastic life estimate is diagnostic only.")
        }
        Some(c) if c.diagnostic() => {
            Some("Fatigue verdict withheld. Review the load cycle and the fatigue warnings before relying on the estimated life.")
        }
        None if config.and_then(|cfg| cfg.constant.as_ref()).is_some_and(|c| c.temperature || !c.loads.is_empty() || !c.supports.is_empty()) => Some(
            "Fatigue verdict withheld. This result lacks the stress check at both ends of the cycle with constant loads. Solve again with an updated worker.",
        ),
        None if !(-1.0..=1.0).contains(&f.load_ratio) => Some(
            "Fatigue verdict withheld. The other end of the cycle can carry more stress than the solved load. Solve again with an updated worker.",
        ),
        _ => None,
    }
}

// At the endurance limit even roundoff in a uniform stress field can switch
// the life model between finite and infinite. This band qualifies the wording
// only. Never change the worker's stress, life, damage or safety factors.
const FATIGUE_ROUNDOFF: f64 = 1e-9;

pub(crate) fn fatigue_at_endurance_limit(f: &fx_fea_types::WireFatigueSummary) -> bool {
    f.endurance_safety_factor.is_some_and(|sf| (sf - 1.0).abs() <= FATIGUE_ROUNDOFF)
}

/// A marginal failure at the knee must also agree with the reported design
/// factor and life. Keep substantive or inconsistent failure warnings intact. The small margin at the knee
/// itself triggers a worker review, which still applies when the rounded damage does not establish failure.
pub(crate) fn fatigue_failure_is_roundoff(f: &fx_fea_types::WireFatigueSummary) -> bool {
    !f.cycle.is_some_and(|c| c.exceeds_yield || c.reaches_ultimate || !c.max_von_mises_pa.is_finite())
        && fatigue_at_endurance_limit(f)
        && !f.infinite_life
        && f.max_damage > 1.0
        && f.max_damage <= 1.0 + FATIGUE_ROUNDOFF
        && (f.min_fatigue_sf - 1.0).abs() <= FATIGUE_ROUNDOFF
        && f.min_life_cycles > 0.0
        && (f.design_cycles / f.min_life_cycles - 1.0).abs() <= FATIGUE_ROUNDOFF
}

fn qualify_fatigue_warning(fatigue: Option<&fx_fea_types::WireFatigueSummary>, warnings: &mut Vec<String>) {
    let Some(f) = fatigue else {
        return;
    };
    // Some workers derive fields from f32 stresses. Even with a well-resolved assembly
    // minimum, a second body can straddle the knee at field precision.
    let near_field_limit = |sf: f64| (sf - 1.0).abs() <= f64::from(f32::EPSILON);
    if !f.endurance_safety_factor.is_some_and(near_field_limit)
        && !f.body_results.iter().any(|b| b.endurance_safety_factor.is_some_and(near_field_limit))
    {
        return;
    }
    if fatigue_failure_is_roundoff(f) {
        // Replace only the pinned worker's exact aggregate verdict for these values.
        let verdict = format!(
            "Fatigue: the part fails before its design life ({:.3e} cycles): the shortest life is {:.3e} cycles (damage {:.3})",
            f.design_cycles, f.min_life_cycles, f.max_damage
        );
        warnings.retain(|w| w != &verdict);
    }
    let field_note = "Lower-precision surface and section-cut fatigue fields can differ from the summary when the worker rounds stress before \
                      computing fatigue. Check the unrounded stress against the endurance limit.";
    let warning = if fatigue_at_endurance_limit(f) {
        let sides = if f.life_beyond_cycles.is_some() { "a finite life and one past the cycles S_e is known at" } else { "finite and infinite life" };
        format!(
            "Fatigue endurance safety factor is numerically indistinguishable from 1. Roundoff can switch between {sides}. \
             Treat the result as diagnostic. {field_note}"
        )
    } else {
        field_note.to_owned()
    };
    add_warnings(warnings, vec![warning]);
}

/// Normalize `summary.min_safety_factor` and `summary.body_summaries` against each solved body's
/// `(body_name, label, yield_pa)` so partial or stale cached results from older workers never
/// report an incomplete aggregate safety factor.
fn normalize_safety_summary(summary: &mut fx_fea_types::WireResultSummary, analysis: &WireAnalysisType, bodies: &[(&str, &str, Option<f64>)]) {
    // Density-scaled stresses rate no real part, so a topology optimization has no factor to complete.
    if summary.topology.is_some() {
        summary.min_safety_factor = None;
        summary.body_summaries.iter_mut().for_each(|b| b.min_safety_factor = None);
        return;
    }
    let has_valid_yield = |yield_pa: Option<f64>| yield_pa.is_some_and(|y| y.is_finite() && y > 0.0);
    summary.min_safety_factor = valid_safety_factor(summary.min_safety_factor);
    for body in &mut summary.body_summaries {
        body.min_safety_factor = valid_safety_factor(body.min_safety_factor);
        if let Some(&(_, _, yield_pa)) = bodies.iter().find(|&&(name, label, _)| name == body.id || label == body.id)
            && !has_valid_yield(yield_pa)
        {
            body.min_safety_factor = None;
        }
    }

    let missing: Vec<String> = missing_strength_bodies(summary).into_iter().map(str::to_owned).collect();
    if !missing.is_empty() {
        summary.min_safety_factor = None;
        for body_id in missing {
            push_missing_strength_warning(&mut summary.warnings, &body_id);
        }
        return;
    }

    // Reconcile the aggregate with per-body minima if an older worker reported a higher value.
    if let Some(mut sf) = summary.min_safety_factor {
        for body in &summary.body_summaries {
            if let Some(body_sf) = body.min_safety_factor {
                sf = sf.min(body_sf);
            }
        }
        summary.min_safety_factor = Some(sf);
    }

    // Cover stale/partial cached static results where per-body summaries are missing or fewer
    // than the study's bodies, or where a single-body study has no yield strength.
    let checks_strength = analysis.uses_structural() || summary.psd.is_some() || summary.drop_test.is_some();
    let stressed = !summary.max_von_mises_pa.is_finite() || summary.max_von_mises_pa > 0.0;
    if checks_strength && stressed {
        if bodies.len() == 1 {
            if bodies.first().is_some_and(|&(_, _, yield_pa)| !has_valid_yield(yield_pa)) {
                summary.min_safety_factor = None;
            }
        } else if bodies.len() > 1 && summary.body_summaries.len() < bodies.len() {
            for &(name, label, yield_pa) in bodies {
                let summarized = summary.body_summaries.iter().any(|b| b.id == name || b.id == label);
                if !summarized && !has_valid_yield(yield_pa) {
                    summary.min_safety_factor = None;
                    push_missing_strength_warning(&mut summary.warnings, name);
                }
            }
        }
    }
}

/// Lightweight off-thread check verifying body existence, persistent face bindings, and sidecar cache hits.
#[must_use]
pub fn check_study_status(doc_json: &str, study: &FeaStudy, tolerance: Tolerance, worker_bin: Option<&str>, cache_dir: Option<&str>) -> CheckOutcome {
    let bodies = match load_study_bodies(doc_json, study, tolerance) {
        Ok(b) => b,
        Err(BodyLoadFailure::Missing(_) | BodyLoadFailure::PlacementGone(_)) => return CheckOutcome::BrokenBody,
        Err(BodyLoadFailure::Error(e)) => return CheckOutcome::Error(e),
    };
    let faces: Vec<BTreeMap<&str, bool>> = bodies.iter().map(PreparedBody::face_map).collect();
    let labels: Vec<String> = bodies.iter().map(|b| b.label.clone()).collect();
    let (missing, inferred_face_warnings) = inspect_body_bindings(study, &faces, &labels);
    if !missing.is_empty() {
        let multibody = study.is_multibody();
        let missing_faces = missing
            .into_iter()
            .map(
                |(owner, body, face)| {
                    if multibody { format!("{owner}: {} :: {face}", body_label(&bodies, body)) } else { format!("{owner}: {face}") }
                },
            )
            .collect();
        return CheckOutcome::BrokenBc { missing_faces };
    }

    let fingerprint = worker::probe_worker_fingerprint(worker_bin);
    let staleness = bodies_staleness(&bodies, study, fingerprint.as_deref().unwrap_or_default());
    if fingerprint.is_some()
        && let Some((mut summary, mut surface_field)) = worker::load_cached_result(&staleness.solve_hash, cache_dir)
    {
        if study.analysis.is_drop_test() && summary.drop_test.is_none() {
            return CheckOutcome::Stale { keys: staleness };
        }
        let names: Vec<String> = bodies.iter().map(|b| b.adapted.body_name.clone()).collect();
        // Per-body summaries exist only for multi-body jobs, whose wire body ids are these names.
        let body_ids: &[String] = if study.is_multibody() { &names } else { &[] };
        worker::relabel_cached_result(&mut summary, surface_field.as_mut(), &study.id, body_ids);
        require_complete_strength(&mut summary, study, bodies.iter());
        add_drop_warnings(&mut summary, study);
        let volume_field = summary.volume_field_file.as_ref().and_then(|_| worker::load_cached_volume_field(&staleness.solve_hash, cache_dir));
        return CheckOutcome::CacheHit(Box::new(CompletedSolve {
            volume_field,
            study_id: study.id.clone(),
            body: names.first().cloned().unwrap_or_else(|| study.body.clone()),
            bodies: names,
            cached: true,
            staleness,
            inferred_face_warnings,
            summary,
            surface_field,
        }));
    }
    CheckOutcome::Stale { keys: staleness }
}

/// A study's geometry, face bindings, worker identity and solved-with materials, read once from
/// the design so several solves (a convergence study's mesh levels) can share it.
pub(crate) struct PreparedStudy {
    /// The study's first (for a single-body study, only) body.
    pub(crate) primary: PreparedBody,
    /// A multi-body study's other bodies, in [`FeaStudy::bodies`] order.
    pub(crate) rest: Vec<PreparedBody>,
    pub(crate) inferred_face_warnings: Vec<String>,
    pub(crate) solver_fingerprint: String,
    /// The worker's identity (`None` where no worker runs: the browser).
    pub(crate) worker_info: Option<WireWorkerInfo>,
    /// The largest body's size (its bounding-box diagonal) in metres.
    pub(crate) body_size_m: f64,
}

/// Convert an exchange [`Tolerance`] into a structured [`EffectiveGeometryTolerance`] for reports
/// and command results (H5).
#[must_use]
pub fn effective_geometry_tolerance(tolerance: Tolerance) -> Option<EffectiveGeometryTolerance> {
    match tolerance {
        Tolerance::Relative(value) if value.is_finite() && value > 0.0 => Some(EffectiveGeometryTolerance::Relative { value }),
        Tolerance::Absolute(value_mm) if value_mm.is_finite() && value_mm > 0.0 => Some(EffectiveGeometryTolerance::AbsoluteMm { value_mm }),
        _ => None,
    }
}

/// Human-readable label for the effective curve tolerance selected during [`prepare_study`] (H5).
#[must_use]
pub fn format_geometry_tolerance(tolerance: Tolerance) -> String {
    effective_geometry_tolerance(tolerance).map_or_else(|| describe_tolerance(tolerance), |t| t.display_label())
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
    let bodies = load_study_bodies(doc_json, study, tolerance).map_err(|e| match e {
        BodyLoadFailure::Missing(message) if study.is_multibody() => {
            invalid_input(message, Some(&study.name), "Remove the missing body from the study (and its ties, supports and loads) or pick it again")
        }
        BodyLoadFailure::PlacementGone(message) => invalid_input(
            message,
            Some(&study.name),
            "Select the body again (`sim.study.update` with `body`, or tick it in the Simulation panel's Bodies list), then check the supports and loads",
        ),
        BodyLoadFailure::Missing(message) | BodyLoadFailure::Error(message) => SolveFailure::plain(message),
    })?;
    let inferred_face_warnings = check_body_bindings(study, &bodies)?;
    let body_size_m = bodies.iter().map(|b| b.size_m).fold(0.0, f64::max);
    let mut bodies = bodies.into_iter();
    let Some(primary) = bodies.next() else {
        return Err(SolveFailure::plain("the study has no bodies"));
    };
    let rest: Vec<PreparedBody> = bodies.collect();
    for body in std::iter::once(&primary).chain(rest.iter()) {
        check_analysis_ready(study, &body.material)?;
    }

    #[cfg(not(target_arch = "wasm32"))]
    let (worker_info, solver_fingerprint) = {
        let (_bin, info, fp) = worker::require_worker_identity(worker_bin)?;
        (Some(info), fp)
    };
    #[cfg(target_arch = "wasm32")]
    let (worker_info, solver_fingerprint): (Option<WireWorkerInfo>, String) = {
        let _ = worker_bin;
        (None, String::new())
    };
    Ok(PreparedStudy { primary, rest, inferred_face_warnings, solver_fingerprint, worker_info, body_size_m })
}

impl PreparedStudy {
    /// Every body, the primary first.
    pub(crate) fn bodies(&self) -> impl Iterator<Item = &PreparedBody> {
        std::iter::once(&self.primary).chain(self.rest.iter())
    }

    /// The staleness keys `study` (perhaps a convergence level of it) solves under.
    pub(crate) fn staleness(&self, study: &FeaStudy) -> StalenessKeys {
        bodies_staleness(self.bodies(), study, &self.solver_fingerprint)
    }

    /// The world names of the bodies, in order.
    pub(crate) fn body_names(&self) -> Vec<String> {
        self.bodies().map(|b| b.adapted.body_name.clone()).collect()
    }

    /// The materials the bodies solve with, labelled, in order.
    pub(crate) fn body_materials(&self) -> Vec<(String, WireMaterial, bool)> {
        self.bodies().map(|b| (b.adapted.body_name.clone(), b.material.clone(), b.material_from_cad)).collect()
    }

    /// Multi-body wire payloads for `study` (empty for a single-body study), propagating each
    /// body's mesh override from `study` so scaled convergence levels reach the worker.
    pub(crate) fn wire_bodies(&self, study: &FeaStudy) -> Vec<WireBody> {
        if !study.is_multibody() {
            return Vec::new();
        }
        self.bodies()
            .enumerate()
            .map(|(i, b)| {
                let mesh = study.bodies.get(i).map_or_else(|| b.mesh.clone(), |sb| sb.mesh.clone());
                b.wire_body_with_mesh(mesh)
            })
            .collect()
    }
}

/// Material warnings for prepared bodies:
/// - each body that follows its CAD material but has none with elastic data, so solved with the
///   study's fallback material instead (structural steel unless the study names another);
/// - each body whose CAD material card had directional (anisotropic) thermal properties collapsed
///   to scalar averages for an analysis that uses them.
pub(crate) fn fallback_material_warnings<'a>(bodies: impl Iterator<Item = &'a PreparedBody>) -> Vec<String> {
    let mut warnings = Vec::new();
    for body in bodies {
        if body.material_fallback {
            warnings.push(fallback_material_warning(&body.label, body.assigned_material.as_deref(), &body.material));
        }
        warnings.extend(body.directional_warnings.iter().cloned());
    }
    warnings
}

/// The warning for body `body`, solved with fallback `material` because it has no CAD material
/// with elastic data (`assigned`: the name of the one it has).
#[must_use]
pub fn fallback_material_warning(body: &str, assigned: Option<&str>, material: &WireMaterial) -> String {
    let yield_text = material.yield_pa.filter(|y| y.is_finite()).map(|y| format!(", yield {:.0} MPa", y * 1e-6)).unwrap_or_default();
    let named = assigned.map(|name| format!(" ({name} has none)")).unwrap_or_default();
    format!(
        "Body `{body}` has no CAD material with elastic data{named}: solved with the fallback {} (E = {:.0} GPa{yield_text}). Assign a material to the body, or set the study's material",
        material.name,
        material.young_pa * 1e-9
    )
}

/// What the result says about its materials: a body solved as another than the design's, strengths of
/// an alloy the material's name does not give away, and where fatigue strengths nobody typed came from.
fn add_material_remarks(summary: &mut fx_fea_types::WireResultSummary, study: &FeaStudy, bodies: &[&PreparedBody]) {
    let mut warnings = fallback_material_warnings(bodies.iter().copied());
    let mut notes: Vec<String> = bodies.iter().filter_map(|b| b.other_material.clone()).collect();
    if summary.min_safety_factor.is_some() {
        notes.extend(bodies.iter().filter_map(|b| {
            let alloy = cad_material::generic_alloy(&b.material)?;
            let mpa = b.material.yield_pa? * 1e-6;
            Some(format!(
                "{} means {alloy} here: the safety factor rests on its yield strength of {mpa:.0} MPa. Many other alloys have less",
                b.material.name
            ))
        }));
    }
    if let (Some(config), Some(result)) = (&study.fatigue, &mut summary.fatigue) {
        let materials: Vec<(&str, &WireMaterial)> = bodies.iter().map(|b| (b.label.as_str(), &b.material)).collect();
        let (note, warning) = fatigue_data::strength_remarks(config, &study.material, &materials);
        notes.extend(note);
        if warning.is_none() && fatigue_data::needs_material_confirmation(study, materials.iter().map(|(_, m)| *m)) {
            warnings.push(
                "Fatigue curve not confirmed for the current materials. Check the strengths, S–N data and surface finish. \
                 Replace the curve or confirm it in the Fatigue panel or with sim.study.update (confirm_fatigue_materials)."
                    .to_owned(),
            );
        }
        warnings.extend(warning);
        match fatigue_data::surface_remark(config, &study.material, &materials, result) {
            Some((text, true)) => warnings.push(text),
            Some((text, false)) => notes.push(text),
            None => {}
        }
        notes.extend(fatigue_data::scope_notes(config, &study.material, &materials));
        warnings.extend(fatigue_data::mean_stress_remark(config, &materials, result));
        // Only actual warnings affect qualification. A handbook source, a surface correction or a note
        // about a deliberately overridden CAD material is informational. Keep the worker's review flags.
        if let Some(cycle) = result.cycle.as_mut() {
            cycle.requires_review |= !warnings.is_empty() || summary.stress_requires_review;
        } else if !warnings.is_empty() {
            warnings.push(LEGACY_FATIGUE_MATERIAL_REVIEW.to_owned());
        }
    }
    add_warnings(&mut summary.warnings, warnings);
    add_warnings(&mut summary.notes, notes);
}

fn add_drop_warnings(summary: &mut fx_fea_types::WireResultSummary, study: &FeaStudy) {
    add_warnings(&mut summary.warnings, study.analysis.legacy_drop_velocity_warning(&study.id).into_iter().collect());
    if summary.drop_test.as_ref().is_some_and(|drop| drop.floor_contact_detected) {
        // True of every drop that lands, so a note: the safety assessment withholds the verdict.
        let note = "Local impact stress peaks and their safety factors are mesh-dependent estimates. Repeat the drop test with a finer mesh and compare \
             the results before relying on them.";
        add_warnings(&mut summary.notes, vec![note.to_owned()]);
    }
}

/// Append each of `more` to `warnings` once.
fn add_warnings(warnings: &mut Vec<String>, more: Vec<String>) {
    for w in more {
        if !warnings.contains(&w) {
            warnings.push(w);
        }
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

/// The CAD material of single-body `study`'s bound placement when the study follows its CAD material, else `None`.
#[must_use]
pub fn single_body_cad_material(session: &Session, study: &FeaStudy) -> Option<WireMaterial> {
    if !study.use_cad_material {
        return None;
    }
    let world = assembly::single_body_world_name(&session.doc, &session.model.state(), study)?;
    cad_material::cad_material_for_body(session, &world)
}

/// Every body `study` analyses with the material it would solve with in `session`, labelled, in
/// order: the one body of a single-body study, else each of [`FeaStudy::bodies`] (a body whose
/// instance is gone keeps its own or the study's material).
#[must_use]
pub fn solve_materials(session: &Session, study: &FeaStudy) -> Vec<(String, WireMaterial)> {
    if !study.is_multibody() {
        return vec![(study.body.clone(), solved_material(study, single_body_cad_material(session, study)).0)];
    }
    let live = assembly::list_live_bodies(&session.doc, &session.model.state());
    let of = |(i, body): (usize, &FeaStudyBody)| {
        let world = live.iter().find(|e| e.key == body.key).map(|e| e.world_name.as_str());
        let cad = world.filter(|_| body.use_cad_material).and_then(|w| cad_material::cad_material_for_body(session, w));
        (assembly::study_body_label(study, i), body_solved_material(study, body, cad).0)
    };
    study.bodies.iter().enumerate().map(of).collect()
}

/// A load, ratio, surface or design-life edit must never silently approve the curve
/// for another alloy. An explicit switch to that alloy's handbook strengths is an
/// intentional replacement. Typed curves need a separate confirmation after a swap.
fn bind_fatigue_materials(materials: &[(String, WireMaterial)], before: Option<&FeaStudy>, study: &mut FeaStudy, confirm: bool) -> Result<()> {
    let Some(config) = &study.fatigue else {
        if confirm {
            return Err(bad(UPDATE_CMD, "enable fatigue before confirming its materials"));
        }
        study.fatigue_materials = None;
        return Ok(());
    };
    let old = before.and_then(|st| st.fatigue.as_ref());
    let replaced = old.is_some_and(|previous| {
        previous.ultimate_pa != config.ultimate_pa
            || previous.endurance_pa != config.endurance_pa
            || previous.endurance_cycles != config.endurance_cycles
            || previous.sn_curve != config.sn_curve
    });
    if old.is_some() && !replaced && !confirm {
        return Ok(());
    }
    let solved = || materials.iter().map(|(_, m)| m);
    if confirm {
        let named: Vec<_> = materials.iter().map(|(name, m)| (name.as_str(), m)).collect();
        if let (_, Some(warning)) = fatigue_data::strength_remarks(config, &study.material, &named) {
            return Err(bad(UPDATE_CMD, format!("{warning}. Replace these strengths before confirming the fatigue curve.")));
        }
    }
    let key = FeaStudy::fatigue_material_key(solved());
    if old.is_none() || confirm || fatigue_data::matching_handbook(config, solved()) || study.fatigue_materials.as_ref() == Some(&key) {
        study.fatigue_materials = Some(key);
    } else {
        // Replacing an unconfirmed curve invalidates the old material's approval too.
        // Returning to that alloy cannot silently approve data entered for another.
        study.fatigue_materials = None;
    }
    Ok(())
}

/// On first enabling fatigue use the panel's material defaults. On edits keep the study's own choices, including
/// the Goodman correction of older studies. An explicit surface of `null` leaves it unsaid.
fn settle_fatigue(p: &Value, before: Option<&FeaStudy>, study: &mut FeaStudy, materials: &[(String, WireMaterial)]) -> Option<String> {
    let given = p.get("fatigue")?;
    let choose_surface = given.get("surface").is_none();
    let choose_mean = given.get("mean_stress").is_none();
    if !choose_surface && !choose_mean {
        return None;
    }
    let had = before.and_then(|b| b.fatigue.as_ref());
    let config = study.fatigue.as_mut()?;
    if choose_mean {
        config.mean_stress = had
            .map(|c| c.mean_stress)
            .or_else(|| fatigue_data::shared_handbook_strengths(materials.iter().map(|(_, m)| m)).map(|h| h.mean_stress))
            .unwrap_or_default();
    }
    if !choose_surface {
        return None;
    }
    config.surface = match had {
        Some(previous) => previous.surface,
        None => fatigue_data::usual_surface(config, &materials.iter().map(|(_, m)| m).collect::<Vec<_>>()),
    };
    let surface = config.surface?;
    Some(fatigue_data::unsaid_surface_text(config, surface, had.is_some()))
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
/// a gravity or centrifugal load needs mass; a thermal or thermal-stress study needs a positive
/// conductivity (and an expansion coefficient for thermal stress) and a temperature or convection
/// condition; airflow heating its solid needs a conductivity, density and specific heat (see
/// [`material_needs::material_gap_of`]); a transient thermal study needs a positive conductivity,
/// density and specific heat
/// but no heat sink (an insulated part heating up is a valid transient); a harmonic study needs a
/// density and at least one mechanical load; a static study keeps the worker's own checks.
pub fn check_analysis_ready(study: &FeaStudy, material: &WireMaterial) -> std::result::Result<(), SolveFailure> {
    if let Some((name, message)) = zero_gravity_error(study) {
        return Err(invalid_input(message, Some(name), "Set the gravity acceleration vector in m/s²"));
    }
    if study.analysis.is_nonlinear()
        && let Err(msg) = validate_preload_load_names(study)
    {
        return Err(invalid_input(msg, Some(&study.name), "Rename duplicate loads and select only uniquely named mechanical loads as bolt preloads"));
    }
    if study.analysis.is_transient_thermal() {
        return check_transient_ready(study, material);
    }
    if study.analysis.is_topology() {
        if !study.loads.iter().any(|l| !l.is_thermal()) {
            return Err(invalid_input(TOPOLOGY_NEEDS_LOADS, Some(&study.name), "Add a force, pressure or other load to the study, then solve again"));
        }
        if !study.constraints.iter().any(|c| !matches!(c, WireConstraint::Temperature { .. })) {
            return Err(invalid_input(
                TOPOLOGY_NEEDS_SUPPORTS,
                Some(&study.name),
                "Add a fixed support or another structural support, then solve again",
            ));
        }
        return Ok(());
    }
    if study.analysis.is_cfd() {
        // The flow domain and the solid heat power are the boundary conditions: no supports or
        // loads. Conjugate heat transfer conducts through the solid, so it needs a conductivity.
        if study.analysis.is_cfd_thermal() && !material.conductivity_w_m_k.is_some_and(|k| k.is_finite() && k > 0.0) {
            return Err(invalid_input(
                format!("conjugate heat transfer needs the solid's thermal conductivity, and material `{}` has none", material.name),
                Some(&study.name),
                "Set the material's thermal conductivity (W/(m*K)) on the study, assign a CAD material that has one, or turn off thermal coupling",
            ));
        }
        // Airflow heating the solid stores heat in it: the same density and specific heat the
        // panel's readiness check asks for ([`material_needs::material_gap_of`]).
        if let Some(gap) = material_needs::material_gap_of(study, material) {
            return Err(invalid_input(
                format!("airflow heating the solid needs {}, and material `{}` has none", gap.property(), material.name),
                Some(&study.name),
                "Pick a material preset or set the missing property on the study, or set the solid heat power to 0",
            ));
        }
        return Ok(());
    }
    if study.analysis.is_drop_test() {
        return check_density(study, material, "a drop test");
    }
    if study.analysis.is_random_vibration() {
        check_density(study, material, "a random vibration study")?;
        if !study.constraints.iter().any(|c| !matches!(c, WireConstraint::Temperature { .. })) {
            return Err(invalid_input(
                PSD_NEEDS_SUPPORTS,
                Some(&study.name),
                "Add a fixed support where the part is mounted on the shaker, then solve again",
            ));
        }
        return Ok(());
    }
    if study.analysis.is_harmonic() {
        if !study.loads.iter().any(|l| !l.is_thermal()) {
            return Err(invalid_input(HARMONIC_NEEDS_LOADS, Some(&study.name), "Add a force, pressure or other load to the study, then solve again"));
        }
        if !material.density_kg_m3.is_some_and(|d| d.is_finite() && d > 0.0) {
            return Err(invalid_input(
                format!("a harmonic study needs a positive mass density, and material `{}` has none", material.name),
                Some(&study.name),
                "Choose a material with density (pick a preset or assign a CAD material)",
            ));
        }
        return Ok(());
    }
    if study.analysis.uses_thermal() {
        return check_thermal_ready(study, material);
    }
    if study.analysis.is_buckle() {
        if study.loads.is_empty() {
            return Err(invalid_input(BUCKLE_NEEDS_LOADS, Some(&study.name), "Add a force, pressure or other load to the study, then solve again"));
        }
        let body_load = study.loads.iter().any(|l| matches!(l, WireLoad::Gravity { .. } | WireLoad::Centrifugal { .. }));
        if body_load && !material.density_kg_m3.is_some_and(|d| d.is_finite() && d > 0.0) {
            return Err(invalid_input(
                format!("a gravity or centrifugal load needs a positive mass density, and material `{}` has none", material.name),
                Some(&study.name),
                "Choose a material with density (pick a preset or assign a CAD material)",
            ));
        }
        return Ok(());
    }
    if study.analysis.is_modal() && !material.density_kg_m3.is_some_and(|d| d.is_finite() && d > 0.0) {
        return Err(invalid_input(
            format!("modal analysis needs a positive mass density, and material `{}` has none", material.name),
            Some(&study.name),
            "Choose a material with density (pick a preset or assign a CAD material)",
        ));
    }
    Ok(())
}

/// A positive, finite mass density on the solved material, which `what` (an analysis) needs.
fn check_density(study: &FeaStudy, material: &WireMaterial, what: &str) -> std::result::Result<(), SolveFailure> {
    if material.density_kg_m3.is_some_and(|d| d.is_finite() && d > 0.0) {
        return Ok(());
    }
    Err(invalid_input(
        format!("{what} needs a positive mass density, and material `{}` has none", material.name),
        Some(&study.name),
        "Choose a material with density (pick a preset or assign a CAD material)",
    ))
}

/// Thermal and thermal-stress preconditions: a positive conductivity, a thermal expansion
/// coefficient for thermal stress, and at least one temperature or convection condition (a heat
/// sink fixing the temperature level).
fn check_thermal_ready(study: &FeaStudy, material: &WireMaterial) -> std::result::Result<(), SolveFailure> {
    let material_hint = "Set the material's thermal conductivity (W/(m*K)) on the study or assign a CAD material that has one";
    if !material.conductivity_w_m_k.is_some_and(|k| k.is_finite() && k > 0.0) {
        return Err(invalid_input(
            format!("a thermal study needs a positive thermal conductivity, and material `{}` has none", material.name),
            Some(&study.name),
            material_hint,
        ));
    }
    if study.analysis.is_thermal_stress() && !material.thermal_expansion_1_k.is_some_and(f64::is_finite) {
        return Err(invalid_input(
            format!("a thermal stress study needs a coefficient of thermal expansion, and material `{}` has none", material.name),
            Some(&study.name),
            "Set the material's thermal expansion (1/K) on the study or assign a CAD material that has one",
        ));
    }
    let has_sink = study.constraints.iter().any(|c| matches!(c, WireConstraint::Temperature { .. }))
        || study.loads.iter().any(|l| matches!(l, WireLoad::Convection { .. }));
    if !has_sink {
        return Err(invalid_input(
            THERMAL_NEEDS_SINK,
            Some(&study.name),
            "Add a Temperature condition or a Convection load to the study, then solve again",
        ));
    }
    Ok(())
}

/// Transient thermal preconditions: a positive conductivity, mass density and specific heat (the
/// heat capacity `rho * c_p` stores heat between time steps). No sink is needed.
fn check_transient_ready(study: &FeaStudy, material: &WireMaterial) -> std::result::Result<(), SolveFailure> {
    let positive = |v: Option<f64>| v.is_some_and(|v| v.is_finite() && v > 0.0);
    let missing = [
        (positive(material.conductivity_w_m_k), "thermal conductivity", "thermal conductivity (W/(m*K))"),
        (positive(material.density_kg_m3), "mass density", "mass density (kg/m³ — pick a preset or assign a CAD material)"),
        (positive(material.specific_heat_j_kg_k), "specific heat", "specific heat (J/(kg*K))"),
    ];
    if let Some((_, what, field)) = missing.iter().find(|(ok, ..)| !ok) {
        return Err(invalid_input(
            format!("a transient thermal study needs a positive {what}, and material `{}` has none", material.name),
            Some(&study.name),
            &format!("Set the material's {field} on the study or assign a CAD material that has one"),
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
    solve_prepared_inner(prepared, study, worker_bin, cache_dir, bypass_cache, export_volume_vtu, cancel, progress).map(|(done, _)| done)
}

/// Solve `study` on already prepared geometry requesting the worker's volume `.vtu` and returning
/// its verified bytes alongside [`CompletedSolve`] so volumetric export never races a follow-up
/// cache read against concurrent same-job writes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_prepared_volume_vtu(
    prepared: &PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    bypass_cache: bool,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> std::result::Result<(CompletedSolve, Option<Vec<u8>>), SolveFailure> {
    solve_prepared_inner(prepared, study, worker_bin, cache_dir, bypass_cache, true, cancel, progress)
}

#[allow(clippy::too_many_arguments)]
fn solve_prepared_inner(
    prepared: &PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    bypass_cache: bool,
    export_volume_vtu: bool,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> std::result::Result<(CompletedSolve, Option<Vec<u8>>), SolveFailure> {
    let staleness = prepared.staleness(study);
    // Every CFD solve asks for the full volume mesh: a re-solve is the costliest step to repeat, so
    // the cache entry it leaves always holds the mesh. The solve key (`staleness`) is not affected.
    // Only an explicitly requested mesh makes a failed cache write fail the solve: a CFD solve that
    // asks for it implicitly still returns its result when the cache cannot keep it.
    let require_cache_commit = export_volume_vtu;
    let export_volume_vtu = export_volume_vtu || study.analysis.is_cfd();
    let job = WireJob {
        fatigue: study.fatigue.as_ref().map(|config| fatigue_data::solver_config(config, prepared.bodies().map(|b| &b.material))),
        shell: if study.is_multibody() { None } else { study.shell.clone() },
        contacts: study.contacts.clone(),
        protocol_version: PROTOCOL_VERSION,
        job_id: staleness.solve_hash.clone(),
        study_id: study.id.clone(),
        geometry: prepared.primary.adapted.geometry.clone(),
        material: prepared.primary.material.clone(),
        mesh: study.mesh.clone(),
        constraints: study.constraints.clone(),
        loads: study.loads.clone(),
        limits: study.limits.clone(),
        export_volume_vtu,
        // The worker gets the resolved velocity mode of a drop test saved without one.
        analysis: study.analysis.with_resolved_drop_velocity_mode(),
        bodies: prepared.wire_bodies(study),
        ties: study.ties.clone(),
    };

    let expected_fingerprint = (!prepared.solver_fingerprint.is_empty()).then_some(prepared.solver_fingerprint.as_str());
    let executed = worker::execute_job_for_fingerprint(
        &job,
        &staleness.solve_hash,
        expected_fingerprint,
        require_cache_commit,
        worker_bin,
        cache_dir,
        bypass_cache,
        cancel,
        progress,
    )?;
    let mut summary = executed.summary;
    if study.analysis.is_drop_test() && summary.drop_test.is_none() {
        return Err(SolveFailure::plain("The drop result is missing the floor contact and impact summary."));
    }
    require_complete_strength(&mut summary, study, prepared.bodies());
    add_drop_warnings(&mut summary, study);

    let volume_field = summary.volume_field_file.as_ref().and_then(|_| worker::load_cached_volume_field(&staleness.solve_hash, cache_dir));
    Ok((
        CompletedSolve {
            volume_field,
            study_id: study.id.clone(),
            body: prepared.primary.adapted.body_name.clone(),
            bodies: prepared.body_names(),
            cached: executed.cached,
            staleness,
            inferred_face_warnings: prepared.inferred_face_warnings.clone(),
            summary,
            surface_field: executed.surface_field,
        },
        executed.volume_vtu_bytes,
    ))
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
    if !jobs::resolve_wait(params.wait) {
        let study_id = study.id.clone();
        let (worker_bin, cache_dir, bypass_cache) = (params.worker_bin, params.cache_dir, params.bypass_cache);
        let session_uid = s.uid;
        return start_job(SOLVE_CMD, &study_id, move |cancel, progress| {
            let completed = run_study_pipeline(
                &doc_json,
                &study,
                tolerance,
                worker_bin.as_deref(),
                cache_dir.as_deref(),
                bypass_cache,
                Some(cancel),
                Some(progress),
            )
            .map_err(|fail| fail.to_string())?;
            remember_solve_tolerance(session_uid, &study.id, tolerance, cache_dir.as_deref(), &completed.staleness.solve_hash);
            let reply = serde_json::to_value(solve_result(&study, &completed)).map_err(|e| e.to_string())?;
            Ok(jobs::JobDone { reply, completed: Some(std::sync::Arc::new(completed)) })
        });
    }
    let completed =
        run_study_pipeline(&doc_json, &study, tolerance, params.worker_bin.as_deref(), params.cache_dir.as_deref(), params.bypass_cache, None, None)
            .map_err(|fail| solve_error(SOLVE_CMD, &fail))?;
    remember_solve_tolerance(s.uid, &study.id, tolerance, params.cache_dir.as_deref(), &completed.staleness.solve_hash);
    let result = reply(SOLVE_CMD, solve_result(&study, &completed))?;
    remember_command_cache_dir(s.uid, &study.id, &completed.staleness.solve_hash, params.cache_dir.as_deref());
    Ok(result)
}

/// The reply of `sim.solve` for `completed`.
fn solve_result(study: &FeaStudy, completed: &CompletedSolve) -> SimSolveResult {
    SimSolveResult {
        study_id: completed.study_id.clone(),
        body: completed.body.clone(),
        bodies: if completed.bodies.len() > 1 { completed.bodies.clone() } else { Vec::new() },
        cached: completed.cached,
        staleness: completed.staleness.clone(),
        inferred_face_warnings: completed.inferred_face_warnings.clone(),
        summary: completed.summary.clone(),
        safety_assessment: study_safety_assessment(study, &completed.summary, None),
        param_warnings: Vec::new(),
    }
}

/// Start `run` as a background job of `cmd` on `study_id` and reply with its id ([`jobs`]).
pub(crate) fn start_job(
    cmd: &str,
    study_id: &str,
    run: impl FnOnce(&CancelHandle, &ProgressSlot) -> jobs::Outcome + Send + 'static,
) -> Result<Value> {
    let job_id = jobs::start(cmd, study_id, run).map_err(EngineError::Other)?;
    reply(
        cmd,
        SimJobStarted { job_id, command: cmd.to_owned(), study_id: study_id.to_owned(), status: SimJobState::Running, param_warnings: Vec::new() },
    )
}

/// `sim.status`: never waits.
fn run_status(_s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimStatusParams = parse_params(jobs::STATUS_CMD, p)?;
    let Some(job) = jobs::snapshot(params.job_id.as_deref()) else {
        return Err(bad(jobs::STATUS_CMD, no_job(params.job_id.as_deref())));
    };
    reply(
        jobs::STATUS_CMD,
        SimStatusResult {
            job_id: job.job_id,
            command: job.command,
            study_id: job.study_id,
            status: job.state,
            elapsed_ms: job.elapsed_ms,
            progress: job.progress,
            result: job.done.map(|d| d.reply),
            error: job.error,
            param_warnings: Vec::new(),
        },
    )
}

/// `sim.cancel`: stops the job's worker; its result is dropped.
fn run_cancel(_s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimCancelParams = parse_params(jobs::CANCEL_CMD, p)?;
    let Some((job_id, status, cancelled)) = jobs::cancel(params.job_id.as_deref()) else {
        return Err(bad(jobs::CANCEL_CMD, no_job(params.job_id.as_deref())));
    };
    reply(jobs::CANCEL_CMD, SimCancelResult { job_id, status, cancelled, param_warnings: Vec::new() })
}

fn no_job(job_id: Option<&str>) -> String {
    match job_id {
        Some(id) => format!("no simulation job `{id}` (jobs end with the app; the oldest finished ones are forgotten)"),
        None => "no simulation job has started: run sim.solve, sim.converge, sim.sweep, sim.optimize, sim.export.vtu, sim.export.stl or sim.report.html with `wait: false`".to_owned(),
    }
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
    converge::validate_drop_target(&study, params.face_name.as_deref(), params.probe_point_m).map_err(|fail| bad(CONVERGE_CMD, fail.message))?;
    let read = ResultRead::new(CONVERGE_CMD, s, &study.id, params.tolerance_relative, params.tolerance_absolute_mm, None)?;
    let doc_json = s.doc.to_json();
    if !jobs::resolve_wait(params.wait) {
        let study_id = study.id.clone();
        return start_job(CONVERGE_CMD, &study_id, move |cancel, progress| {
            let (worker_bin, cache_dir) = (params.worker_bin.as_deref(), params.cache_dir.as_deref());
            let (prepared, _, effective_tolerance) =
                read.prepare(&doc_json, &study, worker_bin, cache_dir, Some(cancel)).map_err(|fail| fail.to_string())?;
            let (report, fine, probe) = converge::converge_prepared_with_probe(
                &prepared,
                &study,
                worker_bin,
                cache_dir,
                params.face_name.as_deref().map(str::trim),
                params.probe_point_m,
                Some(cancel),
                Some(progress),
            )
            .map_err(|fail| fail.to_string())?;
            record_convergence_tolerances(cache_dir, &study.id, &report, &fine, effective_tolerance);
            let reply = serde_json::to_value(converge_result(report, &fine, effective_tolerance, probe, study.fatigue.as_ref()))
                .map_err(|e| e.to_string())?;
            Ok(jobs::JobDone { reply, completed: Some(std::sync::Arc::new(fine)) })
        });
    }
    let (worker_bin, cache_dir) = (params.worker_bin.as_deref(), params.cache_dir.as_deref());
    let (prepared, _, effective_tolerance) =
        read.prepare(&doc_json, &study, worker_bin, cache_dir, None).map_err(|fail| solve_error(CONVERGE_CMD, &fail))?;
    let (report, fine, probe) = converge::converge_prepared_with_probe(
        &prepared,
        &study,
        worker_bin,
        cache_dir,
        params.face_name.as_deref().map(str::trim),
        params.probe_point_m,
        None,
        None,
    )
    .map_err(|fail| solve_error(CONVERGE_CMD, &fail))?;
    record_convergence_tolerances(cache_dir, &study.id, &report, &fine, effective_tolerance);
    let result = reply(CONVERGE_CMD, converge_result(report, &fine, effective_tolerance, probe, study.fatigue.as_ref()))?;
    remember_command_cache_dir(s.uid, &study.id, &fine.staleness.solve_hash, cache_dir);
    Ok(result)
}

/// Record every convergence level's solve hash (Coarse, Medium and Fine) as refinement history
/// alongside its effective chord tolerance so explicit `solve_hash` pins round-trip cleanly after
/// a restart without displacing the study's last requested base solve.
fn record_convergence_tolerances(
    cache_dir: Option<&str>,
    study_id: &str,
    report: &fx_fea_types::ConvergenceReport,
    fine: &CompletedSolve,
    tolerance: Tolerance,
) {
    let mut hashes = std::collections::BTreeSet::new();
    for hash in report
        .levels
        .iter()
        .map(|level| &level.solve_hash)
        .chain(report.impact.iter().flat_map(|impact| impact.runs.iter().map(|run| &run.solve_hash)))
        .chain(std::iter::once(&fine.staleness.solve_hash))
    {
        if hashes.insert(hash) {
            solve_tolerances::record_refinement(cache_dir, study_id, hash, tolerance);
        }
    }
}

/// The reply of `sim.converge`: the report, its Fine level, effective geometry tolerance, probe
/// snap diagnostics, and any withheld safety or fatigue verdict. A cycle warning affects only fatigue.
fn converge_result(
    mut report: fx_fea_types::ConvergenceReport,
    fine: &CompletedSolve,
    effective_tolerance: Tolerance,
    probe: Option<converge::ProbeSnapInfo>,
    fatigue: Option<&WireFatigueConfig>,
) -> SimConvergeResult {
    let safety_assessment = safety_assessment(&fine.summary, Some(&report));
    let safety_factor_withheld = safety_assessment.status != SafetyStatus::Converged;
    if safety_factor_withheld {
        report.safety_factor_withheld = true;
        report.safety_factor = None;
    }
    let mut fine_summary = fine.summary.clone();
    let mut param_warnings = Vec::new();
    let (fatigue_withheld, diagnostic_fatigue, diagnostic_fine_safety_factor) = if safety_factor_withheld {
        let raw_fatigue = fine_summary.fatigue.take();
        let has_fatigue = raw_fatigue.is_some();
        let claim = if has_fatigue { "Headline safety factor and derived fatigue verdicts are" } else { "Headline safety factor is" };
        let notice = format!("{claim} withheld. {} Raw Fine-mesh values are diagnostic only.", safety_assessment.reason);
        add_warnings(&mut fine_summary.warnings, vec![notice.clone()]);
        param_warnings.push(notice);
        (has_fatigue, raw_fatigue, safety_assessment.diagnostic_safety_factor)
    } else if let Some(notice) = fatigue_review_warning(&fine_summary, fatigue) {
        add_warnings(&mut fine_summary.warnings, vec![notice.to_owned()]);
        param_warnings.push(notice.to_owned());
        (true, fine_summary.fatigue.take(), None)
    } else {
        (false, None, None)
    };
    let probe_schema = probe.map(|p| {
        let fine_h = report.levels.last().map_or(0.0, |l| l.target_size_m);
        if p.snap_distance_m > converge::probe_snap_warn_threshold_m(fine_h) {
            param_warnings.push(format!(
                "probe point ({:.3}, {:.3}, {:.3}) mm snapped {:.3} mm to nearest exterior surface vertex ({:.3}, {:.3}, {:.3}) mm",
                p.requested_point_m[0] * 1e3,
                p.requested_point_m[1] * 1e3,
                p.requested_point_m[2] * 1e3,
                p.snap_distance_m * 1e3,
                p.sampled_point_m[0] * 1e3,
                p.sampled_point_m[1] * 1e3,
                p.sampled_point_m[2] * 1e3,
            ));
        }
        schema::SimConvergeProbe {
            requested_point_m: p.requested_point_m,
            sampled_point_m: p.sampled_point_m,
            snap_distance_m: p.snap_distance_m,
            max_level_snap_distance_m: p.max_level_snap_distance_m,
        }
    });
    SimConvergeResult {
        study_id: fine.study_id.clone(),
        body: fine.body.clone(),
        bodies: if fine.bodies.len() > 1 { fine.bodies.clone() } else { Vec::new() },
        cached: fine.cached,
        inferred_face_warnings: fine.inferred_face_warnings.clone(),
        report,
        fine_summary,
        staleness: fine.staleness.clone(),
        geometry_tolerance: effective_geometry_tolerance(effective_tolerance),
        probe: probe_schema,
        safety_assessment,
        safety_factor_withheld,
        fatigue_withheld,
        diagnostic_fatigue,
        diagnostic_fine_safety_factor,
        param_warnings,
    }
}

/// Bonded-tie candidates between the bodies of multi-body `study`: touching (or within
/// `tolerance_m`) faces of different bodies. Read-only: the study is never changed.
///
/// # Errors
/// A single-body study, a missing body, or a worker failure.
pub fn suggest_study_ties(
    doc_json: &str,
    study: &FeaStudy,
    tolerance: Tolerance,
    tolerance_m: f64,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
) -> std::result::Result<Vec<WireTieSuggestion>, SolveFailure> {
    if study.bodies.len() < 2 {
        return Err(invalid_input(
            "tie suggestions need a multi-body study with at least two bodies",
            Some(&study.name),
            "Add a second body to the study's Bodies list, then suggest ties again",
        ));
    }
    let bodies = load_study_bodies(doc_json, study, tolerance).map_err(|e| match e {
        BodyLoadFailure::Missing(message) | BodyLoadFailure::PlacementGone(message) => {
            invalid_input(message, Some(&study.name), "Remove the missing body from the study or pick it again")
        }
        BodyLoadFailure::Error(message) => SolveFailure::plain(message),
    })?;
    let request =
        WireSuggestTiesRequest { protocol_version: PROTOCOL_VERSION, bodies: bodies.iter().map(PreparedBody::wire_body).collect(), tolerance_m };
    let _sync_permit = jobs::try_acquire_sync_slot().map_err(SolveFailure::plain)?;
    worker::suggest_ties(&request, worker_bin, cache_dir)
}

fn run_suggest_ties(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimTiesSuggestParams = parse_params(SUGGEST_TIES_CMD, p)?;
    validate_non_empty_text(SUGGEST_TIES_CMD, "study_id", &params.study_id)?;
    if let Some(bin) = &params.worker_bin {
        validate_path_text(SUGGEST_TIES_CMD, "worker_bin", bin)?;
    }
    let (lo, hi) = SUGGEST_TOLERANCE_MM;
    let tolerance_m = match params.tolerance_mm {
        Some(mm) if mm.is_finite() && (lo..=hi).contains(&mm) => mm * 1e-3,
        Some(_) => return Err(bad(SUGGEST_TIES_CMD, format!("`tolerance_mm` must be finite and in [{lo}, {hi}] mm"))),
        None => fx_fea_types::default_suggest_tolerance_m(),
    };
    let study = stored_study(SUGGEST_TIES_CMD, s, &params.study_id)?;
    if study.bodies.len() < 2 {
        return Err(bad(SUGGEST_TIES_CMD, format!("study `{}` has fewer than two bodies: add bodies before suggesting ties", study.id)));
    }
    let doc_json = s.doc.to_json();
    let suggestions = suggest_study_ties(&doc_json, &study, default_exchange_tolerance(), tolerance_m, params.worker_bin.as_deref(), None)
        .map_err(|fail| solve_error(SUGGEST_TIES_CMD, &fail))?;
    reply(SUGGEST_TIES_CMD, SimTiesSuggestResult { study_id: study.id, suggestions, param_warnings: Vec::new() })
}

/// How many (document, study) solve tolerances are remembered; the oldest go first.
const MAX_REMEMBERED_SOLVES: usize = 256;

// The desktop receives the JSON reply for synchronous commands. Keep the custom root private
// and scoped to the exact returned solve. Async jobs hand off the completed fields directly.
type CommandCacheDir = ((u64, String, String), String);
static COMMAND_CACHE_DIRS: std::sync::Mutex<Vec<CommandCacheDir>> = std::sync::Mutex::new(Vec::new());

fn remember_command_cache_dir(session_uid: u64, study_id: &str, solve_hash: &str, cache_dir: Option<&str>) {
    let mut dirs = COMMAND_CACHE_DIRS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    dirs.retain(|((uid, id, hash), _)| *uid != session_uid || id != study_id || hash != solve_hash);
    if let Some(dir) = cache_dir.map(str::trim).filter(|s| !s.is_empty() && s.len() <= MAX_PATH_LEN) {
        if dirs.len() >= MAX_REMEMBERED_SOLVES {
            dirs.remove(0);
        }
        dirs.push(((session_uid, study_id.to_owned(), solve_hash.to_owned()), dir.to_owned()));
    }
}

/// Custom cache root for a synchronous `sim.solve` or `sim.converge` result in this document.
/// Returns `None` for the default cache or when no matching handoff remains.
#[must_use]
pub fn command_cache_dir(session_uid: u64, study_id: &str, solve_hash: &str) -> Option<String> {
    let dirs = COMMAND_CACHE_DIRS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    dirs.iter().find(|((uid, id, hash), _)| *uid == session_uid && id == study_id && hash == solve_hash).map(|(_, dir)| dir.clone())
}

/// The chord tolerance each study was last solved with, per open document ([`Session::uid`]). The
/// tolerance keys a result (it changes the geometry the worker meshes) but is not part of the
/// stored study, so exports and reports read it here to find that same result again instead of
/// solving once more with the standard tolerance. [`solve_tolerances`] keeps it beside the cache
/// for after a restart.
static LAST_SOLVE_TOLERANCE: std::sync::Mutex<Vec<((u64, String), Tolerance)>> = std::sync::Mutex::new(Vec::new());

/// Remember that study `study_id` of document `session_uid` was solved to `solve_hash` with
/// `tolerance` (a `sim.solve`, or the Simulation panel's solve) in cache `cache_dir`: its exports
/// and reports read with it, in this run and (through [`solve_tolerances`]) after a restart.
pub fn remember_solve_tolerance(session_uid: u64, study_id: &str, tolerance: Tolerance, cache_dir: Option<&str>, solve_hash: &str) {
    solve_tolerances::record(cache_dir, study_id, solve_hash, tolerance);
    let mut last = LAST_SOLVE_TOLERANCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    last.retain(|((uid, id), _)| !(*uid == session_uid && id == study_id));
    if last.len() >= MAX_REMEMBERED_SOLVES {
        last.remove(0);
    }
    last.push(((session_uid, study_id.to_owned()), tolerance));
}

/// The tolerance study `study_id` of document `session_uid` was last solved with, if known.
#[must_use]
pub fn last_solve_tolerance(session_uid: u64, study_id: &str) -> Option<Tolerance> {
    let last = LAST_SOLVE_TOLERANCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    last.iter().find(|((uid, id), _)| *uid == session_uid && id == study_id).map(|(_, t)| *t)
}

/// The tolerance a command reads a study's geometry with: the one it names (at most one of the
/// two forms), else the one the study was last solved with in this document, else the standard one
/// (`true`: the caller may look for a recorded one, [`ResultRead::prepare`]).
fn command_tolerance(cmd: &str, session_uid: u64, study_id: &str, relative: Option<f64>, absolute_mm: Option<f64>) -> Result<(Tolerance, bool)> {
    match (relative, absolute_mm) {
        (Some(_), Some(_)) => Err(bad(cmd, "specify at most one of `tolerance_relative` or `tolerance_absolute_mm`")),
        (Some(rel), None) => Ok((Tolerance::Relative(rel), false)),
        (None, Some(mm)) => Ok((Tolerance::Absolute(mm), false)),
        (None, None) => Ok(last_solve_tolerance(session_uid, study_id).map_or_else(|| (default_exchange_tolerance(), true), |t| (t, false))),
    }
}

/// How a result is read for an export or a report: with which tolerance, and (when the caller
/// names it) which solve it must be.
#[derive(Debug, Clone)]
struct ResultRead {
    tolerance: Tolerance,
    /// Neither named nor solved with in this run: a solve recorded beside the cache
    /// ([`solve_tolerances`]) may say which tolerance the study was solved with.
    standard: bool,
    /// The command named its tolerance; otherwise a named solve is read with its own recorded one.
    named: bool,
    solve_hash: Option<String>,
}

fn tolerance_key(tolerance: Tolerance) -> (u8, u64) {
    match tolerance {
        Tolerance::Relative(rel) => (0, rel.to_bits()),
        Tolerance::Absolute(mm) => (1, mm.to_bits()),
        _ => (2, 0),
    }
}

type PreparedMemo<P> = Vec<((u8, u64), Tolerance, P, String)>;

fn memo_prepare_at<P, E>(
    memo: &mut PreparedMemo<P>,
    prepare_at: &mut impl FnMut(Tolerance) -> std::result::Result<(P, String), E>,
    tol: Tolerance,
) -> std::result::Result<usize, E> {
    let key = tolerance_key(tol);
    if let Some(idx) = memo.iter().position(|(k, _, _, _)| *k == key) {
        return Ok(idx);
    }
    let (prepared, hash) = prepare_at(tol)?;
    memo.push((key, tol, prepared, hash));
    Ok(memo.len().saturating_sub(1))
}

/// Try candidate base tolerances recorded in [`solve_tolerances`] for `study_id` (most recent
/// first, excluding convergence refinement history and unrelated study ids) until `prepare_at`
/// produces the exact recorded `solve_hash` with a cached result on disk. Memoizes `prepare_at`
/// per distinct tolerance so each tolerance is prepared at most once; falls back to
/// `default_tolerance` when no recorded base solve of `study_id` matches the cache.
fn select_recorded_tolerance<P, E>(
    study_id: &str,
    default_tolerance: Tolerance,
    cache_dir: Option<&str>,
    mut prepare_at: impl FnMut(Tolerance) -> std::result::Result<(P, String), E>,
    is_cached: impl Fn(&str) -> bool,
) -> std::result::Result<(P, Tolerance), E> {
    let mut memo: PreparedMemo<P> = Vec::new();

    // 1. Exact (study_id, solve_hash) base-solve matches for this study, most recent first,
    //    verified in cache. Unrelated study ids and convergence refinement levels never hijack.
    let study_entries = solve_tolerances::for_study(cache_dir, study_id);
    for (recorded_tol, recorded_hash) in &study_entries {
        let idx = memo_prepare_at(&mut memo, &mut prepare_at, *recorded_tol)?;
        if memo.get(idx).is_some_and(|(_, _, _, actual_hash)| actual_hash == recorded_hash && is_cached(actual_hash)) && idx < memo.len() {
            let (_, tol, prepared, _) = memo.swap_remove(idx);
            return Ok((prepared, tol));
        }
    }

    // 2. Otherwise use the default tolerance (cached if present, else fresh solve disclosed by caller).
    let default_idx = memo_prepare_at(&mut memo, &mut prepare_at, default_tolerance)?;
    if default_idx < memo.len() {
        let (_, tol, prepared, _) = memo.swap_remove(default_idx);
        return Ok((prepared, tol));
    }
    let (prepared, _) = prepare_at(default_tolerance)?;
    Ok((prepared, default_tolerance))
}

/// Match the base study or any convergence job, including every mesh and time scale of a drop.
fn resolve_pinned_study(study: &FeaStudy, prepared: &PreparedStudy, expected: &str) -> Option<FeaStudy> {
    if prepared.staleness(study).solve_hash == expected {
        return Some(study.clone());
    }
    if converge_refusal(&study.analysis).is_some() {
        return None;
    }
    converge::pinned_level(study, prepared, expected)
}

impl ResultRead {
    fn new(cmd: &str, s: &Session, study_id: &str, relative: Option<f64>, absolute_mm: Option<f64>, solve_hash: Option<String>) -> Result<Self> {
        let (tolerance, standard) = command_tolerance(cmd, s.uid, study_id, relative, absolute_mm)?;
        if let Some(hash) = &solve_hash
            && (hash.is_empty() || hash.len() > 128 || !hash.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(bad(cmd, "`solve_hash` must be the hexadecimal `solve_hash` a solve returned"));
        }
        Ok(Self { tolerance, standard, named: relative.is_some() || absolute_mm.is_some(), solve_hash })
    }

    /// Read `study` from the design with this tolerance and return
    /// `(prepared, effective_study, effective_tolerance)`. When the caller named a `solve_hash`, a
    /// study that now keys another result (at base mesh or any 3-level convergence level) is
    /// refused before anything is solved or written.
    ///
    /// A named solve is read with the tolerance recorded for it beside cache `cache_dir` (unless
    /// the command names one). Otherwise, with the standard tolerance only by default (a restart
    /// forgot the solve's), candidate recorded tolerances are tried in order until one matches a
    /// cached result on disk.
    fn prepare(
        &self,
        doc_json: &str,
        study: &FeaStudy,
        worker_bin: Option<&str>,
        cache_dir: Option<&str>,
        cancel: Option<&CancelHandle>,
    ) -> std::result::Result<(PreparedStudy, FeaStudy, Tolerance), SolveFailure> {
        if let Some(expected) = self.solve_hash.as_deref() {
            let tolerance = if self.named {
                self.tolerance
            } else {
                solve_tolerances::for_solve_in_study(cache_dir, &study.id, expected).unwrap_or(self.tolerance)
            };
            let prepared = prepare_study(doc_json, study, tolerance, worker_bin, cancel)?;
            if let Some(effective_study) = resolve_pinned_study(study, &prepared, expected) {
                return Ok((prepared, effective_study, tolerance));
            }
            let actual = prepared.staleness(study).solve_hash;
            return Err(invalid_input(
                format!(
                    "study `{}` no longer keys the solve `{expected}`: read with {} it keys `{actual}`, so the study, the design, the tolerance or the worker changed since that solve",
                    study.id,
                    describe_tolerance(tolerance)
                ),
                Some(&study.name),
                "Pass the tolerance it was solved with (`tolerance_relative` or `tolerance_absolute_mm`), or solve again and export that solve",
            ));
        }
        if self.standard {
            let (prepared, selected_tol) = select_recorded_tolerance(
                &study.id,
                self.tolerance,
                cache_dir,
                |tol| -> std::result::Result<(PreparedStudy, String), SolveFailure> {
                    let prepared = prepare_study(doc_json, study, tol, worker_bin, cancel)?;
                    let hash = prepared.staleness(study).solve_hash;
                    Ok((prepared, hash))
                },
                |hash| worker::load_cached_result(hash, cache_dir).is_some(),
            )?;
            return Ok((prepared, study.clone(), selected_tol));
        }
        let prepared = prepare_study(doc_json, study, self.tolerance, worker_bin, cancel)?;
        Ok((prepared, study.clone(), self.tolerance))
    }
}

/// A tolerance in words, for messages.
fn describe_tolerance(tolerance: Tolerance) -> String {
    match tolerance {
        Tolerance::Relative(rel) => format!("relative tolerance {rel}"),
        Tolerance::Absolute(mm) => format!("absolute tolerance {mm} mm"),
        _ => "the tolerance given".to_owned(),
    }
}

/// Why an export's or report's work failed: a solve, a refusal of the caller's input, or another
/// failure (writing the file).
enum ExportError {
    Solve(SolveFailure),
    Refused(String),
    Failed(String),
}

impl From<SolveFailure> for ExportError {
    fn from(fail: SolveFailure) -> Self {
        Self::Solve(fail)
    }
}

impl ExportError {
    fn into_engine(self, cmd: &str) -> EngineError {
        match self {
            Self::Solve(fail) => solve_error(cmd, &fail),
            Self::Refused(why) => bad(cmd, why),
            Self::Failed(why) => EngineError::Other(why),
        }
    }

    fn into_message(self) -> String {
        match self {
            Self::Solve(fail) => fail.to_string(),
            Self::Refused(why) | Self::Failed(why) => why,
        }
    }
}

/// Run an export's or report's `work`: at once when the command waits, else as a background job
/// ([`jobs`]) whose reply is the command's, so the desktop window never waits on a solve.
fn run_or_start<R: serde::Serialize>(
    cmd: &'static str,
    study_id: &str,
    wait: bool,
    work: impl FnOnce(Option<&CancelHandle>, Option<&ProgressSlot>) -> std::result::Result<R, ExportError> + Send + 'static,
) -> Result<Value> {
    if wait {
        let result = work(None, None).map_err(|e| e.into_engine(cmd))?;
        return reply(cmd, result);
    }
    start_job(cmd, study_id, move |cancel, progress| {
        let result = work(Some(cancel), Some(progress)).map_err(ExportError::into_message)?;
        let reply = serde_json::to_value(result).map_err(|e| e.to_string())?;
        Ok(jobs::JobDone { reply, completed: None })
    })
}

/// What a `sim.export.vtu` run needs from the solver, given what the cache holds for its solve hash:
/// `(fresh_solve, volume_rerun)`. A volume export of a solid whose solve is cached but whose volume
/// mesh is not solves again only to write that mesh; that is the same solve, not a cache miss.
fn vtu_export_solver_work(solve_cached: bool, volume_cached: bool, cfd: bool, volume_export: bool) -> (bool, bool) {
    let was_cached = if volume_export { volume_cached || (cfd && solve_cached) } else { solve_cached };
    (!was_cached && !solve_cached, !was_cached && solve_cached)
}

/// The notice for a volume export that re-ran the solver only to write the volume fields of a
/// solve already in the cache.
fn volume_rerun_warning(study_id: &str, solve_hash: &str) -> String {
    format!(
        "study `{study_id}` already has a cached solve (`{solve_hash}`) but no cached volume mesh: the solver was re-run to produce the volume fields for that same solve"
    )
}

/// Record a fresh solve triggered by an export or report so live and restarted sessions select
/// the same tolerance. Pinned solves record as refinement/pin-only history so they never displace
/// the study's last requested base solve.
fn record_export_fresh_solve(session_uid: u64, study_id: &str, solve_hash: &str, tolerance: Tolerance, cache_dir: Option<&str>, pinned: bool) {
    if pinned {
        solve_tolerances::record_refinement(cache_dir, study_id, solve_hash, tolerance);
    } else {
        remember_solve_tolerance(session_uid, study_id, tolerance, cache_dir, solve_hash);
    }
}

fn run_export_vtu(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimExportVtuParams = parse_params(EXPORT_VTU_CMD, p)?;
    if let Some(out) = &params.out_path {
        validate_path_text(EXPORT_VTU_CMD, "out_path", out)?;
    }
    if params.all_frames && params.volumetric {
        return Err(bad(EXPORT_VTU_CMD, "`all_frames` writes surface frames and a volume field keeps one frame: drop `volumetric` or `all_frames`"));
    }
    let study = stored_study(EXPORT_VTU_CMD, s, &params.study_id)?;
    if params.volumetric && export_vtu::is_shell_study(&study) {
        return Err(bad(EXPORT_VTU_CMD, "A shell study has no volume mesh; export the surface .vtu instead"));
    }
    let read = ResultRead::new(EXPORT_VTU_CMD, s, &study.id, params.tolerance_relative, params.tolerance_absolute_mm, params.solve_hash.clone())?;
    let pinned = read.solve_hash.is_some();
    let session_uid = s.uid;
    let doc_json = s.doc.to_json();
    let study_id = study.id.clone();
    run_or_start(EXPORT_VTU_CMD, &study_id, jobs::resolve_wait(params.wait), move |cancel, progress| {
        let (worker_bin, cache_dir) = (params.worker_bin.as_deref(), params.cache_dir.as_deref());
        let out_path = params.out_path.as_deref().map(std::path::Path::new);
        let (prepared, effective_study, effective_tolerance) = read.prepare(&doc_json, &study, worker_bin, cache_dir, cancel)?;
        let expected_hash = prepared.staleness(&effective_study).solve_hash;
        let solve_cached = worker::load_cached_result(&expected_hash, cache_dir).is_some();
        let volume_export = params.volumetric && !params.all_frames;
        let volume_cached = volume_export && worker::load_cached_volume_vtu(&expected_hash, cache_dir).ok().flatten().is_some();
        let (fresh_solve, volume_rerun) = vtu_export_solver_work(solve_cached, volume_cached, effective_study.analysis.is_cfd(), volume_export);
        if params.all_frames {
            let series = export_vtu::export_prepared_vtu_series(&prepared, &effective_study, worker_bin, cache_dir, out_path, cancel, progress)?;
            let mut param_warnings = Vec::new();
            if fresh_solve {
                record_export_fresh_solve(session_uid, &study.id, &series.solve_hash, effective_tolerance, cache_dir, pinned);
                param_warnings.push(format!(
                    "no cached result matched study `{}` with {}: ran a fresh solve (`{}`)",
                    study.id,
                    describe_tolerance(effective_tolerance),
                    series.solve_hash
                ));
            }
            return Ok(SimExportVtuResult {
                path: series.path.to_string_lossy().into_owned(),
                bytes: series.bytes,
                volumetric: false,
                solve_hash: series.solve_hash,
                frames: Some(series.frames),
                note: None,
                warnings: series.warnings,
                fresh_solve,
                param_warnings,
            });
        }
        let export =
            export_vtu::export_prepared_vtu(&prepared, &effective_study, worker_bin, cache_dir, out_path, params.volumetric, cancel, progress)?;
        let mut param_warnings = Vec::new();
        if fresh_solve {
            record_export_fresh_solve(session_uid, &study.id, &export.solve_hash, effective_tolerance, cache_dir, pinned);
            param_warnings.push(format!(
                "no cached result matched study `{}` with {}: ran a fresh solve (`{}`)",
                study.id,
                describe_tolerance(effective_tolerance),
                export.solve_hash
            ));
        } else if volume_rerun {
            param_warnings.push(volume_rerun_warning(&study.id, &export.solve_hash));
        }
        Ok(SimExportVtuResult {
            path: export.path.to_string_lossy().into_owned(),
            bytes: export.bytes,
            volumetric: export.volumetric,
            solve_hash: export.solve_hash,
            frames: None,
            note: export.note,
            warnings: export.warnings,
            fresh_solve,
            param_warnings,
        })
    })
}

fn run_export_stl(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimExportStlParams = parse_params(EXPORT_STL_CMD, p)?;
    if let Some(out) = &params.out_path {
        validate_path_text(EXPORT_STL_CMD, "out_path", out)?;
    }
    if let Some(bin) = &params.worker_bin {
        validate_path_text(EXPORT_STL_CMD, "worker_bin", bin)?;
    }
    let threshold = params.threshold.unwrap_or(export_iso::DEFAULT_STL_THRESHOLD);
    let (lo, hi) = export_iso::STL_THRESHOLD_RANGE;
    if !threshold.is_finite() || !(lo..=hi).contains(&threshold) {
        return Err(bad(EXPORT_STL_CMD, format!("`threshold` must be finite and in [{lo}, {hi}]")));
    }
    let study = stored_study(EXPORT_STL_CMD, s, &params.study_id)?;
    if !study.analysis.is_topology() {
        return Err(bad(
            EXPORT_STL_CMD,
            format!(
                "study `{}` is not a topology optimization study: STL export writes a topology result's kept solid (use sim.export.vtu for other results)",
                study.id
            ),
        ));
    }
    let read = ResultRead::new(EXPORT_STL_CMD, s, &study.id, params.tolerance_relative, params.tolerance_absolute_mm, params.solve_hash.clone())?;
    let pinned = read.solve_hash.is_some();
    let session_uid = s.uid;
    let doc_json = s.doc.to_json();
    let study_id = study.id.clone();
    run_or_start(EXPORT_STL_CMD, &study_id, jobs::resolve_wait(params.wait), move |cancel, progress| {
        let (worker_bin, cache_dir) = (params.worker_bin.as_deref(), params.cache_dir.as_deref());
        let (prepared, effective_study, effective_tolerance) = read.prepare(&doc_json, &study, worker_bin, cache_dir, cancel)?;
        let done = solve_prepared(&prepared, &effective_study, worker_bin, cache_dir, false, false, cancel, progress)?;
        let fresh_solve = !done.cached;
        let mut param_warnings = Vec::new();
        if fresh_solve {
            record_export_fresh_solve(session_uid, &study.id, &done.staleness.solve_hash, effective_tolerance, cache_dir, pinned);
            param_warnings.push(format!(
                "no cached result matched study `{}` with {}: ran a fresh solve (`{}`)",
                study.id,
                describe_tolerance(effective_tolerance),
                done.staleness.solve_hash
            ));
        }
        let volume = done.volume_field.as_ref().ok_or_else(|| {
            ExportError::Refused("these results carry no volume field (`volume_field.bin`): solve the study again with a current fea-worker".into())
        })?;
        let projection_beta = done.summary.topology.as_ref().and_then(|t| t.projection_beta);
        let mut warnings = done.summary.warnings;
        let unchecked = done.summary.topology.as_ref().and_then(|t| export_iso::unchecked_shape_warning(t, threshold, &warnings));
        warnings.extend(unchecked);
        let (data, triangle_count) =
            export_iso::topology_stl_bytes_with_beta(volume, threshold, &study.name, projection_beta).map_err(ExportError::Refused)?;
        let path = exports::publish_with_cancel(
            cache_dir,
            params.out_path.as_deref().map(std::path::Path::new),
            &study.id,
            &done.staleness.solve_hash,
            "stl",
            &data,
            cancel,
        )
        .map_err(ExportError::Refused)?;
        Ok(SimExportStlResult {
            path: path.to_string_lossy().into_owned(),
            triangle_count,
            threshold,
            bytes: data.len(),
            solve_hash: done.staleness.solve_hash,
            warnings,
            fresh_solve,
            param_warnings,
        })
    })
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
    if params.include_convergence && params.solve_hash.is_some() {
        return Err(bad(
            REPORT_HTML_CMD,
            "`solve_hash` cannot be combined with `include_convergence: true`: `solve_hash` pins a single solve, \
             whereas `include_convergence: true` runs a 3-level mesh convergence study and reports the Fine mesh — \
             omit `solve_hash` for a convergence report, or set `include_convergence: false` to report a pinned solve",
        ));
    }
    let study = stored_study(REPORT_HTML_CMD, s, &params.study_id)?;
    if params.include_convergence
        && let Some(refusal) = converge_refusal(&study.analysis)
    {
        return Err(bad(REPORT_HTML_CMD, format!("`include_convergence`: {refusal}")));
    }
    if params.include_convergence {
        converge::validate_drop_target(&study, None, None).map_err(|fail| bad(REPORT_HTML_CMD, fail.message))?;
    }
    let screenshot = params.screenshot_path.as_deref().map(|path| read_screenshot(REPORT_HTML_CMD, path)).transpose()?;
    let read = ResultRead::new(REPORT_HTML_CMD, s, &study.id, params.tolerance_relative, params.tolerance_absolute_mm, params.solve_hash.clone())?;
    let pinned = read.solve_hash.is_some();
    let session_uid = s.uid;
    let doc_json = s.doc.to_json();
    let study_id = study.id.clone();
    run_or_start(REPORT_HTML_CMD, &study_id, jobs::resolve_wait(params.wait), move |cancel, progress| {
        let (worker_bin, cache_dir) = (params.worker_bin.as_deref(), params.cache_dir.as_deref());
        let (prepared, effective_study, effective_tolerance) = read.prepare(&doc_json, &study, worker_bin, cache_dir, cancel)?;
        let geometry_tolerance = effective_geometry_tolerance(effective_tolerance);
        let mut param_warnings = Vec::new();
        let (completed, convergence, base_solve_hash, fine_solve_hash) = if params.include_convergence {
            let (report, fine) = converge::converge_prepared(&prepared, &study, worker_bin, cache_dir, None, None, cancel, progress)?;
            let base_hash = if let Some(impact) = report.impact.as_ref() {
                impact.runs.iter().find(|r| r.mesh_label == "Medium").map(|r| r.solve_hash.clone())
            } else {
                report.levels.iter().find(|l| l.label == "Medium").map(|l| l.solve_hash.clone())
            }
            .unwrap_or_else(|| prepared.staleness(&study).solve_hash);
            let fine_hash = fine.staleness.solve_hash.clone();
            record_convergence_tolerances(cache_dir, &study.id, &report, &fine, effective_tolerance);
            if !fine.cached {
                param_warnings.push(format!(
                    "convergence study ran a fresh Fine-mesh solve (`{fine_hash}`) for study `{}` with {}",
                    study.id,
                    describe_tolerance(effective_tolerance)
                ));
            }
            (fine, Some(report), Some(base_hash), Some(fine_hash))
        } else {
            let done = solve_prepared(&prepared, &effective_study, worker_bin, cache_dir, false, false, cancel, progress)?;
            if !done.cached {
                record_export_fresh_solve(session_uid, &study.id, &done.staleness.solve_hash, effective_tolerance, cache_dir, pinned);
                param_warnings.push(format!(
                    "no cached result matched study `{}` with {}: ran a fresh solve (`{}`)",
                    study.id,
                    describe_tolerance(effective_tolerance),
                    done.staleness.solve_hash
                ));
            }
            (done, None, None, None)
        };
        let fresh_solve = !completed.cached;
        let body_materials = if study.is_multibody() { prepared.body_materials() } else { Vec::new() };
        let report_study = if params.include_convergence { &study } else { &effective_study };
        let input = report_html::HtmlReportInput {
            solidcraft_version: SOLIDCRAFT_VERSION,
            worker_info: prepared.worker_info.as_ref(),
            study: report_study,
            material: &prepared.primary.material,
            material_from_cad: prepared.primary.material_from_cad,
            completed: &completed,
            body_materials: &body_materials,
            convergence: convergence.as_ref(),
            screenshot_png: screenshot.as_deref(),
        };
        let mut report_meta = report_html::ReportMeta::with_curve_tolerance(effective_tolerance);
        if let Some(base_hash) = &base_solve_hash {
            report_meta = report_meta.with_base_solve_hash(base_hash.clone());
        }
        let safety_assessment = study_safety_assessment(report_study, &completed.summary, convergence.as_ref());
        let safety_factor_withheld = report_html::safety_factor_withheld(&input);
        let html = report_html::render_html_report_with_meta(&input, &report_meta);
        let bytes = html.len();
        let path = exports::publish_with_cancel(
            cache_dir,
            params.out_path.as_deref().map(std::path::Path::new),
            &study.id,
            &completed.staleness.solve_hash,
            "html",
            html.as_bytes(),
            cancel,
        )
        .map_err(|e| ExportError::Failed(format!("{REPORT_HTML_CMD}: {e}")))?;
        Ok(SimReportHtmlResult {
            path: path.to_string_lossy().into_owned(),
            bytes,
            solve_hash: completed.staleness.solve_hash,
            base_solve_hash,
            fine_solve_hash,
            safety_assessment,
            safety_factor_withheld,
            warnings: completed.summary.warnings,
            fresh_solve,
            geometry_tolerance,
            param_warnings,
        })
    })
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

        // B2: one load lists a face once, at create and at update; separate loads may share it.
        let twice = json!([{"kind": "force_on_faces", "name": "Push", "face_names": ["F1:+x", "F1:-y", "F1:+x"], "force_n": [10, 0, 0]}]);
        let err = s.execute("sim.study.update", &json!({"id": "full", "loads": twice})).unwrap_err().to_string();
        assert!(err.contains("load `Push` lists face `F1:+x` more than once"), "{err}");
        let err = s.execute("sim.study.create", &json!({"id": "dup", "name": "Dup", "body": "Bar", "loads": twice})).unwrap_err().to_string();
        assert!(err.contains("more than once"), "{err}");
        assert!(studies(&s).iter().all(|x| x.id != "dup"), "a refused create stores nothing");
        assert_eq!(studies(&s).into_iter().next().unwrap(), st);
        let shared = json!([
            {"kind": "force_on_faces", "name": "Push", "face_names": ["F1:+x"], "force_n": [10, 0, 0]},
            {"kind": "pressure", "name": "Squeeze", "face_names": ["F1:+x"], "pressure_pa": 1000.0}
        ]);
        s.execute("sim.study.update", &json!({"id": "full", "loads": shared})).unwrap();
        assert_eq!(studies(&s).into_iter().next().unwrap().loads.len(), 2, "two loads may share a face");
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
    fn heated_airflow_needs_the_same_material_properties_as_the_panel() {
        let mut s = bar_session();
        let bare = json!({"name": "Bare", "young_pa": 7e10, "poisson": 0.33});
        s.execute("sim.study.create", &json!({"id": "air", "name": "Air", "body": "Bar", "material": bare, "analysis": {"kind": "modal"}})).unwrap();
        let mut study = studies(&s).into_iter().next().unwrap();
        study.analysis = WireAnalysisType::cfd_default();
        if let WireAnalysisType::CfdFlow { thermal_coupling, solid_heat_power_w, .. } = &mut study.analysis {
            *thermal_coupling = true;
            *solid_heat_power_w = 5.0;
        }
        let mut material = study.material.clone();
        material.conductivity_w_m_k = Some(200.0);
        material.density_kg_m3 = Some(2700.0);
        material.specific_heat_j_kg_k = None;
        let err = check_analysis_ready(&study, &material).unwrap_err().to_string();
        assert!(err.contains("specific heat"), "{err}");
        assert_eq!(material_needs::material_gap_of(&study, &material), Some(material_needs::MaterialGap::SpecificHeat));
        material.specific_heat_j_kg_k = Some(900.0);
        material.density_kg_m3 = None;
        let err = check_analysis_ready(&study, &material).unwrap_err().to_string();
        assert!(err.contains("density"), "{err}");
        material.density_kg_m3 = Some(2700.0);
        assert!(check_analysis_ready(&study, &material).is_ok());
        assert_eq!(material_needs::material_gap_of(&study, &material), None);
        // Unheated airflow (no solid heat power) needs none of them.
        if let WireAnalysisType::CfdFlow { solid_heat_power_w, .. } = &mut study.analysis {
            *solid_heat_power_w = 0.0;
        }
        material.specific_heat_j_kg_k = None;
        material.density_kg_m3 = None;
        assert!(check_analysis_ready(&study, &material).is_ok());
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

    // ----- Phase 3C: tied multi-body assemblies -----

    /// A component `Part` holding body `Block`, instanced twice (the second 40 mm along y).
    /// Returns the session and the two occurrence ids.
    fn two_instance_session() -> (Session, u64, u64) {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        let made = s.execute("component.create", &json!({"name": "Part"})).unwrap();
        let first = made["occurrence"].as_u64().unwrap();
        s.execute("solid.box", &json!({"length": 10, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Block"})).unwrap();
        s.execute("component.activate", &json!({"component": "root"})).unwrap();
        let second = s.execute("occurrence.copy", &json!({"component": "Part", "translate": [0, 40, 0]})).unwrap()["occurrence"].as_u64().unwrap();
        (s, first, second)
    }

    fn live(s: &Session) -> Vec<assembly::LiveBodyEntry> {
        assembly::list_live_bodies(&s.doc, &s.model.state())
    }

    fn key(definition: &str, path: &[u64]) -> fx_fea_types::FeaBodyKey {
        fx_fea_types::FeaBodyKey { definition: definition.into(), occurrence_path: path.to_vec() }
    }

    /// Both resolution paths agree: the live session and a fresh evaluation of the saved design.
    fn resolve_both(s: &Session, k: &fx_fea_types::FeaBodyKey) -> Option<String> {
        let live_name = assembly::resolve_body_key(&s.doc, &s.model.state(), k);
        let from_json = assembly::list_live_bodies_from_json(&s.doc.to_json()).unwrap();
        assert_eq!(assembly::resolve_in(&from_json, k), live_name, "session and saved-design resolution agree for {k:?}");
        live_name
    }

    #[test]
    fn assembly_instance_keys_survive_reorder_rename_and_sibling_delete() {
        let (mut s, first, second) = two_instance_session();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        assert_eq!(resolve_both(&s, &k1).as_deref(), Some("Block"));
        assert_eq!(resolve_both(&s, &k2).as_deref(), Some("Block (Part:2)"));
        assert_eq!(assembly::key_for_world_name(&s.doc, &s.model.state(), "Block (Part:2)"), Some(k2.clone()));

        // A two-body study bound by key, solved-with world names resolved off the saved design.
        let bodies = json!([{"key": k1, "label": "Block"}, {"key": k2, "label": "Block (Part:2)"}]);
        s.execute("sim.study.create", &json!({"id": "pair", "name": "Pair", "bodies": bodies})).unwrap();
        let study = studies(&s).into_iter().next().unwrap();
        assert_eq!(study.body, "Block", "an omitted `body` follows the first body");
        let names = |s: &Session| study_world_names(&s.doc.to_json(), &study);
        assert!(matches!(names(&s), Ok(n) if n == ["Block", "Block (Part:2)"]));

        // Single-body studies on each copy are bound to their placement, not to the world name.
        for (id, body) in [("solo1", "Block"), ("solo2", "Block (Part:2)")] {
            s.execute("sim.study.create", &json!({"id": id, "name": id, "body": body})).unwrap();
        }
        let solo = |s: &Session, id: &str| studies(s).into_iter().find(|st| st.id == id).unwrap();
        let bindings = assembly::SingleBodyBindings::from_metadata(&s.doc.metadata);
        assert_eq!(bindings.key_for(&solo(&s, "solo1")), Some(&k1));
        assert_eq!(bindings.key_for(&solo(&s, "solo2")), Some(&k2));
        let solo_names = |s: &Session, id: &str| study_world_names(&s.doc.to_json(), &solo(s, id));

        // Reorder the instances: world names may swap, keys do not.
        let before: Vec<u64> = s.doc.occurrences.iter().map(|o| o.id).collect();
        {
            let occ = &mut s.doc_mut().occurrences;
            let i = occ.iter().position(|o| o.id == first).unwrap();
            let j = occ.iter().position(|o| o.id == second).unwrap();
            occ.swap(i, j);
        }
        s.refresh();
        let after: Vec<u64> = s.doc.occurrences.iter().map(|o| o.id).collect();
        assert_ne!(before, after, "the instances were reordered");
        let (r1, r2) = (resolve_both(&s, &k1).unwrap(), resolve_both(&s, &k2).unwrap());
        assert_ne!(r1, r2, "two instances keep two distinct bodies");
        eprintln!(
            "PROOF reorder: occurrences {before:?} -> {after:?}; key {:?} -> `{r1}`, key {:?} -> `{r2}`",
            k1.occurrence_path, k2.occurrence_path
        );

        // Rename the component: world names follow, keys still resolve.
        s.execute("component.rename", &json!({"component": "Part", "name": "Widget"})).unwrap();
        let (r1, r2) = (resolve_both(&s, &k1).unwrap(), resolve_both(&s, &k2).unwrap());
        assert_ne!(r1, r2);
        eprintln!("PROOF rename Part->Widget: key {:?} -> `{r1}`, key {:?} -> `{r2}`", k1.occurrence_path, k2.occurrence_path);

        // Delete Instance 1: Instance 2's world name becomes `Block`, its key still finds it,
        // and Instance 1's key is gone (never re-bound to the survivor by name).
        s.execute("selection.delete", &json!({"occurrences": [first]})).unwrap();
        let world: Vec<String> = live(&s).into_iter().map(|e| e.world_name).collect();
        assert_eq!(world, ["Block"]);
        assert_eq!(resolve_both(&s, &k2).as_deref(), Some("Block"), "Instance 2 resolves to its new world name");
        assert_eq!(resolve_both(&s, &k1), None, "deleted Instance 1 resolves to nothing");
        eprintln!("PROOF delete Instance 1: key {:?} -> `Block`, key {:?} -> None", k2.occurrence_path, k1.occurrence_path);

        // A single-body study on the deleted copy refuses to solve the survivor, which now has
        // its world name `Block` (the replay: an unchanged study silently solved the copy 40 mm
        // away); the study on the survivor follows it to its new name.
        assert!(matches!(solo_names(&s, "solo2"), Ok(n) if n == ["Block"]), "the surviving copy's study follows its placement");
        match solo_names(&s, "solo1") {
            Err(BodyLoadFailure::PlacementGone(message)) => {
                assert!(message.contains("`Block`") && message.contains(&format!("instance path {first}")), "{message}");
                assert!(message.contains("will not solve another copy"), "{message}");
            }
            _ => panic!("a deleted copy's single-body study must be refused, not moved to the surviving copy"),
        }
        assert!(matches!(
            check_study_status(&s.doc.to_json(), &solo(&s, "solo1"), default_exchange_tolerance(), Some(NO_WORKER), None),
            CheckOutcome::BrokenBody
        ));
        let err = s.execute("sim.solve", &json!({"study_id": "solo1", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("no longer exists") && err.contains("Select the body again"), "{err}");
        // Writing a study back with its stored `body` unchanged keeps its placement: the
        // survivor's study stays on it although its stored name is stale, and an update that
        // picks no body leaves the deleted copy's study refused.
        let stale = solo(&s, "solo2").body;
        assert_eq!(stale, "Block (Part:2)");
        s.execute("sim.study.update", &json!({"id": "solo2", "name": "solo2", "body": stale})).unwrap();
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&solo(&s, "solo2")), Some(&k2));
        assert!(matches!(solo_names(&s, "solo2"), Ok(n) if n == ["Block"]));
        s.execute("sim.study.update", &json!({"id": "solo1", "name": "solo1 renamed"})).unwrap();
        assert!(matches!(solo_names(&s, "solo1"), Err(BodyLoadFailure::PlacementGone(_))));
        // Selecting the body again binds the study to the placement it names now.
        s.execute("sim.study.update", &json!({"id": "solo1", "body": "Block"})).unwrap();
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&solo(&s, "solo1")), Some(&k2));
        assert!(matches!(solo_names(&s, "solo1"), Ok(n) if n == ["Block"]));
        // A design saved before bindings existed (no binding key) still binds by name, and
        // deleting a study drops its binding.
        let mut legacy = s.doc.metadata.clone();
        legacy.remove(assembly::SINGLE_BODY_KEYS_METADATA_KEY);
        s.doc_mut().metadata = legacy;
        assert!(matches!(solo_names(&s, "solo2"), Ok(n) if n == ["Block (Part:2)"]), "an unbound study binds by its body name");
        s.execute("sim.study.update", &json!({"id": "solo2", "name": "Solo two"})).unwrap();
        assert_eq!(
            assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&solo(&s, "solo2")),
            None,
            "a body name matching no live body leaves the study unbound"
        );
        s.execute("sim.study.delete", &json!({"id": "solo1"})).unwrap();
        s.execute("sim.study.delete", &json!({"id": "solo2"})).unwrap();
        assert!(s.doc.metadata.get(assembly::SINGLE_BODY_KEYS_METADATA_KEY).is_none(), "no binding outlives its study");

        // The study reports the missing instance by name and path instead of solving the wrong body.
        match names(&s) {
            Err(BodyLoadFailure::Missing(message)) => {
                assert!(message.contains("`Block`") && message.contains(&format!("instance path {first}")), "{message}");
                assert!(message.contains(&format!("(the design has `Block` at instance path {second})")), "{message}");
            }
            _ => panic!("a deleted instance must be reported missing"),
        }
        assert!(matches!(
            check_study_status(&s.doc.to_json(), &study, default_exchange_tolerance(), Some(NO_WORKER), None),
            CheckOutcome::BrokenBody
        ));
        let err = s.execute("sim.solve", &json!({"study_id": "pair", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("no longer exists") && err.contains(&format!("instance path {first}")), "{err}");
    }

    /// A multi-body study made single-body again (an empty `bodies`) stays on its first body's
    /// placement, never the copy that answers to that body's name or stale label.
    #[test]
    fn a_multibody_study_made_single_body_keeps_its_first_placement() {
        let (mut s, first, second) = two_instance_session();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        // The copy comes first and has no label, so its stored `body` is the definition name,
        // which the original answers to.
        let bodies = json!([{"key": k2}, {"key": k1}]);
        s.execute("sim.study.create", &json!({"id": "pair", "name": "Pair", "bodies": bodies})).unwrap();
        assert_eq!(studies(&s)[0].body, "Block");
        s.execute("sim.study.update", &json!({"id": "pair", "bodies": []})).unwrap();
        let study = studies(&s).into_iter().next().unwrap();
        assert!(!study.is_multibody());
        assert_eq!(study.body, "Block (Part:2)", "the study names its first body's placement");
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&study), Some(&k2));
        assert!(matches!(study_world_names(&s.doc.to_json(), &study), Ok(n) if n == ["Block (Part:2)"]));
    }

    fn check_label(outcome: &CheckOutcome) -> String {
        match outcome {
            CheckOutcome::CacheHit(_) => "cache hit".into(),
            CheckOutcome::Stale { .. } => "stale".into(),
            CheckOutcome::BrokenBc { missing_faces } => format!("broken bc {missing_faces:?}"),
            CheckOutcome::BrokenBody => "broken body".into(),
            CheckOutcome::Error(e) => format!("error {e}"),
        }
    }

    #[test]
    fn airflow_ports_bind_each_copy_of_a_part_by_its_own_body() {
        let (mut s, first, second) = two_instance_session();
        // A quarter turn: the copy's local face names match the original's, its faces do not.
        s.execute("occurrence.move", &json!({"occurrence": second, "translate": [0, 0, 0], "axis": [0, 0, 1], "angle": "90 deg"})).unwrap();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        let bodies = json!([{"key": k1, "label": "Block"}, {"key": k2, "label": "Block (Part:2)"}]);
        let r = |body: u32, face: &str| json!({"body": body, "face": face});
        let duct = |inlet: Value, outlet: Value| {
            json!({"kind": "cfd_flow", "mode": "internal", "inlet_faces": ["F3:-x"], "outlet_faces": ["F3:-x"],
                   "inlet_face_refs": inlet, "outlet_face_refs": outlet})
        };
        // The same local name on each copy is two openings: one inlet, one outlet.
        let analysis = duct(json!([r(0, "F3:-x")]), json!([r(1, "F3:-x")]));
        s.execute("sim.study.create", &json!({"id": "duct", "name": "Duct", "bodies": bodies, "analysis": analysis})).unwrap();
        let study = studies(&s).into_iter().next().unwrap();
        let WireAnalysisType::CfdFlow { inlet_face_refs, outlet_face_refs, .. } = &study.analysis else { panic!("{:?}", study.analysis) };
        assert_eq!((inlet_face_refs[0].body, outlet_face_refs[0].body), (0, 1));
        // The job carries the references as stored.
        let job_analysis = serde_json::to_value(&study.analysis).unwrap();
        assert_eq!(job_analysis["outlet_face_refs"], json!([r(1, "F3:-x")]));

        // Refused: a body the study lacks, one opening on both ports, a repeat, a wind tunnel.
        for bad_analysis in [
            duct(json!([r(0, "F3:-x")]), json!([r(4, "F3:-x")])),
            duct(json!([r(1, "F3:-x")]), json!([r(1, "F3:-x")])),
            duct(json!([r(0, "F3:-x"), r(0, "F3:-x")]), json!([])),
            json!({"kind": "cfd_flow", "mode": "external", "inlet_face_refs": [r(0, "F3:-x")]}),
        ] {
            let res = s.execute("sim.study.update", &json!({"id": "duct", "analysis": bad_analysis}));
            assert!(res.is_err(), "{bad_analysis} must be refused");
        }
        assert_eq!(studies(&s)[0], study);

        // The face check sees each opening on its own body.
        let doc_json = s.doc.to_json();
        let tol = default_exchange_tolerance();
        assert!(matches!(check_study_status(&doc_json, &study, tol, Some(NO_WORKER), None), CheckOutcome::Stale { .. }));
        let mut broken = study.clone();
        if let WireAnalysisType::CfdFlow { outlet_face_refs, .. } = &mut broken.analysis {
            outlet_face_refs[0].face = "F3:nowhere".into();
        }
        match check_study_status(&doc_json, &broken, tol, Some(NO_WORKER), None) {
            CheckOutcome::BrokenBc { missing_faces } => assert_eq!(missing_faces, ["CFD outlet: Block (Part:2) :: F3:nowhere"]),
            other => panic!("a port on a missing face is a broken binding: {}", check_label(&other)),
        }

        // Removing the inlet's body takes the inlet; the outlet follows its body to index 0.
        let res = s.execute("sim.study.update", &json!({"id": "duct", "bodies": [{"key": k2, "label": "Block (Part:2)"}]})).unwrap();
        let warning = res["param_warnings"][0].as_str().unwrap_or_default().to_owned();
        assert!(warning.contains("the airflow inlet faces") && !warning.contains("outlet"), "{warning}");
        let after = studies(&s).into_iter().next().unwrap();
        let WireAnalysisType::CfdFlow { inlet_faces, inlet_face_refs, outlet_faces, outlet_face_refs, .. } = &after.analysis else {
            panic!("{:?}", after.analysis)
        };
        assert!(inlet_faces.is_empty() && inlet_face_refs.is_empty());
        assert_eq!(outlet_faces, &["F3:-x".to_owned()]);
        assert_eq!(outlet_face_refs, &[WireFaceRef { body: 0, face: "F3:-x".into() }]);
        assert_eq!(after.body, "Block (Part:2)");
    }

    #[test]
    fn multibody_studies_create_update_validate_and_check_bindings() {
        let (mut s, first, second) = two_instance_session();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        let bodies = json!([{"key": k1, "label": "Block"}, {"key": k2, "label": "Block (Part:2)", "use_cad_material": true}]);
        let tie = json!({"name": "Glue", "main": [{"body": 0, "face": "F3:+y"}], "secondary": [{"body": 1, "face": "F3:-y"}]});
        let fixed = json!([{"kind": "fixed", "name": "Clamp", "face_refs": [{"body": 0, "face": "F3:-y"}]}]);
        let created = s
            .execute("sim.study.create", &json!({"id": "pair", "name": "Pair", "bodies": bodies, "ties": [tie.clone()], "constraints": fixed}))
            .unwrap();
        assert_eq!(created["study"]["bodies"].as_array().unwrap().len(), 2);
        assert_eq!(created["study"]["ties"][0]["name"], "Glue");
        let study = studies(&s).into_iter().next().unwrap();
        assert!(study.is_multibody());
        assert_eq!(study.constraints[0].face_names(), &[] as &[String], "face_names may be omitted when face_refs are given");

        // Hostile or inconsistent shapes are refused without changing the study.
        for (field, bad_value) in [
            ("ties", json!([{"name": "Self", "main": [{"body": 0, "face": "F3:+y"}], "secondary": [{"body": 0, "face": "F3:-y"}]}])),
            ("ties", json!([{"name": "Far", "main": [{"body": 0, "face": "F3:+y"}], "secondary": [{"body": 7, "face": "F3:-y"}]}])),
            ("ties", json!([{"name": "Empty", "main": [], "secondary": [{"body": 1, "face": "F3:-y"}]}])),
            (
                "ties",
                json!([{"name": "Loose", "main": [{"body": 0, "face": "F3:+y"}], "secondary": [{"body": 1, "face": "F3:-y"}], "position_tolerance_m": -1.0}]),
            ),
            ("ties", json!([{"name": " ", "main": [{"body": 0, "face": "F3:+y"}], "secondary": [{"body": 1, "face": "F3:-y"}]}])),
            ("bodies", json!([{"key": k1}, {"key": k1}])),
            ("bodies", json!([{"key": {"definition": "", "occurrence_path": []}}])),
            ("bodies", json!([{"key": k1, "material": {"name": "Bad", "young_pa": -1.0, "poisson": 0.3}}])),
            ("constraints", json!([{"kind": "fixed", "name": "Off", "face_refs": [{"body": 2, "face": "F3:-y"}]}])),
            ("constraints", json!([{"kind": "fixed", "name": "Nothing"}])),
            ("loads", json!([{"kind": "pressure", "name": "P", "face_refs": [{"body": 9, "face": "F3:+y"}], "pressure_pa": 1.0}])),
            (
                "loads",
                json!([{"kind": "pressure", "name": "P", "face_refs": [{"body": 1, "face": "F3:+y"}, {"body": 1, "face": "F3:+y"}], "pressure_pa": 1.0}]),
            ),
        ] {
            let res = s.execute("sim.study.update", &json!({"id": "pair", field: bad_value}));
            assert!(res.is_err(), "{field} = {bad_value} must be refused");
        }
        assert_eq!(studies(&s)[0], study, "refused updates leave the study unchanged");

        // B2: a repeated body-qualified face is named with its body; the same face name on two
        // bodies is two faces, and two loads may share a face.
        let twice =
            json!([{"kind": "pressure", "name": "P", "face_refs": [{"body": 1, "face": "F3:+y"}, {"body": 1, "face": "F3:+y"}], "pressure_pa": 1.0}]);
        let err = s.execute("sim.study.update", &json!({"id": "pair", "loads": twice})).unwrap_err().to_string();
        assert!(err.contains("load `P` lists face `F3:+y` of body #1 more than once"), "{err}");
        let both = json!([
            {"kind": "pressure", "name": "P", "face_refs": [{"body": 0, "face": "F3:+y"}, {"body": 1, "face": "F3:+y"}], "pressure_pa": 1.0},
            {"kind": "pressure", "name": "Q", "face_refs": [{"body": 1, "face": "F3:+y"}], "pressure_pa": 2.0}
        ]);
        s.execute("sim.study.update", &json!({"id": "pair", "loads": both})).unwrap();
        s.execute("sim.study.update", &json!({"id": "pair", "loads": []})).unwrap();
        assert_eq!(studies(&s)[0], study);

        // Ties need two bodies: an update giving ties without them is refused, while removing the
        // second body takes the tie that was on it (as the panel's removal does) and says so.
        let res = s.execute("sim.study.update", &json!({"id": "pair", "bodies": [], "ties": [tie.clone()]}));
        assert!(res.is_err(), "ties without two bodies are refused");
        let res = s.execute("sim.study.update", &json!({"id": "pair", "bodies": []})).unwrap();
        let warning = res["param_warnings"][0].as_str().unwrap_or_default().to_owned();
        assert!(warning.contains("tie `Glue`") && !warning.contains("Clamp"), "{warning}");
        let single = studies(&s).into_iter().next().unwrap();
        assert!(!single.is_multibody() && single.ties.is_empty());
        assert_eq!(single.constraints.len(), 1);
        assert_eq!(single.constraints[0].resolved_face_refs(), study.constraints[0].resolved_face_refs(), "the clamp is on the body that stays");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(studies(&s)[0], study);
        assert!(s.execute("sim.study.create", &json!({"name": "Lonely", "body": "Block", "ties": [tie]})).is_err());
        assert!(s.execute("sim.study.create", &json!({"name": "Nameless"})).is_err(), "a study needs `body` or `bodies`");

        // Every binding checks against its own body: a face missing on body 1 names that body.
        let doc_json = s.doc.to_json();
        let tol = default_exchange_tolerance();
        let keys = match check_study_status(&doc_json, &study, tol, Some(NO_WORKER), None) {
            CheckOutcome::Stale { keys } => keys,
            other => panic!("a valid two-body study is stale (never solved): {}", check_label(&other)),
        };
        let mut broken = study.clone();
        broken.ties[0].secondary[0].face = "F3:nowhere".into();
        match check_study_status(&doc_json, &broken, tol, Some(NO_WORKER), None) {
            CheckOutcome::BrokenBc { missing_faces } => assert_eq!(missing_faces, ["Glue: Block (Part:2) :: F3:nowhere"]),
            _ => panic!("a tie bound to a missing face is a broken binding"),
        }

        // Ties, per-body materials and the body list all re-key the solve.
        let rekey = |st: &FeaStudy| match check_study_status(&doc_json, st, tol, Some(NO_WORKER), None) {
            CheckOutcome::Stale { keys } => keys,
            _ => panic!("stale expected"),
        };
        let mut no_tie = study.clone();
        no_tie.ties.clear();
        assert_ne!(rekey(&no_tie).solve_hash, keys.solve_hash, "removing a tie re-solves");
        assert_eq!(rekey(&no_tie).mesh_hash, keys.mesh_hash, "ties do not re-mesh");
        let mut soft = study.clone();
        soft.bodies[0].material = Some(WireMaterial {
            hardening_modulus_pa: None,
            specific_heat_j_kg_k: None,
            name: "Soft".into(),
            young_pa: 1e9,
            poisson: 0.3,
            density_kg_m3: None,
            yield_pa: None,
            conductivity_w_m_k: None,
            thermal_expansion_1_k: None,
            reference_temp_c: None,
        });
        assert_ne!(rekey(&soft).stiffness_hash, keys.stiffness_hash, "a body's material re-assembles");
        let mut swapped = study.clone();
        swapped.bodies.reverse();
        assert_ne!(rekey(&swapped).geometry_hash, keys.geometry_hash, "body order is part of the key (face_refs index it)");

        // Prepare reads both bodies from one snapshot (the missing worker is the only failure left).
        let err = s.execute("sim.solve", &json!({"study_id": "pair", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("fea-worker"), "only the missing worker remains: {err}");

        // Going back to one body: clear ties and bodies together.
        s.execute("sim.study.update", &json!({"id": "pair", "bodies": [], "ties": [], "constraints": []})).unwrap();
        let single = studies(&s).into_iter().next().unwrap();
        assert!(!single.is_multibody() && single.ties.is_empty());
        assert_eq!(single.body, "Block");
    }

    #[test]
    fn suggest_ties_is_read_only_and_refuses_hostile_input() {
        let (mut s, first, second) = two_instance_session();
        let bodies = json!([{"key": key("Block", &[first])}, {"key": key("Block", &[second])}]);
        s.execute("sim.study.create", &json!({"id": "pair", "name": "Pair", "bodies": bodies})).unwrap();
        s.execute("sim.study.create", &json!({"id": "one", "name": "One", "body": "Block"})).unwrap();
        let before = s.doc.metadata.get(FEA_METADATA_KEY).cloned();
        for params in [
            json!({"study_id": "one"}),
            json!({"study_id": "missing"}),
            json!({"study_id": " "}),
            json!({"study_id": "pair", "tolerance_mm": -1.0}),
            json!({"study_id": "pair", "tolerance_mm": 1e9}),
            json!({"study_id": "pair", "tolerance_mm": 0.0}),
            json!({"study_id": "pair", "unknown": true}),
            json!({"study_id": "pair", "worker_bin": NO_WORKER}),
            json!({"study_id": "pair", "tolerance_mm": 0.5, "worker_bin": NO_WORKER}),
        ] {
            assert!(s.execute("sim.ties.suggest", &params).is_err(), "{params}");
        }
        assert_eq!(s.doc.metadata.get(FEA_METADATA_KEY).cloned(), before, "suggesting never changes a study");
        let err = s.execute("sim.ties.suggest", &json!({"study_id": "pair", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("fea-worker"), "{err}");
    }

    const HOT_BC: &str = r#"[{"kind":"temperature","name":"Hot","face_names":["F1:-x"],"temperature_c":100.0}]"#;

    #[test]
    fn thermal_studies_create_update_switch_and_store_thermal_items() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(HOT_BC).unwrap();
        let created = s
            .execute(
                "sim.study.create",
                &json!({"id": "heat", "name": "Heat", "body": "Bar", "analysis": {"kind": "thermal"}, "constraints": bc,
                "loads": [
                    {"kind": "heat_flux", "name": "Sun", "face_names": ["F1:+z"], "flux_w_m2": 1000.0},
                    {"kind": "convection", "name": "Air", "face_names": ["F1:+x"], "film_w_m2_k": 25.0, "ambient_temp_c": 20.0},
                    {"kind": "heat_generation", "name": "Coil", "power_w_m3": 5e5}
                ]}),
            )
            .unwrap();
        assert_eq!(created["study"]["analysis"], json!({"kind": "thermal"}));
        let st = studies(&s).into_iter().next().unwrap();
        assert_eq!(st.analysis, WireAnalysisType::Thermal);
        assert_eq!(
            st.constraints,
            vec![WireConstraint::Temperature { name: "Hot".into(), face_names: vec!["F1:-x".into()], face_refs: Vec::new(), temperature_c: 100.0 }]
        );
        assert_eq!(st.loads.len(), 3);
        assert!(st.loads.iter().all(WireLoad::is_thermal));
        assert_eq!(load_faces(&st.loads[0]), Some(("Sun", ["F1:+z".to_owned()].as_slice())));
        assert_eq!(load_faces(&st.loads[2]), None, "heat generation is a body load");
        assert_eq!(constraint_faces(&st.constraints[0]), ("Hot", ["F1:-x".to_owned()].as_slice()));

        // Thermal stress defaults its reference temperature to 20 °C, and can name its own.
        s.execute("sim.study.update", &json!({"id": "heat", "analysis": {"kind": "thermal_stress"}})).unwrap();
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::ThermalStress { reference_temp_c: 20.0 });
        s.execute("sim.study.update", &json!({"id": "heat", "analysis": {"kind": "thermal_stress", "reference_temp_c": -40.0}})).unwrap();
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::ThermalStress { reference_temp_c: -40.0 });
        let material = json!({"name": "Alloy", "young_pa": 70e9, "poisson": 0.33, "conductivity_w_m_k": 167.0, "thermal_expansion_1_k": 23.1e-6,
            "reference_temp_c": 25.0});
        s.execute("sim.study.update", &json!({"id": "heat", "material": material})).unwrap();
        let st = studies(&s).into_iter().next().unwrap();
        assert_eq!(
            (st.material.conductivity_w_m_k, st.material.thermal_expansion_1_k, st.material.reference_temp_c),
            (Some(167.0), Some(23.1e-6), Some(25.0))
        );
        s.execute("sim.study.update", &json!({"id": "heat", "analysis": {"kind": "static"}})).unwrap();
        assert!(studies(&s)[0].analysis.is_static());
        // Deleting thermal items works like any other.
        s.execute("sim.study.update", &json!({"id": "heat", "constraints": [], "loads": []})).unwrap();
        let st = studies(&s).into_iter().next().unwrap();
        assert!(st.constraints.is_empty() && st.loads.is_empty());
    }

    #[test]
    fn thermal_settings_refuse_hostile_input() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(HOT_BC).unwrap();
        s.execute("sim.study.create", &json!({"id": "heat", "name": "Heat", "body": "Bar", "analysis": {"kind": "thermal"}, "constraints": bc}))
            .unwrap();
        let before = studies(&s);
        let mat = |extra: Value| {
            let mut m = json!({"name": "M", "young_pa": 200e9, "poisson": 0.3});
            if let (Some(o), Some(e)) = (m.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            json!({"material": m})
        };
        let hostile = [
            json!({"analysis": {"kind": "thermal_stress", "reference_temp_c": -300.0}}),
            json!({"analysis": {"kind": "thermal_stress", "reference_temp_c": 2e4}}),
            json!({"analysis": {"kind": "thermal_stress", "reference_temp_c": "hot"}}),
            mat(json!({"conductivity_w_m_k": 0.0})),
            mat(json!({"conductivity_w_m_k": -5.0})),
            mat(json!({"conductivity_w_m_k": 2e6})),
            mat(json!({"thermal_expansion_1_k": 0.5})),
            mat(json!({"thermal_expansion_1_k": -0.5})),
            mat(json!({"reference_temp_c": -274.0})),
            mat(json!({"reference_temp_c": 1e5})),
            json!({"constraints": [{"kind": "temperature", "name": "T", "face_names": ["F1:-x"], "temperature_c": -280.0}]}),
            json!({"constraints": [{"kind": "temperature", "name": "T", "face_names": ["F1:-x"], "temperature_c": 1e6}]}),
            json!({"constraints": [{"kind": "temperature", "name": "T", "face_names": [], "temperature_c": 50.0}]}),
            json!({"constraints": [{"kind": "temperature", "name": " ", "face_names": ["F1:-x"], "temperature_c": 50.0}]}),
            json!({"constraints": [{"kind": "temperature", "name": "T", "face_names": ["F1:-x"]}]}),
            json!({"constraints": [{"kind": "temperature", "name": "T", "face_refs": [{"body": 3, "face": "F1:-x"}], "temperature_c": 50.0}]}),
            json!({"loads": [{"kind": "heat_flux", "name": "Q", "face_names": ["F1:+x"], "flux_w_m2": 0.0}]}),
            json!({"loads": [{"kind": "heat_flux", "name": "Q", "face_names": ["F1:+x"], "flux_w_m2": 1e13}]}),
            json!({"loads": [{"kind": "heat_flux", "name": "Q", "face_names": [], "flux_w_m2": 10.0}]}),
            json!({"loads": [{"kind": "heat_flux", "name": "", "face_names": ["F1:+x"], "flux_w_m2": 10.0}]}),
            json!({"loads": [{"kind": "convection", "name": "H", "face_names": ["F1:+x"], "film_w_m2_k": 0.0, "ambient_temp_c": 20.0}]}),
            json!({"loads": [{"kind": "convection", "name": "H", "face_names": ["F1:+x"], "film_w_m2_k": -3.0, "ambient_temp_c": 20.0}]}),
            json!({"loads": [{"kind": "convection", "name": "H", "face_names": ["F1:+x"], "film_w_m2_k": 2e9, "ambient_temp_c": 20.0}]}),
            json!({"loads": [{"kind": "convection", "name": "H", "face_names": ["F1:+x"], "film_w_m2_k": 10.0, "ambient_temp_c": -500.0}]}),
            json!({"loads": [{"kind": "convection", "name": "H", "face_names": [], "film_w_m2_k": 10.0, "ambient_temp_c": 20.0}]}),
            json!({"loads": [{"kind": "heat_generation", "name": "G", "power_w_m3": 0.0}]}),
            json!({"loads": [{"kind": "heat_generation", "name": "G", "power_w_m3": 1e16}]}),
            json!({"loads": [{"kind": "heat_generation", "name": "G", "body": 1, "power_w_m3": 1e3}]}),
            json!({"loads": [{"kind": "heat_generation", "name": "\u{7}", "power_w_m3": 1e3}]}),
        ];
        for patch in hostile {
            let mut params = patch.clone();
            params["id"] = json!("heat");
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {patch}");
            let mut create = patch.clone();
            create["name"] = json!("H");
            create["body"] = json!("Bar");
            assert!(s.execute("sim.study.create", &create).is_err(), "created with hostile {patch}");
        }
        // NaN and infinities never even parse as JSON numbers; check the validators directly.
        let mut st = before[0].clone();
        st.analysis = WireAnalysisType::ThermalStress { reference_temp_c: f64::NAN };
        assert!(validate_study("t", &st).is_err());
        let mut st = before[0].clone();
        st.material.conductivity_w_m_k = Some(f64::INFINITY);
        assert!(validate_study("t", &st).is_err());
        let mut st = before[0].clone();
        st.loads = vec![WireLoad::HeatFlux { name: "Q".into(), face_names: vec!["F1:+x".into()], face_refs: Vec::new(), flux_w_m2: f64::NAN }];
        assert!(validate_study("t", &st).is_err());
        assert_eq!(studies(&s), before, "refused updates leave the study unchanged");
        // The boundaries themselves are accepted.
        s.execute(
            "sim.study.update",
            &json!({"id": "heat", "analysis": {"kind": "thermal_stress", "reference_temp_c": -273.15},
                "loads": [{"kind": "heat_generation", "name": "G", "body": 0, "power_w_m3": -1e15}]}),
        )
        .unwrap();
    }

    #[test]
    fn thermal_solves_need_conductivity_expansion_and_a_heat_sink() {
        let mut s = bar_session();
        let no_k = json!({"name": "Plain", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0});
        let bc: Value = serde_json::from_str(HOT_BC).unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "t", "name": "T", "body": "Bar", "material": no_k, "analysis": {"kind": "thermal"}, "constraints": bc}),
        )
        .unwrap();
        let st = studies(&s).into_iter().next().unwrap();
        let fail = check_analysis_ready(&st, &st.material).unwrap_err();
        assert_eq!(fail.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::InvalidInput));
        assert!(fail.message.contains("conductivity"), "{}", fail.message);
        let err = s.execute("sim.solve", &json!({"study_id": "t", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("conductivity"), "refused before the worker: {err}");

        // With conductivity, a thermal study passes; thermal stress also needs expansion.
        let mut ready = st.clone();
        ready.material.conductivity_w_m_k = Some(50.0);
        assert!(check_analysis_ready(&ready, &ready.material).is_ok());
        let mut ts = ready.clone();
        ts.analysis = WireAnalysisType::ThermalStress { reference_temp_c: 20.0 };
        let fail = check_analysis_ready(&ts, &ts.material).unwrap_err();
        assert!(fail.message.contains("thermal expansion"), "{}", fail.message);
        ts.material.thermal_expansion_1_k = Some(12e-6);
        assert!(check_analysis_ready(&ts, &ts.material).is_ok());

        // No temperature and no convection: the temperature level is undetermined.
        for analysis in [WireAnalysisType::Thermal, WireAnalysisType::ThermalStress { reference_temp_c: 20.0 }] {
            let mut floating = ts.clone();
            floating.analysis = analysis;
            floating.constraints.clear();
            floating.loads = vec![WireLoad::HeatFlux { name: "Q".into(), face_names: vec!["F1:+x".into()], face_refs: Vec::new(), flux_w_m2: 100.0 }];
            let fail = check_analysis_ready(&floating, &floating.material).unwrap_err();
            assert_eq!(fail.message, THERMAL_NEEDS_SINK);
            assert_eq!(fail.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::InvalidInput));
            floating.loads.push(WireLoad::Convection {
                name: "Air".into(),
                face_names: vec!["F1:+x".into()],
                face_refs: Vec::new(),
                film_w_m2_k: 10.0,
                ambient_temp_c: 20.0,
            });
            assert!(check_analysis_ready(&floating, &floating.material).is_ok(), "convection alone is a heat sink");
        }

        // A static study with the same plain material keeps its old checks.
        let mut stat = st;
        stat.analysis = WireAnalysisType::Static;
        assert!(check_analysis_ready(&stat, &stat.material).is_ok());
    }

    #[test]
    fn convergence_refuses_pure_thermal_but_not_thermal_stress() {
        assert_eq!(converge_refusal(&WireAnalysisType::Thermal), Some(CONVERGE_THERMAL_REFUSAL));
        assert_eq!(converge_refusal(&WireAnalysisType::ThermalStress { reference_temp_c: 20.0 }), None);
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(HOT_BC).unwrap();
        s.execute("sim.study.create", &json!({"id": "t", "name": "T", "body": "Bar", "analysis": {"kind": "thermal"}, "constraints": bc})).unwrap();
        let err = s.execute("sim.converge", &json!({"study_id": "t", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("Thermal Stress"), "{err}");
        let err =
            s.execute("sim.report.html", &json!({"study_id": "t", "include_convergence": true, "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("include_convergence"), "{err}");
        s.execute("sim.study.update", &json!({"id": "t", "analysis": {"kind": "thermal_stress"}})).unwrap();
        let err = s.execute("sim.converge", &json!({"study_id": "t", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(!err.contains("Thermal Stress study instead"), "thermal stress may converge; only the worker is missing: {err}");
    }

    #[test]
    fn cad_materials_carry_thermal_properties() {
        let mut s = bar_session();
        let fallback = cad_material::fallback_material();
        assert_eq!((fallback.conductivity_w_m_k, fallback.thermal_expansion_1_k, fallback.reference_temp_c), (Some(50.0), Some(12e-6), None));
        let expected = [
            ("Steel", 50.0, 12e-6),
            ("Stainless Steel", 16.0, 17e-6),
            ("Aluminum", 167.0, 23.1e-6),
            ("Copper", 385.0, 16.5e-6),
            ("Brass", 109.0, 19e-6),
            ("Titanium", 6.7, 8.6e-6),
            ("Cast Iron", 55.0, 10.8e-6),
            ("Glass", 1.05, 8.5e-6),
            ("ABS Plastic", 0.18, 90e-6),
            ("Nylon", 0.25, 80e-6),
            ("PLA", 0.13, 68e-6),
            ("Polycarbonate", 0.20, 65e-6),
        ];
        for (name, k, alpha) in expected {
            let m = cad_material::builtin_elastic_material(name, None).unwrap();
            assert_eq!((m.conductivity_w_m_k, m.thermal_expansion_1_k, m.reference_temp_c), (Some(k), Some(alpha), None), "{name}");
            assert!(validate_material("t", &m).is_ok(), "{name}");
        }
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Copper"})).unwrap();
        let cu = cad_material::cad_material_for_body(&s, "Bar").unwrap();
        assert_eq!((cu.conductivity_w_m_k, cu.thermal_expansion_1_k), (Some(385.0), Some(16.5e-6)));

        // A design material's card supplies its own (axis-averaged) thermal data.
        let card = json!({"schema_version":1,"designation":"Synthetic","family":"other",
        "sources":[{"id":"test","title":"Original synthetic fixture","kind":"illustrative"}],
        "properties":[
            {"source_id":"test","data":{"kind":"elasticity","model":{"symmetry":"isotropic","young_modulus_pa":12e9,"poisson_ratio":0.25}}},
            {"source_id":"test","data":{"kind":"thermal_conductivity","w_m_k":[2.0,3.0,4.0],"axes":"material123"}},
            {"source_id":"test","data":{"kind":"thermal_expansion","per_k":[5e-5,5e-5,5e-5],"axes":"material123"}}
        ]});
        s.execute("material.create", &json!({"name": "Fixture", "density_g_cm3": 1.5, "physical_card": card})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Fixture"})).unwrap();
        let fixture = cad_material::cad_material_for_body(&s, "Bar").unwrap();
        assert!((fixture.conductivity_w_m_k.unwrap() - 3.0).abs() < 1e-12);
        assert!((fixture.thermal_expansion_1_k.unwrap() - 5e-5).abs() < 1e-18);

        // A card without thermal data has none (the study refuses a thermal solve cleanly).
        let plain = json!({"schema_version":1,"designation":"Plain","family":"other",
            "sources":[{"id":"test","title":"Original synthetic fixture","kind":"illustrative"}],
            "properties":[{"source_id":"test","data":{"kind":"elasticity","model":{"symmetry":"isotropic","young_modulus_pa":12e9,"poisson_ratio":0.25}}}]});
        s.execute("material.create", &json!({"name": "PlainCard", "density_g_cm3": 1.5, "physical_card": plain})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "PlainCard"})).unwrap();
        let plain = cad_material::cad_material_for_body(&s, "Bar").unwrap();
        assert_eq!((plain.conductivity_w_m_k, plain.thermal_expansion_1_k), (None, None));
    }

    // ----- Phase 4A: nonlinear static, contact and plasticity -----

    #[test]
    fn nonlinear_studies_store_defaults_and_refuse_hostile_settings() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(BASE_BC).unwrap();
        s.execute("sim.study.create", &json!({"id": "nl", "name": "NL", "body": "Bar", "analysis": {"kind": "nonlinear_static"}, "constraints": bc}))
            .unwrap();
        let before = studies(&s);
        assert_eq!(before[0].analysis, WireAnalysisType::nonlinear_default());
        assert!(before[0].contacts.is_empty());
        let mat = |extra: Value| {
            let mut m = json!({"name": "M", "young_pa": 200e9, "poisson": 0.3, "yield_pa": 250e6});
            if let (Some(o), Some(e)) = (m.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            json!({"material": m})
        };
        let one_body_contact = json!([{"name": "C", "main": [{"body": 0, "face": "F1:-x"}], "secondary": [{"body": 0, "face": "F1:+x"}]}]);
        let hostile = [
            json!({"analysis": {"kind": "nonlinear_static", "initial_increment": 0.0}}),
            json!({"analysis": {"kind": "nonlinear_static", "initial_increment": -0.25}}),
            json!({"analysis": {"kind": "nonlinear_static", "initial_increment": 1.5}}),
            json!({"analysis": {"kind": "nonlinear_static", "initial_increment": "small"}}),
            json!({"analysis": {"kind": "nonlinear_static", "max_increments": 0}}),
            json!({"analysis": {"kind": "nonlinear_static", "max_increments": MAX_NONLINEAR_INCREMENTS + 1}}),
            json!({"analysis": {"kind": "nonlinear_static", "max_increments": -3}}),
            json!({"analysis": {"kind": "nonlinear_static", "line_search": "yes"}}),
            mat(json!({"hardening_modulus_pa": -1.0})),
            mat(json!({"hardening_modulus_pa": 200e9})),
            mat(json!({"hardening_modulus_pa": 5e11})),
            mat(json!({"hardening_modulus_pa": "stiff"})),
            json!({"material": {"name": "M", "young_pa": 200e9, "poisson": 0.3, "hardening_modulus_pa": 1e9}}),
            json!({"contacts": one_body_contact}),
            json!({"contacts": "all"}),
        ];
        for patch in hostile {
            let mut params = patch.clone();
            params["id"] = json!("nl");
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {patch}");
        }
        // NaN and infinities never parse as JSON numbers; check the validators directly.
        for edit in [
            |st: &mut FeaStudy| {
                st.analysis = WireAnalysisType::NonlinearStatic {
                    nonlinear_geometry: true,
                    initial_increment: f64::NAN,
                    max_increments: 10,
                    line_search: false,
                    arc_length: None,
                    preload_loads: Vec::new(),
                }
            },
            |st: &mut FeaStudy| st.material.hardening_modulus_pa = Some(f64::INFINITY),
            |st: &mut FeaStudy| st.material.hardening_modulus_pa = Some(f64::NAN),
        ] {
            let mut st = before[0].clone();
            st.material.yield_pa = Some(250e6);
            edit(&mut st);
            assert!(validate_study("t", &st).is_err());
        }
        assert_eq!(studies(&s), before, "refused updates leave the study unchanged");

        // The boundaries themselves are accepted: a perfectly plastic material, one full step.
        s.execute(
            "sim.study.update",
            &json!({"id": "nl", "analysis": {"kind": "nonlinear_static", "initial_increment": 1.0, "max_increments": MAX_NONLINEAR_INCREMENTS,
                "nonlinear_geometry": false, "line_search": true}}),
        )
        .unwrap();
        let mut params = mat(json!({"hardening_modulus_pa": 0.0}));
        params["id"] = json!("nl");
        s.execute("sim.study.update", &params).unwrap();
        let st = &studies(&s)[0];
        assert_eq!(st.material.hardening_modulus_pa, Some(0.0));
        assert_eq!(
            st.analysis,
            WireAnalysisType::NonlinearStatic {
                nonlinear_geometry: false,
                initial_increment: 1.0,
                max_increments: MAX_NONLINEAR_INCREMENTS,
                line_search: true,
                arc_length: None,
                preload_loads: Vec::new(),
            }
        );
        // Hardening is ignored by linear studies but still validated; switching kinds keeps it.
        s.execute("sim.study.update", &json!({"id": "nl", "analysis": {"kind": "static"}})).unwrap();
        assert_eq!(studies(&s)[0].material.hardening_modulus_pa, Some(0.0));
    }

    #[test]
    fn convergence_refuses_nonlinear_studies() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "nl", "name": "NL", "body": "Bar", "analysis": {"kind": "nonlinear_static"}})).unwrap();
        let err = s.execute("sim.converge", &json!({"study_id": "nl", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(CONVERGE_NONLINEAR_REFUSAL), "{err}");
        let err =
            s.execute("sim.report.html", &json!({"study_id": "nl", "include_convergence": true, "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(CONVERGE_NONLINEAR_REFUSAL), "{err}");
        assert_eq!(converge_refusal(&WireAnalysisType::nonlinear_default()), Some(CONVERGE_NONLINEAR_REFUSAL));
    }

    #[test]
    fn contact_pairs_validate_bind_rekey_and_need_a_multibody_nonlinear_study() {
        let (mut s, first, second) = two_instance_session();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        let bodies = json!([{"key": k1, "label": "Block"}, {"key": k2, "label": "Block (Part:2)"}]);
        let contact =
            json!({"name": "Contact 1", "main": [{"body": 0, "face": "F3:+y"}], "secondary": [{"body": 1, "face": "F3:-y"}], "friction": 0.2});
        let fixed = json!([{"kind": "fixed", "name": "Clamp", "face_refs": [{"body": 0, "face": "F3:-y"}]}]);
        let nonlinear = json!({"kind": "nonlinear_static"});

        // Contacts need two bodies and a nonlinear analysis.
        let err = s.execute("sim.study.create", &json!({"name": "Static", "bodies": bodies, "contacts": [contact.clone()]})).unwrap_err().to_string();
        assert!(err.contains(CONTACTS_NEED_NONLINEAR), "{err}");
        let err = s
            .execute("sim.study.create", &json!({"name": "One", "body": "Block", "analysis": nonlinear, "contacts": [contact.clone()]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains(CONTACTS_NEED_NONLINEAR), "{err}");
        s.execute(
            "sim.study.create",
            &json!({"id": "pair", "name": "Pair", "bodies": bodies, "analysis": nonlinear, "contacts": [contact.clone()], "constraints": fixed}),
        )
        .unwrap();
        let study = studies(&s).into_iter().next().unwrap();
        assert_eq!(study.contacts.len(), 1);
        assert_eq!((study.contacts[0].friction, study.contacts[0].penalty_scale), (0.2, None));

        let pair = |name: &str, main: Value, secondary: Value, extra: Value| {
            let mut c = json!({"name": name, "main": main, "secondary": secondary});
            if let (Some(o), Some(e)) = (c.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            c
        };
        let (m, sec) = (json!([{"body": 0, "face": "F3:+y"}]), json!([{"body": 1, "face": "F3:-y"}]));
        for bad_value in [
            json!([pair("Self", m.clone(), json!([{"body": 0, "face": "F3:-y"}]), json!({}))]),
            json!([pair("Far", m.clone(), json!([{"body": 7, "face": "F3:-y"}]), json!({}))]),
            json!([pair("Empty", json!([]), sec.clone(), json!({}))]),
            json!([pair("NoSecondary", m.clone(), json!([]), json!({}))]),
            json!([pair(" ", m.clone(), sec.clone(), json!({}))]),
            json!([pair("\u{7}", m.clone(), sec.clone(), json!({}))]),
            json!([pair("Twice", m.clone(), sec.clone(), json!({})), pair("Twice", m.clone(), sec.clone(), json!({}))]),
            json!([pair("Mu", m.clone(), sec.clone(), json!({"friction": -0.1}))]),
            json!([pair("Mu", m.clone(), sec.clone(), json!({"friction": 2.5}))]),
            json!([pair("Mu", m.clone(), sec.clone(), json!({"friction": "rough"}))]),
            json!([pair("K", m.clone(), sec.clone(), json!({"penalty_scale": 0.0}))]),
            json!([pair("K", m.clone(), sec.clone(), json!({"penalty_scale": -1.0}))]),
            json!([pair("K", m.clone(), sec.clone(), json!({"penalty_scale": 1e5}))]),
            json!([pair("Face", json!([{"body": 0, "face": ""}]), sec.clone(), json!({}))]),
            json!([{"name": "Partial", "main": m.clone()}]),
        ] {
            assert!(s.execute("sim.study.update", &json!({"id": "pair", "contacts": bad_value})).is_err(), "contacts = {bad_value} must be refused");
        }
        // Leaving the nonlinear kind (or the second body) with contact pairs is refused.
        let err = s.execute("sim.study.update", &json!({"id": "pair", "analysis": {"kind": "static"}})).unwrap_err().to_string();
        assert!(err.contains(CONTACTS_NEED_NONLINEAR), "{err}");
        let kept = serde_json::to_value(&study.contacts).unwrap();
        assert!(s.execute("sim.study.update", &json!({"id": "pair", "bodies": [], "constraints": [], "contacts": kept})).is_err());
        let mut nan = study.clone();
        nan.contacts[0].friction = f64::NAN;
        assert!(validate_study("t", &nan).is_err());
        nan.contacts[0].friction = 0.0;
        nan.contacts[0].penalty_scale = Some(f64::INFINITY);
        assert!(validate_study("t", &nan).is_err());
        assert_eq!(studies(&s)[0], study, "refused updates leave the study unchanged");
        // The range ends are accepted.
        let edge = json!([
            pair("Edge", m.clone(), sec.clone(), json!({"friction": 2.0, "penalty_scale": 1e-4})),
            pair("Other", m, sec, json!({"penalty_scale": 1e4}))
        ]);
        s.execute("sim.study.update", &json!({"id": "pair", "contacts": edge})).unwrap();
        s.execute("sim.study.update", &json!({"id": "pair", "contacts": [contact]})).unwrap();

        // A contact face the body lacks is a broken binding, named with its body.
        let doc_json = s.doc.to_json();
        let tol = default_exchange_tolerance();
        let keys = match check_study_status(&doc_json, &study, tol, Some(NO_WORKER), None) {
            CheckOutcome::Stale { keys } => keys,
            other => panic!("a valid contact study is stale (never solved): {}", check_label(&other)),
        };
        let mut broken = study.clone();
        broken.contacts[0].secondary[0].face = "F3:nowhere".into();
        match check_study_status(&doc_json, &broken, tol, Some(NO_WORKER), None) {
            CheckOutcome::BrokenBc { missing_faces } => assert_eq!(missing_faces, ["Contact 1: Block (Part:2) :: F3:nowhere"]),
            other => panic!("a contact bound to a missing face is a broken binding: {}", check_label(&other)),
        }

        // Contacts and their friction re-key the solve, never the mesh or stiffness.
        let rekey = |st: &FeaStudy| match check_study_status(&doc_json, st, tol, Some(NO_WORKER), None) {
            CheckOutcome::Stale { keys } => keys,
            _ => panic!("stale expected"),
        };
        let mut slick = study.clone();
        slick.contacts[0].friction = 0.0;
        let k = rekey(&slick);
        assert_ne!(k.solve_hash, keys.solve_hash, "friction re-solves");
        assert_eq!((k.mesh_hash.as_str(), k.stiffness_hash.as_str()), (keys.mesh_hash.as_str(), keys.stiffness_hash.as_str()));

        // Prepare reads both bodies (the missing worker is the only failure left).
        let err = s.execute("sim.solve", &json!({"study_id": "pair", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("fea-worker"), "only the missing worker remains: {err}");

        // Switching to a linear kind drops the contacts in the same update.
        s.execute("sim.study.update", &json!({"id": "pair", "analysis": {"kind": "static"}, "contacts": []})).unwrap();
        assert!(studies(&s)[0].contacts.is_empty());
    }

    // ----- Phase 4C: transient thermal and harmonic frequency response -----

    #[test]
    fn transient_and_harmonic_studies_store_defaults_and_switch() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(HOT_BC).unwrap();
        let created = s
            .execute(
                "sim.study.create",
                &json!({"id": "tr", "name": "Warm-up", "body": "Bar", "constraints": bc,
                    "analysis": {"kind": "transient_thermal", "end_time_s": 120.0, "dt_s": 2.0}}),
            )
            .unwrap();
        assert_eq!(created["study"]["analysis"]["kind"], json!("transient_thermal"));
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::TransientThermal { end_time_s: 120.0, dt_s: 2.0, initial_temp_c: 20.0, theta: 1.0 });
        s.execute(
            "sim.study.update",
            &json!({"id": "tr", "analysis": {"kind": "transient_thermal", "end_time_s": 10.0, "dt_s": 0.01, "initial_temp_c": -273.15, "theta": 0.5}}),
        )
        .unwrap();
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::TransientThermal { end_time_s: 10.0, dt_s: 0.01, initial_temp_c: -273.15, theta: 0.5 });
        s.execute("sim.study.update", &json!({"id": "tr", "analysis": {"kind": "harmonic", "start_hz": 10.0, "stop_hz": 2000.0}})).unwrap();
        assert_eq!(
            studies(&s)[0].analysis,
            WireAnalysisType::Harmonic { start_hz: 10.0, stop_hz: 2000.0, points: 25, damping_ratio: 0.02, log_spacing: false }
        );
        // A single frequency takes exactly one point; the boundaries are accepted.
        s.execute(
            "sim.study.update",
            &json!({"id": "tr", "analysis": {"kind": "harmonic", "start_hz": 1e8, "stop_hz": 1e8, "points": 1, "damping_ratio": 1.0, "log_spacing": true}}),
        )
        .unwrap();
        s.execute(
            "sim.study.update",
            &json!({"id": "tr", "analysis": {"kind": "harmonic", "start_hz": 1.0, "stop_hz": 2.0, "points": 200, "damping_ratio": 0.0}}),
        )
        .unwrap();
        let material = json!({"name": "Alloy", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "specific_heat_j_kg_k": 896.0});
        s.execute("sim.study.update", &json!({"id": "tr", "material": material})).unwrap();
        assert_eq!(studies(&s)[0].material.specific_heat_j_kg_k, Some(896.0));
        s.execute("sim.study.update", &json!({"id": "tr", "analysis": {"kind": "static"}})).unwrap();
        assert!(studies(&s)[0].analysis.is_static());
    }

    #[test]
    fn transient_harmonic_and_specific_heat_settings_refuse_hostile_input() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(BASE_BC).unwrap();
        s.execute("sim.study.create", &json!({"id": "h", "name": "H", "body": "Bar", "constraints": bc})).unwrap();
        let before = studies(&s);
        let tr = |extra: Value| {
            let mut a = json!({"kind": "transient_thermal", "end_time_s": 100.0, "dt_s": 1.0});
            if let (Some(o), Some(e)) = (a.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            json!({"analysis": a})
        };
        let hm = |extra: Value| {
            let mut a = json!({"kind": "harmonic", "start_hz": 10.0, "stop_hz": 100.0});
            if let (Some(o), Some(e)) = (a.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            json!({"analysis": a})
        };
        let hostile = [
            tr(json!({"end_time_s": 0.0})),
            tr(json!({"end_time_s": -5.0})),
            tr(json!({"end_time_s": 2e9, "dt_s": 1e7})),
            tr(json!({"end_time_s": "long"})),
            tr(json!({"dt_s": 0.0})),
            tr(json!({"dt_s": -1.0})),
            tr(json!({"dt_s": 200.0})),
            tr(json!({"dt_s": 0.01})),
            tr(json!({"initial_temp_c": -274.0})),
            tr(json!({"initial_temp_c": 2e4})),
            tr(json!({"theta": 0.4})),
            tr(json!({"theta": 1.5})),
            tr(json!({"theta": 0.0})),
            json!({"analysis": {"kind": "transient_thermal", "dt_s": 1.0}}),
            json!({"analysis": {"kind": "transient_thermal", "end_time_s": 1.0}}),
            hm(json!({"start_hz": 0.0})),
            hm(json!({"start_hz": -10.0})),
            hm(json!({"start_hz": 2e8, "stop_hz": 3e8})),
            hm(json!({"stop_hz": 5.0})),
            hm(json!({"stop_hz": 2e8})),
            hm(json!({"points": 0})),
            hm(json!({"points": 201})),
            hm(json!({"points": 1})),
            hm(json!({"points": -3})),
            hm(json!({"stop_hz": 10.0, "points": 5})),
            hm(json!({"damping_ratio": -0.01})),
            hm(json!({"damping_ratio": 1.5})),
            hm(json!({"log_spacing": "yes"})),
            json!({"analysis": {"kind": "harmonic", "start_hz": 10.0}}),
            json!({"material": {"name": "M", "young_pa": 200e9, "poisson": 0.3, "specific_heat_j_kg_k": 0.0}}),
            json!({"material": {"name": "M", "young_pa": 200e9, "poisson": 0.3, "specific_heat_j_kg_k": -400.0}}),
            json!({"material": {"name": "M", "young_pa": 200e9, "poisson": 0.3, "specific_heat_j_kg_k": 2e6}}),
            json!({"material": {"name": "M", "young_pa": 200e9, "poisson": 0.3, "specific_heat_j_kg_k": "warm"}}),
        ];
        for patch in hostile {
            let mut params = patch.clone();
            params["id"] = json!("h");
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {patch}");
            let mut create = patch.clone();
            create["name"] = json!("X");
            create["body"] = json!("Bar");
            assert!(s.execute("sim.study.create", &create).is_err(), "created with hostile {patch}");
        }
        // NaN and infinities never parse as JSON numbers; check the validators directly.
        let nan_cases: [fn(&mut FeaStudy); 9] = [
            |st| st.material.specific_heat_j_kg_k = Some(f64::NAN),
            |st| st.material.specific_heat_j_kg_k = Some(f64::INFINITY),
            |st| st.analysis = WireAnalysisType::TransientThermal { end_time_s: f64::NAN, dt_s: 1.0, initial_temp_c: 20.0, theta: 1.0 },
            |st| st.analysis = WireAnalysisType::TransientThermal { end_time_s: 10.0, dt_s: f64::NAN, initial_temp_c: 20.0, theta: 1.0 },
            |st| st.analysis = WireAnalysisType::TransientThermal { end_time_s: 10.0, dt_s: 1.0, initial_temp_c: f64::NAN, theta: 1.0 },
            |st| st.analysis = WireAnalysisType::TransientThermal { end_time_s: 10.0, dt_s: 1.0, initial_temp_c: 20.0, theta: f64::NAN },
            |st| st.analysis = WireAnalysisType::Harmonic { start_hz: f64::NAN, stop_hz: 10.0, points: 2, damping_ratio: 0.02, log_spacing: false },
            |st| {
                st.analysis = WireAnalysisType::Harmonic { start_hz: 1.0, stop_hz: f64::INFINITY, points: 2, damping_ratio: 0.02, log_spacing: false }
            },
            |st| st.analysis = WireAnalysisType::Harmonic { start_hz: 1.0, stop_hz: 10.0, points: 2, damping_ratio: f64::NAN, log_spacing: true },
        ];
        for (i, case) in nan_cases.iter().enumerate() {
            let mut st = before[0].clone();
            case(&mut st);
            assert!(validate_study("t", &st).is_err(), "case {i}");
        }
        assert_eq!(studies(&s), before, "refused updates leave the study unchanged");
        // Exactly 1000 steps is allowed.
        s.execute("sim.study.update", &json!({"id": "h", "analysis": {"kind": "transient_thermal", "end_time_s": 1000.0, "dt_s": 1.0}})).unwrap();
    }

    #[test]
    fn transient_solves_need_conductivity_density_and_specific_heat_but_no_sink() {
        let mut s = bar_session();
        let bare = json!({"name": "Plain", "young_pa": 200e9, "poisson": 0.3});
        s.execute(
            "sim.study.create",
            &json!({"id": "tr", "name": "TR", "body": "Bar", "material": bare,
                "analysis": {"kind": "transient_thermal", "end_time_s": 60.0, "dt_s": 1.0},
                "loads": [{"kind": "heat_generation", "name": "Coil", "power_w_m3": 1e5}]}),
        )
        .unwrap();
        let st = studies(&s).into_iter().next().unwrap();
        let mut m = st.material.clone();
        for (field, set) in [
            ("conductivity", (|m: &mut WireMaterial| m.conductivity_w_m_k = Some(50.0)) as fn(&mut WireMaterial)),
            ("mass density", |m: &mut WireMaterial| m.density_kg_m3 = Some(7850.0)),
            ("specific heat", |m: &mut WireMaterial| m.specific_heat_j_kg_k = Some(490.0)),
        ] {
            let fail = check_analysis_ready(&st, &m).unwrap_err();
            assert_eq!(fail.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::InvalidInput));
            assert!(fail.message.contains(field), "{field}: {}", fail.message);
            set(&mut m);
        }
        // Insulated heat generation: no Temperature condition or Convection load needed.
        assert!(st.constraints.is_empty() && !st.loads.iter().any(|l| matches!(l, WireLoad::Convection { .. })));
        assert!(check_analysis_ready(&st, &m).is_ok());
        let err = s.execute("sim.solve", &json!({"study_id": "tr", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("conductivity"), "refused before the worker: {err}");
        // A zero or non-finite specific heat is no specific heat.
        m.specific_heat_j_kg_k = Some(0.0);
        assert!(check_analysis_ready(&st, &m).is_err());
        // The steady thermal study keeps its heat-sink rule with the same material.
        let mut steady = st.clone();
        steady.analysis = WireAnalysisType::Thermal;
        assert_eq!(check_analysis_ready(&steady, &m).unwrap_err().message, THERMAL_NEEDS_SINK);
    }

    #[test]
    fn harmonic_solves_need_a_mechanical_load_and_density() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(BASE_BC).unwrap();
        let light = json!({"name": "Light", "young_pa": 200e9, "poisson": 0.3});
        s.execute(
            "sim.study.create",
            &json!({"id": "hm", "name": "HM", "body": "Bar", "material": light, "constraints": bc,
                "analysis": {"kind": "harmonic", "start_hz": 10.0, "stop_hz": 500.0},
                "loads": [{"kind": "heat_flux", "name": "Q", "face_names": ["F1:+x"], "flux_w_m2": 100.0}]}),
        )
        .unwrap();
        let mut st = studies(&s).into_iter().next().unwrap();
        let fail = check_analysis_ready(&st, &st.material).unwrap_err();
        assert_eq!(fail.message, HARMONIC_NEEDS_LOADS, "a thermal load is not a mechanical load");
        let err = s.execute("sim.solve", &json!({"study_id": "hm", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("mechanical load"), "refused before the worker: {err}");
        st.loads.push(WireLoad::ForceOnFaces {
            name: "Shake".into(),
            face_names: vec!["F1:+x".into()],
            face_refs: Vec::new(),
            force_n: [0.0, 0.0, -10.0],
        });
        let fail = check_analysis_ready(&st, &st.material).unwrap_err();
        assert!(fail.message.contains("mass density"), "{}", fail.message);
        st.material.density_kg_m3 = Some(7850.0);
        assert!(check_analysis_ready(&st, &st.material).is_ok());
    }

    #[test]
    fn convergence_refuses_transient_and_harmonic_studies() {
        let transient = WireAnalysisType::TransientThermal { end_time_s: 60.0, dt_s: 1.0, initial_temp_c: 20.0, theta: 1.0 };
        let harmonic = WireAnalysisType::Harmonic { start_hz: 10.0, stop_hz: 500.0, points: 25, damping_ratio: 0.02, log_spacing: false };
        assert_eq!(converge_refusal(&transient), Some(CONVERGE_TRANSIENT_REFUSAL));
        assert_eq!(converge_refusal(&harmonic), Some(CONVERGE_HARMONIC_REFUSAL));
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(BASE_BC).unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "hm", "name": "HM", "body": "Bar", "constraints": bc, "analysis": {"kind": "harmonic", "start_hz": 10.0, "stop_hz": 500.0}}),
        )
        .unwrap();
        let err = s.execute("sim.converge", &json!({"study_id": "hm", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("frequency response"), "{err}");
        s.execute("sim.study.update", &json!({"id": "hm", "analysis": {"kind": "transient_thermal", "end_time_s": 60.0, "dt_s": 1.0}})).unwrap();
        let err = s.execute("sim.converge", &json!({"study_id": "hm", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("transient thermal"), "{err}");
    }

    #[test]
    fn cad_materials_carry_specific_heat() {
        let mut s = bar_session();
        assert_eq!(cad_material::fallback_material().specific_heat_j_kg_k, Some(490.0));
        let expected = [
            ("Steel", 490.0),
            ("Stainless Steel", 500.0),
            ("Aluminum", 896.0),
            ("Copper", 385.0),
            ("Brass", 380.0),
            ("Titanium", 522.0),
            ("Cast Iron", 460.0),
            ("Glass", 840.0),
            ("ABS Plastic", 1400.0),
            ("Nylon", 1700.0),
            ("PLA", 1800.0),
            ("Polycarbonate", 1200.0),
        ];
        for (name, cp) in expected {
            let m = cad_material::builtin_elastic_material(name, Some(1000.0)).unwrap();
            assert_eq!(m.specific_heat_j_kg_k, Some(cp), "{name}");
            assert!(validate_material("t", &m).is_ok(), "{name}");
        }
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        let al = cad_material::cad_material_for_body(&s, "Bar").unwrap();
        assert_eq!(al.specific_heat_j_kg_k, Some(896.0));

        // A design material's card supplies its own specific heat; a hostile one is dropped.
        let card = |cp: f64| {
            json!({"schema_version":1,"designation":"Synthetic","family":"other",
            "sources":[{"id":"test","title":"Original synthetic fixture","kind":"illustrative"}],
            "properties":[
                {"source_id":"test","data":{"kind":"elasticity","model":{"symmetry":"isotropic","young_modulus_pa":12e9,"poisson_ratio":0.25}}},
                {"source_id":"test","data":{"kind":"specific_heat","j_kg_k":cp}}
            ]})
        };
        s.execute("material.create", &json!({"name": "Fixture", "density_g_cm3": 1.5, "physical_card": card(1234.0)})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Fixture"})).unwrap();
        assert_eq!(cad_material::cad_material_for_body(&s, "Bar").unwrap().specific_heat_j_kg_k, Some(1234.0));
        let plain = json!({"schema_version":1,"designation":"Plain","family":"other",
            "sources":[{"id":"test","title":"Original synthetic fixture","kind":"illustrative"}],
            "properties":[{"source_id":"test","data":{"kind":"elasticity","model":{"symmetry":"isotropic","young_modulus_pa":12e9,"poisson_ratio":0.25}}}]});
        s.execute("material.create", &json!({"name": "PlainCard", "density_g_cm3": 1.5, "physical_card": plain})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "PlainCard"})).unwrap();
        assert_eq!(cad_material::cad_material_for_body(&s, "Bar").unwrap().specific_heat_j_kg_k, None);
    }

    #[test]
    fn fatigue_and_shell_create_update_clear_and_refuse_hostile_input() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(BASE_BC).unwrap();
        let fatigue = json!({"ultimate_pa": 400e6, "endurance_pa": 200e6});
        let created = s
            .execute(
                "sim.study.create",
                &json!({"id": "fat", "name": "Fat", "body": "Bar", "constraints": bc, "fatigue": fatigue,
                        "shell": {"thickness_m": 0.002}}),
            )
            .unwrap();
        assert_eq!(created["study"]["fatigue"]["load_ratio"], -1.0, "R defaults to fully reversed");
        assert_eq!(created["study"]["fatigue"]["mean_stress"], "goodman");
        assert_eq!(created["study"]["fatigue"]["design_cycles"], 1e6);
        assert_eq!(created["study"]["shell"]["thickness_m"], 0.002);
        let study = studies(&s).into_iter().next().unwrap();
        assert_eq!(study.fatigue.as_ref().map(|f| f.ultimate_pa), Some(400e6));
        assert_eq!(study.shell.as_ref().map(|sh| sh.offset), Some(0.0));

        // Hostile values are refused without changing the study.
        let nan = f64::NAN;
        for (field, bad_value) in [
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "load_ratio": 1.0})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "load_ratio": -2.5})),
            ("fatigue", json!({"ultimate_pa": -1.0, "endurance_pa": 200e6})),
            ("fatigue", json!({"ultimate_pa": 0.0, "endurance_pa": 0.0})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 500e6})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 0.0})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "endurance_cycles": 1000.0})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "design_cycles": 0.0})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "design_cycles": -5.0})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "mean_stress": "walker"})),
            ("fatigue", json!({"ultimate_pa": nan, "endurance_pa": 200e6})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "sn_curve": [{"cycles": 1e4, "amplitude_pa": 300e6}]})),
            (
                "fatigue",
                json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "sn_curve": [{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 300e6}]}),
            ),
            (
                "fatigue",
                json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "sn_curve": [{"cycles": 1e6, "amplitude_pa": 300e6}, {"cycles": 1e4, "amplitude_pa": 210e6}]}),
            ),
            (
                "fatigue",
                json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "sn_curve": [{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 190e6}]}),
            ),
            (
                "fatigue",
                json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "sn_curve": [{"cycles": 0.0, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 210e6}]}),
            ),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "scatter": {"log_life_sd": 0.0, "survival_percent": 97.7}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "scatter": {"log_life_sd": 2.1, "survival_percent": 97.7}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "scatter": {"log_life_sd": 0.2, "survival_percent": 49.0}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "scatter": {"log_life_sd": 0.2, "survival_percent": 100.0}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "scatter": {"log_life_sd": 0.2, "survival_percent": 97.7, "tests": 4}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 360e6, "scatter": {"log_life_sd": 0.2, "survival_percent": 97.7}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "notch_material": "titanium"})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "surface": "rolled"})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "constant": {"loads": ["No such load"]}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "constant": {"temperature": true}})),
            // Misspelt settings are refused at every level, not dropped.
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "scater": {"log_life_sd": 0.2, "survival_percent": 97.7}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "surface_finish": "ground"})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "constant": {"load": []}})),
            ("fatigue", json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "scatter": {"log_life_sd": 0.2, "survival_percent": 97.7, "test": 9}})),
            (
                "fatigue",
                json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "sn_curve": [{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 210e6, "r": 0.1}]}),
            ),
            ("shell", json!({"thickness_m": 0.0})),
            ("shell", json!({"thickness_m": -0.001})),
            ("shell", json!({"thickness_m": 11.0})),
            ("shell", json!({"thickness_m": 0.002, "offset": 0.6})),
            ("shell", json!({"thickness_m": 0.002, "face_names": [" "]})),
            ("shell", json!({"thickness_m": 0.002, "face_names": ["F1:+x", "F1:+x"]})),
            ("shell", json!({"thickness_m": 0.002, "face_names": vec!["F1:+x"; MAX_FACES_PER_ITEM + 1]})),
        ] {
            let res = s.execute("sim.study.update", &json!({"id": "fat", field: bad_value}));
            assert!(res.is_err(), "{field} = {bad_value} must be refused");
        }
        let both = s.execute("sim.study.update", &json!({"id": "fat", "fatigue": fatigue, "clear_fatigue": true}));
        assert!(both.unwrap_err().to_string().contains("not both"));
        let both = s.execute("sim.study.update", &json!({"id": "fat", "shell": {"thickness_m": 0.001}, "clear_shell": true}));
        assert!(both.unwrap_err().to_string().contains("not both"));
        assert_eq!(studies(&s)[0], study, "refused updates leave the study unchanged");
        let misspelt = json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "scatter": {"log_life_sd": 0.2, "survival_percent": 97.7, "test": 9}});
        let err = s.execute("sim.study.create", &json!({"name": "Typo", "body": "Block", "fatigue": misspelt})).unwrap_err().to_string();
        assert!(err.contains("`test`") && err.contains("`fatigue.scatter`") && err.contains("tests"), "{err}");
        // A design saved with a field this version does not know still opens.
        let mut newer = s.doc.metadata.get(FEA_METADATA_KEY).cloned().unwrap();
        newer["studies"][0]["fatigue"] = misspelt;
        newer["studies"][0]["fatigue"]["surface_finish"] = json!("ground");
        let loaded: FeaDocumentData = serde_json::from_value(newer).unwrap();
        assert_eq!(loaded.studies[0].fatigue.as_ref().and_then(|f| f.scatter).map(|sc| (sc.log_life_sd, sc.tests)), Some((0.2, None)));
        // A measured curve, its scatter and the notch material are kept as given.
        let curve = json!([{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 210e6}]);
        let scatter = json!({"log_life_sd": 0.2, "survival_percent": 97.7, "tests": 12});
        let measured = json!({"ultimate_pa": 400e6, "endurance_pa": 200e6, "mean_stress": "smith_watson_topper", "sn_curve": curve,
                              "scatter": scatter, "notch_material": "aluminium_heat_treated"});
        let kept = s.execute("sim.study.update", &json!({"id": "fat", "fatigue": measured})).unwrap();
        assert_eq!(kept["study"]["fatigue"]["sn_curve"], curve);
        assert_eq!(kept["study"]["fatigue"]["scatter"], scatter);
        assert_eq!(kept["study"]["fatigue"]["notch_material"], "aluminium_heat_treated");
        // Replacing the curve keeps an explicit correction, even on a steel whose first choice is Goodman.
        let edited = s.execute("sim.study.update", &json!({"id": "fat", "fatigue": fatigue})).unwrap();
        assert_eq!(edited["study"]["fatigue"]["mean_stress"], "smith_watson_topper");
        assert!(edited["study"]["fatigue"].get("sn_curve").is_none());
        let mut original = fatigue.clone();
        original["mean_stress"] = json!("goodman");
        s.execute("sim.study.update", &json!({"id": "fat", "fatigue": original})).unwrap();
        assert_eq!(studies(&s)[0], study);

        // Fatigue needs a stress result: a modal study refuses it until it is cleared.
        let err = s.execute("sim.study.update", &json!({"id": "fat", "analysis": {"kind": "modal", "modes": 4}})).unwrap_err().to_string();
        assert!(err.contains("fatigue"), "{err}");
        s.execute("sim.study.update", &json!({"id": "fat", "analysis": {"kind": "modal", "modes": 4}, "clear_fatigue": true})).unwrap();
        assert!(studies(&s)[0].fatigue.is_none());
        let err = s.execute("sim.study.update", &json!({"id": "fat", "fatigue": fatigue})).unwrap_err().to_string();
        assert!(err.contains(FATIGUE_NEEDS_STRESS), "{err}");
        assert!(supports_fatigue(&WireAnalysisType::Static) && !supports_fatigue(&WireAnalysisType::Thermal));

        // Update, then clear the shell; the shell's faces bind like any other face.
        s.execute("sim.study.update", &json!({"id": "fat", "analysis": {"kind": "static"}, "fatigue": fatigue})).unwrap();
        s.execute("sim.study.update", &json!({"id": "fat", "shell": {"thickness_m": 0.003, "offset": -0.5, "face_names": ["F1:+z"]}})).unwrap();
        let study = studies(&s).into_iter().next().unwrap();
        assert_eq!(study.shell.as_ref().map(|sh| (sh.thickness_m, sh.offset)), Some((0.003, -0.5)));
        let doc_json = s.doc.to_json();
        let tol = default_exchange_tolerance();
        let keys = match check_study_status(&doc_json, &study, tol, Some(NO_WORKER), None) {
            CheckOutcome::Stale { keys } => keys,
            other => panic!("a valid shell study is stale (never solved): {}", check_label(&other)),
        };
        let mut broken = study.clone();
        if let Some(shell) = broken.shell.as_mut() {
            shell.face_names = vec!["F1:nowhere".into()];
        }
        match check_study_status(&doc_json, &broken, tol, Some(NO_WORKER), None) {
            CheckOutcome::BrokenBc { missing_faces } => assert_eq!(missing_faces.len(), 1, "{missing_faces:?}"),
            other => panic!("a shell bound to a missing face is a broken binding: {}", check_label(&other)),
        }
        // Fatigue re-keys only the solve, the shell the mesh onwards.
        let mut no_fatigue = study.clone();
        no_fatigue.fatigue = None;
        let rekey = |st: &FeaStudy| match check_study_status(&doc_json, st, tol, Some(NO_WORKER), None) {
            CheckOutcome::Stale { keys } => keys,
            other => panic!("stale expected: {}", check_label(&other)),
        };
        let nf = rekey(&no_fatigue);
        assert_eq!((nf.mesh_hash.as_str(), nf.stiffness_hash.as_str()), (keys.mesh_hash.as_str(), keys.stiffness_hash.as_str()));
        assert_ne!(nf.solve_hash, keys.solve_hash);
        let mut no_shell = study.clone();
        no_shell.shell = None;
        let ns = rekey(&no_shell);
        assert_eq!(ns.geometry_hash, keys.geometry_hash);
        assert_ne!(ns.mesh_hash, keys.mesh_hash);

        s.execute("sim.study.update", &json!({"id": "fat", "clear_shell": true, "clear_fatigue": true})).unwrap();
        let cleared = studies(&s).into_iter().next().unwrap();
        assert!(cleared.shell.is_none() && cleared.fatigue.is_none());
    }

    /// The study keeps the surface and the strength as entered, and the solver gets the strength that the surface leaves,
    /// lowered once. What says neither solves, and is keyed, as before there was a setting.
    #[test]
    fn the_surface_and_the_constant_loads_reach_the_solver_and_the_result_key() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(BASE_BC).unwrap();
        let load = |name: &str| json!({"kind": "force_on_faces", "name": name, "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]});
        let bare = json!({"ultimate_pa": 400e6, "endurance_pa": 170e6, "surface": null});
        s.execute(
            "sim.study.create",
            &json!({"id": "fat", "name": "Fat", "body": "Bar", "constraints": bc, "loads": [load("Pull"), load("Weight")], "fatigue": bare}),
        )
        .unwrap();
        let now = |s: &Session| studies(s).into_iter().next().unwrap();
        let set = |s: &mut Session, more: Value| {
            let mut fatigue = bare.clone();
            for (key, value) in more.as_object().unwrap() {
                fatigue[key] = value.clone();
            }
            s.execute("sim.study.update", &json!({"id": "fat", "fatigue": fatigue})).unwrap()["study"]["fatigue"].clone()
        };
        let sent = |s: &Session| {
            let study = now(s);
            let materials = solve_materials(s, &study);
            let config = fatigue_data::solver_config(study.fatigue.as_ref().unwrap(), materials.iter().map(|(_, m)| m));
            let keys = match check_study_status(&s.doc.to_json(), &study, default_exchange_tolerance(), Some(NO_WORKER), None) {
                CheckOutcome::Stale { keys } => keys,
                other => panic!("never solved: {}", check_label(&other)),
            };
            (serde_json::to_value(config).unwrap(), keys)
        };
        let (old, old_keys) = sent(&s);
        assert_eq!(old["endurance_pa"], 170e6);
        assert!(old.get("surface").is_none() && old.get("constant").is_none(), "an old study is sent as it was: {old}");

        let shown = set(&mut s, json!({"surface": "hot_rolled"}));
        assert_eq!((&shown["surface"], &shown["endurance_pa"]), (&json!("hot_rolled"), &json!(170e6)), "the study shows what was entered");
        let (rolled, rolled_keys) = sent(&s);
        // 132.8 MPa at the 10^6 cycles of the study, and on the same line 113.4 at 3 million.
        assert!((rolled["endurance_pa"].as_f64().unwrap() / 113.4e6 - 1.0).abs() < 1e-3 && rolled["endurance_cycles"] == 3e6, "{rolled}");
        set(&mut s, json!({"surface": "machined"}));
        let machined = sent(&s).0;
        assert!((machined["endurance_pa"].as_f64().unwrap() / 156.7e6 - 1.0).abs() < 1e-3 && machined["endurance_cycles"] == 1e6, "{machined}");
        set(&mut s, json!({"surface": "hot_rolled"}));
        assert!(rolled.get("surface").is_none(), "the solver need not know: {rolled}");
        assert_ne!(rolled_keys.solve_hash, old_keys.solve_hash, "the stored result is stale");
        assert_eq!(rolled_keys.stiffness_hash, old_keys.stiffness_hash);
        // Storing it again does not lower it again.
        let again = now(&s).fatigue.unwrap();
        s.execute("sim.study.update", &json!({"id": "fat", "fatigue": again})).unwrap();
        assert_eq!(sent(&s), (rolled, rolled_keys));
        set(&mut s, json!({"surface": "polished"}));
        assert_eq!(sent(&s).0, old, "a polished part is what a study without a surface was taken for");
        // A measured curve belongs to the surface of its specimens.
        let curve = json!([{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 170e6}]);
        set(&mut s, json!({"surface": "hot_rolled", "sn_curve": curve}));
        assert_eq!((&sent(&s).0["endurance_pa"], &sent(&s).0["sn_curve"]), (&json!(170e6), &curve));

        set(&mut s, json!({"constant": {"loads": ["Weight"]}}));
        let (weight, weight_keys) = sent(&s);
        assert_eq!(weight["constant"], json!({"loads": ["Weight"]}));
        assert_ne!(weight_keys.solve_hash, old_keys.solve_hash);
        // That none stays constant is sent too: it ends the warning.
        set(&mut s, json!({"constant": {}}));
        assert_eq!(sent(&s).0["constant"], json!({}));

        // The choice follows the loads, and an edit that ends it says so.
        set(&mut s, json!({"constant": {"loads": ["Weight"]}}));
        s.execute("sim.study.update", &json!({"id": "fat", "loads": [load("Pull"), load("Dead load")]})).unwrap();
        assert_eq!(now(&s).fatigue.unwrap().constant.unwrap().loads, ["Dead load"]);
        let told = s.execute("sim.study.update", &json!({"id": "fat", "loads": [load("Pull")]})).unwrap();
        assert!(now(&s).fatigue.unwrap().constant.is_none());
        assert!(told["param_warnings"][0].as_str().unwrap().contains("no longer says which loads stay constant"), "{told}");
        // The clamp does not move, so naming it would end the warning about loads that rise and fall together for nothing.
        let clamp = json!({"ultimate_pa": 400e6, "endurance_pa": 170e6, "constant": {"supports": [now(&s).constraints[0].name()]}});
        let refused = s.execute("sim.study.update", &json!({"id": "fat", "fatigue": clamp})).unwrap_err().to_string();
        assert!(refused.contains("does not move, so it adds no stress"), "{refused}");
    }

    #[test]
    fn commands_choose_the_alloys_mean_stress_correction_only_when_enabling_fatigue() {
        let mut s = bar_session();
        let aluminium = cad_material::builtin_elastic_material("Aluminum", None).unwrap();
        let strengths = json!({"ultimate_pa": 310e6, "endurance_pa": 82e6, "endurance_cycles": 5e8});
        let create = |s: &mut Session, id: &str, fatigue: &Value| {
            let p = json!({"id": id, "name": id, "body": "Bar", "material": aluminium, "fatigue": fatigue});
            s.execute("sim.study.create", &p).unwrap()["study"]["fatigue"].clone()
        };
        let update = |s: &mut Session, fatigue: &Value| {
            let p = json!({"id": "bar", "fatigue": fatigue});
            s.execute("sim.study.update", &p).unwrap()["study"]["fatigue"]["mean_stress"].clone()
        };
        let first = create(&mut s, "bar", &strengths);
        assert_eq!(first["mean_stress"], "smith_watson_topper");
        assert_eq!(first["surface"], "machined");
        let stored = studies(&s).remove(0);
        let config = fatigue_data::solver_config(stored.fatigue.as_ref().unwrap(), [&aluminium]);
        assert_eq!(config.mean_stress, fx_fea_types::WireMeanStressCorrection::SmithWatsonTopper);

        // Simulate a design saved before the mean-stress field existed. Listing and editing must keep its Goodman life.
        let mut raw = s.doc.metadata.get(FEA_METADATA_KEY).cloned().unwrap();
        raw["studies"][0]["fatigue"].as_object_mut().unwrap().remove("mean_stress");
        s.doc_mut().metadata.set(Owner::Design, FEA_METADATA_KEY, raw).unwrap();
        assert_eq!(s.execute("sim.study.list", &json!({})).unwrap()["studies"][0]["fatigue"]["mean_stress"], "goodman");
        assert_eq!(update(&mut s, &strengths), "goodman");

        let mut explicit = strengths.clone();
        explicit["mean_stress"] = json!("goodman");
        assert_eq!(create(&mut s, "manual", &explicit)["mean_stress"], "goodman");
        explicit["mean_stress"] = json!("gerber");
        assert_eq!(update(&mut s, &explicit), "gerber");
        assert_eq!(update(&mut s, &strengths), "gerber");
        s.execute("sim.study.update", &json!({"id": "bar", "clear_fatigue": true})).unwrap();
        let mut named_surface = strengths.clone();
        named_surface["surface"] = Value::Null;
        assert_eq!(update(&mut s, &named_surface), "smith_watson_topper");
        named_surface["surface"] = json!("ground");
        assert_eq!(create(&mut s, "ground", &named_surface)["mean_stress"], "smith_watson_topper");
        // Strength values alone do not identify the material the bodies actually use.
        let steel = json!({"id": "steel", "name": "Steel", "body": "Bar", "fatigue": strengths});
        assert_eq!(s.execute("sim.study.create", &steel).unwrap()["study"]["fatigue"]["mean_stress"], "goodman");
    }

    /// A study made by a command that names no surface gets the usual one of its metal, as in the panel, and is told; a
    /// later command that names none keeps the one the study has. An old study, or one told `null`, stays as it is.
    #[test]
    fn a_command_that_names_no_surface_is_told_which_one_is_used() {
        let mut s = bar_session();
        let steel = json!({"ultimate_pa": 400e6, "endurance_pa": 170e6});
        let said = |reply: &Value| -> (Value, Vec<String>) {
            let warnings = reply["param_warnings"].as_array().into_iter().flatten().map(|w| w.as_str().unwrap().to_owned()).collect();
            (reply["study"]["fatigue"]["surface"].clone(), warnings)
        };
        let create = |s: &mut Session, id: &str, fatigue: &Value| {
            said(&s.execute("sim.study.create", &json!({"id": id, "name": id, "body": "Bar", "fatigue": fatigue})).unwrap())
        };
        let update =
            |s: &mut Session, id: &str, fatigue: &Value| said(&s.execute("sim.study.update", &json!({"id": id, "fatigue": fatigue})).unwrap());
        let (surface, told) = create(&mut s, "plain", &steel);
        assert!(surface == "hot_rolled" && told.len() == 1, "{surface} {told:?}");
        assert!(told[0].contains("`fatigue.surface` was not given, so the part is taken as hot-rolled: 133 of the 170 MPa"), "{told:?}");
        // The same settings again, and another load ratio: the surface stays, said or not.
        let half = json!({"ultimate_pa": 400e6, "endurance_pa": 170e6, "load_ratio": 0.5});
        for (given, kept) in [(json!("ground"), "ground"), (json!("hot_rolled"), "hot-rolled")] {
            let mut named = steel.clone();
            named["surface"] = given.clone();
            assert_eq!(update(&mut s, "plain", &named), (given.clone(), Vec::new()));
            let (surface, told) = update(&mut s, "plain", &half);
            assert!(surface == given && told.len() == 1 && told[0].contains(&format!("keeps the one it had, {kept}")), "{surface} {told:?}");
        }
        // `null` is how a command leaves it unsaid, and so is every study stored before there was a surface.
        let mut unsaid = steel.clone();
        unsaid["surface"] = Value::Null;
        assert_eq!(update(&mut s, "plain", &unsaid), (Value::Null, Vec::new()));
        assert_eq!(update(&mut s, "plain", &half), (Value::Null, Vec::new()));
        // Fatigue turned on later, a strength low enough for the real surface, and a measured curve.
        s.execute("sim.study.update", &json!({"id": "plain", "clear_fatigue": true})).unwrap();
        assert_eq!(update(&mut s, "plain", &steel).0, "hot_rolled");
        let curve = json!([{"cycles": 1e4, "amplitude_pa": 300e6}, {"cycles": 1e6, "amplitude_pa": 170e6}]);
        for (id, more) in [("low", json!({"endurance_pa": 133e6})), ("measured", json!({"sn_curve": curve}))] {
            let mut fatigue = steel.clone();
            fatigue.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            assert_eq!(create(&mut s, id, &fatigue), (Value::Null, Vec::new()), "{id}");
        }
    }

    #[test]
    fn multibody_studies_take_shells_per_body_only() {
        let (mut s, first, second) = two_instance_session();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        let fixed = json!([{"kind": "fixed", "name": "Clamp", "face_refs": [{"body": 0, "face": "F3:-y"}]}]);
        let bodies = json!([{"key": k1, "label": "Block", "shell": {"thickness_m": 0.001}}, {"key": k2, "label": "Block (Part:2)"}]);
        s.execute("sim.study.create", &json!({"id": "pair", "name": "Pair", "bodies": bodies, "constraints": fixed})).unwrap();
        let study = studies(&s).into_iter().next().unwrap();
        assert_eq!(study.bodies[0].shell.as_ref().map(|sh| sh.thickness_m), Some(0.001));
        assert!(study.bodies[1].shell.is_none());
        let err = s.execute("sim.study.update", &json!({"id": "pair", "shell": {"thickness_m": 0.001}})).unwrap_err().to_string();
        assert!(err.contains("bodies[i].shell"), "{err}");
        let bad = json!([{"key": k1, "label": "Block", "shell": {"thickness_m": f64::INFINITY}}, {"key": k2}]);
        assert!(s.execute("sim.study.update", &json!({"id": "pair", "bodies": bad})).is_err());
        assert_eq!(studies(&s)[0], study);
    }

    #[test]
    fn topology_studies_store_defaults_validate_and_need_loads_and_supports() {
        let mut s = bar_session();
        let created =
            s.execute("sim.study.create", &json!({"id": "topo", "name": "Topo", "body": "Bar", "analysis": {"kind": "topology_opt"}})).unwrap();
        assert_eq!(created["study"]["analysis"]["kind"], json!("topology_opt"));
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::topology_default());
        s.execute(
            "sim.study.update",
            &json!({"id": "topo", "analysis": {"kind": "topology_opt", "volume_fraction": 0.95, "penalty": 5.0, "filter_radius_m": 0.003, "max_iterations": 100}}),
        )
        .unwrap();
        assert_eq!(
            studies(&s)[0].analysis,
            WireAnalysisType::TopologyOpt {
                volume_fraction: 0.95,
                penalty: 5.0,
                filter_radius_m: 0.003,
                max_iterations: 100,
                preserve_bc_regions: true,
                symmetry_plane: None,
                crisp_edges: true,
                min_member_thickness_m: 0.0,
            }
        );
        s.execute(
            "sim.study.update",
            &json!({"id": "topo", "analysis": {"kind": "topology_opt", "crisp_edges": false, "min_member_thickness_m": 0.004}}),
        )
        .unwrap();
        let WireAnalysisType::TopologyOpt { crisp_edges, min_member_thickness_m, .. } = studies(&s)[0].analysis else {
            panic!("topology study expected")
        };
        assert!(!crisp_edges && (min_member_thickness_m - 0.004).abs() < 1e-15);
        s.execute("sim.study.update", &json!({"id": "topo", "analysis": {"kind": "topology_opt", "penalty": 1.0, "max_iterations": 1}})).unwrap();
        let before = studies(&s);
        let topo = |extra: Value| {
            let mut a = json!({"kind": "topology_opt"});
            if let (Some(o), Some(e)) = (a.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            json!({"analysis": a})
        };
        let hostile = [
            topo(json!({"volume_fraction": 0.05})),
            topo(json!({"volume_fraction": 0.0})),
            topo(json!({"volume_fraction": -0.4})),
            topo(json!({"volume_fraction": 0.96})),
            topo(json!({"volume_fraction": "half"})),
            topo(json!({"penalty": 0.99})),
            topo(json!({"penalty": 5.01})),
            topo(json!({"filter_radius_m": -0.001})),
            topo(json!({"filter_radius_m": 11.0})),
            topo(json!({"max_iterations": 0})),
            topo(json!({"max_iterations": 101})),
            topo(json!({"max_iterations": -1})),
            topo(json!({"min_member_thickness_m": -0.001})),
            topo(json!({"min_member_thickness_m": 11.0})),
            topo(json!({"min_member_thickness_m": "thick"})),
            topo(json!({"crisp_edges": "yes"})),
            json!({"shell": {"thickness_m": 0.002}}),
        ];
        for patch in hostile {
            let mut params = patch.clone();
            params["id"] = json!("topo");
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {patch}");
        }
        let nan_cases: [fn(&mut FeaStudy); 5] = [
            |st| {
                st.analysis = WireAnalysisType::TopologyOpt {
                    volume_fraction: 0.4,
                    penalty: 3.0,
                    filter_radius_m: 0.0,
                    max_iterations: 25,
                    preserve_bc_regions: true,
                    symmetry_plane: None,
                    crisp_edges: true,
                    min_member_thickness_m: f64::NAN,
                }
            },
            |st| {
                st.analysis = WireAnalysisType::TopologyOpt {
                    volume_fraction: f64::NAN,
                    penalty: 3.0,
                    filter_radius_m: 0.0,
                    max_iterations: 25,
                    preserve_bc_regions: true,
                    symmetry_plane: None,
                    crisp_edges: true,
                    min_member_thickness_m: 0.0,
                }
            },
            |st| {
                st.analysis = WireAnalysisType::TopologyOpt {
                    volume_fraction: 0.4,
                    penalty: f64::INFINITY,
                    filter_radius_m: 0.0,
                    max_iterations: 25,
                    preserve_bc_regions: true,
                    symmetry_plane: None,
                    crisp_edges: true,
                    min_member_thickness_m: 0.0,
                }
            },
            |st| {
                st.analysis = WireAnalysisType::TopologyOpt {
                    volume_fraction: 0.4,
                    penalty: 3.0,
                    filter_radius_m: f64::NAN,
                    max_iterations: 25,
                    preserve_bc_regions: true,
                    symmetry_plane: None,
                    crisp_edges: true,
                    min_member_thickness_m: 0.0,
                }
            },
            |st| {
                st.bodies = vec![
                    serde_json::from_value(json!({"key": {"definition": "a"}})).unwrap(),
                    serde_json::from_value(json!({"key": {"definition": "b"}})).unwrap(),
                ]
            },
        ];
        for (i, case) in nan_cases.iter().enumerate() {
            let mut st = before[0].clone();
            case(&mut st);
            assert!(validate_study("t", &st).is_err(), "case {i}");
        }
        let mut multi = before[0].clone();
        multi.bodies = vec![serde_json::from_value(json!({"key": {"definition": "a"}})).unwrap()];
        assert!(validate_study("t", &multi).unwrap_err().to_string().contains("single-body solid"));
        assert_eq!(studies(&s), before, "refused updates leave the study unchanged");

        // Ready to solve only with a mechanical load and a structural support.
        let mut st = before[0].clone();
        assert_eq!(check_analysis_ready(&st, &st.material).unwrap_err().message, TOPOLOGY_NEEDS_LOADS);
        let err = s.execute("sim.solve", &json!({"study_id": "topo", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("mechanical load"), "refused before the worker: {err}");
        st.loads.push(WireLoad::ForceOnFaces {
            name: "Push".into(),
            face_names: vec!["F1:+x".into()],
            face_refs: Vec::new(),
            force_n: [0.0, 0.0, -10.0],
        });
        assert_eq!(check_analysis_ready(&st, &st.material).unwrap_err().message, TOPOLOGY_NEEDS_SUPPORTS);
        st.constraints = serde_json::from_str(r#"[{"kind":"temperature","name":"Hot","face_names":["F1:-x"],"temperature_c":80.0}]"#).unwrap();
        assert_eq!(check_analysis_ready(&st, &st.material).unwrap_err().message, TOPOLOGY_NEEDS_SUPPORTS, "a temperature is no support");
        st.constraints = serde_json::from_str(BASE_BC).unwrap();
        assert!(check_analysis_ready(&st, &st.material).is_ok());

        // Mesh convergence refuses a topology study.
        assert_eq!(converge_refusal(&WireAnalysisType::topology_default()), Some(CONVERGE_TOPOLOGY_REFUSAL));
        let err = s.execute("sim.converge", &json!({"study_id": "topo", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("topology optimization"), "{err}");
        // Switching back to static keeps working.
        s.execute("sim.study.update", &json!({"id": "topo", "analysis": {"kind": "static"}})).unwrap();
        assert!(studies(&s)[0].analysis.is_static());
    }

    #[test]
    fn active_zero_gravity_is_refused_on_create_update_and_activation() {
        let mut s = bar_session();
        let zero = json!({"kind": "gravity", "name": "ZeroGravity", "acceleration_m_s2": [0.0, -0.0, 0.0]});
        let valid = json!({"kind": "gravity", "name": "Sideways", "acceleration_m_s2": [2.0, 0.0, 0.0]});
        let impact = json!({"kind": "drop_test"});
        let mut params = json!({"id": "g", "name": "Gravity", "body": "Bar", "analysis": impact, "loads": [valid, zero]});
        let err = s.execute(CREATE_CMD, &params).unwrap_err().to_string();
        assert!(err.contains("ZeroGravity") && err.contains("non-zero"), "{err}");
        assert!(studies(&s).is_empty());

        params["loads"] = json!([]);
        s.execute(CREATE_CMD, &params).unwrap();
        assert!(studies(&s)[0].loads.is_empty(), "no override leaves default drop gravity to the worker");
        s.execute(UPDATE_CMD, &json!({"id": "g", "loads": [valid]})).unwrap();
        let before = studies(&s);
        let err = s.execute(UPDATE_CMD, &json!({"id": "g", "loads": [zero]})).unwrap_err().to_string();
        assert!(err.contains("ZeroGravity"), "{err}");
        assert_eq!(studies(&s), before);

        // These analyses ignore gravity. Switching to a mechanical load case activates it.
        for analysis in [
            json!({"kind": "thermal"}),
            json!({"kind": "transient_thermal", "end_time_s": 10.0, "dt_s": 1.0}),
            json!({"kind": "cfd_flow"}),
            json!({"kind": "random_vibration", "psd_table": [[20.0, 0.01], [2000.0, 0.01]]}),
            json!({"kind": "modal"}),
        ] {
            s.execute(UPDATE_CMD, &json!({"id": "g", "analysis": analysis, "loads": [zero]})).unwrap();
        }
        let inactive = studies(&s);
        for analysis in
            [impact, json!({"kind": "static"}), json!({"kind": "thermal_stress"}), json!({"kind": "harmonic", "start_hz": 1.0, "stop_hz": 10.0})]
        {
            let err = s.execute(UPDATE_CMD, &json!({"id": "g", "analysis": analysis})).unwrap_err().to_string();
            assert!(err.contains("ZeroGravity"), "{analysis}: {err}");
            assert_eq!(studies(&s), inactive);
        }
        s.execute(UPDATE_CMD, &json!({"id": "g", "analysis": {"kind": "static"}, "loads": [valid]})).unwrap();
    }

    #[test]
    fn legacy_zero_gravity_stays_editable_and_fails_before_worker_launch() {
        let mut s = bar_session();
        s.execute(CREATE_CMD, &json!({"id": "g", "name": "Gravity", "body": "Bar", "analysis": {"kind": "drop_test"}})).unwrap();
        let (mut data, _) = read_workspace_data(LIST_CMD, &s).unwrap();
        data.studies[0].loads.push(WireLoad::Gravity { name: "OldLoad".into(), acceleration_m_s2: [0.0; 3] });
        write_workspace_data(UPDATE_CMD, &mut s, &data).unwrap();

        s.execute(UPDATE_CMD, &json!({"id": "g", "name": "Legacy"})).unwrap();
        let listed = s.execute(LIST_CMD, &json!({})).unwrap();
        assert_eq!(listed["studies"][0]["loads"][0]["name"], "OldLoad");
        let err = s.execute(SOLVE_CMD, &json!({"study_id": "g", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("OldLoad") && err.contains("non-zero"), "{err}");
        let st = &data.studies[0];
        let fail = check_analysis_ready(st, &st.material).unwrap_err();
        let detail = fail.wire_error.unwrap();
        assert_eq!(detail.code, WireErrorCode::InvalidInput);
        assert_eq!(detail.owner.as_deref(), Some("OldLoad"));

        s.execute(UPDATE_CMD, &json!({"id": "g", "loads": []})).unwrap();
        assert!(studies(&s)[0].loads.is_empty());
        s.execute(DELETE_CMD, &json!({"id": "g"})).unwrap();
        assert!(studies(&s).is_empty());
    }

    #[test]
    fn drop_tests_store_defaults_validate_and_need_only_a_density() {
        let mut s = bar_session();
        let created =
            s.execute("sim.study.create", &json!({"id": "drop", "name": "Drop", "body": "Bar", "analysis": {"kind": "drop_test"}})).unwrap();
        assert_eq!(created["study"]["analysis"]["kind"], json!("drop_test"));
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::drop_test_default());
        s.execute(
            "sim.study.update",
            &json!({"id": "drop", "analysis": {"kind": "drop_test", "drop_height_m": 0.0, "initial_velocity_m_s": [0.0, 0.0, -3.0],
                "floor_normal": [0.0, 1.0, 0.0], "floor_offset_m": 0.0, "floor_friction": 2.0, "duration_s": MAX_DROP_DURATION_S, "frames": 60,
                "dt_scale": 1.0, "nonlinear_geometry": false}}),
        )
        .unwrap();
        s.execute("sim.study.update", &json!({"id": "drop", "analysis": {"kind": "drop_test", "frames": 2}})).unwrap();
        let before = studies(&s);
        let drop = |extra: Value| {
            let mut a = json!({"kind": "drop_test"});
            if let (Some(o), Some(e)) = (a.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            json!({"analysis": a})
        };
        let hostile = [
            drop(json!({"drop_height_m": -0.1})),
            drop(json!({"drop_height_m": 0.0})),
            drop(json!({"drop_height_m": "high"})),
            drop(json!({"floor_normal": [0.0, 0.0, 0.0]})),
            drop(json!({"floor_normal": [0.0, 1.0]})),
            drop(json!({"floor_offset_m": -0.001})),
            drop(json!({"floor_friction": -0.1})),
            drop(json!({"floor_friction": 2.01})),
            drop(json!({"duration_s": 0.0})),
            drop(json!({"duration_s": 1.01})),
            drop(json!({"drop_height_m": 1000.1})),
            drop(json!({"floor_offset_m": 1000.1})),
            drop(json!({"frames": 1})),
            drop(json!({"frames": 61})),
            drop(json!({"dt_scale": 0.1})),
            drop(json!({"dt_scale": 1.01})),
            json!({"shell": {"thickness_m": 0.002}}),
        ];
        for patch in hostile {
            let mut params = patch.clone();
            params["id"] = json!("drop");
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {patch}");
        }
        let nan_cases: [fn(&mut FeaStudy); 4] = [
            |st| {
                if let WireAnalysisType::DropTest { drop_height_m, .. } = &mut st.analysis {
                    *drop_height_m = f64::NAN;
                }
            },
            |st| {
                if let WireAnalysisType::DropTest { initial_velocity_m_s, .. } = &mut st.analysis {
                    *initial_velocity_m_s = [f64::INFINITY, 0.0, 0.0];
                }
            },
            |st| {
                if let WireAnalysisType::DropTest { floor_normal, .. } = &mut st.analysis {
                    *floor_normal = [f64::NAN, 0.0, 1.0];
                }
            },
            |st| {
                if let WireAnalysisType::DropTest { dt_scale, .. } = &mut st.analysis {
                    *dt_scale = f64::NAN;
                }
            },
        ];
        for (i, case) in nan_cases.iter().enumerate() {
            let mut st = before[0].clone();
            st.analysis = WireAnalysisType::drop_test_default();
            case(&mut st);
            assert!(validate_study("t", &st).is_err(), "case {i}");
        }
        assert_eq!(studies(&s), before, "refused updates leave the study unchanged");

        // No supports or loads needed, only a density.
        let mut st = before[0].clone();
        st.constraints.clear();
        st.loads.clear();
        st.material.density_kg_m3 = Some(7850.0);
        assert!(check_analysis_ready(&st, &st.material).is_ok());
        st.material.density_kg_m3 = None;
        assert!(check_analysis_ready(&st, &st.material).unwrap_err().message.contains("a drop test needs a positive mass density"));

        assert_eq!(converge_refusal(&WireAnalysisType::drop_test_default()), None);
        for (target, value) in [("face_name", json!("F1:start")), ("probe_point_m", json!([0.0, 0.0, 0.0]))] {
            let err = s
                .execute("sim.converge", &json!({"study_id": "drop", "worker_bin": NO_WORKER, (target): value, "wait": false}))
                .unwrap_err()
                .to_string();
            assert!(err.contains(CONVERGE_DROP_TARGET_REFUSAL), "{err}");
        }
    }

    #[test]
    fn random_vibration_studies_validate_psd_tables_and_need_supports_and_density() {
        let mut s = bar_session();
        let flat = json!([[20.0, 0.01], [2000.0, 0.01]]);
        s.execute(
            "sim.study.create",
            &json!({"id": "psd", "name": "PSD", "body": "Bar", "analysis": {"kind": "random_vibration", "psd_table": flat}}),
        )
        .unwrap();
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::random_vibration_default(vec![[20.0, 0.01], [2000.0, 0.01]]));
        // Boundaries: a 0 Hz start, a zero level next to a positive one, one mode, 60 modes, 200 points.
        let many: Vec<[f64; 2]> = (0..200).map(|i| [f64::from(i) * 10.0, 0.01]).collect();
        s.execute(
            "sim.study.update",
            &json!({"id": "psd", "analysis": {"kind": "random_vibration", "psd_table": [[0.0, 0.0], [100.0, 0.02]], "max_modes": 1,
                "direction": [1.0, 1.0, 0.0], "damping_ratio": 0.999, "log_log": false}}),
        )
        .unwrap();
        s.execute("sim.study.update", &json!({"id": "psd", "analysis": {"kind": "random_vibration", "psd_table": many, "max_modes": 60}})).unwrap();
        let before = studies(&s);
        let psd = |extra: Value| {
            let mut a = json!({"kind": "random_vibration", "psd_table": [[20.0, 0.01], [2000.0, 0.01]]});
            if let (Some(o), Some(e)) = (a.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            json!({"analysis": a})
        };
        let too_many: Vec<[f64; 2]> = (0..201).map(|i| [f64::from(i) * 10.0, 0.01]).collect();
        let hostile = [
            psd(json!({"psd_table": []})),
            psd(json!({"psd_table": [[20.0, 0.01]]})),
            psd(json!({"psd_table": too_many})),
            psd(json!({"psd_table": [[100.0, 0.01], [100.0, 0.01]]})),
            psd(json!({"psd_table": [[200.0, 0.01], [100.0, 0.01]]})),
            psd(json!({"psd_table": [[-1.0, 0.01], [100.0, 0.01]]})),
            psd(json!({"psd_table": [[20.0, -0.01], [100.0, 0.01]]})),
            psd(json!({"psd_table": [[20.0, 0.0], [100.0, 0.0]]})),
            psd(json!({"psd_table": [[20.0], [100.0, 0.01]]})),
            psd(json!({"direction": [0.0, 0.0, 0.0]})),
            psd(json!({"damping_ratio": 0.0})),
            psd(json!({"damping_ratio": 1.0})),
            psd(json!({"max_modes": 0})),
            psd(json!({"max_modes": 61})),
            json!({"analysis": {"kind": "random_vibration"}}),
        ];
        for patch in hostile {
            let mut params = patch.clone();
            params["id"] = json!("psd");
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {patch}");
        }
        for (i, table) in [vec![[f64::NAN, 0.01], [100.0, 0.01]], vec![[20.0, f64::INFINITY], [100.0, 0.01]]].into_iter().enumerate() {
            let mut st = before[0].clone();
            st.analysis = WireAnalysisType::random_vibration_default(table);
            assert!(validate_study("t", &st).is_err(), "case {i}");
        }
        assert_eq!(studies(&s), before, "refused updates leave the study unchanged");

        // Ready with a structural support and a density; no loads needed.
        let mut st = before[0].clone();
        st.loads.clear();
        st.constraints.clear();
        st.material.density_kg_m3 = Some(2700.0);
        assert_eq!(check_analysis_ready(&st, &st.material).unwrap_err().message, PSD_NEEDS_SUPPORTS);
        st.constraints = serde_json::from_str(r#"[{"kind":"temperature","name":"Hot","face_names":["F1:-x"],"temperature_c":80.0}]"#).unwrap();
        assert_eq!(check_analysis_ready(&st, &st.material).unwrap_err().message, PSD_NEEDS_SUPPORTS, "a temperature is no support");
        st.constraints = serde_json::from_str(BASE_BC).unwrap();
        assert!(check_analysis_ready(&st, &st.material).is_ok());
        st.material.density_kg_m3 = Some(0.0);
        assert!(check_analysis_ready(&st, &st.material).unwrap_err().message.contains("random vibration study needs a positive mass density"));

        let analysis = WireAnalysisType::random_vibration_default(Vec::new());
        assert_eq!(converge_refusal(&analysis), Some(CONVERGE_PSD_REFUSAL));
        let err = s.execute("sim.converge", &json!({"study_id": "psd", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(CONVERGE_PSD_REFUSAL), "{err}");
    }

    #[test]
    fn arc_length_and_bolt_preload_validate_against_the_study_loads() {
        let mut s = bar_session();
        let loads = json!([
            {"kind": "force_on_faces", "name": "Bolt", "face_names": ["F1:+x"], "force_n": [-500.0, 0.0, 0.0]},
            {"kind": "force_on_faces", "name": "Service", "face_names": ["F1:+z"], "force_n": [0.0, 0.0, -50.0]}
        ]);
        s.execute(
            "sim.study.create",
            &json!({"id": "nl", "name": "NL", "body": "Bar", "analysis": {"kind": "nonlinear_static"}, "constraints": serde_json::from_str::<Value>(BASE_BC).unwrap(), "loads": loads}),
        )
        .unwrap();
        // A Phase 4A study stores no Phase 5B keys.
        let stored = serde_json::to_value(&studies(&s)[0].analysis).unwrap();
        assert!(stored.get("arc_length").is_none() && stored.get("preload_loads").is_none(), "{stored}");

        s.execute(
            "sim.study.update",
            &json!({"id": "nl", "analysis": {"kind": "nonlinear_static", "arc_length": {"spherical": true, "max_load_factor": 100.0}}}),
        )
        .unwrap();
        let WireAnalysisType::NonlinearStatic { arc_length, .. } = &studies(&s)[0].analysis else { panic!("nonlinear study") };
        assert_eq!(arc_length.as_ref(), Some(&WireArcLength { spherical: true, max_load_factor: 100.0 }));
        s.execute("sim.study.update", &json!({"id": "nl", "analysis": {"kind": "nonlinear_static", "arc_length": {}}})).unwrap();
        s.execute("sim.study.update", &json!({"id": "nl", "analysis": {"kind": "nonlinear_static", "preload_loads": ["Bolt"]}})).unwrap();
        let WireAnalysisType::NonlinearStatic { preload_loads, arc_length, .. } = &studies(&s)[0].analysis else { panic!("nonlinear study") };
        assert_eq!((preload_loads.as_slice(), arc_length), (["Bolt".to_owned()].as_slice(), &None));
        let before = studies(&s);
        let hostile = [
            json!({"kind": "nonlinear_static", "arc_length": {"max_load_factor": 0.0}}),
            json!({"kind": "nonlinear_static", "arc_length": {"max_load_factor": -1.0}}),
            json!({"kind": "nonlinear_static", "arc_length": {"max_load_factor": 100.5}}),
            json!({"kind": "nonlinear_static", "arc_length": {"spherical": "yes"}}),
            json!({"kind": "nonlinear_static", "arc_length": {}, "preload_loads": ["Bolt"]}),
            json!({"kind": "nonlinear_static", "preload_loads": ["Nut"]}),
            json!({"kind": "nonlinear_static", "preload_loads": ["Bolt", "Bolt"]}),
            json!({"kind": "nonlinear_static", "preload_loads": [""]}),
            json!({"kind": "nonlinear_static", "preload_loads": "Bolt"}),
        ];
        for analysis in hostile {
            let params = json!({"id": "nl", "analysis": analysis});
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {analysis}");
        }
        // An analysis naming a load the update removes is refused as given.
        let gone = json!({"id": "nl", "loads": [], "analysis": {"kind": "nonlinear_static", "preload_loads": ["Bolt"]}});
        assert!(s.execute("sim.study.update", &gone).is_err());
        let mut nan = before[0].clone();
        nan.analysis = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.25,
            max_increments: 40,
            line_search: false,
            arc_length: Some(WireArcLength { spherical: false, max_load_factor: f64::NAN }),
            preload_loads: Vec::new(),
        };
        assert!(validate_study("t", &nan).is_err());
        assert_eq!(studies(&s), before, "refused updates leave the study unchanged");
        let mut both = before[0].clone();
        both.analysis = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.25,
            max_increments: 40,
            line_search: false,
            arc_length: Some(WireArcLength::default()),
            preload_loads: vec!["Bolt".into()],
        };
        let err = validate_study("t", &both).unwrap_err().to_string();
        assert!(err.contains(ARC_LENGTH_WITH_PRELOAD), "{err}");

        // Removing (or renaming) a preloaded load drops it from the sequence; the rest stay.
        s.execute("sim.study.update", &json!({"id": "nl", "analysis": {"kind": "nonlinear_static", "preload_loads": ["Bolt", "Service"]}})).unwrap();
        let service_only = json!([{"kind": "force_on_faces", "name": "Service", "face_names": ["F1:+z"], "force_n": [0.0, 0.0, -50.0]}]);
        s.execute("sim.study.update", &json!({"id": "nl", "loads": service_only})).unwrap();
        let WireAnalysisType::NonlinearStatic { preload_loads, .. } = &studies(&s)[0].analysis else { panic!("nonlinear study") };
        assert_eq!(preload_loads, &vec!["Service".to_owned()]);
        s.execute("sim.study.update", &json!({"id": "nl", "loads": []})).unwrap();
        let stored = serde_json::to_value(&studies(&s)[0].analysis).unwrap();
        assert!(stored.get("preload_loads").is_none(), "an emptied sequence leaves no key: {stored}");
    }

    #[test]
    fn topology_options_and_cfd_ports_store_validate_and_refuse_misuse() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "topo", "name": "Topo", "body": "Bar", "analysis": {"kind": "topology_opt"}})).unwrap();
        s.execute(
            "sim.study.update",
            &json!({"id": "topo", "analysis": {"kind": "topology_opt", "preserve_bc_regions": false, "symmetry_plane": "z"}}),
        )
        .unwrap();
        let WireAnalysisType::TopologyOpt { preserve_bc_regions, symmetry_plane, .. } = studies(&s)[0].analysis else {
            panic!("not a topology study");
        };
        assert_eq!((preserve_bc_regions, symmetry_plane), (false, Some(fx_fea_types::WireSymmetryAxis::Z)));
        for bad_axis in [json!("w"), json!(1), json!("X")] {
            let params = json!({"id": "topo", "analysis": {"kind": "topology_opt", "symmetry_plane": bad_axis}});
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted symmetry plane {bad_axis}");
        }

        s.execute("sim.study.create", &json!({"id": "duct", "name": "Duct", "body": "Bar", "analysis": {"kind": "cfd_flow"}})).unwrap();
        s.execute(
            "sim.study.update",
            &json!({"id": "duct", "analysis": {"kind": "cfd_flow", "mode": "internal", "inlet_faces": ["F1:-x"], "outlet_faces": ["F2:+x", "F3:top"]}}),
        )
        .unwrap();
        let duct = studies(&s).into_iter().find(|st| st.id == "duct").unwrap();
        let WireAnalysisType::CfdFlow { inlet_faces, outlet_faces, .. } = &duct.analysis else {
            panic!("not a CFD study");
        };
        assert_eq!((inlet_faces.as_slice(), outlet_faces.len()), (["F1:-x".to_owned()].as_slice(), 2));
        let before = studies(&s);
        let long = "f".repeat(200);
        let too_many: Vec<String> = (0..=MAX_FACES_PER_ITEM).map(|i| format!("F{i}")).collect();
        let hostile = [
            (json!({"inlet_faces": ["F1"]}), "internal"),
            (json!({"mode": "external", "outlet_faces": ["F2"]}), "internal"),
            (json!({"mode": "internal", "inlet_faces": [""]}), "non-control"),
            (json!({"mode": "internal", "inlet_faces": ["  "]}), "non-control"),
            (json!({"mode": "internal", "outlet_faces": [long]}), "non-control"),
            (json!({"mode": "internal", "outlet_faces": ["F\u{1}"]}), "non-control"),
            (json!({"mode": "internal", "inlet_faces": ["F1", "F1"]}), "twice"),
            (json!({"mode": "internal", "inlet_faces": ["F1"], "outlet_faces": ["F2", "F1"]}), "both an inlet and an outlet"),
            (json!({"mode": "internal", "inlet_faces": too_many}), "at most"),
            (json!({"mode": "internal", "inlet_faces": "F1"}), ""),
        ];
        for (extra, needle) in hostile {
            let mut analysis = json!({"kind": "cfd_flow"});
            if let (Some(o), Some(e)) = (analysis.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            let err = s.execute("sim.study.update", &json!({"id": "duct", "analysis": analysis})).unwrap_err().to_string();
            assert!(err.contains(needle), "{extra}: {err}");
        }
        assert_eq!(studies(&s), before, "refused updates leave the studies unchanged");
        assert!(CFD_PORTS_NEED_INTERNAL.contains("set `analysis.mode` to `internal`"));
    }

    #[test]
    fn export_stl_refuses_other_studies_and_bad_parameters_before_solving() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "static", "name": "Static", "body": "Bar"})).unwrap();
        s.execute("sim.study.create", &json!({"id": "topo", "name": "Topo", "body": "Bar", "analysis": {"kind": "topology_opt"}})).unwrap();
        let err = s.execute("sim.export.stl", &json!({"study_id": "static"})).unwrap_err().to_string();
        assert!(err.contains("not a topology optimization study"), "{err}");
        for (params, needle) in [
            (json!({"study_id": "topo", "threshold": 0.0}), "threshold"),
            (json!({"study_id": "topo", "threshold": 0.96}), "threshold"),
            (json!({"study_id": "topo", "threshold": -1}), "threshold"),
            (json!({"study_id": "topo", "threshold": "half"}), ""),
            (json!({"study_id": "topo", "out_path": ""}), "out_path"),
            (json!({"study_id": "topo", "out_path": "a\u{0}b.stl"}), "out_path"),
            (json!({"study_id": "missing"}), "no study"),
            (json!({"study_id": ""}), "study_id"),
            (json!({"study_id": "topo", "units": "in"}), ""),
            (json!({}), ""),
        ] {
            let err = s.execute("sim.export.stl", &params).unwrap_err().to_string();
            assert!(err.contains(needle), "{params}: {err}");
        }
        let spec = COMMANDS.iter().find(|c| c.id == EXPORT_STL_CMD).unwrap();
        assert_eq!(spec.label, "Export Topology STL");
    }

    #[test]
    fn cfd_studies_store_defaults_validate_and_need_no_supports_or_loads() {
        let mut s = bar_session();
        let created =
            s.execute("sim.study.create", &json!({"id": "cfd", "name": "Airflow", "body": "Bar", "analysis": {"kind": "cfd_flow"}})).unwrap();
        assert_eq!(created["study"]["analysis"]["kind"], json!("cfd_flow"));
        assert_eq!(studies(&s)[0].analysis, WireAnalysisType::cfd_default());
        // Boundaries: the top inlet speed, both outlet pressure limits, 50 and 50 000 steps,
        // absolute zero and 5000 degC at the inlet, no heat.
        s.execute(
            "sim.study.update",
            &json!({"id": "cfd", "analysis": {"kind": "cfd_flow", "mode": "internal", "flow_axis": "minus_y", "inlet_velocity_m_s": 200.0,
                "outlet_pressure_pa": -1e7, "fluid_density_kg_m3": 998.2, "fluid_viscosity_pa_s": 1.002e-3, "cell_size_m": 0.0,
                "max_steps": 50, "thermal_coupling": true, "inlet_temp_c": -273.15, "solid_heat_power_w": 0.0, "turbulence": true}}),
        )
        .unwrap();
        s.execute(
            "sim.study.update",
            &json!({"id": "cfd", "analysis": {"kind": "cfd_flow", "outlet_pressure_pa": 1e7, "max_steps": 50000, "thermal_coupling": true,
                "inlet_temp_c": 5000.0, "solid_heat_power_w": 25.0, "cell_size_m": 0.002}}),
        )
        .unwrap();
        // Without thermal coupling the thermal fields are not checked.
        s.execute(
            "sim.study.update",
            &json!({"id": "cfd", "analysis": {"kind": "cfd_flow", "fluid_conductivity_w_m_k": 0.0, "fluid_specific_heat_j_kg_k": 0.0,
                "inlet_temp_c": 9000.0, "solid_heat_power_w": -1.0}}),
        )
        .unwrap();
        s.execute("sim.study.update", &json!({"id": "cfd", "analysis": {"kind": "cfd_flow"}})).unwrap();
        let before = studies(&s);
        let cfd = |extra: Value| {
            let mut a = json!({"kind": "cfd_flow"});
            if let (Some(o), Some(e)) = (a.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            json!({"analysis": a})
        };
        let hostile = [
            cfd(json!({"inlet_velocity_m_s": 0.0})),
            cfd(json!({"inlet_velocity_m_s": -1.0})),
            cfd(json!({"inlet_velocity_m_s": 200.5})),
            cfd(json!({"inlet_velocity_m_s": "fast"})),
            cfd(json!({"outlet_pressure_pa": 1.1e7})),
            cfd(json!({"outlet_pressure_pa": -1.1e7})),
            cfd(json!({"fluid_density_kg_m3": 0.0})),
            cfd(json!({"fluid_viscosity_pa_s": -1e-5})),
            cfd(json!({"cell_size_m": -0.001})),
            cfd(json!({"max_steps": 49})),
            cfd(json!({"max_steps": 50001})),
            cfd(json!({"max_steps": -5})),
            cfd(json!({"mode": "sideways"})),
            cfd(json!({"flow_axis": "plus_w"})),
            cfd(json!({"thermal_coupling": true, "fluid_conductivity_w_m_k": 0.0})),
            cfd(json!({"thermal_coupling": true, "fluid_specific_heat_j_kg_k": -1.0})),
            cfd(json!({"thermal_coupling": true, "inlet_temp_c": -274.0})),
            cfd(json!({"thermal_coupling": true, "inlet_temp_c": 5000.5})),
            cfd(json!({"thermal_coupling": true, "solid_heat_power_w": -0.1})),
            json!({"shell": {"thickness_m": 0.002}}),
        ];
        for patch in hostile {
            let mut params = patch.clone();
            params["id"] = json!("cfd");
            assert!(s.execute("sim.study.update", &params).is_err(), "accepted hostile update {patch}");
        }
        let nan_cases: [fn(&mut WireAnalysisType); 7] = [
            |a| {
                if let WireAnalysisType::CfdFlow { inlet_velocity_m_s, .. } = a {
                    *inlet_velocity_m_s = f64::NAN;
                }
            },
            |a| {
                if let WireAnalysisType::CfdFlow { outlet_pressure_pa, .. } = a {
                    *outlet_pressure_pa = f64::INFINITY;
                }
            },
            |a| {
                if let WireAnalysisType::CfdFlow { fluid_density_kg_m3, .. } = a {
                    *fluid_density_kg_m3 = f64::INFINITY;
                }
            },
            |a| {
                if let WireAnalysisType::CfdFlow { fluid_viscosity_pa_s, .. } = a {
                    *fluid_viscosity_pa_s = f64::NAN;
                }
            },
            |a| {
                if let WireAnalysisType::CfdFlow { cell_size_m, .. } = a {
                    *cell_size_m = f64::INFINITY;
                }
            },
            |a| {
                if let WireAnalysisType::CfdFlow { thermal_coupling, inlet_temp_c, .. } = a {
                    *thermal_coupling = true;
                    *inlet_temp_c = f64::NAN;
                }
            },
            |a| {
                if let WireAnalysisType::CfdFlow { thermal_coupling, solid_heat_power_w, .. } = a {
                    *thermal_coupling = true;
                    *solid_heat_power_w = f64::INFINITY;
                }
            },
        ];
        for (i, case) in nan_cases.iter().enumerate() {
            let mut st = before[0].clone();
            st.analysis = WireAnalysisType::cfd_default();
            case(&mut st.analysis);
            assert!(validate_study("t", &st).is_err(), "case {i}");
        }
        assert_eq!(studies(&s), before, "refused updates leave the study unchanged");

        // No supports, loads or density needed.
        let mut st = before[0].clone();
        st.constraints.clear();
        st.loads.clear();
        st.material.density_kg_m3 = None;
        st.material.conductivity_w_m_k = None;
        assert!(check_analysis_ready(&st, &st.material).is_ok());
        assert!(!st.analysis.uses_structural() && !st.analysis.uses_thermal());
        // Conjugate heat transfer conducts through the solid: it needs a conductivity.
        if let WireAnalysisType::CfdFlow { thermal_coupling, solid_heat_power_w, .. } = &mut st.analysis {
            *thermal_coupling = true;
            *solid_heat_power_w = 10.0;
        }
        let err = check_analysis_ready(&st, &st.material).unwrap_err();
        assert!(err.message.contains("conjugate heat transfer needs the solid's thermal conductivity"), "{}", err.message);
        st.material.conductivity_w_m_k = Some(167.0);
        // Heating the solid stores heat in it: a specific heat and a density too (as the panel asks).
        let err = check_analysis_ready(&st, &st.material).unwrap_err();
        assert!(err.message.contains("density"), "{}", err.message);
        st.material.density_kg_m3 = Some(2700.0);
        st.material.specific_heat_j_kg_k = None;
        let err = check_analysis_ready(&st, &st.material).unwrap_err();
        assert!(err.message.contains("specific heat"), "{}", err.message);
        st.material.specific_heat_j_kg_k = Some(896.0);
        assert!(check_analysis_ready(&st, &st.material).is_ok());

        // Fatigue needs a stress result a CFD study does not compute.
        assert!(!supports_fatigue(&WireAnalysisType::cfd_default()));
        assert_eq!(converge_refusal(&WireAnalysisType::cfd_default()), Some(CONVERGE_CFD_REFUSAL));
        let err = s.execute("sim.converge", &json!({"study_id": "cfd", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains(CONVERGE_CFD_REFUSAL), "{err}");
    }

    /// A body that follows its CAD material but has none solves with the study's fallback steel,
    /// and says so, naming the body (U3); a CAD material or an explicit study material does not.
    #[test]
    fn a_body_without_a_cad_material_is_named_in_a_fallback_warning() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "follow", "name": "Follow", "body": "Bar"})).unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "own", "name": "Own", "body": "Bar", "material": {"name": "Soft", "young_pa": 1e9, "poisson": 0.3}}),
        )
        .unwrap();
        let find = |s: &Session, id: &str| studies(s).into_iter().find(|st| st.id == id).unwrap();
        let bodies = |s: &Session, id: &str| {
            let study = find(s, id);
            let Ok(bodies) = load_study_bodies(&s.doc.to_json(), &study, default_exchange_tolerance()) else { panic!("the bar loads") };
            bodies
        };

        let follow = bodies(&s, "follow");
        assert!(follow[0].material_fallback && !follow[0].material_from_cad);
        let warnings = fallback_material_warnings(follow.iter());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Body `Bar`") && warnings[0].contains("Structural Steel"), "{warnings:?}");
        assert!(warnings[0].contains("E = 200 GPa") && warnings[0].contains("yield 250 MPa"), "{warnings:?}");

        // An explicit study material is the user's choice: no warning.
        let own = bodies(&s, "own");
        assert!(!own[0].material_fallback && fallback_material_warnings(own.iter()).is_empty());

        // Once the body has a material with elastic data, the study follows it: no warning.
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        let follow = bodies(&s, "follow");
        assert!(follow[0].material_from_cad && !follow[0].material_fallback);
        assert!(fallback_material_warnings(follow.iter()).is_empty());

        // A design material without elastic data falls back again.
        s.execute("material.create", &json!({"name": "Mystery", "density_g_cm3": 2.0})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Mystery"})).unwrap();
        assert!(bodies(&s, "follow")[0].material_fallback);

        // Each warning is added once (a cached summary may already carry it).
        let mut list = vec!["Mesh is coarse".to_owned()];
        add_warnings(&mut list, warnings.clone());
        add_warnings(&mut list, warnings);
        assert_eq!(list.len(), 2);
    }

    /// `wait: false` starts the solve as a background job and returns its id at once; `sim.status`
    /// follows it to its end, and `sim.cancel` of a finished job stops nothing (S1).
    #[test]
    fn a_solve_that_does_not_wait_returns_a_job_and_status_follows_it() {
        let mut s = bar_session();
        let cache = temp_cache("no-wait");
        s.execute(
            "sim.study.create",
            &json!({"id": "bar", "name": "Bar", "body": "Bar", "constraints": serde_json::from_str::<Value>(BASE_BC).unwrap(),
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, -100.0]}]}),
        )
        .unwrap();
        let t0 = std::time::Instant::now();
        let started = s.execute("sim.solve", &json!({"study_id": "bar", "wait": false, "worker_bin": NO_WORKER, "cache_dir": cache})).unwrap();
        assert!(t0.elapsed() < std::time::Duration::from_secs(5), "starting must not wait on the solve");
        assert_eq!(
            (started["status"].as_str(), started["command"].as_str(), started["study_id"].as_str()),
            (Some("running"), Some("sim.solve"), Some("bar"))
        );
        let job_id = started["job_id"].as_str().unwrap().to_owned();
        assert!(started.get("summary").is_none());

        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let status = loop {
            let status = s.execute("sim.status", &json!({"job_id": job_id})).unwrap();
            if status["status"] != "running" || std::time::Instant::now() > until {
                break status;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        // There is no worker here: the job fails and says why, as the waiting solve would.
        assert_eq!(status["status"], "failed", "{status}");
        assert!(status["error"].as_str().is_some_and(|e| !e.is_empty()), "{status}");
        assert_eq!((status["job_id"].as_str(), status["command"].as_str()), (Some(job_id.as_str()), Some("sim.solve")));
        let waited = s.execute("sim.solve", &json!({"study_id": "bar", "wait": true, "worker_bin": NO_WORKER, "cache_dir": cache})).unwrap_err();
        assert!(!waited.to_string().is_empty());

        let cancelled = s.execute("sim.cancel", &json!({"job_id": job_id})).unwrap();
        assert_eq!((cancelled["status"].as_str(), cancelled["cancelled"].as_bool()), (Some("failed"), Some(false)));

        // Bad parameters are refused before any job starts; unknown jobs are named.
        assert!(s.execute("sim.solve", &json!({"study_id": "nope", "wait": false})).is_err());
        let err = s.execute("sim.status", &json!({"job_id": "job-unknown"})).unwrap_err().to_string();
        assert!(err.contains("job-unknown"), "{err}");
        assert!(s.execute("sim.cancel", &json!({"job_id": "job-unknown"})).is_err());
        assert!(s.execute("sim.status", &json!({"job_id": 3})).is_err(), "a job id is text");

        // The exports and the report may solve too, so they start jobs the same way (G1); their
        // parameters are still checked before any job starts.
        let stl = s
            .execute(EXPORT_STL_CMD, &json!({"study_id": "bar", "wait": false, "worker_bin": NO_WORKER, "cache_dir": cache}))
            .unwrap_err()
            .to_string();
        assert!(stl.contains("not a topology optimization study"), "{stl}");
        for (cmd, extra) in
            [(EXPORT_VTU_CMD, json!({"out_path": format!("{cache}/bar.vtu")})), (REPORT_HTML_CMD, json!({"out_path": format!("{cache}/bar.html")}))]
        {
            let mut params = json!({"study_id": "bar", "wait": false, "worker_bin": NO_WORKER, "cache_dir": cache});
            if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
                params.extend(extra.clone());
            }
            let started = s.execute(cmd, &params).unwrap();
            assert_eq!((started["status"].as_str(), started["command"].as_str()), (Some("running"), Some(cmd)), "{started}");
            let job_id = started["job_id"].as_str().unwrap().to_owned();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            let status = loop {
                let status = s.execute("sim.status", &json!({"job_id": job_id})).unwrap();
                if status["status"] != "running" || std::time::Instant::now() > until {
                    break status;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            assert_eq!(status["status"], "failed", "{cmd}: {status}");
            assert!(status["error"].as_str().is_some_and(|e| !e.is_empty()), "{cmd}: {status}");

            for bad in [
                json!({"tolerance_relative": 0.01, "tolerance_absolute_mm": 0.1}),
                json!({"solve_hash": "not hex"}),
                json!({"solve_hash": "a".repeat(129)}),
            ] {
                let mut params = params.clone();
                if let (Some(params), Some(bad)) = (params.as_object_mut(), bad.as_object()) {
                    params.extend(bad.clone());
                }
                assert!(s.execute(cmd, &params).is_err(), "{cmd} {bad}");
            }
        }
    }

    /// Without a window the long commands wait by default; a window makes them start jobs.
    #[test]
    fn only_a_window_makes_the_long_commands_start_jobs_by_default() {
        assert!(jobs::waits_by_default(), "tests run without a window");
        assert!(jobs::resolve_wait(None) && jobs::resolve_wait(Some(true)) && !jobs::resolve_wait(Some(false)));
        // The long commands all take `wait`; the reply schema allows both shapes.
        for id in [SOLVE_CMD, CONVERGE_CMD, sweep::SWEEP_CMD, optimize::OPTIMIZE_CMD, EXPORT_VTU_CMD, EXPORT_STL_CMD, REPORT_HTML_CMD] {
            let spec = COMMANDS.iter().find(|c| c.id == id).unwrap();
            assert!(spec.params.contains("wait?"), "{id}");
        }
        let started = serde_json::to_value(SimOrJob::<SimSolveResult>::Started(SimJobStarted {
            job_id: "job-1".into(),
            command: SOLVE_CMD.into(),
            study_id: "bar".into(),
            status: SimJobState::Running,
            param_warnings: Vec::new(),
        }))
        .unwrap();
        assert_eq!(started, json!({"job_id": "job-1", "command": "sim.solve", "study_id": "bar", "status": "running"}));
    }

    #[test]
    fn fatigue_at_the_endurance_limit_qualifies_only_the_marginal_verdict() {
        // A guided bar at exactly 45 ksi nominal tension solved 2.5e-13 above the limit.
        let mut f = fx_fea_types::WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: fx_fea_types::WireMeanStressCorrection::Goodman,
            min_life_cycles: 9_999_999.999_973_133,
            max_damage: 1.000_000_000_002_686_7,
            min_fatigue_sf: 0.999_999_999_999_752,
            design_cycles: 1e7,
            infinite_life: false,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(0.999_999_999_999_752),
            body_results: Vec::new(),
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        };
        let failure = "Fatigue: the part fails before its design life (1.000e7 cycles): the shortest life is 1.000e7 cycles (damage 1.000)";
        let other = format!("{failure} on another body");
        let mut warnings = vec![failure.to_owned(), other.clone(), "Static yield exceeded".to_owned()];
        qualify_fatigue_warning(Some(&f), &mut warnings);
        qualify_fatigue_warning(Some(&f), &mut warnings);
        assert_eq!(warnings.len(), 3);
        assert_eq!(warnings[0], other);
        assert_eq!(warnings[1], "Static yield exceeded");
        assert!(warnings[2].contains("Roundoff"));
        assert!(warnings[2].contains("section-cut fatigue fields"));

        // The worker flags a small stress margin for review even when the cycle remains elastic.
        let review = fx_fea_types::WireFatigueSummary {
            cycle: Some(fx_fea_types::WireFatigueCycle {
                max_von_mises_pa: 10e6,
                requires_review: true,
                exceeds_yield: false,
                reaches_ultimate: false,
            }),
            ..f.clone()
        };
        let mut warnings = vec![failure.to_owned(), fatigue_cycle_warning(&review, None).unwrap().to_owned()];
        qualify_fatigue_warning(Some(&review), &mut warnings);
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("Fatigue verdict withheld") && warnings[1].contains("Roundoff"));

        // Even where rounded warning text matches, preserve a real failure or inconsistent data.
        for suspect in [
            fx_fea_types::WireFatigueSummary { max_damage: 1.0001, min_life_cycles: 1e7 / 1.0001, ..f.clone() },
            fx_fea_types::WireFatigueSummary { min_fatigue_sf: 0.9, ..f.clone() },
            fx_fea_types::WireFatigueSummary { min_life_cycles: 0.0, ..f.clone() },
            fx_fea_types::WireFatigueSummary { design_cycles: f64::INFINITY, ..f.clone() },
            fx_fea_types::WireFatigueSummary {
                cycle: Some(fx_fea_types::WireFatigueCycle {
                    max_von_mises_pa: 260e6,
                    exceeds_yield: true,
                    reaches_ultimate: false,
                    requires_review: false,
                }),
                ..f.clone()
            },
        ] {
            let mut warnings = vec![failure.to_owned()];
            qualify_fatigue_warning(Some(&suspect), &mut warnings);
            assert_eq!(warnings[0], failure);
        }

        f.infinite_life = true;
        f.max_damage = 0.0;
        f.min_life_cycles = 1e9;
        for factor in [1.0, 1.0 + 1e-12] {
            f.endurance_safety_factor = Some(factor);
            let mut warnings = Vec::new();
            qualify_fatigue_warning(Some(&f), &mut warnings);
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains("Roundoff"));
        }
        for factor in [1.0 - 1e-8, 1.0 + 1e-8] {
            f.endurance_safety_factor = Some(factor);
            let mut warnings = Vec::new();
            qualify_fatigue_warning(Some(&f), &mut warnings);
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains("section-cut fatigue fields") && !warnings[0].contains("Roundoff"));
        }
        let mut untouched = vec![failure.to_owned()];
        qualify_fatigue_warning(None, &mut untouched);
        for sf in [None, Some(f64::NAN), Some(f64::INFINITY), Some(1.0 - 2e-7), Some(1.0 + 2e-7)] {
            f.endurance_safety_factor = sf;
            qualify_fatigue_warning(Some(&f), &mut untouched);
        }
        assert_eq!(untouched, [failure]);
    }

    #[test]
    fn fatigue_field_precision_caution_keeps_the_summary_failure() {
        // The 45 ksi peak rounds below the chosen endurance limit in the field.
        let peak_pa = 310_264_078.192_653_2_f64;
        let endurance_pa = 310_264_073.0;
        assert!(f64::from(peak_pa as f32) < endurance_pa && peak_pa > endurance_pa);
        let sf = endurance_pa / peak_pa;
        let mut f = fx_fea_types::WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: fx_fea_types::WireMeanStressCorrection::Goodman,
            min_life_cycles: 9_999_998.0,
            max_damage: 1e7 / 9_999_998.0,
            min_fatigue_sf: sf,
            design_cycles: 1e7,
            infinite_life: false,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(sf),
            body_results: Vec::new(),
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        };
        let check = |f: &fx_fea_types::WireFatigueSummary| {
            let failure = "Fatigue: the part fails before its design life (1.000e7 cycles): the shortest life is 1.000e7 cycles (damage 1.000)";
            let mut warnings = vec![failure.to_owned()];
            qualify_fatigue_warning(Some(f), &mut warnings);
            qualify_fatigue_warning(Some(f), &mut warnings);
            assert!(!fatigue_at_endurance_limit(f));
            assert_eq!(warnings.len(), 2);
            assert_eq!(warnings[0], failure);
            assert!(warnings[1].starts_with("Lower-precision surface and section-cut fatigue fields"));
        };
        check(&f);
        f.endurance_safety_factor = Some(0.8);
        f.body_results.push(fx_fea_types::WireFatigueBodySummary {
            body_name: "Near limit".into(),
            max_von_mises_pa: peak_pa,
            max_stress_amplitude_pa: peak_pa,
            min_cycles: f.min_life_cycles,
            max_damage: f.max_damage,
            min_safety_factor: sf,
            endurance_safety_factor: Some(sf),
            yield_pa: None,
            uts_pa: None,
        });
        check(&f);
    }

    fn base_summary() -> fx_fea_types::WireResultSummary {
        serde_json::from_value(json!({
            "protocol_version": PROTOCOL_VERSION,
            "job_id": "job-b3",
            "study_id": "asm",
            "node_count": 100,
            "element_count": 40,
            "dof_count": 300,
            "equation_count": 270,
            "factor_entries": 1000,
            "mesh_volume_m3": 1e-4,
            "cad_volume_error_rel": 0.0,
            "min_scaled_jacobian": 0.6,
            "straightened_edges": 0,
            "unsnapped_vertices": 0,
            "max_displacement_m": 1e-5,
            "max_von_mises_pa": 143.5e6,
            "min_safety_factor": 1.7423,
            "applied_force_n": [10000.0, 0.0, 0.0],
            "reaction_force_n": [-10000.0, 0.0, 0.0],
            "equilibrium_error_rel": 1e-9,
            "strain_energy_j": 0.1,
            "mesh_elapsed_ms": 10,
            "solve_elapsed_ms": 20,
            "warnings": []
        }))
        .unwrap()
    }

    #[test]
    fn legacy_shell_workers_cannot_qualify_stress_displacement_or_frequency() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id":"bar","name":"Bar","body":"Bar"})).unwrap();
        let mut st = studies(&s).remove(0);
        st.shell = Some(WireShellSection { face_names: vec!["F1:+z".into()], thickness_m: 0.001, offset: 0.0 });
        let qualify = |summary: &mut fx_fea_types::WireResultSummary, st: &FeaStudy| {
            require_complete_strength(summary, st, std::iter::empty());
        };
        let mut old = base_summary();
        old.max_displacement_m = 50e-6;
        assert_eq!(old.displacement_requires_review, None);
        qualify(&mut old, &st);
        assert_eq!(old.displacement_requires_review, Some(true));
        assert!(old.stress_requires_review);
        assert_eq!(safety_assessment(&old, None).status, SafetyStatus::Unresolved);
        assert!(old.warnings.iter().any(|w| w.starts_with("Shell stress and displacement")));
        let mut checked = base_summary();
        checked.displacement_requires_review = Some(false);
        qualify(&mut checked, &st);
        assert!(!checked.stress_requires_review && checked.warnings.is_empty(), "{checked:?}");

        st.analysis = WireAnalysisType::Modal { modes: 3, min_hz: None, max_hz: None };
        for status in [None, Some(false), Some(true)] {
            let mut modal = base_summary();
            modal.modal = Some(fx_fea_types::WireModalSummary {
                total_mass_kg: 1.0,
                total_mass_axis_kg: [1.0; 3],
                center_of_mass_m: [0.0; 3],
                modes: vec![],
                cumulative_mass_ratio: [0.0; 3],
                rigid_body_mode_count: 0,
                frequency_requires_review: status,
            });
            qualify(&mut modal, &st);
            assert_eq!(modal.modal.as_ref().unwrap().frequency_requires_review, status);
            assert_eq!(modal.warnings.iter().any(|w| w.starts_with("Frequency reliability is unknown")), status.is_none());
        }
    }

    #[test]
    fn fatigue_material_review_follows_the_cad_alloy_and_current_study_on_cache_hits() {
        let mut s = bar_session();
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Titanium"})).unwrap();
        let slides: Vec<_> =
            ["-x", "-y", "-z"].iter().map(|side| json!({"kind": "symmetry", "name": side, "face_names": [format!("F1:{side}")]})).collect();
        s.execute(
            "sim.study.create",
            &json!({
                "id": "bar", "name": "Guided bar", "body": "Bar", "use_cad_material": true, "constraints": slides,
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [17000.0, 0.0, 0.0]}],
                "fatigue": {"load_ratio": -1.0, "ultimate_pa": 945e6, "endurance_pa": 283e6, "endurance_cycles": 1e7, "surface": "machined"}
            }),
        )
        .unwrap();
        let study = studies(&s).remove(0);
        let config = study.fatigue.as_ref().unwrap();
        assert!((fatigue_data::used_endurance_pa(config) * 1e-6 - 207.7).abs() < 0.1);
        let load = |s: &Session| {
            let Ok(bodies) = load_study_bodies(&s.doc.to_json(), &study, default_exchange_tolerance()) else { panic!("the bar loads") };
            bodies
        };
        let titanium = load(&s);
        assert!(titanium[0].material_from_cad);
        let mut raw = base_summary();
        raw.max_von_mises_pa = 170e6;
        raw.min_safety_factor = Some(880.0 / 170.0);
        raw.fatigue = Some(
            serde_json::from_value(json!({
                "cycle": {"max_von_mises_pa": 170e6, "exceeds_yield": false, "reaches_ultimate": false, "requires_review": false},
                "load_ratio": -1.0, "mean_stress": "goodman", "min_life_cycles": 1e7, "max_damage": 0.1, "min_fatigue_sf": 1.22,
                "design_cycles": 1e6, "infinite_life": false, "life_beyond_cycles": 1e7, "endurance_safety_factor": 1.22
            }))
            .unwrap(),
        );
        let qualify = |mut summary: fx_fea_types::WireResultSummary, study: &FeaStudy, bodies: &[PreparedBody]| {
            require_complete_strength(&mut summary, study, bodies.iter());
            summary
        };
        let original = qualify(raw.clone(), &study, &titanium);
        assert!(!original.notes.is_empty());
        assert_eq!(original.fatigue, raw.fatigue, "{:?}", original.warnings);
        assert_eq!(fatigue_review_warning(&original, Some(config)), None);

        // The stored S-N values still belong to titanium. The same 170 MPa now acts on aluminium.
        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Aluminum"})).unwrap();
        let aluminum = load(&s);
        assert_eq!(aluminum[0].material.name, "Aluminum");
        assert_ne!(bodies_staleness(&titanium, &study, "fp").solve_hash, bodies_staleness(&aluminum, &study, "fp").solve_hash);
        raw.min_safety_factor = Some(276.0 / 170.0);
        let swapped = qualify(raw.clone(), &study, &aluminum);
        assert!(swapped.warnings.iter().any(|w| w.contains("strengths are those of") && w.contains("Aluminum")));
        assert_eq!(swapped.min_safety_factor, raw.min_safety_factor);
        let mut expected = raw.fatigue.clone().unwrap();
        expected.cycle.as_mut().unwrap().requires_review = true;
        assert_eq!(swapped.fatigue.as_ref(), Some(&expected));
        assert!(fatigue_review_warning(&swapped, Some(config)).is_some());

        // A legacy worker cannot provide the second endpoint. Keep the warning without inventing it.
        let mut legacy = raw.clone();
        legacy.fatigue.as_mut().unwrap().cycle = None;
        let legacy = qualify(legacy, &study, &aluminum);
        assert!(legacy.fatigue.as_ref().unwrap().cycle.is_none());
        assert!(fatigue_review_warning(&legacy, Some(config)).is_some());

        s.execute("material.assign", &json!({"bodies": ["Bar"], "material": "Titanium"})).unwrap();
        let restored = load(&s);
        assert_eq!(bodies_staleness(&titanium, &study, "fp"), bodies_staleness(&restored, &study, "fp"));
        assert_eq!(qualify(raw.clone(), &study, &restored).fatigue, original.fatigue);

        // The older automatic guess used the fallback's yield. An unneeded fallback change keeps the
        // same solver input. Each read must consider the current provenance, preserving worker flags.
        let mut guessed = study.clone();
        guessed.material = cad_material::fallback_material();
        // Isolate guess recognition from reassignment. Both entries have been
        // associated with aluminium, so the fallback is their only distinction.
        guessed.fatigue_materials = Some(FeaStudy::fatigue_material_key(aluminum.iter().map(|b| &b.material)));
        guessed.fatigue = Some(
            serde_json::from_value(json!({
                "ultimate_pa": 350e6, "endurance_pa": 175e6, "endurance_cycles": 1e6, "surface": "polished"
            }))
            .unwrap(),
        );
        let mut custom = guessed.clone();
        custom.material = titanium[0].material.clone();
        assert_eq!(bodies_staleness(&aluminum, &guessed, "fp"), bodies_staleness(&aluminum, &custom, "fp"));
        let cached = serde_json::to_vec(&raw).unwrap();
        let read = |study: &FeaStudy| qualify(serde_json::from_slice(&cached).unwrap(), study, &aluminum);
        let suspect = read(&guessed);
        assert!(suspect.warnings.iter().any(|w| w.contains("a guess")));
        assert!(suspect.fatigue.as_ref().unwrap().cycle.unwrap().requires_review);
        let clear = read(&custom);
        assert!(!clear.notes.is_empty() && clear.warnings.is_empty(), "{:?}", clear.warnings);
        assert_eq!(clear.fatigue, raw.fatigue);
        let mut unconfirmed = custom.clone();
        unconfirmed.fatigue_materials = None;
        let old = read(&unconfirmed);
        assert!(old.warnings.iter().any(|w| w.contains("curve not confirmed")));
        assert!(old.fatigue.as_ref().unwrap().cycle.unwrap().requires_review);
        assert_ne!(bodies_staleness(&aluminum, &custom, "fp").solve_hash, bodies_staleness(&aluminum, &unconfirmed, "fp").solve_hash);
        assert!(!fatigue_data::needs_material_confirmation(&custom, aluminum.iter().map(|b| &b.material)));
        assert!(fatigue_data::needs_material_confirmation(&custom, titanium.iter().map(|b| &b.material)));
        raw.fatigue = Some(expected.clone());
        assert_eq!(qualify(raw, &custom, &aluminum).fatigue, Some(expected));
    }

    /// Older protocol-compatible workers and stale cached results must never expose a partial or
    /// inflated overall safety factor when a stressed body lacks yield strength (A1/B1/B3).
    #[test]
    fn safety_summary_normalization_covers_missing_strength_zero_stress_and_stale_caches() {
        let body = |id: &str, stress: f64, sf: Option<f64>| fx_fea_types::WireBodySummary {
            id: id.into(),
            node_count: 50,
            element_count: 20,
            max_displacement_m: 1e-5,
            max_von_mises_pa: stress,
            min_safety_factor: sf,
            min_temperature_c: None,
            max_temperature_c: None,
        };

        // 1. Older worker partial aggregate: stressed second body missing yield withholds overall SF.
        let mut partial = base_summary();
        partial.body_summaries = vec![body("SteelBar", 143.5e6, Some(1.7423)), body("AlBar", 105.0e6, None)];
        assert_eq!(headline_safety_factor(&partial, None), HeadlineSafetyFactor::None);
        assert_eq!(missing_strength_bodies(&partial), vec!["AlBar"]);
        normalize_safety_summary(&mut partial, &WireAnalysisType::Static, &[("SteelBar", "SteelBar", Some(250e6)), ("AlBar", "AlBar", None)]);
        assert_eq!(partial.min_safety_factor, None);
        assert_eq!(partial.warnings.len(), 1);
        assert!(partial.warnings[0].contains("AlBar"));

        // Idempotent and does not duplicate when a newer worker already emitted its own warning.
        normalize_safety_summary(&mut partial, &WireAnalysisType::Static, &[("SteelBar", "SteelBar", Some(250e6)), ("AlBar", "AlBar", None)]);
        assert_eq!(partial.warnings.len(), 1);
        let mut newer_worker = base_summary();
        newer_worker.min_safety_factor = None;
        newer_worker.body_summaries = vec![body("SteelBar", 143.5e6, Some(1.7423)), body("AlBar", 105.0e6, None)];
        newer_worker.warnings.push("Overall safety factor withheld: stressed body `AlBar` has no yield strength.".into());
        normalize_safety_summary(&mut newer_worker, &WireAnalysisType::Static, &[("SteelBar", "SteelBar", Some(250e6)), ("AlBar", "AlBar", None)]);
        assert_eq!(newer_worker.warnings.len(), 1, "existing worker warning must not be duplicated");

        // 2. Zero-stress body without yield strength does NOT withhold overall SF or emit a warning.
        let mut zero_stress = base_summary();
        zero_stress.body_summaries = vec![body("SteelBar", 143.5e6, Some(1.7423)), body("IdleBar", 0.0, None)];
        assert_eq!(headline_safety_factor(&zero_stress, None), HeadlineSafetyFactor::Value(1.7423));
        assert!(missing_strength_bodies(&zero_stress).is_empty());
        normalize_safety_summary(&mut zero_stress, &WireAnalysisType::Static, &[("SteelBar", "SteelBar", Some(250e6)), ("IdleBar", "IdleBar", None)]);
        assert_eq!(zero_stress.min_safety_factor, Some(1.7423));
        assert!(zero_stress.warnings.is_empty());

        // 3. Reconciles an aggregate that exceeds a weaker body's factor (B1).
        let mut inflated = base_summary();
        inflated.min_safety_factor = Some(1.7423);
        inflated.body_summaries = vec![body("SteelBar", 143.5e6, Some(1.7423)), body("WeakBar", 105.0e6, Some(0.4761))];
        assert_eq!(headline_safety_factor(&inflated, None), HeadlineSafetyFactor::Value(0.4761));
        normalize_safety_summary(
            &mut inflated,
            &WireAnalysisType::Static,
            &[("SteelBar", "SteelBar", Some(250e6)), ("WeakBar", "WeakBar", Some(50e6))],
        );
        assert_eq!(inflated.min_safety_factor, Some(0.4761));

        // 4. Stale/partial cached static result omitting body_summaries on a multi-body study.
        let mut missing_breakdown = base_summary();
        assert!(missing_breakdown.body_summaries.is_empty());
        normalize_safety_summary(
            &mut missing_breakdown,
            &WireAnalysisType::Static,
            &[("SteelBar", "SteelBar", Some(250e6)), ("AlBar", "AlBar", None)],
        );
        assert_eq!(missing_breakdown.min_safety_factor, None);
        assert!(missing_breakdown.warnings.iter().any(|w| w.contains("AlBar")));

        // 5. Stale cached body carrying a stray min_safety_factor even though yield_pa is None.
        let mut stale_body_sf = base_summary();
        stale_body_sf.body_summaries = vec![body("SteelBar", 143.5e6, Some(1.7423)), body("AlBar", 105.0e6, Some(2.5))];
        normalize_safety_summary(&mut stale_body_sf, &WireAnalysisType::Static, &[("SteelBar", "SteelBar", Some(250e6)), ("AlBar", "AlBar", None)]);
        assert_eq!(stale_body_sf.body_summaries[1].min_safety_factor, None);
        assert_eq!(stale_body_sf.min_safety_factor, None);
        assert!(stale_body_sf.warnings.iter().any(|w| w.contains("AlBar")));

        // 6. Non-finite stress or safety factor is treated as incomplete, never finite.
        let mut nan_stress = base_summary();
        nan_stress.body_summaries = vec![body("SteelBar", 143.5e6, Some(1.7423)), body("BadBar", f64::NAN, None)];
        assert_eq!(headline_safety_factor(&nan_stress, None), HeadlineSafetyFactor::None);
        assert_eq!(missing_strength_bodies(&nan_stress), vec!["BadBar"]);
        normalize_safety_summary(&mut nan_stress, &WireAnalysisType::Static, &[("SteelBar", "SteelBar", Some(250e6)), ("BadBar", "BadBar", None)]);
        assert_eq!(nan_stress.min_safety_factor, None);

        // 7. Single-body study without yield strength clears any stray cached factor without warning.
        let mut single_no_yield = base_summary();
        normalize_safety_summary(&mut single_no_yield, &WireAnalysisType::Static, &[("Bar", "Bar", None)]);
        assert_eq!(single_no_yield.min_safety_factor, None);
        assert!(single_no_yield.warnings.is_empty());
    }

    #[test]
    fn unsupported_schema_versions_are_refused_without_modifying_metadata() {
        for bad_version in [99u32, 0u32] {
            let mut s = bar_session();
            let raw = json!({"version": bad_version, "studies": []});
            let mut next = s.doc.metadata.clone();
            next.set(Owner::Design, FEA_METADATA_KEY, raw.clone()).unwrap();
            s.doc_mut().metadata = next;

            let err_try = try_load_studies(&s.doc).unwrap_err();
            assert!(err_try.contains(&bad_version.to_string()), "try_load_studies v{bad_version}: {err_try}");
            assert!(err_try.contains("update SolidCraft"), "try_load_studies v{bad_version}: {err_try}");
            // Backward-compatible `load_studies` still defaults cleanly on unsupported versions.
            assert!(load_studies(&s.doc).studies.is_empty());

            let err_list = s.execute("sim.study.list", &json!({})).unwrap_err().to_string();
            assert!(err_list.contains(&bad_version.to_string()), "list v{bad_version}: {err_list}");

            let err_create = s.execute("sim.study.create", &json!({"name": "New", "body": "Bar"})).unwrap_err().to_string();
            assert!(err_create.contains(&bad_version.to_string()), "create v{bad_version}: {err_create}");

            let err_solve = s.execute("sim.solve", &json!({"study_id": "any", "wait": true})).unwrap_err().to_string();
            assert!(err_solve.contains(&bad_version.to_string()), "solve v{bad_version}: {err_solve}");

            assert_eq!(s.doc.metadata.get(FEA_METADATA_KEY), Some(&raw), "refused commands must never alter stored v{bad_version} metadata");
        }
    }

    #[test]
    fn a1_collapse_to_single_body_preserves_retained_material_shell_mesh_and_faces() {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 100, "width": 20, "height": 10, "corner": [0, 0, 0], "body_name": "PlateA"})).unwrap();
        s.execute("solid.box", &json!({"length": 100, "width": 20, "height": 10, "corner": [100, 0, 0], "body_name": "PlateB"})).unwrap();

        let al6061 = json!({
            "name": "Aluminum 6061",
            "young_pa": 70e9,
            "poisson": 0.33,
            "density_kg_m3": 2700.0,
            "yield_pa": 95e6
        });
        let shell_a = json!({"thickness_m": 0.001, "offset": 0.5, "face_names": ["F1:+z"]});
        let mesh_a = json!({"target_size_m": 0.005, "quadratic": true, "max_tets": 15000});

        // Reference hand-built single-body 1 mm Al 6061 shell study.
        s.execute(
            "sim.study.create",
            &json!({
                "id": "ref_single",
                "name": "Ref",
                "body": "PlateA",
                "material": al6061,
                "use_cad_material": false,
                "shell": shell_a,
                "mesh": {
                    "target_size_m": 0.005,
                    "quadratic": true,
                    "max_tets": 15000,
                    "local_sizes": [{"name": "RootRef", "face_names": ["F1:-x"], "target_size_m": 0.002}]
                },
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, -1.0]}]
            }),
        )
        .unwrap();

        let body_a = json!({
            "key": {"definition": "PlateA"},
            "label": "PlateA",
            "use_cad_material": false,
            "material": al6061,
            "shell": shell_a,
            "mesh": mesh_a
        });
        let body_b = json!({"key": {"definition": "PlateB"}, "label": "PlateB", "use_cad_material": true});

        // Case 3A: 2-body assembly collapsed to single-body via `bodies: []`.
        s.execute(
            "sim.study.create",
            &json!({
                "id": "asm2",
                "name": "Ref",
                "bodies": [body_a, body_b],
                "mesh": {
                    "local_sizes": [
                        {"name": "RootRef", "face_refs": [{"body": 0, "face": "F1:-x"}], "target_size_m": 0.002},
                        {"name": "OtherRef", "face_refs": [{"body": 1, "face": "F2:+x"}], "target_size_m": 0.003}
                    ]
                },
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_refs": [{"body": 0, "face": "F1:+x"}], "force_n": [0.0, 0.0, -1.0]}],
                "ties": [{"name": "Join", "main": [{"body": 0, "face": "F1:+x"}], "secondary": [{"body": 1, "face": "F2:-x"}]}]
            }),
        )
        .unwrap();

        // Case 3B: 1-element `bodies` array collapsed to single-body via `bodies: []`.
        s.execute(
            "sim.study.create",
            &json!({
                "id": "asm1",
                "name": "Ref",
                "bodies": [body_a],
                "mesh": {
                    "local_sizes": [{"name": "RootRef", "face_refs": [{"body": 0, "face": "F1:-x"}], "target_size_m": 0.002}]
                },
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_refs": [{"body": 0, "face": "F1:+x"}], "force_n": [0.0, 0.0, -1.0]}]
            }),
        )
        .unwrap();

        let upd2 = s.execute("sim.study.update", &json!({"id": "asm2", "bodies": []})).unwrap();
        let w2 = upd2["param_warnings"][0].as_str().unwrap_or_default();
        assert!(w2.contains("tie `Join`") && w2.contains("refinement `OtherRef`"), "{upd2}");
        s.execute("sim.study.update", &json!({"id": "asm1", "bodies": []})).unwrap();

        let all = studies(&s);
        let ref_st = all.iter().find(|st| st.id == "ref_single").unwrap();
        let st2 = all.iter().find(|st| st.id == "asm2").unwrap();
        let st1 = all.iter().find(|st| st.id == "asm1").unwrap();

        let doc_json = s.doc.to_json();
        let tol = default_exchange_tolerance();
        let keys_of = |st: &FeaStudy| match check_study_status(&doc_json, st, tol, Some(NO_WORKER), None) {
            CheckOutcome::Stale { keys } => keys,
            other => panic!("expected stale for `{}`: {}", st.id, check_label(&other)),
        };
        let ref_keys = keys_of(ref_st);

        for collapsed in [st2, st1] {
            assert!(!collapsed.is_multibody());
            assert_eq!(collapsed.body, ref_st.body);
            assert_eq!(collapsed.material, ref_st.material);
            assert_eq!(collapsed.use_cad_material, ref_st.use_cad_material);
            assert_eq!(collapsed.shell, ref_st.shell);
            assert_eq!(collapsed.mesh, ref_st.mesh);
            assert_eq!(collapsed.constraints, ref_st.constraints);
            assert_eq!(collapsed.loads, ref_st.loads);
            assert!(collapsed.constraints[0].face_refs().is_empty());
            assert!(collapsed.loads[0].face_refs().is_empty());
            assert!(collapsed.mesh.local_sizes[0].face_refs.is_empty());
            assert_eq!(keys_of(collapsed), ref_keys, "`{}` must hash identically to hand-built single-body", collapsed.id);
        }

        // Explicit replacement parameters in the same collapse update apply LAST.
        s.execute("edit.undo", &json!({})).unwrap(); // restore asm1 before collapse
        let brass = json!({"name": "Brass", "young_pa": 100e9, "poisson": 0.34, "density_kg_m3": 8500.0});
        s.execute(
            "sim.study.update",
            &json!({"id": "asm1", "bodies": [], "material": brass, "clear_shell": true, "mesh": {"target_size_m": 0.008, "max_tets": 9000}}),
        )
        .unwrap();
        let replaced = studies(&s).into_iter().find(|st| st.id == "asm1").unwrap();
        assert_eq!(replaced.material.name, "Brass");
        assert!(replaced.shell.is_none());
        assert_eq!((replaced.mesh.target_size_m, replaced.mesh.max_tets), (Some(0.008), 9000));
    }

    #[test]
    fn a2_empty_bodies_update_on_single_body_preserves_missing_placement_binding() {
        let (mut s, first, second) = two_instance_session();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        // Create a single-body study bound to occurrence 1 ("Block").
        s.execute(
            "sim.study.create",
            &json!({
                "id": "one",
                "name": "One",
                "body": "Block",
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F3:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Force", "face_names": ["F3:+x"], "force_n": [0.0, 0.0, 1.0]}]
            }),
        )
        .unwrap();
        let study = |s: &Session| studies(s).into_iter().find(|st| st.id == "one").unwrap();
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&study(&s)), Some(&k1));

        // Delete occurrence 1: occurrence 2 inherits world name "Block".
        s.execute("selection.delete", &json!({"occurrences": [first]})).unwrap();
        assert_eq!(live(&s).iter().map(|e| e.world_name.as_str()).collect::<Vec<_>>(), vec!["Block"]);

        // 1a control: missing placement is refused.
        assert!(matches!(study_world_names(&s.doc.to_json(), &study(&s)), Err(BodyLoadFailure::PlacementGone(_))));
        let err = s.execute("sim.solve", &json!({"study_id": "one", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("no longer exists") && err.contains(&format!("instance path {first}")), "{err}");

        // 1b control: name-only update preserves the missing placement and stays refused.
        s.execute("sim.study.update", &json!({"id": "one", "name": "One renamed"})).unwrap();
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&study(&s)), Some(&k1));
        assert!(matches!(study_world_names(&s.doc.to_json(), &study(&s)), Err(BodyLoadFailure::PlacementGone(_))));

        // 1c control (A2 regression): empty `bodies: []` update on an already single-body study
        // MUST preserve the existing placement binding and MUST STILL refuse solving the survivor.
        s.execute("sim.study.update", &json!({"id": "one", "bodies": []})).unwrap();
        assert_eq!(
            assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&study(&s)),
            Some(&k1),
            "empty `bodies: []` on an already single-body study must keep its placement key"
        );
        assert!(matches!(study_world_names(&s.doc.to_json(), &study(&s)), Err(BodyLoadFailure::PlacementGone(_))));
        let err = s.execute("sim.solve", &json!({"study_id": "one", "worker_bin": NO_WORKER})).unwrap_err().to_string();
        assert!(err.contains("no longer exists") && err.contains(&format!("instance path {first}")), "{err}");

        // 1d control: explicit body selection rebinds to the surviving placement and resolves cleanly.
        s.execute("sim.study.update", &json!({"id": "one", "body": "Block"})).unwrap();
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&study(&s)), Some(&k2));
        assert!(matches!(study_world_names(&s.doc.to_json(), &study(&s)), Ok(names) if names == ["Block"]));
    }

    #[test]
    fn a3_curved_mesh_tolerance_recovers_across_restarts_and_shared_study_ids() {
        let make_shaft = |radius_mm: f64, study_ids: &[&str]| -> (String, Vec<FeaStudy>) {
            let mut s = solidcraft_engine_app::session();
            s.param_check = ParamCheck::Strict;
            s.execute("sketch.create", &json!({"plane": "XY", "name": "Base"})).unwrap();
            s.execute("sketch.circle.center", &json!({"center": [0, 0], "radius": radius_mm})).unwrap();
            s.execute("sketch.finish", &json!({})).unwrap();
            s.execute("solid.extrude", &json!({"distance": 30, "body_name": "Shaft"})).unwrap();
            for id in study_ids {
                s.execute(
                    "sim.study.create",
                    &json!({
                        "id": id,
                        "name": id,
                        "body": "Shaft",
                        "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                        "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 15000}
                    }),
                )
                .unwrap();
            }
            (s.doc.to_json(), studies(&s))
        };

        let hash_at = |doc_json: &str, study: &FeaStudy, tol: Tolerance| -> String {
            let Ok(bodies) = load_study_bodies(doc_json, study, tol) else { panic!("curved shaft loads") };
            bodies_staleness(&bodies, study, "p4:test").solve_hash
        };

        let (d1_json, d1_studies) = make_shaft(10.0, &["shaft_a", "shaft_b", "shaft"]);
        let (d2_json, d2_studies) = make_shaft(14.0, &["shaft"]);
        let shaft_a = &d1_studies[0];
        let shaft_b = &d1_studies[1];
        let d1_shaft = &d1_studies[2];
        let d2_shaft = &d2_studies[0];

        let h_d1_01 = hash_at(&d1_json, shaft_a, Tolerance::Relative(0.01));
        let h_d1_002 = hash_at(&d1_json, shaft_a, Tolerance::Relative(0.002));
        let h_d2_002 = hash_at(&d2_json, d2_shaft, Tolerance::Relative(0.002));
        let h_d2_02 = hash_at(&d2_json, d2_shaft, Tolerance::Relative(0.02));
        assert_ne!(h_d1_01, h_d1_002, "curved shaft hash must depend on chord tolerance");
        assert_eq!(h_d1_01, hash_at(&d1_json, shaft_b, Tolerance::Relative(0.01)), "shaft_a and shaft_b share one solve hash");
        assert_ne!(h_d1_01, h_d2_002);
        assert_ne!(h_d1_01, h_d2_02);

        // exp1_cross_study: shaft_a solved at 0.01 -> shaft_b cache-hits same hash -> after restart
        // exporting shaft_a unqualified recovers 0.01 (never re-solving at 0.002).
        let cache1 = temp_cache("a3-exp1");
        solve_tolerances::record(Some(&cache1), "shaft_a", &h_d1_01, Tolerance::Relative(0.01));
        solve_tolerances::record(Some(&cache1), "shaft_b", &h_d1_01, Tolerance::Relative(0.01));
        let (picked_hash, picked_tol) = select_recorded_tolerance(
            "shaft_a",
            default_exchange_tolerance(),
            Some(&cache1),
            |tol| {
                let h = hash_at(&d1_json, shaft_a, tol);
                Ok::<_, String>((h.clone(), h))
            },
            |h| h == h_d1_01,
        )
        .unwrap();
        assert_eq!((picked_hash, picked_tol), (h_d1_01.clone(), Tolerance::Relative(0.01)));
        let _ = std::fs::remove_dir_all(&cache1);

        // exp2a_same_id_default_tol: D1 "shaft" solved at 0.01, then D2 "shaft" solved at default
        // 0.002 -> after restart D1 recovers 0.01 and D2 recovers 0.002.
        let cache2a = temp_cache("a3-exp2a");
        solve_tolerances::record(Some(&cache2a), "shaft", &h_d1_01, Tolerance::Relative(0.01));
        solve_tolerances::record(Some(&cache2a), "shaft", &h_d2_002, Tolerance::Relative(0.002));
        let cached_2a = [h_d1_01.as_str(), h_d2_002.as_str()];
        let (d1_pick, d1_tol) = select_recorded_tolerance(
            "shaft",
            default_exchange_tolerance(),
            Some(&cache2a),
            |tol| {
                let h = hash_at(&d1_json, d1_shaft, tol);
                Ok::<_, String>((h.clone(), h))
            },
            |h| cached_2a.contains(&h),
        )
        .unwrap();
        assert_eq!((d1_pick, d1_tol), (h_d1_01.clone(), Tolerance::Relative(0.01)));
        let (d2_pick, d2_tol) = select_recorded_tolerance(
            "shaft",
            default_exchange_tolerance(),
            Some(&cache2a),
            |tol| {
                let h = hash_at(&d2_json, d2_shaft, tol);
                Ok::<_, String>((h.clone(), h))
            },
            |h| cached_2a.contains(&h),
        )
        .unwrap();
        assert_eq!((d2_pick, d2_tol), (h_d2_002.clone(), Tolerance::Relative(0.002)));
        let _ = std::fs::remove_dir_all(&cache2a);

        // exp2b_same_id_nondefault_002: D1 "shaft" solved at 0.01, then D2 "shaft" solved at 0.02
        // -> after restart D1 recovers 0.01 and D2 recovers 0.02.
        let cache2b = temp_cache("a3-exp2b");
        solve_tolerances::record(Some(&cache2b), "shaft", &h_d1_01, Tolerance::Relative(0.01));
        solve_tolerances::record(Some(&cache2b), "shaft", &h_d2_02, Tolerance::Relative(0.02));
        let cached_2b = [h_d1_01.as_str(), h_d2_02.as_str()];
        let (d1_pick, d1_tol) = select_recorded_tolerance(
            "shaft",
            default_exchange_tolerance(),
            Some(&cache2b),
            |tol| {
                let h = hash_at(&d1_json, d1_shaft, tol);
                Ok::<_, String>((h.clone(), h))
            },
            |h| cached_2b.contains(&h),
        )
        .unwrap();
        assert_eq!((d1_pick, d1_tol), (h_d1_01.clone(), Tolerance::Relative(0.01)));
        let (d2_pick, d2_tol) = select_recorded_tolerance(
            "shaft",
            default_exchange_tolerance(),
            Some(&cache2b),
            |tol| {
                let h = hash_at(&d2_json, d2_shaft, tol);
                Ok::<_, String>((h.clone(), h))
            },
            |h| cached_2b.contains(&h),
        )
        .unwrap();
        assert_eq!((d2_pick, d2_tol), (h_d2_02.clone(), Tolerance::Relative(0.02)));

        // When no cached result exists anywhere, falls back cleanly to default tolerance 0.002.
        let (miss_pick, miss_tol) = select_recorded_tolerance(
            "shaft",
            default_exchange_tolerance(),
            Some(&cache2b),
            |tol| {
                let h = hash_at(&d1_json, d1_shaft, tol);
                Ok::<_, String>((h.clone(), h))
            },
            |_| false,
        )
        .unwrap();
        assert_eq!((miss_pick, miss_tol), (h_d1_002, default_exchange_tolerance()));
        let _ = std::fs::remove_dir_all(&cache2b);
    }

    #[test]
    fn a4_removing_part_of_shared_load_warns_with_removed_faces_and_remaining_force() {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "BarA"})).unwrap();
        s.execute("solid.box", &json!({"length": 100, "width": 10, "height": 10, "corner": [0, 40, 0], "body_name": "BarB"})).unwrap();

        let body_a = json!({"key": {"definition": "BarA"}, "label": "BarA", "use_cad_material": false});
        let body_b = json!({"key": {"definition": "BarB"}, "label": "BarB", "use_cad_material": false});
        let shared_loads = json!([{
            "kind": "force_on_faces",
            "name": "SharedForce",
            "face_refs": [{"body": 0, "face": "F1:+x"}, {"body": 1, "face": "F2:+x"}],
            "force_n": [0.0, 0.0, 100.0]
        }]);
        let clamps = json!([
            {"kind": "fixed", "name": "ClampA", "face_refs": [{"body": 0, "face": "F1:-x"}]},
            {"kind": "fixed", "name": "ClampB", "face_refs": [{"body": 1, "face": "F2:-x"}]}
        ]);
        s.execute(
            "sim.study.create",
            &json!({"id": "shared", "name": "Shared", "bodies": [body_a, body_b], "constraints": clamps, "loads": shared_loads}),
        )
        .unwrap();
        let initial = studies(&s).into_iter().find(|st| st.id == "shared").unwrap();

        // Check `without_body_report` notice carries both dropped support and trimmed load details.
        let report_b = assembly::without_body_report(&initial, 1);
        assert_eq!(report_b.trimmed_loads.len(), 1);
        let notice = report_b.notice("BarB").unwrap();
        assert!(
            notice.contains("support `ClampB`") && notice.contains("SharedForce") && notice.contains("BarB :: F2:+x") && notice.contains("100 N"),
            "{notice}"
        );

        // 2a: remove BarB -> SharedForce keeps 100 N on BarA and emits explicit warning.
        let res_2a = s.execute("sim.study.update", &json!({"id": "shared", "bodies": [body_a]})).unwrap();
        let warnings_2a: Vec<&str> = res_2a["param_warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(warnings_2a.iter().any(|w| w.contains("support `ClampB`")), "{warnings_2a:?}");
        assert!(
            warnings_2a
                .iter()
                .any(|w| w.contains("SharedForce") && w.contains("BarB :: F2:+x") && w.contains("(0, 0, 100) N") && w.contains("BarA :: F1:+x")),
            "{warnings_2a:?}"
        );
        let after_2a = studies(&s).into_iter().find(|st| st.id == "shared").unwrap();
        assert_eq!(after_2a.loads.len(), 1);
        assert_eq!(after_2a.loads[0].resolved_face_refs(), vec![WireFaceRef { body: 0, face: "F1:+x".into() }]);
        s.execute("edit.undo", &json!({})).unwrap();

        // 2b: remove BarA -> SharedForce keeps 100 N on BarB and emits explicit warning.
        let res_2b = s.execute("sim.study.update", &json!({"id": "shared", "bodies": [body_b]})).unwrap();
        let warnings_2b: Vec<&str> = res_2b["param_warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(warnings_2b.iter().any(|w| w.contains("support `ClampA`")), "{warnings_2b:?}");
        assert!(
            warnings_2b
                .iter()
                .any(|w| w.contains("SharedForce") && w.contains("BarA :: F1:+x") && w.contains("(0, 0, 100) N") && w.contains("BarB :: F2:+x")),
            "{warnings_2b:?}"
        );
        let after_2b = studies(&s).into_iter().find(|st| st.id == "shared").unwrap();
        assert_eq!(after_2b.body, "BarB");
        assert_eq!(after_2b.loads[0].resolved_face_refs(), vec![WireFaceRef { body: 0, face: "F2:+x".into() }]);
        s.execute("edit.undo", &json!({})).unwrap();

        // 2c: collapse via `bodies: []` -> SharedForce keeps 100 N on normalized F1:+x and warns.
        // The surviving face is body-qualified with the retained body's name, as in 2a.
        let collapse_report = assembly::with_bodies_report(&initial, Vec::new());
        assert_eq!(collapse_report.trimmed_loads.len(), 1);
        assert_eq!(collapse_report.trimmed_loads[0].surviving_faces, ["BarA :: F1:+x".to_owned()]);
        let res_2c = s.execute("sim.study.update", &json!({"id": "shared", "bodies": []})).unwrap();
        let warnings_2c: Vec<&str> = res_2c["param_warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(warnings_2c.iter().any(|w| w.contains("support `ClampB`")), "{warnings_2c:?}");
        assert!(
            warnings_2c
                .iter()
                .any(|w| w.contains("SharedForce") && w.contains("BarB :: F2:+x") && w.contains("(0, 0, 100) N") && w.contains("BarA :: F1:+x")),
            "{warnings_2c:?}"
        );
        assert!(warnings_2c.iter().all(|w| !w.contains("acts solely on surviving face(s) F1:+x")), "{warnings_2c:?}");
        let after_2c = studies(&s).into_iter().find(|st| st.id == "shared").unwrap();
        assert!(!after_2c.is_multibody());
        assert_eq!(after_2c.loads[0].face_names(), &["F1:+x".to_owned()]);
        assert!(after_2c.loads[0].face_refs().is_empty());

        // 2d control: separate 50 N forces on BarA and BarB -> removing BarB drops ForceB with
        // no trimmed-load warning and leaves ForceA at 50 N.
        let sep_loads = json!([
            {"kind": "force_on_faces", "name": "ForceA", "face_refs": [{"body": 0, "face": "F1:+x"}], "force_n": [0.0, 0.0, 50.0]},
            {"kind": "force_on_faces", "name": "ForceB", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [0.0, 0.0, 50.0]}
        ]);
        s.execute(
            "sim.study.create",
            &json!({"id": "sep", "name": "Separate", "bodies": [body_a, body_b], "constraints": clamps, "loads": sep_loads}),
        )
        .unwrap();
        let res_2d = s.execute("sim.study.update", &json!({"id": "sep", "bodies": [body_a]})).unwrap();
        let warnings_2d: Vec<&str> = res_2d["param_warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(warnings_2d.len(), 1, "no trimmed-load warning when loads are separate: {warnings_2d:?}");
        assert!(warnings_2d[0].contains("support `ClampB`") && warnings_2d[0].contains("load `ForceB`"), "{warnings_2d:?}");
    }

    /// A4: a support, temperature or local mesh refinement spanning faces of two bodies keeps the
    /// surviving faces when either body leaves (or the study collapses to one body) and is
    /// reported with the faces it lost and the faces it now holds, body-qualified; one on the
    /// removed body only is still reported as removed, and one on the kept body only is untouched.
    #[test]
    fn a4_removing_part_of_shared_support_or_refinement_warns_with_removed_and_surviving_faces() {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 100, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "BarA"})).unwrap();
        s.execute("solid.box", &json!({"length": 100, "width": 10, "height": 10, "corner": [0, 40, 0], "body_name": "BarB"})).unwrap();
        let body_a = json!({"key": {"definition": "BarA"}, "label": "BarA", "use_cad_material": false});
        let body_b = json!({"key": {"definition": "BarB"}, "label": "BarB", "use_cad_material": false});
        let constraints = json!([
            {"kind": "fixed", "name": "Fixed", "face_refs": [{"body": 0, "face": "F1:-x"}, {"body": 1, "face": "F2:-x"}]},
            {"kind": "fixed", "name": "ClampA", "face_refs": [{"body": 0, "face": "F1:-y"}]},
            {"kind": "fixed", "name": "ClampB", "face_refs": [{"body": 1, "face": "F2:-y"}]}
        ]);
        let loads = json!([
            {"kind": "force_on_faces", "name": "ForceA", "face_refs": [{"body": 0, "face": "F1:+x"}], "force_n": [0.0, 0.0, 50.0]},
            {"kind": "force_on_faces", "name": "ForceB", "face_refs": [{"body": 1, "face": "F2:+x"}], "force_n": [0.0, 0.0, 50.0]}
        ]);
        let mesh = json!({"local_sizes": [
            {"name": "Fine", "face_refs": [{"body": 0, "face": "F1:+x"}, {"body": 1, "face": "F2:+x"}], "target_size_m": 0.002},
            {"name": "FineB", "face_refs": [{"body": 1, "face": "F2:+z"}], "target_size_m": 0.002}
        ]});
        s.execute(
            "sim.study.create",
            &json!({"id": "shared", "name": "Shared", "bodies": [body_a, body_b], "constraints": constraints, "loads": loads, "mesh": mesh}),
        )
        .unwrap();
        let mut initial = studies(&s).into_iter().find(|st| st.id == "shared").unwrap();
        // A prescribed temperature on both bodies (checked on the study itself: a static study's
        // commands would refuse it, the body removal does not care).
        initial.constraints.push(
            serde_json::from_value(json!({"kind": "temperature", "name": "Hot",
                "face_refs": [{"body": 0, "face": "F1:+z"}, {"body": 1, "face": "F2:+z"}], "temperature_c": 80.0}))
            .unwrap(),
        );
        let warnings = |report: &assembly::BodyRemovalReport| report.trimmed_items.iter().map(assembly::TrimmedItem::warning).collect::<Vec<_>>();
        let faces_of = |study: &FeaStudy, name: &str| -> Vec<WireFaceRef> {
            let c = study.constraints.iter().find(|c| c.name() == name).unwrap();
            c.resolved_face_refs()
        };

        // Remove BarB: each shared item keeps BarA's face and says which face went.
        let report = assembly::without_body_report(&initial, 1);
        assert_eq!(
            warnings(&report),
            [
                "support `Fixed` lost face(s) BarB :: F2:-x when bodies left the study; it now holds only BarA :: F1:-x",
                "temperature `Hot` lost face(s) BarB :: F2:+z when bodies left the study; it now sets the temperature only on BarA :: F1:+z",
                "refinement `Fine` lost face(s) BarB :: F2:+x when bodies left the study; it now refines only BarA :: F1:+x",
            ]
        );
        assert!(
            report.dropped.contains(&"support `ClampB`".to_owned()) && report.dropped.contains(&"refinement `FineB`".to_owned()),
            "{:?}",
            report.dropped
        );
        assert!(report.trimmed_items.iter().all(|t| t.name != "ClampA" && t.name != "ClampB" && t.name != "FineB"), "{:?}", report.trimmed_items);
        assert_eq!(faces_of(&report.study, "Fixed"), [WireFaceRef { body: 0, face: "F1:-x".into() }]);
        let fine = report.study.mesh.local_sizes.iter().find(|l| l.name == "Fine").unwrap();
        assert_eq!(fine.resolved_face_refs(), [WireFaceRef { body: 0, face: "F1:+x".into() }]);
        let notice = report.notice("BarB").unwrap();
        assert!(notice.contains("support `Fixed` lost face(s) BarB :: F2:-x") && notice.contains("refinement `Fine` lost face(s)"), "{notice}");

        // Remove BarA: the shared items keep BarB's face, BarB now being the first body.
        let report = assembly::without_body_report(&initial, 0);
        assert_eq!(
            warnings(&report),
            [
                "support `Fixed` lost face(s) BarA :: F1:-x when bodies left the study; it now holds only BarB :: F2:-x",
                "temperature `Hot` lost face(s) BarA :: F1:+z when bodies left the study; it now sets the temperature only on BarB :: F2:+z",
                "refinement `Fine` lost face(s) BarA :: F1:+x when bodies left the study; it now refines only BarB :: F2:+x",
            ]
        );
        assert!(report.dropped.contains(&"support `ClampA`".to_owned()), "{:?}", report.dropped);
        assert!(!report.dropped.iter().any(|d| d.contains("FineB")), "{:?}", report.dropped);
        assert_eq!(faces_of(&report.study, "Fixed"), [WireFaceRef { body: 0, face: "F2:-x".into() }]);

        // Collapse to single body (`bodies: []`): the surviving faces are named with the kept body.
        let report = assembly::with_bodies_report(&initial, Vec::new());
        assert_eq!(
            warnings(&report),
            [
                "support `Fixed` lost face(s) BarB :: F2:-x when bodies left the study; it now holds only BarA :: F1:-x",
                "temperature `Hot` lost face(s) BarB :: F2:+z when bodies left the study; it now sets the temperature only on BarA :: F1:+z",
                "refinement `Fine` lost face(s) BarB :: F2:+x when bodies left the study; it now refines only BarA :: F1:+x",
            ]
        );
        let fixed = report.study.constraints.iter().find(|c| c.name() == "Fixed").unwrap();
        assert_eq!((fixed.face_names(), fixed.face_refs()), (&["F1:-x".to_owned()][..], &[][..]));

        // Keeping both bodies trims nothing.
        assert!(assembly::with_bodies_report(&initial, initial.bodies.clone()).trimmed_items.is_empty());

        // `sim.study.update` reports the trimmed support and refinement unless it replaces them.
        let reply = s.execute("sim.study.update", &json!({"id": "shared", "bodies": [body_a]})).unwrap();
        let said = reply["param_warnings"].as_array().cloned().unwrap_or_default();
        let said: Vec<&str> = said.iter().filter_map(Value::as_str).collect();
        assert!(said.iter().any(|w| w.starts_with("support `Fixed` lost face(s) BarB :: F2:-x")), "{said:?}");
        assert!(said.iter().any(|w| w.starts_with("refinement `Fine` lost face(s) BarB :: F2:+x")), "{said:?}");
        s.execute("sim.study.update", &json!({"id": "shared", "bodies": [body_a, body_b]})).unwrap();
        let reply = s
            .execute(
                "sim.study.update",
                &json!({"id": "shared", "bodies": [body_a], "constraints": [{"kind": "fixed", "name": "Fixed", "face_refs": [{"body": 0, "face": "F1:-x"}]}]}),
            )
            .unwrap();
        let said = reply["param_warnings"].as_array().cloned().unwrap_or_default();
        assert!(!said.iter().filter_map(Value::as_str).any(|w| w.starts_with("support")), "replaced supports are not reported: {said:?}");
    }

    #[test]
    fn vtu_export_solver_work_tells_a_volume_rerun_from_a_cache_miss() {
        // (solve_cached, volume_cached, cfd, volume_export) -> (fresh_solve, volume_rerun)
        let cases = [
            ((false, false, false, false), (true, false)),
            ((true, false, false, false), (false, false)),
            ((false, false, false, true), (true, false)),
            // A solid whose solve is cached but whose volume mesh is not: solved again for the mesh only.
            ((true, false, false, true), (false, true)),
            ((true, true, false, true), (false, false)),
            ((false, true, false, true), (false, false)),
            ((true, false, true, true), (false, false)),
            ((false, false, true, true), (true, false)),
        ];
        for ((solve, volume, cfd, export), expected) in cases {
            assert_eq!(
                vtu_export_solver_work(solve, volume, cfd, export),
                expected,
                "solve cached {solve}, volume cached {volume}, cfd {cfd}, volume export {export}"
            );
        }
    }

    #[test]
    fn volume_rerun_notice_names_the_cached_solve_and_is_not_a_cache_miss() {
        let text = volume_rerun_warning("beam", "abc123");
        assert!(text.contains("re-run") && text.contains("`abc123`") && text.contains("cached solve"), "{text}");
        assert!(!text.contains("no cached result matched") && !text.contains("fresh solve"), "{text}");
    }

    /// A stand-in `fea-worker` whose `version` output is `reply`, ready to run. Retries past the
    /// brief ETXTBSY a concurrently forking test thread can cause while the script is written.
    #[cfg(unix)]
    fn fake_worker_reply(tag: &str, reply: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("fx-engine-fea-ping-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fea-worker");
        std::fs::write(&path, format!("#!/bin/sh\necho '{reply}'\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        for _ in 0..200 {
            match std::process::Command::new(&path).arg("version").status() {
                Err(e) if e.raw_os_error() == Some(26) => std::thread::sleep(std::time::Duration::from_millis(10)),
                _ => break,
            }
        }
        path.to_string_lossy().into_owned()
    }

    #[cfg(unix)]
    #[test]
    fn ping_gives_the_same_reason_solve_refuses_an_incompatible_worker() {
        let mut s = bar_session();
        let info = |caps: &[&str]| {
            json!({
                "protocol_version": PROTOCOL_VERSION,
                "worker_version": "0.1.0",
                "worker_git_rev": "47ed7b89",
                "fieldcraft_rev": "cd61ee70",
                "capabilities": caps,
            })
            .to_string()
        };

        // Protocol 3 fails the handshake: unavailable, with the handshake error as the reason.
        let proto3 = r#"{"protocol_version":3,"worker_version":"0.1.0","worker_git_rev":"47ed7b89","fieldcraft_rev":"cd61ee70"}"#;
        let ping = s.execute("sim.ping", &json!({"worker_bin": fake_worker_reply("proto3", proto3)})).unwrap();
        assert_eq!(ping["worker_available"], false, "{ping}");
        let reason = ping["worker_unavailable_reason"].as_str().unwrap();
        assert!(reason.contains("protocol_version 3") && reason.contains(&format!("expected {PROTOCOL_VERSION}")), "{ping}");

        // Protocol 4 without `cfd_body_ports`: still available, but the missing capability is named.
        let without_ports: Vec<&str> = fx_fea_types::WORKER_CAPABILITIES.iter().copied().filter(|c| *c != "cfd_body_ports").collect();
        let ping = s.execute("sim.ping", &json!({"worker_bin": fake_worker_reply("no-ports", &info(&without_ports))})).unwrap();
        assert_eq!(ping["worker_available"], true, "{ping}");
        let reason = ping["worker_unavailable_reason"].as_str().unwrap();
        assert!(reason.contains("missing required solver capability: cfd_body_ports"), "{ping}");

        // A compatible worker reports no reason at all.
        let ping = s.execute("sim.ping", &json!({"worker_bin": fake_worker_reply("compatible", &info(fx_fea_types::WORKER_CAPABILITIES))})).unwrap();
        assert_eq!(ping["worker_available"], true, "{ping}");
        assert!(ping.get("worker_unavailable_reason").is_none(), "{ping}");
    }

    #[test]
    fn b2_bolt_preload_rejects_ambiguous_and_thermal_names_regardless_of_order() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(BASE_BC).unwrap();
        let mech = |name: &str, f: [f64; 3]| json!({"kind": "force_on_faces", "name": name, "face_names": ["F1:+x"], "force_n": f});
        let heat = |name: &str| json!({"kind": "heat_flux", "name": name, "face_names": ["F1:+x"], "flux_w_m2": 1000.0});
        let nl = |preloads: Value| json!({"kind": "nonlinear_static", "initial_increment": 0.5, "max_increments": 20, "preload_loads": preloads});

        // 3a: distinct names, one mechanical preload -> accepted.
        s.execute(
            "sim.study.create",
            &json!({"id": "p3a", "name": "3A", "body": "Bar", "constraints": bc, "loads": [mech("Bolt", [100.0, 0.0, 0.0]), mech("Service", [0.0, 0.0, 50.0])], "analysis": nl(json!(["Bolt"]))}),
        )
        .unwrap();
        let st_3a = studies(&s).into_iter().find(|st| st.id == "p3a").unwrap();
        assert!(check_analysis_ready(&st_3a, &st_3a.material).is_ok());

        // 3b: distinct names, both explicitly preloaded -> accepted.
        s.execute("sim.study.update", &json!({"id": "p3a", "analysis": nl(json!(["Bolt", "Service"]))})).unwrap();
        let st_3b = studies(&s).into_iter().find(|st| st.id == "p3a").unwrap();
        assert!(check_analysis_ready(&st_3b, &st_3b.material).is_ok());

        // 3c: duplicate mechanical load names ("Bolt" + "Bolt") -> refused at create, update, and check_analysis_ready.
        let dup_mech = json!([mech("Bolt", [100.0, 0.0, 0.0]), mech("Bolt", [0.0, 0.0, 50.0])]);
        let err = s
            .execute(
                "sim.study.create",
                &json!({"id": "p3c", "name": "3C", "body": "Bar", "constraints": bc, "loads": dup_mech, "analysis": nl(json!(["Bolt"]))}),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches 2 loads") && err.contains("unique"), "{err}");

        // 3d: mechanical "Bolt" THEN thermal "Bolt" -> refused regardless of row order.
        let mech_then_heat = json!([mech("Bolt", [100.0, 0.0, 0.0]), mech("Service", [0.0, 0.0, 50.0]), heat("Bolt")]);
        let err = s
            .execute(
                "sim.study.create",
                &json!({"id": "p3d", "name": "3D", "body": "Bar", "constraints": bc, "loads": mech_then_heat, "analysis": nl(json!(["Bolt"]))}),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches 2 loads"), "{err}");

        // 3e: thermal "Bolt" THEN mechanical "Bolt" -> refused with the same ambiguity guard.
        let heat_then_mech = json!([heat("Bolt"), mech("Bolt", [100.0, 0.0, 0.0]), mech("Service", [0.0, 0.0, 50.0])]);
        let err = s
            .execute(
                "sim.study.create",
                &json!({"id": "p3e", "name": "3E", "body": "Bar", "constraints": bc, "loads": heat_then_mech, "analysis": nl(json!(["Bolt"]))}),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches 2 loads"), "{err}");

        // Unique thermal load selected as preload -> refused.
        let err = s
            .execute("sim.study.create", &json!({"id": "p_heat", "name": "Heat", "body": "Bar", "constraints": bc, "loads": [heat("Heater")], "analysis": nl(json!(["Heater"]))}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("thermal load"), "{err}");

        // Editing loads of a valid preloaded study to introduce a duplicate name is refused.
        let err = s.execute("sim.study.update", &json!({"id": "p3a", "loads": dup_mech})).unwrap_err().to_string();
        assert!(err.contains("matches 2 loads"), "{err}");

        // Legacy saved study bypassing create/update is still refused by `check_analysis_ready` / `prepare_study`.
        let mut legacy = st_3a;
        legacy.loads.push(WireLoad::HeatFlux { name: "Bolt".into(), face_names: vec!["F1:+x".into()], face_refs: Vec::new(), flux_w_m2: 1000.0 });
        let fail = check_analysis_ready(&legacy, &legacy.material).unwrap_err();
        assert_eq!(fail.wire_error.as_deref().map(|e| e.code), Some(WireErrorCode::InvalidInput));
        assert!(fail.message.contains("matches 2 loads"), "{}", fail.message);
    }

    #[test]
    fn h2_h5_report_contract_and_drop_velocity_mode() {
        let mut s = bar_session();
        let bc: Value = serde_json::from_str(BASE_BC).unwrap();
        s.execute(
            "sim.study.create",
            &json!({
                "id": "bar1",
                "name": "Bar 1",
                "body": "Bar",
                "mesh": {
                    "target_size_m": 0.005,
                    "quadratic": true,
                    "max_tets": 15000,
                    "local_sizes": [{"name": "ClampRef", "face_names": ["F1:-x"], "target_size_m": 0.003}]
                },
                "constraints": bc,
                "loads": [{"kind": "force_on_faces", "name": "Pull", "face_names": ["F1:+x"], "force_n": [1000.0, 0.0, 0.0]}]
            }),
        )
        .unwrap();

        // H2: `solve_hash` + `include_convergence: true` is refused before any worker runs.
        let err = s
            .execute(
                "sim.report.html",
                &json!({
                    "study_id": "bar1",
                    "solve_hash": "e221c5c8bafe4ece597e95c26f001f0cf1e95bb21e9d830f4c7ba1130472a817",
                    "include_convergence": true,
                    "worker_bin": NO_WORKER
                }),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("solve_hash") && err.contains("include_convergence") && err.contains("Fine"), "{err}");

        // H2 round-trip: `resolve_pinned_study` matches both the base study AND the Fine
        // convergence level (with scaled 3.25 mm mesh and scaled 1.95 mm local refinement).
        let study = studies(&s).into_iter().next().unwrap();
        let Ok(mut bodies) = load_study_bodies(&s.doc.to_json(), &study, Tolerance::Relative(0.01)) else { panic!("bar loads") };
        let primary = bodies.remove(0);
        let body_size_m = primary.size_m;
        let mut prepared = PreparedStudy {
            primary,
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "p4:test".into(),
            worker_info: None,
            body_size_m,
        };
        let base_hash = prepared.staleness(&study).solve_hash;
        let fine_expected = converge::level_study_for_prepared(&study, &prepared, 0.005 * 0.65, 0.65);
        let fine_hash = prepared.staleness(&fine_expected).solve_hash;
        assert_ne!(base_hash, fine_hash);

        assert_eq!(resolve_pinned_study(&study, &prepared, &base_hash).as_ref(), Some(&study));
        let pinned_fine = resolve_pinned_study(&study, &prepared, &fine_hash).expect("Fine convergence hash must round-trip");
        assert!((pinned_fine.mesh.target_size_m.unwrap() - 0.00325).abs() < 1e-12);
        assert!((pinned_fine.mesh.local_sizes[0].target_size_m - 0.00195).abs() < 1e-12);
        assert_eq!(resolve_pinned_study(&study, &prepared, "deadbeef"), None);

        // Each drop pin must recover the matching mesh and time scale, including the
        // intermediate time steps omitted from the three mesh rows.
        let mut drop = study.clone();
        drop.analysis = WireAnalysisType::drop_test_default();
        let mut pins = std::collections::BTreeSet::new();
        for (_, factor) in converge::LEVELS {
            for dt_scale in [0.85, 0.425, 0.2125] {
                let job = converge::impact_level_study(&drop, &prepared, 0.005, factor, dt_scale);
                let hash = prepared.staleness(&job).solve_hash;
                assert_eq!(resolve_pinned_study(&drop, &prepared, &hash).as_ref(), Some(&job));
                assert!(pins.insert(hash));
            }
        }
        assert_eq!(pins.len(), 9);

        // The same faces and tessellation with a replaced CAD mass cannot recover an export or convergence pin.
        let volume = prepared.primary.adapted.geometry.cad_volume_m3.unwrap();
        for replacement in [Some(2.0 * volume), None] {
            prepared.primary.adapted.geometry.cad_volume_m3 = replacement;
            assert!(resolve_pinned_study(&study, &prepared, &base_hash).is_none());
            assert!(resolve_pinned_study(&study, &prepared, &fine_hash).is_none());
            assert!(pins.iter().all(|hash| resolve_pinned_study(&drop, &prepared, hash).is_none()));
        }

        // H5: effective geometry tolerance captures exact kind (relative vs absolute) and value.
        assert_eq!(effective_geometry_tolerance(Tolerance::Relative(0.01)), Some(EffectiveGeometryTolerance::Relative { value: 0.01 }));
        assert_eq!(effective_geometry_tolerance(Tolerance::Absolute(0.05)), Some(EffectiveGeometryTolerance::AbsoluteMm { value_mm: 0.05 }));
        assert_eq!(format_geometry_tolerance(Tolerance::Relative(0.01)), "Relative 0.01");
        assert_eq!(format_geometry_tolerance(Tolerance::Absolute(0.05)), "Absolute 0.05 mm");
        let tol_json = serde_json::to_value(effective_geometry_tolerance(Tolerance::Relative(0.01)).unwrap()).unwrap();
        assert_eq!(tol_json, json!({"kind": "relative", "value": 0.01}));

        // Protocol v4 DropTest `velocity_mode`: `replace_drop_height` ignores `drop_height_m`, so
        // zero `initial_velocity_m_s` must be rejected even when `drop_height_m > 0`.
        let err = s
            .execute(
                "sim.study.create",
                &json!({
                    "id": "drop_replace_zero",
                    "name": "Drop",
                    "body": "Bar",
                    "analysis": {"kind": "drop_test", "drop_height_m": 1.0, "velocity_mode": "replace_drop_height", "initial_velocity_m_s": [0.0, 0.0, 0.0]}
                }),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("replace_drop_height") && err.contains("initial_velocity_m_s"), "{err}");
        s.execute(
            "sim.study.create",
            &json!({
                "id": "drop_replace_ok",
                "name": "Drop",
                "body": "Bar",
                "analysis": {"kind": "drop_test", "drop_height_m": 0.0, "velocity_mode": "replace_drop_height", "initial_velocity_m_s": [0.0, 0.0, -3.5]}
            }),
        )
        .unwrap();
    }

    /// B1 follow-up: a drop study that gives no `velocity_mode` keeps the meaning it had before
    /// the setting existed (a non-zero initial velocity replaces the drop height), says so once,
    /// and is stored with the explicit mode only when it is created or edited.
    #[test]
    fn b1_drop_study_without_velocity_mode_keeps_its_older_meaning() {
        let mut s = bar_session();
        let drop = |id: &str, analysis: Value| json!({"id": id, "name": id, "body": "Bar", "analysis": analysis});
        let legacy_analysis = json!({"kind": "drop_test", "drop_height_m": 0.203943, "initial_velocity_m_s": [0.0, 0.0, -2.0]});
        let legacy_warnings = |reply: &Value| -> Vec<String> {
            reply["param_warnings"]
                .as_array()
                .map(|ws| ws.iter().filter_map(Value::as_str).filter(|w| w.contains("has no velocity_mode")).map(str::to_owned).collect())
                .unwrap_or_default()
        };

        // Created without a mode: stored and reported as replace, with one warning.
        let created = s.execute("sim.study.create", &drop("legacy", legacy_analysis.clone())).unwrap();
        assert_eq!(created["study"]["analysis"]["velocity_mode"], "replace_drop_height");
        let warnings = legacy_warnings(&created);
        assert_eq!(warnings.len(), 1, "{created}");
        assert!(warnings[0].contains("`legacy`") && warnings[0].contains("add_to_drop_height"), "{}", warnings[0]);
        let stored = studies(&s).into_iter().find(|st| st.id == "legacy").unwrap();
        assert!(matches!(stored.analysis, WireAnalysisType::DropTest { velocity_mode: Some(WireDropVelocityMode::ReplaceDropHeight), .. }));
        // No velocity: the fall alone, stored as add, silently. A given mode is honoured.
        let still = s.execute("sim.study.create", &drop("still", json!({"kind": "drop_test", "drop_height_m": 0.5}))).unwrap();
        assert_eq!(still["study"]["analysis"]["velocity_mode"], "add_to_drop_height");
        assert!(legacy_warnings(&still).is_empty(), "{still}");
        let mut explicit_analysis = legacy_analysis.clone();
        explicit_analysis["velocity_mode"] = json!("add_to_drop_height");
        let explicit = s.execute("sim.study.create", &drop("explicit", explicit_analysis)).unwrap();
        assert_eq!(explicit["study"]["analysis"]["velocity_mode"], "add_to_drop_height");
        assert!(legacy_warnings(&explicit).is_empty(), "{explicit}");
        // An update giving a drop analysis without a mode is resolved the same way.
        let updated = s.execute("sim.study.update", &json!({"id": "still", "analysis": legacy_analysis})).unwrap();
        assert_eq!(updated["study"]["analysis"]["velocity_mode"], "replace_drop_height");
        assert_eq!(legacy_warnings(&updated).len(), 1, "{updated}");

        // A design saved before the setting existed: the stored study has no mode.
        let mut raw = s.doc.metadata.get(FEA_METADATA_KEY).cloned().unwrap();
        for st in raw["studies"].as_array_mut().unwrap() {
            if st["id"] == "legacy"
                && let Some(analysis) = st["analysis"].as_object_mut()
            {
                analysis.remove("velocity_mode");
            }
        }
        let mut old = s.doc.metadata.clone();
        old.set(Owner::Design, FEA_METADATA_KEY, raw).unwrap();
        s.doc_mut().metadata = old;
        s.mark_saved();
        let saved = s.doc.metadata.clone();
        let loaded = studies(&s).into_iter().find(|st| st.id == "legacy").unwrap();
        assert!(matches!(loaded.analysis, WireAnalysisType::DropTest { velocity_mode: None, .. }));
        assert_eq!(loaded.analysis.drop_velocity_mode(), Some(WireDropVelocityMode::ReplaceDropHeight));
        // It keys as the mode it runs with, so storing that mode later keeps its results.
        assert_eq!(fx_fea_types::compute_staleness_keys("geo", &loaded, "fp"), fx_fea_types::compute_staleness_keys("geo", &stored, "fp"));
        // Listing shows the mode it runs with and warns, without changing the design.
        let listed = s.execute("sim.study.list", &json!({})).unwrap();
        let listed_legacy = listed["studies"].as_array().unwrap().iter().find(|st| st["id"] == "legacy").unwrap();
        assert_eq!(listed_legacy["analysis"]["velocity_mode"], "replace_drop_height");
        assert_eq!(legacy_warnings(&listed).len(), 1, "{listed}");
        assert_eq!(s.doc.metadata, saved, "listing must not rewrite the saved studies");
        assert!(!s.is_dirty(), "opening and listing an old design must not dirty it");
        // The next edit of the study stores the resolved mode (and says why once more).
        let renamed = s.execute("sim.study.update", &json!({"id": "legacy", "name": "Legacy drop"})).unwrap();
        assert_eq!(renamed["study"]["analysis"]["velocity_mode"], "replace_drop_height");
        assert_eq!(legacy_warnings(&renamed).len(), 1, "{renamed}");
        let edited = studies(&s).into_iter().find(|st| st.id == "legacy").unwrap();
        assert_eq!(edited.analysis, stored.analysis);
        let listed = s.execute("sim.study.list", &json!({})).unwrap();
        assert!(legacy_warnings(&listed).is_empty(), "{listed}");
    }

    #[test]
    fn e1_convergence_and_unrelated_study_ids_stay_consistent_across_restart_and_pins() {
        let make_shaft = |radius_mm: f64, study_ids: &[&str]| -> (String, Vec<FeaStudy>) {
            let mut s = solidcraft_engine_app::session();
            s.param_check = ParamCheck::Strict;
            s.execute("sketch.create", &json!({"plane": "XY", "name": "Base"})).unwrap();
            s.execute("sketch.circle.center", &json!({"center": [0, 0], "radius": radius_mm})).unwrap();
            s.execute("sketch.finish", &json!({})).unwrap();
            s.execute("solid.extrude", &json!({"distance": 30, "body_name": "Shaft"})).unwrap();
            for id in study_ids {
                s.execute(
                    "sim.study.create",
                    &json!({
                        "id": id,
                        "name": id,
                        "body": "Shaft",
                        "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3, "density_kg_m3": 7850.0, "yield_pa": 250e6},
                        "mesh": {"target_size_m": 0.005, "quadratic": true, "max_tets": 15000}
                    }),
                )
                .unwrap();
            }
            (s.doc.to_json(), studies(&s))
        };

        let prepare_fake = |doc_json: &str, study: &FeaStudy, tol: Tolerance| -> PreparedStudy {
            let Ok(mut bodies) = load_study_bodies(doc_json, study, tol) else { panic!("shaft loads") };
            let primary = bodies.remove(0);
            let body_size_m = primary.size_m;
            PreparedStudy {
                primary,
                rest: Vec::new(),
                inferred_face_warnings: Vec::new(),
                solver_fingerprint: "p4:test".into(),
                worker_info: None,
                body_size_m,
            }
        };

        let (doc_json, shaft_studies) = make_shaft(10.0, &["shaft", "shaft_coarse", "shaft_default"]);
        let shaft = &shaft_studies[0];
        let shaft_coarse = &shaft_studies[1];
        let shaft_default = &shaft_studies[2];

        let prep_01 = prepare_fake(&doc_json, shaft, Tolerance::Relative(0.01));
        let prep_002 = prepare_fake(&doc_json, shaft, Tolerance::Relative(0.002));
        let h_01 = prep_01.staleness(shaft).solve_hash;
        let h_002 = prep_002.staleness(shaft).solve_hash;
        assert_ne!(h_01, h_002);

        let coarse_01 = converge::level_study_for_prepared(shaft, &prep_01, 0.005 * 1.5, 1.5);
        let fine_01 = converge::level_study_for_prepared(shaft, &prep_01, 0.005 * 0.65, 0.65);
        let h_coarse_01 = prep_01.staleness(&coarse_01).solve_hash;
        let h_fine_01 = prep_01.staleness(&fine_01).solve_hash;

        let coarse_002 = converge::level_study_for_prepared(shaft, &prep_002, 0.005 * 1.5, 1.5);
        let fine_002 = converge::level_study_for_prepared(shaft, &prep_002, 0.005 * 0.65, 0.65);
        let h_coarse_002 = prep_002.staleness(&coarse_002).solve_hash;
        let h_fine_002 = prep_002.staleness(&fine_002).solve_hash;

        // P4a + P4c: Base solve at 0.01, followed by convergence levels at BOTH 0.002 and 0.01.
        // After restart: unqualified selection STILL picks base 0.01, and explicit Coarse/Medium/Fine
        // pins resolve at their recorded tolerances.
        let cache = temp_cache("e1-restart-pins");
        solve_tolerances::record(Some(&cache), "shaft", &h_01, Tolerance::Relative(0.01));
        for (h, tol) in [
            (&h_coarse_002, Tolerance::Relative(0.002)),
            (&h_002, Tolerance::Relative(0.002)),
            (&h_fine_002, Tolerance::Relative(0.002)),
            (&h_coarse_01, Tolerance::Relative(0.01)),
            (&h_01, Tolerance::Relative(0.01)),
            (&h_fine_01, Tolerance::Relative(0.01)),
        ] {
            solve_tolerances::record_refinement(Some(&cache), "shaft", h, tol);
        }

        let cached_all = [h_01.as_str(), h_002.as_str(), h_coarse_01.as_str(), h_fine_01.as_str(), h_coarse_002.as_str(), h_fine_002.as_str()];
        let (picked_hash, picked_tol) = select_recorded_tolerance(
            "shaft",
            default_exchange_tolerance(),
            Some(&cache),
            |tol| {
                let h = prepare_fake(&doc_json, shaft, tol).staleness(shaft).solve_hash;
                Ok::<_, String>((h.clone(), h))
            },
            |h| cached_all.contains(&h),
        )
        .unwrap();
        assert_eq!((picked_hash, picked_tol), (h_01.clone(), Tolerance::Relative(0.01)));

        // Pinned Coarse and Fine at both 0.01 and 0.002 round-trip via for_solve_in_study + resolve_pinned_study.
        for (pin_hash, expected_tol, expected_h) in [
            (&h_coarse_01, Tolerance::Relative(0.01), 0.005 * 1.5),
            (&h_fine_01, Tolerance::Relative(0.01), 0.005 * 0.65),
            (&h_coarse_002, Tolerance::Relative(0.002), 0.005 * 1.5),
            (&h_fine_002, Tolerance::Relative(0.002), 0.005 * 0.65),
        ] {
            let tol = solve_tolerances::for_solve_in_study(Some(&cache), "shaft", pin_hash).expect("recorded pin tolerance");
            assert_eq!(tol, expected_tol);
            let prep = prepare_fake(&doc_json, shaft, tol);
            let matched = resolve_pinned_study(shaft, &prep, pin_hash).expect("pinned level resolves");
            assert!((matched.mesh.target_size_m.unwrap() - expected_h).abs() < 1e-12);
        }
        let _ = std::fs::remove_dir_all(&cache);

        // P4b: Unrelated study_id `shaft_default` (never solved) MUST NOT hijack `shaft_coarse`'s
        // non-default 0.01 tolerance even when `h_01` is cached.
        let cache_b = temp_cache("e1-unrelated-ids");
        solve_tolerances::record(Some(&cache_b), "shaft_coarse", &h_01, Tolerance::Relative(0.01));
        let (unsolved_hash, unsolved_tol) = select_recorded_tolerance(
            "shaft_default",
            default_exchange_tolerance(),
            Some(&cache_b),
            |tol| {
                let h = prepare_fake(&doc_json, shaft_default, tol).staleness(shaft_default).solve_hash;
                Ok::<_, String>((h.clone(), h))
            },
            |h| h == h_01,
        )
        .unwrap();
        assert_eq!((unsolved_hash, unsolved_tol), (h_002.clone(), default_exchange_tolerance()));

        // Two identical studies solved at different tolerances recover their own tolerance in BOTH
        // cache orders (`coarse` then `default`, and `default` then `coarse`).
        for order in [
            [("shaft_coarse", h_01.as_str(), Tolerance::Relative(0.01)), ("shaft_default", h_002.as_str(), Tolerance::Relative(0.002))],
            [("shaft_default", h_002.as_str(), Tolerance::Relative(0.002)), ("shaft_coarse", h_01.as_str(), Tolerance::Relative(0.01))],
        ] {
            let cache_ord = temp_cache("e1-both-orders");
            for (id, h, tol) in order {
                solve_tolerances::record(Some(&cache_ord), id, h, tol);
            }
            for (id, st, exp_h, exp_tol) in [
                ("shaft_coarse", shaft_coarse, &h_01, Tolerance::Relative(0.01)),
                ("shaft_default", shaft_default, &h_002, Tolerance::Relative(0.002)),
            ] {
                let (got_h, got_tol) = select_recorded_tolerance(
                    id,
                    default_exchange_tolerance(),
                    Some(&cache_ord),
                    |tol| {
                        let h = prepare_fake(&doc_json, st, tol).staleness(st).solve_hash;
                        Ok::<_, String>((h.clone(), h))
                    },
                    |h| h == h_01 || h == h_002,
                )
                .unwrap();
                assert_eq!((got_h, got_tol), (exp_h.clone(), exp_tol));
            }
            let _ = std::fs::remove_dir_all(&cache_ord);
        }
        let _ = std::fs::remove_dir_all(&cache_b);

        // `sim.converge` rejects conflicting tolerance parameters before any work.
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar"})).unwrap();
        let err = s
            .execute(CONVERGE_CMD, &json!({"study_id": "bar", "tolerance_relative": 0.01, "tolerance_absolute_mm": 0.05, "worker_bin": NO_WORKER}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("at most one of"), "{err}");
    }

    #[test]
    fn h1_converge_result_withholds_fatigue_and_labels_diagnostics_when_peak_suspect() {
        let raw_fatigue = fx_fea_types::WireFatigueSummary {
            cycle: None,
            load_ratio: -1.0,
            mean_stress: fx_fea_types::WireMeanStressCorrection::Goodman,
            min_life_cycles: 1e9,
            max_damage: 0.0,
            min_fatigue_sf: 2.4728,
            design_cycles: 1e6,
            infinite_life: true,
            life_beyond_cycles: None,
            endurance_safety_factor: Some(2.4728),
            body_results: Vec::new(),
            governing: None,
            median_life_cycles: None,
            notch_estimate: None,
        };
        let mut fine_summary: fx_fea_types::WireResultSummary = serde_json::from_value(json!({
            "protocol_version": PROTOCOL_VERSION,
            "job_id": "h-fine",
            "study_id": "sharp-l",
            "node_count": 2963,
            "element_count": 1622,
            "dof_count": 8889,
            "equation_count": 8670,
            "factor_entries": 2621346,
            "mesh_volume_m3": 1.53e-5,
            "cad_volume_error_rel": 0.0,
            "min_scaled_jacobian": 0.35,
            "straightened_edges": 0,
            "unsnapped_vertices": 0,
            "max_displacement_m": 8.2e-5,
            "max_von_mises_pa": 80.88e6,
            "min_safety_factor": 3.091,
            "applied_force_n": [0.0, -500.0, 0.0],
            "reaction_force_n": [0.0, 500.0, 0.0],
            "equilibrium_error_rel": 1e-13,
            "strain_energy_j": 0.017,
            "mesh_elapsed_ms": 100,
            "solve_elapsed_ms": 50,
            "warnings": []
        }))
        .unwrap();
        fine_summary.fatigue = Some(raw_fatigue.clone());
        let fine = worker::CompletedSolve {
            study_id: "sharp-l".into(),
            body: "LBracket".into(),
            bodies: vec!["LBracket".into()],
            cached: false,
            staleness: StalenessKeys { geometry_hash: "g".into(), mesh_hash: "m".into(), stiffness_hash: "k".into(), solve_hash: "h-fine".into() },
            inferred_face_warnings: Vec::new(),
            summary: fine_summary,
            surface_field: None,
            volume_field: None,
        };
        let report_with = |withheld: bool, verdict: fx_fea_types::ConvergenceVerdict| fx_fea_types::ConvergenceReport {
            impact: None,
            study_id: "sharp-l".into(),
            body: "LBracket".into(),
            tracked_target: None,
            levels: converge::LEVELS
                .iter()
                .enumerate()
                .map(|(i, (label, scale))| fx_fea_types::ConvergenceLevel {
                    label: (*label).into(),
                    target_size_m: 0.002 * scale,
                    element_count: 400 * (i + 1),
                    node_count: 600 * (i + 1),
                    dof_count: 1800 * (i + 1),
                    max_displacement_m: 8.2e-5,
                    tracked_von_mises_pa: 80.88e6,
                    global_max_von_mises_pa: 80.88e6,
                    max_unaveraged_von_mises_pa: 82.0e6,
                    stress_jump_rel: 0.02,
                    min_scaled_jacobian: 0.35,
                    solve_hash: (*label).into(),
                    elapsed_ms: 10,
                    warnings: Vec::new(),
                    stress_requires_review: false,
                    displacement_requires_review: None,
                })
                .collect(),
            disp_change_rel: 0.007,
            stress_change_rel: if withheld { 0.17 } else { 0.01 },
            verdict,
            safety_factor_withheld: withheld,
            safety_factor: (!withheld).then_some(3.091),
            explanation: "test".into(),
        };

        // Singular peak: fine_summary.fatigue MUST be withheld (None), while raw numbers remain
        // explicitly labeled under diagnostic_fatigue and diagnostic_fine_safety_factor.
        let probe = Some(converge::ProbeSnapInfo {
            requested_point_m: [0.05, 0.005, 0.01],
            sampled_point_m: [0.05, 0.01, 0.01],
            snap_distance_m: 0.005,
            max_level_snap_distance_m: 0.006,
        });
        let singular =
            converge_result(report_with(true, fx_fea_types::ConvergenceVerdict::ProbablySingular), &fine, Tolerance::Relative(0.01), probe, None);
        assert_eq!(singular.safety_assessment.status, SafetyStatus::Singular);
        assert!(singular.safety_factor_withheld);
        assert!(singular.fatigue_withheld);
        assert!(singular.fine_summary.fatigue.is_none(), "derived fatigue claims must be withheld from fine_summary");
        assert_eq!(singular.diagnostic_fatigue.as_ref(), Some(&raw_fatigue));
        assert_eq!(singular.diagnostic_fine_safety_factor, Some(3.091));
        assert_eq!(singular.geometry_tolerance, Some(EffectiveGeometryTolerance::Relative { value: 0.01 }));
        assert_eq!(singular.probe.as_ref().map(|p| p.snap_distance_m), Some(0.005));
        assert!(singular.param_warnings.iter().any(|w| w.contains("fatigue") && w.contains("withheld")), "{:?}", singular.param_warnings);
        assert!(singular.param_warnings.iter().any(|w| w.contains("snapped 5.000 mm")), "{:?}", singular.param_warnings);
        assert!(singular.fine_summary.warnings.iter().any(|w| w.contains("fatigue") && w.contains("withheld")));

        let refining = converge_result(report_with(false, fx_fea_types::ConvergenceVerdict::Refining), &fine, Tolerance::Relative(0.002), None, None);
        assert_eq!(refining.safety_assessment.status, SafetyStatus::Unresolved);
        assert!(refining.safety_factor_withheld && refining.report.safety_factor.is_none());
        assert!(refining.param_warnings.iter().all(|w| !w.contains("singularity")));
        assert_eq!(refining.diagnostic_fine_safety_factor, Some(3.091));

        // Smooth converged peak: fatigue stays intact and no withholding flags are emitted.
        let settled = |fine: &CompletedSolve, config| {
            converge_result(report_with(false, fx_fea_types::ConvergenceVerdict::Converged), fine, Tolerance::Relative(0.002), None, config)
        };
        let smooth = settled(&fine, None);
        assert_eq!(smooth.safety_assessment.status, SafetyStatus::Converged);
        assert!(!smooth.safety_factor_withheld);
        assert!(!smooth.fatigue_withheld);
        assert_eq!(smooth.fine_summary.fatigue.as_ref(), Some(&raw_fatigue));
        assert!(smooth.diagnostic_fatigue.is_none());
        assert!(smooth.diagnostic_fine_safety_factor.is_none());
        assert!(smooth.param_warnings.is_empty());
        let smooth_json = serde_json::to_value(&smooth).unwrap();
        assert!(smooth_json.get("fatigue_withheld").is_none());
        assert!(smooth_json.get("diagnostic_fatigue").is_none());
        assert!(smooth_json.get("bodies").is_none());
        assert_eq!(smooth_json["cached"], false);

        let mut larger_reverse = fine.clone();
        larger_reverse.summary.fatigue.as_mut().unwrap().load_ratio = -2.0;
        let unchecked = settled(&larger_reverse, None);
        assert!(unchecked.fatigue_withheld && !unchecked.safety_factor_withheld);
        assert_eq!(unchecked.diagnostic_fatigue, larger_reverse.summary.fatigue);

        // Reusing a converged report cannot qualify a newly flagged geometric or kinematic assumption.
        let mut doubtful = fine.clone();
        doubtful.summary.stress_requires_review = true;
        let review = settled(&doubtful, None);
        assert_eq!(review.safety_assessment.status, SafetyStatus::Unresolved);
        assert!(review.safety_assessment.reason.contains("geometry") && review.safety_assessment.reason.contains("movement"));
        assert!(review.safety_factor_withheld && review.report.safety_factor.is_none() && review.fatigue_withheld);
        assert_eq!(review.diagnostic_fine_safety_factor, Some(3.091));
        assert_eq!(review.diagnostic_fatigue, fine.summary.fatigue);
        assert_eq!(headline_safety_factor(&doubtful.summary, Some(&smooth.report)), HeadlineSafetyFactor::Withheld);
        assert_eq!(headline_safety_factor(&doubtful.summary, None), HeadlineSafetyFactor::Withheld);
        assert_eq!(safety_assessment(&doubtful.summary, Some(&singular.report)).status, SafetyStatus::Singular);
        doubtful.summary.min_safety_factor = None;
        assert_eq!(safety_assessment(&doubtful.summary, Some(&smooth.report)).status, SafetyStatus::Unavailable);

        // A sound static result can still have a higher peak at the reverse endpoint. Retain its static factor
        // and expose the complete fatigue estimate only as a diagnostic, including on a cache hit.
        let constant: WireFatigueConfig = serde_json::from_value(json!({
            "ultimate_pa": 400e6, "endurance_pa": 170e6, "constant": {"loads": ["Weight"]}
        }))
        .unwrap();
        let checked =
            fx_fea_types::WireFatigueCycle { max_von_mises_pa: 150e6, exceeds_yield: false, reaches_ultimate: false, requires_review: false };
        let mut reverse = fine.clone();
        reverse.cached = true;
        for (cycle, reason) in [
            (Some(fx_fea_types::WireFatigueCycle { max_von_mises_pa: 260e6, exceeds_yield: true, ..checked }), "exceeds yield"),
            (Some(fx_fea_types::WireFatigueCycle { max_von_mises_pa: 420e6, reaches_ultimate: true, ..checked }), "ultimate strength"),
            (Some(fx_fea_types::WireFatigueCycle { requires_review: true, ..checked }), "Review the load cycle"),
            (None, "both ends"),
        ] {
            reverse.summary.fatigue.as_mut().unwrap().cycle = cycle;
            let reply = settled(&reverse, Some(&constant));
            assert!(reply.fatigue_withheld && reply.fine_summary.fatigue.is_none());
            assert_eq!(reply.diagnostic_fatigue, reverse.summary.fatigue);
            assert_eq!(reply.safety_assessment.status, SafetyStatus::Converged);
            assert!(!reply.safety_factor_withheld && reply.diagnostic_fine_safety_factor.is_none());
            assert_eq!(reply.report.safety_factor, smooth.report.safety_factor);
            assert_eq!(reply.fine_summary.min_safety_factor, fine.summary.min_safety_factor);
            assert!(reply.param_warnings.iter().any(|w| w.contains(reason)), "{:?}", reply.param_warnings);
            assert!(reply.fine_summary.warnings.iter().any(|w| w.contains(reason)));
        }
        reverse.summary.fatigue.as_mut().unwrap().cycle = Some(checked);
        let qualified = settled(&reverse, Some(&constant));
        assert!(!qualified.fatigue_withheld && qualified.diagnostic_fatigue.is_none());
        assert_eq!(qualified.fine_summary.fatigue, reverse.summary.fatigue);
        let mut cached = fine;
        cached.cached = true;
        cached.bodies.push("Plate".into());
        cached.inferred_face_warnings.push("Confirm the plate face".into());
        let reply = converge_result(report_with(true, fx_fea_types::ConvergenceVerdict::Refining), &cached, Tolerance::Relative(0.002), None, None);
        assert!(reply.cached);
        assert_eq!(reply.bodies, cached.bodies);
        assert_eq!(reply.inferred_face_warnings, cached.inferred_face_warnings);
    }

    #[test]
    fn command_cache_handoff_is_exact_and_clears_on_default() {
        let uid = u64::MAX;
        remember_command_cache_dir(uid, "a", "hash", Some(" private/cache "));
        assert_eq!(command_cache_dir(uid, "a", "hash").as_deref(), Some("private/cache"));
        assert_eq!(command_cache_dir(uid - 1, "a", "hash"), None);
        assert_eq!(command_cache_dir(uid, "b", "hash"), None);
        assert_eq!(command_cache_dir(uid, "a", "other"), None);
        remember_command_cache_dir(uid, "a", "hash", Some("replacement"));
        assert_eq!(command_cache_dir(uid, "a", "hash").as_deref(), Some("replacement"));
        remember_command_cache_dir(uid, "a", "hash", None);
        assert_eq!(command_cache_dir(uid, "a", "hash"), None);
        remember_command_cache_dir(uid, "a", "hash", Some("replacement"));
        remember_command_cache_dir(uid, "a", "hash", Some("  "));
        assert_eq!(command_cache_dir(uid, "a", "hash"), None);
    }

    /// G1: `sim.solve` with `wait: true` serves verified cache hits even when 4 async jobs occupy
    /// the global budget, refuses `bypass_cache: true` and cache misses/invalid entries before
    /// launching a worker, and preserves async nesting when a 4th `wait: false` job runs.
    #[cfg(unix)]
    #[test]
    fn g1_sim_solve_wait_true_and_async_nesting_enforce_shared_slot_budget() {
        use std::os::unix::fs::PermissionsExt;

        let _exclusive = jobs::test_exclusive_slot_budget();
        let mut s = bar_session();
        s.execute(
            "sim.study.create",
            &json!({
                "id": "bar",
                "name": "Bar",
                "body": "Bar",
                "constraints": serde_json::from_str::<Value>(BASE_BC).unwrap(),
                "loads": [{"kind": "force_on_faces", "name": "Tip", "face_names": ["F1:+x"], "force_n": [0.0, 0.0, -100.0]}]
            }),
        )
        .unwrap();

        let cache = temp_cache("g1-sim-solve");
        let worker_dir = std::env::temp_dir().join(format!("fx-engine-fea-g1-worker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&worker_dir);
        std::fs::create_dir_all(&worker_dir).unwrap();
        let counter = worker_dir.join("runs.log");
        let worker_path = worker_dir.join("fea-worker");
        let version_json = json!({
            "protocol_version": PROTOCOL_VERSION,
            "worker_version": "0.1.0",
            "worker_git_rev": "47ed7b89",
            "fieldcraft_rev": "cd61ee70",
            "capabilities": fx_fea_types::WORKER_CAPABILITIES,
        })
        .to_string();
        let script = format!(
            "#!/bin/sh\n\
if [ \"$1\" = \"version\" ]; then\n\
  echo '{version_json}'\n\
  exit 0\n\
fi\n\
if [ \"$1\" = \"run\" ]; then\n\
  echo run >> '{counter}'\n\
  JOB_ID=$(tr ',' '\\n' < \"$2/request.json\" | sed -n 's/.*\"job_id\":\"\\([^\"]*\\)\".*/\\1/p' | head -n 1)\n\
  mkdir -p \"$2/results\"\n\
  printf '{{\"protocol_version\":{proto},\"job_id\":\"%s\",\"study_id\":\"bar\",\"node_count\":4,\"element_count\":1,\"dof_count\":12,\"equation_count\":12,\"factor_entries\":1,\"mesh_volume_m3\":1e-6,\"cad_volume_error_rel\":null,\"min_scaled_jacobian\":0.5,\"straightened_edges\":0,\"unsnapped_vertices\":0,\"max_displacement_m\":1e-6,\"max_von_mises_pa\":1.0,\"min_safety_factor\":null,\"applied_force_n\":[0.0,0.0,0.0],\"reaction_force_n\":[0.0,0.0,0.0],\"equilibrium_error_rel\":0.0,\"strain_energy_j\":0.0,\"mesh_elapsed_ms\":1,\"solve_elapsed_ms\":1,\"warnings\":[]}}' \"$JOB_ID\" > \"$2/results/summary.json\"\n\
  exit 0\n\
fi\n\
exit 1\n",
            counter = counter.display(),
            proto = PROTOCOL_VERSION,
        );
        std::fs::write(&worker_path, script).unwrap();
        std::fs::set_permissions(&worker_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        for _ in 0..200 {
            match std::process::Command::new(&worker_path).arg("version").status() {
                Err(e) if e.raw_os_error() == Some(26) => std::thread::sleep(std::time::Duration::from_millis(10)),
                _ => break,
            }
        }
        let wb = worker_path.to_string_lossy().into_owned();
        let run_count = || std::fs::read_to_string(&counter).map_or(0, |text| text.lines().count());

        // engine-app links the non-test build of this crate, with its own job registry.
        // Exercise the handlers in this build so they see the four jobs we start below.
        // Cold solve populates a verified cache entry and releases its sync permit.
        let cold = run_study_solve(&mut s, &json!({"study_id": "bar", "wait": true, "worker_bin": wb, "cache_dir": cache})).unwrap();
        assert_eq!(cold["cached"], false);
        assert_eq!(run_count(), 1);
        assert_eq!(jobs::active_slots(), 0);
        let solve_hash = cold["staleness"]["solve_hash"].as_str().unwrap().to_owned();

        assert_eq!(command_cache_dir(s.uid, "bar", &solve_hash).as_deref(), Some(cache.as_str()));
        assert!(!cold.to_string().contains(&cache));

        // Fill all 4 global slots with running async jobs.
        let entered = std::sync::Arc::new(std::sync::Barrier::new(jobs::MAX_RUNNING + 1));
        let mut gates = Vec::new();
        for _ in 0..jobs::MAX_RUNNING {
            let entered = std::sync::Arc::clone(&entered);
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let _ = jobs::start("sim.solve", "g1-busy", move |_, _| {
                entered.wait();
                let _ = rx.recv();
                Ok(jobs::JobDone { reply: json!({}), completed: None })
            })
            .expect("start busy job");
            gates.push(tx);
        }
        entered.wait();
        assert_eq!(jobs::active_slots(), jobs::MAX_RUNNING);

        // Verified cache hit under wait: true succeeds without consuming a solver slot.
        let hit = run_study_solve(&mut s, &json!({"study_id": "bar", "wait": true, "worker_bin": wb, "cache_dir": cache})).unwrap();
        assert_eq!(hit["cached"], true);
        assert_eq!(hit["staleness"]["solve_hash"], solve_hash);
        assert_eq!(run_count(), 1);

        // An entry matching every geometric field must still miss if the volume used to qualify that
        // mesh changes. At saturation an actual miss is refused, whereas a mistaken hit returns the old result.
        let study = studies(&s).remove(0);
        let doc = s.doc.to_json();
        let tol = default_exchange_tolerance();
        let checked = check_study_status(&doc, &study, tol, Some(&wb), Some(&cache));
        let CheckOutcome::CacheHit(done) = checked else { panic!("the stale check should find the verified entry") };
        let mut prepared = prepare_study(&doc, &study, tol, Some(&wb), None).unwrap();
        assert_eq!(prepared.staleness(&study), done.staleness);
        assert_eq!(done.staleness.solve_hash, solve_hash);
        let volume = prepared.primary.adapted.geometry.cad_volume_m3.unwrap();
        for replacement in [Some(2.0 * volume), None] {
            prepared.primary.adapted.geometry.cad_volume_m3 = replacement;
            let keys = prepared.staleness(&study);
            assert_eq!(keys.geometry_hash, done.staleness.geometry_hash);
            assert_ne!(keys.solve_hash, solve_hash);
            assert!(worker::load_cached_result(&keys.solve_hash, Some(&cache)).is_none());
            let miss = solve_prepared(&prepared, &study, Some(&wb), Some(&cache), false, false, None, None).unwrap_err();
            assert!(miss.message.contains("already running"), "{miss}");
        }
        assert_eq!(run_count(), 1);

        // wait: true with bypass_cache: true is refused under 4-async saturation.
        let bypass_err =
            run_study_solve(&mut s, &json!({"study_id": "bar", "wait": true, "bypass_cache": true, "worker_bin": wb, "cache_dir": cache}))
                .unwrap_err()
                .to_string();
        assert!(bypass_err.contains("already running"), "{bypass_err}");
        assert_eq!(run_count(), 1);

        // Cache eviction (missing entry) under wait: true misses and is refused without spawning worker.
        let entry_dir = std::path::Path::new(&cache).join("results").join(&solve_hash);
        std::fs::remove_dir_all(&entry_dir).unwrap();
        let miss_err =
            run_study_solve(&mut s, &json!({"study_id": "bar", "wait": true, "worker_bin": wb, "cache_dir": cache})).unwrap_err().to_string();
        assert!(miss_err.contains("already running"), "{miss_err}");
        assert_eq!(run_count(), 1);

        // Uncommitted/invalid cache entry also misses and is refused.
        std::fs::create_dir_all(&entry_dir).unwrap();
        std::fs::write(entry_dir.join("summary.json"), b"{}").unwrap();
        let invalid_err =
            run_study_solve(&mut s, &json!({"study_id": "bar", "wait": true, "worker_bin": wb, "cache_dir": cache})).unwrap_err().to_string();
        assert!(invalid_err.contains("already running"), "{invalid_err}");
        assert_eq!(run_count(), 1);

        // Free 1 slot (3 remain busy) and launch a 4th async sim.solve { wait: false, bypass_cache: true }:
        // its nested worker execution inherits the background job's slot and succeeds at 4/4 saturation.
        drop(gates.pop());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while jobs::active_slots() >= jobs::MAX_RUNNING && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(jobs::active_slots(), jobs::MAX_RUNNING - 1);

        remember_command_cache_dir(s.uid, "bar", &solve_hash, None);
        let started =
            run_study_solve(&mut s, &json!({"study_id": "bar", "wait": false, "bypass_cache": true, "worker_bin": wb, "cache_dir": cache})).unwrap();
        assert_eq!(started["status"], "running");
        let nested_id = started["job_id"].as_str().unwrap().to_owned();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let status = loop {
            let st = run_status(&mut s, &json!({"job_id": nested_id})).unwrap();
            if st["status"] != "running" || std::time::Instant::now() > deadline {
                break st;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(status["status"], "done", "{status}");
        assert_eq!(status["result"]["cached"], false);
        assert_eq!(run_count(), 2);
        assert_eq!(command_cache_dir(s.uid, "bar", &solve_hash), None);

        gates.clear();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while jobs::active_slots() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(jobs::active_slots(), 0);
        let conv = run_study_converge(&mut s, &json!({"study_id": "bar", "wait": true, "worker_bin": wb, "cache_dir": cache})).unwrap();
        let fine_hash = conv["staleness"]["solve_hash"].as_str().unwrap();
        assert_ne!(fine_hash, solve_hash);
        assert_eq!(command_cache_dir(s.uid, "bar", fine_hash).as_deref(), Some(cache.as_str()));
        assert!(!conv.to_string().contains(&cache));
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&worker_dir);
    }

    #[test]
    fn a1_assembly_material_inheritance_and_explicit_overrides() {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "BarA"})).unwrap();
        s.execute("solid.box", &json!({"length": 50, "width": 10, "height": 10, "corner": [50, 0, 0], "body_name": "BarB"})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["BarA", "BarB"], "material": "Aluminum"})).unwrap();

        let ka = key("BarA", &[]);
        let kb = key("BarB", &[]);
        // Omitting study material and per-body `use_cad_material` inherits `use_cad_material = true`
        // onto every body entry, so both bars resolve to their assigned CAD Aluminum.
        s.execute(
            "sim.study.create",
            &json!({
                "id": "inherit_al",
                "name": "Inherit Aluminum",
                "bodies": [{"key": ka, "label": "BarA"}, {"key": kb, "label": "BarB"}]
            }),
        )
        .unwrap();
        let st = studies(&s).into_iter().find(|st| st.id == "inherit_al").unwrap();
        assert!(st.use_cad_material);
        assert!(st.bodies[0].use_cad_material && st.bodies[1].use_cad_material);
        let Ok(loaded) = load_study_bodies(&s.doc.to_json(), &st, default_exchange_tolerance()) else { panic!("assembly loads") };
        assert_eq!(loaded.len(), 2);
        assert!(loaded.iter().all(|b| b.material_from_cad && !b.material_fallback && b.material.name == "Aluminum"));
        assert!(fallback_material_warnings(loaded.iter()).is_empty());

        // Collapsing preserves `use_cad_material = true` and still solves as CAD Aluminum.
        s.execute("sim.study.update", &json!({"id": "inherit_al", "bodies": []})).unwrap();
        let collapsed = studies(&s).into_iter().find(|st| st.id == "inherit_al").unwrap();
        assert!(collapsed.use_cad_material && !collapsed.is_multibody());
        let Ok(collapsed_bodies) = load_study_bodies(&s.doc.to_json(), &collapsed, default_exchange_tolerance()) else {
            panic!("collapsed study loads")
        };
        assert!(collapsed_bodies[0].material_from_cad && collapsed_bodies[0].material.name == "Aluminum");

        // Explicit `use_cad_material: false` and explicit per-body `material` override are both
        // preserved rather than overwritten by study-level `use_cad_material = true`.
        let titanium = json!({"name": "Titanium", "young_pa": 110e9, "poisson": 0.34, "density_kg_m3": 4430.0, "yield_pa": 880e6});
        s.execute(
            "sim.study.create",
            &json!({
                "id": "mixed",
                "name": "Mixed overrides",
                "bodies": [
                    {"key": ka, "label": "BarA", "use_cad_material": false},
                    {"key": kb, "label": "BarB", "material": titanium}
                ]
            }),
        )
        .unwrap();
        let mixed = studies(&s).into_iter().find(|st| st.id == "mixed").unwrap();
        assert!(mixed.use_cad_material);
        assert!(!mixed.bodies[0].use_cad_material && !mixed.bodies[1].use_cad_material);
        let Ok(mixed_loaded) = load_study_bodies(&s.doc.to_json(), &mixed, default_exchange_tolerance()) else { panic!("mixed loads") };
        assert!(!mixed_loaded[0].material_from_cad && !mixed_loaded[0].material_fallback && mixed_loaded[0].material.name == "Structural Steel");
        assert!(!mixed_loaded[1].material_from_cad && !mixed_loaded[1].material_fallback && mixed_loaded[1].material.name == "Titanium");
        assert!(fallback_material_warnings(mixed_loaded.iter()).is_empty());

        // Updating `bodies` while omitting `use_cad_material` on an existing key preserves its
        // explicit `false` override, while a newly added key inherits `study.use_cad_material`.
        s.execute("solid.box", &json!({"length": 20, "width": 10, "height": 10, "corner": [100, 0, 0], "body_name": "BarC"})).unwrap();
        let kc = key("BarC", &[]);
        s.execute("sim.study.update", &json!({"id": "mixed", "bodies": [{"key": ka, "label": "BarA"}, {"key": kc, "label": "BarC"}]})).unwrap();
        let updated = studies(&s).into_iter().find(|st| st.id == "mixed").unwrap();
        assert!(!updated.bodies[0].use_cad_material, "existing explicit false must be preserved");
        assert!(updated.bodies[1].use_cad_material, "new body must inherit study use_cad_material");

        // Without CAD material assigned, omitted body policy surfaces fallback warnings on both
        // solves and sweeps (and marks the sweep/optimizer point provisional).
        let mut s_nocad = solidcraft_engine_app::session();
        s_nocad.param_check = ParamCheck::Strict;
        s_nocad.execute("solid.box", &json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Beam"})).unwrap();
        s_nocad
            .execute("sim.study.create", &json!({"id": "omit_nocad", "name": "Omit no CAD", "bodies": [{"key": key("Beam", &[]), "label": "Beam"}]}))
            .unwrap();
        let nocad_study = studies(&s_nocad).into_iter().next().unwrap();
        assert!(nocad_study.bodies[0].use_cad_material);
        let Ok(mut nocad_bodies) = load_study_bodies(&s_nocad.doc.to_json(), &nocad_study, default_exchange_tolerance()) else {
            panic!("nocad body loads")
        };
        assert!(nocad_bodies[0].material_fallback);
        let primary = nocad_bodies.remove(0);
        let body_size_m = primary.size_m;
        let prepared = PreparedStudy {
            primary,
            rest: nocad_bodies,
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "p4:test".into(),
            worker_info: None,
            body_size_m,
        };
        let empty_summary: fx_fea_types::WireResultSummary = serde_json::from_value(json!({
            "protocol_version": PROTOCOL_VERSION,
            "job_id": "h",
            "study_id": "omit_nocad",
            "node_count": 10,
            "element_count": 4,
            "dof_count": 30,
            "equation_count": 24,
            "factor_entries": 100,
            "mesh_volume_m3": 5e-6,
            "cad_volume_error_rel": 0.0,
            "min_scaled_jacobian": 0.5,
            "straightened_edges": 0,
            "unsnapped_vertices": 0,
            "max_displacement_m": 1e-5,
            "max_von_mises_pa": 1e6,
            "min_safety_factor": 250.0,
            "applied_force_n": [0.0, 0.0, 0.0],
            "reaction_force_n": [0.0, 0.0, 0.0],
            "equilibrium_error_rel": 0.0,
            "strain_energy_j": 0.0,
            "mesh_elapsed_ms": 1,
            "solve_elapsed_ms": 1,
            "warnings": []
        }))
        .unwrap();
        let done = worker::CompletedSolve {
            study_id: "omit_nocad".into(),
            body: "Beam".into(),
            bodies: vec!["Beam".into()],
            cached: false,
            staleness: prepared.staleness(&nocad_study),
            inferred_face_warnings: Vec::new(),
            summary: empty_summary,
            surface_field: None,
            volume_field: None,
        };
        assert!(sweep::is_provisional_solve(&nocad_study, &prepared, &done, None, None));
        let pt_warnings = sweep::collect_point_warnings(&nocad_study, &prepared, &done, None, None);
        assert!(pt_warnings.iter().any(|w| w.contains("Body `Beam`") && w.contains("fallback Structural Steel")), "{pt_warnings:?}");
    }

    #[test]
    fn a2_named_collapse_and_single_to_multi_preserve_placement_and_items() {
        let (mut s, first, second) = two_instance_session();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        let al = json!({"name": "Aluminum 6061", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "yield_pa": 95e6});
        let ti = json!({"name": "Titanium Ti-6Al-4V", "young_pa": 110e9, "poisson": 0.34, "density_kg_m3": 4430.0, "yield_pa": 880e6});
        let shell_cfg = json!({"thickness_m": 0.001, "offset": 0.5, "face_names": ["F3:+z"]});
        let mesh_a = json!({"target_size_m": 0.005, "quadratic": true, "max_tets": 15000});
        let mesh_b = json!({"target_size_m": 0.008, "quadratic": true, "max_tets": 15000});

        let create_asm = |id: &str| {
            json!({
                "id": id,
                "name": id,
                "bodies": [
                    {"key": k1, "label": "Block", "use_cad_material": false, "material": al, "mesh": mesh_a, "shell": shell_cfg},
                    {"key": k2, "label": "Block (Part:2)", "use_cad_material": false, "material": ti, "mesh": mesh_b}
                ],
                "constraints": [
                    {"kind": "fixed", "name": "Clamp0", "face_refs": [{"body": 0, "face": "F3:-x"}]},
                    {"kind": "fixed", "name": "Clamp1", "face_refs": [{"body": 1, "face": "F3:-x"}]}
                ],
                "loads": [
                    {"kind": "pressure", "name": "Load0", "pressure_pa": 1000.0, "face_refs": [{"body": 0, "face": "F3:+z"}]},
                    {"kind": "pressure", "name": "Load1", "pressure_pa": 5000.0, "face_refs": [{"body": 1, "face": "F3:+z"}]}
                ]
            })
        };

        // 1-step named collapse onto copy 2 must match the 2-step shrink-then-collapse control.
        s.execute("sim.study.create", &create_asm("named")).unwrap();
        s.execute("sim.study.create", &create_asm("ctrl")).unwrap();
        let named_reply = s.execute("sim.study.update", &json!({"id": "named", "body": "Block (Part:2)", "bodies": []})).unwrap();
        let warn = named_reply["param_warnings"][0].as_str().unwrap_or_default();
        assert!(warn.contains("Clamp0") && warn.contains("Load0") && !warn.contains("Clamp1") && !warn.contains("Load1"), "{named_reply}");

        s.execute(
            "sim.study.update",
            &json!({"id": "ctrl", "bodies": [{"key": k2, "label": "Block (Part:2)", "use_cad_material": false, "material": ti, "mesh": mesh_b}]}),
        )
        .unwrap();
        s.execute("sim.study.update", &json!({"id": "ctrl", "bodies": []})).unwrap();

        let all = studies(&s);
        let named = all.iter().find(|st| st.id == "named").unwrap();
        let ctrl = all.iter().find(|st| st.id == "ctrl").unwrap();
        assert!(!named.is_multibody());
        assert_eq!(named.body, "Block (Part:2)");
        assert_eq!(named.material, ctrl.material);
        assert_eq!(named.use_cad_material, ctrl.use_cad_material);
        assert_eq!(named.shell, None);
        assert_eq!(named.mesh, ctrl.mesh);
        assert_eq!(named.constraints, ctrl.constraints);
        assert_eq!(named.loads, ctrl.loads);
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(named), Some(&k2));

        // Contradictory named collapse onto a body outside the study's `bodies` list is refused.
        s.execute("solid.box", &json!({"length": 10, "width": 10, "height": 10, "corner": [0, 80, 0], "body_name": "Extra"})).unwrap();
        s.execute("sim.study.create", &create_asm("contra")).unwrap();
        let before_contra = studies(&s).into_iter().find(|st| st.id == "contra").unwrap();
        assert!(s.execute("sim.study.update", &json!({"id": "contra", "body": "Extra", "bodies": []})).is_err());
        assert_eq!(studies(&s).into_iter().find(|st| st.id == "contra").unwrap(), before_contra);

        // Single -> Multi inserting another copy ahead of the original keeps loads, supports and
        // shell bound to the original placement by key (body index 1, not index 0).
        s.execute(
            "sim.study.create",
            &json!({
                "id": "expand",
                "name": "Expand",
                "body": "Block (Part:2)",
                "material": ti,
                "shell": shell_cfg,
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F3:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Force", "face_names": ["F3:+x"], "force_n": [0.0, 0.0, 10.0]}]
            }),
        )
        .unwrap();
        s.execute(
            "sim.study.update",
            &json!({
                "id": "expand",
                "bodies": [
                    {"key": k1, "label": "Block", "use_cad_material": false, "material": al},
                    {"key": k2, "label": "Block (Part:2)", "use_cad_material": false, "material": ti}
                ]
            }),
        )
        .unwrap();
        let expanded = studies(&s).into_iter().find(|st| st.id == "expand").unwrap();
        assert_eq!(expanded.constraints[0].resolved_face_refs(), vec![WireFaceRef { body: 1, face: "F3:-x".into() }]);
        assert_eq!(expanded.loads[0].resolved_face_refs(), vec![WireFaceRef { body: 1, face: "F3:+x".into() }]);
        assert!(expanded.shell.is_none());
        assert!(expanded.bodies[0].shell.is_none());
        assert!(expanded.bodies[1].shell.is_some());

        // Single -> Multi replacing the original body with another drops old bindings instead of
        // silently transferring them onto the new body.
        s.execute(
            "sim.study.create",
            &json!({
                "id": "replace_only",
                "name": "Replace",
                "body": "Block (Part:2)",
                "material": ti,
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F3:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Force", "face_names": ["F3:+x"], "force_n": [0.0, 0.0, 10.0]}]
            }),
        )
        .unwrap();
        let rep = s
            .execute(
                "sim.study.update",
                &json!({"id": "replace_only", "bodies": [{"key": k1, "label": "Block", "use_cad_material": false, "material": al}]}),
            )
            .unwrap();
        let rep_warn = rep["param_warnings"][0].as_str().unwrap_or_default();
        assert!(rep_warn.contains("Clamp") && rep_warn.contains("Force"), "{rep}");
        let replaced = studies(&s).into_iter().find(|st| st.id == "replace_only").unwrap();
        assert!(replaced.constraints.is_empty() && replaced.loads.is_empty());
    }

    #[test]
    fn a2_placement_name_rebind_and_rename_relabel_warnings() {
        // p2b: When a new object inherits a previously used world name, an explicit `body` update
        // naming that object rebinds to the new live placement (matching a fresh study), while
        // keeping deleted-placement refusal intact.
        let (mut s, first, second) = two_instance_session();
        let (k1, k2) = (key("Block", &[first]), key("Block", &[second]));
        s.execute("sim.study.create", &json!({"id": "s2", "name": "s2", "body": "Block (Part:2)"})).unwrap();
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&studies(&s)[0]), Some(&k2));

        s.execute("selection.delete", &json!({"occurrences": [first]})).unwrap();
        s.execute("solid.box", &json!({"length": 50, "width": 10, "height": 10, "corner": [0, 80, 0], "body_name": "Block (Part:2)"})).unwrap();
        let k_new = key("Block (Part:2)", &[]);
        // Without explicit `body`, the study stays on k2 (now named "Block").
        s.execute("sim.study.update", &json!({"id": "s2", "name": "s2 renamed"})).unwrap();
        let st = studies(&s).into_iter().find(|st| st.id == "s2").unwrap();
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&st), Some(&k2));
        assert!(matches!(study_world_names(&s.doc.to_json(), &st), Ok(n) if n == ["Block"]));
        // Explicit `body: "Block (Part:2)"` now rebinds unambiguously to the new live body.
        // Fatigue defaults and their material key must refer to the new aluminium part,
        // even though the previously saved placement key still points to titanium.
        s.execute("material.assign", &json!({"bodies": ["Block"], "material": "Titanium"})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Block (Part:2)"], "material": "Aluminum"})).unwrap();
        s.execute(
            "sim.study.update",
            &json!({
                "id": "s2", "body": "Block (Part:2)", "use_cad_material": true,
                "fatigue": {"ultimate_pa": 310e6, "endurance_pa": 82e6, "endurance_cycles": 5e8}
            }),
        )
        .unwrap();
        let st = studies(&s).into_iter().find(|st| st.id == "s2").unwrap();
        assert_eq!(assembly::SingleBodyBindings::from_metadata(&s.doc.metadata).key_for(&st), Some(&k_new));
        assert!(matches!(study_world_names(&s.doc.to_json(), &st), Ok(n) if n == ["Block (Part:2)"]));
        let alloy = single_body_cad_material(&s, &st).unwrap();
        let reference = fatigue_data::handbook_strengths(&alloy).unwrap();
        assert_eq!(reference.ultimate_pa, 310e6);
        assert_eq!(st.fatigue.as_ref().unwrap().mean_stress, reference.mean_stress);
        assert_eq!(st.fatigue_materials, Some(FeaStudy::fatigue_material_key([&alloy].into_iter())));

        // p3: Component rename refreshes fallback material warnings to the live world name.
        let (mut s_ren, orig, copy) = two_instance_session();
        let (ko, kc) = (key("Block", &[orig]), key("Block", &[copy]));
        s_ren
            .execute(
                "sim.study.create",
                &json!({
                    "id": "pair",
                    "name": "Pair",
                    "bodies": [{"key": ko, "label": "Block"}, {"key": kc, "label": "Block (Part:2)"}]
                }),
            )
            .unwrap();
        s_ren.execute("component.rename", &json!({"component": "Part", "name": "Widget"})).unwrap();
        let pair = studies(&s_ren).into_iter().next().unwrap();
        let Ok(loaded) = load_study_bodies(&s_ren.doc.to_json(), &pair, default_exchange_tolerance()) else { panic!("renamed assembly loads") };
        let warnings = fallback_material_warnings(loaded.iter());
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("Body `Block (Widget:2)`")), "{warnings:?}");
        assert!(warnings.iter().all(|w| !w.contains("Part:2")), "no stale label may survive: {warnings:?}");
        let _ = k1;
    }

    #[test]
    fn a3_directional_thermal_properties_disclosed_for_solves_and_sweeps() {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("solid.box", &json!({"length": 50, "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Block"})).unwrap();
        let aniso_card = json!({
            "schema_version": 1,
            "designation": "AnisoTest",
            "family": "other",
            "sources": [{"id": "s1", "title": "Synthetic anisotropic audit card", "kind": "illustrative"}],
            "properties": [
                {"source_id": "s1", "data": {"kind": "elasticity", "model": {"symmetry": "isotropic", "young_modulus_pa": 70e9, "poisson_ratio": 0.33}}},
                {"source_id": "s1", "data": {"kind": "density", "kg_m3": 2700.0}},
                {"source_id": "s1", "data": {"kind": "thermal_conductivity", "w_m_k": [400.0, 1.0, 1.0], "axes": "material123"}},
                {"source_id": "s1", "data": {"kind": "thermal_expansion", "per_k": [1e-6, 5e-5, 5e-5], "axes": "material123"}}
            ]
        });
        s.execute("material.create", &json!({"name": "AnisoCard", "density_g_cm3": 2.7, "physical_card": aniso_card})).unwrap();
        s.execute("material.assign", &json!({"bodies": ["Block"], "material": "AnisoCard"})).unwrap();

        let dir = cad_material::cad_directional_thermal(&s.doc, "Block");
        assert!(dir.has_anisotropy());
        assert_eq!(dir.conductivity_w_m_k.unwrap().source_axes, [400.0, 1.0, 1.0]);
        assert!((dir.conductivity_w_m_k.unwrap().average - 134.0).abs() < 1e-12);
        assert_eq!(dir.expansion_1_k.unwrap().source_axes, [1e-6, 5e-5, 5e-5]);

        let make_study = |s: &mut Session, id: &str, analysis: Value, use_cad: bool| {
            let mut params = json!({"id": id, "name": id, "body": "Block", "analysis": analysis, "use_cad_material": use_cad});
            if !use_cad {
                params["material"] = json!({"name": "ExplicitScalar", "young_pa": 70e9, "poisson": 0.33, "density_kg_m3": 2700.0, "conductivity_w_m_k": 134.0, "thermal_expansion_1_k": 2e-5});
            }
            s.execute("sim.study.create", &params).unwrap();
            studies(s).into_iter().find(|st| st.id == id).unwrap()
        };

        // Steady thermal discloses averaged directional conductivity (source axes and mean), not expansion.
        let therm = make_study(&mut s, "therm", json!({"kind": "thermal"}), true);
        let Ok(mut therm_bodies) = load_study_bodies(&s.doc.to_json(), &therm, default_exchange_tolerance()) else { panic!("thermal loads") };
        let therm_warnings = fallback_material_warnings(therm_bodies.iter());
        assert_eq!(therm_warnings.len(), 1, "{therm_warnings:?}");
        assert!(
            therm_warnings[0].contains("[400, 1, 1]") && therm_warnings[0].contains("134") && therm_warnings[0].contains("AnisoCard"),
            "{therm_warnings:?}"
        );

        // Sweep/optimizer point warnings carry the same directional thermal disclosure.
        let primary = therm_bodies.remove(0);
        let body_size_m = primary.size_m;
        let prepared = PreparedStudy {
            primary,
            rest: therm_bodies,
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "p4:test".into(),
            worker_info: None,
            body_size_m,
        };
        let empty_summary: fx_fea_types::WireResultSummary = serde_json::from_value(json!({
            "protocol_version": PROTOCOL_VERSION,
            "job_id": "th",
            "study_id": "therm",
            "node_count": 10,
            "element_count": 4,
            "dof_count": 10,
            "equation_count": 8,
            "factor_entries": 40,
            "mesh_volume_m3": 5e-6,
            "cad_volume_error_rel": 0.0,
            "min_scaled_jacobian": 0.5,
            "straightened_edges": 0,
            "unsnapped_vertices": 0,
            "max_displacement_m": 0.0,
            "max_von_mises_pa": 0.0,
            "min_safety_factor": null,
            "applied_force_n": [0.0, 0.0, 0.0],
            "reaction_force_n": [0.0, 0.0, 0.0],
            "equilibrium_error_rel": 0.0,
            "strain_energy_j": 0.0,
            "mesh_elapsed_ms": 1,
            "solve_elapsed_ms": 1,
            "warnings": []
        }))
        .unwrap();
        let done = worker::CompletedSolve {
            study_id: "therm".into(),
            body: "Block".into(),
            bodies: vec!["Block".into()],
            cached: false,
            staleness: prepared.staleness(&therm),
            inferred_face_warnings: Vec::new(),
            summary: empty_summary,
            surface_field: None,
            volume_field: None,
        };
        let sweep_warnings = sweep::collect_point_warnings(&therm, &prepared, &done, None, None);
        assert!(sweep_warnings.iter().any(|w| w.contains("[400, 1, 1]") && w.contains("134")), "{sweep_warnings:?}");

        // Thermal stress discloses BOTH directional conductivity and directional expansion.
        let tstress = make_study(&mut s, "tstress", json!({"kind": "thermal_stress"}), true);
        let Ok(ts_bodies) = load_study_bodies(&s.doc.to_json(), &tstress, default_exchange_tolerance()) else { panic!("thermal_stress loads") };
        let ts_warnings = fallback_material_warnings(ts_bodies.iter());
        assert_eq!(ts_warnings.len(), 2, "{ts_warnings:?}");
        assert!(ts_warnings.iter().any(|w| w.contains("thermal conductivity") && w.contains("[400, 1, 1]")), "{ts_warnings:?}");
        assert!(ts_warnings.iter().any(|w| w.contains("thermal expansion") && w.contains("1.0000e-6") && w.contains("5.0000e-5")), "{ts_warnings:?}");

        // Transient thermal and CHT CFD also disclose directional conductivity.
        let tr = make_study(&mut s, "tr", json!({"kind": "transient_thermal", "end_time_s": 10.0, "dt_s": 1.0}), true);
        let Ok(tr_bodies) = load_study_bodies(&s.doc.to_json(), &tr, default_exchange_tolerance()) else { panic!("transient loads") };
        assert_eq!(fallback_material_warnings(tr_bodies.iter()).len(), 1);

        let cht = make_study(&mut s, "cht", json!({"kind": "cfd_flow", "thermal_coupling": true}), true);
        let Ok(cht_bodies) = load_study_bodies(&s.doc.to_json(), &cht, default_exchange_tolerance()) else { panic!("cht loads") };
        assert_eq!(fallback_material_warnings(cht_bodies.iter()).len(), 1);

        // Non-thermal analyses and explicit scalar overrides emit no directional thermal warning.
        let modal = make_study(&mut s, "modal", json!({"kind": "modal"}), true);
        let Ok(modal_bodies) = load_study_bodies(&s.doc.to_json(), &modal, default_exchange_tolerance()) else { panic!("modal loads") };
        assert!(fallback_material_warnings(modal_bodies.iter()).is_empty());

        let scalar_override = make_study(&mut s, "scalar", json!({"kind": "thermal"}), false);
        let Ok(scalar_bodies) = load_study_bodies(&s.doc.to_json(), &scalar_override, default_exchange_tolerance()) else {
            panic!("scalar override loads")
        };
        assert!(fallback_material_warnings(scalar_bodies.iter()).is_empty());
    }

    #[test]
    fn drop_limits_match_worker_endpoints() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "drop", "name": "Drop", "body": "Bar", "analysis": {"kind": "drop_test"}})).unwrap();
        let upd = |s: &mut Session, analysis: Value| s.execute("sim.study.update", &json!({"id": "drop", "analysis": analysis}));

        // Accepted upper/lower endpoints matching worker `drop_test.rs`:
        // duration_s in (0, 1], drop_height_m in [0, 1000], floor_offset_m in [0, 1000],
        // floor_friction in [0, 2], frames in [2, 60], dt_scale in (0.1, 1].
        assert!(
            upd(
                &mut s,
                json!({"kind": "drop_test", "drop_height_m": 1000.0, "floor_offset_m": 1000.0, "floor_friction": 2.0, "duration_s": 1.0, "frames": 60, "dt_scale": 1.0})
            )
            .is_ok()
        );
        assert!(
            upd(
                &mut s,
                json!({"kind": "drop_test", "drop_height_m": 0.0, "initial_velocity_m_s": [0.0, 0.0, -1.0], "floor_offset_m": 0.0, "floor_friction": 0.0, "duration_s": 1e-6, "frames": 2, "dt_scale": 0.1001})
            )
            .is_ok()
        );

        // Just past each worker bound must be refused before saving.
        for bad_analysis in [
            json!({"kind": "drop_test", "duration_s": 0.0}),
            json!({"kind": "drop_test", "duration_s": 1.0001}),
            json!({"kind": "drop_test", "duration_s": 10.0}),
            json!({"kind": "drop_test", "drop_height_m": -1e-6, "initial_velocity_m_s": [0.0, 0.0, -1.0]}),
            json!({"kind": "drop_test", "drop_height_m": 1000.001}),
            json!({"kind": "drop_test", "floor_offset_m": -1e-6}),
            json!({"kind": "drop_test", "floor_offset_m": 1000.001}),
            json!({"kind": "drop_test", "floor_friction": -0.01}),
            json!({"kind": "drop_test", "floor_friction": 2.01}),
            json!({"kind": "drop_test", "frames": 1}),
            json!({"kind": "drop_test", "frames": 61}),
            json!({"kind": "drop_test", "dt_scale": 0.1}),
            json!({"kind": "drop_test", "dt_scale": 1.001}),
        ] {
            assert!(upd(&mut s, bad_analysis.clone()).is_err(), "worker-out-of-range drop settings must be refused: {bad_analysis}");
        }
    }

    #[test]
    fn panel_command_echoes_visibility_and_never_mutates_document() {
        let mut s = bar_session();
        let doc = s.doc.clone();
        let undo_before = s.undo.len();
        for params in [json!({}), json!({"visible": true}), json!({"visible": false})] {
            let result = s.execute("sim.panel", &params).unwrap();
            assert_eq!(result, params);
            assert!(std::sync::Arc::ptr_eq(&doc, &s.doc));
            assert_eq!(s.undo.len(), undo_before);
        }
        assert!(s.execute("sim.panel", &json!({"visible": "yes"})).is_err());
        assert!(s.execute("sim.panel", &json!({"unknown": 1})).is_err());
        assert!(std::sync::Arc::ptr_eq(&doc, &s.doc));
        assert_eq!(s.undo.len(), undo_before);
    }
}
