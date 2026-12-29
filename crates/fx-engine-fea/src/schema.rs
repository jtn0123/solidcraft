//! Typed command contracts and result types for the `sim.*` FEA command family.

use fx_fea_types::{
    ConvergenceReport, FeaBodyKey, FeaStudy, FeaStudyBody, OptimizeConstraints, OptimizeObjective, OptimizeReport, OptimizeVariable,
    SafetyAssessment, StalenessKeys, SweepReport, WireAnalysisType, WireConstraint, WireContact, WireFatigueConfig, WireFatigueConstant,
    WireFatigueScatter, WireLimits, WireLoad, WireMaterial, WireMeshSettings, WireResultSummary, WireShellSection, WireSnPoint, WireTie,
    WireTieSuggestion, WireWorkerInfo,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Parameters for `sim.ping`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimPingParams {
    /// Optional explicit path to the `fea-worker` executable to probe.
    #[serde(default)]
    pub worker_bin: Option<String>,
}

/// Parameters for `sim.panel`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimPanelParams {
    /// Explicitly show (`true`) or hide (`false`) the Simulation panel; omit to toggle.
    #[serde(default)]
    pub visible: Option<bool>,
}

/// Result returned by `sim.panel`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimPanelResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Result returned by `sim.ping`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimPingResult {
    pub status: String,
    pub protocol_version: u32,
    pub worker_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_info: Option<WireWorkerInfo>,
    /// Why the worker cannot run studies, in the words a solve refusal uses: a failed handshake
    /// (`worker_available` is then false), or missing solver capabilities. Absent when compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_unavailable_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.study.list`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimStudyListParams {}

/// Result returned by `sim.study.list`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimStudyListResult {
    pub version: u32,
    pub studies: Vec<FeaStudy>,
    pub metadata_bytes: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// One body entry accepted by `sim.study.create` and `sim.study.update`.
///
/// Keeping `use_cad_material` optional distinguishes an omitted field from an explicit `false`
/// override: when omitted, an entry with its own `material` defaults to `false`, while an entry
/// without one inherits the study's `use_cad_material` (or its existing setting on an update).
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct SimStudyBodyInput {
    pub key: FeaBodyKey,
    /// The body's world name when it was added (display only; never used to resolve it).
    #[serde(default)]
    pub label: String,
    /// Solve with the material assigned to the CAD body. Omitted: `false` when `material` is
    /// given on this entry, else inherits the study's `use_cad_material` policy.
    #[serde(default)]
    pub use_cad_material: Option<bool>,
    /// This body's material override (`None`: the study's material).
    #[serde(default)]
    pub material: Option<WireMaterial>,
    /// This body's mesh settings (`None`: the study's mesh).
    #[serde(default)]
    pub mesh: Option<WireMeshSettings>,
    /// Thin-wall shell idealization of this body (Phase 5C).
    #[serde(default)]
    pub shell: Option<WireShellSection>,
}

impl SimStudyBodyInput {
    /// Resolve this command input into a persisted [`FeaStudyBody`].
    #[must_use]
    pub fn into_study_body(self, inherited_use_cad_material: bool) -> FeaStudyBody {
        let use_cad_material = FeaStudyBody::resolve_use_cad_material(self.use_cad_material, self.material.is_some(), inherited_use_cad_material);
        FeaStudyBody { key: self.key, label: self.label, use_cad_material, material: self.material, mesh: self.mesh, shell: self.shell }
    }
}

/// The fatigue settings of a command. A field they do not have is refused at every level: a misspelt
/// `tests` that is dropped would give a less safe design curve. Stored designs skip this check, so one saved by
/// a newer version still opens.
fn known_fatigue_fields<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<WireFatigueConfig>, D::Error> {
    let Some(given) = Option::<serde_json::Value>::deserialize(input)? else { return Ok(None) };
    let points = given.get("sn_curve").and_then(serde_json::Value::as_array);
    let unknown = unknown_field::<WireFatigueConfig>("fatigue", &given)
        .or_else(|| unknown_field::<WireFatigueScatter>("fatigue.scatter", given.get("scatter")?))
        .or_else(|| unknown_field::<WireFatigueConstant>("fatigue.constant", given.get("constant")?))
        .or_else(|| points?.iter().find_map(|point| unknown_field::<WireSnPoint>("fatigue.sn_curve", point)));
    if let Some(problem) = unknown {
        return Err(serde::de::Error::custom(problem));
    }
    serde_json::from_value(given).map(Some).map_err(serde::de::Error::custom)
}

/// The first key of the object `given` that is no field of `T`, as a message with the fields it has.
fn unknown_field<T: JsonSchema>(at: &str, given: &serde_json::Value) -> Option<String> {
    let schema = schemars::schema_for!(T);
    let known = schema.get("properties")?.as_object()?;
    let key = given.as_object()?.keys().find(|key| !known.contains_key(*key))?;
    let fields: Vec<&str> = known.keys().map(String::as_str).collect();
    Some(format!("`{at}` has no field `{key}`; it takes {}", fields.join(", ")))
}

/// Parameters for `sim.study.create`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimStudyCreateParams {
    /// Optional explicit study identifier (generated from name if omitted).
    #[serde(default)]
    pub id: Option<String>,
    /// Human-readable study name.
    pub name: String,
    /// Persistent name of the SolidCraft body to analyse. May be omitted when `bodies` is given
    /// (it then follows the first body's label or definition name).
    #[serde(default)]
    pub body: Option<String>,
    /// Isotropic material properties in SI units. Omitted: a structural steel fallback, and the
    /// study follows the body's assigned CAD material (`use_cad_material` defaults to `true`).
    #[serde(default)]
    pub material: Option<WireMaterial>,
    /// Solve with the body's assigned CAD material when it has elastic data (`material` is the
    /// fallback). Defaults to `true` when `material` is omitted, else `false`.
    #[serde(default)]
    pub use_cad_material: Option<bool>,
    /// Volume meshing settings.
    #[serde(default)]
    pub mesh: Option<WireMeshSettings>,
    /// Boundary constraints bound to persistent SolidCraft face names.
    #[serde(default)]
    pub constraints: Vec<WireConstraint>,
    /// Applied loads bound to persistent SolidCraft face names or body gravity.
    #[serde(default)]
    pub loads: Vec<WireLoad>,
    /// Optional worker execution limits.
    #[serde(default)]
    pub limits: Option<WireLimits>,
    /// Analysis kind: `{"kind":"static"}` (default) or
    /// `{"kind":"modal","modes":6,"min_hz":..,"max_hz":..}` for natural frequencies, or
    /// `{"kind":"buckle","modes":4,"shift":..}` for linear buckling load factors, or
    /// `{"kind":"thermal"}` for steady heat conduction, or
    /// `{"kind":"thermal_stress","reference_temp_c":20.0}` for thermally loaded static stress, or
    /// `{"kind":"nonlinear_static","nonlinear_geometry":true,"initial_increment":0.25,"max_increments":40,"line_search":false}`
    /// for an incremental Newton solve with plasticity and contact.
    #[serde(default)]
    pub analysis: Option<WireAnalysisType>,
    /// Bodies of a tied multi-body study, keyed by definition and occurrence path (order is the
    /// `face_refs` body index). Omitted: a single-body study of `body`.
    #[serde(default)]
    pub bodies: Option<Vec<SimStudyBodyInput>>,
    /// Bonded ties between faces of different `bodies`.
    #[serde(default)]
    pub ties: Option<Vec<WireTie>>,
    /// Unilateral contact pairs between faces of different `bodies` (nonlinear static only).
    #[serde(default)]
    pub contacts: Option<Vec<WireContact>>,
    /// High-cycle fatigue (S–N) evaluation of the stress result (static, thermal stress or
    /// nonlinear static): `{ultimate_pa, endurance_pa, load_ratio?, endurance_cycles?,
    /// design_cycles?, mean_stress?, surface?, constant?}`. Without `surface` the part gets the usual one
    /// of its metal, which lowers the strength and is reported; `null` uses it as entered, with a warning.
    /// Without `constant` every load rises and falls, with a warning.
    #[serde(default, deserialize_with = "known_fatigue_fields")]
    pub fatigue: Option<WireFatigueConfig>,
    /// Thin-wall shell idealization of the single body: `{thickness_m, offset?, face_names?}`.
    #[serde(default)]
    pub shell: Option<WireShellSection>,
}

/// Result returned by `sim.study.create`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimStudyCreateResult {
    pub study: FeaStudy,
    pub study_count: usize,
    pub metadata_bytes: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.study.update`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimStudyUpdateParams {
    /// Identifier of the study to update.
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub material: Option<WireMaterial>,
    /// Follow the body's assigned CAD material (`material` stays the fallback).
    #[serde(default)]
    pub use_cad_material: Option<bool>,
    #[serde(default)]
    pub mesh: Option<WireMeshSettings>,
    #[serde(default)]
    pub constraints: Option<Vec<WireConstraint>>,
    #[serde(default)]
    pub loads: Option<Vec<WireLoad>>,
    #[serde(default)]
    pub limits: Option<WireLimits>,
    /// Switch between static, modal, linear buckling, thermal, thermal stress and nonlinear static
    /// analysis, or change their settings.
    #[serde(default)]
    pub analysis: Option<WireAnalysisType>,
    /// Replace the multi-body study's bodies (an empty list makes it single-body again). What is
    /// bound to a body follows it by key; what was only on a body that leaves goes too (listed in
    /// `param_warnings` unless this update gives those items itself).
    #[serde(default)]
    pub bodies: Option<Vec<SimStudyBodyInput>>,
    /// Replace the bonded ties.
    #[serde(default)]
    pub ties: Option<Vec<WireTie>>,
    /// Replace the unilateral contact pairs (nonlinear static only).
    #[serde(default)]
    pub contacts: Option<Vec<WireContact>>,
    /// Turn on (or change) the fatigue (S–N) evaluation. Give all of it: only `surface` is kept from the
    /// settings the study had, if it is left out.
    #[serde(default, deserialize_with = "known_fatigue_fields")]
    pub fatigue: Option<WireFatigueConfig>,
    /// Set only after checking that the current curve and surface suit every solved material.
    /// Changing the alloy or editing other settings does not confirm the curve.
    #[serde(default)]
    pub confirm_fatigue_materials: Option<bool>,
    /// `true` turns the fatigue evaluation off (not together with `fatigue`).
    #[serde(default)]
    pub clear_fatigue: Option<bool>,
    /// Turn on (or change) the thin-wall shell idealization of the single body.
    #[serde(default)]
    pub shell: Option<WireShellSection>,
    /// `true` turns the shell idealization off (not together with `shell`).
    #[serde(default)]
    pub clear_shell: Option<bool>,
}

/// Result returned by `sim.study.update`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimStudyUpdateResult {
    pub study: FeaStudy,
    pub metadata_bytes: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.study.delete`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimStudyDeleteParams {
    /// Identifier of the study to delete.
    pub id: String,
}

/// Result returned by `sim.study.delete`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimStudyDeleteResult {
    pub deleted: String,
    pub remaining: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.solve`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimSolveParams {
    /// Identifier of the study stored in `document.metadata["com.jtn0123.fea"]`.
    pub study_id: String,
    /// Optional explicit path to the `fea-worker` executable.
    #[serde(default)]
    pub worker_bin: Option<String>,
    /// Optional explicit sidecar cache directory override.
    #[serde(default)]
    pub cache_dir: Option<String>,
    /// If true, always execute `fea-worker` even when a cached result exists for `solve_hash`.
    #[serde(default)]
    pub bypass_cache: bool,
    /// Optional relative chord tolerance for `solidcraft-exchange` (1e-6..=0.1).
    #[serde(default)]
    pub tolerance_relative: Option<f64>,
    /// Optional absolute chord tolerance in mm for `solidcraft-exchange` (1e-3..=1e4).
    #[serde(default)]
    pub tolerance_absolute_mm: Option<f64>,
    /// Optional override for the worker thread cap.
    #[serde(default)]
    pub max_threads: Option<usize>,
    /// Wait for the result (`true`) or start a background job and return its `job_id` at once
    /// (`false`; poll `sim.status`, stop with `sim.cancel`). Default: `false` in the desktop app,
    /// whose window must never wait on a solve, else `true`.
    #[serde(default)]
    pub wait: Option<bool>,
}

/// Result returned by `sim.solve`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimSolveResult {
    pub study_id: String,
    pub body: String,
    /// A multi-body study's solved bodies (world names, in study order).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<String>,
    pub cached: bool,
    pub staleness: StalenessKeys,
    pub inferred_face_warnings: Vec<String>,
    /// Interpretation of the raw safety factors in `summary`. A single drop test cannot establish
    /// stress convergence, even when energy balances.
    pub safety_assessment: SafetyAssessment,
    pub summary: WireResultSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.converge`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimConvergeParams {
    /// Study to refine on three meshes. Drop tests use three time step scales per mesh
    /// at fixed duration, for nine runs.
    pub study_id: String,
    /// Track the peak von Mises stress on this persistent face (else the global peak).
    #[serde(default)]
    pub face_name: Option<String>,
    /// Track the von Mises stress at the surface vertex nearest this point (m); wins over `face_name`.
    #[serde(default)]
    pub probe_point_m: Option<[f64; 3]>,
    /// Optional explicit path to the `fea-worker` executable.
    #[serde(default)]
    pub worker_bin: Option<String>,
    /// Optional explicit sidecar cache directory override.
    #[serde(default)]
    pub cache_dir: Option<String>,
    /// Relative chord tolerance to read the study's geometry with (as `sim.solve`). Default: the
    /// tolerance the study was last solved with (in this document or recorded beside the cache),
    /// else the standard one.
    #[serde(default)]
    pub tolerance_relative: Option<f64>,
    /// Absolute chord tolerance in mm (as `sim.solve`); at most one of the two tolerances.
    #[serde(default)]
    pub tolerance_absolute_mm: Option<f64>,
    /// Wait for the result (`true`) or start a background job and return its `job_id` at once
    /// (`false`; poll `sim.status`, stop with `sim.cancel`). Default: `false` in the desktop app,
    /// whose window must never wait on a solve, else `true`.
    #[serde(default)]
    pub wait: Option<bool>,
}

/// Requested vs. sampled exterior surface location for a `sim.converge` point probe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SimConvergeProbe {
    /// The `probe_point_m` requested by the caller (metres).
    pub requested_point_m: [f64; 3],
    /// The nearest exterior surface vertex actually sampled on the Fine mesh (metres).
    pub sampled_point_m: [f64; 3],
    /// Euclidean distance between `requested_point_m` and `sampled_point_m` on the Fine mesh (metres).
    pub snap_distance_m: f64,
    /// Largest snap distance between `requested_point_m` and the sampled exterior vertex across
    /// all three mesh levels (metres).
    pub max_level_snap_distance_m: f64,
}

/// Result returned by `sim.converge`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimConvergeResult {
    pub study_id: String,
    pub body: String,
    /// A multi-body study's solved bodies (world names, in study order).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<String>,
    /// Whether the Fine result came from the solve cache.
    pub cached: bool,
    /// Inferred face bindings for the Fine result.
    pub inferred_face_warnings: Vec<String>,
    /// The three mesh levels, verdict and, for drop tests, all nine refinement runs.
    pub report: ConvergenceReport,
    /// Interpretation of the Fine result after refinement and uncertainty checks.
    pub safety_assessment: SafetyAssessment,
    /// The Fine level's result summary. When `safety_factor_withheld` is true, `fine_summary.min_safety_factor`
    /// is diagnostic only. When `fatigue_withheld` is true, the fatigue estimate moves to `diagnostic_fatigue`.
    pub fine_summary: WireResultSummary,
    /// The Fine level's staleness keys.
    pub staleness: StalenessKeys,
    /// Effective curve/chord tolerance selected during study preparation (`relative` or
    /// `absolute_mm` with its exact numeric value).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry_tolerance: Option<EffectiveGeometryTolerance>,
    /// Point-probe snap diagnostics when `probe_point_m` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<SimConvergeProbe>,
    /// `true` when the study withheld the headline safety factor. See `safety_assessment.reason`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub safety_factor_withheld: bool,
    /// `true` when derived fatigue verdicts (life cycles, damage, fatigue safety factors) were
    /// withheld from `fine_summary.fatigue` because the peak stress or load cycle needs review.
    /// A cycle warning alone leaves the static safety factor unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fatigue_withheld: bool,
    /// Raw Fine-mesh fatigue numbers retained as diagnostics only when `fatigue_withheld` is `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic_fatigue: Option<fx_fea_types::WireFatigueSummary>,
    /// Raw Fine-mesh minimum safety factor retained as a diagnostic only when
    /// `safety_factor_withheld` is `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic_fine_safety_factor: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.export.vtu`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimExportVtuParams {
    /// Identifier of the study whose results to export.
    pub study_id: String,
    /// Where to write the `.vtu` file (default: `<cache>/exports/<study>.vtu`). With `all_frames`,
    /// the `.pvd` collection goes here (default `<cache>/exports/<study>.pvd`) and its frame files
    /// sit beside it.
    #[serde(default)]
    pub out_path: Option<String>,
    /// Export the volume mesh instead of the surface field. A cached full-resolution `mesh.vtu` is
    /// used when there is one (every CFD solve asks the worker for it). Otherwise a CFD result
    /// exports its coarse cached section field as tetrahedra, with a `note`; a solid result is
    /// re-solved once for its mesh. A shell study has no volume mesh.
    #[serde(default)]
    pub volumetric: bool,
    /// Export every frame of a frame series (nonlinear increments, transient times, harmonic
    /// frequencies, topology iterations, drop-test times, PSD statistics) or every mode shape, as
    /// one surface `.vtu` per frame plus a ParaView `.pvd` collection. Surface only: refused with
    /// `volumetric`. Default `false`: one frame.
    #[serde(default)]
    pub all_frames: bool,
    /// Optional explicit path to the `fea-worker` executable.
    #[serde(default)]
    pub worker_bin: Option<String>,
    /// Optional explicit sidecar cache directory override.
    #[serde(default)]
    pub cache_dir: Option<String>,
    /// Relative chord tolerance to read the study's geometry with (as `sim.solve`). Default: the
    /// tolerance the study was last solved with in this document (by `sim.solve` or the panel),
    /// else the standard one, so the export re-reads that result instead of solving again with
    /// other settings.
    #[serde(default)]
    pub tolerance_relative: Option<f64>,
    /// Absolute chord tolerance in mm (as `sim.solve`); at most one of the two tolerances.
    #[serde(default)]
    pub tolerance_absolute_mm: Option<f64>,
    /// The `solve_hash` of the result to export (from `sim.solve`): refused, before anything is
    /// solved or written, when the study, the design or the tolerance now key another result.
    #[serde(default)]
    pub solve_hash: Option<String>,
    /// Wait for the file (`true`) or start a background job and return its `job_id` at once
    /// (`false`; poll `sim.status`, stop with `sim.cancel`). Default as `sim.solve`: `false` in the
    /// desktop app, whose window must never wait on a solve, else `true`.
    #[serde(default)]
    pub wait: Option<bool>,
}

/// Result returned by `sim.export.vtu`. `path` is the `.pvd` collection with `all_frames`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimExportVtuResult {
    pub path: String,
    pub bytes: usize,
    pub volumetric: bool,
    pub solve_hash: String,
    /// The number of frame files an `all_frames` export wrote (absent for a single-frame export).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<usize>,
    /// What the file is not, when that matters: a CFD volume export written from the coarse cached
    /// volume field (a section-cut resample), with how to get the full grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The exported result's own warnings (`summary.warnings` of `sim.solve`), whether it was solved now
    /// or read from the cache.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// `true` when no cached solve matched and this export triggered a fresh solve.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh_solve: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.export.stl`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimExportStlParams {
    /// Identifier of the topology optimization study whose sculpted solid to export.
    pub study_id: String,
    /// Where to write the `.stl` file (default: `<cache>/exports/<study>.stl`).
    #[serde(default)]
    pub out_path: Option<String>,
    /// Solid threshold: nodes with density `>= threshold` are kept (default `0.5`, allowed
    /// `[0.05, 0.95]`).
    #[serde(default)]
    pub threshold: Option<f32>,
    /// Optional explicit path to the `fea-worker` executable.
    #[serde(default)]
    pub worker_bin: Option<String>,
    /// Optional explicit sidecar cache directory override.
    #[serde(default)]
    pub cache_dir: Option<String>,
    /// Relative chord tolerance to read the study's geometry with (as `sim.solve`). Default: the
    /// tolerance the study was last solved with in this document (by `sim.solve` or the panel),
    /// else the standard one, so the export re-reads that result instead of solving again with
    /// other settings.
    #[serde(default)]
    pub tolerance_relative: Option<f64>,
    /// Absolute chord tolerance in mm (as `sim.solve`); at most one of the two tolerances.
    #[serde(default)]
    pub tolerance_absolute_mm: Option<f64>,
    /// The `solve_hash` of the result to export (from `sim.solve`): refused, before anything is
    /// solved or written, when the study, the design or the tolerance now key another result.
    #[serde(default)]
    pub solve_hash: Option<String>,
    /// Wait for the file (`true`) or start a background job and return its `job_id` at once
    /// (`false`; poll `sim.status`, stop with `sim.cancel`). Default as `sim.solve`: `false` in the
    /// desktop app, whose window must never wait on a solve, else `true`.
    #[serde(default)]
    pub wait: Option<bool>,
}

/// Result returned by `sim.export.stl`: a closed binary STL in millimetres.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimExportStlResult {
    pub path: String,
    pub triangle_count: usize,
    pub threshold: f32,
    pub bytes: usize,
    pub solve_hash: String,
    /// The exported result's own warnings (`summary.warnings` of `sim.solve`), whether it was solved now
    /// or read from the cache, and one when the file's shape was not checked as a part (at this `threshold`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// `true` when no cached solve matched and this export triggered a fresh solve.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh_solve: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Effective chord tolerance selected when reading CAD geometry for a study (`relative` fraction
/// of body size, or `absolute_mm` in millimetres).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffectiveGeometryTolerance {
    /// Relative chord tolerance (fraction of body size, e.g. `0.002` or `0.01`).
    Relative { value: f64 },
    /// Absolute chord tolerance in millimetres (e.g. `0.05`).
    AbsoluteMm { value_mm: f64 },
}

impl EffectiveGeometryTolerance {
    /// Human-readable label for reports and diagnostics (e.g. `"Relative 0.01"` or
    /// `"Absolute 0.05 mm"`).
    #[must_use]
    pub fn display_label(&self) -> String {
        match self {
            Self::Relative { value } => format!("Relative {value}"),
            Self::AbsoluteMm { value_mm } => format!("Absolute {value_mm} mm"),
        }
    }
}

/// Parameters for `sim.report.html`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimReportHtmlParams {
    /// Identifier of the study to report on.
    pub study_id: String,
    /// Where to write the `.html` file (default: `<cache>/exports/<study>.html`).
    #[serde(default)]
    pub out_path: Option<String>,
    /// Run the three-level mesh study first and include it (the report then shows the Fine mesh).
    /// For drop tests this includes three time step scales on each mesh.
    /// Cannot be combined with `solve_hash`, which pins a single solve.
    #[serde(default)]
    pub include_convergence: bool,
    /// A PNG screenshot to embed.
    #[serde(default)]
    pub screenshot_path: Option<String>,
    /// Optional explicit path to the `fea-worker` executable.
    #[serde(default)]
    pub worker_bin: Option<String>,
    /// Optional explicit sidecar cache directory override.
    #[serde(default)]
    pub cache_dir: Option<String>,
    /// Relative chord tolerance to read the study's geometry with (as `sim.solve`). Default: the
    /// tolerance the study was last solved with in this document (by `sim.solve` or the panel),
    /// else the standard one, so the export re-reads that result instead of solving again with
    /// other settings.
    #[serde(default)]
    pub tolerance_relative: Option<f64>,
    /// Absolute chord tolerance in mm (as `sim.solve`); at most one of the two tolerances.
    #[serde(default)]
    pub tolerance_absolute_mm: Option<f64>,
    /// The `solve_hash` of a single solve to report (from `sim.solve` or a convergence level's
    /// `fine_solve_hash` / `base_solve_hash`): refused, before anything is solved or written, when
    /// combined with `include_convergence: true` or when the study, the design or the tolerance now
    /// key another result.
    #[serde(default)]
    pub solve_hash: Option<String>,
    /// Wait for the file (`true`) or start a background job and return its `job_id` at once
    /// (`false`; poll `sim.status`, stop with `sim.cancel`). Default as `sim.solve`: `false` in the
    /// desktop app, whose window must never wait on a solve, else `true`.
    #[serde(default)]
    pub wait: Option<bool>,
}

/// Result returned by `sim.report.html`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimReportHtmlResult {
    pub path: String,
    pub bytes: usize,
    /// Solve hash of the headline result shown in the report (the Fine mesh when
    /// `include_convergence: true`, otherwise the reported single solve).
    pub solve_hash: String,
    /// Base (Medium-level) solve hash when `include_convergence: true` ran a 3-level convergence
    /// study; absent for single-mesh reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_solve_hash: Option<String>,
    /// Fine-level solve hash reported as the headline result when `include_convergence: true` ran
    /// a 3-level convergence study; absent for single-mesh reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fine_solve_hash: Option<String>,
    /// Interpretation of the reported result's safety factor.
    pub safety_assessment: SafetyAssessment,
    /// `true` when the report withheld the headline safety factor. See `safety_assessment.reason`.
    pub safety_factor_withheld: bool,
    /// The reported result's own warnings (`summary.warnings` of `sim.solve`), whether it was solved now
    /// or read from the cache.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// `true` when no cached solve matched and this report triggered a fresh solve.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh_solve: bool,
    /// Effective curve/chord tolerance selected during study preparation (`relative` or
    /// `absolute_mm` with its exact numeric value).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry_tolerance: Option<EffectiveGeometryTolerance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.ties.suggest`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimTiesSuggestParams {
    /// Identifier of a multi-body study.
    pub study_id: String,
    /// Largest gap between candidate faces, in millimetres (default 0.1 mm).
    #[serde(default)]
    pub tolerance_mm: Option<f64>,
    /// Optional explicit path to the `fea-worker` executable.
    #[serde(default)]
    pub worker_bin: Option<String>,
}

/// Result returned by `sim.ties.suggest`. The study is never changed: confirm a suggestion by
/// adding it to the study's `ties` with `sim.study.update`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimTiesSuggestResult {
    pub study_id: String,
    pub suggestions: Vec<WireTieSuggestion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.sweep`: solve a study at several values of one user parameter, each in a
/// copy of the design (the open design, its parameters and its undo history are never changed).
/// Give either `values`, or `min`, `max` and `steps`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimSweepParams {
    /// Identifier of the study to solve at each value.
    pub study_id: String,
    /// Name of an existing user parameter (`parameters.list`).
    pub parameter: String,
    /// The values to sweep, in the parameter's own unit (2 to 25 finite numbers).
    #[serde(default)]
    pub values: Option<Vec<f64>>,
    /// First value of an evenly spaced range (with `max` and `steps`).
    #[serde(default)]
    pub min: Option<f64>,
    /// Last value of an evenly spaced range (greater than `min`).
    #[serde(default)]
    pub max: Option<f64>,
    /// How many evenly spaced values from `min` to `max`, both included (2 to 25).
    #[serde(default)]
    pub steps: Option<u32>,
    /// Optional explicit path to the `fea-worker` executable.
    #[serde(default)]
    pub worker_bin: Option<String>,
    /// Optional explicit sidecar cache directory override.
    #[serde(default)]
    pub cache_dir: Option<String>,
    /// Wait for the result (`true`) or start a background job and return its `job_id` at once
    /// (`false`; poll `sim.status`, stop with `sim.cancel`). Default: `false` in the desktop app,
    /// whose window must never wait on a solve, else `true`.
    #[serde(default)]
    pub wait: Option<bool>,
}

/// Result returned by `sim.sweep`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimSweepResult {
    pub report: SweepReport,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.optimize`: search one to four user parameters within their bounds for the
/// design that best meets `objective` while respecting `constraints`. Every design is rebuilt and
/// solved in a copy of the design (the open design, its parameters and its undo history are never
/// changed); apply the best values with `parameters.change`.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimOptimizeParams {
    /// Identifier of the study to solve for each design.
    pub study_id: String,
    /// One to four numeric user parameters with their `[min, max]` bounds (in each parameter's
    /// own unit) and an optional starting value.
    pub variables: Vec<OptimizeVariable>,
    /// What to optimize (default `minimize_mass`).
    #[serde(default)]
    pub objective: OptimizeObjective,
    /// Optional limits every acceptable design must meet.
    #[serde(default)]
    pub constraints: OptimizeConstraints,
    /// Most designs to evaluate (2 to 60, default 24).
    #[serde(default)]
    pub max_evaluations: Option<u32>,
    /// Optional explicit path to the `fea-worker` executable.
    #[serde(default)]
    pub worker_bin: Option<String>,
    /// Optional explicit sidecar cache directory override.
    #[serde(default)]
    pub cache_dir: Option<String>,
    /// Wait for the result (`true`) or start a background job and return its `job_id` at once
    /// (`false`; poll `sim.status`, stop with `sim.cancel`). Default: `false` in the desktop app,
    /// whose window must never wait on a solve, else `true`.
    #[serde(default)]
    pub wait: Option<bool>,
}

/// Result returned by `sim.optimize`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimOptimizeResult {
    pub report: OptimizeReport,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// What a long `sim.*` command returns: its result when it waited, else the background job it started.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum SimOrJob<T> {
    /// The command waited for its result.
    Done(T),
    /// The command started a background job (`wait: false`, the desktop app's default).
    Started(SimJobStarted),
}

/// A background job's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SimJobState {
    /// Still running: poll `sim.status` again.
    Running,
    /// Finished: `result` is what the command returns when it waits.
    Done,
    /// Failed: `error` says why.
    Failed,
    /// Stopped by `sim.cancel` (or the panel's Stop).
    Cancelled,
}

/// The reply of a long `sim.*` command that started a background job.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimJobStarted {
    /// Pass to `sim.status` and `sim.cancel`.
    pub job_id: String,
    /// The command the job runs (`sim.solve`, `sim.converge`, `sim.sweep` or `sim.optimize`).
    pub command: String,
    pub study_id: String,
    /// Always `running`.
    pub status: SimJobState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.status`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimStatusParams {
    /// The job to report (from a `wait: false` reply). Omitted: the most recently started job.
    #[serde(default)]
    pub job_id: Option<String>,
}

/// Result returned by `sim.status`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimStatusResult {
    pub job_id: String,
    pub command: String,
    pub study_id: String,
    pub status: SimJobState,
    /// Time since the job started (to its end once finished), in milliseconds.
    pub elapsed_ms: u64,
    /// The latest stage the worker reported, while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<fx_fea_types::WireProgress>,
    /// Once `done`: the command's own reply, as if it had waited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// Once `failed`: why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}

/// Parameters for `sim.cancel`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SimCancelParams {
    /// The job to stop. Omitted: the most recently started job.
    #[serde(default)]
    pub job_id: Option<String>,
}

/// Result returned by `sim.cancel`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SimCancelResult {
    pub job_id: String,
    /// The job's state after the request: `cancelled`, or `done`/`failed` when it had already finished.
    pub status: SimJobState,
    /// Whether this request stopped a running job.
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_warnings: Vec<String>,
}
