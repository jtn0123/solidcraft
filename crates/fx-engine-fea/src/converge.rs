//! 3-level (Coarse / Medium / Fine) mesh convergence study and stress-singularity detector.
//!
//! The study solves the same setup on three meshes (1.5x, 1x and 0.65x the base element size,
//! local refinements scaled alike), tracks one stress (a probe point, a face's peak or the global
//! peak), and classifies the trend with [`classify_convergence`]: converged, still refining, or a
//! probable singularity (displacement settles while stress keeps climbing), for which the headline
//! safety factor is withheld.

use fx_fea_types::{
    ConvergenceLevel, ConvergenceReport, ConvergenceVerdict, FIELD_VON_MISES_AVG, FIELD_VON_MISES_UNAVG, FeaStudy, FieldLocation, WireProgress,
    WireResultSummary, WireStage, WireSurfaceField,
};
use solidcraft_exchange::Tolerance;

use crate::worker::{CancelHandle, CompletedSolve, ProgressSlot, SolveFailure};

/// The study's mesh levels: name and element-size factor on the base (Medium) size.
pub const LEVELS: [(&str, f64); 3] = [("Coarse", 1.5), ("Medium", 1.0), ("Fine", 0.65)];

/// Base element size, as a fraction of the body's bounding-box diagonal, when the study's mesh is
/// automatic.
pub const AUTO_SIZE_FRACTION: f64 = 0.06;

/// Converged: displacement changes at most this much (relative) from Medium to Fine.
pub const CONVERGED_DISP_REL: f64 = 0.02;
/// Converged: tracked stress changes at most this much (relative) from Medium to Fine.
pub const CONVERGED_STRESS_REL: f64 = 0.05;

/// Singularity: displacement has settled (relative change from Medium to Fine at most this).
const SINGULAR_DISP_REL: f64 = 0.03;
/// Singularity: tracked stress still changes more than this from Medium to Fine.
const SINGULAR_STRESS_REL: f64 = 0.12;
/// Singularity: Fine stress exceeds Coarse stress by this ratio ...
const SINGULAR_GROWTH: f64 = 1.25;
/// ... or the Fine mesh's stress-jump indicator exceeds this.
const SINGULAR_JUMP_REL: f64 = 0.25;
/// Singularity: the Medium-to-Fine growth is at least this share of the Coarse-to-Medium growth
/// (it is not dying out).
const SINGULAR_PERSISTENCE: f64 = 0.45;

/// The verdict tuple of [`classify_convergence`]: `(disp_change_rel, stress_change_rel, verdict,
/// safety_factor_withheld, safety_factor, explanation)`.
pub type Classification = (f64, f64, ConvergenceVerdict, bool, Option<f64>, String);

fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

fn mpa(pa: f64) -> f64 {
    pa * 1e-6
}

fn pct(rel: f64) -> f64 {
    rel * 100.0
}

/// Classify a convergence study's levels (Coarse, Medium, Fine in order) against the material's
/// yield strength. Fewer than two levels is never converged.
#[must_use]
pub fn classify_convergence(levels: &[ConvergenceLevel], yield_pa: Option<f64>) -> Classification {
    let Some(fine) = levels.last() else {
        return (1.0, 1.0, ConvergenceVerdict::Refining, false, None, "No mesh levels were solved.".to_owned());
    };
    let s_fine = fine.tracked_von_mises_pa;
    let safety_factor = yield_pa.filter(|y| y.is_finite() && *y > 0.0).filter(|_| s_fine.is_finite() && s_fine > 0.0).map(|y| y / s_fine);
    let Some(med) = levels.len().checked_sub(2).and_then(|i| levels.get(i)) else {
        return (
            1.0,
            1.0,
            ConvergenceVerdict::Refining,
            false,
            safety_factor,
            "Only one mesh level was solved: convergence cannot be judged.".to_owned(),
        );
    };

    let u_fine = fine.max_displacement_m;
    let u_med = med.max_displacement_m;
    let s_med = med.tracked_von_mises_pa;
    let disp_change_rel = finite_or((u_fine - u_med).abs() / u_fine.max(1e-18), 1.0);
    let stress_change_rel = finite_or((s_fine - s_med).abs() / s_fine.max(1e-12), 1.0);

    if levels.len() == 3
        && let Some(coarse) = levels.first()
    {
        let s_coarse = coarse.tracked_von_mises_pa;
        let climbing = s_fine > s_med && s_med > s_coarse;
        let grew = s_fine / s_coarse.max(1e-12) > SINGULAR_GROWTH || fine.stress_jump_rel > SINGULAR_JUMP_REL;
        let late_growth = (s_fine - s_med) / s_med.max(1e-12);
        let early_growth = (s_med - s_coarse) / s_coarse.max(1e-12);
        let persistent = late_growth >= SINGULAR_PERSISTENCE * early_growth;
        let avg_singular = climbing && stress_change_rel > SINGULAR_STRESS_REL && grew && persistent;

        // Nodal averaging can smear a 3D re-entrant corner singularity so the averaged peak climbs
        // more modestly while the unaveraged element peak explodes and the element-to-element jump
        // stays huge. Only check this when tracking the global peak so a probe placed away from a
        // sharp corner can still converge cleanly.
        let tracking_global = (s_fine - fine.global_max_von_mises_pa).abs() <= 1e-6 * fine.global_max_von_mises_pa.max(1.0);
        let (u0, u1, u2) = (coarse.max_unaveraged_von_mises_pa, med.max_unaveraged_von_mises_pa, fine.max_unaveraged_von_mises_pa);
        let unavg_climbing = u2 > u1 && u1 > u0;
        let unavg_change_rel = finite_or((u2 - u1).abs() / u2.max(1e-12), 0.0);
        let unavg_late = (u2 - u1) / u1.max(1e-12);
        let unavg_early = (u1 - u0) / u0.max(1e-12);
        let unavg_singular = tracking_global
            && climbing
            && stress_change_rel > CONVERGED_STRESS_REL
            && unavg_climbing
            && unavg_change_rel > SINGULAR_STRESS_REL
            && u2 / u0.max(1e-12) > SINGULAR_GROWTH
            && unavg_late >= SINGULAR_PERSISTENCE * unavg_early
            && fine.stress_jump_rel >= 0.40;

        if disp_change_rel <= SINGULAR_DISP_REL && (avg_singular || unavg_singular) {
            let explanation = if avg_singular {
                format!(
                    "Displacement has settled ({:.1}% change from Medium to Fine) but the tracked stress keeps climbing with every \
                     refinement ({:.2} -> {:.2} -> {:.2} MPa, {:.0}% from Medium to Fine). This is the signature of a stress \
                     singularity: a sharp re-entrant corner, a point or edge support, or a point load, where the elastic stress is \
                     unbounded and no mesh converges. The safety factor is withheld. Add a fillet to the sharp corner (or spread the \
                     support or load over a real area), or probe the stress a few elements away from the corner, then run the mesh \
                     study again.",
                    pct(disp_change_rel),
                    mpa(s_coarse),
                    mpa(s_med),
                    mpa(s_fine),
                    pct(stress_change_rel)
                )
            } else {
                format!(
                    "Displacement has settled ({:.1}% change from Medium to Fine) while the unaveraged corner stress keeps climbing \
                     ({:.2} -> {:.2} -> {:.2} MPa, {:.0}% from Medium to Fine; averaged peak {:.2} -> {:.2} -> {:.2} MPa) and the \
                     element-to-element stress jump remains {:.0}%. This is the signature of a stress singularity at a sharp \
                     re-entrant corner or support edge where elastic stress is unbounded. The safety factor is withheld. Add a \
                     fillet to the sharp corner, or probe the stress away from the corner, then run the mesh study again.",
                    pct(disp_change_rel),
                    mpa(u0),
                    mpa(u1),
                    mpa(u2),
                    pct(unavg_change_rel),
                    mpa(s_coarse),
                    mpa(s_med),
                    mpa(s_fine),
                    pct(fine.stress_jump_rel)
                )
            };
            return (disp_change_rel, stress_change_rel, ConvergenceVerdict::ProbablySingular, true, None, explanation);
        }
    }

    if disp_change_rel <= CONVERGED_DISP_REL && stress_change_rel <= CONVERGED_STRESS_REL {
        let explanation = format!(
            "From Medium to Fine the displacement changed {:.1}% and the tracked stress {:.1}% (limits {:.0}% and {:.0}%): \
             the results are mesh-converged.",
            pct(disp_change_rel),
            pct(stress_change_rel),
            pct(CONVERGED_DISP_REL),
            pct(CONVERGED_STRESS_REL)
        );
        return (disp_change_rel, stress_change_rel, ConvergenceVerdict::Converged, false, safety_factor, explanation);
    }

    let explanation = format!(
        "The results still change with the mesh: from Medium to Fine the displacement changed {:.1}% and the tracked stress \
         {:.1}% (converged needs at most {:.0}% and {:.0}%). Refine the mesh (a smaller element size, or a local refinement \
         at the peak) and run the mesh study again before trusting the stress.",
        pct(disp_change_rel),
        pct(stress_change_rel),
        pct(CONVERGED_DISP_REL),
        pct(CONVERGED_STRESS_REL)
    );
    (disp_change_rel, stress_change_rel, ConvergenceVerdict::Refining, false, safety_factor, explanation)
}

/// Largest axis extent of `positions_m` (metres), from per-axis minima and maxima.
fn max_axis_extent(positions_m: &[[f64; 3]]) -> f64 {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in positions_m {
        for k in 0..3 {
            if let (Some(c), Some(l), Some(h)) = (p.get(k), lo.get_mut(k), hi.get_mut(k)) {
                *l = l.min(*c);
                *h = h.max(*c);
            }
        }
    }
    (0..3).filter_map(|k| Some(hi.get(k)? - lo.get(k)?)).filter(|e| e.is_finite()).fold(0.0, f64::max)
}

/// The base (Medium) element size: the study's own target size, else [`AUTO_SIZE_FRACTION`] of
/// the body's bounding-box diagonal (`body_size_m`, the kernel's size), else of its largest axis
/// extent. `None` when nothing gives a positive size.
#[must_use]
pub fn base_mesh_size(study: &FeaStudy, body_size_m: f64, positions_m: &[[f64; 3]]) -> Option<f64> {
    if let Some(h) = study.mesh.target_size_m.filter(|h| h.is_finite() && *h > 0.0) {
        return Some(h);
    }
    let diag = if body_size_m.is_finite() && body_size_m > 0.0 { body_size_m } else { max_axis_extent(positions_m) };
    let h = AUTO_SIZE_FRACTION * diag;
    (h.is_finite() && h > 0.0).then_some(h)
}

/// `study` meshed at `target_size_m`, with every local refinement scaled by `factor`.
#[must_use]
pub fn level_study(study: &FeaStudy, target_size_m: f64, factor: f64) -> FeaStudy {
    let mut level = study.clone();
    level.mesh.target_size_m = Some(target_size_m);
    for local in &mut level.mesh.local_sizes {
        local.target_size_m *= factor;
    }
    level
}

/// Index of the exterior node nearest `point_m` (squared distance, no roots).
#[must_use]
pub fn nearest_vertex(field: &WireSurfaceField, point_m: [f64; 3]) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, p) in field.positions_m.iter().enumerate() {
        let d2: f64 = p.iter().zip(point_m.iter()).map(|(a, b)| (f64::from(*a) - b) * (f64::from(*a) - b)).sum();
        if d2.is_finite() && best.is_none_or(|(_, bd)| d2 < bd) {
            best = Some((i, d2));
        }
    }
    best.map(|(i, _)| i)
}

/// The stress a study tracks on one level's results, and whether the target was found there
/// (`false`: the global peak stands in).
#[must_use]
pub fn tracked_stress(
    summary: &WireResultSummary,
    field: Option<&WireSurfaceField>,
    face_name: Option<&str>,
    probe_point_m: Option<[f64; 3]>,
) -> (f64, bool) {
    let global = summary.max_von_mises_pa;
    if face_name.is_none() && probe_point_m.is_none() {
        return (global, true);
    }
    let Some(field) = field else { return (global, false) };
    let Some(vm) = field.field(0, FIELD_VON_MISES_AVG).filter(|f| f.location == FieldLocation::Node) else {
        return (global, false);
    };
    if let Some(point) = probe_point_m {
        return match nearest_vertex(field, point).and_then(|i| vm.values.get(i)) {
            Some(v) if v.is_finite() => (f64::from(*v), true),
            _ => (global, false),
        };
    }
    let Some(face_idx) = face_name.and_then(|name| field.face_names.iter().position(|f| f == name)) else {
        return (global, false);
    };
    let mut peak: Option<f32> = None;
    for (tri, corners) in field.tri_indices.iter().enumerate() {
        if field.tri_face.get(tri).is_none_or(|f| *f as usize != face_idx) {
            continue;
        }
        for v in corners.iter().filter_map(|c| vm.values.get(*c as usize)).filter(|v| v.is_finite()) {
            peak = Some(peak.map_or(*v, |p| p.max(*v)));
        }
    }
    peak.map_or((global, false), |p| (f64::from(p), true))
}

/// The unaveraged peak von Mises stress of one solve: the worker's stress-jump statistic, else
/// the surface's unaveraged field, else the averaged peak.
#[must_use]
pub fn max_unaveraged_von_mises_pa(summary: &WireResultSummary, field: Option<&WireSurfaceField>) -> f64 {
    if let Some(jump) = &summary.stress_jump {
        return jump.max_unaveraged_von_mises_pa;
    }
    field.and_then(|f| f.field(0, FIELD_VON_MISES_UNAVG)).map_or(summary.max_von_mises_pa, |f| f64::from(f.max_val))
}

fn level_from(label: &str, target_size_m: f64, done: &CompletedSolve, tracked: f64) -> ConvergenceLevel {
    let sum = &done.summary;
    ConvergenceLevel {
        label: label.to_owned(),
        target_size_m,
        element_count: sum.element_count,
        node_count: sum.node_count,
        dof_count: sum.dof_count,
        max_displacement_m: sum.max_displacement_m,
        tracked_von_mises_pa: tracked,
        global_max_von_mises_pa: sum.max_von_mises_pa,
        max_unaveraged_von_mises_pa: max_unaveraged_von_mises_pa(sum, done.surface_field.as_ref()),
        stress_jump_rel: sum.stress_jump.as_ref().map_or(0.0, |j| j.max_jump_rel),
        min_scaled_jacobian: sum.min_scaled_jacobian,
        solve_hash: done.staleness.solve_hash.clone(),
        elapsed_ms: sum.mesh_elapsed_ms.saturating_add(sum.solve_elapsed_ms),
    }
}

fn level_failure(level: &str, mut fail: SolveFailure) -> SolveFailure {
    if fail.is_cancelled() {
        return fail;
    }
    fail.message = format!("{level} mesh: {}", fail.message);
    if let Some(we) = fail.wire_error.as_deref_mut() {
        we.message = format!("{level} mesh: {}", we.message);
    }
    fail
}

/// What the report says it tracked.
fn tracked_target(face_name: Option<&str>, probe_point_m: Option<[f64; 3]>) -> Option<String> {
    if let Some(p) = probe_point_m {
        return Some(format!("probe at ({:.3}, {:.3}, {:.3}) mm", p[0] * 1e3, p[1] * 1e3, p[2] * 1e3));
    }
    face_name.map(|f| format!("face {f}"))
}

/// Run the 3-level convergence study on `study`, reporting `Coarse (1/3)` .. `Fine (3/3)` progress.
/// Returns the report and the Fine level's solve (for display).
///
/// # Errors
/// The design or a level's solve failed, or the study was cancelled.
#[allow(clippy::too_many_arguments)]
pub fn run_convergence_study(
    doc_json: &str,
    study: &FeaStudy,
    tolerance: Tolerance,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    face_name: Option<&str>,
    probe_point_m: Option<[f64; 3]>,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<(ConvergenceReport, CompletedSolve), SolveFailure> {
    refuse_modal(study)?;
    let prepared = crate::prepare_study(doc_json, study, tolerance, worker_bin, cancel)?;
    converge_prepared(&prepared, study, worker_bin, cache_dir, face_name, probe_point_m, cancel, progress)
}

/// The 3-level study tracks peak linear static stress, which modal, linear buckling, pure thermal
/// (steady or transient), nonlinear and harmonic studies do not compute.
fn refuse_modal(study: &FeaStudy) -> Result<(), SolveFailure> {
    match crate::converge_refusal(&study.analysis) {
        None => Ok(()),
        Some(refusal) => {
            let hint = if study.analysis.is_buckle() {
                "Run the buckling study with Solve instead"
            } else if study.analysis.is_thermal() {
                "Run the thermal study with Solve instead, or switch it to Thermal Stress to check stress convergence"
            } else if study.analysis.is_cfd() {
                "Run the CFD study with Solve instead, and refine its cell size to check the flow"
            } else if study.analysis.is_transient_thermal() {
                "Run the transient thermal study with Solve instead"
            } else if study.analysis.is_harmonic() {
                "Run the harmonic study with Solve instead"
            } else if study.analysis.is_nonlinear() {
                "Run the nonlinear study with Solve instead"
            } else {
                "Run the modal study with Solve instead"
            };
            Err(crate::invalid_input(refusal, Some(&study.name), hint))
        }
    }
}

/// [`run_convergence_study`] on already prepared geometry.
#[allow(clippy::too_many_arguments)]
pub(crate) fn converge_prepared(
    prepared: &crate::PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    face_name: Option<&str>,
    probe_point_m: Option<[f64; 3]>,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<(ConvergenceReport, CompletedSolve), SolveFailure> {
    refuse_modal(study)?;
    let h_med = base_mesh_size(study, prepared.body_size_m, &prepared.primary.adapted.geometry.positions_m)
        .ok_or_else(|| SolveFailure::plain(format!("body `{}` has no size to base the mesh study on", study.body)))?;

    let mut levels = Vec::with_capacity(LEVELS.len());
    let mut fine: Option<CompletedSolve> = None;
    let mut target_missing = false;
    for (i, (name, factor)) in LEVELS.iter().enumerate() {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Err(SolveFailure::cancelled());
        }
        let label = format!("{name} ({}/{})", i + 1, LEVELS.len());
        if let Some(slot) = progress {
            slot.set_level(Some((&label, i, LEVELS.len())));
            slot.set(WireProgress { stage: WireStage::Validating, message: String::new(), fraction: Some(0.0) });
        }
        let h = h_med * factor;
        let level = level_study(study, h, *factor);
        let done =
            crate::solve_prepared(prepared, &level, worker_bin, cache_dir, false, false, cancel, progress).map_err(|f| level_failure(name, f))?;
        let (tracked, found) = tracked_stress(&done.summary, done.surface_field.as_ref(), face_name, probe_point_m);
        target_missing |= !found;
        levels.push(level_from(name, h, &done, tracked));
        fine = Some(done);
    }
    if let Some(slot) = progress {
        slot.set_level(None);
    }
    let fine = fine.ok_or_else(|| SolveFailure::plain("the mesh study solved no levels"))?;

    let (disp_change_rel, stress_change_rel, verdict, safety_factor_withheld, safety_factor, mut explanation) =
        classify_convergence(&levels, prepared.primary.material.yield_pa);
    let mut target = tracked_target(face_name, probe_point_m);
    if target_missing && target.is_some() {
        explanation.push_str(" The tracked target was not found on every mesh; the global peak stress stood in.");
        target = target.map(|t| format!("{t} (global peak used)"));
    }
    let report = ConvergenceReport {
        study_id: study.id.clone(),
        body: fine.body.clone(),
        tracked_target: target,
        levels,
        disp_change_rel,
        stress_change_rel,
        verdict,
        safety_factor_withheld,
        safety_factor,
        explanation,
    };
    Ok((report, fine))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fx_fea_types::{NamedScalarField, SurfaceFrame, WireLimits, WireLocalMeshSize, WireMaterial, WireMeshSettings};

    fn level(label: &str, u: f64, s: f64, jump: f64) -> ConvergenceLevel {
        ConvergenceLevel {
            label: label.into(),
            target_size_m: 0.002,
            element_count: 100,
            node_count: 200,
            dof_count: 600,
            max_displacement_m: u,
            tracked_von_mises_pa: s,
            global_max_von_mises_pa: s,
            max_unaveraged_von_mises_pa: s,
            stress_jump_rel: jump,
            min_scaled_jacobian: 0.5,
            solve_hash: label.into(),
            elapsed_ms: 1,
        }
    }

    #[test]
    fn converging_levels_are_converged_with_a_safety_factor() {
        let levels = [level("Coarse", 1.00e-4, 95e6, 0.05), level("Medium", 1.005e-4, 99e6, 0.03), level("Fine", 1.006e-4, 100e6, 0.02)];
        let (d, s, verdict, withheld, sf, why) = classify_convergence(&levels, Some(250e6));
        assert_eq!(verdict, ConvergenceVerdict::Converged, "{why}");
        assert!(d <= CONVERGED_DISP_REL && s <= CONVERGED_STRESS_REL, "{d} {s}");
        assert!(!withheld);
        assert!((sf.unwrap() - 2.5).abs() < 1e-12);
        assert!(why.contains("mesh-converged"));
    }

    #[test]
    fn still_changing_levels_are_refining_and_keep_the_safety_factor() {
        let levels = [level("Coarse", 0.80e-4, 60e6, 0.1), level("Medium", 0.90e-4, 80e6, 0.1), level("Fine", 1.00e-4, 100e6, 0.1)];
        let (d, _s, verdict, withheld, sf, why) = classify_convergence(&levels, Some(200e6));
        assert_eq!(verdict, ConvergenceVerdict::Refining, "{why}");
        assert!(d > SINGULAR_DISP_REL, "displacement still moving rules out a singularity");
        assert!(!withheld);
        assert!((sf.unwrap() - 2.0).abs() < 1e-12);
        // No yield strength: no safety factor, still not withheld.
        let (_, _, _, withheld, sf, _) = classify_convergence(&levels, None);
        assert!(!withheld && sf.is_none());
    }

    #[test]
    fn settled_displacement_with_climbing_stress_is_a_probable_singularity_and_withholds_the_safety_factor() {
        // Re-entrant corner: displacement settled, stress up 40% then 30%.
        let levels = [level("Coarse", 1.000e-4, 100e6, 0.1), level("Medium", 1.010e-4, 140e6, 0.2), level("Fine", 1.012e-4, 182e6, 0.3)];
        let (d, s, verdict, withheld, sf, why) = classify_convergence(&levels, Some(250e6));
        assert_eq!(verdict, ConvergenceVerdict::ProbablySingular, "{why}");
        assert!(d <= SINGULAR_DISP_REL && s > SINGULAR_STRESS_REL);
        assert!(withheld && sf.is_none(), "a singular stress must never yield a safety factor");
        assert!(why.contains("re-entrant corner") && why.contains("fillet") && why.contains("away from the corner"), "{why}");

        // Growth dying out (30% then 13%, below 45% of the first step) is refinement, not a singularity.
        let fading = [level("Coarse", 1.000e-4, 100e6, 0.3), level("Medium", 1.010e-4, 130e6, 0.3), level("Fine", 1.012e-4, 147e6, 0.3)];
        let (_, _, verdict, withheld, _, _) = classify_convergence(&fading, Some(250e6));
        assert_eq!(verdict, ConvergenceVerdict::Refining);
        assert!(!withheld);

        // Falling stress is never a singularity.
        let falling = [level("Coarse", 1.0e-4, 182e6, 0.5), level("Medium", 1.0e-4, 140e6, 0.5), level("Fine", 1.0e-4, 100e6, 0.5)];
        assert_ne!(classify_convergence(&falling, None).2, ConvergenceVerdict::ProbablySingular);

        // A small total climb counts when the fine mesh's stress jump is large.
        let jumpy = [level("Coarse", 1.0e-4, 100e6, 0.1), level("Medium", 1.0e-4, 106e6, 0.1), level("Fine", 1.0e-4, 121e6, 0.4)];
        assert_eq!(classify_convergence(&jumpy, None).2, ConvergenceVerdict::ProbablySingular);
    }

    #[test]
    fn degenerate_inputs_never_panic_and_stay_finite() {
        assert_eq!(classify_convergence(&[], Some(1.0)).2, ConvergenceVerdict::Refining);
        let one = [level("Fine", 1e-4, 1e6, 0.0)];
        let (d, s, verdict, withheld, sf, _) = classify_convergence(&one, Some(2e6));
        assert_eq!((d, s, verdict, withheld), (1.0, 1.0, ConvergenceVerdict::Refining, false));
        assert_eq!(sf, Some(2.0));
        let nan = [level("Coarse", f64::NAN, f64::NAN, f64::NAN), level("Medium", 0.0, 0.0, 0.0), level("Fine", 0.0, 0.0, 0.0)];
        let (d, s, verdict, _, sf, _) = classify_convergence(&nan, Some(1.0));
        assert!(d.is_finite() && s.is_finite());
        assert_ne!(verdict, ConvergenceVerdict::ProbablySingular);
        assert!(sf.is_none(), "zero stress gives no safety factor");
    }

    fn study() -> FeaStudy {
        FeaStudy {
            fatigue: None,
            shell: None,
            contacts: Vec::new(),
            bodies: Vec::new(),
            ties: Vec::new(),
            id: "s".into(),
            name: "S".into(),
            body: "Bar".into(),
            material: WireMaterial {
                hardening_modulus_pa: None,
                specific_heat_j_kg_k: None,
                name: "Steel".into(),
                young_pa: 200e9,
                poisson: 0.3,
                density_kg_m3: None,
                yield_pa: Some(250e6),
                conductivity_w_m_k: None,
                thermal_expansion_1_k: None,
                reference_temp_c: None,
            },
            mesh: WireMeshSettings {
                local_sizes: vec![WireLocalMeshSize { face_refs: Vec::new(), name: "L".into(), face_names: vec!["F1".into()], target_size_m: 0.001 }],
                ..WireMeshSettings::default()
            },
            constraints: Vec::new(),
            loads: Vec::new(),
            limits: WireLimits::default(),
            use_cad_material: false,
            analysis: fx_fea_types::WireAnalysisType::Static,
        }
    }

    #[test]
    fn modal_studies_are_refused_before_any_work() {
        let mut modal = study();
        modal.analysis = fx_fea_types::WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None };
        let err = refuse_modal(&modal).unwrap_err();
        assert_eq!(err.message, crate::CONVERGE_MODAL_REFUSAL);
        assert_eq!(err.wire_error.as_deref().map(|e| e.code), Some(fx_fea_types::WireErrorCode::InvalidInput));
        // Refused before the document is even read: an empty document cannot fail first.
        let err = run_convergence_study("{}", &modal, crate::default_exchange_tolerance(), None, None, None, None, None, None).unwrap_err();
        assert_eq!(err.message, crate::CONVERGE_MODAL_REFUSAL);
        assert!(refuse_modal(&study()).is_ok());
        let mut buckle = study();
        buckle.analysis = fx_fea_types::WireAnalysisType::Buckle { modes: 4, shift: None };
        let err = refuse_modal(&buckle).unwrap_err();
        assert!(err.message.contains(crate::CONVERGE_BUCKLE_REFUSAL), "{}", err.message);
        assert!(err.wire_error.as_deref().and_then(|e| e.hint.as_deref()).is_some_and(|h| h.contains("buckling")));
    }

    #[test]
    fn pure_thermal_studies_are_refused_and_thermal_stress_converges_like_static() {
        let mut thermal = study();
        thermal.analysis = fx_fea_types::WireAnalysisType::Thermal;
        let err = refuse_modal(&thermal).unwrap_err();
        assert_eq!(err.message, crate::CONVERGE_THERMAL_REFUSAL);
        assert!(err.wire_error.as_deref().and_then(|e| e.hint.as_deref()).is_some_and(|h| h.contains("Thermal Stress")));
        let err = run_convergence_study("{}", &thermal, crate::default_exchange_tolerance(), None, None, None, None, None, None).unwrap_err();
        assert_eq!(err.message, crate::CONVERGE_THERMAL_REFUSAL);
        let mut stress = study();
        stress.analysis = fx_fea_types::WireAnalysisType::ThermalStress { reference_temp_c: 20.0 };
        assert!(refuse_modal(&stress).is_ok(), "thermal stress ends in a static stress solve");
    }

    #[test]
    fn mesh_levels_scale_the_base_size_and_local_refinements() {
        let st = study();
        let positions = [[0.0, 0.0, 0.0], [0.1, 0.02, 0.01]];
        let h = base_mesh_size(&st, 0.2, &positions).unwrap();
        assert!((h - 0.012).abs() < 1e-15, "6% of the kernel's diagonal: {h}");
        let h_fallback = base_mesh_size(&st, f64::NAN, &positions).unwrap();
        assert!((h_fallback - 0.006).abs() < 1e-15, "6% of the largest extent: {h_fallback}");
        assert!(base_mesh_size(&st, 0.0, &[]).is_none());
        let mut fixed = st.clone();
        fixed.mesh.target_size_m = Some(0.004);
        assert_eq!(base_mesh_size(&fixed, 0.2, &positions), Some(0.004));

        let fine = level_study(&st, 0.65 * h, 0.65);
        assert_eq!(fine.mesh.target_size_m, Some(0.65 * h));
        assert!((fine.mesh.local_sizes[0].target_size_m - 0.00065).abs() < 1e-15);
        // Medium of a study with its own size is that study: its solve shares the plain solve's cache.
        assert_eq!(level_study(&fixed, 0.004, 1.0), fixed);
    }

    fn field() -> WireSurfaceField {
        let vm = NamedScalarField {
            name: FIELD_VON_MISES_AVG.into(),
            unit: "Pa".into(),
            location: FieldLocation::Node,
            min_val: 1e6,
            max_val: 9e6,
            values: vec![1e6, 2e6, 3e6, 9e6],
        };
        WireSurfaceField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0], [0.0, 0.0, 0.1]],
            tri_indices: vec![[0, 1, 2], [0, 1, 3]],
            tri_face: vec![0, 1],
            face_names: vec!["F1:base".into(), "F1:side".into()],
            element_edges: Vec::new(),
            frames: vec![SurfaceFrame { label: "Static".into(), displacements_m: vec![[0.0; 3]; 4], max_displacement_m: 0.0, fields: vec![vm] }],
        }
    }

    fn summary(peak: f64) -> WireResultSummary {
        serde_json::from_value(serde_json::json!({"protocol_version":2,"job_id":"j","study_id":"s","node_count":4,"element_count":1,
            "dof_count":12,"equation_count":12,"factor_entries":1,"mesh_volume_m3":1e-6,"cad_volume_error_rel":null,
            "min_scaled_jacobian":0.5,"straightened_edges":0,"unsnapped_vertices":0,"max_displacement_m":1e-6,
            "max_von_mises_pa":peak,"min_safety_factor":null,"applied_force_n":[0.0,0.0,0.0],"reaction_force_n":[0.0,0.0,0.0],
            "equilibrium_error_rel":0.0,"strain_energy_j":0.0,"mesh_elapsed_ms":1,"solve_elapsed_ms":1,"warnings":[]}))
        .unwrap()
    }

    #[test]
    fn tracked_stress_reads_the_probe_node_the_face_peak_or_the_global_peak() {
        let f = field();
        let sum = summary(12e6);
        assert_eq!(tracked_stress(&sum, Some(&f), None, None), (12e6, true));
        assert_eq!(nearest_vertex(&f, [0.09, 0.001, 0.0]), Some(1));
        assert_eq!(tracked_stress(&sum, Some(&f), None, Some([0.09, 0.001, 0.0])), (2e6, true));
        assert_eq!(tracked_stress(&sum, Some(&f), Some("F1:base"), None), (3e6, true));
        assert_eq!(tracked_stress(&sum, Some(&f), Some("F1:side"), None), (9e6, true));
        assert_eq!(tracked_stress(&sum, Some(&f), Some("F9:none"), None), (12e6, false));
        assert_eq!(tracked_stress(&sum, None, Some("F1:base"), None), (12e6, false));
        assert_eq!(max_unaveraged_von_mises_pa(&sum, Some(&f)), 12e6);
        assert_eq!(tracked_target(None, Some([0.001, 0.0, 0.0])).as_deref(), Some("probe at (1.000, 0.000, 0.000) mm"));
    }

    #[test]
    fn level_failures_name_their_level_but_cancellation_stays_recognisable() {
        let fail = level_failure("Fine", SolveFailure::plain("too many elements"));
        assert_eq!(fail.message, "Fine mesh: too many elements");
        assert!(level_failure("Fine", SolveFailure::cancelled()).is_cancelled());
    }
}
