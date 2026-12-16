//! Parametric design sweep (`sim.sweep`): solve one study at several values of one user
//! parameter and report the headline result of each design point.
//!
//! Every point is rebuilt in a scratch copy of the design ([`Session::scratch`]), so the open
//! design, its parameter values, its undo history and its saved state are never touched: the
//! sweep has nothing to restore. [`sweep_from_json`] runs the same sweep from a document's JSON,
//! so the panel can run it off the window thread.

use fx_fea_types::{FeaStudy, MAX_SWEEP_POINTS, MIN_SWEEP_POINTS, SweepPoint, SweepReport, WireAnalysisType, WireResultSummary};
use serde_json::{Value, json};
use solidcraft_doc::Document;
use solidcraft_engine::params::bad;
use solidcraft_engine::{Result, Session};

use crate::schema::{SimSweepParams, SimSweepResult};
use crate::worker::{CancelHandle, CompletedSolve, SolveFailure};
use crate::{
    PreparedStudy, default_exchange_tolerance, load_studies, prepare_study, solve_error, solve_prepared, validate_path_text, validate_study,
};

/// The sweep command's id.
pub(crate) const SWEEP_CMD: &str = "sim.sweep";
/// Largest magnitude a swept value may have.
const MAX_SWEEP_MAGNITUDE: f64 = 1e9;
/// Decimal places a swept value keeps, so a range's `0.30000000000000004` reads `0.3`.
const SWEEP_DECIMALS: usize = 9;
/// Units that mean "no unit" in a parameter's unit field.
const NO_UNIT: [&str; 2] = ["", "none"];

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
    let study = load_studies(doc).studies.into_iter().find(|st| st.id == study_id).ok_or_else(|| format!("no study `{study_id}`"))?;
    validate_study(SWEEP_CMD, &study).map_err(|e| e.to_string())?;
    let parameter = user_parameters(doc)
        .into_iter()
        .find(|p| p.name == parameter)
        .ok_or_else(|| format!("no numeric user parameter `{parameter}` (parameters.list with filter `user`)"))?;
    Ok(SweepPlan { study, parameter })
}

/// The design's mass over the prepared bodies: each body's CAD volume (a single body's meshed
/// volume when the kernel gave none) times its density. `None` when a density or volume is unknown.
pub(crate) fn study_mass_kg(prepared: &PreparedStudy, summary: &WireResultSummary) -> Option<f64> {
    let single = prepared.rest.is_empty();
    let mut total = 0.0;
    for body in prepared.bodies() {
        let volume = body.adapted.geometry.cad_volume_m3.or_else(|| single.then_some(summary.mesh_volume_m3))?;
        let density = body.material.density_kg_m3?;
        total += volume * density;
    }
    (total.is_finite() && total > 0.0).then_some(total)
}

/// A finite metric, else none.
fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// Fill `point`'s headline metrics from a completed solve of `study`.
pub(crate) fn record_metrics(point: &mut SweepPoint, study: &FeaStudy, prepared: &PreparedStudy, completed: &CompletedSolve) {
    let summary = &completed.summary;
    point.solve_hash = Some(completed.staleness.solve_hash.clone());
    point.mass_kg = study_mass_kg(prepared, summary);
    match study.analysis {
        WireAnalysisType::Static
        | WireAnalysisType::ThermalStress { .. }
        | WireAnalysisType::NonlinearStatic { .. }
        | WireAnalysisType::TopologyOpt { .. } => {
            point.max_displacement_m = finite(summary.max_displacement_m);
            point.max_von_mises_pa = finite(summary.max_von_mises_pa);
            point.min_safety_factor = summary.min_safety_factor.and_then(finite);
        }
        WireAnalysisType::Harmonic { .. } => {
            point.max_displacement_m = summary.harmonic.as_ref().and_then(|h| finite(h.peak_amplitude_m));
        }
        WireAnalysisType::DropTest { .. } => {
            point.max_displacement_m = summary.drop_test.as_ref().and_then(|d| finite(d.peak_displacement_m));
            point.max_von_mises_pa = summary.drop_test.as_ref().and_then(|d| finite(d.peak_von_mises_pa));
        }
        WireAnalysisType::RandomVibration { .. } => {
            // The conservative 3σ peak response.
            point.max_displacement_m = summary.psd.as_ref().and_then(|p| finite(p.max_disp_3sigma_m));
            point.max_von_mises_pa = summary.psd.as_ref().and_then(|p| finite(p.max_von_mises_3sigma_pa));
        }
        WireAnalysisType::Modal { .. }
        | WireAnalysisType::Buckle { .. }
        | WireAnalysisType::Thermal
        | WireAnalysisType::TransientThermal { .. }
        | WireAnalysisType::CfdFlow { .. } => {}
    }
    point.first_freq_hz = summary
        .modal
        .as_ref()
        .and_then(|m| m.modes.iter().find(|mode| !mode.is_rigid_body && mode.frequency_hz.is_finite() && mode.frequency_hz > 0.0))
        .map(|mode| mode.frequency_hz);
    point.critical_blf = summary.buckling.as_ref().and_then(|b| b.modes.iter().map(|m| m.load_factor).find(|lf| lf.is_finite() && *lf > 0.0));
    point.max_temperature_c = summary
        .thermal
        .as_ref()
        .map(|t| t.max_temperature_c)
        .or_else(|| summary.transient_thermal.as_ref().map(|t| t.max_temperature_c))
        // A conjugate heat transfer study's hottest point is in the solid.
        .or_else(|| summary.cfd.as_ref().and_then(|c| c.max_solid_temperature_c))
        .and_then(finite);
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
    let solved = prepare_study(&doc_json, &plan.study, default_exchange_tolerance(), worker_bin, cancel).and_then(|prepared| {
        let completed = solve_prepared(&prepared, &plan.study, worker_bin, cache_dir, false, false, cancel, None)?;
        Ok((prepared, completed))
    });
    match solved {
        Ok((prepared, completed)) => {
            let mut point = SweepPoint::new(value, expression);
            record_metrics(&mut point, &plan.study, &prepared, &completed);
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
    Ok(SweepReport {
        study_id: plan.study.id,
        parameter: plan.parameter.name,
        unit: plan.parameter.unit,
        original_expression: plan.parameter.expression,
        points,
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
        record_metrics(&mut point, &study, &prepared, &solved);
        assert!((point.mass_kg.unwrap() - 0.0785).abs() < 1e-9, "{point:?}");
        assert_eq!((point.max_displacement_m, point.max_von_mises_pa, point.min_safety_factor), (Some(2e-5), Some(3e7), Some(8.3)));
        assert_eq!((point.first_freq_hz, point.critical_blf, point.max_temperature_c), (None, None, None));
        assert_eq!(point.solve_hash.as_deref(), Some(solved.staleness.solve_hash.as_str()));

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
        record_metrics(&mut point, &study, &prepared, &completed(modal, &study));
        assert_eq!((point.first_freq_hz, point.max_von_mises_pa, point.max_displacement_m), (Some(812.5), None, None));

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
}
