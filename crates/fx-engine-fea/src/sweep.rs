//! Parametric design sweep (`sim.sweep`): solve one study at several values of one user
//! parameter and report the headline result of each design point.
//!
//! Every point is rebuilt in a scratch copy of the design ([`Session::scratch`]), so the open
//! design, its parameter values, its undo history and its saved state are never touched: the
//! sweep has nothing to restore. [`sweep_from_json`] runs the same sweep from a document's JSON,
//! so the panel can run it off the window thread.

use fx_fea_types::{FeaStudy, MAX_SWEEP_POINTS, MIN_SWEEP_POINTS, SafetyStatus, SweepPoint, SweepReport, WireAnalysisType, WireResultSummary};
use serde_json::{Value, json};
use solidcraft_doc::Document;
use solidcraft_engine::params::bad;
use solidcraft_engine::{Result, Session};

use crate::schema::{SimSweepParams, SimSweepResult};
use crate::worker::{CancelHandle, CompletedSolve, SolveFailure};
use crate::{
    PreparedStudy, default_exchange_tolerance, prepare_study, solve_error, solve_prepared, try_load_studies, validate_path_text, validate_study,
};

/// The sweep command's id.
pub(crate) const SWEEP_CMD: &str = "sim.sweep";
/// Largest magnitude a swept value may have.
const MAX_SWEEP_MAGNITUDE: f64 = 1e9;
/// Decimal places a swept value keeps, so a range's `0.30000000000000004` reads `0.3`.
const SWEEP_DECIMALS: usize = 9;
/// Units that mean "no unit" in a parameter's unit field.
const NO_UNIT: [&str; 2] = ["", "none"];
/// Extra modes requested per retry when an unfiltered modal solve returns only rigid-body modes
/// (each unconstrained rigid body contributes up to 6 rigid-body modes).
const MODAL_RETRY_STEP: u32 = 6;
/// Hard cap on modal all-rigid retry iterations (covers stepping from 1 up to [`crate::MAX_MODAL_MODES`]).
const MAX_MODAL_RETRIES: usize = (crate::MAX_MODAL_MODES as usize).div_ceil(MODAL_RETRY_STEP as usize);
/// Shell thickness error relative to the CAD wall and the corresponding static
/// bending deflection error. The mass ratio estimates thickness for a uniform wall.
const SHELL_THICKNESS_REL: f64 = 0.05;
const SHELL_DEFLECTION_REL: f64 = 0.10;
/// Prefix identifying per-point shell-vs-CAD mass mismatch warnings (used to avoid duplicating
/// per-point numbers across a multi-point report summary).
pub(crate) const SHELL_MASS_WARNING_PREFIX: &str = "CAD solid mass (";
/// Keep the measured displacement visible, with a separate qualification from peak stress.
pub(crate) const DISPLACEMENT_REVIEW_WARNING: &str =
    "Displacement is provisional. Check the model and solver warnings before using it to choose a design.";
pub(crate) const FREQUENCY_REVIEW_WARNING: &str =
    "The first natural frequency is provisional. Check the model and solver warnings before using it to choose a design.";

/// One user parameter a sweep may drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepParameter {
    pub name: String,
    pub expression: String,
    pub unit: String,
}

/// The design's numeric user parameters as `(name, expression, unit)`, in table order: the
/// parameters a sweep may drive. Text parameters are left out.
#[must_use]
pub fn list_user_parameters(doc: &Document) -> Vec<(String, String, String)> {
    user_parameters(doc).into_iter().map(|p| (p.name, p.expression, p.unit)).collect()
}

fn user_parameters(doc: &Document) -> Vec<SweepParameter> {
    user_parameter_values(doc).into_iter().map(|(p, _)| p).collect()
}

/// The design's numeric user parameters with each one's current value in its own unit (when it
/// evaluates), in table order.
#[must_use]
pub fn user_parameter_values(doc: &Document) -> Vec<(SweepParameter, Option<f64>)> {
    doc.param_completion_rows_with(None)
        .into_iter()
        .filter(|r| r.source == "user" && !r.read_only && r.text.is_none() && r.unit != solidcraft_doc::text_params::TEXT_UNIT)
        .map(|r| (SweepParameter { name: r.name, expression: r.expression, unit: r.unit }, r.display_value.filter(|v| v.is_finite())))
        .collect()
}

/// `value` rounded to [`SWEEP_DECIMALS`] places, `-0` read as `0`.
pub(crate) fn tidy(value: f64) -> f64 {
    let text = format!("{value:.SWEEP_DECIMALS$}");
    let tidied = text.parse::<f64>().unwrap_or(value);
    if tidied == 0.0 { 0.0 } else { tidied }
}

/// The expression a sweep gives the parameter for `value` in its `unit` (`12.5 mm`, or `3` for
/// a unitless parameter).
#[must_use]
pub fn sweep_expression(value: f64, unit: &str) -> String {
    let unit = unit.trim();
    if NO_UNIT.iter().any(|u| unit.eq_ignore_ascii_case(u)) { format!("{value}") } else { format!("{value} {unit}") }
}

/// The ordered values to sweep: `values` as given, else `steps` evenly spaced values from `min`
/// to `max` (both included). Exactly one of the two forms may be given.
///
/// # Errors
/// Both forms, neither, too few or too many values, `min >= max`, or a value that is not a
/// finite number of at most 1e9.
pub fn sweep_values(values: Option<&[f64]>, min: Option<f64>, max: Option<f64>, steps: Option<u32>) -> std::result::Result<Vec<f64>, String> {
    let finite = |v: f64| v.is_finite() && v.abs() <= MAX_SWEEP_MAGNITUDE;
    let range_given = min.is_some() || max.is_some() || steps.is_some();
    let out = match values {
        Some(_) if range_given => return Err("give either `values` or `min`, `max` and `steps`, not both".into()),
        Some(list) => {
            if !(MIN_SWEEP_POINTS..=MAX_SWEEP_POINTS).contains(&list.len()) {
                return Err(format!("`values` must list {MIN_SWEEP_POINTS} to {MAX_SWEEP_POINTS} values"));
            }
            if !list.iter().all(|v| finite(*v)) {
                return Err(format!("every value must be a finite number of at most {MAX_SWEEP_MAGNITUDE:e} in magnitude"));
            }
            list.iter().map(|v| tidy(*v)).collect::<Vec<f64>>()
        }
        None => {
            let (Some(lo), Some(hi)) = (min, max) else {
                return Err("give `values`, or `min` and `max` (and `steps`)".into());
            };
            if !finite(lo) || !finite(hi) {
                return Err(format!("`min` and `max` must be finite numbers of at most {MAX_SWEEP_MAGNITUDE:e} in magnitude"));
            }
            if lo >= hi {
                return Err("`min` must be less than `max`".into());
            }
            let steps = steps.ok_or("`steps` is required with `min` and `max`")?;
            let n = usize::try_from(steps).unwrap_or(usize::MAX);
            if !(MIN_SWEEP_POINTS..=MAX_SWEEP_POINTS).contains(&n) {
                return Err(format!("`steps` must be in {MIN_SWEEP_POINTS}..={MAX_SWEEP_POINTS}"));
            }
            let last = f64::from(steps - 1);
            (0..steps).map(|i| if i + 1 == steps { tidy(hi) } else { tidy(lo + (hi - lo) * f64::from(i) / last) }).collect()
        }
    };
    let mut distinct = out.clone();
    distinct.sort_by(f64::total_cmp);
    distinct.dedup();
    if distinct.len() != out.len() {
        return Err("every swept value must differ from the others".into());
    }
    Ok(out)
}

/// What a sweep runs: the study and the parameter, read from the design.
struct SweepPlan {
    study: FeaStudy,
    parameter: SweepParameter,
}

/// The stored, valid study `study_id` and the sweepable user parameter `parameter` of `doc`.
fn plan(doc: &Document, study_id: &str, parameter: &str) -> std::result::Result<SweepPlan, String> {
    if study_id.trim().is_empty() {
        return Err("`study_id` must not be empty".into());
    }
    if parameter.trim().is_empty() {
        return Err("`parameter` must not be empty".into());
    }
    let study = try_load_studies(doc)?.studies.into_iter().find(|st| st.id == study_id).ok_or_else(|| format!("no study `{study_id}`"))?;
    validate_study(SWEEP_CMD, &study).map_err(|e| e.to_string())?;
    let parameter = user_parameters(doc)
        .into_iter()
        .find(|p| p.name == parameter)
        .ok_or_else(|| format!("no numeric user parameter `{parameter}` (parameters.list with filter `user`)"))?;
    Ok(SweepPlan { study, parameter })
}

/// The design's mass over the prepared bodies: each body's CAD volume (a single body's meshed
/// volume when the kernel gave none) times its density. `None` when any density or volume is
/// missing, non-finite or non-positive.
pub(crate) fn study_mass_kg(prepared: &PreparedStudy, summary: &WireResultSummary) -> Option<f64> {
    let single = prepared.rest.is_empty();
    let mut total = 0.0;
    for body in prepared.bodies() {
        let volume = body.adapted.geometry.cad_volume_m3.or_else(|| single.then_some(summary.mesh_volume_m3))?;
        let density = body.material.density_kg_m3?;
        if !volume.is_finite() || volume <= 0.0 || !density.is_finite() || density <= 0.0 {
            return None;
        }
        total += volume * density;
    }
    (total.is_finite() && total > 0.0).then_some(total)
}

/// Whether `study` (or any body in a multi-body study) uses a thin-wall shell idealization.
pub(crate) fn has_shell_idealization(study: &FeaStudy) -> bool {
    study.shell.is_some() || study.bodies.iter().any(|b| b.shell.is_some())
}

/// Modeled solver/shell mass (kg), distinct from CAD solid [`study_mass_kg`] when the structural
/// model uses a thin-wall shell thickness or when a modal solve directly reports its assembled
/// mass matrix total (`summary.modal.total_mass_kg`).
///
/// A static shell's mass is the worker's own: it reports the shell's volume as
/// `mesh_volume_m3` (its shell mesh's area times the thickness), so this is that times the
/// density, whatever faces it meshed (both skins of a wall, picked by mistake, count twice in the
/// model as well, and the worker warns about that). `None` when the worker cannot have modeled
/// a shell: no faces picked (the worker refuses that) or an assembly (shells are single-body only).
pub(crate) fn study_modeled_mass_kg(study: &FeaStudy, prepared: &PreparedStudy, summary: &WireResultSummary) -> Option<f64> {
    if let Some(modal_mass) = summary.modal.as_ref().map(|m| m.total_mass_kg).filter(|m| m.is_finite() && *m > 0.0) {
        return Some(modal_mass);
    }
    if !has_shell_idealization(study) || study.is_multibody() || !prepared.rest.is_empty() {
        return None;
    }
    let shell = study.shell.as_ref()?;
    if !(shell.thickness_m.is_finite() && shell.thickness_m > 0.0) || shell.face_names.is_empty() {
        return None;
    }
    let density = prepared.primary.material.density_kg_m3.filter(|d| d.is_finite() && *d > 0.0)?;
    let volume = Some(summary.mesh_volume_m3).filter(|v| v.is_finite() && *v > 0.0)?;
    let total = volume * density;
    (total.is_finite() && total > 0.0).then_some(total)
}

/// Append `warning` to `warnings` if non-empty and not already present.
pub(crate) fn push_unique_warning(warnings: &mut Vec<String>, warning: String) {
    if !warning.is_empty() && !warnings.iter().any(|existing| existing == &warning) {
        warnings.push(warning);
    }
}

/// Whether a completed solve relied on provisional assumptions (fallback material, inferred face
/// bindings, unsettled / indicative CFD airflow, or a fixed-thickness shell whose modeled mass
/// diverges from the CAD solid mass) rather than fully verified inputs.
pub(crate) fn is_provisional_solve(
    study: &FeaStudy,
    prepared: &PreparedStudy,
    completed: &CompletedSolve,
    cad_mass: Option<f64>,
    modeled_mass: Option<f64>,
) -> bool {
    let fallback_material = prepared.bodies().any(|b| b.material_fallback)
        || completed.summary.warnings.iter().any(|w| w.contains("has no CAD material") || w.contains("solved with the fallback"));
    let inferred_faces = !prepared.inferred_face_warnings.is_empty() || !completed.inferred_face_warnings.is_empty();
    let unsettled_cfd = completed.summary.cfd.as_ref().is_some_and(|c| !c.steady_converged || c.solid_temperature_indicative());
    let decoupled_shell = shell_mass_mismatch_rel(study, cad_mass, modeled_mass).is_some();
    fallback_material || inferred_faces || unsettled_cfd || decoupled_shell
}

/// Return the difference as a fraction of the larger mass for display. The decision
/// uses the CAD wall as reference. Static bending deflection scales as 1/thickness³.
pub(crate) fn shell_mass_mismatch_rel(study: &FeaStudy, cad_mass: Option<f64>, modeled_mass: Option<f64>) -> Option<f64> {
    if !has_shell_idealization(study) {
        return None;
    }
    let (Some(cad), Some(modeled)) = (cad_mass, modeled_mass) else {
        return None;
    };
    if !cad.is_finite() || !modeled.is_finite() || cad <= 0.0 || modeled <= 0.0 {
        return None;
    }
    let thickness_off = !(1.0 - SHELL_THICKNESS_REL..=1.0 + SHELL_THICKNESS_REL).contains(&(modeled / cad));
    let ratio = cad / modeled;
    let bending_off = study.analysis.is_static() && (ratio * ratio * ratio - 1.0).abs() > SHELL_DEFLECTION_REL;
    (thickness_off || bending_off).then_some((cad - modeled).abs() / cad.max(modeled))
}

/// Collect body-specific fallback-material, inferred-face, solver, unsettled-airflow, and
/// shell-vs-CAD mass mismatch warnings for a solved design point.
pub(crate) fn collect_point_warnings(
    study: &FeaStudy,
    prepared: &PreparedStudy,
    completed: &CompletedSolve,
    cad_mass: Option<f64>,
    modeled_mass: Option<f64>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for w in crate::fallback_material_warnings(prepared.bodies()) {
        push_unique_warning(&mut warnings, w);
    }
    for w in prepared.inferred_face_warnings.iter().chain(completed.inferred_face_warnings.iter()) {
        push_unique_warning(&mut warnings, w.clone());
    }
    for w in &completed.summary.warnings {
        push_unique_warning(&mut warnings, w.clone());
    }
    if let Some(c) = completed.summary.cfd.as_ref().filter(|c| !c.steady_converged) {
        let already_noted = warnings.iter().any(|w| {
            let lower = w.to_ascii_lowercase();
            lower.contains("not converged") || lower.contains("did not converge") || lower.contains("unsettled flow")
        });
        if !already_noted {
            let subject = if c.time_averaged() == Some(true) { "CFD time averages" } else { "CFD results" };
            push_unique_warning(&mut warnings, format!("{subject} did not converge (unsettled flow)"));
        }
    }
    if let (Some(cad), Some(modeled), Some(rel)) = (cad_mass, modeled_mass, shell_mass_mismatch_rel(study, cad_mass, modeled_mass)) {
        push_unique_warning(
            &mut warnings,
            format!(
                "{SHELL_MASS_WARNING_PREFIX}{cad:.4} kg) differs from fixed-thickness shell modeled mass ({modeled:.4} kg) by {:.1}% of the larger mass. Varying the CAD wall thickness can change `mass_kg` while the shell section keeps its original thickness.",
                rel * 100.0
            ),
        );
    }
    warnings
}

/// Aggregate warnings across all sweep points into a report-level list, deduplicating verbatim
/// warnings and collapsing varying per-point shell-mass numbers into one clear summary notice.
pub(crate) fn aggregate_sweep_warnings(study: &FeaStudy, points: &[SweepPoint]) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut shell_warnings: Vec<&str> = Vec::new();
    let mut max_shell_rel = 0.0_f64;
    for pt in points {
        if let Some(rel) = shell_mass_mismatch_rel(study, pt.mass_kg, pt.modeled_mass_kg) {
            max_shell_rel = max_shell_rel.max(rel);
        }
        for w in &pt.warnings {
            if w.starts_with(SHELL_MASS_WARNING_PREFIX) {
                if !shell_warnings.contains(&w.as_str()) {
                    shell_warnings.push(w.as_str());
                }
            } else {
                push_unique_warning(&mut warnings, w.clone());
            }
        }
    }
    if shell_warnings.len() == 1 {
        if let Some(only) = shell_warnings.first() {
            push_unique_warning(&mut warnings, (*only).to_owned());
        }
    } else if shell_warnings.len() > 1 {
        push_unique_warning(
            &mut warnings,
            format!(
                "CAD solid mass (`mass_kg`) differs from fixed-thickness shell modeled mass (`modeled_mass_kg`) by up to {:.1}% of the larger mass across swept points. Varying the CAD wall thickness can leave the shell thickness unchanged.",
                max_shell_rel * 100.0
            ),
        );
    }
    warnings
}

/// A finite metric, else none.
fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// A finite, non-negative metric (displacement magnitude or von Mises stress), else none.
fn non_negative(v: f64) -> Option<f64> {
    (v.is_finite() && v >= 0.0).then_some(v)
}

/// Copy of `study` prepared for extracting the unfiltered fundamental natural frequency: normalizes
/// any modal frequency window (`min_hz`, including `+0.0` / `-0.0`, and `max_hz`) to `None` so
/// display filters cannot hide low elastic modes, drop negative rigid-body eigenvalues, clip a
/// rising fundamental, or split the metric cache key.
pub(crate) fn unfiltered_modal_study(study: &FeaStudy) -> FeaStudy {
    let mut solve_study = study.clone();
    if let WireAnalysisType::Modal { min_hz, max_hz, .. } = &mut solve_study.analysis {
        *min_hz = None;
        *max_hz = None;
    }
    solve_study
}

/// First non-rigid elastic natural frequency (Hz) from an unfiltered modal summary. Fails closed
/// (`None`) if `study` carries any modal frequency filter (`min_hz` or `max_hz`), if any returned
/// mode frequency is non-finite, if no non-rigid mode is present, or if the first non-rigid mode
/// is non-positive.
fn unfiltered_first_freq_hz(study: &FeaStudy, summary: &WireResultSummary) -> Option<f64> {
    if matches!(study.analysis, WireAnalysisType::Modal { min_hz: Some(_), .. } | WireAnalysisType::Modal { max_hz: Some(_), .. }) {
        return None;
    }
    let modal = summary.modal.as_ref()?;
    if modal.modes.iter().any(|mode| !mode.frequency_hz.is_finite()) {
        return None;
    }
    let first_elastic = modal.modes.iter().find(|mode| !mode.is_rigid_body)?;
    (first_elastic.frequency_hz > 0.0).then_some(first_elastic.frequency_hz)
}

/// When a modal result returned at least one mode and every returned mode is a finite rigid-body
/// mode, returns how many modes were returned.
fn all_rigid_mode_count(summary: &WireResultSummary) -> Option<usize> {
    let modal = summary.modal.as_ref()?;
    if modal.modes.is_empty() {
        return None;
    }
    modal.modes.iter().all(|mode| mode.is_rigid_body && mode.frequency_hz.is_finite()).then_some(modal.modes.len())
}

/// Solve `solve_study` (already normalized by [`unfiltered_modal_study`]) and, when an unfiltered
/// modal solve returns only rigid-body modes, step up the requested mode count in bounded,
/// cancel-aware retries until an elastic mode is found, [`crate::MAX_MODAL_MODES`] is reached, or
/// the solver makes no further mode-count progress.
fn solve_modal_with_retries(
    mut solve_study: FeaStudy,
    cancel: Option<&CancelHandle>,
    mut solve_once: impl FnMut(&FeaStudy) -> std::result::Result<CompletedSolve, SolveFailure>,
) -> std::result::Result<(FeaStudy, CompletedSolve), SolveFailure> {
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err(SolveFailure::cancelled());
    }
    let mut completed = solve_once(&solve_study)?;
    let mut prev_returned: Option<usize> = None;
    let mut retries = 0usize;
    while let WireAnalysisType::Modal { modes, min_hz: None, max_hz: None } = solve_study.analysis {
        if unfiltered_first_freq_hz(&solve_study, &completed.summary).is_some() {
            break;
        }
        let Some(returned) = all_rigid_mode_count(&completed.summary) else {
            break;
        };
        let requested = usize::try_from(modes).unwrap_or(usize::MAX);
        if returned < requested || prev_returned.is_some_and(|prev| returned <= prev) {
            break;
        }
        let next_modes = modes.saturating_add(MODAL_RETRY_STEP).min(crate::MAX_MODAL_MODES);
        if next_modes <= modes || retries >= MAX_MODAL_RETRIES {
            break;
        }
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Err(SolveFailure::cancelled());
        }
        prev_returned = Some(returned);
        retries += 1;
        solve_study.analysis = WireAnalysisType::Modal { modes: next_modes, min_hz: None, max_hz: None };
        completed = solve_once(&solve_study)?;
    }
    Ok((solve_study, completed))
}

/// Prepare and solve `study` for sweep/optimization headline metrics, solving modal studies
/// without frequency filters so `first_freq_hz` always reflects the true unfiltered fundamental.
/// Independently of any display filters on the stored study, if a free or partly supported modal
/// study returns only rigid-body modes, retries with larger mode counts up to
/// [`crate::MAX_MODAL_MODES`] while making progress and not cancelled.
pub(crate) fn solve_for_metrics(
    doc_json: &str,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    cancel: Option<&CancelHandle>,
) -> std::result::Result<(FeaStudy, PreparedStudy, CompletedSolve), SolveFailure> {
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err(SolveFailure::cancelled());
    }
    let solve_study = unfiltered_modal_study(study);
    let prepared = prepare_study(doc_json, &solve_study, default_exchange_tolerance(), worker_bin, cancel)?;
    let (solve_study, completed) = solve_modal_with_retries(solve_study, cancel, |candidate| {
        solve_prepared(&prepared, candidate, worker_bin, cache_dir, false, false, cancel, None)
    })?;
    Ok((solve_study, prepared, completed))
}

/// Fill `point`'s headline metrics, warnings, modeled mass, and provisional flag from a completed
/// solve of `study`.
pub(crate) fn record_metrics(point: &mut SweepPoint, study: &FeaStudy, prepared: &PreparedStudy, completed: &CompletedSolve) {
    let summary = &completed.summary;
    point.solve_hash = Some(completed.staleness.solve_hash.clone());
    point.mass_kg = study_mass_kg(prepared, summary);
    point.modeled_mass_kg = study_modeled_mass_kg(study, prepared, summary);
    match study.analysis {
        WireAnalysisType::Static | WireAnalysisType::ThermalStress { .. } | WireAnalysisType::NonlinearStatic { .. } => {
            point.max_displacement_m = non_negative(summary.max_displacement_m);
            // Missing legacy stress flags default to false. Only a displacement check
            // can clear displacement, irrespective of yield strength or local stress.
            point.displacement_requires_review = summary.displacement_requires_review;
            point.max_von_mises_pa = non_negative(summary.max_von_mises_pa);
            // Keep complete static estimates available for screening. The assessment records
            // that this point has no independent refinement evidence.
            let assessment = crate::safety_assessment(summary, None);
            point.min_safety_factor = assessment.diagnostic_safety_factor.filter(|_| assessment.status == SafetyStatus::Diagnostic);
            point.safety_assessment = Some(assessment);
        }
        WireAnalysisType::TopologyOpt { .. } => {
            // The layout's stresses are scaled by the density; only the final shape's own
            // displacement stands for a part.
            let shape = summary.topology.as_ref().and_then(|t| t.final_shape.as_ref());
            point.max_displacement_m = shape.and_then(|s| non_negative(s.max_displacement_m));
            point.safety_assessment = Some(crate::safety_assessment(summary, None));
        }
        WireAnalysisType::Harmonic { .. } => {
            point.max_displacement_m = summary.harmonic.as_ref().and_then(|h| non_negative(h.peak_amplitude_m));
        }
        WireAnalysisType::DropTest { .. } => {
            // A single impact run can never supply a decision metric, even on a cache hit.
            point.min_safety_factor = None;
            point.safety_assessment = Some(crate::safety_assessment(summary, None));
            point.max_displacement_m = summary.drop_test.as_ref().and_then(|d| non_negative(d.peak_displacement_m));
            point.max_von_mises_pa = summary.drop_test.as_ref().and_then(|d| non_negative(d.peak_von_mises_pa));
        }
        WireAnalysisType::RandomVibration { .. } => {
            // The conservative 3σ peak response.
            point.safety_assessment = Some(crate::safety_assessment(summary, None));
            point.max_displacement_m = summary.psd.as_ref().and_then(|p| non_negative(p.max_disp_3sigma_m));
            point.max_von_mises_pa = summary.psd.as_ref().and_then(|p| non_negative(p.max_von_mises_3sigma_pa));
        }
        WireAnalysisType::Modal { .. }
        | WireAnalysisType::Buckle { .. }
        | WireAnalysisType::Thermal
        | WireAnalysisType::TransientThermal { .. }
        | WireAnalysisType::CfdFlow { .. } => {}
    }
    point.first_freq_hz = unfiltered_first_freq_hz(study, summary);
    point.frequency_requires_review = summary.modal.as_ref().and_then(|m| m.frequency_requires_review);
    point.critical_blf = summary.buckling.as_ref().and_then(|b| {
        if b.modes.iter().any(|m| !m.load_factor.is_finite()) {
            return None;
        }
        b.modes.iter().map(|m| m.load_factor).find(|lf| *lf > 0.0)
    });
    // A transient's summary maximum is the end time's: the hottest over all saved times only
    // comes from a worker that reports it (a cooling part's is its start), never assumed.
    let transient = summary.transient_thermal.as_ref();
    point.final_temperature_c = transient.map(|t| t.max_temperature_c).and_then(finite);
    point.max_temperature_c = match transient {
        Some(t) => t.overall_max_temperature_c.and_then(finite),
        None => summary
            .thermal
            .as_ref()
            .map(|t| t.max_temperature_c)
            // A conjugate heat transfer study's hottest point is in the solid.
            .or_else(|| summary.cfd.as_ref().and_then(|c| c.max_solid_temperature_c))
            .and_then(finite),
    };
    if study.analysis.is_drop_test() != summary.drop_test.is_some() {
        let reason = "The drop test data does not match the requested analysis.".to_owned();
        point.min_safety_factor = None;
        point.safety_assessment =
            Some(fx_fea_types::SafetyAssessment { status: SafetyStatus::Unavailable, reason: reason.clone(), diagnostic_safety_factor: None });
        point.error = Some(reason);
    } else if let Some(why) = load_factor_mismatch(study, summary) {
        // The load-dependent results are at another load than the other points': never rank
        // them as the full load. The mass does not depend on the load, so it stays.
        point.max_displacement_m = None;
        point.displacement_requires_review = None;
        point.max_von_mises_pa = None;
        point.min_safety_factor = None;
        if let Some(assessment) = &mut point.safety_assessment {
            assessment.status = SafetyStatus::Unavailable;
            assessment.reason.clone_from(&why);
        }
        point.error = Some(why);
    }
    point.warnings = collect_point_warnings(study, prepared, completed, point.mass_kg, point.modeled_mass_kg);
    point.provisional_feasibility = point.error.is_none() && is_provisional_solve(study, prepared, completed, point.mass_kg, point.modeled_mass_kg);
}

/// A sweep exposes every structural metric. Optimization instead checks only the metrics
/// selected by its objective and constraints.
fn record_sweep_metrics(point: &mut SweepPoint, study: &FeaStudy, prepared: &PreparedStudy, completed: &CompletedSolve) {
    record_metrics(point, study, prepared, completed);
    if point.error.is_some() {
        return;
    }
    if matches!(study.analysis, WireAnalysisType::Static | WireAnalysisType::ThermalStress { .. } | WireAnalysisType::NonlinearStatic { .. })
        && point.displacement_requires_review != Some(false)
    {
        point.provisional_feasibility = true;
        push_unique_warning(&mut point.warnings, DISPLACEMENT_REVIEW_WARNING.into());
    }
    if study.analysis.is_modal() && point.frequency_requires_review != Some(false) {
        point.provisional_feasibility = true;
        push_unique_warning(&mut point.warnings, FREQUENCY_REVIEW_WARNING.into());
    }
    if let Some(assessment) = &point.safety_assessment
        && assessment.status != SafetyStatus::Converged
    {
        point.provisional_feasibility = true;
        push_unique_warning(&mut point.warnings, assessment.reason.clone());
    }
}

/// Whether a nonlinear solve reached its positive target within the worker's tolerances.
/// The allowed undershoot is 1e-4 and overshoot is 1e-3 of the larger of one and the target.
#[must_use]
pub fn load_factor_matches(reached: f64, target: f64) -> bool {
    let scale = target.max(1.0);
    reached.is_finite() && target.is_finite() && target > 0.0 && reached >= target - 1e-4 * scale && reached <= target + 1e-3 * scale
}

/// Why a nonlinear static result is not comparable with results at the requested load: the
/// load factor it reached is short of, or past, the one the study asked for (the end of the
/// arc-length continuation, otherwise the full load, λ = 1), or it does not say which it reached.
/// The tolerances are the worker's own (short by more than 1e-4, past by more than 1e-3, of
/// `max(|target|, 1)`), and its warning, when it gave one, is carried along.
pub(crate) fn load_factor_mismatch(study: &FeaStudy, summary: &WireResultSummary) -> Option<String> {
    let WireAnalysisType::NonlinearStatic { arc_length, .. } = &study.analysis else {
        return None;
    };
    let target = arc_length.as_ref().map_or(1.0, |a| a.max_load_factor);
    let Some(reached) = summary.nonlinear.as_ref().map(|n| n.final_load_factor) else {
        return Some("the nonlinear result does not report the load factor it reached, so it cannot be compared with the other designs".into());
    };
    if load_factor_matches(reached, target) {
        return None;
    }
    let how = if reached > target { "went past" } else { "stopped short of" };
    let mut why = format!(
        "the nonlinear solve {how} the requested load: it reached load factor λ = {reached:.4} of λ = {target:.4}, so its displacement, stress and safety factor are not comparable with full-load designs"
    );
    if let Some(warning) = summary.warnings.iter().find(|w| w.contains("load factor") && !w.starts_with("the nonlinear solve ")) {
        why = format!("{why} (worker: {warning})");
    }
    Some(why)
}

/// Why the features that failed a parameter change failed, if any did.
pub(crate) fn rebuild_errors(reply: &Value) -> Option<String> {
    let errors = reply.get("errors")?.as_array()?;
    let lines: Vec<String> = errors
        .iter()
        .map(|e| {
            let feature = e.get("feature").and_then(Value::as_str).unwrap_or("feature");
            let why = e.get("error").and_then(Value::as_str).unwrap_or("failed");
            format!("{feature}: {why}")
        })
        .collect();
    (!lines.is_empty()).then(|| format!("rebuild failed: {}", lines.join("; ")))
}

/// One design point, in a fresh scratch copy of `base`. `Ok` carries the point (perhaps failed);
/// `Err` stops the whole sweep (cancelled).
fn sweep_point(
    base: &Session,
    plan: &SweepPlan,
    value: f64,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    cancel: Option<&CancelHandle>,
) -> std::result::Result<SweepPoint, SolveFailure> {
    let expression = sweep_expression(value, &plan.parameter.unit);
    let mut trial = base.scratch();
    match trial.execute("parameters.change", &json!({"name": plan.parameter.name, "expression": expression})) {
        Ok(reply) => {
            if let Some(why) = rebuild_errors(&reply) {
                return Ok(SweepPoint::failed(value, expression, why));
            }
        }
        Err(e) => return Ok(SweepPoint::failed(value, expression, e.to_string())),
    }
    let doc_json = trial.doc.to_json();
    drop(trial);
    let solved = solve_for_metrics(&doc_json, &plan.study, worker_bin, cache_dir, cancel);
    match solved {
        Ok((solve_study, prepared, completed)) => {
            let mut point = SweepPoint::new(value, expression);
            record_sweep_metrics(&mut point, &solve_study, &prepared, &completed);
            Ok(point)
        }
        Err(fail) if fail.is_cancelled() => Err(fail),
        Err(fail) => Ok(SweepPoint::failed(value, expression, fail.to_string())),
    }
}

/// Sweep `plan` over `values` on copies of `base`. A missing worker stops the sweep before its
/// first point; a point that fails to rebuild, mesh or solve is recorded and the sweep goes on.
fn run_plan(
    base: &Session,
    plan: SweepPlan,
    values: &[f64],
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    cancel: Option<&CancelHandle>,
    mut on_point: Option<&mut dyn FnMut(usize, &SweepPoint)>,
) -> std::result::Result<SweepReport, SolveFailure> {
    #[cfg(not(target_arch = "wasm32"))]
    crate::worker::require_worker_info(worker_bin)?;
    let mut points = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Err(SolveFailure::cancelled());
        }
        let point = sweep_point(base, &plan, *value, worker_bin, cache_dir, cancel)?;
        if let Some(report) = on_point.as_mut() {
            report(index, &point);
        }
        points.push(point);
    }
    let warnings = aggregate_sweep_warnings(&plan.study, &points);
    let provisional_feasibility = points.iter().any(|p| p.provisional_feasibility);
    Ok(SweepReport {
        study_id: plan.study.id,
        parameter: plan.parameter.name,
        unit: plan.parameter.unit,
        original_expression: plan.parameter.expression,
        points,
        warnings,
        provisional_feasibility,
    })
}

/// A sweep request: what to sweep and where the worker and cache are.
#[derive(Debug, Clone, Default)]
pub struct SweepRequest {
    pub study_id: String,
    pub parameter: String,
    /// The values to sweep (see [`sweep_values`]).
    pub values: Vec<f64>,
    pub worker_bin: Option<String>,
    pub cache_dir: Option<String>,
}

/// Run a sweep on the design `doc_json` (a [`Document::to_json`]), safe off the window thread.
/// `on_point` hears each finished point with its index.
///
/// # Errors
/// An unreadable design, an unknown study or parameter, values [`sweep_values`] refuses, a
/// missing worker, or cancellation. Failed design points are not errors: they carry `error`.
pub fn sweep_from_json(
    doc_json: &str,
    request: &SweepRequest,
    cancel: Option<&CancelHandle>,
    on_point: Option<&mut dyn FnMut(usize, &SweepPoint)>,
) -> std::result::Result<SweepReport, String> {
    let values = sweep_values(Some(&request.values), None, None, None)?;
    let doc = Document::from_json(doc_json).map_err(|e| format!("the design could not be read: {e}"))?;
    let plan = plan(&doc, &request.study_id, &request.parameter)?;
    let base = Session::new(doc);
    run_plan(&base, plan, &values, request.worker_bin.as_deref(), request.cache_dir.as_deref(), cancel, on_point).map_err(|f| f.to_string())
}

/// `sim.sweep`: the open design is only read.
pub(crate) fn run_sweep(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimSweepParams = crate::parse_params(SWEEP_CMD, p)?;
    if params.study_id.trim().is_empty() {
        return Err(bad(SWEEP_CMD, "`study_id` must not be empty"));
    }
    if params.parameter.trim().is_empty() {
        return Err(bad(SWEEP_CMD, "`parameter` must not be empty"));
    }
    for (field, path) in [("worker_bin", &params.worker_bin), ("cache_dir", &params.cache_dir)] {
        if let Some(path) = path {
            validate_path_text(SWEEP_CMD, field, path)?;
        }
    }
    let values = sweep_values(params.values.as_deref(), params.min, params.max, params.steps).map_err(|e| bad(SWEEP_CMD, e))?;
    let plan = plan(&s.doc, &params.study_id, &params.parameter).map_err(|e| bad(SWEEP_CMD, e))?;
    if !crate::jobs::resolve_wait(params.wait) {
        let (doc_json, study_id) = (s.doc.to_json(), plan.study.id.clone());
        let request = SweepRequest {
            study_id: params.study_id,
            parameter: params.parameter,
            values,
            worker_bin: params.worker_bin,
            cache_dir: params.cache_dir,
        };
        return crate::start_job(SWEEP_CMD, &study_id, move |cancel, progress| {
            let count = request.values.len();
            let mut on_point = |index: usize, _: &SweepPoint| crate::jobs::design_progress(progress, index, count);
            let report = sweep_from_json(&doc_json, &request, Some(cancel), Some(&mut on_point))?;
            let reply = serde_json::to_value(SimSweepResult { report, param_warnings: Vec::new() }).map_err(|e| e.to_string())?;
            Ok(crate::jobs::JobDone { reply, completed: None })
        });
    }
    let report = run_plan(s, plan, &values, params.worker_bin.as_deref(), params.cache_dir.as_deref(), None, None)
        .map_err(|fail| solve_error(SWEEP_CMD, &fail))?;
    crate::reply(SWEEP_CMD, SimSweepResult { report, param_warnings: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use solidcraft_engine::schema::ParamCheck;

    const NO_WORKER: &str = "/nonexistent/fx-fea-sweep-unit/fea-worker";

    /// A 100 × 10 × 10 mm bar named `Bar` whose length is the user parameter `len`.
    fn bar_session() -> Session {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("parameters.add", &json!({"name": "len", "expression": "100 mm"})).unwrap();
        s.execute("solid.box", &json!({"length": "len", "width": 10, "height": 10, "corner": [0, 0, 0], "body_name": "Bar"})).unwrap();
        s
    }

    fn swept_session() -> Session {
        let mut s = bar_session();
        s.execute("parameters.add", &json!({"name": "width", "expression": "10 mm"})).unwrap();
        s.execute("parameters.add", &json!({"name": "count", "expression": "3", "unit": ""})).unwrap();
        s.execute("parameters.add", &json!({"name": "label", "expression": "ABC", "unit": "text"})).unwrap();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar"})).unwrap();
        s
    }

    #[test]
    fn load_targets_accept_worker_tolerances_and_reject_invalid_or_partial_results() {
        for target in [0.5_f64, 1.0, 2.0] {
            let scale = target.max(1.0);
            assert!(load_factor_matches(target - 1e-4 * scale, target));
            assert!(load_factor_matches(target + 1e-3 * scale, target));
            assert!(!load_factor_matches(target - 1.01e-4 * scale, target));
            assert!(!load_factor_matches(target + 1.01e-3 * scale, target));
        }
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.0] {
            assert!(!load_factor_matches(invalid, 1.0));
            assert!(!load_factor_matches(1.0, invalid));
        }
    }

    #[test]
    fn list_user_parameters_reads_numeric_user_parameters() {
        let s = swept_session();
        let listed = list_user_parameters(&s.doc);
        let expected = [("len", "100 mm", "mm"), ("width", "10 mm", "mm"), ("count", "3", "")];
        let expected: Vec<(String, String, String)> = expected.iter().map(|(n, e, u)| ((*n).to_owned(), (*e).to_owned(), (*u).to_owned())).collect();
        assert_eq!(listed, expected);
        assert!(list_user_parameters(&solidcraft_engine_app::session().doc).is_empty());
    }

    #[test]
    fn sweep_values_and_expressions() {
        assert_eq!(sweep_values(Some(&[3.0, 1.0]), None, None, None).unwrap(), vec![3.0, 1.0]);
        assert_eq!(sweep_values(None, Some(0.1), Some(0.3), Some(3)).unwrap(), vec![0.1, 0.2, 0.3]);
        assert_eq!(sweep_values(None, Some(-1.0), Some(1.0), Some(5)).unwrap(), vec![-1.0, -0.5, 0.0, 0.5, 1.0]);
        let range = sweep_values(None, Some(5.0), Some(20.0), Some(25)).unwrap();
        assert_eq!((range.len(), range[0], range[24]), (25, 5.0, 20.0));
        assert_eq!(sweep_expression(12.5, "mm"), "12.5 mm");
        assert_eq!(sweep_expression(3.0, ""), "3");
        assert_eq!(sweep_expression(3.0, "none"), "3");
        assert_eq!(sweep_expression(45.0, " deg "), "45 deg");
        assert_eq!(sweep_expression(1e-7, "m"), "0.0000001 m");
    }

    #[test]
    fn sweep_refuses_hostile_params_without_touching_the_design() {
        let mut s = swept_session();
        let (doc_before, undo_before, dirty_before) = (s.doc.to_json(), s.undo.len(), s.is_dirty());
        let base = json!({"study_id": "bar", "parameter": "width", "worker_bin": NO_WORKER});
        let with = |patch: Value| {
            let mut p = base.clone();
            if let (Some(p), Some(patch)) = (p.as_object_mut(), patch.as_object()) {
                for (k, v) in patch {
                    if v.is_null() {
                        p.remove(k);
                    } else {
                        p.insert(k.clone(), v.clone());
                    }
                }
            }
            p
        };
        let hostile = [
            json!({"min": 1.0, "max": 5.0, "steps": 1}),
            json!({"min": 1.0, "max": 5.0, "steps": 99}),
            json!({"min": 1.0, "max": 5.0, "steps": 0}),
            json!({"min": 5.0, "max": 5.0, "steps": 3}),
            json!({"min": 6.0, "max": 5.0, "steps": 3}),
            json!({"min": 1.0, "max": 5.0}),
            json!({"min": 1.0, "steps": 3}),
            json!({"min": 1e300, "max": 1e301, "steps": 3}),
            json!({"values": [1.0]}),
            json!({"values": []}),
            json!({"values": (0..26).map(f64::from).collect::<Vec<_>>()}),
            json!({"values": [1.0, 1.0]}),
            json!({"values": [1.0, "NaN"]}),
            json!({"values": [1.0, 2.0], "min": 1.0, "max": 2.0, "steps": 2}),
            json!({"values": [1.0, 2.0], "steps": 2}),
            json!({}),
            json!({"values": [1.0, 2.0], "parameter": "nope"}),
            json!({"values": [1.0, 2.0], "parameter": "label"}),
            json!({"values": [1.0, 2.0], "parameter": ""}),
            json!({"values": [1.0, 2.0], "study_id": "ghost"}),
            json!({"values": [1.0, 2.0], "study_id": "  "}),
            json!({"values": [1.0, 2.0], "study_id": null}),
            json!({"values": [1.0, 2.0], "bogus": true}),
            json!({"values": [1.0, 2.0], "worker_bin": "bad\u{0}path"}),
            json!({"values": "1, 2"}),
            json!({"steps": -3, "min": 0.0, "max": 1.0}),
        ];
        for patch in hostile {
            let params = with(patch.clone());
            let err = s.execute("sim.sweep", &params);
            assert!(err.is_err(), "accepted hostile sweep {patch}");
        }
        // NaN never reaches the command from JSON, but the value check refuses it too.
        assert!(sweep_values(Some(&[1.0, f64::NAN]), None, None, None).is_err());
        assert!(sweep_values(None, Some(f64::NEG_INFINITY), Some(1.0), Some(3)).is_err());
        assert!(sweep_values(None, Some(0.0), Some(f64::NAN), Some(3)).is_err());

        // A valid sweep with no worker stops before the first point.
        let err = s.execute("sim.sweep", &with(json!({"values": [8.0, 12.0]}))).unwrap_err().to_string();
        assert!(err.contains("fea-worker"), "{err}");
        let err = s.execute("sim.sweep", &with(json!({"min": 8.0, "max": 12.0, "steps": 3}))).unwrap_err().to_string();
        assert!(err.contains("fea-worker"), "{err}");

        assert_eq!(s.doc.to_json(), doc_before, "a sweep must never change the design");
        assert_eq!((s.undo.len(), s.is_dirty()), (undo_before, dirty_before), "a sweep must never add undo steps or dirty the design");
    }

    #[test]
    fn sweep_points_rebuild_in_scratch_copies_and_leave_the_design_alone() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar"})).unwrap();
        let (doc_before, undo_before, dirty_before) = (s.doc.to_json(), s.undo.len(), s.is_dirty());
        let plan = plan(&s.doc, "bar", "len").unwrap();
        assert_eq!((plan.parameter.expression.as_str(), plan.parameter.unit.as_str()), ("100 mm", "mm"));

        // Each point changes the parameter in its own scratch copy (the bar really is 80 or
        // 120 mm long there); without a worker the solve fails and that is recorded on the point.
        for value in [80.0, 120.0] {
            let mut trial = s.scratch();
            trial.execute("parameters.change", &json!({"name": "len", "expression": sweep_expression(value, "mm")})).unwrap();
            let Ok(bodies) = crate::load_study_bodies(&trial.doc.to_json(), &plan.study, default_exchange_tolerance()) else {
                panic!("the bar did not load at {value} mm");
            };
            let volume_mm3 = bodies[0].adapted.geometry.cad_volume_m3.unwrap() * 1e9;
            assert!((volume_mm3 - value * 100.0).abs() < 1e-6 * volume_mm3, "{volume_mm3} mm³ at {value} mm");

            let point = sweep_point(&s, &plan, value, Some(NO_WORKER), None, None).unwrap();
            assert_eq!(point.expression, format!("{value} mm"));
            assert!(point.error.as_deref().is_some_and(|e| e.contains("fea-worker")) && point.solve_hash.is_none(), "{point:?}");
        }
        // A length the box cannot take fails that point only.
        let point = sweep_point(&s, &plan, 0.0, Some(NO_WORKER), None, None).unwrap();
        assert!(point.error.as_deref().is_some_and(|e| e.starts_with("rebuild failed")) && point.mass_kg.is_none(), "{point:?}");
        // Neither can an expression the parameter cannot read.
        let mut broken = plan.parameter.clone();
        broken.unit = "furlongs-per-fortnight".into();
        let broken_plan = SweepPlan { study: plan.study.clone(), parameter: broken };
        let point = sweep_point(&s, &broken_plan, 5.0, Some(NO_WORKER), None, None).unwrap();
        assert!(point.error.is_some(), "{point:?}");

        assert_eq!(s.doc.to_json(), doc_before);
        assert_eq!((s.undo.len(), s.is_dirty()), (undo_before, dirty_before));
        let listed = s.execute("parameters.list", &json!({"filter": "user"})).unwrap();
        assert_eq!(listed["parameters"][0]["expression"], "100 mm");

        // The off-thread entry point reads the same design and refuses the same inputs.
        let json_doc = s.doc.to_json();
        let request = SweepRequest {
            study_id: "bar".into(),
            parameter: "len".into(),
            values: vec![90.0, 110.0],
            worker_bin: Some(NO_WORKER.into()),
            cache_dir: None,
        };
        let err = sweep_from_json(&json_doc, &request, None, None).unwrap_err();
        assert!(err.contains("fea-worker"), "{err}");
        let unknown = SweepRequest { parameter: "ghost".into(), ..request.clone() };
        assert!(sweep_from_json(&json_doc, &unknown, None, None).unwrap_err().contains("ghost"));
        let one = SweepRequest { values: vec![1.0], ..request };
        assert!(sweep_from_json(&json_doc, &one, None, None).is_err());
        assert!(sweep_from_json("{not json", &unknown, None, None).is_err());
        assert_eq!(s.doc.to_json(), doc_before);
    }

    fn summary() -> WireResultSummary {
        serde_json::from_value(json!({"protocol_version": 2, "job_id": "j", "study_id": "bar", "node_count": 4, "element_count": 1,
            "dof_count": 12, "equation_count": 12, "factor_entries": 1, "mesh_volume_m3": 9.9e-6, "cad_volume_error_rel": null,
            "min_scaled_jacobian": 0.5, "straightened_edges": 0, "unsnapped_vertices": 0, "max_displacement_m": 2e-5,
            "max_von_mises_pa": 3e7, "min_safety_factor": 8.3, "applied_force_n": [0.0, 0.0, 0.0], "reaction_force_n": [0.0, 0.0, 0.0],
            "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0, "mesh_elapsed_ms": 1, "solve_elapsed_ms": 1, "warnings": []}))
        .unwrap()
    }

    #[test]
    fn metrics_follow_the_analysis_and_mass_is_volume_times_density() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar"})).unwrap();
        let mut study = plan(&s.doc, "bar", "len").unwrap().study;
        let Ok(mut bodies) = crate::load_study_bodies(&s.doc.to_json(), &study, default_exchange_tolerance()) else {
            panic!("the bar did not load");
        };
        let mut primary = bodies.remove(0);
        primary.material.density_kg_m3 = Some(7850.0);
        let prepared = PreparedStudy {
            primary,
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "fp".into(),
            worker_info: None,
            body_size_m: 0.1,
        };
        let completed = |summary: WireResultSummary, study: &FeaStudy| CompletedSolve {
            volume_field: None,
            study_id: "bar".into(),
            body: "Bar".into(),
            bodies: vec!["Bar".into()],
            cached: false,
            staleness: prepared.staleness(study),
            inferred_face_warnings: Vec::new(),
            summary,
            surface_field: None,
        };

        // Static: displacement, stress and safety factor; mass = 1e-5 m³ × 7850 kg/m³.
        let mut point = SweepPoint::new(100.0, "100 mm");
        let solved = completed(summary(), &study);
        record_sweep_metrics(&mut point, &study, &prepared, &solved);
        assert_eq!(point.safety_assessment.as_ref().unwrap().status, SafetyStatus::Diagnostic);
        assert!(point.provisional_feasibility);
        // This legacy summary omits both the stress and the displacement review field.
        assert_eq!(point.displacement_requires_review, None);
        assert!(point.warnings.iter().any(|w| w == DISPLACEMENT_REVIEW_WARNING));
        assert!((point.mass_kg.unwrap() - 0.0785).abs() < 1e-9, "{point:?}");
        assert_eq!((point.max_displacement_m, point.max_von_mises_pa, point.min_safety_factor), (Some(2e-5), Some(3e7), Some(8.3)));
        assert_eq!((point.first_freq_hz, point.critical_blf, point.max_temperature_c), (None, None, None));
        assert_eq!(point.solve_hash.as_deref(), Some(solved.staleness.solve_hash.as_str()));

        // Good energy balance does not qualify either side of the impact yield threshold.
        // Even a stale positive factor cannot create an impact verdict before contact.
        study.analysis = WireAnalysisType::drop_test_default();
        let mut missing = SweepPoint::new(100.0, "100 mm");
        record_sweep_metrics(&mut missing, &study, &prepared, &solved);
        assert!(missing.error.is_some() && missing.min_safety_factor.is_none());
        assert_eq!(missing.safety_assessment.unwrap().status, SafetyStatus::Unavailable);
        for (contact, sf, expected) in
            [(true, 1.1, SafetyStatus::Diagnostic), (true, 0.9, SafetyStatus::Diagnostic), (false, 1.1, SafetyStatus::NoContact)]
        {
            let mut sum = summary();
            sum.min_safety_factor = Some(sf);
            sum.drop_test = serde_json::from_value(json!({
                "impact_velocity_m_s": 1.0, "duration_s": 0.001, "increments": 1000, "min_dt_s": 1e-6,
                "peak_von_mises_pa": 3e7, "peak_displacement_m": 2e-5, "peak_contact_force_n": if contact { 50.0 } else { 0.0 },
                "peak_deceleration_g": 1.0, "energy_balance_rel": 0.0001, "floor_contact_detected": contact,
                "observed_impact_speed_m_s": contact.then_some(1.0)
            }))
            .unwrap();
            let mut solve = completed(sum, &study);
            for cached in [false, true] {
                solve.cached = cached;
                let mut pt = SweepPoint::new(100.0, "100 mm");
                record_sweep_metrics(&mut pt, &study, &prepared, &solve);
                let assessment = pt.safety_assessment.as_ref().unwrap();
                assert_eq!(assessment.status, expected);
                assert!(pt.provisional_feasibility && pt.min_safety_factor.is_none());
                assert!(!assessment.reason.is_empty() && pt.warnings.contains(&assessment.reason));
                if contact {
                    assert_eq!(assessment.diagnostic_safety_factor, Some(sf));
                    assert_eq!(pt.max_von_mises_pa, Some(3e7));
                } else {
                    assert_eq!(assessment.diagnostic_safety_factor, None);
                }
            }
        }

        // Modal: the first non-rigid mode; no stresses (mode shapes are normalised).
        study.analysis = WireAnalysisType::Modal { modes: 3, min_hz: None, max_hz: None };
        let mut modal = summary();
        modal.modal = serde_json::from_value(json!({"total_mass_kg": 0.0785, "total_mass_axis_kg": [0.0785, 0.0785, 0.0785],
            "center_of_mass_m": [0.05, 0.005, 0.005], "cumulative_mass_ratio": [0.9, 0.9, 0.9], "rigid_body_mode_count": 1, "modes": [
            {"mode_number": 1, "frequency_hz": 0.001, "eigenvalue": 0.0, "is_rigid_body": true, "participation": [0.0, 0.0, 0.0],
             "effective_mass_kg": [0.0, 0.0, 0.0], "effective_mass_ratio": [0.0, 0.0, 0.0]},
            {"mode_number": 2, "frequency_hz": 812.5, "eigenvalue": 2.6e7, "participation": [0.0, 0.0, 0.0],
             "effective_mass_kg": [0.0, 0.0, 0.0], "effective_mass_ratio": [0.0, 0.0, 0.0]}]}))
        .unwrap();
        let mut point = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut point, &study, &prepared, &completed(modal.clone(), &study));
        assert_eq!((point.first_freq_hz, point.max_von_mises_pa, point.max_displacement_m), (Some(812.5), None, None));
        assert!(point.safety_assessment.is_none());

        // Any modal frequency filter (positive, +0.0, -0.0, max_hz, or non-finite) is normalized
        // to `None` on the cloned metric study so all filter variants share the exact same metric
        // cache key and solver behavior, and un-normalized studies fail closed in `record_metrics`.
        let base_hash = prepared.staleness(&unfiltered_modal_study(&study)).solve_hash;
        for filtered_analysis in [
            WireAnalysisType::Modal { modes: 3, min_hz: Some(1200.0), max_hz: Some(5000.0) },
            WireAnalysisType::Modal { modes: 3, min_hz: Some(0.0), max_hz: None },
            WireAnalysisType::Modal { modes: 3, min_hz: Some(-0.0), max_hz: None },
            WireAnalysisType::Modal { modes: 3, min_hz: None, max_hz: Some(500.0) },
            WireAnalysisType::Modal { modes: 3, min_hz: Some(f64::NAN), max_hz: Some(f64::INFINITY) },
        ] {
            study.analysis = filtered_analysis;
            let mut filtered_point = SweepPoint::new(100.0, "100 mm");
            record_metrics(&mut filtered_point, &study, &prepared, &completed(modal.clone(), &study));
            assert_eq!(filtered_point.first_freq_hz, None, "un-normalized modal study must fail closed");

            let stripped = unfiltered_modal_study(&study);
            assert_eq!(stripped.analysis, WireAnalysisType::Modal { modes: 3, min_hz: None, max_hz: None });
            assert_eq!(prepared.staleness(&stripped).solve_hash, base_hash, "all modal filter variants must share one canonical metric cache key");
            let mut stripped_point = SweepPoint::new(100.0, "100 mm");
            record_metrics(&mut stripped_point, &stripped, &prepared, &completed(modal.clone(), &stripped));
            assert_eq!(stripped_point.first_freq_hz, Some(812.5));
        }

        // Invalid/corrupt modal summaries fail closed instead of skipping to a higher mode.
        study.analysis = WireAnalysisType::Modal { modes: 3, min_hz: None, max_hz: None };
        for bad_freq in [0.0, -10.0, f64::NAN, f64::INFINITY] {
            let mut bad_modal = modal.clone();
            let modes_vec = &mut bad_modal.modal.as_mut().unwrap().modes;
            modes_vec[1].frequency_hz = bad_freq;
            modes_vec.push(fx_fea_types::WireModeInfo {
                mode_number: 3,
                frequency_hz: 1500.0,
                eigenvalue: 8.8e7,
                is_rigid_body: false,
                participation: [0.0; 3],
                effective_mass_kg: [0.0; 3],
                effective_mass_ratio: [0.0; 3],
                rotation_participation: [0.0; 3],
                rotation_effective_mass: [0.0; 3],
            });
            let mut pt = SweepPoint::new(100.0, "100 mm");
            record_metrics(&mut pt, &study, &prepared, &completed(bad_modal, &study));
            assert_eq!(pt.first_freq_hz, None, "invalid first elastic frequency {bad_freq:?} must fail closed");
        }
        let mut missing_modal = summary();
        missing_modal.modal = None;
        let mut pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut pt, &study, &prepared, &completed(missing_modal, &study));
        assert_eq!(pt.first_freq_hz, None);

        // Authoritative complete safety factor: a stressed body missing yield or carrying a
        // non-finite / non-positive factor withholds the aggregate, an inflated aggregate is
        // reconciled down to the weakest body, and an unstressed body without yield does not
        // withhold it.
        study.analysis = WireAnalysisType::Static;
        let mut partial = summary();
        partial.min_safety_factor = Some(1.74);
        partial.body_summaries = vec![
            fx_fea_types::WireBodySummary {
                id: "SteelBar".into(),
                node_count: 10,
                element_count: 4,
                max_displacement_m: 1e-5,
                max_von_mises_pa: 140e6,
                min_safety_factor: Some(1.74),
                min_temperature_c: None,
                max_temperature_c: None,
            },
            fx_fea_types::WireBodySummary {
                id: "AlBar".into(),
                node_count: 10,
                element_count: 4,
                max_displacement_m: 2e-5,
                max_von_mises_pa: 100e6,
                min_safety_factor: None,
                min_temperature_c: None,
                max_temperature_c: None,
            },
        ];
        let mut point = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut point, &study, &prepared, &completed(partial.clone(), &study));
        assert_eq!(point.min_safety_factor, None);
        assert_eq!(point.safety_assessment.as_ref().unwrap().status, SafetyStatus::Unavailable);
        for bad_sf in [Some(0.0), Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            let mut bad_body = partial.clone();
            bad_body.body_summaries[1].min_safety_factor = bad_sf;
            let mut pt = SweepPoint::new(100.0, "100 mm");
            record_metrics(&mut pt, &study, &prepared, &completed(bad_body, &study));
            assert_eq!(pt.min_safety_factor, None, "non-positive/non-finite body SF {bad_sf:?} must fail closed");

            let mut bad_overall = summary();
            bad_overall.min_safety_factor = bad_sf;
            let mut pt = SweepPoint::new(100.0, "100 mm");
            record_metrics(&mut pt, &study, &prepared, &completed(bad_overall, &study));
            assert_eq!(pt.min_safety_factor, None, "non-positive/non-finite overall SF {bad_sf:?} must fail closed");
        }
        let mut inflated = partial.clone();
        inflated.body_summaries[1].min_safety_factor = Some(0.48);
        let mut pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut pt, &study, &prepared, &completed(inflated, &study));
        assert_eq!(pt.min_safety_factor, Some(0.48), "weakest body governs over inflated overall SF");
        partial.body_summaries[1].max_von_mises_pa = 0.0;
        let mut point = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut point, &study, &prepared, &completed(partial, &study));
        assert_eq!(point.min_safety_factor, Some(1.74));

        // Negative or non-finite displacement/stress fail closed.
        let mut bad_static = summary();
        bad_static.max_displacement_m = -1e-6;
        bad_static.max_von_mises_pa = f64::NAN;
        let mut pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut pt, &study, &prepared, &completed(bad_static, &study));
        assert_eq!((pt.max_displacement_m, pt.max_von_mises_pa), (None, None));

        // A topology optimization rates no part: no stress and no safety factor, even from an older
        // result that carries one, and only the final shape's own displacement.
        study.analysis = WireAnalysisType::topology_default();
        let mut layout = summary();
        layout.topology = Some(
            serde_json::from_value(json!({"volume_fraction_target": 0.4, "volume_fraction_achieved": 0.4, "penalty": 3.0, "filter_radius_m": 0.002,
                "compliance_initial_j": 2.0, "compliance_final_j": 0.8, "iterations": 76, "converged": true, "compliance_solid_j": 0.4,
                "final_shape": {"compliance_j": 0.82, "max_displacement_m": 3e-4, "volume_fraction": 0.4}}))
            .unwrap(),
        );
        assert_eq!(layout.min_safety_factor, Some(8.3));
        let mut pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut pt, &study, &prepared, &completed(layout, &study));
        assert_eq!((pt.max_displacement_m, pt.max_von_mises_pa, pt.min_safety_factor), (Some(3e-4), None, None));
        let assessment = pt.safety_assessment.unwrap();
        assert_eq!((assessment.status, assessment.diagnostic_safety_factor), (SafetyStatus::Unavailable, None));
        assert!(assessment.reason.contains("Static study"), "{}", assessment.reason);

        // Buckling: the lowest positive load factor.
        study.analysis = WireAnalysisType::Buckle { modes: 2, shift: None };
        let mut buckle = summary();
        buckle.buckling = serde_json::from_value(json!({"modes": [{"mode_number": 1, "load_factor": 14.0}, {"mode_number": 2, "load_factor": 30.0}],
            "negative_load_factors": [-3.0], "conservative_warning": "w"}))
        .unwrap();
        let mut point = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut point, &study, &prepared, &completed(buckle, &study));
        assert_eq!((point.critical_blf, point.max_von_mises_pa), (Some(14.0), None));

        // Thermal: the highest temperature.
        study.analysis = WireAnalysisType::Thermal;
        let mut thermal = summary();
        thermal.thermal = serde_json::from_value(json!({"min_temperature_c": 20.0, "max_temperature_c": 85.0, "max_heat_flux_w_m2": 1.0,
            "total_heat_in_w": 1.0, "total_heat_out_w": 1.0, "heat_balance_error_rel": 0.0}))
        .unwrap();
        let mut point = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut point, &study, &prepared, &completed(thermal, &study));
        assert_eq!((point.max_temperature_c, point.max_displacement_m), (Some(85.0), None));
        assert_eq!(point.final_temperature_c, None, "a steady study has no end time");

        // Transient thermal: a cooling part's hottest over all saved times is its start, never
        // the end time's maximum; an older worker's result gives the end time's only.
        study.analysis = WireAnalysisType::TransientThermal { end_time_s: 120.0, dt_s: 30.0, initial_temp_c: 100.0, theta: 1.0 };
        let mut cooling = summary();
        cooling.transient_thermal = serde_json::from_value(json!({"end_time_s": 120.0, "dt_s": 30.0, "initial_temp_c": 100.0,
            "step_count": 4, "min_temperature_c": 41.0, "max_temperature_c": 46.0, "history": [],
            "overall_min_temperature_c": 41.0, "overall_max_temperature_c": 100.0}))
        .unwrap();
        let mut point = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut point, &study, &prepared, &completed(cooling.clone(), &study));
        assert_eq!((point.max_temperature_c, point.final_temperature_c), (Some(100.0), Some(46.0)));
        if let Some(t) = cooling.transient_thermal.as_mut() {
            (t.overall_min_temperature_c, t.overall_max_temperature_c) = (None, None);
        }
        let mut point = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut point, &study, &prepared, &completed(cooling, &study));
        assert_eq!((point.max_temperature_c, point.final_temperature_c), (None, Some(46.0)));

        // B5: a nonlinear design solved short of (or past) the requested load is not ranked as
        // the full load: its load-dependent metrics go, it carries why (with the worker's
        // warning), and an optimisation scores it infeasible beside a full-load design.
        study.analysis = WireAnalysisType::nonlinear_default();
        let nonlinear_at = |lambda: f64, warning: Option<&str>| {
            let mut sum = summary();
            sum.nonlinear = serde_json::from_value(json!({"nonlinear_geometry": true, "converged_increments": 3, "total_iterations": 9,
                "cutbacks": 1, "final_load_factor": lambda, "max_plastic_strain": 0.0, "history": []}))
            .unwrap();
            sum.warnings = warning.map(str::to_owned).into_iter().collect();
            sum
        };
        // A movement warning must survive missing yield data, a cache hit and a
        // nonlinear result at full load. A stress-only warning remains independent.
        for analysis in [WireAnalysisType::Static, WireAnalysisType::ThermalStress { reference_temp_c: 20.0 }, WireAnalysisType::nonlinear_default()]
        {
            let mut design = study.clone();
            design.analysis = analysis;
            for (stress, movement, expected) in
                [(true, None, true), (true, Some(false), false), (false, Some(true), true), (false, None, true), (false, Some(false), false)]
            {
                let mut sum = if matches!(design.analysis, WireAnalysisType::NonlinearStatic { .. }) { nonlinear_at(1.0, None) } else { summary() };
                sum.stress_requires_review = stress;
                sum.displacement_requires_review = movement;
                sum.min_safety_factor = None;
                sum.max_displacement_m = 50e-6;
                let mut solve = completed(sum, &design);
                for cached in [false, true] {
                    solve.cached = cached;
                    let mut point = SweepPoint::new(100., "100 mm");
                    record_sweep_metrics(&mut point, &design, &prepared, &solve);
                    assert!(point.error.is_none() && point.provisional_feasibility);
                    assert_eq!(point.max_displacement_m, Some(50e-6));
                    assert_eq!(point.displacement_requires_review, movement);
                    assert_eq!(point.warnings.iter().any(|w| w == DISPLACEMENT_REVIEW_WARNING), expected);
                }
            }
        }
        let mut full = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut full, &study, &prepared, &completed(nonlinear_at(1.0 - 1e-9, None), &study));
        assert_eq!(full.error, None, "{full:?}");
        assert_eq!((full.max_displacement_m, full.max_von_mises_pa), (Some(2e-5), Some(3e7)));
        let worker_note =
            "The nonlinear solve reached load factor λ = 0.6500 of target λ = 1.0000 (65.0% of the load); the displayed results are at that load";
        let mut partial = SweepPoint::new(110.0, "110 mm");
        record_metrics(&mut partial, &study, &prepared, &completed(nonlinear_at(0.65, Some(worker_note)), &study));
        let why = partial.error.clone().expect("a partial-load design is not comparable");
        assert!(why.contains("stopped short of") && why.contains("λ = 0.6500 of λ = 1.0000") && why.contains(worker_note), "{why}");
        assert_eq!((partial.max_displacement_m, partial.max_von_mises_pa, partial.min_safety_factor), (None, None, None));
        let assessment = partial.safety_assessment.as_ref().unwrap();
        assert_eq!(assessment.status, SafetyStatus::Unavailable);
        assert_eq!(assessment.reason, why);
        assert_eq!(assessment.diagnostic_safety_factor, Some(8.3));
        assert_eq!(partial.mass_kg, full.mass_kg, "the mass does not depend on the load");
        assert!(partial.solve_hash.is_some());
        let mut past = SweepPoint::new(120.0, "120 mm");
        record_metrics(&mut past, &study, &prepared, &completed(nonlinear_at(1.2, None), &study));
        assert!(past.error.as_deref().is_some_and(|w| w.contains("went past")), "{past:?}");
        let mut unknown = SweepPoint::new(130.0, "130 mm");
        record_metrics(&mut unknown, &study, &prepared, &completed(summary(), &study));
        assert!(unknown.error.is_some(), "a nonlinear result without its load factor is not comparable");
        // An arc-length continuation is judged against its own end point.
        study.analysis = WireAnalysisType::NonlinearStatic {
            nonlinear_geometry: true,
            initial_increment: 0.1,
            max_increments: 50,
            line_search: false,
            arc_length: Some(fx_fea_types::WireArcLength { spherical: true, max_load_factor: 2.0 }),
            preload_loads: Vec::new(),
        };
        let mut arc = SweepPoint::new(140.0, "140 mm");
        record_metrics(&mut arc, &study, &prepared, &completed(nonlinear_at(2.0, None), &study));
        assert_eq!(arc.error, None);
        let mut arc_short = SweepPoint::new(150.0, "150 mm");
        record_metrics(&mut arc_short, &study, &prepared, &completed(nonlinear_at(1.0, None), &study));
        assert!(arc_short.error.is_some(), "λ = 1 is short of an arc-length target of 2");
        let scored = |p: &SweepPoint| {
            let mut o = fx_fea_types::OptimizePoint::new(0, vec![p.value], vec![p.expression.clone()]);
            (o.mass_kg, o.max_displacement_m, o.max_von_mises_pa, o.error) = (p.mass_kg, p.max_displacement_m, p.max_von_mises_pa, p.error.clone());
            crate::optimize::score_point(&mut o, fx_fea_types::OptimizeObjective::MinimizeMass, &fx_fea_types::OptimizeConstraints::default());
            o
        };
        let (full_o, partial_o) = (scored(&full), scored(&partial));
        assert!(full_o.feasible && !partial_o.feasible, "{full_o:?} {partial_o:?}");
        assert_eq!(crate::optimize::best_index(&[partial_o, full_o], false), Some(1), "the full-load design ranks first");

        // No density: no mass.
        let mut light = prepared;
        light.primary.material.density_kg_m3 = None;
        assert_eq!(study_mass_kg(&light, &summary()), None);
    }

    #[test]
    fn rebuild_errors_name_each_failed_feature() {
        assert_eq!(rebuild_errors(&json!({"errors": []})), None);
        assert_eq!(rebuild_errors(&json!({})), None);
        let why = rebuild_errors(&json!({"errors": [{"feature": "Fillet1", "error": "radius too large"}]})).unwrap();
        assert_eq!(why, "rebuild failed: Fillet1: radius too large");
    }

    #[test]
    fn modal_retries_handle_single_and_multibody_all_rigid_sets_bounded_and_cancellable() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar", "analysis": {"kind": "modal", "modes": 6}})).unwrap();
        let base_study = plan(&s.doc, "bar", "len").unwrap().study;
        let Ok(mut bodies) = crate::load_study_bodies(&s.doc.to_json(), &base_study, default_exchange_tolerance()) else {
            panic!("the bar did not load");
        };
        let prepared = PreparedStudy {
            primary: bodies.remove(0),
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "fp".into(),
            worker_info: None,
            body_size_m: 0.1,
        };

        let make_mode = |n: usize, freq_hz: f64, rigid: bool| {
            let omega = 2.0 * std::f64::consts::PI * freq_hz;
            fx_fea_types::WireModeInfo {
                mode_number: n,
                frequency_hz: freq_hz,
                eigenvalue: if freq_hz.is_finite() { omega * omega } else { f64::NAN },
                is_rigid_body: rigid,
                participation: [0.0; 3],
                effective_mass_kg: [0.0; 3],
                effective_mass_ratio: [0.0; 3],
                rotation_participation: [0.0; 3],
                rotation_effective_mass: [0.0; 3],
            }
        };
        let make_completed = |study: &FeaStudy, modes: Vec<fx_fea_types::WireModeInfo>| {
            let mut sum = summary();
            let rigid_body_mode_count = modes.iter().filter(|m| m.is_rigid_body).count();
            sum.modal = Some(fx_fea_types::WireModalSummary {
                frequency_requires_review: Some(false),
                total_mass_kg: 0.0785,
                total_mass_axis_kg: [0.0785; 3],
                center_of_mass_m: [0.05, 0.005, 0.005],
                cumulative_mass_ratio: [0.9; 3],
                rigid_body_mode_count,
                modes,
            });
            CompletedSolve {
                volume_field: None,
                study_id: study.id.clone(),
                body: "Bar".into(),
                bodies: vec!["Bar".into()],
                cached: false,
                staleness: prepared.staleness(study),
                inferred_face_warnings: Vec::new(),
                summary: sum,
                surface_field: None,
            }
        };
        let synthetic_modes =
            |requested: u32, rigid_total: usize, max_available: usize| -> Vec<fx_fea_types::WireModeInfo> {
                let count = (requested as usize).min(max_available);
                (0..count)
                    .map(|i| {
                        if i < rigid_total {
                            make_mode(i + 1, 1e-4, true)
                        } else {
                            make_mode(i + 1, 5100.0 + 100.0 * (i - rigid_total) as f64, false)
                        }
                    })
                    .collect()
            };

        // 1. Free-free single body (6 rigid modes) retries independently of filter presence:
        // unfiltered, min_hz=0, min_hz=-0, min_hz>0, and max_hz all follow the exact same sequence.
        for analysis in [
            WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None },
            WireAnalysisType::Modal { modes: 6, min_hz: Some(0.0), max_hz: None },
            WireAnalysisType::Modal { modes: 6, min_hz: Some(-0.0), max_hz: None },
            WireAnalysisType::Modal { modes: 6, min_hz: Some(1200.0), max_hz: None },
            WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: Some(500.0) },
        ] {
            let mut st = base_study.clone();
            st.analysis = analysis;
            let mut asked = Vec::new();
            let (solved_study, completed) = solve_modal_with_retries(unfiltered_modal_study(&st), None, |cand| {
                let WireAnalysisType::Modal { modes, min_hz, max_hz } = cand.analysis else { panic!("expected modal") };
                assert_eq!((min_hz, max_hz), (None, None));
                asked.push(modes);
                Ok(make_completed(cand, synthetic_modes(modes, 6, 64)))
            })
            .unwrap();
            assert_eq!(asked, vec![6, 12]);
            assert_eq!(solved_study.analysis, WireAnalysisType::Modal { modes: 12, min_hz: None, max_hz: None });
            assert_eq!(unfiltered_first_freq_hz(&solved_study, &completed.summary), Some(5100.0));
        }

        // 2. Multi-body free-free (2 untied bodies = 12 rigid modes) steps 6 -> 12 -> 18.
        let mut asked = Vec::new();
        let (solved_study, completed) = solve_modal_with_retries(unfiltered_modal_study(&base_study), None, |cand| {
            let WireAnalysisType::Modal { modes, .. } = cand.analysis else { panic!("expected modal") };
            asked.push(modes);
            Ok(make_completed(cand, synthetic_modes(modes, 12, 64)))
        })
        .unwrap();
        assert_eq!(asked, vec![6, 12, 18]);
        assert_eq!(unfiltered_first_freq_hz(&solved_study, &completed.summary), Some(5100.0));

        // 3. More rigid modes than MAX_MODAL_MODES stops at MAX_MODAL_MODES and fails closed.
        let mut asked = Vec::new();
        let (solved_study, completed) = solve_modal_with_retries(unfiltered_modal_study(&base_study), None, |cand| {
            let WireAnalysisType::Modal { modes, .. } = cand.analysis else { panic!("expected modal") };
            asked.push(modes);
            Ok(make_completed(cand, synthetic_modes(modes, 100, 100)))
        })
        .unwrap();
        assert_eq!(*asked.last().unwrap(), crate::MAX_MODAL_MODES);
        assert!(asked.len() <= MAX_MODAL_RETRIES + 1);
        assert_eq!(unfiltered_first_freq_hz(&solved_study, &completed.summary), None);

        // 4. Exhausted model (fewer modes returned than requested) stops immediately with no retry.
        let mut asked = Vec::new();
        let (solved_study, completed) = solve_modal_with_retries(unfiltered_modal_study(&base_study), None, |cand| {
            let WireAnalysisType::Modal { modes, .. } = cand.analysis else { panic!("expected modal") };
            asked.push(modes);
            Ok(make_completed(cand, synthetic_modes(modes, 6, 4)))
        })
        .unwrap();
        assert_eq!(asked, vec![6]);
        assert_eq!(unfiltered_first_freq_hz(&solved_study, &completed.summary), None);

        // 5. No-progress worker (returns same count on retry) stops without looping.
        let mut asked = Vec::new();
        let (solved_study, completed) = solve_modal_with_retries(unfiltered_modal_study(&base_study), None, |cand| {
            let WireAnalysisType::Modal { modes, .. } = cand.analysis else { panic!("expected modal") };
            asked.push(modes);
            Ok(make_completed(cand, synthetic_modes(6, 6, 6)))
        })
        .unwrap();
        assert_eq!(asked, vec![6, 12]);
        assert_eq!(unfiltered_first_freq_hz(&solved_study, &completed.summary), None);

        // 6. Cancellation stops before launching a retry (or before the first solve).
        let cancel = CancelHandle::new();
        let mut asked = Vec::new();
        let err = solve_modal_with_retries(unfiltered_modal_study(&base_study), Some(&cancel), |cand| {
            let WireAnalysisType::Modal { modes, .. } = cand.analysis else { panic!("expected modal") };
            asked.push(modes);
            cancel.cancel();
            Ok(make_completed(cand, synthetic_modes(modes, 6, 64)))
        })
        .unwrap_err();
        assert!(err.is_cancelled());
        assert_eq!(asked, vec![6], "must not launch a retry once cancelled");

        let pre_cancelled = CancelHandle::new();
        pre_cancelled.cancel();
        let mut calls = 0usize;
        let err = solve_modal_with_retries(unfiltered_modal_study(&base_study), Some(&pre_cancelled), |cand| {
            calls += 1;
            Ok(make_completed(cand, synthetic_modes(6, 0, 64)))
        })
        .unwrap_err();
        assert!(err.is_cancelled() && calls == 0);

        // 7. Invalid/corrupt elastic mode does not retry and fails closed.
        let mut asked = Vec::new();
        let (solved_study, completed) = solve_modal_with_retries(unfiltered_modal_study(&base_study), None, |cand| {
            let WireAnalysisType::Modal { modes, .. } = cand.analysis else { panic!("expected modal") };
            asked.push(modes);
            Ok(make_completed(cand, vec![make_mode(1, f64::NAN, false)]))
        })
        .unwrap();
        assert_eq!(asked, vec![6]);
        assert_eq!(unfiltered_first_freq_hz(&solved_study, &completed.summary), None);
    }

    #[test]
    fn b6_fallback_steel_inferred_faces_and_unsettled_cfd_propagate_warnings_and_provisional_flag() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar"})).unwrap();
        let study = plan(&s.doc, "bar", "len").unwrap().study;
        let Ok(mut bodies) = crate::load_study_bodies(&s.doc.to_json(), &study, default_exchange_tolerance()) else {
            panic!("the bar did not load");
        };
        let mut primary = bodies.remove(0);
        primary.material.density_kg_m3 = Some(7850.0);
        // Simulate a body with no CAD material that fell back to Structural Steel.
        primary.material_fallback = true;
        let prepared = PreparedStudy {
            primary,
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "fp".into(),
            worker_info: None,
            body_size_m: 0.1,
        };
        let staleness = prepared.staleness(&study);
        let make_completed = |sum: WireResultSummary, inferred: Vec<String>| CompletedSolve {
            volume_field: None,
            study_id: "bar".into(),
            body: "Bar".into(),
            bodies: vec!["Bar".into()],
            cached: false,
            staleness: staleness.clone(),
            inferred_face_warnings: inferred,
            summary: sum,
            surface_field: None,
        };

        let mut pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut pt, &study, &prepared, &make_completed(summary(), Vec::new()));
        assert!(pt.provisional_feasibility, "fallback-steel sweep point must be marked provisional");
        assert!(
            pt.warnings.iter().any(|w| w.contains("Body `Bar`") && w.contains("fallback")),
            "expected body-specific fallback warning, got {:?}",
            pt.warnings
        );
        let agg = aggregate_sweep_warnings(&study, std::slice::from_ref(&pt));
        assert!(agg.iter().any(|w| w.contains("Body `Bar`") && w.contains("fallback")), "{agg:?}");

        // Explicit verified material (not fallback), no inferred faces, settled solve -> not provisional.
        let mut verified_prepared = prepared;
        verified_prepared.primary.material_fallback = false;
        let mut verified_pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut verified_pt, &study, &verified_prepared, &make_completed(summary(), Vec::new()));
        assert!(!verified_pt.provisional_feasibility);
        assert!(verified_pt.warnings.is_empty(), "{:?}", verified_pt.warnings);

        // Inferred face warning marks point provisional and propagates warning.
        let mut inf_pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut inf_pt, &study, &verified_prepared, &make_completed(summary(), vec!["Pull: inferred face F1:+x".into()]));
        assert!(inf_pt.provisional_feasibility);
        assert!(inf_pt.warnings.iter().any(|w| w.contains("inferred face")), "{:?}", inf_pt.warnings);

        // Unsettled CFD airflow marks point provisional and emits an unsettled-flow warning even if
        // the worker omitted a warning string.
        let mut cfd_study = study.clone();
        cfd_study.analysis = WireAnalysisType::cfd_default();
        let mut cfd_sum = summary();
        cfd_sum.cfd = serde_json::from_value(json!({
            "mode": "external", "grid_dims": [10, 10, 10], "cell_size_m": 0.005, "fluid_cells": 900,
            "steps_run": 1000, "steady_converged": false, "max_velocity_m_s": 1.2,
            "mean_inlet_pressure_pa": 1.0, "mean_outlet_pressure_pa": 0.0, "pressure_drop_pa": 1.0,
            "drag_force_n": 0.1, "lift_force_n": 0.0, "total_force_n": [0.1, 0.0, 0.0], "reynolds_number": 500.0
        }))
        .unwrap();
        let mut cfd_pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut cfd_pt, &cfd_study, &verified_prepared, &make_completed(cfd_sum.clone(), Vec::new()));
        assert!(cfd_pt.provisional_feasibility);
        assert_eq!(cfd_pt.warnings, ["CFD results did not converge (unsettled flow)"]);

        // A description of an unsteady wake is independent of whether its *averages* settled.
        cfd_sum.cfd.as_mut().unwrap().convergence = Some(fx_fea_types::WireCfdConvergence {
            stop_reason: fx_fea_types::WireCfdStopReason::StepLimit,
            tolerance: 0.01,
            window_steps: 100,
            averaged: true,
            residuals: Vec::new(),
        });
        cfd_sum.warnings = vec!["The wake is unsteady".to_owned()];
        let mut means = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut means, &cfd_study, &verified_prepared, &make_completed(cfd_sum, Vec::new()));
        assert!(means.provisional_feasibility);
        assert_eq!(means.warnings, ["The wake is unsteady", "CFD time averages did not converge (unsettled flow)"]);
    }

    #[test]
    fn shell_mass_checks_static_bending_and_thickness_relative_to_the_cad_wall() {
        let mut study: FeaStudy = serde_json::from_value(json!({
            "id": "wall", "name": "Wall", "body": "Plate",
            "material": {"name": "Steel", "young_pa": 200e9, "poisson": 0.3},
            "shell": {"face_names": ["TOP"], "thickness_m": 1e-3}
        }))
        .unwrap();
        // Fixed area and density. A 1 mm shell on a 0.96 mm wall reads bending
        // deflection (0.96/1)³ = 0.884736 times the actual displacement.
        let mismatch = |s: &FeaStudy, cad, model| shell_mass_mismatch_rel(s, Some(cad), Some(model));
        assert!((mismatch(&study, 0.96, 1.0).unwrap() - 0.04).abs() < 1e-12);
        assert!(mismatch(&study, 1.04, 1.0).is_some());
        for cad in [0.97, 1.0, 1.03] {
            assert_eq!(mismatch(&study, cad, 1.0), None);
        }
        for missing in [None, Some(0.0), Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            assert_eq!(shell_mass_mismatch_rel(&study, missing, Some(1.0)), None);
            assert_eq!(shell_mass_mismatch_rel(&study, Some(1.0), missing), None);
        }
        study.analysis = WireAnalysisType::Modal { modes: 3, min_hz: None, max_hz: None };
        assert_eq!(mismatch(&study, 0.96, 1.0), None);
        for model in [0.95, 1.05] {
            assert_eq!(mismatch(&study, 1.0, model), None);
        }
        // 5.1% relative to CAD is only 4.85% of the larger modeled mass.
        for model in [0.949, 1.051] {
            assert!(mismatch(&study, 1.0, model).is_some());
        }
        study.shell = None;
        assert_eq!(mismatch(&study, 1.0, 2.0), None);
    }

    #[test]
    fn c3_shell_sweep_distinguishes_cad_solid_mass_from_modeled_shell_mass_and_warns() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar"})).unwrap();
        let mut study = plan(&s.doc, "bar", "len").unwrap().study;
        // 100 × 10 × 10 mm solid bar (CAD mass 78.5 g) with 2 mm shell on top face (modeled mass 15.7 g).
        study.shell = Some(fx_fea_types::WireShellSection { face_names: vec!["F1:+z".into()], thickness_m: 0.002, offset: 0.5 });
        let Ok(mut bodies) = crate::load_study_bodies(&s.doc.to_json(), &study, default_exchange_tolerance()) else {
            panic!("the bar did not load");
        };
        let mut primary = bodies.remove(0);
        primary.material.density_kg_m3 = Some(7850.0);
        primary.material_fallback = false;
        let mut prepared = PreparedStudy {
            primary,
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "fp".into(),
            worker_info: None,
            body_size_m: 0.1,
        };
        let make_completed = |prep: &PreparedStudy, st: &FeaStudy, sum: WireResultSummary| CompletedSolve {
            volume_field: None,
            study_id: "bar".into(),
            body: "Bar".into(),
            bodies: vec!["Bar".into()],
            cached: false,
            staleness: prep.staleness(st),
            inferred_face_warnings: Vec::new(),
            summary: sum,
            surface_field: None,
        };

        // 1. Static shell study (no modal block): modeled_mass_kg comes from shell face area × thickness × density.
        let mut static_sum = summary();
        static_sum.mesh_volume_m3 = 2.0e-6;
        let mut pt1 = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut pt1, &study, &prepared, &make_completed(&prepared, &study, static_sum));
        assert!((pt1.mass_kg.unwrap() - 0.0785).abs() < 1e-6, "CAD solid mass: {:?}", pt1.mass_kg);
        assert!((pt1.modeled_mass_kg.unwrap() - 0.0157).abs() < 1e-6, "modeled shell mass: {:?}", pt1.modeled_mass_kg);
        assert!(
            pt1.warnings.iter().any(|w| w.contains("CAD solid mass") && w.contains("fixed-thickness shell")),
            "expected shell mass mismatch warning, got {:?}",
            pt1.warnings
        );
        assert!(pt1.provisional_feasibility, "B4: decoupled CAD/shell mass must mark point provisional");

        // 2. Modal shell study: modeled_mass_kg uses summary.modal.total_mass_kg directly.
        let mut modal_study = study.clone();
        modal_study.analysis = WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None };
        let mut modal_sum = summary();
        modal_sum.modal = serde_json::from_value(json!({
            "frequency_requires_review": false,
            "total_mass_kg": 0.0157, "total_mass_axis_kg": [0.0157, 0.0157, 0.0157],
            "center_of_mass_m": [0.05, 0.005, 0.01], "cumulative_mass_ratio": [0.9, 0.9, 0.9],
            "rigid_body_mode_count": 0, "modes": [{
                "mode_number": 1, "frequency_hz": 164.17, "eigenvalue": 1.06e6, "is_rigid_body": false,
                "participation": [0.0, 0.0, 0.1], "effective_mass_kg": [0.0, 0.0, 0.01],
                "effective_mass_ratio": [0.0, 0.0, 0.6]
            }]
        }))
        .unwrap();
        let mut pt2 = SweepPoint::new(110.0, "110 mm");
        record_metrics(&mut pt2, &modal_study, &prepared, &make_completed(&prepared, &modal_study, modal_sum.clone()));
        assert!((pt2.mass_kg.unwrap() - 0.0785).abs() < 1e-6);
        assert!((pt2.modeled_mass_kg.unwrap() - 0.0157).abs() < 1e-6);
        assert!(pt2.warnings.iter().any(|w| w.contains("fixed-thickness shell")));
        assert!(pt2.provisional_feasibility, "B4: decoupled modal shell must mark point provisional");

        // 3. B4 thinner-CAD case (exp2c_shell_false_feas): 0.5 mm CAD wall (3.925 g) vs fixed 2 mm shell (15.7 g).
        prepared.primary.adapted.geometry.cad_volume_m3 = Some(5.0e-7);
        let mut thin_pt = SweepPoint::new(0.5, "0.5 mm");
        record_metrics(&mut thin_pt, &modal_study, &prepared, &make_completed(&prepared, &modal_study, modal_sum.clone()));
        assert!((thin_pt.mass_kg.unwrap() - 0.003925).abs() < 1e-6);
        assert!((thin_pt.modeled_mass_kg.unwrap() - 0.0157).abs() < 1e-6);
        assert!(thin_pt.provisional_feasibility, "B4: thinner CAD wall solved as fixed 2 mm shell must be provisional");

        // 4. Consistent-thickness shell control (2 mm CAD = 15.7 g matching 2 mm fixed shell = 15.7 g): NOT provisional.
        prepared.primary.adapted.geometry.cad_volume_m3 = Some(2.0e-6);
        let mut consistent_pt = SweepPoint::new(2.0, "2 mm");
        record_sweep_metrics(&mut consistent_pt, &modal_study, &prepared, &make_completed(&prepared, &modal_study, modal_sum.clone()));
        assert!((consistent_pt.mass_kg.unwrap() - 0.0157).abs() < 1e-6);
        assert!((consistent_pt.modeled_mass_kg.unwrap() - 0.0157).abs() < 1e-6);
        assert!(!consistent_pt.provisional_feasibility, "consistent CAD/shell thickness control must not be provisional");
        assert!(consistent_pt.warnings.is_empty(), "{:?}", consistent_pt.warnings);
        assert_eq!(consistent_pt.frequency_requires_review, Some(false));
        for review in [Some(true), None] {
            let mut completed = make_completed(&prepared, &modal_study, modal_sum.clone());
            completed.summary.modal.as_mut().unwrap().frequency_requires_review = review;
            completed.cached = true;
            let mut point = SweepPoint::new(2.0, "2 mm");
            record_sweep_metrics(&mut point, &modal_study, &prepared, &completed);
            assert_eq!(point.first_freq_hz, Some(164.17));
            assert_eq!(point.frequency_requires_review, review);
            assert!(point.provisional_feasibility && point.warnings.iter().any(|w| w == FREQUENCY_REVIEW_WARNING));
        }

        // 5. Solid modal control (no shell idealization): NOT provisional even if modal mass is reported.
        let mut solid_modal = modal_study.clone();
        solid_modal.shell = None;
        prepared.primary.adapted.geometry.cad_volume_m3 = Some(1.0e-5);
        let mut solid_pt = SweepPoint::new(10.0, "10 mm");
        record_metrics(&mut solid_pt, &solid_modal, &prepared, &make_completed(&prepared, &solid_modal, modal_sum));
        assert!(!solid_pt.provisional_feasibility, "solid modal control must not be provisional");

        // Aggregating two points with different CAD masses collapses into a single summary warning.
        let mut pt3 = pt2.clone();
        pt3.mass_kg = Some(0.1256);
        pt3.warnings =
            collect_point_warnings(&modal_study, &prepared, &make_completed(&prepared, &modal_study, summary()), pt3.mass_kg, pt3.modeled_mass_kg);
        let agg = aggregate_sweep_warnings(&modal_study, &[pt2, pt3]);
        assert_eq!(agg.len(), 1, "multiple differing per-point shell warnings should collapse cleanly: {agg:?}");
        assert!(agg[0].contains("fixed-thickness shell") && agg[0].contains("modeled_mass_kg"), "{agg:?}");
    }

    /// C3: a static shell's modeled mass is the shell volume the worker reports (its shell mesh's
    /// area times the thickness) times the density, never a guess from the picked CAD faces: a
    /// shell with no faces picked has none (the worker refuses it), so no mass-mismatch warning,
    /// and both skins of a wall count twice exactly as they do in the worker's model.
    #[test]
    fn c3_shell_modeled_mass_is_the_workers_shell_volume_not_a_face_guess() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar"})).unwrap();
        let mut study = plan(&s.doc, "bar", "len").unwrap().study;
        study.shell = Some(fx_fea_types::WireShellSection { face_names: vec!["F1:+z".into()], thickness_m: 0.002, offset: 0.5 });
        let Ok(mut bodies) = crate::load_study_bodies(&s.doc.to_json(), &study, default_exchange_tolerance()) else {
            panic!("the bar did not load");
        };
        let mut primary = bodies.remove(0);
        primary.material.density_kg_m3 = Some(7850.0);
        primary.material_fallback = false;
        let prepared = PreparedStudy {
            primary,
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "fp".into(),
            worker_info: None,
            body_size_m: 0.1,
        };
        let completed = |study: &FeaStudy, sum: WireResultSummary| CompletedSolve {
            volume_field: None,
            study_id: "bar".into(),
            body: "Bar".into(),
            bodies: vec!["Bar".into()],
            cached: false,
            staleness: prepared.staleness(study),
            inferred_face_warnings: Vec::new(),
            summary: sum,
            surface_field: None,
        };

        // No faces picked: the worker refuses the shell, so there is no modeled mass to compare.
        // The 100 × 10 × 10 mm bar's whole skin (4200 mm² × 2 mm × 7850 kg/m³ ≈ 66 g) is not it.
        let mut no_faces = study.clone();
        no_faces.shell = Some(fx_fea_types::WireShellSection { face_names: Vec::new(), thickness_m: 0.002, offset: 0.0 });
        let mut sum = summary();
        sum.mesh_volume_m3 = 8.4e-6;
        let mut pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut pt, &no_faces, &prepared, &completed(&no_faces, sum));
        assert_eq!(pt.modeled_mass_kg, None);
        assert!(pt.warnings.iter().all(|w| !w.contains("fixed-thickness shell")), "{:?}", pt.warnings);

        // Both skins of the bar's top/bottom wall: the worker meshes both (2 × 1000 mm² × 2 mm)
        // and warns the wall counts twice; the modeled mass is that model's, 31.4 g.
        let mut both = study.clone();
        both.shell = Some(fx_fea_types::WireShellSection { face_names: vec!["F1:+z".into(), "F1:-z".into()], thickness_m: 0.002, offset: 0.5 });
        let mut sum = summary();
        sum.mesh_volume_m3 = 4.0e-6;
        let skins = "Shell faces F1:+z and F1:-z face each other 10.000 mm apart, about one wall thickness: if they are the two skins of one wall, keep only one of them, or the wall counts twice and comes out too stiff";
        sum.warnings.push(skins.into());
        let mut pt = SweepPoint::new(100.0, "100 mm");
        record_metrics(&mut pt, &both, &prepared, &completed(&both, sum));
        assert!((pt.modeled_mass_kg.unwrap() - 0.0314).abs() < 1e-9, "{:?}", pt.modeled_mass_kg);
        assert!(pt.warnings.iter().any(|w| w == skins), "{:?}", pt.warnings);

        // The worker's own shell volume, not the picked faces' CAD area: a refined curved wall's
        // mesh area differs from the CAD area, and the model is the mesh.
        let mut sum = summary();
        sum.mesh_volume_m3 = 1.9e-6;
        assert!((study_modeled_mass_kg(&study, &prepared, &sum).unwrap() - 1.9e-6 * 7850.0).abs() < 1e-12);
        // A summary with no shell volume gives no modeled mass rather than a made-up one.
        sum.mesh_volume_m3 = 0.0;
        assert_eq!(study_modeled_mass_kg(&study, &prepared, &sum), None);
        sum.mesh_volume_m3 = f64::NAN;
        assert_eq!(study_modeled_mass_kg(&study, &prepared, &sum), None);
    }
}
