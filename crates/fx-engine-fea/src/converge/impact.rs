//! Independent time and mesh refinement for explicit drops. Compare the worker's per-increment
//! peaks for each body, since different bodies can strike the floor at different times.
use fx_fea_types::{ImpactConvergence, ImpactRun, WireAnalysisType, WireBodySummary};

use super::{
    CONVERGED_STRESS_REL, CancelHandle, CompletedSolve, ConvergenceReport, ConvergenceVerdict, FeaStudy, LEVELS, ProgressSlot, SolveFailure,
    WireProgress, WireStage, impact_level_study, level_failure, level_from, level_reported_target_size_m, prepared_base_mesh_size,
    refresh_cached_face_names, same_solve_mesh,
};

/// Largest permitted relative energy imbalance for a drop test.
pub const DROP_ENERGY_BALANCE_WARN: f64 = 0.05;

/// Keep the authored step first. If two halvings would hit the worker's exclusive lower bound,
/// split the available interval into thirds, refusing indistinguishable floating-point steps.
pub(super) fn time_scales(study: &FeaStudy) -> Result<[f64; 3], SolveFailure> {
    let WireAnalysisType::DropTest { dt_scale, .. } = study.analysis else {
        return Err(SolveFailure::plain("Impact refinement requires a drop test."));
    };
    let (lo, hi) = crate::DROP_DT_SCALE_RANGE;
    let [middle, fine] = if dt_scale * 0.25 > lo {
        [dt_scale * 0.5, dt_scale * 0.25]
    } else {
        let third = (dt_scale - lo) / 3.0;
        [lo + 2.0 * third, lo + third]
    };
    if !(lo < fine && fine < middle && middle < dt_scale && dt_scale <= hi) {
        return Err(crate::invalid_input(
            "Drop convergence needs three distinct time-step fractions above 0.1.",
            Some(&study.name),
            "Set analysis.dt_scale to a larger starting fraction, for example 0.8",
        ));
    }
    Ok([dt_scale, middle, fine])
}

fn sample(done: &CompletedSolve, mesh: &str, target_size_m: f64, dt_scale: f64) -> Result<ImpactRun, SolveFailure> {
    let s = &done.summary;
    let d = s.drop_test.as_ref().ok_or_else(|| SolveFailure::plain("Missing drop-test results."))?;
    let mut bodies = s.body_summaries.clone();
    // Single-body jobs have no separate body breakdown in the wire protocol.
    if bodies.is_empty() && done.bodies.len() == 1 {
        bodies.push(WireBodySummary {
            id: done.body.clone(),
            element_count: s.element_count,
            node_count: s.node_count,
            max_displacement_m: d.peak_displacement_m,
            max_von_mises_pa: d.peak_von_mises_pa,
            min_safety_factor: s.min_safety_factor,
            min_temperature_c: None,
            max_temperature_c: None,
        });
    }
    Ok(ImpactRun {
        mesh_label: mesh.into(),
        target_size_m,
        element_count: s.element_count,
        node_count: s.node_count,
        dt_scale,
        increments: d.increments,
        min_dt_s: d.min_dt_s,
        duration_s: d.duration_s,
        energy_balance_rel: d.energy_balance_rel,
        peak_von_mises_pa: d.peak_von_mises_pa,
        peak_contact_force_n: d.peak_contact_force_n,
        min_safety_factor: s.min_safety_factor,
        floor_contact_detected: d.floor_contact_detected,
        bodies,
        solve_hash: done.staleness.solve_hash.clone(),
        warnings: s.warnings.clone(),
    })
}

fn positive(x: f64) -> bool {
    x.is_finite() && x > 0.0
}

fn run_issue(run: &ImpactRun, duration: f64, body_ids: &[String]) -> Option<&'static str> {
    if !run.floor_contact_detected || !positive(run.peak_contact_force_n) {
        return Some("A run did not establish floor contact with positive force.");
    }
    // The worker stops within 1e-12 of the requested duration, relative to that duration.
    if !positive(duration) || !positive(run.duration_s) || (run.duration_s - duration).abs() > duration * 1e-12 {
        return Some("A run did not cover the requested duration.");
    }
    if !(0.0..=DROP_ENERGY_BALANCE_WARN).contains(&run.energy_balance_rel) {
        return Some("Energy balance failed the 5% check.");
    }
    if run.increments == 0 || !positive(run.min_dt_s) {
        return Some("The time increment record is incomplete.");
    }
    let body_peak = run.bodies.iter().map(|b| b.max_von_mises_pa).fold(0.0, f64::max);
    if !run.bodies.iter().map(|b| &b.id).eq(body_ids)
        || run.bodies.iter().try_fold(0usize, |total, b| total.checked_add(b.element_count)) != Some(run.element_count)
        || run.bodies.iter().any(|b| b.element_count == 0 || !positive(b.max_von_mises_pa) || !positive(b.max_displacement_m))
        || !positive(run.peak_von_mises_pa)
        || (body_peak - run.peak_von_mises_pa).abs() > 1e-6 * run.peak_von_mises_pa
    {
        return Some("A run lacks consistent element counts and positive peaks for every body.");
    }
    None
}

#[derive(Default)]
struct Changes {
    stress: f64,
    displacement: f64,
    issue: Option<&'static str>,
}

impl Changes {
    fn worst(&self) -> f64 {
        self.stress.max(self.displacement)
    }

    fn series(&mut self, a: &ImpactRun, b: &ImpactRun, c: &ImpactRun, time: bool) {
        self.compare(a, b, time);
        self.compare(b, c, time);
        // Two small changes in the same direction can accumulate beyond the tolerance.
        // Keep this guard separate from the reported worst adjacent changes.
        let drifts = |x: f64, y: f64, z: f64| ((x < y && y < z) || (x > y && y > z)) && (z - x).abs() / z > CONVERGED_STRESS_REL;
        for ((first, middle), last) in a.bodies.iter().zip(&b.bodies).zip(&c.bodies) {
            if drifts(first.max_von_mises_pa, middle.max_von_mises_pa, last.max_von_mises_pa)
                || drifts(first.max_displacement_m, middle.max_displacement_m, last.max_displacement_m)
            {
                self.issue.get_or_insert(if time {
                    "A body's peak stress or displacement drifted in one direction by more than 5% over both time refinements."
                } else {
                    "A body's peak stress or displacement drifted in one direction by more than 5% over both mesh refinements."
                });
            }
        }
    }

    fn compare(&mut self, a: &ImpactRun, b: &ImpactRun, time: bool) {
        if time {
            if a.element_count != b.element_count || a.node_count != b.node_count {
                self.issue = Some("Mesh counts changed during time refinement.");
            } else if b.dt_scale >= a.dt_scale || b.increments <= a.increments || b.min_dt_s >= a.min_dt_s {
                self.issue = Some("Time refinement needs more increments and a smaller minimum step on each mesh.");
            }
        } else if b.element_count <= a.element_count {
            self.issue = Some("Total element counts did not grow on both mesh refinements.");
        }
        for (x, y) in a.bodies.iter().zip(&b.bodies) {
            if time && (x.element_count != y.element_count || x.node_count != y.node_count) {
                self.issue = Some("Body mesh counts changed during time refinement.");
            } else if !time && y.element_count <= x.element_count {
                self.issue = Some("Every body's element count must grow on both mesh refinements.");
            }
            let relative = |previous: f64, next: f64| super::finite_or((next - previous).abs() / next, 1.0);
            self.stress = self.stress.max(relative(x.max_von_mises_pa, y.max_von_mises_pa));
            self.displacement = self.displacement.max(relative(x.max_displacement_m, y.max_displacement_m));
        }
        if self.worst() > CONVERGED_STRESS_REL {
            self.issue.get_or_insert(if time {
                "A body's peak stress or displacement changed by more than 5% with time refinement."
            } else {
                "A body's peak stress or displacement changed by more than 5% with mesh refinement."
            });
        }
    }
}

/// Observed range and a conservative empirical guard against crossing yield. Enlarge both ends
/// by the largest observed change on each axis, added without assuming error cancellation.
fn margins(runs: &[ImpactRun], factor: impl Fn(&ImpactRun) -> Option<f64>) -> Option<([f64; 2], bool)> {
    if runs.len() != LEVELS.len() * 3 {
        return None;
    }
    let mut low = f64::INFINITY;
    let mut high = 0.0_f64;
    let mut time = 0.0_f64;
    let mut mesh = 0.0_f64;
    let mut previous_mesh: Option<f64> = None;
    for row in runs.as_chunks::<3>().0 {
        let mut previous_time: Option<f64> = None;
        for run in row {
            let sf = factor(run).filter(|&v| positive(v))?;
            low = low.min(sf);
            high = high.max(sf);
            if let Some(prev) = previous_time {
                time = time.max((prev - sf).abs());
            }
            previous_time = Some(sf);
        }
        if let (Some(prev), Some(sf)) = (previous_mesh, previous_time) {
            mesh = mesh.max((prev - sf).abs());
        }
        previous_mesh = previous_time;
    }
    let guard = time + mesh;
    Some(([low, high], low - guard <= 1.0 && high + guard >= 1.0))
}

fn assess(runs: Vec<ImpactRun>, same_mesh: bool, duration: f64, body_ids: &[String]) -> (ImpactConvergence, f64, f64, String) {
    let mut time = Changes::default();
    let mut mesh = Changes::default();
    if !same_mesh {
        time.issue = Some("The mesh changed during time refinement.");
    }
    let (rows, _) = runs.as_chunks::<3>();
    for [first, middle, last] in rows {
        time.series(first, middle, last, true);
    }
    if let [[_, _, coarse], [_, _, medium], [_, _, fine]] = rows {
        mesh.series(coarse, medium, fine, false);
    }
    let incomplete = if runs.len() != LEVELS.len() * 3 {
        Some("Drop refinement requires three time steps on each of three meshes.")
    } else {
        runs.iter().find_map(|r| run_issue(r, duration, body_ids))
    };
    let time_converged = incomplete.is_none() && time.issue.is_none();
    let mesh_converged = time_converged && mesh.issue.is_none();
    let global = margins(&runs, |r| r.min_safety_factor);
    let threshold_ambiguous = global.is_none_or(|(_, crosses)| crosses)
        || body_ids.iter().enumerate().any(|(i, _)| margins(&runs, |r| r.bodies.get(i)?.min_safety_factor).is_none_or(|(_, crosses)| crosses));
    let reason = incomplete
        .or(time.issue)
        .or(mesh.issue)
        .unwrap_or("Every body's peak stress and displacement settled within 5% on both time and mesh refinements.");
    let mut explanation = reason.to_owned();
    if threshold_ambiguous && incomplete.is_none() {
        explanation.push_str(" Yield data are incomplete or the safety factor range reaches 1 after allowing for the largest time and mesh changes.");
    }
    explanation.push_str(" Impact safety factors are diagnostic only. Numerical refinement cannot validate the impact model.");
    let impact = ImpactConvergence {
        runs,
        time_converged,
        mesh_converged,
        threshold_ambiguous,
        time_peak_change_rel: time.worst(),
        mesh_peak_change_rel: mesh.worst(),
        safety_factor_range: global.map(|(range, _)| range),
    };
    (impact, time.displacement.max(mesh.displacement), time.stress.max(mesh.stress), explanation)
}

pub(super) fn run(
    prepared: &crate::PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<(ConvergenceReport, CompletedSolve), SolveFailure> {
    let WireAnalysisType::DropTest { duration_s, .. } = study.analysis else {
        return Err(SolveFailure::plain("Impact refinement requires a drop test."));
    };
    let scales = time_scales(study)?;
    let h_med = prepared_base_mesh_size(study, prepared)
        .ok_or_else(|| SolveFailure::plain(format!("body `{}` has no size to base the mesh study on", study.body)))?;
    let total = LEVELS.len() * scales.len();
    let mut runs = Vec::with_capacity(total);
    let mut levels = Vec::with_capacity(LEVELS.len());
    let mut same_mesh = true;
    let mut fine = None;
    for (name, factor) in LEVELS {
        // Keep just one prior field set for the mesh identity check within a time series.
        fine = None;
        for scale in scales {
            if cancel.is_some_and(CancelHandle::is_cancelled) {
                return Err(SolveFailure::cancelled());
            }
            let level = impact_level_study(study, prepared, h_med, factor, scale);
            let label = format!("{name} dt_scale={scale} ({}/{total})", runs.len() + 1);
            if let Some(slot) = progress {
                slot.set_level(Some((&label, runs.len(), total)));
                slot.set(WireProgress { stage: WireStage::Validating, message: String::new(), fraction: Some(0.0) });
            }
            let result = crate::solve_prepared(prepared, &level, worker_bin, cache_dir, false, false, cancel, progress);
            if let Some(slot) = progress {
                slot.set_level(None);
            }
            if cancel.is_some_and(CancelHandle::is_cancelled) {
                return Err(SolveFailure::cancelled());
            }
            let mut done = result.map_err(|e| level_failure(&label, e))?;
            refresh_cached_face_names(&mut done, prepared);
            if let Some(prev) = &fine {
                same_mesh &= same_solve_mesh(prev, &done);
            }
            let target = level_reported_target_size_m(&level, h_med * factor);
            runs.push(sample(&done, name, target, scale).map_err(|e| level_failure(&label, e))?);
            fine = Some(done);
        }
        if let (Some(done), Some(last)) = (&fine, runs.last()) {
            levels.push(level_from(name, last.target_size_m, done, last.peak_von_mises_pa));
        }
    }
    let fine = fine.ok_or_else(|| SolveFailure::plain("The drop test solved no levels."))?;
    let (impact, disp_change_rel, stress_change_rel, explanation) = assess(runs, same_mesh, duration_s, &fine.bodies);
    let verdict = if impact.time_converged && impact.mesh_converged && !impact.threshold_ambiguous {
        ConvergenceVerdict::Converged
    } else {
        ConvergenceVerdict::Refining
    };
    let report = ConvergenceReport {
        study_id: study.id.clone(),
        body: fine.body.clone(),
        tracked_target: None,
        levels,
        impact: Some(impact),
        disp_change_rel,
        stress_change_rel,
        verdict,
        safety_factor_withheld: true,
        safety_factor: None,
        explanation,
    };
    Ok((report, fine))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refines_authored_scale_without_touching_the_exclusive_bound() {
        let mut study: FeaStudy = serde_json::from_value(serde_json::json!({
            "id":"d", "body":"cube", "name":"drop",
            "material":{"name":"steel", "young_pa":2e11, "poisson":0.3},
            "analysis":{"kind":"drop_test", "dt_scale":0.8}
        }))
        .unwrap();
        assert_eq!(time_scales(&study).unwrap(), [0.8, 0.4, 0.2]);
        for scale in [0.4, 0.2, 0.1001, 0.1_f64.next_up(), 0.1, 1.01, f64::NAN] {
            if let WireAnalysisType::DropTest { dt_scale, .. } = &mut study.analysis {
                *dt_scale = scale;
            }
            if scale > 0.1_f64.next_up() && scale <= 1.0 {
                let [a, b, c] = time_scales(&study).unwrap();
                assert!(a == scale && a > b && b > c && c > 0.1);
            } else {
                assert!(time_scales(&study).is_err());
            }
        }
    }

    fn grid() -> Vec<ImpactRun> {
        let mut runs = Vec::new();
        for (mesh, (name, factor)) in LEVELS.into_iter().enumerate() {
            let count = 100 * (mesh + 1);
            let body = |name: &str, peak: f64| WireBodySummary {
                id: name.into(),
                element_count: count,
                node_count: count,
                max_von_mises_pa: peak,
                max_displacement_m: 1e-3,
                min_safety_factor: Some(200e6 / peak),
                min_temperature_c: None,
                max_temperature_c: None,
            };
            for (step, dt_scale) in [0.8, 0.4, 0.2].into_iter().enumerate() {
                let increments = 1000 << step;
                runs.push(ImpactRun {
                    mesh_label: name.into(),
                    target_size_m: 0.01 * factor,
                    dt_scale,
                    element_count: 2 * count,
                    node_count: 2 * count,
                    duration_s: 0.001,
                    increments,
                    min_dt_s: 0.001 / increments as f64,
                    peak_von_mises_pa: 100e6,
                    floor_contact_detected: true,
                    peak_contact_force_n: 100.0,
                    energy_balance_rel: 0.001,
                    min_safety_factor: Some(2.0),
                    bodies: vec![body("first", 100e6), body("second", 50e6)],
                    solve_hash: format!("{mesh}-{step}"),
                    warnings: vec![],
                });
            }
        }
        runs
    }

    fn checks(runs: Vec<ImpactRun>) -> ImpactConvergence {
        assess(runs, true, 0.001, &["first".into(), "second".into()]).0
    }

    #[test]
    fn requires_both_successive_changes_per_body_even_below_the_global_peak() {
        let stable = checks(grid());
        assert!(stable.time_converged && stable.mesh_converged && !stable.threshold_ambiguous);
        assert_eq!(stable.safety_factor_range, Some([2.0, 2.0]));
        for row in [0, 3, 6] {
            let mut r = grid();
            r[row].bodies[1].max_von_mises_pa = 47.5e6;
            assert!(checks(r.clone()).time_converged);
            r[row].bodies[1].max_von_mises_pa = 45e6;
            let unstable = checks(r);
            assert!(!unstable.time_converged && !unstable.mesh_converged);
            assert_eq!(unstable.time_peak_change_rel, 0.1);
        }
        let mut r = grid();
        for run in &mut r[..3] {
            run.bodies[1].max_displacement_m = 1.1e-3;
        }
        let result = checks(r);
        assert!(result.time_converged && !result.mesh_converged);
        assert!((result.mesh_peak_change_rel - 0.1).abs() < 1e-12);
    }

    #[test]
    fn rejects_accumulating_drift_without_changing_adjacent_peak_metrics() {
        for (trend, expected) in [([100., 104., 108.], 4. / 104.), ([108., 104., 100.], 4. / 100.)] {
            let mut r = grid();
            for row in r.as_chunks_mut::<3>().0 {
                for (run, level) in row.iter_mut().zip(trend) {
                    run.bodies[1].max_von_mises_pa = level * 0.5e6;
                }
            }
            let (impact, _, stress, why) = assess(r, true, 0.001, &["first".into(), "second".into()]);
            assert!(!impact.time_converged && why.contains("drifted") && why.contains("time refinements"), "{why}");
            assert!((impact.time_peak_change_rel - expected).abs() < 1e-12);
            assert_eq!(stress, impact.time_peak_change_rel);

            let mut r = grid();
            for (row, level) in r.as_chunks_mut::<3>().0.iter_mut().zip(trend) {
                for run in row {
                    run.bodies[1].max_displacement_m = level * 1e-5;
                }
            }
            let (impact, disp, _, why) = assess(r, true, 0.001, &["first".into(), "second".into()]);
            assert!(impact.time_converged && !impact.mesh_converged && why.contains("drifted") && why.contains("mesh refinements"), "{why}");
            assert!((impact.mesh_peak_change_rel - expected).abs() < 1e-12);
            assert_eq!(disp, impact.mesh_peak_change_rel);
        }
        // Exactly 5% end to end is within tolerance, even with two nonzero changes.
        let mut r = grid();
        for (row, peak) in r.as_chunks_mut::<3>().0.iter_mut().zip([47.5e6, 49e6, 50e6]) {
            for run in row {
                run.bodies[1].max_von_mises_pa = peak;
            }
        }
        let stable = checks(r);
        assert!(stable.time_converged && stable.mesh_converged && !stable.threshold_ambiguous);
    }

    #[test]
    fn refuses_incomplete_event_or_refinement_evidence() {
        for edit in [
            (|r: &mut ImpactRun| r.floor_contact_detected = false) as fn(&mut ImpactRun),
            |r| r.peak_contact_force_n = 0.0,
            |r| r.energy_balance_rel = 0.051,
            |r| r.energy_balance_rel = f64::NAN,
            |r| r.increments = 1000,
            |r| r.min_dt_s = 1e-6,
            |r| r.duration_s = 0.00099,
            |r| r.bodies.truncate(1),
            |r| r.bodies[1].id = "first".into(),
        ] {
            let mut r = grid();
            edit(&mut r[1]);
            assert!(!checks(r).time_converged);
        }
        assert!(!assess(grid(), false, 0.001, &["first".into(), "second".into()]).0.time_converged);
        let mut partial = grid();
        partial.pop();
        let result = checks(partial);
        assert!(!result.time_converged && !result.mesh_converged && result.safety_factor_range.is_none());
        let mut r = grid();
        for run in &mut r[6..] {
            run.bodies[0].element_count = 400;
            run.bodies[1].element_count = 200;
        }
        let result = checks(r);
        assert!(result.time_converged && !result.mesh_converged);
    }

    #[test]
    fn uncertainty_detects_a_non_governing_body_near_yield_even_before_a_reversal() {
        for sf in [None, Some(0.99), Some(1.0), Some(1.01)] {
            let mut r = grid();
            for run in &mut r {
                run.min_safety_factor = Some(0.8);
                run.bodies[0].min_safety_factor = Some(0.8);
                run.bodies[1].min_safety_factor = Some(1.03);
            }
            r[8].bodies[1].min_safety_factor = sf;
            let impact = checks(r);
            assert!(impact.time_converged && impact.mesh_converged && impact.threshold_ambiguous);
        }
    }
}
