//! Design optimization (`sim.optimize`): search one to four user parameters within their bounds
//! for the design that best meets an objective (least mass, displacement or stress, or the highest
//! first natural frequency) while respecting optional limits (safety factor, displacement,
//! stress, frequency).
//!
//! Like the parametric sweep ([`crate::sweep`]), every design is rebuilt and solved in a scratch
//! copy of the design ([`Session::scratch`]): the open design, its parameters, its undo history
//! and its saved state are never touched. The caller applies the winning values explicitly (the
//! panel's Apply Optimal button runs undoable `parameters.change` commands).
//!
//! The search is deterministic and derivative-free, in box coordinates normalised to `[0, 1]`
//! per variable:
//! - one variable: a golden-section search over the whole range, which closes in on the best
//!   design (often the edge of a constraint) in about ten evaluations, then checks the range end
//!   it narrowed towards;
//! - two to four variables: a Hooke–Jeeves pattern search from the starting design, probing
//!   `±step` along each axis, accelerating along improving directions and halving the step
//!   (`0.25 → 0.125 → … `) until it falls below [`MIN_STEP`] or the evaluation budget runs out.
//!
//! Designs are ranked lexicographically: a feasible design (every limit met) always beats an
//! infeasible one; feasible designs rank by objective, infeasible ones by their relative
//! constraint violation. [`optimize_from_json`] runs the same search from a document's JSON, so
//! the panel can run it off the window thread.

use fx_fea_types::{
    DEFAULT_OPTIMIZE_EVALS, FeaStudy, MAX_OPTIMIZE_EVALS, MAX_OPTIMIZE_VARS, OptimizeConstraints, OptimizeObjective, OptimizePoint, OptimizeReport,
    OptimizeVariable, SafetyStatus, SweepPoint, WireAnalysisType,
};
use serde_json::{Value, json};
use solidcraft_doc::Document;
use solidcraft_engine::params::bad;
use solidcraft_engine::{Result, Session};

use crate::schema::{SimOptimizeParams, SimOptimizeResult};
use crate::sweep::{
    DISPLACEMENT_REVIEW_WARNING, FREQUENCY_REVIEW_WARNING, SHELL_MASS_WARNING_PREFIX, SweepParameter, push_unique_warning, rebuild_errors,
    record_metrics, shell_mass_mismatch_rel, solve_for_metrics, sweep_expression, tidy, user_parameter_values,
};
use crate::worker::{CancelHandle, SolveFailure};
use crate::{solve_error, try_load_studies, validate_path_text, validate_study};

/// The optimize command's id.
pub(crate) const OPTIMIZE_CMD: &str = "sim.optimize";
/// Largest magnitude a variable bound may have.
const MAX_BOUND_MAGNITUDE: f64 = 1e9;
/// Largest value a constraint limit may name.
const MAX_LIMIT: f64 = 1e15;
/// Fewest evaluations an optimization may be given.
pub const MIN_OPTIMIZE_EVALS: usize = 2;
/// First pattern-search step, as a share of each variable's range.
pub const INITIAL_STEP: f64 = 0.25;
/// The search has converged once its step (or golden-section bracket) is narrower than this
/// share of each variable's range.
pub const MIN_STEP: f64 = 0.02;
/// Violation a design that could not be rebuilt or solved carries (finite, so reports serialise).
pub const FAILED_PENALTY: f64 = 1e6;
/// Violation added when the study gave no value for the objective or a constrained metric.
const MISSING_METRIC_PENALTY: f64 = 1.0;
/// `1 / φ`, the golden-section ratio.
const INV_PHI: f64 = 0.618_033_988_749_894_9;
/// Grid normalised coordinates are compared on, so a repeated design is not solved twice.
const KEY_SCALE: f64 = 1e9;

/// How one evaluated design ranks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Merit {
    /// Every limit holds and the objective is known.
    pub feasible: bool,
    /// Relative constraint violation (`0` when feasible).
    pub violation: f64,
    /// The objective metric, if known.
    pub objective: Option<f64>,
    /// Every limit held only under provisional assumptions or on a single mesh.
    pub provisional: bool,
}

impl Merit {
    /// The merit of a scored point.
    #[must_use]
    pub fn of(point: &OptimizePoint) -> Self {
        Self { feasible: point.feasible, violation: point.penalty, objective: point.objective_value, provisional: point.provisional_feasibility }
    }

    /// Whether this evaluation rebuilt and solved with a usable finite objective metric (not a
    /// failed rebuild/solve or missing objective).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.objective.is_some_and(f64::is_finite) && self.violation < FAILED_PENALTY
    }
}

/// `true` when `a` ranks strictly better than `b`: feasible beats infeasible; among feasible
/// designs with valid objectives, verified passes beat provisional passes, then the better
/// objective wins (lower, or higher when `maximize`); among infeasible ones the smaller
/// violation wins, then the better objective.
#[must_use]
pub fn ranks_better(a: &Merit, b: &Merit, maximize: bool) -> bool {
    let a_obj = a.objective.filter(|v| v.is_finite());
    let b_obj = b.objective.filter(|v| v.is_finite());
    let objective_better = || match (a_obj, b_obj) {
        (Some(x), Some(y)) => {
            if maximize {
                x > y
            } else {
                x < y
            }
        }
        (Some(_), None) => true,
        _ => false,
    };
    match (a.feasible, b.feasible) {
        (true, false) => true,
        (false, true) => false,
        (true, true) => match (a_obj.is_some(), b_obj.is_some()) {
            (true, false) => true,
            (false, true) | (false, false) => false,
            (true, true) => match (a.provisional, b.provisional) {
                (false, true) => true,
                (true, false) => false,
                _ => objective_better(),
            },
        },
        (false, false) => a.violation < b.violation || (!(a.violation > b.violation) && objective_better()),
    }
}

/// The relative violation of `constraints` by `point`'s metrics (`0` when every limit holds). A
/// limit whose metric is absent, non-finite or outside its physical domain counts as violated by
/// [`MISSING_METRIC_PENALTY`].
#[must_use]
pub fn constraint_violation(point: &OptimizePoint, constraints: &OptimizeConstraints) -> f64 {
    let below_positive = |target: f64, value: Option<f64>| match value.filter(|v| v.is_finite() && *v > 0.0) {
        Some(v) => ((target - v) / target.max(1e-6)).max(0.0),
        None => MISSING_METRIC_PENALTY,
    };
    let above_non_negative = |limit: f64, floor: f64, value: Option<f64>| match value.filter(|v| v.is_finite() && *v >= 0.0) {
        Some(v) => ((v - limit) / limit.max(floor)).max(0.0),
        None => MISSING_METRIC_PENALTY,
    };
    let mut v = 0.0;
    if let Some(target) = constraints.min_safety_factor {
        v += below_positive(target, point.min_safety_factor);
    }
    if let Some(limit) = constraints.max_displacement_m {
        v += above_non_negative(limit, 1e-12, point.max_displacement_m);
    }
    if let Some(limit) = constraints.max_von_mises_pa {
        v += above_non_negative(limit, 1e-6, point.max_von_mises_pa);
    }
    if let Some(target) = constraints.min_first_freq_hz {
        v += below_positive(target, point.first_freq_hz);
    }
    v
}

/// Validated objective metric for `point`, failing closed (`None`) when absent, non-finite or
/// outside the metric's physical domain (mass and first frequency must be positive; displacement
/// and von Mises stress must be non-negative).
fn valid_objective_metric(objective: OptimizeObjective, point: &OptimizePoint) -> Option<f64> {
    let v = objective.metric(point)?;
    match objective {
        OptimizeObjective::MinimizeMass | OptimizeObjective::MaximizeFirstFrequency => (v > 0.0).then_some(v),
        OptimizeObjective::MinimizeDisplacement | OptimizeObjective::MinimizeStress => (v >= 0.0).then_some(v),
    }
}

/// The search relies on peak stress only when it optimizes or limits stress or safety factor.
#[must_use]
pub fn uses_strength(objective: OptimizeObjective, constraints: &OptimizeConstraints) -> bool {
    objective == OptimizeObjective::MinimizeStress || constraints.max_von_mises_pa.is_some() || constraints.min_safety_factor.is_some()
}

fn uses_displacement(objective: OptimizeObjective, constraints: &OptimizeConstraints) -> bool {
    objective == OptimizeObjective::MinimizeDisplacement || constraints.max_displacement_m.is_some()
}

fn uses_frequency(objective: OptimizeObjective, constraints: &OptimizeConstraints) -> bool {
    objective == OptimizeObjective::MaximizeFirstFrequency || constraints.min_first_freq_hz.is_some()
}

/// Fill `point`'s objective, violation and feasibility from its metrics.
pub fn score_point(point: &mut OptimizePoint, objective: OptimizeObjective, constraints: &OptimizeConstraints) {
    if point.error.is_some() {
        point.objective_value = None;
        point.penalty = FAILED_PENALTY;
        point.feasible = false;
        point.provisional_feasibility = false;
        return;
    }
    point.objective_value = valid_objective_metric(objective, point);
    let mut violation = constraint_violation(point, constraints);
    if point.objective_value.is_none() {
        violation += MISSING_METRIC_PENALTY;
    }
    if uses_displacement(objective, constraints) && point.displacement_requires_review != Some(false) {
        // A numerical pass can guide the search but cannot qualify a design. A measured
        // violation still counts in full, and a failed solve never reaches this branch.
        point.provisional_feasibility = true;
        push_unique_warning(&mut point.warnings, DISPLACEMENT_REVIEW_WARNING.into());
    }
    if uses_frequency(objective, constraints) && point.frequency_requires_review != Some(false) {
        point.provisional_feasibility = true;
        push_unique_warning(&mut point.warnings, FREQUENCY_REVIEW_WARNING.into());
    }
    if uses_strength(objective, constraints) {
        match &point.safety_assessment {
            Some(assessment) if assessment.status == SafetyStatus::Converged => {}
            Some(assessment) => {
                push_unique_warning(&mut point.warnings, assessment.reason.clone());
                // A complete single-mesh estimate can guide the search, but cannot qualify a winner.
                if assessment.status == SafetyStatus::Diagnostic && point.min_safety_factor.is_some_and(|sf| sf.is_finite() && sf > 0.0) {
                    point.provisional_feasibility = true;
                } else {
                    violation = violation.max(MISSING_METRIC_PENALTY);
                }
            }
            // Older points without an assessment can only be used for screening.
            None => point.provisional_feasibility = true,
        }
    }
    point.penalty = violation;
    point.feasible = violation <= 0.0;
    point.provisional_feasibility &= point.feasible;
}

/// Index of the best valid design in `points` (one that rebuilt and solved with a finite
/// objective), if any.
#[must_use]
pub fn best_index(points: &[OptimizePoint], maximize: bool) -> Option<usize> {
    let mut best: Option<(usize, Merit)> = None;
    for (i, p) in points.iter().enumerate() {
        if p.error.is_some() {
            continue;
        }
        let m = Merit::of(p);
        if !m.is_valid() {
            continue;
        }
        if best.as_ref().is_none_or(|(_, b)| ranks_better(&m, b, maximize)) {
            best = Some((i, m));
        }
    }
    best.map(|(i, _)| i)
}

/// The winning design of `report` when it qualifies as a verified, feasible optimum: no error,
/// every limit met (`feasible`), a finite objective value, and not provisional (neither fallback
/// material, inferred faces, unsettled airflow, nor a decoupled fixed-thickness shell).
/// Recheck the selected metrics and limits. An older report can lack displacement or frequency
/// qualification or retain a feasible flag scored against a different limit.
#[must_use]
pub fn qualified_winner(report: &OptimizeReport) -> Option<&OptimizePoint> {
    if report.provisional_feasibility {
        return None;
    }
    let best = report.best()?;
    if uses_strength(report.objective, &report.constraints) && best.safety_assessment.as_ref()?.status != SafetyStatus::Converged {
        return None;
    }
    if uses_displacement(report.objective, &report.constraints) && best.displacement_requires_review != Some(false) {
        return None;
    }
    if uses_frequency(report.objective, &report.constraints) && best.frequency_requires_review != Some(false) {
        return None;
    }
    let objective = valid_objective_metric(report.objective, best)?;
    (best.error.is_none()
        && best.feasible
        && !best.provisional_feasibility
        && best.objective_value == Some(objective)
        && check_constraints(&report.constraints).is_ok()
        && constraint_violation(best, &report.constraints) == 0.0)
        .then_some(best)
}

/// Why a search step stopped mid-run.
enum Halt {
    /// The evaluation budget is spent.
    Budget,
    /// The evaluation failed for good (cancelled).
    Abort(SolveFailure),
}

/// Why a derivative-free optimization search terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchOutcome {
    /// The search bracketed and narrowed around valid evaluations below [`MIN_STEP`].
    Converged,
    /// The evaluation budget ran out before the step or bracket fell below [`MIN_STEP`].
    BudgetExhausted,
    /// No evaluation (including the starting design) produced usable metrics.
    NoValidDesigns,
    /// Only the starting design was valid; every trial design beyond the start failed.
    NoValidTrials,
    /// The search interval collapsed without bracketing the best known valid design.
    CollapsedWithoutBracket,
}

impl SearchOutcome {
    fn converged(self) -> bool {
        self == Self::Converged
    }

    fn termination_reason(self) -> String {
        match self {
            Self::Converged => "converged: search interval narrowed within step tolerance".to_owned(),
            Self::BudgetExhausted => "evaluation budget exhausted before convergence".to_owned(),
            Self::NoValidDesigns => "no valid designs could be evaluated within the variable bounds".to_owned(),
            Self::NoValidTrials => "no valid trial designs beyond the starting design could be evaluated".to_owned(),
            Self::CollapsedWithoutBracket => "search interval collapsed without bracketing the best valid design".to_owned(),
        }
    }
}

/// The search's view of the designs: memoised, budgeted evaluation in normalised coordinates.
struct Probe<'a> {
    evaluate: &'a mut dyn FnMut(&[f64]) -> std::result::Result<Merit, SolveFailure>,
    memo: Vec<(Vec<i64>, Merit)>,
    budget: usize,
    used: usize,
    /// Total distinct evaluations that produced usable metrics (including the start).
    valid_total: usize,
    /// Distinct non-start evaluations that produced usable metrics.
    valid_trials: usize,
    maximize: bool,
}

impl Probe<'_> {
    /// The merit of the design at `u` (clamped to the box), evaluating it only the first time.
    fn at(&mut self, u: &[f64]) -> std::result::Result<Merit, Halt> {
        let u: Vec<f64> = u.iter().map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 }).collect();
        // Rounded to a fine grid: the cast saturates and is exact for values in [0, 1e9].
        let key: Vec<i64> = u.iter().map(|v| (v * KEY_SCALE).round() as i64).collect();
        if let Some((_, m)) = self.memo.iter().find(|(k, _)| *k == key) {
            return Ok(*m);
        }
        if self.used >= self.budget {
            return Err(Halt::Budget);
        }
        let is_trial = self.used > 0;
        self.used += 1;
        let m = (self.evaluate)(&u).map_err(Halt::Abort)?;
        if m.is_valid() {
            self.valid_total += 1;
            if is_trial {
                self.valid_trials += 1;
            }
        }
        self.memo.push((key, m));
        Ok(m)
    }

    fn better(&self, a: &Merit, b: &Merit) -> bool {
        ranks_better(a, b, self.maximize)
    }
}

/// Run the search over `dims` normalised variables from `start`, evaluating at most `budget`
/// designs. `Ok(true)` when it converged (its step fell below [`MIN_STEP`] with valid trial
/// evaluations) before the budget ran out; `Err` only when an evaluation aborted (cancelled).
///
/// # Errors
/// The first aborting evaluation's failure.
pub fn search(
    start: &[f64],
    budget: usize,
    maximize: bool,
    evaluate: &mut dyn FnMut(&[f64]) -> std::result::Result<Merit, SolveFailure>,
) -> std::result::Result<bool, SolveFailure> {
    search_with_outcome(start, budget, maximize, evaluate).map(SearchOutcome::converged)
}

fn search_with_outcome(
    start: &[f64],
    budget: usize,
    maximize: bool,
    evaluate: &mut dyn FnMut(&[f64]) -> std::result::Result<Merit, SolveFailure>,
) -> std::result::Result<SearchOutcome, SolveFailure> {
    let mut probe = Probe { evaluate, memo: Vec::new(), budget, used: 0, valid_total: 0, valid_trials: 0, maximize };
    let outcome = if start.len() == 1 { golden_section(&mut probe, start) } else { pattern_search(&mut probe, start) };
    match outcome {
        Ok(stop) => Ok(stop),
        Err(Halt::Budget) => {
            if probe.valid_total == 0 {
                Ok(SearchOutcome::NoValidDesigns)
            } else if probe.valid_trials == 0 {
                Ok(SearchOutcome::NoValidTrials)
            } else {
                Ok(SearchOutcome::BudgetExhausted)
            }
        }
        Err(Halt::Abort(fail)) => Err(fail),
    }
}

/// Recovery scan coordinates probed in breadth-first order when the starting point and both
/// initial golden-section probes all fail.
const RECOVERY_SCAN_POINTS: &[f64] = &[0.5, 0.25, 0.75, 0.125, 0.875, 0.0, 1.0, 0.0625, 0.9375, 0.1875, 0.3125, 0.4375, 0.5625, 0.6875, 0.8125];

/// One variable: evaluate the start, then golden-section search `[0, 1]` down to [`MIN_STEP`],
/// keeping the best known valid design inside the bracket whenever interior probes tie on
/// failure, then try any range end the bracket never left (the optimum may sit on a bound).
fn golden_section(p: &mut Probe<'_>, start: &[f64]) -> std::result::Result<SearchOutcome, Halt> {
    let maximize = p.maximize;
    let observe = |x: f64, f: Merit, best_valid: &mut Option<(f64, Merit)>| {
        if f.is_valid() && best_valid.as_ref().is_none_or(|(_, fb)| ranks_better(&f, fb, maximize)) {
            *best_valid = Some((x, f));
        }
    };

    let x0 = start.first().copied().filter(|v| v.is_finite()).map_or(0.5, |v| v.clamp(0.0, 1.0));
    let f0 = p.at(&[x0])?;
    let mut best_valid: Option<(f64, Merit)> = None;
    observe(x0, f0, &mut best_valid);

    let (mut a, mut b) = (0.0_f64, 1.0_f64);
    let (mut left_moved, mut right_moved) = (false, false);
    let mut c = b - INV_PHI * (b - a);
    let mut d = a + INV_PHI * (b - a);
    let mut fc = p.at(&[c])?;
    observe(c, fc, &mut best_valid);
    let mut fd = p.at(&[d])?;
    observe(d, fd, &mut best_valid);

    // If start and both initial probes all failed, run a bounded breadth-first scan across [0, 1]
    // to locate any valid region before deciding the box has no usable designs.
    if best_valid.is_none() {
        let mut failed_xs = vec![x0, c, d];
        for &cand in RECOVERY_SCAN_POINTS {
            let f_cand = p.at(&[cand])?;
            if f_cand.is_valid() {
                observe(cand, f_cand, &mut best_valid);
                a = failed_xs.iter().copied().filter(|&fx| fx < cand).fold(0.0_f64, f64::max);
                b = failed_xs.iter().copied().filter(|&fx| fx > cand).fold(1.0_f64, f64::min);
                left_moved = a > 0.0;
                right_moved = b < 1.0;
                if b - a > MIN_STEP {
                    c = b - INV_PHI * (b - a);
                    d = a + INV_PHI * (b - a);
                    fc = p.at(&[c])?;
                    observe(c, fc, &mut best_valid);
                    fd = p.at(&[d])?;
                    observe(d, fd, &mut best_valid);
                }
                break;
            }
            failed_xs.push(cand);
        }
        if best_valid.is_none() {
            return Ok(SearchOutcome::NoValidDesigns);
        }
    }

    while b - a > MIN_STEP {
        if !fc.is_valid() && !fd.is_valid() {
            // Tie of failures: use the best known valid sample to pick the sub-interval containing
            // it instead of blindly discarding the valid half.
            let Some((xb, _)) = best_valid.filter(|(xb, _)| *xb >= a - 1e-12 && *xb <= b + 1e-12) else {
                return Ok(if p.valid_total == 0 { SearchOutcome::NoValidDesigns } else { SearchOutcome::CollapsedWithoutBracket });
            };
            if xb > d {
                a = d;
                left_moved = true;
            } else if xb < c {
                b = c;
                right_moved = true;
            } else {
                a = c;
                b = d;
                left_moved = true;
                right_moved = true;
            }
            if b - a <= MIN_STEP {
                break;
            }
            c = b - INV_PHI * (b - a);
            d = a + INV_PHI * (b - a);
            fc = p.at(&[c])?;
            observe(c, fc, &mut best_valid);
            fd = p.at(&[d])?;
            observe(d, fd, &mut best_valid);
            continue;
        }

        let mut go_right = p.better(&fd, &fc);
        // Never discard a strictly superior valid sample already inside [a, b].
        if let Some((xb, fb)) = best_valid
            && xb >= a - 1e-12
            && xb <= b + 1e-12
            && p.better(&fb, &fc)
            && p.better(&fb, &fd)
        {
            if xb > d {
                go_right = true;
            } else if xb < c {
                go_right = false;
            }
        }
        if go_right {
            a = c;
            left_moved = true;
            c = d;
            fc = fd;
            d = a + INV_PHI * (b - a);
            fd = p.at(&[d])?;
            observe(d, fd, &mut best_valid);
        } else {
            b = d;
            right_moved = true;
            d = c;
            fd = fc;
            c = b - INV_PHI * (b - a);
            fc = p.at(&[c])?;
            observe(c, fc, &mut best_valid);
        }
    }
    for (moved, end) in [(left_moved, 0.0), (right_moved, 1.0)] {
        if !moved {
            match p.at(&[end]) {
                Ok(f_end) => observe(end, f_end, &mut best_valid),
                Err(Halt::Budget) => {}
                Err(abort) => return Err(abort),
            }
        }
    }
    if p.valid_total == 0 {
        return Ok(SearchOutcome::NoValidDesigns);
    }
    if p.valid_trials == 0 {
        return Ok(SearchOutcome::NoValidTrials);
    }
    if best_valid.is_none_or(|(xb, _)| xb < a - 1e-9 || xb > b + 1e-9) {
        return Ok(SearchOutcome::CollapsedWithoutBracket);
    }
    Ok(SearchOutcome::Converged)
}

/// Two to four variables: Hooke–Jeeves pattern search with step halving.
fn pattern_search(p: &mut Probe<'_>, start: &[f64]) -> std::result::Result<SearchOutcome, Halt> {
    let mut base: Vec<f64> = start.iter().map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 }).collect();
    let mut f_base = p.at(&base)?;
    let mut step = INITIAL_STEP;
    while step >= MIN_STEP {
        let (x, fx) = explore(p, &base, f_base, step)?;
        if !p.better(&fx, &f_base) {
            step *= 0.5;
            continue;
        }
        // Pattern moves: keep stepping along the improving direction while it pays.
        let (mut prev, mut cur, mut f_cur) = (base, x, fx);
        loop {
            let pattern: Vec<f64> = cur.iter().zip(&prev).map(|(c, b)| (2.0 * c - b).clamp(0.0, 1.0)).collect();
            let f_pattern = p.at(&pattern)?;
            let (next, f_next) = explore(p, &pattern, f_pattern, step)?;
            if p.better(&f_next, &f_cur) {
                prev = cur;
                cur = next;
                f_cur = f_next;
            } else {
                break;
            }
        }
        base = cur;
        f_base = f_cur;
    }
    if p.valid_total == 0 {
        return Ok(SearchOutcome::NoValidDesigns);
    }
    if p.valid_trials == 0 {
        return Ok(SearchOutcome::NoValidTrials);
    }
    Ok(SearchOutcome::Converged)
}

/// Exploratory moves around `start`: along each axis try `+step`, then `-step`, keeping the
/// first that improves.
fn explore(p: &mut Probe<'_>, start: &[f64], f_start: Merit, step: f64) -> std::result::Result<(Vec<f64>, Merit), Halt> {
    let mut x = start.to_vec();
    let mut fx = f_start;
    for axis in 0..x.len() {
        for dir in [1.0, -1.0] {
            let mut trial = x.clone();
            let Some(slot) = trial.get_mut(axis) else { continue };
            let moved = (*slot + dir * step).clamp(0.0, 1.0);
            if (moved - *slot).abs() < 1e-12 {
                continue;
            }
            *slot = moved;
            let f_trial = p.at(&trial)?;
            if p.better(&f_trial, &fx) {
                x = trial;
                fx = f_trial;
                break;
            }
        }
    }
    Ok((x, fx))
}

/// What an optimization runs: the study, the driven parameters and the search settings.
struct OptimizePlan {
    study: FeaStudy,
    parameters: Vec<SweepParameter>,
    variables: Vec<OptimizeVariable>,
    /// The starting design in normalised coordinates.
    start: Vec<f64>,
    objective: OptimizeObjective,
    constraints: OptimizeConstraints,
    budget: usize,
}

/// The analyses whose solve reports displacement, stress and safety factor.
fn reports_stress(analysis: &WireAnalysisType) -> bool {
    matches!(analysis, WireAnalysisType::Static | WireAnalysisType::ThermalStress { .. } | WireAnalysisType::NonlinearStatic { .. })
}

/// Refuse an objective or limit the study's analysis never reports.
fn check_fit(study: &FeaStudy, objective: OptimizeObjective, constraints: &OptimizeConstraints) -> std::result::Result<(), String> {
    let analysis = &study.analysis;
    if analysis.is_topology() {
        return Err("a topology optimization study cannot be parameter-optimized: optimize a Static or Modal study".into());
    }
    if analysis.is_drop_test() {
        return Err("a single drop test cannot qualify an optimized design. Use sim.sweep to inspect diagnostic impact results.".into());
    }
    let stress_wanted = uses_strength(objective, constraints) || uses_displacement(objective, constraints);
    if stress_wanted && !reports_stress(analysis) {
        return Err("displacement, stress and safety factor need a Static, Thermal Stress or Nonlinear Static study".into());
    }
    if uses_frequency(objective, constraints) && !analysis.is_modal() {
        return Err("the first natural frequency needs a Modal study".into());
    }
    Ok(())
}

/// Every limit set is a finite positive number.
fn check_constraints(constraints: &OptimizeConstraints) -> std::result::Result<(), String> {
    let limits = [
        ("min_safety_factor", constraints.min_safety_factor),
        ("max_displacement_m", constraints.max_displacement_m),
        ("max_von_mises_pa", constraints.max_von_mises_pa),
        ("min_first_freq_hz", constraints.min_first_freq_hz),
    ];
    for (field, limit) in limits {
        if let Some(v) = limit
            && (!v.is_finite() || v <= 0.0 || v > MAX_LIMIT)
        {
            return Err(format!("`constraints.{field}` must be a finite positive number of at most {MAX_LIMIT:e}"));
        }
    }
    Ok(())
}

/// The stored, valid study `study_id`, the driven user parameters and the starting design.
fn plan(
    doc: &Document,
    study_id: &str,
    variables: &[OptimizeVariable],
    objective: OptimizeObjective,
    constraints: &OptimizeConstraints,
    max_evaluations: Option<u32>,
) -> std::result::Result<OptimizePlan, String> {
    if study_id.trim().is_empty() {
        return Err("`study_id` must not be empty".into());
    }
    if variables.is_empty() || variables.len() > MAX_OPTIMIZE_VARS {
        return Err(format!("`variables` must list 1 to {MAX_OPTIMIZE_VARS} parameters"));
    }
    let budget = match max_evaluations {
        None => DEFAULT_OPTIMIZE_EVALS,
        Some(n) => {
            let n = usize::try_from(n).unwrap_or(usize::MAX);
            if !(MIN_OPTIMIZE_EVALS..=MAX_OPTIMIZE_EVALS).contains(&n) {
                return Err(format!("`max_evaluations` must be in {MIN_OPTIMIZE_EVALS}..={MAX_OPTIMIZE_EVALS}"));
            }
            n
        }
    };
    check_constraints(constraints)?;
    let study = try_load_studies(doc)?.studies.into_iter().find(|st| st.id == study_id).ok_or_else(|| format!("no study `{study_id}`"))?;
    validate_study(OPTIMIZE_CMD, &study).map_err(|e| e.to_string())?;
    check_fit(&study, objective, constraints)?;
    let available = user_parameter_values(doc);
    let mut parameters = Vec::with_capacity(variables.len());
    let mut start = Vec::with_capacity(variables.len());
    for (i, var) in variables.iter().enumerate() {
        if var.name.trim().is_empty() {
            return Err("every variable needs a parameter `name`".into());
        }
        if variables.iter().take(i).any(|other| other.name == var.name) {
            return Err(format!("parameter `{}` is listed twice", var.name));
        }
        let finite = |v: f64| v.is_finite() && v.abs() <= MAX_BOUND_MAGNITUDE;
        if !finite(var.min) || !finite(var.max) {
            return Err(format!("`{}`: `min` and `max` must be finite numbers of at most {MAX_BOUND_MAGNITUDE:e} in magnitude", var.name));
        }
        if var.min >= var.max {
            return Err(format!("`{}`: `min` must be less than `max`", var.name));
        }
        let Some((parameter, current)) = available.iter().find(|(p, _)| p.name == var.name) else {
            return Err(format!("no numeric user parameter `{}` (parameters.list with filter `user`)", var.name));
        };
        let span = var.max - var.min;
        let initial = match var.initial {
            Some(v) if !v.is_finite() || v < var.min || v > var.max => {
                return Err(format!("`{}`: `initial` must lie within [`min`, `max`]", var.name));
            }
            Some(v) => v,
            None => current.filter(|v| (var.min..=var.max).contains(v)).unwrap_or(var.min + 0.5 * span),
        };
        start.push(((initial - var.min) / span).clamp(0.0, 1.0));
        parameters.push(parameter.clone());
    }
    Ok(OptimizePlan { study, parameters, variables: variables.to_vec(), start, objective, constraints: constraints.clone(), budget })
}

/// The parameter values (each tidied, in its own unit) of normalised design `u`.
fn values_at(variables: &[OptimizeVariable], u: &[f64]) -> Vec<f64> {
    variables.iter().zip(u).map(|(var, t)| tidy((var.min + t.clamp(0.0, 1.0) * (var.max - var.min)).clamp(var.min, var.max))).collect()
}

/// One design, in a fresh scratch copy of `base`. `Ok` carries the scored point (perhaps
/// failed); `Err` stops the whole optimization (cancelled).
fn evaluate_design(
    base: &Session,
    plan: &OptimizePlan,
    iteration: u32,
    values: Vec<f64>,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    cancel: Option<&CancelHandle>,
) -> std::result::Result<OptimizePoint, SolveFailure> {
    let expressions: Vec<String> = plan.parameters.iter().zip(&values).map(|(p, v)| sweep_expression(*v, &p.unit)).collect();
    let mut point = solve_design(base, plan, iteration, values, expressions, worker_bin, cache_dir, cancel)?;
    score_point(&mut point, plan.objective, &plan.constraints);
    Ok(point)
}

/// Rebuild the design with `expressions` and solve it; metrics unscored.
fn solve_design(
    base: &Session,
    plan: &OptimizePlan,
    iteration: u32,
    values: Vec<f64>,
    expressions: Vec<String>,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    cancel: Option<&CancelHandle>,
) -> std::result::Result<OptimizePoint, SolveFailure> {
    let mut trial = base.scratch();
    let mut last_reply = Value::Null;
    for (parameter, expression) in plan.parameters.iter().zip(&expressions) {
        match trial.execute("parameters.change", &json!({"name": parameter.name, "expression": expression})) {
            Ok(reply) => last_reply = reply,
            Err(e) => return Ok(OptimizePoint::failed(iteration, values, expressions, e.to_string())),
        }
    }
    // Only the final rebuild matters: an intermediate combination may fail on its own.
    if let Some(why) = rebuild_errors(&last_reply) {
        return Ok(OptimizePoint::failed(iteration, values, expressions, why));
    }
    let doc_json = trial.doc.to_json();
    drop(trial);
    let solved = solve_for_metrics(&doc_json, &plan.study, worker_bin, cache_dir, cancel);
    match solved {
        Ok((solve_study, prepared, completed)) => {
            let mut metrics = SweepPoint::new(0.0, "");
            record_metrics(&mut metrics, &solve_study, &prepared, &completed);
            Ok(design_point(iteration, values, expressions, metrics, completed.cached))
        }
        Err(fail) if fail.is_cancelled() => Err(fail),
        Err(fail) => Ok(OptimizePoint::failed(iteration, values, expressions, fail.to_string())),
    }
}

/// Transfer measurements and their qualifications together, including on cache hits.
fn design_point(iteration: u32, values: Vec<f64>, expressions: Vec<String>, metrics: SweepPoint, cached: bool) -> OptimizePoint {
    let mut point = OptimizePoint::new(iteration, values, expressions);
    point.mass_kg = metrics.mass_kg;
    point.modeled_mass_kg = metrics.modeled_mass_kg;
    point.max_displacement_m = metrics.max_displacement_m;
    point.displacement_requires_review = metrics.displacement_requires_review;
    point.max_von_mises_pa = metrics.max_von_mises_pa;
    point.min_safety_factor = metrics.min_safety_factor;
    point.safety_assessment = metrics.safety_assessment;
    point.first_freq_hz = metrics.first_freq_hz;
    point.frequency_requires_review = metrics.frequency_requires_review;
    // A nonlinear design solved short of (or past) the requested load is infeasible.
    point.error = metrics.error;
    point.cached = cached;
    point.warnings = metrics.warnings;
    point.provisional_feasibility = metrics.provisional_feasibility;
    point
}

/// Hears each finished design: its index, the design and the best design so far.
pub type OnDesign<'a> = &'a mut dyn FnMut(usize, &OptimizePoint, Option<&OptimizePoint>);

/// Aggregate warnings onto the optimization report, prioritizing the winning candidate's warnings
/// first and retaining any distinct study-level warnings from other evaluated candidates.
fn aggregate_optimize_warnings(study: &FeaStudy, evaluations: &[OptimizePoint], best_index: Option<usize>) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut has_shell_warning = false;
    if let Some(winner) = best_index.and_then(|i| evaluations.get(i)) {
        for w in &winner.warnings {
            if w.starts_with(SHELL_MASS_WARNING_PREFIX) {
                has_shell_warning = true;
            }
            push_unique_warning(&mut warnings, w.clone());
        }
    }
    let mut max_shell_rel = 0.0_f64;
    let mut other_shell_warning = false;
    for pt in evaluations {
        if let Some(rel) = shell_mass_mismatch_rel(study, pt.mass_kg, pt.modeled_mass_kg) {
            max_shell_rel = max_shell_rel.max(rel);
        }
        for w in &pt.warnings {
            if w.starts_with(SHELL_MASS_WARNING_PREFIX) {
                other_shell_warning = true;
            } else {
                push_unique_warning(&mut warnings, w.clone());
            }
        }
    }
    if !has_shell_warning && other_shell_warning {
        push_unique_warning(
            &mut warnings,
            format!(
                "CAD solid mass (`mass_kg`) differs from fixed-thickness shell modeled mass (`modeled_mass_kg`) by up to {:.1}% of the larger mass across evaluated candidates. Varying the CAD wall thickness can leave the shell thickness unchanged.",
                max_shell_rel * 100.0
            ),
        );
    }
    warnings
}

/// Count evaluations that rebuilt and solved with usable objective metrics (excluding failed trials).
fn count_valid_evaluations(evaluations: &[OptimizePoint]) -> usize {
    evaluations.iter().filter(|p| p.error.is_none() && p.objective_value.is_some()).count()
}

/// Optimize `plan` on copies of `base`. A missing worker stops before the first design; a design
/// that fails to rebuild, mesh or solve is recorded (infeasible) and the search goes on.
fn run_plan(
    base: &Session,
    plan: OptimizePlan,
    worker_bin: Option<&str>,
    cache_dir: Option<&str>,
    cancel: Option<&CancelHandle>,
    mut on_point: Option<OnDesign<'_>>,
) -> std::result::Result<OptimizeReport, SolveFailure> {
    #[cfg(not(target_arch = "wasm32"))]
    crate::worker::require_worker_info(worker_bin)?;
    let maximize = plan.objective.maximizes();
    let mut evaluations: Vec<OptimizePoint> = Vec::with_capacity(plan.budget);
    let outcome = {
        let mut evaluate = |u: &[f64]| -> std::result::Result<Merit, SolveFailure> {
            if cancel.is_some_and(CancelHandle::is_cancelled) {
                return Err(SolveFailure::cancelled());
            }
            let index = evaluations.len();
            let iteration = u32::try_from(index).unwrap_or(u32::MAX);
            let point = evaluate_design(base, &plan, iteration, values_at(&plan.variables, u), worker_bin, cache_dir, cancel)?;
            let merit = Merit::of(&point);
            evaluations.push(point);
            if let Some(report) = on_point.as_mut() {
                let best = best_index(&evaluations, maximize).and_then(|i| evaluations.get(i));
                if let Some(latest) = evaluations.last() {
                    report(index, latest, best);
                }
            }
            Ok(merit)
        };
        search_with_outcome(&plan.start, plan.budget, maximize, &mut evaluate)?
    };
    let best = best_index(&evaluations, maximize);
    let warnings = aggregate_optimize_warnings(&plan.study, &evaluations, best);
    let provisional_feasibility = best.and_then(|i| evaluations.get(i)).is_some_and(|p| p.provisional_feasibility);
    let valid_evaluations = count_valid_evaluations(&evaluations);
    let converged = outcome.converged();
    let termination_reason = Some(outcome.termination_reason());
    Ok(OptimizeReport {
        study_id: plan.study.id,
        study_name: plan.study.name,
        units: plan.parameters.iter().map(|p| p.unit.clone()).collect(),
        variables: plan.variables,
        objective: plan.objective,
        constraints: plan.constraints,
        initial_objective: evaluations.first().and_then(|p| p.objective_value),
        best_objective: best.and_then(|i| evaluations.get(i)).and_then(|p| p.objective_value),
        best_index: best,
        converged,
        evaluations,
        warnings,
        provisional_feasibility,
        valid_evaluations,
        termination_reason,
    })
}

/// An optimization request: what to optimize and where the worker and cache are.
#[derive(Debug, Clone, Default)]
pub struct OptimizeRequest {
    pub study_id: String,
    pub variables: Vec<OptimizeVariable>,
    pub objective: OptimizeObjective,
    pub constraints: OptimizeConstraints,
    /// Most designs to evaluate (`None`: [`DEFAULT_OPTIMIZE_EVALS`]).
    pub max_evaluations: Option<u32>,
    pub worker_bin: Option<String>,
    pub cache_dir: Option<String>,
}

/// Check `request` against the open design `doc` without solving anything: the study, the
/// parameters and their bounds, the budget, the limits and whether the study reports the
/// objective (what [`optimize_from_json`] would refuse before its first design).
///
/// # Errors
/// Why the optimization would not start.
pub fn check_request(doc: &Document, request: &OptimizeRequest) -> std::result::Result<(), String> {
    plan(doc, &request.study_id, &request.variables, request.objective, &request.constraints, request.max_evaluations).map(|_| ())
}

/// Run an optimization on the design `doc_json` (a [`Document::to_json`]), safe off the window
/// thread. `on_point` hears each finished design with its index and the best design so far.
///
/// # Errors
/// An unreadable design, an unknown study or parameter, bad bounds, limits or budget, an
/// objective the study does not report, a missing worker, or cancellation. Failed designs are not
/// errors: they carry `error` and rank last.
pub fn optimize_from_json(
    doc_json: &str,
    request: &OptimizeRequest,
    cancel: Option<&CancelHandle>,
    on_point: Option<OnDesign<'_>>,
) -> std::result::Result<OptimizeReport, String> {
    let doc = Document::from_json(doc_json).map_err(|e| format!("the design could not be read: {e}"))?;
    let plan = plan(&doc, &request.study_id, &request.variables, request.objective, &request.constraints, request.max_evaluations)?;
    let base = Session::new(doc);
    run_plan(&base, plan, request.worker_bin.as_deref(), request.cache_dir.as_deref(), cancel, on_point).map_err(|f| f.to_string())
}

/// `sim.optimize`: the open design is only read.
pub(crate) fn run_optimize(s: &mut Session, p: &Value) -> Result<Value> {
    let params: SimOptimizeParams = crate::parse_params(OPTIMIZE_CMD, p)?;
    for (field, path) in [("worker_bin", &params.worker_bin), ("cache_dir", &params.cache_dir)] {
        if let Some(path) = path {
            validate_path_text(OPTIMIZE_CMD, field, path)?;
        }
    }
    let plan = plan(&s.doc, &params.study_id, &params.variables, params.objective, &params.constraints, params.max_evaluations)
        .map_err(|e| bad(OPTIMIZE_CMD, e))?;
    if !crate::jobs::resolve_wait(params.wait) {
        let (doc_json, study_id, budget) = (s.doc.to_json(), plan.study.id.clone(), plan.budget);
        let request = OptimizeRequest {
            study_id: params.study_id,
            variables: params.variables,
            objective: params.objective,
            constraints: params.constraints,
            max_evaluations: params.max_evaluations,
            worker_bin: params.worker_bin,
            cache_dir: params.cache_dir,
        };
        return crate::start_job(OPTIMIZE_CMD, &study_id, move |cancel, progress| {
            let mut on_design = |index: usize, _: &OptimizePoint, _: Option<&OptimizePoint>| crate::jobs::design_progress(progress, index, budget);
            let report = optimize_from_json(&doc_json, &request, Some(cancel), Some(&mut on_design))?;
            let reply = serde_json::to_value(SimOptimizeResult { report, param_warnings: Vec::new() }).map_err(|e| e.to_string())?;
            Ok(crate::jobs::JobDone { reply, completed: None })
        });
    }
    let report =
        run_plan(s, plan, params.worker_bin.as_deref(), params.cache_dir.as_deref(), None, None).map_err(|fail| solve_error(OPTIMIZE_CMD, &fail))?;
    crate::reply(OPTIMIZE_CMD, SimOptimizeResult { report, param_warnings: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use solidcraft_engine::schema::ParamCheck;

    const NO_WORKER: &str = "/nonexistent/fx-fea-optimize-unit/fea-worker";

    /// Score analytic metrics as a solved design would be scored.
    fn analytic(objective: OptimizeObjective, constraints: &OptimizeConstraints, fill: impl Fn(&mut OptimizePoint)) -> (OptimizePoint, Merit) {
        let mut point = OptimizePoint::new(0, Vec::new(), Vec::new());
        fill(&mut point);
        score_point(&mut point, objective, constraints);
        let merit = Merit::of(&point);
        (point, merit)
    }

    /// Run [`search`] on an analytic design function, returning every evaluated `u` and whether
    /// it converged.
    fn run_analytic(
        start: &[f64],
        budget: usize,
        objective: OptimizeObjective,
        constraints: &OptimizeConstraints,
        fill: impl Fn(&[f64], &mut OptimizePoint),
    ) -> (Vec<(Vec<f64>, OptimizePoint)>, bool) {
        let mut seen: Vec<(Vec<f64>, OptimizePoint)> = Vec::new();
        let converged = {
            let mut evaluate = |u: &[f64]| {
                let (point, merit) = analytic(objective, constraints, |p| fill(u, p));
                seen.push((u.to_vec(), point));
                Ok(merit)
            };
            search(start, budget, objective.maximizes(), &mut evaluate).unwrap()
        };
        (seen, converged)
    }

    fn best_of(seen: &[(Vec<f64>, OptimizePoint)], maximize: bool) -> &(Vec<f64>, OptimizePoint) {
        let points: Vec<OptimizePoint> = seen.iter().map(|(_, p)| p.clone()).collect();
        &seen[best_index(&points, maximize).unwrap()]
    }

    #[test]
    fn feasible_always_ranks_above_infeasible() {
        let feasible_heavy = Merit { feasible: true, violation: 0.0, objective: Some(100.0), provisional: false };
        let provisional_light = Merit { feasible: true, violation: 0.0, objective: Some(0.5), provisional: true };
        let infeasible_light = Merit { feasible: false, violation: 0.01, objective: Some(0.1), provisional: false };
        let infeasible_worse = Merit { feasible: false, violation: 0.5, objective: Some(0.01), provisional: false };
        let feasible_light = Merit { feasible: true, violation: 0.0, objective: Some(1.0), provisional: false };
        assert!(ranks_better(&feasible_heavy, &provisional_light, false), "verified feasible beats lighter provisional feasible");
        assert!(!ranks_better(&provisional_light, &feasible_heavy, false));
        assert!(ranks_better(&provisional_light, &infeasible_light, false), "provisional feasible still beats infeasible");
        assert!(ranks_better(&feasible_heavy, &infeasible_light, false));
        assert!(!ranks_better(&infeasible_light, &feasible_heavy, false));
        assert!(ranks_better(&feasible_light, &feasible_heavy, false));
        assert!(ranks_better(&feasible_heavy, &feasible_light, true), "maximizing prefers the larger objective");
        assert!(ranks_better(&infeasible_light, &infeasible_worse, false), "less violation wins among infeasible designs");
        assert!(!ranks_better(&feasible_light, &feasible_light, false), "ranking is strict");
        let tie_a = Merit { feasible: false, violation: 0.2, objective: Some(1.0), provisional: false };
        let tie_b = Merit { feasible: false, violation: 0.2, objective: Some(2.0), provisional: false };
        assert!(ranks_better(&tie_a, &tie_b, false));
        let unknown = Merit { feasible: true, violation: 0.0, objective: None, provisional: false };
        assert!(ranks_better(&feasible_heavy, &unknown, false) && !ranks_better(&unknown, &feasible_heavy, false));
        assert!(ranks_better(&provisional_light, &unknown, false) && !ranks_better(&unknown, &provisional_light, false));
    }

    #[test]
    fn violations_follow_the_relative_formulae() {
        let constraints = OptimizeConstraints {
            min_safety_factor: Some(2.0),
            max_displacement_m: Some(1e-4),
            max_von_mises_pa: Some(1e8),
            min_first_freq_hz: None,
        };
        let (p, m) = analytic(OptimizeObjective::MinimizeMass, &constraints, |p| {
            p.mass_kg = Some(1.0);
            p.min_safety_factor = Some(1.5);
            p.max_displacement_m = Some(2e-4);
            p.max_von_mises_pa = Some(5e7);
        });
        assert!((p.penalty - (0.25 + 1.0)).abs() < 1e-12, "{}", p.penalty);
        assert!(!m.feasible && p.objective_value == Some(1.0));
        let (p, m) = analytic(OptimizeObjective::MinimizeMass, &constraints, |p| {
            p.mass_kg = Some(1.0);
            p.min_safety_factor = Some(2.5);
            p.max_displacement_m = Some(5e-5);
            p.max_von_mises_pa = Some(9e7);
        });
        assert!(m.feasible && p.penalty == 0.0);
        // A missing safety factor (no yield strength) counts as a full violation.
        let (p, _) = analytic(OptimizeObjective::MinimizeMass, &OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() }, |p| {
            p.mass_kg = Some(1.0);
        });
        assert!((p.penalty - 1.0).abs() < 1e-12 && !p.feasible);
        let freq = OptimizeConstraints { min_first_freq_hz: Some(100.0), ..Default::default() };
        let (p, _) = analytic(OptimizeObjective::MaximizeFirstFrequency, &freq, |p| p.first_freq_hz = Some(80.0));
        assert!((p.penalty - 0.2).abs() < 1e-12 && p.objective_value == Some(80.0));
        // A missing fundamental frequency (e.g. not available unfiltered) is always infeasible.
        let (p, _) = analytic(OptimizeObjective::MinimizeMass, &freq, |p| p.mass_kg = Some(1.0));
        assert!(!p.feasible && (p.penalty - 1.0).abs() < 1e-12);
        let (p, _) = analytic(OptimizeObjective::MaximizeFirstFrequency, &OptimizeConstraints::default(), |p| p.mass_kg = Some(1.0));
        assert!(!p.feasible && (p.penalty - 1.0).abs() < 1e-12 && p.objective_value.is_none());
        // A missing objective is infeasible; invalid/non-physical metrics fail closed too.
        let (p, _) = analytic(OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), |_| {});
        assert!(!p.feasible && (p.penalty - 1.0).abs() < 1e-12);
        let (p, _) = analytic(OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), |p| p.mass_kg = Some(0.0));
        assert!(!p.feasible && p.objective_value.is_none() && (p.penalty - 1.0).abs() < 1e-12);
        let (p, _) = analytic(OptimizeObjective::MaximizeFirstFrequency, &OptimizeConstraints::default(), |p| p.first_freq_hz = Some(0.0));
        assert!(!p.feasible && p.objective_value.is_none() && (p.penalty - 1.0).abs() < 1e-12);
        let (p, _) = analytic(
            OptimizeObjective::MinimizeMass,
            &OptimizeConstraints { max_displacement_m: Some(1e-3), max_von_mises_pa: Some(1e8), ..Default::default() },
            |p| {
                p.mass_kg = Some(1.0);
                p.max_displacement_m = Some(-1e-6);
                p.max_von_mises_pa = Some(-10.0);
            },
        );
        assert!(!p.feasible && (p.penalty - 2.0).abs() < 1e-12);
        let (p, _) = analytic(
            OptimizeObjective::MinimizeMass,
            &OptimizeConstraints { min_safety_factor: Some(2.0), min_first_freq_hz: Some(100.0), ..Default::default() },
            |p| {
                p.mass_kg = Some(1.0);
                p.min_safety_factor = Some(0.0);
                p.first_freq_hz = Some(-50.0);
            },
        );
        assert!(!p.feasible && (p.penalty - 2.0).abs() < 1e-12);
        let (p, _) = analytic(OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), |p| {
            p.mass_kg = Some(1.0);
            p.error = Some("rebuild failed".into());
        });
        assert!(!p.feasible && p.penalty == FAILED_PENALTY && p.objective_value.is_none());
    }

    #[test]
    fn single_mesh_strength_is_for_screening_only_and_yield_does_not_gate_mass_or_displacement() {
        let sf_limit = OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() };
        let stress_limit = OptimizeConstraints { max_von_mises_pa: Some(1e8), ..Default::default() };
        let none = OptimizeConstraints::default();
        let candidate = |status, objective, limits: &OptimizeConstraints| {
            analytic(objective, limits, |p| {
                p.mass_kg = Some(0.08);
                p.max_displacement_m = Some(1e-4);
                p.displacement_requires_review = Some(false);
                p.max_von_mises_pa = Some(3e7);
                p.min_safety_factor = (status == SafetyStatus::Diagnostic).then_some(8.3);
                p.safety_assessment =
                    Some(fx_fea_types::SafetyAssessment { status, reason: "Test assessment".into(), diagnostic_safety_factor: p.min_safety_factor });
            })
            .0
        };
        for (objective, limits) in [
            (OptimizeObjective::MinimizeMass, &sf_limit),
            (OptimizeObjective::MinimizeMass, &stress_limit),
            (OptimizeObjective::MinimizeStress, &none),
        ] {
            let estimate = candidate(SafetyStatus::Diagnostic, objective, limits);
            assert!(estimate.feasible && estimate.provisional_feasibility);
            assert!(estimate.warnings.iter().any(|w| w == "Test assessment"));
            for status in [SafetyStatus::Unavailable, SafetyStatus::NoContact, SafetyStatus::Singular, SafetyStatus::Unresolved] {
                let rejected = candidate(status, objective, limits);
                assert!(!rejected.feasible && rejected.penalty >= MISSING_METRIC_PENALTY, "{rejected:?}");
            }
        }
        for objective in [OptimizeObjective::MinimizeMass, OptimizeObjective::MinimizeDisplacement] {
            let valid = candidate(SafetyStatus::Unavailable, objective, &none);
            assert!(valid.feasible && !valid.provisional_feasibility);
        }
    }

    fn shell_report(metrics: SweepPoint, objective: OptimizeObjective, constraints: OptimizeConstraints) -> OptimizeReport {
        let mut best = design_point(0, vec![2.0], vec!["2 mm".into()], metrics, true);
        score_point(&mut best, objective, &constraints);
        OptimizeReport {
            study_id: "shell".into(),
            study_name: "Shell".into(),
            variables: vec![OptimizeVariable { name: "width".into(), min: 1., max: 3., initial: None }],
            units: vec!["mm".into()],
            objective,
            constraints,
            best_index: Some(0),
            converged: true,
            initial_objective: best.objective_value,
            best_objective: best.objective_value,
            warnings: Vec::new(),
            provisional_feasibility: best.provisional_feasibility,
            evaluations: vec![best],
            valid_evaluations: 1,
            termination_reason: None,
        }
    }

    #[test]
    fn frequency_review_blocks_apply_for_objectives_and_limits_even_on_stale_reports() {
        let report = |objective, limit, hz, review| {
            let mut metrics = SweepPoint::new(2.0, "2 mm");
            metrics.mass_kg = Some(0.0157);
            metrics.modeled_mass_kg = metrics.mass_kg;
            metrics.first_freq_hz = Some(hz);
            metrics.frequency_requires_review = review;
            shell_report(metrics, objective, OptimizeConstraints { min_first_freq_hz: limit, ..Default::default() })
        };
        let mass = OptimizeObjective::MinimizeMass;
        for (objective, limit) in [(mass, Some(150.0)), (OptimizeObjective::MaximizeFirstFrequency, None)] {
            let mut clean = report(objective, limit, 164.0, Some(false));
            assert!(qualified_winner(&clean).is_some());
            for review in [Some(true), None] {
                let mut screened = report(objective, limit, 170.0, review);
                let best = screened.best().unwrap();
                assert_eq!(best.frequency_requires_review, review);
                assert_eq!(best.first_freq_hz, Some(170.0));
                assert!(best.cached && best.feasible && best.provisional_feasibility);
                assert!(best.warnings.iter().any(|w| w == FREQUENCY_REVIEW_WARNING));
                let pair = [best.clone(), clean.best().unwrap().clone()];
                assert_eq!(best_index(&pair, objective.maximizes()), Some(1));
                assert!(qualified_winner(&screened).is_none());
                screened.provisional_feasibility = false;
                screened.evaluations[0].provisional_feasibility = false;
                assert!(qualified_winner(&screened).is_none());
                assert!(qualified_winner(&report(mass, None, 170.0, review)).is_some());
            }
            clean.evaluations[0].first_freq_hz = None;
            assert!(qualified_winner(&clean).is_none());
        }
        let failed = report(mass, Some(150.0), 140.0, Some(true));
        let missed = failed.best().unwrap();
        assert!(!missed.feasible && !missed.provisional_feasibility && missed.penalty > 0.0);
        assert!(qualified_winner(&failed).is_none());
    }

    #[test]
    fn displacement_review_blocks_apply_for_objectives_and_limits_even_on_stale_reports() {
        let report = |objective, limit, displacement, review| {
            let constraints = OptimizeConstraints { max_displacement_m: limit, ..Default::default() };
            let mut metrics = SweepPoint::new(2.0, "2 mm");
            metrics.mass_kg = Some(0.0157);
            metrics.modeled_mass_kg = metrics.mass_kg;
            metrics.max_displacement_m = Some(displacement);
            metrics.displacement_requires_review = review;
            shell_report(metrics, objective, constraints)
        };
        // A linear shell reading of 50 µm appears to pass 75 µm. Its large-movement
        // warning matters even when the modeled mass matches the CAD mass exactly.
        let mass = OptimizeObjective::MinimizeMass;
        for (objective, limit) in [(mass, Some(75e-6)), (OptimizeObjective::MinimizeDisplacement, None)] {
            let mut verified = report(objective, limit, 50e-6, Some(false));
            assert!(qualified_winner(&verified).is_some());
            for review in [Some(true), None] {
                let mut screened = report(objective, limit, 50e-6, review);
                let best = screened.best().unwrap();
                assert!(best.cached && best.feasible && best.provisional_feasibility);
                assert_eq!(best.max_displacement_m, Some(50e-6));
                assert!(best.warnings.iter().any(|w| w == DISPLACEMENT_REVIEW_WARNING));
                assert!(qualified_winner(&screened).is_none());
                screened.provisional_feasibility = false;
                screened.evaluations[0].provisional_feasibility = false;
                assert!(qualified_winner(&screened).is_none(), "stale feasibility flags must not qualify a point");
            }
            verified.evaluations[0].max_displacement_m = None;
            assert!(qualified_winner(&verified).is_none(), "the saved objective cannot substitute for a missing measurement");
        }
        let mut stale = report(mass, Some(75e-6), 50e-6, Some(false));
        stale.constraints.max_displacement_m = Some(40e-6);
        assert!(qualified_winner(&stale).is_none());
        let failed = report(mass, Some(75e-6), 96.69e-6, Some(true));
        let missed = failed.best().unwrap();
        assert!(!missed.feasible && !missed.provisional_feasibility && missed.penalty > 0.0);
        assert!(qualified_winner(&failed).is_none());
        assert!(qualified_winner(&report(mass, None, 50e-6, Some(true))).is_some(), "mass alone is independent of deflection");
    }

    #[test]
    fn one_variable_golden_section_finds_the_constraint_edge_quickly() {
        // A plate whose mass grows with thickness t and whose safety factor is 4 t: the lightest
        // design with SF >= 2 is t = 0.5 (normalised).
        let constraints = OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() };
        let (seen, converged) = run_analytic(&[0.9], 24, OptimizeObjective::MinimizeMass, &constraints, |u, p| {
            p.mass_kg = Some(1.0 + 3.0 * u[0]);
            p.min_safety_factor = Some(4.0 * u[0]);
        });
        assert!(converged);
        assert!((8..=13).contains(&seen.len()), "{} evaluations", seen.len());
        let (u, best) = best_of(&seen, false);
        assert!(best.feasible && (u[0] - 0.5).abs() < 0.03, "best at {u:?}");
        assert!((seen[0].0[0] - 0.9).abs() < 1e-12, "the start is evaluated first");

        // Unconstrained least mass sits on the lower bound: the end check finds it exactly.
        let (seen, converged) = run_analytic(&[0.5], 24, OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), |u, p| {
            p.mass_kg = Some(1.0 + u[0]);
        });
        assert!(converged);
        assert_eq!(best_of(&seen, false).0, vec![0.0]);

        // Highest frequency at the upper bound.
        let (seen, _) = run_analytic(&[0.5], 24, OptimizeObjective::MaximizeFirstFrequency, &OptimizeConstraints::default(), |u, p| {
            p.first_freq_hz = Some(100.0 + 50.0 * u[0]);
        });
        assert_eq!(best_of(&seen, true).0, vec![1.0]);
    }

    #[test]
    fn pattern_search_converges_on_smooth_and_constrained_problems() {
        // A bowl centred at (0.3, 0.7).
        let (seen, converged) = run_analytic(&[0.5, 0.5], 60, OptimizeObjective::MinimizeStress, &OptimizeConstraints::default(), |u, p| {
            let (a, b) = (u[0] - 0.3, u[1] - 0.7);
            p.max_von_mises_pa = Some(1e6 * (1.0 + a * a + 2.0 * b * b));
        });
        assert!(converged, "{} evaluations", seen.len());
        let (u, _) = best_of(&seen, false);
        assert!((u[0] - 0.3).abs() < 0.04 && (u[1] - 0.7).abs() < 0.04, "best at {u:?}");

        // Least mass of a 2-variable section (mass a + b) with SF = 2 (a + b): best on a + b = 1.
        let constraints = OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() };
        let (seen, _) = run_analytic(&[0.9, 0.9], 60, OptimizeObjective::MinimizeMass, &constraints, |u, p| {
            p.mass_kg = Some(u[0] + u[1]);
            p.min_safety_factor = Some(2.0 * (u[0] + u[1]));
        });
        let (u, best) = best_of(&seen, false);
        assert!(best.feasible && (u[0] + u[1] - 1.0).abs() < 0.05, "best at {u:?}");

        // Four variables stay inside the box and the budget.
        let (seen, converged) = run_analytic(&[0.5; 4], 30, OptimizeObjective::MinimizeDisplacement, &OptimizeConstraints::default(), |u, p| {
            p.max_displacement_m = Some(u.iter().map(|v| (v - 0.8) * (v - 0.8)).sum::<f64>() + 1e-3);
        });
        assert!(!converged && seen.len() == 30, "a spent budget stops the search unconverged");
        assert!(seen.iter().all(|(u, _)| u.len() == 4 && u.iter().all(|v| (0.0..=1.0).contains(v))));
    }

    #[test]
    fn the_search_never_solves_a_design_twice_and_stops_on_cancel() {
        let mut keys: Vec<Vec<i64>> = Vec::new();
        let mut evaluate = |u: &[f64]| {
            keys.push(u.iter().map(|v| (v * KEY_SCALE).round() as i64).collect());
            Ok(Merit { feasible: true, violation: 0.0, objective: Some(1.0), provisional: false })
        };
        // A flat function: every probe ties, so the step halves to convergence.
        assert!(search(&[0.5, 0.5], 60, false, &mut evaluate).unwrap());
        let mut unique = keys.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "a repeated design is served from the memo");

        let mut calls = 0;
        let mut cancelled = |_: &[f64]| {
            calls += 1;
            if calls > 2 {
                Err(SolveFailure::cancelled())
            } else {
                Ok(Merit { feasible: false, violation: 1.0, objective: None, provisional: false })
            }
        };
        assert!(search(&[0.5], 24, false, &mut cancelled).unwrap_err().is_cancelled());
        assert!(
            search(&[f64::NAN, f64::INFINITY], 5, false, &mut |_| Ok(Merit { feasible: true, violation: 0.0, objective: None, provisional: false }))
                .is_ok()
        );
    }

    #[test]
    fn values_are_tidied_and_clamped_to_the_bounds() {
        let vars = vec![
            OptimizeVariable { name: "a".into(), min: 0.1, max: 0.3, initial: None },
            OptimizeVariable { name: "b".into(), min: -5.0, max: 5.0, initial: None },
        ];
        assert_eq!(values_at(&vars, &[0.5, 1.0]), vec![0.2, 5.0]);
        assert_eq!(values_at(&vars, &[-1.0, 2.0]), vec![0.1, 5.0]);
    }

    fn bar_session() -> Session {
        let mut s = solidcraft_engine_app::session();
        s.param_check = ParamCheck::Strict;
        s.execute("parameters.add", &json!({"name": "len", "expression": "100 mm"})).unwrap();
        s.execute("parameters.add", &json!({"name": "width", "expression": "10 mm"})).unwrap();
        s.execute("parameters.add", &json!({"name": "label", "expression": "ABC", "unit": "text"})).unwrap();
        s.execute("solid.box", &json!({"length": "len", "width": "width", "height": 10, "corner": [0, 0, 0], "body_name": "Bar"})).unwrap();
        s.execute("sim.study.create", &json!({"id": "bar", "name": "Bar", "body": "Bar"})).unwrap();
        s
    }

    #[test]
    fn optimize_refuses_hostile_params_without_touching_the_design() {
        let mut s = bar_session();
        s.execute("sim.study.create", &json!({"id": "drop", "name": "Drop", "body": "Bar", "analysis": {"kind": "drop_test"}})).unwrap();
        s.execute("sim.study.create", &json!({"id": "modal", "name": "Modal", "body": "Bar", "analysis": {"kind": "modal"}})).unwrap();
        s.execute(
            "sim.study.create",
            &json!({"id": "modal-filtered", "name": "Modal Filtered", "body": "Bar", "analysis": {"kind": "modal", "modes": 6, "min_hz": 1200.0}}),
        )
        .unwrap();
        let (doc_before, undo_before, dirty_before) = (s.doc.to_json(), s.undo.len(), s.is_dirty());
        let var = |name: &str, min: f64, max: f64| json!({"name": name, "min": min, "max": max});
        let base = json!({"study_id": "bar", "variables": [var("width", 4.0, 20.0)], "worker_bin": NO_WORKER});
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
        let drop_error = s.execute("sim.optimize", &with(json!({"study_id": "drop", "objective": "minimize_mass"}))).unwrap_err().to_string();
        assert!(drop_error.contains("drop test") && drop_error.contains("sim.sweep"), "{drop_error}");
        let hostile = [
            json!({"variables": []}),
            json!({"variables": [var("width", 1.0, 2.0), var("len", 1.0, 2.0), var("width", 3.0, 4.0)]}),
            json!({"variables": [var("len", 1.0, 2.0), var("width", 1.0, 2.0), var("len", 3.0, 4.0), var("width", 5.0, 6.0), var("len", 1.0, 9.0)]}),
            json!({"variables": [var("width", 5.0, 5.0)]}),
            json!({"variables": [var("width", 6.0, 5.0)]}),
            json!({"variables": [var("width", -1e300, 5.0)]}),
            json!({"variables": [var("ghost", 1.0, 5.0)]}),
            json!({"variables": [var("label", 1.0, 5.0)]}),
            json!({"variables": [var("", 1.0, 5.0)]}),
            json!({"variables": [{"name": "width", "min": 1.0, "max": 5.0, "initial": 9.0}]}),
            json!({"variables": [{"name": "width", "min": 1.0}]}),
            json!({"variables": "width"}),
            json!({"variables": null}),
            json!({"study_id": "ghost"}),
            json!({"study_id": " "}),
            json!({"study_id": null}),
            json!({"max_evaluations": 0}),
            json!({"max_evaluations": 1}),
            json!({"max_evaluations": 61}),
            json!({"max_evaluations": -3}),
            json!({"objective": "maximize_profit"}),
            json!({"objective": "maximize_first_frequency"}),
            json!({"constraints": {"min_first_freq_hz": 100.0}}),
            json!({"constraints": {"min_safety_factor": -2.0}}),
            json!({"constraints": {"max_displacement_m": 0.0}}),
            json!({"constraints": {"max_von_mises_pa": 1e300}}),
            json!({"constraints": {"bogus": 1.0}}),
            json!({"study_id": "modal", "objective": "minimize_stress"}),
            json!({"study_id": "modal", "constraints": {"min_safety_factor": 2.0}}),
            json!({"bogus": true}),
            json!({"worker_bin": "bad\u{0}path"}),
            json!({"cache_dir": "bad\u{0}path"}),
        ];
        for patch in hostile {
            let params = with(patch.clone());
            assert!(s.execute("sim.optimize", &params).is_err(), "accepted hostile optimization {patch}");
        }
        // Valid requests with no worker stop before the first design.
        for patch in [
            json!({}),
            json!({"objective": "minimize_stress", "constraints": {"min_safety_factor": 2.0}, "max_evaluations": 8}),
            json!({"study_id": "modal", "objective": "maximize_first_frequency", "constraints": {"min_first_freq_hz": 50.0}}),
            json!({"study_id": "modal-filtered", "objective": "minimize_mass", "constraints": {"min_first_freq_hz": 1200.0}}),
            json!({"study_id": "modal-filtered", "objective": "maximize_first_frequency"}),
            json!({"variables": [var("width", 4.0, 20.0), {"name": "len", "min": 50.0, "max": 150.0, "initial": 100.0}]}),
        ] {
            let err = s.execute("sim.optimize", &with(patch)).unwrap_err().to_string();
            assert!(err.contains("fea-worker"), "{err}");
        }
        assert_eq!(s.doc.to_json(), doc_before, "an optimization must never change the design");
        assert_eq!((s.undo.len(), s.is_dirty()), (undo_before, dirty_before), "an optimization must never add undo steps or dirty the design");
    }

    #[test]
    fn designs_rebuild_in_scratch_copies_and_the_plan_starts_at_the_current_value() {
        let s = bar_session();
        let doc_before = s.doc.to_json();
        let vars = [OptimizeVariable { name: "width".into(), min: 4.0, max: 20.0, initial: None }];
        let plan = plan(&s.doc, "bar", &vars, OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), Some(10)).unwrap();
        assert_eq!(plan.budget, 10);
        assert!((plan.start[0] - 0.375).abs() < 1e-12, "10 mm in [4, 20] mm: {:?}", plan.start);
        let outside = [OptimizeVariable { name: "width".into(), min: 12.0, max: 20.0, initial: None }];
        let plan_mid = super::plan(&s.doc, "bar", &outside, OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), None).unwrap();
        assert_eq!((plan_mid.start.clone(), plan_mid.budget), (vec![0.5], DEFAULT_OPTIMIZE_EVALS));

        // Without a worker each design records its failure; a width the box cannot take fails
        // to rebuild. Neither touches the open design.
        let point = evaluate_design(&s, &plan, 0, vec![8.0], Some(NO_WORKER), None, None).unwrap();
        assert_eq!(point.expressions, vec!["8 mm".to_owned()]);
        assert!(point.error.as_deref().is_some_and(|e| e.contains("fea-worker")) && !point.feasible && point.penalty == FAILED_PENALTY, "{point:?}");
        let point = evaluate_design(&s, &plan, 1, vec![0.0], Some(NO_WORKER), None, None).unwrap();
        assert!(point.error.as_deref().is_some_and(|e| e.starts_with("rebuild failed")), "{point:?}");
        assert_eq!(s.doc.to_json(), doc_before);

        // The off-thread entry point reads the same design and refuses the same inputs.
        let request = OptimizeRequest {
            study_id: "bar".into(),
            variables: vars.to_vec(),
            max_evaluations: Some(8),
            worker_bin: Some(NO_WORKER.into()),
            ..OptimizeRequest::default()
        };
        assert!(optimize_from_json(&doc_before, &request, None, None).unwrap_err().contains("fea-worker"));
        let unknown =
            OptimizeRequest { variables: vec![OptimizeVariable { name: "ghost".into(), min: 1.0, max: 2.0, initial: None }], ..request.clone() };
        assert!(optimize_from_json(&doc_before, &unknown, None, None).unwrap_err().contains("ghost"));
        assert!(optimize_from_json("{not json", &request, None, None).is_err());
        let topo = {
            let mut t = bar_session();
            t.execute("sim.study.update", &json!({"id": "bar", "analysis": {"kind": "topology_opt"}})).unwrap();
            t.doc.to_json()
        };
        assert!(optimize_from_json(&topo, &request, None, None).unwrap_err().contains("topology"));
    }

    /// Run `search_with_outcome` on an analytic function and return `(evaluations, outcome)`.
    fn run_analytic_outcome(
        start: &[f64],
        budget: usize,
        objective: OptimizeObjective,
        constraints: &OptimizeConstraints,
        fill: impl Fn(&[f64], &mut OptimizePoint),
    ) -> (Vec<(Vec<f64>, OptimizePoint)>, SearchOutcome) {
        let mut seen: Vec<(Vec<f64>, OptimizePoint)> = Vec::new();
        let outcome = {
            let mut evaluate = |u: &[f64]| {
                let (point, merit) = analytic(objective, constraints, |p| fill(u, p));
                seen.push((u.to_vec(), point));
                Ok(merit)
            };
            search_with_outcome(start, budget, objective.maximizes(), &mut evaluate).unwrap()
        };
        (seen, outcome)
    }

    #[test]
    fn b7_golden_section_keeps_valid_start_with_invalid_left_or_right_regions() {
        // Reproduce metrics/exp6_opt_golden:
        // w in [1, 20] mm, start at 18 mm, radius r = w - 13 mm (invalid for w <= 13 mm).
        // Mass ∝ r^2, safety factor ∝ r^3 with SF(r = 5 mm) = 12.38 -> SF = 2 at w ≈ 15.724 mm.
        let constraints = OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() };
        let start_left_invalid = [(18.0 - 1.0) / (20.0 - 1.0)];
        let (seen, outcome) = run_analytic_outcome(&start_left_invalid, 24, OptimizeObjective::MinimizeMass, &constraints, |u, p| {
            let w = 1.0 + 19.0 * u[0];
            let r = w - 13.0;
            if r <= 0.0 {
                p.error = Some("rebuild failed: Cylinder1: invalid input: radius must be positive".into());
                return;
            }
            let s = r / 5.0;
            p.mass_kg = Some(0.024_661_5 * s * s);
            p.min_safety_factor = Some(12.381_283 * s * s * s);
        });
        assert_eq!(outcome, SearchOutcome::Converged, "left-invalid must genuinely converge: {outcome:?}");
        let points: Vec<OptimizePoint> = seen.iter().map(|(_, p)| p.clone()).collect();
        let valid_count = count_valid_evaluations(&points);
        assert!(valid_count >= 4, "must evaluate valid candidates beyond start, got {valid_count}");
        let (best_u, best_p) = best_of(&seen, false);
        let best_w = 1.0 + 19.0 * best_u[0];
        assert!(best_p.feasible, "winner must be feasible");
        assert!((best_w - 15.724).abs() < 0.4, "expected winner near 15.7–16.0 mm, got {best_w} mm");
        assert!(best_p.mass_kg.unwrap() < 0.010, "expected much lighter than 24.66 g start, got {:?}", best_p.mass_kg);

        // Mirrored case: invalid region on the right (w >= 7 mm), start at w = 2 mm, r = 7 - w mm.
        // Optimum sits at r ≈ 2.724 mm -> w ≈ 4.276 mm.
        let start_right_invalid = [(2.0 - 1.0) / (20.0 - 1.0)];
        let (seen_r, outcome_r) = run_analytic_outcome(&start_right_invalid, 24, OptimizeObjective::MinimizeMass, &constraints, |u, p| {
            let w = 1.0 + 19.0 * u[0];
            let r = 7.0 - w;
            if r <= 0.0 {
                p.error = Some("rebuild failed: Cylinder1: invalid input: radius must be positive".into());
                return;
            }
            let s = r / 5.0;
            p.mass_kg = Some(0.024_661_5 * s * s);
            p.min_safety_factor = Some(12.381_283 * s * s * s);
        });
        assert_eq!(outcome_r, SearchOutcome::Converged, "right-invalid mirror must genuinely converge: {outcome_r:?}");
        let (best_ur, best_pr) = best_of(&seen_r, false);
        let best_wr = 1.0 + 19.0 * best_ur[0];
        assert!(best_pr.feasible, "mirrored winner must be feasible");
        assert!((best_wr - 4.276).abs() < 0.4, "expected mirrored winner near 4.0–4.3 mm, got {best_wr} mm");

        // Valid narrow island in the middle (both initial golden probes 0.382 and 0.618 fail).
        let (seen_mid, outcome_mid) = run_analytic_outcome(&[0.50], 24, OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), |u, p| {
            if !(0.46..=0.54).contains(&u[0]) {
                p.error = Some("rebuild failed".into());
                return;
            }
            let d = u[0] - 0.52;
            p.mass_kg = Some(1.0 + d * d);
        });
        assert_eq!(outcome_mid, SearchOutcome::Converged);
        let (best_um, best_pm) = best_of(&seen_mid, false);
        assert!(best_pm.feasible && (best_um[0] - 0.52).abs() < 0.02, "mid island optimum at {best_um:?}");
    }

    #[test]
    fn b7_all_failed_and_no_valid_trials_never_report_false_convergence() {
        let constraints = OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() };

        // 1. All-failed 1D box: converged == false, valid_evaluations == 0, explicit termination_reason.
        let (seen, outcome) = run_analytic_outcome(&[0.5], 24, OptimizeObjective::MinimizeMass, &constraints, |_, p| {
            p.error = Some("rebuild failed: invalid geometry everywhere".into());
        });
        assert!(!outcome.converged(), "all-failed box must never claim converged");
        assert_eq!(outcome, SearchOutcome::NoValidDesigns);
        let reason = outcome.termination_reason();
        assert!(reason.contains("no valid"), "{reason}");
        let points: Vec<OptimizePoint> = seen.iter().map(|(_, p)| p.clone()).collect();
        assert_eq!(count_valid_evaluations(&points), 0);

        // 2. Only the starting point is valid; every single non-start trial fails.
        let (seen_only_start, outcome_only_start) = run_analytic_outcome(&[0.8947], 24, OptimizeObjective::MinimizeMass, &constraints, |u, p| {
            if (u[0] - 0.8947).abs() > 1e-4 {
                p.error = Some("rebuild failed".into());
                return;
            }
            p.mass_kg = Some(0.025);
            p.min_safety_factor = Some(12.0);
        });
        assert!(!outcome_only_start.converged(), "zero valid non-start trials must not report converged");
        assert_eq!(outcome_only_start, SearchOutcome::NoValidTrials);
        assert!(outcome_only_start.termination_reason().contains("beyond the starting design"));
        let pts_only: Vec<OptimizePoint> = seen_only_start.iter().map(|(_, p)| p.clone()).collect();
        assert_eq!(count_valid_evaluations(&pts_only), 1);

        // 3. Multi-variable all-failed box also refuses false convergence.
        let (_, outcome_2d) = run_analytic_outcome(&[0.5, 0.5], 24, OptimizeObjective::MinimizeMass, &constraints, |_, p| {
            p.error = Some("rebuild failed".into());
        });
        assert!(!outcome_2d.converged());
        assert_eq!(outcome_2d, SearchOutcome::NoValidDesigns);
    }

    #[test]
    fn b6_and_c3_optimizer_propagates_fallback_warnings_provisional_feasibility_and_shell_mass() {
        let s = bar_session();
        let vars = [OptimizeVariable { name: "width".into(), min: 4.0, max: 20.0, initial: None }];
        let mut plan = plan(&s.doc, "bar", &vars, OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), Some(6)).unwrap();
        let Ok(mut bodies) = crate::load_study_bodies(&s.doc.to_json(), &plan.study, crate::default_exchange_tolerance()) else {
            panic!("the bar did not load");
        };
        let mut primary = bodies.remove(0);
        primary.material.density_kg_m3 = Some(7850.0);
        primary.material_fallback = true;
        let prepared = crate::PreparedStudy {
            primary,
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "fp".into(),
            worker_info: None,
            body_size_m: 0.1,
        };
        let mut sum: fx_fea_types::WireResultSummary = serde_json::from_value(json!({
            "protocol_version": 4, "job_id": "j", "study_id": "bar", "node_count": 4, "element_count": 1,
            "dof_count": 12, "equation_count": 12, "factor_entries": 1, "mesh_volume_m3": 2.0e-6,
            "cad_volume_error_rel": null, "min_scaled_jacobian": 0.5, "straightened_edges": 0,
            "unsnapped_vertices": 0, "max_displacement_m": 1e-4, "max_von_mises_pa": 3e7,
            "min_safety_factor": 7.9, "applied_force_n": [0.0, -50.0, 0.0], "reaction_force_n": [0.0, 50.0, 0.0],
            "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0, "mesh_elapsed_ms": 1, "solve_elapsed_ms": 1,
            "warnings": []
        }))
        .unwrap();
        plan.study.shell = Some(fx_fea_types::WireShellSection { face_names: vec!["F1:+z".into()], thickness_m: 0.002, offset: 0.5 });
        let completed = crate::worker::CompletedSolve {
            volume_field: None,
            study_id: "bar".into(),
            body: "Bar".into(),
            bodies: vec!["Bar".into()],
            cached: false,
            staleness: prepared.staleness(&plan.study),
            inferred_face_warnings: Vec::new(),
            summary: sum.clone(),
            surface_field: None,
        };

        let constraints = OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() };
        let mut metrics = SweepPoint::new(10.0, "10 mm");
        record_metrics(&mut metrics, &plan.study, &prepared, &completed);
        let mut winner = OptimizePoint::new(0, vec![10.0], vec!["10 mm".into()]);
        winner.mass_kg = metrics.mass_kg;
        winner.modeled_mass_kg = metrics.modeled_mass_kg;
        winner.min_safety_factor = metrics.min_safety_factor;
        winner.warnings = metrics.warnings;
        let solve_provisional = metrics.provisional_feasibility;
        score_point(&mut winner, OptimizeObjective::MinimizeMass, &constraints);
        winner.provisional_feasibility = winner.feasible && solve_provisional;

        assert!(winner.feasible, "SF 7.9 meets min SF 2.0");
        assert!(winner.provisional_feasibility, "fallback-steel pass must be marked provisional_feasibility = true");
        assert!((winner.mass_kg.unwrap() - 0.0785).abs() < 1e-6);
        assert!((winner.modeled_mass_kg.unwrap() - 0.0157).abs() < 1e-6);
        assert!(winner.warnings.iter().any(|w| w.contains("Body `Bar`") && w.contains("fallback")));
        assert!(winner.warnings.iter().any(|w| w.contains("fixed-thickness shell")));

        // An infeasible fallback candidate still carries warnings but is NOT provisionally feasible.
        sum.min_safety_factor = Some(0.5);
        let mut infeasible = OptimizePoint::new(1, vec![5.0], vec!["5 mm".into()]);
        infeasible.mass_kg = Some(0.03925);
        infeasible.modeled_mass_kg = Some(0.0157);
        infeasible.min_safety_factor = Some(0.5);
        infeasible.warnings = winner.warnings.clone();
        score_point(&mut infeasible, OptimizeObjective::MinimizeMass, &constraints);
        infeasible.provisional_feasibility = infeasible.feasible && solve_provisional;
        assert!(!infeasible.feasible && !infeasible.provisional_feasibility);

        let evals = vec![infeasible, winner];
        let best = best_index(&evals, false);
        assert_eq!(best, Some(1));
        let report_warnings = aggregate_optimize_warnings(&plan.study, &evals, best);
        assert!(report_warnings.iter().any(|w| w.contains("Body `Bar`") && w.contains("fallback")));
        assert!(report_warnings.iter().any(|w| w.contains("fixed-thickness shell")));
    }

    #[test]
    fn b4_and_c1_decoupled_shell_is_provisional_and_never_qualifies_as_verified_winner() {
        // Reproduce dist/fea-v4/metrics/exp2c_shell_false_feas:
        // Verified material (no fallback), fixed 2 mm shell (modeled mass 15.7 g, f1 = 163.9 Hz)
        // on a thinner 0.5 mm CAD wall (CAD mass 3.925 g), min_first_freq_hz = 150 Hz.
        let s = bar_session();
        let vars = [OptimizeVariable { name: "width".into(), min: 0.5, max: 16.0, initial: Some(10.0) }];
        let mut plan = plan(&s.doc, "bar", &vars, OptimizeObjective::MinimizeMass, &OptimizeConstraints::default(), Some(15)).unwrap();
        plan.study.analysis = WireAnalysisType::Modal { modes: 6, min_hz: None, max_hz: None };
        plan.study.shell = Some(fx_fea_types::WireShellSection { face_names: vec!["F1:+z".into()], thickness_m: 0.002, offset: 0.5 });

        let Ok(mut bodies) = crate::load_study_bodies(&s.doc.to_json(), &plan.study, crate::default_exchange_tolerance()) else {
            panic!("the bar did not load");
        };
        let mut primary = bodies.remove(0);
        primary.material.density_kg_m3 = Some(7850.0);
        primary.material_fallback = false;
        let mut prepared = crate::PreparedStudy {
            primary,
            rest: Vec::new(),
            inferred_face_warnings: Vec::new(),
            solver_fingerprint: "fp".into(),
            worker_info: None,
            body_size_m: 0.1,
        };
        let modal = json!({
            "frequency_requires_review": false,
            "total_mass_kg": 0.0157, "total_mass_axis_kg": [0.0157, 0.0157, 0.0157],
            "center_of_mass_m": [0.05, 0.005, 0.01], "cumulative_mass_ratio": [0.9, 0.9, 0.9],
            "rigid_body_mode_count": 0,
            "modes": [{
                "mode_number": 1, "frequency_hz": 163.90, "eigenvalue": 1.06e6, "is_rigid_body": false,
                "participation": [0.0, 0.0, 0.1], "effective_mass_kg": [0.0, 0.0, 0.01],
                "effective_mass_ratio": [0.0, 0.0, 0.6]
            }]
        });
        let modal_sum: fx_fea_types::WireResultSummary = serde_json::from_value(json!({
            "protocol_version": 4, "job_id": "j", "study_id": "bar", "node_count": 4, "element_count": 1,
            "dof_count": 12, "equation_count": 12, "factor_entries": 1, "mesh_volume_m3": 2.0e-6,
            "cad_volume_error_rel": null, "min_scaled_jacobian": 0.5, "straightened_edges": 0,
            "unsnapped_vertices": 0, "max_displacement_m": 0.0, "max_von_mises_pa": 0.0,
            "min_safety_factor": null, "applied_force_n": [0.0, 0.0, 0.0], "reaction_force_n": [0.0, 0.0, 0.0],
            "equilibrium_error_rel": 0.0, "strain_energy_j": 0.0, "mesh_elapsed_ms": 1, "solve_elapsed_ms": 1,
            "warnings": [],
            "modal": modal
        }))
        .unwrap();
        let constraints = OptimizeConstraints { min_first_freq_hz: Some(150.0), ..Default::default() };

        let score_at_volume = |prep: &mut crate::PreparedStudy, iter: u32, wall_mm: f64, vol_m3: f64| {
            prep.primary.adapted.geometry.cad_volume_m3 = Some(vol_m3);
            let completed = crate::worker::CompletedSolve {
                volume_field: None,
                study_id: "bar".into(),
                body: "Bar".into(),
                bodies: vec!["Bar".into()],
                cached: false,
                staleness: prep.staleness(&plan.study),
                inferred_face_warnings: Vec::new(),
                summary: modal_sum.clone(),
                surface_field: None,
            };
            let mut metrics = SweepPoint::new(wall_mm, format!("{wall_mm} mm"));
            record_metrics(&mut metrics, &plan.study, prep, &completed);
            let mut pt = design_point(iter, vec![wall_mm], vec![format!("{wall_mm} mm")], metrics, completed.cached);
            score_point(&mut pt, OptimizeObjective::MinimizeMass, &constraints);
            pt
        };

        // 1. Decoupled 0.5 mm CAD wall (3.925 g) vs 2 mm fixed shell (15.7 g): provisional!
        let thin_decoupled = score_at_volume(&mut prepared, 0, 0.5, 5.0e-7);
        assert!(thin_decoupled.feasible, "idealized shell met 150 Hz");
        assert!(thin_decoupled.provisional_feasibility, "B4: decoupled CAD/shell mass must be provisional");
        assert!(thin_decoupled.warnings.iter().any(|w| w.contains("fixed-thickness shell")));

        // 2. Consistent 2.0 mm CAD wall (15.7 g == 15.7 g fixed shell): verified feasible!
        let consistent = score_at_volume(&mut prepared, 1, 2.0, 2.0e-6);
        assert!(consistent.feasible);
        assert!(!consistent.provisional_feasibility, "consistent 2 mm shell must remain verified");
        assert!(consistent.warnings.is_empty(), "{:?}", consistent.warnings);

        // 3. When both are evaluated, the consistent 2 mm design beats the lighter decoupled 0.5 mm design!
        let mixed = vec![thin_decoupled.clone(), consistent.clone()];
        assert_eq!(best_index(&mixed, false), Some(1), "decoupled thinner shell must not displace consistent shell");

        let make_report = |evals: Vec<OptimizePoint>, best: Option<usize>| {
            let provisional_feasibility = best.and_then(|i| evals.get(i)).is_some_and(|p| p.provisional_feasibility);
            OptimizeReport {
                study_id: "bar".into(),
                study_name: "Bar".into(),
                variables: vars.to_vec(),
                units: vec!["mm".into()],
                objective: OptimizeObjective::MinimizeMass,
                constraints: constraints.clone(),
                initial_objective: evals.first().and_then(|p| p.objective_value),
                best_objective: best.and_then(|i| evals.get(i)).and_then(|p| p.objective_value),
                best_index: best,
                converged: true,
                evaluations: evals,
                warnings: Vec::new(),
                provisional_feasibility,
                valid_evaluations: 1,
                termination_reason: None,
            }
        };

        // Only decoupled candidates -> report.provisional_feasibility == true and qualified_winner == None!
        let decoupled_only = make_report(vec![thin_decoupled], Some(0));
        assert!(decoupled_only.provisional_feasibility);
        assert!(qualified_winner(&decoupled_only).is_none(), "decoupled shell must not qualify as verified winner");

        // Consistent winner -> qualified_winner == Some(consistent)!
        let consistent_report = make_report(mixed, Some(1));
        assert!(!consistent_report.provisional_feasibility);
        assert_eq!(qualified_winner(&consistent_report).map(|p| p.iteration), Some(1));

        // A stale or incomplete report cannot promote a screening result by clearing flags.
        let mut screening = consistent_report.clone();
        screening.constraints = OptimizeConstraints { min_safety_factor: Some(2.0), ..Default::default() };
        screening.evaluations[1].min_safety_factor = Some(3.0);
        assert!(qualified_winner(&screening).is_none());
        screening.evaluations[1].safety_assessment = Some(fx_fea_types::SafetyAssessment {
            status: SafetyStatus::Diagnostic,
            reason: "Single mesh".into(),
            diagnostic_safety_factor: Some(3.0),
        });
        assert!(qualified_winner(&screening).is_none());
        screening.evaluations[1].safety_assessment = Some(fx_fea_types::SafetyAssessment {
            status: SafetyStatus::Converged,
            reason: "Converged global stress".into(),
            diagnostic_safety_factor: None,
        });
        assert!(qualified_winner(&screening).is_some());
        screening.evaluations[1].min_safety_factor = None;
        assert!(qualified_winner(&screening).is_none());

        // 4. C1 infeasible report (e.g. exp2b_unmet_and_budget, 0 met SF >= 500): best_index picks
        // least-violating valid candidate, while qualified_winner returns None.
        let mut infeas_a = OptimizePoint::new(0, vec![10.0], vec!["10 mm".into()]);
        infeas_a.mass_kg = Some(0.0785);
        infeas_a.min_safety_factor = Some(8.2);
        score_point(&mut infeas_a, OptimizeObjective::MinimizeMass, &OptimizeConstraints { min_safety_factor: Some(500.0), ..Default::default() });
        let mut infeas_b = OptimizePoint::new(1, vec![11.88], vec!["11.88 mm".into()]);
        infeas_b.mass_kg = Some(0.0933);
        infeas_b.min_safety_factor = Some(12.16);
        score_point(&mut infeas_b, OptimizeObjective::MinimizeMass, &OptimizeConstraints { min_safety_factor: Some(500.0), ..Default::default() });
        let infeas_evals = vec![infeas_a, infeas_b];
        let infeas_best = best_index(&infeas_evals, false);
        assert_eq!(infeas_best, Some(1), "least-violating infeasible candidate is still tracked as best_index");
        let infeas_report = make_report(infeas_evals, infeas_best);
        assert!(qualified_winner(&infeas_report).is_none(), "infeasible best_index must never qualify");

        // 5. All-failed evaluations never produce a best_index or qualified_winner.
        let mut failed = OptimizePoint::failed(0, vec![1.0], vec!["1 mm".into()], "rebuild failed");
        score_point(&mut failed, OptimizeObjective::MinimizeMass, &constraints);
        assert_eq!(best_index(std::slice::from_ref(&failed), false), None);
        let forced_failed = make_report(vec![failed], Some(0));
        assert!(qualified_winner(&forced_failed).is_none(), "failed point with forced best_index never qualifies");

        // 6. Missing / non-finite objective never qualifies.
        let mut nan_obj = consistent;
        nan_obj.objective_value = Some(f64::NAN);
        assert_eq!(best_index(std::slice::from_ref(&nan_obj), false), None);
        let forced_nan = make_report(vec![nan_obj], Some(0));
        assert!(qualified_winner(&forced_nan).is_none(), "non-finite objective never qualifies");
    }
}
