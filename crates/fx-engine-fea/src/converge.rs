//! 3-level (Coarse / Medium / Fine) mesh convergence study and stress-singularity detector.
//!
//! The study solves the same setup on three meshes (1.5x, 1x and 0.65x the effective element size,
//! scaling local refinements and per-body mesh overrides alike), verifies that the actual mesh
//! geometry and connectivity changed between levels, tracks one stress (a probe point, a face's
//! peak or the global peak), and classifies the trend with [`classify_convergence_with_context`]
//! (or [`classify_convergence`]): converged, still refining (including insufficient refinement),
//! or a probable singularity (displacement settles while stress keeps climbing), for which the
//! headline safety factor is withheld. The headline safety factor always reflects the Fine solve's
//! complete whole-model minimum, never a lower local probe or single-body reading.
//! Drop tests refine time on each mesh and remain diagnostic even if both trends settle.

mod impact;

pub use impact::DROP_ENERGY_BALANCE_WARN;

use fx_fea_types::{
    ConvergenceLevel, ConvergenceReport, ConvergenceVerdict, FIELD_VON_MISES_AVG, FIELD_VON_MISES_UNAVG, FeaStudy, FieldLocation, WireMeshQuality,
    WireProgress, WireResultSummary, WireStage, WireSurfaceField,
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

/// The verdict tuple of [`classify_convergence`] and [`classify_convergence_with_context`]:
/// `(disp_change_rel, stress_change_rel, verdict, safety_factor_withheld, safety_factor,
/// explanation)`.
pub type Classification = (f64, f64, ConvergenceVerdict, bool, Option<f64>, String);

/// Whether a convergence study tracks the global peak stress or a local target (face or probe).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackingScope {
    /// Global peak von Mises stress across the whole model.
    Global,
    /// A specific face or probe point (local stress reading, kept separate from the whole-model
    /// minimum safety factor).
    Local,
}

/// Whether consecutive mesh levels produced distinct meshes, determined from actual mesh geometry
/// and connectivity independently of result values and job hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshRefinement {
    /// Every consecutive pair of levels produced a distinct mesh.
    Refined,
    /// Medium and Fine produced identical meshes (whether or not Coarse differed).
    MediumFineUnchanged {
        /// Also `true` when Coarse and Medium produced the same mesh.
        coarse_medium_unchanged: bool,
    },
    /// Coarse and Medium produced identical meshes, while Medium and Fine differed.
    CoarseMediumUnchanged,
}

fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

fn canon_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else if v.is_nan() {
        f64::NAN.to_bits()
    } else {
        v.to_bits()
    }
}

fn canon_f32_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0_f32.to_bits()
    } else if v.is_nan() {
        f32::NAN.to_bits()
    } else {
        v.to_bits()
    }
}

fn same_positions_f32(a: &[[f32; 3]], b: &[[f32; 3]]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(pa, pb)| {
            canon_f32_bits(pa[0]) == canon_f32_bits(pb[0])
                && canon_f32_bits(pa[1]) == canon_f32_bits(pb[1])
                && canon_f32_bits(pa[2]) == canon_f32_bits(pb[2])
        })
}

fn same_mesh_quality(a: Option<&WireMeshQuality>, b: Option<&WireMeshQuality>) -> bool {
    match (a, b) {
        (Some(qa), Some(qb)) => {
            qa.jacobian_bins == qb.jacobian_bins
                && qa.sliver_count == qb.sliver_count
                && qa.inadmissible_count == qb.inadmissible_count
                && canon_f64_bits(qa.min_scaled_jacobian) == canon_f64_bits(qb.min_scaled_jacobian)
                && canon_f64_bits(qa.mean_scaled_jacobian) == canon_f64_bits(qb.mean_scaled_jacobian)
                && canon_f64_bits(qa.min_dihedral_deg) == canon_f64_bits(qb.min_dihedral_deg)
                && canon_f64_bits(qa.max_dihedral_deg) == canon_f64_bits(qb.max_dihedral_deg)
                && canon_f64_bits(qa.min_radius_ratio) == canon_f64_bits(qb.min_radius_ratio)
        }
        // Missing optional quality metadata on one solve is not evidence that the mesh refined.
        _ => true,
    }
}

/// Whether two completed solves produced the exact same mesh geometry and connectivity,
/// independently of result values (displacements, stresses, frames) and job or cache hashes.
#[must_use]
pub fn same_solve_mesh(a: &CompletedSolve, b: &CompletedSolve) -> bool {
    let (sa, sb) = (&a.summary, &b.summary);
    if sa.node_count != sb.node_count
        || sa.element_count != sb.element_count
        || sa.dof_count != sb.dof_count
        || sa.equation_count != sb.equation_count
        || sa.straightened_edges != sb.straightened_edges
        || sa.unsnapped_vertices != sb.unsnapped_vertices
        || canon_f64_bits(sa.mesh_volume_m3) != canon_f64_bits(sb.mesh_volume_m3)
        || canon_f64_bits(sa.min_scaled_jacobian) != canon_f64_bits(sb.min_scaled_jacobian)
        || !same_mesh_quality(sa.mesh_quality.as_ref(), sb.mesh_quality.as_ref())
    {
        return false;
    }
    if sa.body_summaries.len() != sb.body_summaries.len()
        || sa
            .body_summaries
            .iter()
            .zip(&sb.body_summaries)
            .any(|(ba, bb)| ba.id != bb.id || ba.node_count != bb.node_count || ba.element_count != bb.element_count)
    {
        return false;
    }
    // Only treat optional volume/surface fields as proof of refinement when both solves carry
    // them and their geometry or connectivity actually differ.
    if let (Some(va), Some(vb)) = (a.volume_field.as_deref(), b.volume_field.as_deref())
        && (!same_positions_f32(&va.positions_m, &vb.positions_m) || va.tet_corners != vb.tet_corners)
    {
        return false;
    }
    if let (Some(fa), Some(fb)) = (&a.surface_field, &b.surface_field)
        && (!same_positions_f32(&fa.positions_m, &fb.positions_m)
            || fa.tri_indices != fb.tri_indices
            || fa.tri_face != fb.tri_face
            || fa.face_names != fb.face_names
            || fa.element_edges != fb.element_edges)
    {
        return false;
    }
    true
}

fn same_level_mesh_summary(a: &ConvergenceLevel, b: &ConvergenceLevel) -> bool {
    a.element_count == b.element_count
        && a.node_count == b.node_count
        && a.dof_count == b.dof_count
        && canon_f64_bits(a.min_scaled_jacobian) == canon_f64_bits(b.min_scaled_jacobian)
}

fn refinement_from_levels(levels: &[ConvergenceLevel]) -> MeshRefinement {
    match levels {
        [coarse, med, fine] => {
            let cm = same_level_mesh_summary(coarse, med);
            let mf = same_level_mesh_summary(med, fine);
            if mf {
                MeshRefinement::MediumFineUnchanged { coarse_medium_unchanged: cm }
            } else if cm {
                MeshRefinement::CoarseMediumUnchanged
            } else {
                MeshRefinement::Refined
            }
        }
        [med, fine] if same_level_mesh_summary(med, fine) => MeshRefinement::MediumFineUnchanged { coarse_medium_unchanged: false },
        _ => MeshRefinement::Refined,
    }
}

/// Whole-model minimum safety factor from a solved summary when strength coverage is complete.
///
/// For a multi-body summary, every stressed body (`max_von_mises_pa != 0.0`) must carry a finite
/// positive `min_safety_factor`; an unstressed body (`max_von_mises_pa == 0.0`) cannot govern and
/// does not make the assembly incomplete. Returns `None` if the overall summary has no finite
/// positive minimum safety factor or if any stressed body lacks one.
#[must_use]
pub fn complete_fine_safety_factor(summary: &WireResultSummary) -> Option<f64> {
    if !summary.max_von_mises_pa.is_finite() || summary.max_von_mises_pa <= 0.0 {
        return None;
    }
    let overall = summary.min_safety_factor.filter(|v| v.is_finite() && *v > 0.0)?;
    if summary.body_summaries.is_empty() {
        return Some(overall);
    }
    let mut minimum: Option<f64> = None;
    for body in &summary.body_summaries {
        if !body.max_von_mises_pa.is_finite() || body.max_von_mises_pa < 0.0 {
            return None;
        }
        if body.max_von_mises_pa == 0.0 {
            continue;
        }
        let sf = body.min_safety_factor.filter(|v| v.is_finite() && *v > 0.0)?;
        minimum = Some(minimum.map_or(sf, |old| old.min(sf)));
    }
    minimum.map(|m| m.min(overall))
}

fn mpa(pa: f64) -> f64 {
    pa * 1e-6
}

fn pct(rel: f64) -> f64 {
    rel * 100.0
}

fn is_avg_singular(s_coarse: f64, s_med: f64, s_fine: f64, fine_jump_rel: f64) -> bool {
    let change_rel = finite_or((s_fine - s_med).abs() / s_fine.max(1e-12), 1.0);
    let climbing = s_fine > s_med && s_med > s_coarse;
    let grew = s_fine / s_coarse.max(1e-12) > SINGULAR_GROWTH || fine_jump_rel > SINGULAR_JUMP_REL;
    let late_growth = (s_fine - s_med) / s_med.max(1e-12);
    let early_growth = (s_med - s_coarse) / s_coarse.max(1e-12);
    let persistent = late_growth >= SINGULAR_PERSISTENCE * early_growth;
    climbing && change_rel > SINGULAR_STRESS_REL && grew && persistent
}

fn is_unavg_singular(coarse: &ConvergenceLevel, med: &ConvergenceLevel, fine: &ConvergenceLevel) -> (bool, f64) {
    let (g0, g1, g2) = (coarse.global_max_von_mises_pa, med.global_max_von_mises_pa, fine.global_max_von_mises_pa);
    let global_climbing = g2 > g1 && g1 > g0;
    let global_change_rel = finite_or((g2 - g1).abs() / g2.max(1e-12), 1.0);
    let (u0, u1, u2) = (coarse.max_unaveraged_von_mises_pa, med.max_unaveraged_von_mises_pa, fine.max_unaveraged_von_mises_pa);
    let unavg_climbing = u2 > u1 && u1 > u0;
    let unavg_change_rel = finite_or((u2 - u1).abs() / u2.max(1e-12), 0.0);
    let unavg_late = (u2 - u1) / u1.max(1e-12);
    let unavg_early = (u1 - u0) / u0.max(1e-12);
    let singular = global_climbing
        && global_change_rel > CONVERGED_STRESS_REL
        && unavg_climbing
        && unavg_change_rel > SINGULAR_STRESS_REL
        && u2 / u0.max(1e-12) > SINGULAR_GROWTH
        && unavg_late >= SINGULAR_PERSISTENCE * unavg_early
        && fine.stress_jump_rel >= 0.40;
    (singular, unavg_change_rel)
}

pub(crate) fn growing_meshes(levels: &[ConvergenceLevel]) -> bool {
    matches!(levels, [a, b, c] if a.element_count > 0 && a.element_count < b.element_count && b.element_count < c.element_count)
}

fn level_requires_review(level: &ConvergenceLevel) -> bool {
    level.stress_requires_review || level.displacement_requires_review == Some(true)
}

/// The reported changes compare Medium and Fine. A limitation on either reading invalidates
/// that comparison. Retain a Coarse-only warning as history when both later readings are clean.
pub(crate) fn comparison_requires_review(levels: &[ConvergenceLevel]) -> bool {
    levels.iter().rev().take(2).any(level_requires_review)
}

pub(crate) fn global_stress_change(levels: &[ConvergenceLevel]) -> f64 {
    let [_, med, fine] = levels else { return 1.0 };
    let peak = fine.global_max_von_mises_pa;
    finite_or((peak - med.global_max_von_mises_pa).abs() / peak.max(1e-12), 1.0)
}

pub(crate) fn global_singularity(levels: &[ConvergenceLevel], disp_change_rel: f64) -> bool {
    let [coarse, med, fine] = levels else { return false };
    disp_change_rel <= SINGULAR_DISP_REL
        && (is_avg_singular(coarse.global_max_von_mises_pa, med.global_max_von_mises_pa, fine.global_max_von_mises_pa, fine.stress_jump_rel)
            || is_unavg_singular(coarse, med, fine).0)
}

// A weaker material can govern the minimum even when another body's higher peak is stable.
fn assembly_refinement_issue(levels: &[Vec<fx_fea_types::WireBodySummary>], ids: &[String]) -> Option<String> {
    if ids.len() < 2 {
        return None;
    }
    let [coarse, medium, fine] = levels else {
        return Some("The assembly needs three levels of per-body results.".into());
    };
    if levels.iter().any(|bodies| !bodies.iter().map(|b| &b.id).eq(ids)) {
        return Some("The assembly is missing matching per-body results across all meshes.".into());
    }
    for ((a, b), c) in coarse.iter().zip(medium).zip(fine) {
        if [a, b, c].iter().all(|body| body.max_von_mises_pa == 0.0) {
            continue;
        }
        if a.element_count == 0 || b.element_count <= a.element_count || c.element_count <= b.element_count {
            return Some(format!("Element counts for stressed body `{}` did not increase on both refinements.", c.id));
        }
        let change = (c.max_von_mises_pa - b.max_von_mises_pa).abs() / c.max_von_mises_pa;
        if !change.is_finite() || change > CONVERGED_STRESS_REL {
            return Some(format!("Peak stress for body `{}` did not settle within {:.0}% from Medium to Fine.", c.id, pct(CONVERGED_STRESS_REL)));
        }
    }
    None
}

// Use each solve's actual whole-model minimum: the governing material may change between meshes.
fn check_safety_range(mut classification: Classification, factors: impl Iterator<Item = Option<f64>>) -> Classification {
    let (_, _, _, withheld, sf, explanation) = &mut classification;
    if !*withheld {
        let mut range = (f64::INFINITY, 0.0_f64);
        for factor in factors {
            let Some(value) = crate::valid_safety_factor(factor) else {
                *withheld = true;
                *sf = None;
                explanation.push_str(" The safety factor is withheld because strength coverage is incomplete on at least one mesh.");
                return classification;
            };
            range = (range.0.min(value), range.1.max(value));
        }
        if range.0 <= 1.0 && range.1 >= 1.0 {
            *withheld = true;
            *sf = None;
            explanation.push_str(&format!(
                " The safety factor is withheld because the observed range ({:.4} to {:.4}) includes the yield threshold of 1.",
                range.0, range.1
            ));
        }
    }
    classification
}

/// Classify a convergence study's levels (Coarse, Medium, Fine in order) against a single
/// material's yield strength. Require all three levels to assess convergence.
///
/// The returned safety factor uses the Fine level's global peak stress
/// (`global_max_von_mises_pa`), never a lower local tracked reading. Multi-body studies and full
/// mesh-geometry checks should call [`classify_convergence_with_context`] with
/// [`complete_fine_safety_factor`] and [`same_solve_mesh`].
#[must_use]
pub fn classify_convergence(levels: &[ConvergenceLevel], yield_pa: Option<f64>) -> Classification {
    let factor = |level: &ConvergenceLevel| {
        let g = level.global_max_von_mises_pa;
        yield_pa.filter(|y| y.is_finite() && *y > 0.0).filter(|_| g.is_finite() && g > 0.0).map(|y| y / g)
    };
    let fine_global_sf = levels.last().and_then(factor);
    let scope = if levels.iter().any(|l| (l.tracked_von_mises_pa - l.global_max_von_mises_pa).abs() > 1e-6 * l.global_max_von_mises_pa.max(1.0)) {
        TrackingScope::Local
    } else {
        TrackingScope::Global
    };
    let refinement = refinement_from_levels(levels);
    check_safety_range(classify_convergence_with_context(levels, fine_global_sf, scope, refinement), levels.iter().map(factor))
}

/// Classify a convergence study's levels (Coarse, Medium, Fine in order) using the Fine solve's
/// complete whole-model minimum safety factor, whether the study tracked a local target or the
/// global peak, and whether the meshes actually refined between levels.
#[must_use]
pub fn classify_convergence_with_context(
    levels: &[ConvergenceLevel],
    fine_global_safety_factor: Option<f64>,
    scope: TrackingScope,
    refinement: MeshRefinement,
) -> Classification {
    let Some(fine) = levels.last() else {
        return (1.0, 1.0, ConvergenceVerdict::Refining, true, None, "No mesh levels were solved.".to_owned());
    };
    let global_sf = fine_global_safety_factor.filter(|v| v.is_finite() && *v > 0.0);
    let Some(med) = levels.len().checked_sub(2).and_then(|i| levels.get(i)) else {
        return (1.0, 1.0, ConvergenceVerdict::Refining, true, None, "Only one mesh level was solved: convergence cannot be judged.".to_owned());
    };

    let u_fine = fine.max_displacement_m;
    let u_med = med.max_displacement_m;
    let s_fine = fine.tracked_von_mises_pa;
    let s_med = med.tracked_von_mises_pa;
    let disp_change_rel = finite_or((u_fine - u_med).abs() / u_fine.max(1e-18), 1.0);
    let stress_change_rel = finite_or((s_fine - s_med).abs() / s_fine.max(1e-12), 1.0);

    match refinement {
        MeshRefinement::Refined => {}
        MeshRefinement::MediumFineUnchanged { coarse_medium_unchanged: true } => {
            let explanation = "Insufficient mesh refinement: Coarse, Medium and Fine produced the same mesh. Convergence cannot be judged until \
                 the mesh actually refines; check element size, per-body mesh overrides, or the element count limit (try a coarser base mesh size)."
                .to_owned();
            return (disp_change_rel, stress_change_rel, ConvergenceVerdict::Refining, true, None, explanation);
        }
        MeshRefinement::MediumFineUnchanged { coarse_medium_unchanged: false } => {
            let explanation = "Insufficient mesh refinement: Medium and Fine produced the same mesh. Convergence cannot be judged until the Fine \
                 level refines the mesh; check the element size or the element count limit (try a coarser base mesh size)."
                .to_owned();
            return (disp_change_rel, stress_change_rel, ConvergenceVerdict::Refining, true, None, explanation);
        }
        MeshRefinement::CoarseMediumUnchanged => {
            let explanation = "Insufficient mesh refinement: Coarse and Medium produced the same mesh, so the 3-level convergence trend cannot be \
                 judged. Lower the base element size and run the mesh study again."
                .to_owned();
            return (disp_change_rel, stress_change_rel, ConvergenceVerdict::Refining, true, None, explanation);
        }
    }

    if !growing_meshes(levels) {
        return (
            disp_change_rel,
            stress_change_rel,
            ConvergenceVerdict::Refining,
            true,
            None,
            "Insufficient mesh refinement. Element counts must increase from Coarse to Medium and again to Fine.".to_owned(),
        );
    }

    let mut global_singular = false;
    if levels.len() == 3
        && let Some(coarse) = levels.first()
    {
        let s_coarse = coarse.tracked_von_mises_pa;
        let tracked_avg_singular = is_avg_singular(s_coarse, s_med, s_fine, fine.stress_jump_rel);
        let (unavg_singular, unavg_change_rel) = is_unavg_singular(coarse, med, fine);

        match scope {
            TrackingScope::Global => {
                if disp_change_rel <= SINGULAR_DISP_REL && (tracked_avg_singular || unavg_singular) {
                    let explanation = if tracked_avg_singular {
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
                        let (u0, u1, u2) = (coarse.max_unaveraged_von_mises_pa, med.max_unaveraged_von_mises_pa, fine.max_unaveraged_von_mises_pa);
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
            TrackingScope::Local => {
                if disp_change_rel <= SINGULAR_DISP_REL && tracked_avg_singular {
                    let explanation = format!(
                        "Displacement has settled ({:.1}% change from Medium to Fine) but the local tracked stress keeps climbing with every \
                         refinement ({:.2} -> {:.2} -> {:.2} MPa, {:.0}% from Medium to Fine). This is the signature of a stress \
                         singularity: a sharp re-entrant corner, a point or edge support, or a point load, where the elastic stress is \
                         unbounded and no mesh converges. The overall safety factor is withheld. Add a fillet to the sharp corner (or spread \
                         the support or load over a real area), or probe the stress a few elements away from the corner, then run the mesh \
                         study again.",
                        pct(disp_change_rel),
                        mpa(s_coarse),
                        mpa(s_med),
                        mpa(s_fine),
                        pct(stress_change_rel)
                    );
                    return (disp_change_rel, stress_change_rel, ConvergenceVerdict::ProbablySingular, true, None, explanation);
                }
                global_singular = global_singularity(levels, disp_change_rel);
            }
        }
    }

    let converged = disp_change_rel <= CONVERGED_DISP_REL && stress_change_rel <= CONVERGED_STRESS_REL;
    let verdict = if converged { ConvergenceVerdict::Converged } else { ConvergenceVerdict::Refining };

    let global_change = global_stress_change(levels);
    let needs_review = comparison_requires_review(levels);
    let safety_factor = global_sf.filter(|_| converged && !global_singular && global_change <= CONVERGED_STRESS_REL && !needs_review);
    let safety_factor_withheld = safety_factor.is_none();

    let mut explanation = match (scope, converged, global_singular) {
        (TrackingScope::Global, true, _) => format!(
            "From Medium to Fine the displacement changed {:.1}% and the tracked stress {:.1}% (limits {:.0}% and {:.0}%): \
             these two readings are mesh-converged.",
            pct(disp_change_rel),
            pct(stress_change_rel),
            pct(CONVERGED_DISP_REL),
            pct(CONVERGED_STRESS_REL)
        ),
        (TrackingScope::Global, false, _) => format!(
            "The results still change with the mesh: from Medium to Fine the displacement changed {:.1}% and the tracked stress \
             {:.1}% (converged needs at most {:.0}% and {:.0}%). Refine the mesh (a smaller element size, or a local refinement \
             at the peak) and run the mesh study again before trusting the stress.",
            pct(disp_change_rel),
            pct(stress_change_rel),
            pct(CONVERGED_DISP_REL),
            pct(CONVERGED_STRESS_REL)
        ),
        (TrackingScope::Local, true, true) => format!(
            "From Medium to Fine the displacement changed {:.1}% and the local tracked stress {:.1}% (limits {:.0}% and {:.0}%): \
             the local reading is mesh-converged, but the global peak stress keeps climbing (probable stress singularity), so the \
             whole-model safety factor is withheld.",
            pct(disp_change_rel),
            pct(stress_change_rel),
            pct(CONVERGED_DISP_REL),
            pct(CONVERGED_STRESS_REL)
        ),
        (TrackingScope::Local, true, false) => {
            let sf_note = if safety_factor.is_some() {
                " The overall safety factor reflects the whole-model Fine minimum, separate from this local reading."
            } else {
                ""
            };
            format!(
                "From Medium to Fine the displacement changed {:.1}% and the local tracked stress {:.1}% (limits {:.0}% and {:.0}%): \
                 the local reading is mesh-converged.{sf_note}",
                pct(disp_change_rel),
                pct(stress_change_rel),
                pct(CONVERGED_DISP_REL),
                pct(CONVERGED_STRESS_REL)
            )
        }
        (TrackingScope::Local, false, true) => format!(
            "The local reading still changes with the mesh: from Medium to Fine the displacement changed {:.1}% and the local tracked \
             stress {:.1}% (converged needs at most {:.0}% and {:.0}%). The global peak stress also shows a probable stress singularity, \
             so the whole-model safety factor is withheld.",
            pct(disp_change_rel),
            pct(stress_change_rel),
            pct(CONVERGED_DISP_REL),
            pct(CONVERGED_STRESS_REL)
        ),
        (TrackingScope::Local, false, false) => {
            format!(
                "The local reading still changes with the mesh: from Medium to Fine the displacement changed {:.1}% and the local tracked \
                 stress {:.1}% (converged needs at most {:.0}% and {:.0}%). Refine the mesh (a smaller element size, or a local refinement \
                 at the peak) and run the mesh study again before trusting the stress.",
                pct(disp_change_rel),
                pct(stress_change_rel),
                pct(CONVERGED_DISP_REL),
                pct(CONVERGED_STRESS_REL)
            )
        }
    };
    if !global_singular && global_sf.is_none() {
        explanation.push_str(" There is no complete whole-model safety factor. Check yield strength for each stressed body.");
    }
    if !global_singular && scope == TrackingScope::Local && global_change > CONVERGED_STRESS_REL {
        explanation.push_str(&format!(
            " Global peak stress still changed by {:.1}% from Medium to Fine. The whole-model safety factor is withheld.",
            pct(global_change)
        ));
    }
    if needs_review {
        let affected = match (level_requires_review(med), level_requires_review(fine)) {
            (true, true) => "Medium and Fine",
            (true, false) => "Medium",
            _ => "Fine",
        };
        explanation.push_str(&format!(
            " The safety factor is withheld. Review the {affected} mesh warnings and correct the model before comparing stress and displacement."
        ));
    } else if levels.first().is_some_and(level_requires_review) {
        explanation.push_str(
            " The Coarse mesh raised a concern about stress or displacement. Neither Medium nor Fine raised it. Review the Coarse warnings when interpreting the trend.",
        );
    }
    (disp_change_rel, stress_change_rel, verdict, safety_factor_withheld, safety_factor, explanation)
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

/// Automatic base element size for one prepared body: [`AUTO_SIZE_FRACTION`] of its bounding-box
/// diagonal, else of its largest axis extent.
fn auto_mesh_size_for_body(body: &crate::PreparedBody) -> Option<f64> {
    let diag = if body.size_m.is_finite() && body.size_m > 0.0 { body.size_m } else { max_axis_extent(&body.adapted.geometry.positions_m) };
    let h = AUTO_SIZE_FRACTION * diag;
    (h.is_finite() && h > 0.0).then_some(h)
}

/// Base (Medium) study-level element size for `prepared`: the study's explicit target size, else
/// for a multi-body study the largest automatic size among bodies that inherit the study mesh (or
/// the smallest explicit per-body target when every body overrides its mesh), else
/// [`base_mesh_size`].
fn prepared_base_mesh_size(study: &FeaStudy, prepared: &crate::PreparedStudy) -> Option<f64> {
    if let Some(h) = study.mesh.target_size_m.filter(|h| h.is_finite() && *h > 0.0) {
        return Some(h);
    }
    if study.is_multibody() {
        let mut inherited_max = 0.0_f64;
        for (i, body) in prepared.bodies().enumerate() {
            if study.bodies.get(i).is_some_and(|b| b.mesh.is_none())
                && let Some(h) = auto_mesh_size_for_body(body)
            {
                inherited_max = inherited_max.max(h);
            }
        }
        if inherited_max > 0.0 && inherited_max.is_finite() {
            return Some(inherited_max);
        }
        let min_override =
            study.bodies.iter().filter_map(|b| b.mesh.as_ref()?.target_size_m).filter(|h| h.is_finite() && *h > 0.0).fold(f64::INFINITY, f64::min);
        if min_override.is_finite() {
            return Some(min_override);
        }
        let any_body_max = prepared.bodies().filter_map(auto_mesh_size_for_body).fold(0.0_f64, f64::max);
        if any_body_max > 0.0 && any_body_max.is_finite() {
            return Some(any_body_max);
        }
    }
    base_mesh_size(study, prepared.body_size_m, &prepared.primary.adapted.geometry.positions_m)
}

/// `study` meshed at `target_size_m`, with every local refinement and per-body mesh override
/// scaled by `factor`. When a multi-body entry carries a mesh override with automatic sizing
/// (`target_size_m: None`), `target_size_m` stands in as its scaled size.
#[must_use]
pub fn level_study(study: &FeaStudy, target_size_m: f64, factor: f64) -> FeaStudy {
    level_study_with_body_bases(study, target_size_m, &[], factor)
}

/// [`level_study`] using each prepared body's own automatic base size when a per-body mesh
/// override leaves `target_size_m` unset.
pub(crate) fn level_study_for_prepared(study: &FeaStudy, prepared: &crate::PreparedStudy, target_size_m: f64, factor: f64) -> FeaStudy {
    let body_auto_bases: Vec<Option<f64>> = if study.is_multibody() { prepared.bodies().map(auto_mesh_size_for_body).collect() } else { Vec::new() };
    level_study_with_body_bases(study, target_size_m, &body_auto_bases, factor)
}

/// Use the identical mesh and integration settings when running and later pinning a drop.
pub(crate) fn impact_level_study(study: &FeaStudy, prepared: &crate::PreparedStudy, h_med: f64, factor: f64, dt_scale: f64) -> FeaStudy {
    let mut level = level_study_for_prepared(study, prepared, h_med * factor, factor);
    if let fx_fea_types::WireAnalysisType::DropTest { dt_scale: scale, .. } = &mut level.analysis {
        *scale = dt_scale;
    }
    level
}

pub(crate) fn validate_drop_target(study: &FeaStudy, face: Option<&str>, probe: Option<[f64; 3]>) -> Result<(), SolveFailure> {
    if study.analysis.is_drop_test() {
        if face.is_some() || probe.is_some() {
            return Err(crate::invalid_input(crate::CONVERGE_DROP_TARGET_REFUSAL, Some(&study.name), "Use whole-body peak tracking"));
        }
        impact::time_scales(study)?;
    }
    Ok(())
}

/// Reconstruct every convergence job from the study and prepared geometry.
pub(crate) fn pinned_level(study: &FeaStudy, prepared: &crate::PreparedStudy, expected: &str) -> Option<FeaStudy> {
    let h_med = prepared_base_mesh_size(study, prepared)?;
    let scales = if study.analysis.is_drop_test() { Some(impact::time_scales(study).ok()?) } else { None };
    for (_, factor) in LEVELS {
        if let Some(scales) = scales {
            for scale in scales {
                let level = impact_level_study(study, prepared, h_med, factor, scale);
                if prepared.staleness(&level).solve_hash == expected {
                    return Some(level);
                }
            }
        } else {
            let level = level_study_for_prepared(study, prepared, h_med * factor, factor);
            if prepared.staleness(&level).solve_hash == expected {
                return Some(level);
            }
        }
    }
    None
}

fn level_study_with_body_bases(study: &FeaStudy, target_size_m: f64, body_auto_bases_m: &[Option<f64>], factor: f64) -> FeaStudy {
    let mut level = study.clone();
    let all_bodies_override = level.is_multibody() && level.bodies.iter().all(|b| b.mesh.is_some());
    if !all_bodies_override {
        level.mesh.target_size_m = Some(target_size_m);
    } else if let Some(h) = level.mesh.target_size_m.filter(|h| h.is_finite() && *h > 0.0) {
        level.mesh.target_size_m = Some(h * factor);
    }
    for local in &mut level.mesh.local_sizes {
        local.target_size_m *= factor;
    }
    for (i, body) in level.bodies.iter_mut().enumerate() {
        let Some(mesh) = &mut body.mesh else {
            continue;
        };
        let scaled = match mesh.target_size_m.filter(|h| h.is_finite() && *h > 0.0) {
            Some(h) => h * factor,
            None => body_auto_bases_m.get(i).copied().flatten().filter(|h| h.is_finite() && *h > 0.0).map_or(target_size_m, |h| h * factor),
        };
        mesh.target_size_m = Some(scaled);
        for local in &mut mesh.local_sizes {
            local.target_size_m *= factor;
        }
    }
    level
}

/// Representative element target size (metres) requested for `level`: the smallest positive
/// per-body override size when every body overrides its mesh, else the study's target size.
fn level_reported_target_size_m(level: &FeaStudy, fallback_h: f64) -> f64 {
    if level.is_multibody() && level.bodies.iter().all(|b| b.mesh.is_some()) {
        let min_body_h =
            level.bodies.iter().filter_map(|b| b.mesh.as_ref()?.target_size_m).filter(|h| h.is_finite() && *h > 0.0).fold(f64::INFINITY, f64::min);
        if min_body_h.is_finite() {
            return min_body_h;
        }
    }
    level.mesh.target_size_m.filter(|h| h.is_finite() && *h > 0.0).unwrap_or(fallback_h)
}

/// Requested vs. actual sampled exterior surface vertex for a point probe.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeSnapInfo {
    pub requested_point_m: [f64; 3],
    pub sampled_point_m: [f64; 3],
    pub snap_distance_m: f64,
    pub max_level_snap_distance_m: f64,
}

/// Snap distance (metres) above which an exterior-vertex point probe emits an explicit offset
/// notice (comparing requested and sampled coordinates).
#[must_use]
pub(crate) fn probe_snap_warn_threshold_m(fine_target_size_m: f64) -> f64 {
    let from_mesh = if fine_target_size_m.is_finite() && fine_target_size_m > 0.0 { 0.5 * fine_target_size_m } else { 0.0 };
    from_mesh.max(1e-4)
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add_scaled3(a: [f64; 3], b: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn dist_sq3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub3(a, b);
    dot3(d, d)
}

/// Closest point on triangle `(a, b, c)` to `p`, and its squared distance.
fn closest_point_on_triangle(p: [f64; 3], a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> ([f64; 3], f64) {
    let ab = sub3(b, a);
    let ac = sub3(c, a);
    let ap = sub3(p, a);
    let d1 = dot3(ab, ap);
    let d2 = dot3(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, dist_sq3(p, a));
    }

    let bp = sub3(p, b);
    let d3 = dot3(ab, bp);
    let d4 = dot3(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (b, dist_sq3(p, b));
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let denom = d1 - d3;
        let q = if denom.abs() > 0.0 && denom.is_finite() { add_scaled3(a, ab, d1 / denom) } else { a };
        return (q, dist_sq3(p, q));
    }

    let cp = sub3(p, c);
    let d5 = dot3(ab, cp);
    let d6 = dot3(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (c, dist_sq3(p, c));
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let denom = d2 - d6;
        let q = if denom.abs() > 0.0 && denom.is_finite() { add_scaled3(a, ac, d2 / denom) } else { a };
        return (q, dist_sq3(p, q));
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let denom = (d4 - d3) + (d5 - d6);
        let q = if denom.abs() > 0.0 && denom.is_finite() { add_scaled3(b, sub3(c, b), (d4 - d3) / denom) } else { b };
        return (q, dist_sq3(p, q));
    }

    let denom = va + vb + vc;
    let q = if denom > 0.0 && denom.is_finite() {
        let v = vb / denom;
        let w = vc / denom;
        [a[0] + ab[0] * v + ac[0] * w, a[1] + ab[1] * v + ac[1] * w, a[2] + ab[2] * v + ac[2] * w]
    } else {
        a
    };
    (q, dist_sq3(p, q))
}

/// Nearest point on the prepared CAD surface geometry to `point_m`, returning
/// `(nearest_surface_point_m, surface_dist_m, bbox_dist_m, bbox_diag_m)`.
fn study_geometry_probe_distance(prepared: &crate::PreparedStudy, point_m: [f64; 3]) -> Option<([f64; 3], f64, f64, f64)> {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut best: Option<([f64; 3], f64)> = None;

    for body in prepared.bodies() {
        let positions = &body.adapted.geometry.positions_m;
        let tris = &body.adapted.geometry.tri_indices;
        for &pos in positions {
            if !pos.iter().all(|c| c.is_finite()) {
                continue;
            }
            lo[0] = lo[0].min(pos[0]);
            lo[1] = lo[1].min(pos[1]);
            lo[2] = lo[2].min(pos[2]);
            hi[0] = hi[0].max(pos[0]);
            hi[1] = hi[1].max(pos[1]);
            hi[2] = hi[2].max(pos[2]);
            if tris.is_empty() {
                let d2 = dist_sq3(point_m, pos);
                if d2.is_finite() && best.is_none_or(|(_, bd2)| d2 < bd2) {
                    best = Some((pos, d2));
                }
            }
        }
        for &[ia, ib, ic] in tris {
            let (Some(&a), Some(&b), Some(&c)) = (positions.get(ia as usize), positions.get(ib as usize), positions.get(ic as usize)) else {
                continue;
            };
            if !(a.iter().all(|x| x.is_finite()) && b.iter().all(|x| x.is_finite()) && c.iter().all(|x| x.is_finite())) {
                continue;
            }
            let (q, d2) = closest_point_on_triangle(point_m, a, b, c);
            if d2.is_finite() && best.is_none_or(|(_, bd2)| d2 < bd2) {
                best = Some((q, d2));
            }
        }
    }

    let (nearest_m, best_d2) = best?;
    if !(lo.iter().all(|c| c.is_finite()) && hi.iter().all(|c| c.is_finite())) {
        return None;
    }
    let bbox_diag_m = dist_sq3(hi, lo).sqrt();
    let clamped = [point_m[0].clamp(lo[0], hi[0]), point_m[1].clamp(lo[1], hi[1]), point_m[2].clamp(lo[2], hi[2])];
    let bbox_dist_m = dist_sq3(point_m, clamped).sqrt();
    let surface_dist_m = best_d2.max(0.0).sqrt();
    if !(bbox_diag_m.is_finite() && bbox_dist_m.is_finite() && surface_dist_m.is_finite()) {
        return None;
    }
    Some((nearest_m, surface_dist_m, bbox_dist_m, bbox_diag_m))
}

/// Reject far off-body probe locations (such as mm-vs-m unit mistakes) before launching solves,
/// reporting both the requested position and the nearest surface position on the part.
fn check_probe_location(prepared: &crate::PreparedStudy, study: &FeaStudy, h_med: f64, point_m: [f64; 3]) -> Result<(), SolveFailure> {
    let Some((nearest_m, surface_dist_m, bbox_dist_m, bbox_diag_m)) = study_geometry_probe_distance(prepared, point_m) else {
        return Ok(());
    };
    let max_off_body_m = (2.0 * h_med).max(0.05 * bbox_diag_m).max(1e-3);
    let max_surface_dist_m = (4.0 * h_med).max(0.5 * bbox_diag_m).max(1e-3);
    if bbox_dist_m > max_off_body_m || surface_dist_m > max_surface_dist_m {
        let limit_m = if bbox_dist_m > max_off_body_m { max_off_body_m } else { max_surface_dist_m };
        return Err(crate::invalid_input(
            format!(
                "probe point ({:.3}, {:.3}, {:.3}) mm is {:.3} mm ({:.4} m) from the nearest surface point ({:.3}, {:.3}, {:.3}) mm of study `{}` (limit {:.3} mm)",
                point_m[0] * 1e3,
                point_m[1] * 1e3,
                point_m[2] * 1e3,
                surface_dist_m * 1e3,
                surface_dist_m,
                nearest_m[0] * 1e3,
                nearest_m[1] * 1e3,
                nearest_m[2] * 1e3,
                study.id,
                limit_m * 1e3,
            ),
            Some(&study.name),
            "`probe_point_m` is in metres (not millimetres): pass a point on or near the part's surface, or omit `probe_point_m` to track the global peak",
        ));
    }
    Ok(())
}

/// Nearest exterior node to `point_m`, its coordinates (metres), and Euclidean distance (metres).
fn nearest_vertex_with_position(field: &WireSurfaceField, point_m: [f64; 3]) -> Option<(usize, [f64; 3], f64)> {
    let mut best: Option<(usize, [f64; 3], f64)> = None;
    for (i, p) in field.positions_m.iter().enumerate() {
        let pos = [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])];
        let d2 = dist_sq3(pos, point_m);
        if d2.is_finite() && best.is_none_or(|(_, _, bd)| d2 < bd) {
            best = Some((i, pos, d2));
        }
    }
    best.map(|(i, pos, d2)| (i, pos, d2.max(0.0).sqrt()))
}

/// Index of the exterior node nearest `point_m` (squared distance, no roots).
#[must_use]
pub fn nearest_vertex(field: &WireSurfaceField, point_m: [f64; 3]) -> Option<usize> {
    nearest_vertex_with_position(field, point_m).map(|(i, _, _)| i)
}

/// Whether a stored surface face name matches a requested target name, accepting both canonical
/// `"Body::Face"` and display-spaced `"Body :: Face"` multi-body notation.
fn face_names_match(stored: &str, requested: &str) -> bool {
    if stored == requested {
        return true;
    }
    if let (Some((sb, sf)), Some((rb, rf))) = (stored.split_once("::"), requested.split_once("::")) {
        return sb.trim() == rb.trim() && sf.trim() == rf.trim();
    }
    false
}

/// Refresh body-qualified face names on a cached multi-body solve (`surface_field.face_names` and
/// `stress_jump.max_jump_faces`) from the current prepared body names so component renames never
/// leave stale cached prefixes that cause named-face convergence tracking to drop to global peak.
fn refresh_cached_face_names(done: &mut CompletedSolve, prepared: &crate::PreparedStudy) {
    if prepared.rest.is_empty() {
        return;
    }
    let expected: Vec<(String, &str)> = prepared
        .bodies()
        .flat_map(|b| {
            b.adapted.geometry.faces.iter().map(move |f| (format!("{}::{}", b.adapted.body_name, f.persistent_name), f.persistent_name.as_str()))
        })
        .collect();
    let mut renames: Vec<(String, String)> = Vec::new();
    if let Some(sf) = done.surface_field.as_mut()
        && sf.face_names.len() == expected.len()
    {
        let suffixes_match = sf
            .face_names
            .iter()
            .zip(&expected)
            .all(|(stored, (_, persist))| stored == *persist || stored.split_once("::").is_some_and(|(_, tail)| tail == *persist));
        if suffixes_match {
            for (stored, (refreshed, _)) in sf.face_names.iter_mut().zip(&expected) {
                if stored != refreshed {
                    let old = std::mem::replace(stored, refreshed.clone());
                    renames.push((old, refreshed.clone()));
                }
            }
        }
    }
    if !renames.is_empty()
        && let Some(jump) = done.summary.stress_jump.as_mut()
    {
        for face in &mut jump.max_jump_faces {
            if let Some((_, new_name)) = renames.iter().find(|(old, _)| face_names_match(old, face)) {
                *face = new_name.clone();
            }
        }
    }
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
    let Some(face_idx) = face_name.and_then(|name| field.face_names.iter().position(|f| face_names_match(f, name))) else {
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
    let mut warnings = sum.warnings.clone();
    crate::add_warnings(&mut warnings, done.inferred_face_warnings.clone());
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
        warnings,
        stress_requires_review: sum.stress_requires_review,
        displacement_requires_review: sum.displacement_requires_review,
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
    validate_drop_target(study, face_name, probe_point_m)?;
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

fn fallback_tracked_to_global(levels: &mut [ConvergenceLevel]) {
    for lvl in levels {
        lvl.tracked_von_mises_pa = lvl.global_max_von_mises_pa;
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
    converge_prepared_with_probe(prepared, study, worker_bin, cache_dir, face_name, probe_point_m, cancel, progress)
        .map(|(report, fine, _)| (report, fine))
}

/// [`converge_prepared`], also returning requested-vs-sampled exterior vertex diagnostics when a
/// point probe was requested.
#[allow(clippy::too_many_arguments)]
pub(crate) fn converge_prepared_with_probe(
    prepared: &crate::PreparedStudy,
    study: &FeaStudy,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    face_name: Option<&str>,
    probe_point_m: Option<[f64; 3]>,
    cancel: Option<&CancelHandle>,
    progress: Option<&ProgressSlot>,
) -> Result<(ConvergenceReport, CompletedSolve, Option<ProbeSnapInfo>), SolveFailure> {
    refuse_modal(study)?;
    validate_drop_target(study, face_name, probe_point_m)?;
    if study.analysis.is_drop_test() {
        return impact::run(prepared, study, worker_bin, cache_dir, cancel, progress).map(|(report, fine)| (report, fine, None));
    }
    let h_med = prepared_base_mesh_size(study, prepared)
        .ok_or_else(|| SolveFailure::plain(format!("body `{}` has no size to base the mesh study on", study.body)))?;
    if let Some(point) = probe_point_m {
        check_probe_location(prepared, study, h_med, point)?;
    }

    let mut levels = Vec::with_capacity(LEVELS.len());
    let mut factors = Vec::with_capacity(LEVELS.len());
    let mut body_levels = Vec::with_capacity(LEVELS.len());
    let mut prev_solve: Option<CompletedSolve> = None;
    let mut coarse_medium_unchanged = false;
    let mut medium_fine_unchanged = false;
    let mut target_missing = false;
    let mut max_level_snap_dist_m = 0.0_f64;
    let mut fine_snap: Option<([f64; 3], f64)> = None;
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
        let level = level_study_for_prepared(study, prepared, h, *factor);
        let reported_h = level_reported_target_size_m(&level, h);
        let mut done =
            crate::solve_prepared(prepared, &level, worker_bin, cache_dir, false, false, cancel, progress).map_err(|f| level_failure(name, f))?;
        refresh_cached_face_names(&mut done, prepared);
        if let Some(prev) = prev_solve.as_ref() {
            let unchanged = same_solve_mesh(prev, &done);
            if i == 1 {
                coarse_medium_unchanged = unchanged;
            } else if i == 2 {
                medium_fine_unchanged = unchanged;
            }
        }
        let (tracked, found) = tracked_stress(&done.summary, done.surface_field.as_ref(), face_name, probe_point_m);
        if found
            && let (Some(point), Some(sf)) = (probe_point_m, done.surface_field.as_ref())
            && let Some((_, sampled_pos, dist_m)) = nearest_vertex_with_position(sf, point)
        {
            max_level_snap_dist_m = max_level_snap_dist_m.max(dist_m);
            fine_snap = Some((sampled_pos, dist_m));
        }
        target_missing |= !found;
        factors.push(complete_fine_safety_factor(&done.summary));
        body_levels.push(done.summary.body_summaries.clone());
        levels.push(level_from(name, reported_h, &done, tracked));
        prev_solve = Some(done);
    }
    if let Some(slot) = progress {
        slot.set_level(None);
    }
    let fine = prev_solve.ok_or_else(|| SolveFailure::plain("the mesh study solved no levels"))?;
    let refinement = if medium_fine_unchanged {
        MeshRefinement::MediumFineUnchanged { coarse_medium_unchanged }
    } else if coarse_medium_unchanged {
        MeshRefinement::CoarseMediumUnchanged
    } else {
        MeshRefinement::Refined
    };
    if target_missing {
        fallback_tracked_to_global(&mut levels);
    }
    let scope = if (face_name.is_some() || probe_point_m.is_some()) && !target_missing { TrackingScope::Local } else { TrackingScope::Global };
    let fine_global_sf = complete_fine_safety_factor(&fine.summary);

    let (disp_change_rel, stress_change_rel, verdict, mut safety_factor_withheld, mut safety_factor, mut explanation) =
        check_safety_range(classify_convergence_with_context(&levels, fine_global_sf, scope, refinement), factors.into_iter());
    let probe_info = if !target_missing && let (Some(requested_point_m), Some((sampled_point_m, snap_distance_m))) = (probe_point_m, fine_snap) {
        Some(ProbeSnapInfo {
            requested_point_m,
            sampled_point_m,
            snap_distance_m,
            max_level_snap_distance_m: max_level_snap_dist_m.max(snap_distance_m),
        })
    } else {
        None
    };
    let mut target = if let Some(info) = probe_info {
        Some(format!(
            "probe at ({:.3}, {:.3}, {:.3}) mm (sampled ({:.3}, {:.3}, {:.3}) mm, distance {:.3} mm)",
            info.requested_point_m[0] * 1e3,
            info.requested_point_m[1] * 1e3,
            info.requested_point_m[2] * 1e3,
            info.sampled_point_m[0] * 1e3,
            info.sampled_point_m[1] * 1e3,
            info.sampled_point_m[2] * 1e3,
            info.snap_distance_m * 1e3,
        ))
    } else {
        tracked_target(face_name, probe_point_m)
    };
    if target_missing && target.is_some() {
        safety_factor_withheld = true;
        safety_factor = None;
        explanation.push_str(" The tracked target was not found on every mesh. The global peak stress stood in and the safety factor is withheld.");
        target = target.map(|t| format!("{t} (global peak used)"));
    }
    if let Some(info) = probe_info {
        let fine_h = levels.last().map_or(h_med * 0.65, |l| l.target_size_m);
        if info.snap_distance_m > probe_snap_warn_threshold_m(fine_h) {
            explanation.push_str(&format!(
                " Probe ({:.3}, {:.3}, {:.3}) mm snapped {:.3} mm to nearest exterior surface vertex ({:.3}, {:.3}, {:.3}) mm.",
                info.requested_point_m[0] * 1e3,
                info.requested_point_m[1] * 1e3,
                info.requested_point_m[2] * 1e3,
                info.snap_distance_m * 1e3,
                info.sampled_point_m[0] * 1e3,
                info.sampled_point_m[1] * 1e3,
                info.sampled_point_m[2] * 1e3,
            ));
        }
    }
    if let Some(issue) = assembly_refinement_issue(&body_levels, &fine.bodies) {
        safety_factor_withheld = true;
        safety_factor = None;
        explanation.push_str(&format!(" The whole-model safety factor is withheld. {issue}"));
    }
    if prepared.bodies().any(|body| body.material_fallback) {
        safety_factor_withheld = true;
        safety_factor = None;
        explanation.push_str(" The safety factor is withheld because the solve used a fallback material. Assign a material to each body.");
    }
    if !fine.inferred_face_warnings.is_empty() {
        safety_factor_withheld = true;
        safety_factor = None;
        explanation.push_str(" The safety factor is withheld until inferred face bindings are confirmed.");
    }
    if safety_factor_withheld && fine.summary.fatigue.is_some() {
        explanation.push_str(
            " Derived fatigue verdicts (life cycles, damage and fatigue safety factors) are also withheld pending verification of the stress and strength data.",
        );
    }
    let report = ConvergenceReport {
        impact: None,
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
    Ok((report, fine, probe_info))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use fx_fea_types::{
        FeaBodyKey, FeaStudyBody, NamedScalarField, StalenessKeys, SurfaceFrame, WireBodySummary, WireGeometry, WireLimits, WireLocalMeshSize,
        WireMaterial, WireMeshSettings, WireVolumeField, WireVolumeScalar,
    };

    fn level(label: &str, u: f64, s: f64, jump: f64) -> ConvergenceLevel {
        let (target_size_m, element_count, node_count) = match label {
            "Coarse" => (0.003, 100, 200),
            "Medium" => (0.002, 250, 500),
            "Fine" => (0.0013, 600, 1200),
            _ => (0.002, 100, 200),
        };
        ConvergenceLevel {
            label: label.into(),
            target_size_m,
            element_count,
            node_count,
            dof_count: node_count * 3,
            max_displacement_m: u,
            tracked_von_mises_pa: s,
            global_max_von_mises_pa: s,
            max_unaveraged_von_mises_pa: s,
            stress_jump_rel: jump,
            min_scaled_jacobian: 0.5,
            solve_hash: label.into(),
            elapsed_ms: 1,
            warnings: Vec::new(),
            stress_requires_review: false,
            displacement_requires_review: None,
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
    fn only_a_clean_medium_to_fine_comparison_can_qualify_a_margin() {
        let mut levels = [level("Coarse", 1e-4, 95e6, 0.05), level("Medium", 1e-4, 99e6, 0.03), level("Fine", 1e-4, 100e6, 0.02)];
        levels[0].stress_requires_review = true;
        levels[0].warnings.push("Coarse faceting at the fillet".into());
        levels[1].warnings.push("Only the exported field was downsampled".into());
        let (_, _, verdict, withheld, sf, why) = classify_convergence(&levels, Some(250e6));
        assert_eq!(verdict, ConvergenceVerdict::Converged);
        assert!(!withheld && sf == Some(2.5) && why.contains("Coarse warnings"), "{why}");

        for i in [1, 2] {
            for displacement in [false, true] {
                let mut suspect = levels.clone();
                suspect[i].warnings.clear();
                suspect[i].stress_requires_review = !displacement;
                suspect[i].displacement_requires_review = Some(displacement);
                for scope in [TrackingScope::Global, TrackingScope::Local] {
                    let (_, _, verdict, withheld, sf, why) = classify_convergence_with_context(&suspect, Some(2.5), scope, MeshRefinement::Refined);
                    assert_eq!(verdict, ConvergenceVerdict::Converged, "the readings still agree numerically");
                    assert!(withheld && sf.is_none(), "{why}");
                    assert!(why.contains(&format!("Review the {} mesh warnings", suspect[i].label)), "{why}");
                }
            }
        }
    }

    #[test]
    fn mesh_diagnostics_survive_the_level_snapshot_and_older_reports_still_load() {
        let mut done = completed_solve("med", 99e6, 1e-4);
        done.summary.warnings = vec!["Wall bends too far".into(), "Inferred support".into()];
        done.inferred_face_warnings = vec!["Inferred support".into(), "Inferred load".into()];
        done.summary.stress_requires_review = true;
        done.summary.displacement_requires_review = Some(true);
        let level = level_from("Medium", 0.002, &done, 99e6);
        assert_eq!(level.warnings, ["Wall bends too far", "Inferred support", "Inferred load"]);
        assert!(level.stress_requires_review);
        assert_eq!(level.displacement_requires_review, Some(true));
        let mut json = serde_json::to_value(&level).unwrap();
        assert_eq!(serde_json::from_value::<ConvergenceLevel>(json.clone()).unwrap(), level);
        for key in ["warnings", "stress_requires_review", "displacement_requires_review"] {
            assert!(json.as_object_mut().unwrap().remove(key).is_some());
        }
        let legacy: ConvergenceLevel = serde_json::from_value(json).unwrap();
        assert!(legacy.warnings.is_empty());
        assert!(!legacy.stress_requires_review && legacy.displacement_requires_review.is_none());
    }

    #[test]
    fn still_changing_levels_are_refining_and_withhold_the_safety_factor() {
        let levels = [level("Coarse", 0.80e-4, 60e6, 0.1), level("Medium", 0.90e-4, 80e6, 0.1), level("Fine", 1.00e-4, 100e6, 0.1)];
        let (d, _s, verdict, withheld, sf, why) = classify_convergence(&levels, Some(200e6));
        assert_eq!(verdict, ConvergenceVerdict::Refining, "{why}");
        assert!(d > SINGULAR_DISP_REL, "displacement still moving rules out a singularity");
        assert!(withheld && sf.is_none());
        // Missing yield strength also precludes a safety factor.
        let (_, _, _, withheld, sf, _) = classify_convergence(&levels, None);
        assert!(withheld && sf.is_none());
    }

    #[test]
    fn small_changes_that_cross_yield_or_hide_global_drift_do_not_qualify_a_margin() {
        let mut levels = [level("Coarse", 1e-4, 99e6, 0.0), level("Medium", 1e-4, 101e6, 0.0), level("Fine", 1e-4, 99e6, 0.0)];
        let (_, _, verdict, withheld, sf, reason) = classify_convergence(&levels, Some(100e6));
        assert_eq!(verdict, ConvergenceVerdict::Converged);
        assert!(withheld && sf.is_none() && reason.contains("yield threshold"), "{reason}");
        let (_, _, _, withheld, sf, _) = classify_convergence(&levels, Some(250e6));
        assert!(!withheld && sf.is_some());

        // A probe settles while the global peak drops over 10%, without a singularity.
        levels[1].global_max_von_mises_pa = 112e6;
        let (_, _, verdict, withheld, sf, reason) = classify_convergence(&levels, Some(250e6));
        assert_eq!(verdict, ConvergenceVerdict::Converged);
        assert!(withheld && sf.is_none() && reason.contains("Global peak"), "{reason}");

        // Geometry or node counts can change without the element count increasing.
        levels[1].global_max_von_mises_pa = 101e6;
        for count in [99, 100, 600, 601] {
            levels[1].element_count = count;
            let (_, _, verdict, withheld, sf, reason) = classify_convergence(&levels, Some(250e6));
            assert_eq!(verdict, ConvergenceVerdict::Refining);
            assert!(withheld && sf.is_none() && reason.contains("Element counts"), "{reason}");
        }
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
        assert!(withheld);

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
        assert_eq!((d, s, verdict, withheld), (1.0, 1.0, ConvergenceVerdict::Refining, true));
        assert!(sf.is_none());
        let nan = [level("Coarse", f64::NAN, f64::NAN, f64::NAN), level("Medium", 0.0, 0.0, 0.0), level("Fine", 0.0, 0.0, 0.0)];
        let (d, s, verdict, _, sf, _) = classify_convergence(&nan, Some(1.0));
        assert!(d.is_finite() && s.is_finite());
        assert_ne!(verdict, ConvergenceVerdict::ProbablySingular);
        assert!(sf.is_none(), "zero stress gives no safety factor");
    }

    fn study() -> FeaStudy {
        FeaStudy {
            fatigue: None,
            fatigue_materials: None,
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
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vec![[0.0; 3]; 4],
                max_displacement_m: 0.0,
                fields: vec![vm],
                value: None,
                sample_index: None,
            }],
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
    fn single_impacts_retain_raw_factors_but_never_supply_a_headline() {
        use crate::{HeadlineSafetyFactor, SafetyStatus, headline_safety_factor, safety_assessment};
        let mut sum = summary(58e6);
        sum.drop_test = Some(
            serde_json::from_value(serde_json::json!({
                "impact_velocity_m_s": 2.0, "duration_s": 0.002, "increments": 100, "min_dt_s": 2e-5,
                "peak_von_mises_pa": 58e6, "peak_displacement_m": 0.001, "peak_contact_force_n": 2000.0,
                "peak_deceleration_g": 100.0, "energy_balance_rel": 0.0001, "floor_contact_detected": true
            }))
            .unwrap(),
        );
        assert_eq!(safety_assessment(&sum, None).status, SafetyStatus::Unavailable);
        for sf in [1.088, 0.922] {
            sum.min_safety_factor = Some(sf);
            let assessed = safety_assessment(&sum, None);
            assert_eq!(assessed.status, SafetyStatus::Diagnostic);
            assert_eq!(assessed.diagnostic_safety_factor, Some(sf));
            assert_eq!(headline_safety_factor(&sum, None), HeadlineSafetyFactor::Withheld);
        }
        sum.drop_test.as_mut().unwrap().peak_contact_force_n = 0.0;
        assert_eq!(safety_assessment(&sum, None).status, SafetyStatus::Unavailable);
        sum.drop_test.as_mut().unwrap().floor_contact_detected = false;
        let assessed = safety_assessment(&sum, None);
        assert_eq!(assessed.status, SafetyStatus::NoContact);
        assert_eq!(assessed.diagnostic_safety_factor, None);
        assert_eq!(headline_safety_factor(&sum, None), HeadlineSafetyFactor::Withheld);
    }

    #[test]
    fn partial_nonlinear_load_removes_the_headline_even_for_a_cached_factor() {
        use crate::{HeadlineSafetyFactor, SafetyStatus};
        let mut st = study();
        st.analysis = fx_fea_types::WireAnalysisType::nonlinear_default();
        let mut sum = summary(50e6);
        sum.min_safety_factor = Some(5.0);
        sum.nonlinear = Some(
            serde_json::from_value(serde_json::json!({
                "nonlinear_geometry": true, "converged_increments": 2, "total_iterations": 6, "cutbacks": 1,
                "final_load_factor": 0.8, "max_plastic_strain": 0.0, "history": []
            }))
            .unwrap(),
        );
        let prepared = prepared_body("Bar", 0.1, st.material.clone(), None);
        crate::require_complete_strength(&mut sum, &st, std::iter::once(&prepared));
        let assessed = crate::study_safety_assessment(&st, &sum, None);
        assert_eq!(assessed.status, SafetyStatus::Unavailable);
        assert!(assessed.reason.contains("stopped short"));
        assert_eq!(crate::headline_safety_factor(&sum, None), HeadlineSafetyFactor::None);
        assert_eq!(sum.max_von_mises_pa, 50e6);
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

    fn prepared_body(name: &str, size_m: f64, material: WireMaterial, mesh: Option<WireMeshSettings>) -> crate::PreparedBody {
        crate::PreparedBody {
            adapted: fx_fea_exchange::AdaptedBody {
                body_name: name.into(),
                geometry: WireGeometry {
                    positions_m: vec![[0.0, 0.0, 0.0], [size_m, 0.0, 0.0]],
                    tri_indices: Vec::new(),
                    tri_face: Vec::new(),
                    faces: Vec::new(),
                    cad_volume_m3: None,
                    weld_distance_m: 1e-9,
                },
                geometry_hash: format!("geo-{name}"),
                inferred_faces: Vec::new(),
                snapshot_material: None,
            },
            material,
            material_from_cad: false,
            assigned_material: None,
            other_material: None,
            material_fallback: false,
            directional_warnings: Vec::new(),
            size_m,
            label: name.into(),
            mesh,
            shell: None,
        }
    }

    fn completed_solve(hash: &str, peak: f64, disp: f64) -> CompletedSolve {
        let mut sum = summary(peak);
        sum.job_id = hash.into();
        sum.max_displacement_m = disp;
        let vol = WireVolumeField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0], [0.0, 0.0, 0.1]],
            displacements_m: vec![[disp as f32, 0.0, 0.0]; 4],
            tet_corners: vec![[0, 1, 2, 3]],
            fields: vec![WireVolumeScalar { name: FIELD_VON_MISES_AVG.into(), values: vec![peak as f32; 4] }],
        };
        CompletedSolve {
            study_id: "s".into(),
            body: "Bar".into(),
            bodies: vec!["Bar".into()],
            cached: false,
            staleness: StalenessKeys {
                geometry_hash: "geo".into(),
                mesh_hash: format!("mesh-{hash}"),
                stiffness_hash: format!("stiff-{hash}"),
                solve_hash: hash.into(),
            },
            inferred_face_warnings: Vec::new(),
            summary: sum,
            surface_field: Some(field()),
            volume_field: Some(Arc::new(vol)),
        }
    }

    fn body_summary(id: &str, nodes: usize, elems: usize, stress: f64, sf: Option<f64>) -> WireBodySummary {
        WireBodySummary {
            id: id.into(),
            node_count: nodes,
            element_count: elems,
            max_displacement_m: 1e-5,
            max_von_mises_pa: stress,
            min_safety_factor: sf,
            min_temperature_c: None,
            max_temperature_c: None,
        }
    }

    #[test]
    fn per_body_mesh_overrides_scale_and_propagate_to_wire_bodies_and_staleness() {
        let mut base = study();
        base.mesh.target_size_m = None;
        let mat_a = base.material.clone();
        let mut mat_b = base.material.clone();
        mat_b.name = "Soft".into();
        mat_b.yield_pa = Some(50e6);

        let mesh_a = WireMeshSettings { target_size_m: Some(0.004), ..WireMeshSettings::default() };
        let mesh_b = WireMeshSettings { target_size_m: Some(0.005), ..WireMeshSettings::default() };
        base.bodies = vec![
            FeaStudyBody {
                key: FeaBodyKey { definition: "SteelBar".into(), occurrence_path: Vec::new() },
                label: "SteelBar".into(),
                use_cad_material: false,
                material: Some(mat_a.clone()),
                mesh: Some(mesh_a.clone()),
                shell: None,
            },
            FeaStudyBody {
                key: FeaBodyKey { definition: "AlBar".into(), occurrence_path: Vec::new() },
                label: "AlBar".into(),
                use_cad_material: false,
                material: Some(mat_b.clone()),
                mesh: Some(mesh_b.clone()),
                shell: None,
            },
        ];
        let prepared = crate::PreparedStudy {
            primary: prepared_body("SteelBar", 0.052, mat_a.clone(), Some(mesh_a)),
            rest: vec![prepared_body("AlBar", 0.052, mat_b.clone(), Some(mesh_b))],
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "p3:test".into(),
            worker_info: None,
            body_size_m: 0.052,
        };

        // All-body overrides: every body target scales and reaches WireBody + staleness keys;
        // Medium matches the original study so it shares the plain solve cache.
        let h_med = prepared_base_mesh_size(&base, &prepared).unwrap();
        assert!((h_med - 0.004).abs() < 1e-15, "smallest explicit body target: {h_med}");
        let mut level_hashes = Vec::new();
        for (_, factor) in LEVELS {
            let lvl = level_study_for_prepared(&base, &prepared, h_med * factor, factor);
            let reported = level_reported_target_size_m(&lvl, h_med * factor);
            assert!((reported - 0.004 * factor).abs() < 1e-15);
            let wb = prepared.wire_bodies(&lvl);
            assert_eq!(wb.len(), 2);
            assert!((wb[0].mesh.as_ref().unwrap().target_size_m.unwrap() - 0.004 * factor).abs() < 1e-15);
            assert!((wb[1].mesh.as_ref().unwrap().target_size_m.unwrap() - 0.005 * factor).abs() < 1e-15);
            if (factor - 1.0).abs() < 1e-15 {
                assert_eq!(lvl, base, "Medium keeps the plain solve's cache key");
                assert_eq!(prepared.staleness(&lvl), prepared.staleness(&base));
            }
            level_hashes.push(prepared.staleness(&lvl).mesh_hash);
        }
        assert_ne!(level_hashes[0], level_hashes[1]);
        assert_ne!(level_hashes[1], level_hashes[2]);
        assert_ne!(level_hashes[0], level_hashes[2]);

        // Partial override: Body 0 overrides 4 mm (huge body 1.0 m), Body 1 inherits automatic
        // study mesh (small body 0.05 m). Body 1's base size must come from Body 1 (3 mm), not
        // from Body 0 (60 mm).
        let mut partial = base.clone();
        partial.bodies[1].mesh = None;
        let partial_prep = crate::PreparedStudy {
            primary: prepared_body("SteelBar", 1.0, mat_a.clone(), partial.bodies[0].mesh.clone()),
            rest: vec![prepared_body("AlBar", 0.05, mat_b.clone(), None)],
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "p3:test".into(),
            worker_info: None,
            body_size_m: 1.0,
        };
        let p_med = prepared_base_mesh_size(&partial, &partial_prep).unwrap();
        assert!((p_med - 0.003).abs() < 1e-15, "auto base from unoverridden body: {p_med}");
        let p_fine = level_study_for_prepared(&partial, &partial_prep, p_med * 0.65, 0.65);
        assert!((p_fine.mesh.target_size_m.unwrap() - 0.003 * 0.65).abs() < 1e-15);
        let p_wb = partial_prep.wire_bodies(&p_fine);
        assert!((p_wb[0].mesh.as_ref().unwrap().target_size_m.unwrap() - 0.004 * 0.65).abs() < 1e-15);
        assert!(p_wb[1].mesh.is_none(), "unoverridden body inherits scaled study mesh");

        // Body override without target_size_m (e.g. quadratic: false only): must still receive a
        // scaled per-body target size so the worker does not reuse the same auto mesh across levels.
        let mut auto_override = base.clone();
        auto_override.bodies[1].mesh = Some(WireMeshSettings { target_size_m: None, quadratic: false, ..WireMeshSettings::default() });
        let auto_prep = crate::PreparedStudy {
            primary: prepared_body("SteelBar", 0.052, mat_a, auto_override.bodies[0].mesh.clone()),
            rest: vec![prepared_body("AlBar", 0.1, mat_b, auto_override.bodies[1].mesh.clone())],
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "p3:test".into(),
            worker_info: None,
            body_size_m: 0.1,
        };
        let a_coarse = level_study_for_prepared(&auto_override, &auto_prep, 0.004 * 1.5, 1.5);
        let a_fine = level_study_for_prepared(&auto_override, &auto_prep, 0.004 * 0.65, 0.65);
        let h_b1_coarse = auto_prep.wire_bodies(&a_coarse)[1].mesh.as_ref().unwrap().target_size_m.unwrap();
        let h_b1_fine = auto_prep.wire_bodies(&a_fine)[1].mesh.as_ref().unwrap().target_size_m.unwrap();
        assert!((h_b1_coarse - 0.006 * 1.5).abs() < 1e-15, "{h_b1_coarse}");
        assert!((h_b1_fine - 0.006 * 0.65).abs() < 1e-15, "{h_b1_fine}");

        // Partial override with explicit study target_size_m and per-body local_sizes:
        // Medium matches the base study (cache hit) and both targets + local sizes scale.
        let mut mixed_explicit = partial.clone();
        mixed_explicit.mesh.target_size_m = Some(0.006);
        mixed_explicit.bodies[0].mesh.as_mut().unwrap().local_sizes =
            vec![WireLocalMeshSize { face_refs: Vec::new(), name: "B0".into(), face_names: vec!["F1:+x".into()], target_size_m: 0.002 }];
        let m_med = prepared_base_mesh_size(&mixed_explicit, &partial_prep).unwrap();
        assert!((m_med - 0.006).abs() < 1e-15);
        let m_lvl_med = level_study_for_prepared(&mixed_explicit, &partial_prep, m_med, 1.0);
        assert_eq!(m_lvl_med, mixed_explicit, "Medium keeps plain solve cache key for mixed explicit targets");
        let m_lvl_fine = level_study_for_prepared(&mixed_explicit, &partial_prep, m_med * 0.65, 0.65);
        let m_wb_fine = partial_prep.wire_bodies(&m_lvl_fine);
        assert!((m_lvl_fine.mesh.target_size_m.unwrap() - 0.006 * 0.65).abs() < 1e-15);
        assert!((m_wb_fine[0].mesh.as_ref().unwrap().target_size_m.unwrap() - 0.004 * 0.65).abs() < 1e-15);
        assert!((m_wb_fine[0].mesh.as_ref().unwrap().local_sizes[0].target_size_m - 0.002 * 0.65).abs() < 1e-15);
        assert!(m_wb_fine[1].mesh.is_none());
    }

    #[test]
    fn unchanged_mesh_detection_ignores_result_values_and_job_hashes() {
        let a = completed_solve("hash-a", 100e6, 1.0e-4);
        let mut b = completed_solve("hash-b", 135e6, 2.5e-4);
        // Different job hash, solve hash, displacement, stress, surface frame and volume field values,
        // yet identical mesh geometry and connectivity: still the same mesh.
        b.surface_field.as_mut().unwrap().frames[0].fields[0].values = vec![9e6, 8e6, 7e6, 6e6];
        assert!(same_solve_mesh(&a, &b));

        // Missing optional field/quality metadata on one solve must NOT falsely claim refinement.
        let mut no_vol = completed_solve("hash-c", 100e6, 1.0e-4);
        no_vol.volume_field = None;
        assert!(same_solve_mesh(&a, &no_vol), "missing volume_field on one solve is not mesh refinement");
        let mut no_surf = completed_solve("hash-d", 100e6, 1.0e-4);
        no_surf.surface_field = None;
        assert!(same_solve_mesh(&a, &no_surf), "missing surface_field on one solve is not mesh refinement");
        let mut with_qual = completed_solve("hash-e", 100e6, 1.0e-4);
        with_qual.summary.mesh_quality = Some(WireMeshQuality {
            jacobian_bins: [0, 0, 0, 0, 1],
            sliver_count: 0,
            inadmissible_count: 0,
            min_scaled_jacobian: 0.5,
            mean_scaled_jacobian: 0.5,
            min_dihedral_deg: 60.0,
            max_dihedral_deg: 60.0,
            min_radius_ratio: 1.0,
        });
        assert!(same_solve_mesh(&a, &with_qual), "missing mesh_quality on one solve is not mesh refinement");

        // Different NaN payloads in mesh scalars must still compare unchanged.
        let mut nan_pos = completed_solve("hash-n1", 100e6, 1.0e-4);
        let mut nan_neg = completed_solve("hash-n2", 100e6, 1.0e-4);
        nan_pos.summary.min_scaled_jacobian = f64::NAN;
        nan_neg.summary.min_scaled_jacobian = -f64::NAN;
        assert!(same_solve_mesh(&nan_pos, &nan_neg));

        // Same counts and identical result values, but a surface vertex moved: mesh changed.
        let mut moved_surf = completed_solve("hash-a", 100e6, 1.0e-4);
        moved_surf.surface_field.as_mut().unwrap().positions_m[1][0] += 1e-4;
        assert!(!same_solve_mesh(&a, &moved_surf));

        // Same vertex positions, but surface triangle connectivity changed: mesh changed.
        let mut flipped_tri = completed_solve("hash-a", 100e6, 1.0e-4);
        flipped_tri.surface_field.as_mut().unwrap().tri_indices[0] = [0, 2, 1];
        assert!(!same_solve_mesh(&a, &flipped_tri));

        // Same surface mesh and counts, but volume mesh geometry or connectivity changed: mesh changed.
        let mut moved_vol = completed_solve("hash-a", 100e6, 1.0e-4);
        Arc::make_mut(moved_vol.volume_field.as_mut().unwrap()).positions_m[3][2] += 1e-4;
        assert!(!same_solve_mesh(&a, &moved_vol));

        let mut flipped_tet = completed_solve("hash-a", 100e6, 1.0e-4);
        Arc::make_mut(flipped_tet.volume_field.as_mut().unwrap()).tet_corners[0] = [0, 1, 3, 2];
        assert!(!same_solve_mesh(&a, &flipped_tet));

        // Same total counts, but per-body counts shifted: mesh changed.
        let mut body_a = completed_solve("hash-a", 100e6, 1.0e-4);
        body_a.summary.body_summaries = vec![body_summary("A", 2, 1, 100e6, Some(2.5)), body_summary("B", 2, 0, 50e6, Some(1.0))];
        let mut body_b = body_a.clone();
        body_b.summary.body_summaries[0].element_count = 0;
        body_b.summary.body_summaries[1].element_count = 1;
        assert!(!same_solve_mesh(&body_a, &body_b));

        // Unchanged meshes never claim Converged, and always report insufficient refinement.
        let levels = [level("Coarse", 1.0e-4, 100e6, 0.05), level("Medium", 1.0e-4, 100e6, 0.05), level("Fine", 1.0e-4, 100e6, 0.05)];
        for refinement in [
            MeshRefinement::MediumFineUnchanged { coarse_medium_unchanged: true },
            MeshRefinement::MediumFineUnchanged { coarse_medium_unchanged: false },
            MeshRefinement::CoarseMediumUnchanged,
        ] {
            let (_, _, verdict, withheld, sf, why) = classify_convergence_with_context(&levels, Some(0.4761), TrackingScope::Global, refinement);
            assert_eq!(verdict, ConvergenceVerdict::Refining, "{refinement:?}: {why}");
            assert!(withheld && sf.is_none());
            assert!(why.contains("Insufficient mesh refinement"), "{why}");
        }

        // Level-only classify_convergence also refuses identical mesh counts across distinct hashes,
        // including 2-level slices.
        let mut flat = [level("Coarse", 1.0e-4, 100e6, 0.05), level("Medium", 1.0e-4, 100e6, 0.05), level("Fine", 1.0e-4, 100e6, 0.05)];
        for l in &mut flat {
            l.element_count = 691;
            l.node_count = 1460;
            l.dof_count = 4380;
        }
        let (_, _, verdict, withheld, _, why) = classify_convergence(&flat, Some(250e6));
        assert_eq!(verdict, ConvergenceVerdict::Refining, "{why}");
        assert!(withheld);
        assert!(why.contains("Insufficient mesh refinement"), "{why}");
        let (_, _, verdict2, _, _, why2) = classify_convergence(&flat[1..], Some(250e6));
        assert_eq!(verdict2, ConvergenceVerdict::Refining, "{why2}");
        assert!(why2.contains("Insufficient mesh refinement"), "{why2}");
    }

    #[test]
    fn a_steady_global_peak_cannot_mask_drift_or_a_stalled_mesh_on_a_weaker_body() {
        let ids = ["Steel".into(), "Weak".into()];
        let row = |count, stress| {
            vec![body_summary("Steel", count * 2, count, 100e6, Some(4.0)), body_summary("Weak", count * 2, count, stress, Some(60e6 / stress))]
        };
        let mut levels = [row(100, 20e6), row(200, 30e6), row(400, 50e6)];
        let issue = assembly_refinement_issue(&levels, &ids).unwrap();
        assert!(issue.contains("Weak") && issue.contains("stress"));
        levels[1] = row(200, 49e6);
        assert_eq!(assembly_refinement_issue(&levels, &ids), None);
        levels[2][1].element_count = 200;
        let issue = assembly_refinement_issue(&levels, &ids).unwrap();
        assert!(issue.contains("Weak") && issue.contains("counts"));
        levels[2].pop();
        assert!(assembly_refinement_issue(&levels, &ids).is_some());
    }

    #[test]
    fn complete_fine_safety_factor_uses_weakest_body_and_withholds_incomplete_assemblies() {
        let mut single = summary(298.13e6);
        single.min_safety_factor = Some(0.8386);
        assert_eq!(complete_fine_safety_factor(&single), Some(0.8386));

        // Multi-body assembly: weakest body governs regardless of body order.
        let steel = body_summary("SteelBar", 971, 473, 143.49e6, Some(1.7423));
        let al = body_summary("AlBar", 489, 218, 105.02e6, Some(0.4761));
        for order in [vec![steel.clone(), al.clone()], vec![al.clone(), steel.clone()]] {
            let mut sum = summary(143.49e6);
            sum.min_safety_factor = Some(0.4761);
            sum.body_summaries = order;
            assert!((complete_fine_safety_factor(&sum).unwrap() - 0.4761).abs() < 1e-12);
        }

        // Stressed body missing yield strength: aggregate is incomplete even if an older summary
        // carried another body's factor.
        let mut incomplete = summary(143.49e6);
        incomplete.min_safety_factor = Some(1.7423);
        incomplete.body_summaries = vec![steel.clone(), body_summary("AlBar", 489, 218, 105.02e6, None)];
        assert_eq!(complete_fine_safety_factor(&incomplete), None);

        // Zero-stress body without a safety factor does not make the assembly incomplete.
        let mut unstressed = summary(143.49e6);
        unstressed.min_safety_factor = Some(1.7423);
        unstressed.body_summaries = vec![steel, body_summary("Idle", 100, 40, 0.0, None)];
        assert_eq!(complete_fine_safety_factor(&unstressed), Some(1.7423));

        // Summary normalized to None stays None.
        let mut normalized = summary(143.49e6);
        normalized.min_safety_factor = None;
        normalized.body_summaries = vec![al];
        assert_eq!(complete_fine_safety_factor(&normalized), None);
    }

    #[test]
    fn local_tracking_keeps_global_safety_factor_and_retains_singularity_withholding() {
        // Bent beam with a probe at 75 mm: local stress settles around 76.1 MPa (local SF 3.29),
        // while the whole-model Fine peak is 298.13 MPa (global SF 0.8386 < 1).
        let mut beam = [level("Coarse", 0.998e-3, 77.21e6, 0.29), level("Medium", 1.000e-3, 76.27e6, 0.31), level("Fine", 1.002e-3, 76.10e6, 0.35)];
        beam[0].global_max_von_mises_pa = 291.22e6;
        beam[1].global_max_von_mises_pa = 304.80e6;
        beam[2].global_max_von_mises_pa = 298.13e6;
        let (_, _, verdict, withheld, sf, why) =
            classify_convergence_with_context(&beam, Some(0.8386), TrackingScope::Local, MeshRefinement::Refined);
        assert_eq!(verdict, ConvergenceVerdict::Converged, "{why}");
        assert!(!withheld);
        assert!((sf.unwrap() - 0.8386).abs() < 1e-12, "must report whole-model SF, not local 3.29: {sf:?}");
        assert!(why.contains("local") && why.contains("whole-model Fine minimum"), "{why}");

        // Legacy level-only classify_convergence also uses global_max_von_mises_pa, never local.
        let (_, _, verdict, withheld, sf, _) = classify_convergence(&beam, Some(250e6));
        assert_eq!(verdict, ConvergenceVerdict::Converged);
        assert!(!withheld);
        assert!((sf.unwrap() - 250e6 / 298.13e6).abs() < 1e-12, "{sf:?}");

        // Probing away from a sharp re-entrant corner: local probe converges, but the global peak
        // is still singular, so the whole-model safety factor remains withheld.
        let mut away = [level("Coarse", 1.000e-4, 50.0e6, 0.1), level("Medium", 1.010e-4, 50.1e6, 0.2), level("Fine", 1.012e-4, 50.1e6, 0.3)];
        away[0].global_max_von_mises_pa = 100e6;
        away[1].global_max_von_mises_pa = 140e6;
        away[2].global_max_von_mises_pa = 182e6;
        let (_, _, verdict, withheld, sf, why) =
            classify_convergence_with_context(&away, Some(250e6 / 182e6), TrackingScope::Local, MeshRefinement::Refined);
        assert_eq!(verdict, ConvergenceVerdict::Converged, "{why}");
        assert!(withheld && sf.is_none(), "global singularity must still withhold whole-model SF");
        assert!(why.contains("local") && why.contains("withheld"), "{why}");

        // Local target at a singular corner: verdict is ProbablySingular and SF is withheld.
        let local_singular = [level("Coarse", 1.000e-4, 100e6, 0.1), level("Medium", 1.010e-4, 140e6, 0.2), level("Fine", 1.012e-4, 182e6, 0.3)];
        let (_, _, verdict, withheld, sf, why) =
            classify_convergence_with_context(&local_singular, Some(1.37), TrackingScope::Local, MeshRefinement::Refined);
        assert_eq!(verdict, ConvergenceVerdict::ProbablySingular, "{why}");
        assert!(withheld && sf.is_none());

        // Probing away from a sharp re-entrant corner whose singularity shows via unaveraged stress
        // (averaged global peak climbs only 5.8% Medium->Fine while unaveraged climbs > 12% with jump >= 40%).
        let mut unavg_away =
            [level("Coarse", 8.135e-5, 17.16e6, 0.716), level("Medium", 8.170e-5, 15.34e6, 0.679), level("Fine", 8.228e-5, 16.13e6, 0.688)];
        unavg_away[0].global_max_von_mises_pa = 62.58e6;
        unavg_away[1].global_max_von_mises_pa = 76.16e6;
        unavg_away[2].global_max_von_mises_pa = 80.88e6;
        unavg_away[0].max_unaveraged_von_mises_pa = 80.04e6;
        unavg_away[1].max_unaveraged_von_mises_pa = 102.49e6;
        unavg_away[2].max_unaveraged_von_mises_pa = 123.07e6;
        let (_, _, verdict, withheld, sf, why) =
            classify_convergence_with_context(&unavg_away, Some(3.09), TrackingScope::Local, MeshRefinement::Refined);
        assert_eq!(verdict, ConvergenceVerdict::Converged, "{why}");
        assert!(withheld && sf.is_none(), "unaveraged global singularity must withhold whole-model SF even when local probe converges");
        assert!(why.contains("local") && why.contains("withheld"), "{why}");

        // Local probe still Refining while global peak is singular: keeps Refining and still withholds SF.
        let mut refining_local = away.clone();
        refining_local[1].tracked_von_mises_pa = 45.0e6;
        refining_local[2].tracked_von_mises_pa = 50.0e6;
        let (_, _, verdict, withheld, sf, why) =
            classify_convergence_with_context(&refining_local, Some(1.37), TrackingScope::Local, MeshRefinement::Refined);
        assert_eq!(verdict, ConvergenceVerdict::Refining, "{why}");
        assert!(withheld && sf.is_none(), "global singularity must withhold SF even when local reading is still refining");
        assert!(why.contains("withheld"), "{why}");

        // Local probe converged when assembly strength is incomplete (None): verdict Converged, SF withheld.
        let (_, _, verdict, withheld, sf, why) = classify_convergence_with_context(&beam, None, TrackingScope::Local, MeshRefinement::Refined);
        assert_eq!(verdict, ConvergenceVerdict::Converged, "{why}");
        assert!(withheld && sf.is_none());
        assert!(why.contains("no complete whole-model safety factor"), "{why}");

        // Partial target_missing fallback resets every level's tracked stress to global peak consistently.
        let mut mixed_missing = beam.clone();
        mixed_missing[2].tracked_von_mises_pa = mixed_missing[2].global_max_von_mises_pa;
        fallback_tracked_to_global(&mut mixed_missing);
        assert!(mixed_missing.iter().all(|l| (l.tracked_von_mises_pa - l.global_max_von_mises_pa).abs() < 1e-12));
    }

    #[test]
    fn e1_refreshes_cached_assembly_face_names_after_component_rename_without_global_fallback() {
        let mat = study().material;
        let face = |name: &str| fx_fea_types::WireFace { persistent_name: name.into(), inferred: false, cad_area_m2: None, analytic: None };
        let mut body0 = prepared_body("Block", 0.02, mat.clone(), None);
        body0.adapted.geometry.faces = vec![face("F3:-x"), face("F3:+y")];
        let mut body1 = prepared_body("Block (Widget:2)", 0.02, mat, None);
        body1.adapted.geometry.faces = vec![face("F3:+x"), face("F3:+y")];
        let prepared = crate::PreparedStudy {
            primary: body0,
            rest: vec![body1],
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "p4:test".into(),
            worker_info: None,
            body_size_m: 0.02,
        };

        // Cached solve written before `Part` was renamed to `Widget`: surface face names and
        // stress-jump faces still carry the stale `Block (Part:2)::...` prefix.
        let vm = NamedScalarField {
            name: FIELD_VON_MISES_AVG.into(),
            unit: "Pa".into(),
            location: FieldLocation::Node,
            min_val: 1e6,
            max_val: 12e6,
            values: vec![2e6, 5e6, 6.6e6, 12e6],
        };
        let mut done = completed_solve("cached-hash", 12e6, 1e-6);
        done.cached = true;
        done.bodies = vec!["Block".into(), "Block (Widget:2)".into()];
        done.surface_field = Some(WireSurfaceField {
            positions_m: vec![[0.0, 0.0, 0.0], [0.02, 0.0, 0.0], [0.04, 0.0, 0.0], [0.04, 0.01, 0.0]],
            tri_indices: vec![[0, 1, 2], [0, 1, 2], [1, 2, 3], [0, 1, 2]],
            tri_face: vec![0, 1, 2, 3],
            face_names: vec!["Block::F3:-x".into(), "Block::F3:+y".into(), "Block (Part:2)::F3:+x".into(), "Block (Part:2)::F3:+y".into()],
            element_edges: Vec::new(),
            frames: vec![SurfaceFrame {
                label: "Static".into(),
                displacements_m: vec![[0.0; 3]; 4],
                max_displacement_m: 1e-6,
                fields: vec![vm],
                value: None,
                sample_index: None,
            }],
        });
        done.summary.stress_jump = Some(fx_fea_types::WireStressJumpStats {
            max_jump_pa: 2e6,
            max_jump_rel: 0.3,
            rms_jump_rel: 0.05,
            max_jump_pos_m: [0.036, 0.01, 0.0],
            max_jump_faces: vec!["Block (Part:2)::F3:+y".into()],
            max_unaveraged_von_mises_pa: 13e6,
        });

        // Refreshing updates both surface_field.face_names and stress_jump.max_jump_faces.
        refresh_cached_face_names(&mut done, &prepared);
        let sf = done.surface_field.as_ref().unwrap();
        assert_eq!(sf.face_names[3], "Block (Widget:2)::F3:+y");
        assert_eq!(done.summary.stress_jump.as_ref().unwrap().max_jump_faces, vec!["Block (Widget:2)::F3:+y".to_owned()]);

        // Tracking the renamed face finds face index 3 (peak 6.6 MPa, NOT global 12 MPa) using
        // either canonical `::` or display-spaced ` :: ` notation.
        let (tracked, found) = tracked_stress(&done.summary, done.surface_field.as_ref(), Some("Block (Widget:2)::F3:+y"), None);
        assert!(found && (tracked - 6.6e6).abs() < 1.0, "expected face peak 6.6 MPa, got {tracked} (found={found})");
        let (tracked_spaced, found_spaced) = tracked_stress(&done.summary, done.surface_field.as_ref(), Some("Block (Widget:2) :: F3:+y"), None);
        assert!(found_spaced && (tracked_spaced - 6.6e6).abs() < 1.0);

        // A genuinely missing face still falls back to global peak with found == false.
        let (missing_val, missing_found) = tracked_stress(&done.summary, done.surface_field.as_ref(), Some("Block (Widget:2)::F99:missing"), None);
        assert!(!missing_found && (missing_val - 12e6).abs() < 1.0);
    }

    #[test]
    fn probe_location_check_accepts_on_and_inside_body_and_refuses_far_offbody_unit_mistakes() {
        // 100 x 10 x 20 mm beam [0..0.1, 0..0.01, 0..0.02] m (matching exp1b_offbody_converged).
        let st = study();
        let mat = st.material.clone();
        let mut body = prepared_body("Beam", 0.102_469_5, mat, None);
        body.adapted.geometry.positions_m = vec![
            [0.0, 0.0, 0.0],
            [0.1, 0.0, 0.0],
            [0.1, 0.01, 0.0],
            [0.0, 0.01, 0.0],
            [0.0, 0.0, 0.02],
            [0.1, 0.0, 0.02],
            [0.1, 0.01, 0.02],
            [0.0, 0.01, 0.02],
        ];
        body.adapted.geometry.tri_indices = vec![
            [0, 1, 2],
            [0, 2, 3], // -z
            [4, 6, 5],
            [4, 7, 6], // +z
            [0, 4, 5],
            [0, 5, 1], // -y
            [3, 2, 6],
            [3, 6, 7], // +y
            [0, 3, 7],
            [0, 7, 4], // -x
            [1, 5, 6],
            [1, 6, 2], // +x
        ];
        let prepared = crate::PreparedStudy {
            primary: body,
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "p4:test".into(),
            worker_info: None,
            body_size_m: 0.102_469_5,
        };
        let h_med = 0.005;

        // On-surface, slightly off-surface (1 mm), and interior center points are accepted.
        assert!(check_probe_location(&prepared, &st, h_med, [0.05, 0.01, 0.01]).is_ok());
        assert!(check_probe_location(&prepared, &st, h_med, [0.05, 0.011, 0.01]).is_ok());
        assert!(check_probe_location(&prepared, &st, h_med, [0.05, 0.005, 0.01]).is_ok());

        // Unit-mistake far off-body probe (exp1b: [0.05, 50.0, 0.01] = 49.99 m away) is refused
        // with both requested and nearest surface positions, distance, and metres-vs-mm hint.
        let err = check_probe_location(&prepared, &st, h_med, [0.05, 50.0, 0.01]).unwrap_err();
        assert_eq!(err.wire_error.as_deref().map(|e| e.code), Some(fx_fea_types::WireErrorCode::InvalidInput));
        assert!(err.message.contains("50000.000"), "must report requested coords: {}", err.message);
        assert!(err.message.contains("10.000"), "must report nearest surface coords: {}", err.message);
        assert!(err.message.contains("49990.000 mm") && err.message.contains("49.9900 m"), "must report distance: {}", err.message);
        assert!(
            err.wire_error.as_deref().and_then(|e| e.hint.as_deref()).is_some_and(|h| h.contains("metres") && h.contains("millimetres")),
            "{:?}",
            err.wire_error
        );

        // Also refused for [50, 50, 50] and for 25 mm off a 10 mm thick beam.
        assert!(check_probe_location(&prepared, &st, h_med, [50.0, 50.0, 50.0]).is_err());
        assert!(check_probe_location(&prepared, &st, h_med, [0.05, 0.035, 0.01]).is_err());

        // Nearest surface vertex reports exact sampled coordinates and Euclidean snap distance.
        let f = field();
        let (idx, pos, dist) = nearest_vertex_with_position(&f, [0.09, 0.003, 0.004]).unwrap();
        assert_eq!(idx, 1);
        assert!((pos[0] - 0.1).abs() < 1e-6 && pos[1].abs() < 1e-6 && pos[2].abs() < 1e-6);
        assert!((dist - (0.01_f64 * 0.01 + 0.003 * 0.003 + 0.004 * 0.004).sqrt()).abs() < 1e-6);
    }
}
